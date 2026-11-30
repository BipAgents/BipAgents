//! Independent confirmation review #2 of bridge-work-1-2 (ba5b16480, 29/11): red tests proving the new holes
//! in `jobs/chain-ledger.json` (R5) and `jobs::caller_session` (R6) (red on ba5b16480, green after
//! bridge-work-fix3-1-2).

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::Router;
use bipbridge::agent_hops;
use bipbridge::agent_messages;
use bipbridge::config::{parse_config, AgentConfig, Config, SharedConfig};
use bipbridge::hermes::HermesClient;
use bipbridge::jobs::{self, JobError, Jobs, Launch, CHAIN_SPENT, CHAIN_TASKS_MAX};
use bipbridge::runs::{RunHub, CALL_SESSION};
use bipbridge::Dict;
use common::{config_dict, spawn_fake, TestApp, Urls};
use serde_json::{json, Value};

fn setup(dir: &std::path::Path, hermes_url: &str) -> (Config, AgentConfig, AgentConfig) {
    let mut dict = config_dict(dir, &Urls::default());
    dict["agents"]["quotidien"] =
        json!({"display_name": "Quotidien", "hermes_url": format!("{hermes_url}/p/quotidien"), "hermes_key": "q".repeat(32)});
    dict["agents"]["coach"] =
        json!({"display_name": "Coach", "hermes_url": format!("{hermes_url}/p/coach"), "hermes_key": "c".repeat(32)});
    let config = parse_config(&dict, None).unwrap();
    let quotidien = config.agent(Some("quotidien")).unwrap().clone();
    let coach = config.agent(Some("coach")).unwrap().clone();
    (config, quotidien, coach)
}

fn ledger_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("jobs").join("chain-ledger.json")
}

fn make_finished_task(
    board: &Jobs,
    config: &Config,
    agent: &AgentConfig,
    title: &str,
    finished: f64,
    link: Option<&agent_hops::Link>,
    input_tokens: i64,
) -> Dict {
    let mut t = board.new_task(agent, title, &format!("Fais {title} maintenant."), None, "asked", None).unwrap();
    t.insert("state".into(), json!("done"));
    t.insert("finished".into(), json!(finished));
    if let Some(link) = link {
        t.insert("chain".into(), link.to_value());
    }
    t.insert("prices".into(), json!({"input": 1.0, "cached": 0.1, "output": 1.0}));
    t.insert("tokens".into(), json!({"input": input_tokens, "output": 0, "cached": 0}));
    jobs::save(config, &t).unwrap();
    t
}

/// Minimal fake Hermes HTTP backend for `start_tool` / `agent_messages::launch` tests.
#[derive(Clone, Default)]
struct MiniHermes {
    next: Arc<Mutex<u32>>,
}

async fn mini_hermes(State(state): State<MiniHermes>, request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    let n = {
        let mut g = state.next.lock().unwrap();
        *g += 1;
        *g
    };
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/api/sessions") => {
            (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": format!("task_s_{n}")}}))).into_response()
        }
        ("GET", p) if p.ends_with("/api/sessions") => {
            axum::Json(json!({"sessions": [{"id": "botchat-main", "title": "Bot Chat", "last_active": 1.0}]})).into_response()
        }
        ("GET", p) if p.contains("/api/sessions/") && !p.ends_with("/messages") => {
            let sid = p.rsplit('/').next().unwrap_or("s");
            axum::Json(json!({"session": {"id": sid, "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0}}))
                .into_response()
        }
        ("GET", p) if p.ends_with("/messages") => axum::Json(json!({"messages": []})).into_response(),
        ("POST", p) if p.ends_with("/v1/runs") => {
            (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": format!("run_{n}"), "status": "started"})))
                .into_response()
        }
        ("GET", p) if p.ends_with("/events") => Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(format!("data: {}\n\n", json!({"event": "run.started", "run_id": format!("run_{n}")}))))
            .unwrap(),
        ("GET", p) if p.contains("/v1/runs/") => axum::Json(json!({"status": "running"})).into_response(),
        _ => axum::Json(json!({})).into_response(),
    }
}

/// F1a — Corrupt `jobs/chain-ledger.json` fails OPEN: `load_chain_ledger` returns an empty ledger via
/// `.ok().and_then(...).unwrap_or_default()`, so `chain_left` forgets all trimmed spend and `create_launched`
/// lets new `by_agents` tasks pass the chain money guard.
#[tokio::test]
async fn corrupt_chain_ledger_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _, coach) = setup(dir.path(), "http://127.0.0.1:9");
    config.jobs.limit_eur = 0.2; // 1.00 € at home (5x)
    let board = Arc::new(Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None));
    let link = agent_hops::Link { key: "r_root".into(), uid: "cuid_corrupt".into(), by_agents: true, ..Default::default() };

    // 55 finished tasks of 0.02 € each (1.10 € > 1.00 € limit); trim writes 15 of them (0.30 €) into chain-ledger.json
    for n in 0..55u32 {
        make_finished_task(&board, &config, &coach, &format!("Etape {n}"), 1000.0 + f64::from(n), Some(&link), 20_000);
    }
    let _ = board.new_task(&coach, "Etape 55", "Fais l'etape 55.", None, "asked", None).unwrap();
    assert!(jobs::chain_left(&config, "cuid_corrupt") <= 0.0, "precondition: chain spent before corruption");
    assert!(ledger_path(&config).is_file(), "precondition: chain-ledger.json exists");

    // Corrupt jobs/chain-ledger.json on disk
    std::fs::write(ledger_path(&config), b"{corrupt json").unwrap();

    let left = jobs::chain_left(&config, "cuid_corrupt");
    assert!(
        left <= 0.0,
        "corrupt jobs/chain-ledger.json failed OPEN: chain_left forgot 0.30 € trimmed spend and returned {left:.2} €"
    );
}

/// F1b — Unreadable (`chmod 0000`) `jobs/chain-ledger.json` fails OPEN for both `chain_tasks` and `chain_left`,
/// lets `create_launched` bypass `CHAIN_TASKS_MAX`, AND the subsequent `trim()` silently overwrites the unreadable
/// file with a fresh ledger missing all prior chains.
#[tokio::test]
async fn unreadable_chain_ledger_fails_closed_and_is_not_wiped_by_trim() {
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _, coach) = setup(dir.path(), "http://127.0.0.1:9");
    config.jobs.limit_eur = 0.2; // 1.00 € at home (5x)
    let board = Arc::new(Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None));
    let link = agent_hops::Link { key: "r_root".into(), uid: "cuid_unreadable".into(), by_agents: true, ..Default::default() };

    // 16 zero-cost by_agents tasks in cuid_unreadable (= CHAIN_TASKS_MAX), then 41 newer unrelated finished tasks
    // so trim pushes all 16 tasks of cuid_unreadable into jobs/chain-ledger.json.
    for n in 0..CHAIN_TASKS_MAX {
        make_finished_task(&board, &config, &coach, &format!("Chain {n}"), 100.0 + f64::from(n), Some(&link), 0);
    }
    for n in 0..41u32 {
        make_finished_task(&board, &config, &coach, &format!("Other {n}"), 2000.0 + f64::from(n), None, 0);
    }
    let _ = board.new_task(&coach, "Trigger trim", "Force le trim des 16 taches.", None, "asked", None).unwrap();
    assert_eq!(jobs::chain_tasks(&config, "cuid_unreadable"), CHAIN_TASKS_MAX);

    // Precondition: create_launched refuses with CHAIN_SPENT while ledger is readable
    let before = board
        .create_launched(&coach, "T17", "Relance 17 de la chaine.", None, "asked", None, Launch { chain: Some(link.clone()), ..Default::default() })
        .await;
    assert_eq!(
        before.expect_err("precondition").downcast_ref::<JobError>().map(|e| e.0.as_str()),
        Some(CHAIN_SPENT)
    );

    // Make jobs/chain-ledger.json unreadable (chmod 0000)
    let path = ledger_path(&config);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();

    let count = jobs::chain_tasks(&config, "cuid_unreadable");
    let res = board
        .create_launched(&coach, "T17", "Relance 17 apres chmod 000.", None, "asked", None, Launch { chain: Some(link.clone()), ..Default::default() })
        .await;
    let err_msg = res.as_ref().err().and_then(|e| e.downcast_ref::<JobError>()).map(|e| e.0.clone());

    // Also prove that the next trim() with a trimmed by_agents task overwrites the 0000 file with a new ledger
    // that permanently drops `cuid_unreadable`!
    let other_link = agent_hops::Link { key: "r_other".into(), uid: "cuid_other".into(), by_agents: true, ..Default::default() };
    make_finished_task(&board, &config, &coach, "Push out", 50.0, Some(&other_link), 10_000);
    let _ = board.new_task(&coach, "Trigger overwrite", "Declenche le trim sur le registre 0000.", None, "asked", None).unwrap();
    let mode_after = std::fs::metadata(&path).map(|m| m.permissions().mode() & 0o777).unwrap_or(0);
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let ledger_after = std::fs::read_to_string(&path).unwrap_or_default();

    assert!(
        count >= CHAIN_TASKS_MAX && err_msg.as_deref() == Some(CHAIN_SPENT) && ledger_after.contains("cuid_unreadable"),
        "unreadable (0000) chain-ledger.json failed OPEN and was wiped by trim: chain_tasks={count} \
         (expected >={CHAIN_TASKS_MAX}), create_launched error={err_msg:?} (expected Some(CHAIN_SPENT)), \
         mode_after={mode_after:#o}, ledger_after={ledger_after}"
    );
}

/// F1c — `trim()` removes finished task files BEFORE calling `record_trimmed_chains` / `save_chain_ledger`, and
/// `save_chain_ledger` silently ignores write/rename errors. If persisting the ledger fails (e.g. target path
/// cannot be replaced), the trimmed tasks' spend and count are permanently lost.
#[test]
fn trim_does_not_delete_task_files_when_ledger_cannot_be_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _, coach) = setup(dir.path(), "http://127.0.0.1:9");
    config.jobs.limit_eur = 0.2; // 1.00 € at home (5x)
    let board = Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None);
    let link = agent_hops::Link { key: "r_root".into(), uid: "cuid_trim_fail".into(), by_agents: true, ..Default::default() };

    // 16 finished by_agents tasks (0.07 € each = 1.12 € > 1.00 € limit) + 40 newer unrelated finished tasks
    for n in 0..16u32 {
        make_finished_task(&board, &config, &coach, &format!("Spend {n}"), 100.0 + f64::from(n), Some(&link), 70_000);
    }
    // Block chain-ledger.json by placing a directory at its path so rename(&tmp, &path) fails
    std::fs::create_dir_all(ledger_path(&config)).unwrap();
    for n in 0..40u32 {
        make_finished_task(&board, &config, &coach, &format!("Other {n}"), 2000.0 + f64::from(n), None, 0);
    }
    let _ = board.new_task(&coach, "Trigger trim", "Force le trim avec ledger non inscriptible.", None, "asked", None).unwrap();

    let left = jobs::chain_left(&config, "cuid_trim_fail");
    let count = jobs::chain_tasks(&config, "cuid_trim_fail");
    assert!(
        left <= 0.0 && count >= 16,
        "trim() deleted all 16 by_agents task files even though save_chain_ledger failed: chain_left={left:.2} €, chain_tasks={count}"
    );
}

/// F2a — Regression in R6 (`jobs::caller_session`): an agent running inside a group room (`rooms.rs`, hidden
/// Hermes session `BipAgents · 💬 …`, `st.room_id = Some(...)`, `st.background = false`) calls `start_task`.
/// `caller_session` only excludes `agent_pairs::is_pair_session`, so it returns the hidden room session as
/// `from_session` and `launched.session`: `hand_back` writes to the hidden room session instead of main,
/// `pending.tasks` in main is 0, and main's Stop misses the task.
#[tokio::test]
async fn start_task_from_room_does_not_leak_hidden_room_session() {
    let url = spawn_fake(Router::new().fallback(mini_hermes).with_state(MiniHermes::default())).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, quotidien, _) = setup(dir.path(), &url);
    let hermes = HermesClient::new(reqwest::Client::new());
    let hub = Arc::new(RunHub::new(hermes.clone(), None, 1000, None));
    let board = Arc::new(Jobs::new(SharedConfig::new(config.clone()), hermes, Some(hub.clone()), None, None));

    // Create a group room JSON on disk where quotidien uses hidden session `room_hidden_s1`
    let rooms_dir = PathBuf::from(config.data_dir()).join("rooms");
    std::fs::create_dir_all(&rooms_dir).unwrap();
    std::fs::write(
        rooms_dir.join("g000000000001.json"),
        serde_json::to_vec(&json!({
            "id": "g000000000001",
            "title": "Salon vacances",
            "participants": ["quotidien", "coach"],
            "sessions": {"quotidien": "room_hidden_s1"}
        }))
        .unwrap(),
    )
    .unwrap();
    // Watch the room turn in RunHub (exactly as rooms.rs:1616-1617 does: end_push=false, set_room)
    let _sub = hub.watch(&quotidien, "r_room_1", Some("room_hidden_s1"), false);
    hub.set_room("quotidien", "r_room_1", "g000000000001");

    let args: Dict = serde_json::from_value(json!({
        "title": "Comparatif vols",
        "instructions": "Compare les options de vols pour les vacances du salon."
    }))
    .unwrap();
    let res = CALL_SESSION
        .scope(Some("room_hidden_s1".into()), jobs::start_tool(Some(&board), &quotidien, &args))
        .await
        .unwrap();
    assert_eq!(res.get("isError"), Some(&json!(false)), "start_task should succeed: {res:?}");

    let [task] = jobs::tasks(&config).try_into().expect("one task created");
    let from_session = task.get("from_session").and_then(Value::as_str);
    let launched_session = task.get("launched").and_then(|l| l.get("session")).and_then(Value::as_str);
    let seen_from_main = jobs::launched_from(&config, "quotidien", &["botchat-main".into()], true);
    assert!(
        from_session != Some("room_hidden_s1") && launched_session != Some("room_hidden_s1") && seen_from_main.len() == 1,
        "R6 regression: start_task from a room turn leaked hidden room session into from_session={from_session:?}, \
         launched.session={launched_session:?}, launched_from(main).len()={}",
        seen_from_main.len()
    );
}

/// F2b — Regression in R6 (`jobs::caller_session`): a routine (`Kind::Routine`, hidden thread, `st.background = true`)
/// calls `message_agent(target="bip/coach", start=true, back=true)` with `_meta` (`CALL_SESSION`).
/// Because a routine is not in `jobs/t*.json` (`mine == None`) and `caller_session` returns `CALL_SESSION` before
/// checking `is_bg`, `report_to.session` and `launched.session` get the hidden routine session instead of `None` (main).
#[tokio::test]
async fn message_agent_back_from_routine_does_not_leak_hidden_routine_session() {
    let url = spawn_fake(Router::new().fallback(mini_hermes).with_state(MiniHermes::default())).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, quotidien, _) = setup(dir.path(), &url);
    bipbridge::rules::change(&config, |r| {
        r.write = bipbridge::rules::Mode::All;
    })
    .unwrap();
    let app = TestApp::new(config.clone());

    // Watch a routine turn in RunHub (exactly as background_turn.rs:617-621 does for Kind::Routine:
    // end_push=false, unattended=true, background=true)
    let _sub = app.app.state.hub.watch(&quotidien, "r_routine_1", Some("routine_hidden_s1"), false);
    app.app.state.hub.mark_unattended("quotidien", "r_routine_1");
    app.app.state.hub.mark_background("quotidien", "r_routine_1");

    let args: Dict = serde_json::from_value(json!({
        "target": "bip/coach",
        "start": true,
        "back": true,
        "message": "Prepare le bilan sportif de la semaine pour la personne."
    }))
    .unwrap();
    let called = CALL_SESSION
        .scope(
            Some("routine_hidden_s1".into()),
            agent_messages::launch(&app.app.state, &quotidien, &args, false),
        )
        .await;
    assert_eq!(called.result.get("isError"), Some(&json!(false)), "launch should succeed: {:?}", called.result);

    let [task] = jobs::tasks(&config).try_into().expect("one task created on coach");
    let report_session = task.get("report_to").and_then(|r| r.get("session")).and_then(Value::as_str);
    let launched_session = task.get("launched").and_then(|l| l.get("session")).and_then(Value::as_str);
    let seen_from_main = jobs::launched_from(&config, "quotidien", &["botchat-main".into()], true);
    assert!(
        report_session != Some("routine_hidden_s1") && launched_session != Some("routine_hidden_s1") && seen_from_main.len() == 1,
        "R6 regression: message_agent(start=true, back=true) from a routine leaked hidden routine session into \
         report_to.session={report_session:?}, launched.session={launched_session:?}, launched_from(main).len()={}",
        seen_from_main.len()
    );
}
