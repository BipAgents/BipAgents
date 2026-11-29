//! Independent confirmation review #3 of bridge-work-1-2 (c5b92d52e, 29/11): red tests proving the residual
//! F2 routine hidden-session leaks in `jobs::caller_session` (card-resumed `Kind::Card` routine turn and Hermes
//! `cron_*` routine session; red on c5b92d52e, green after bridge-work-fix4-1-2).

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::Router;
use bipbridge::agent_messages;
use bipbridge::config::{parse_config, AgentConfig, Config, SharedConfig};
use bipbridge::hermes::HermesClient;
use bipbridge::jobs::{self, Jobs};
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

/// F2-res1 — A bridge routine (`routines.rs`) runs in a hidden thread (`threads.adopt(..., "routine", hidden=true)`,
/// saved in `routines.json` as `last_session`), asks a card, and finishes. When the person answers the card,
/// `card_place.rs:1150-1152` resumes that hidden routine session with `Kind::Card` (`Kind::Card.long() == false`, so
/// `st.background == false`, `st.unattended == true`, `st.room_id == None`, `st.guest == false`).
/// Calling `start_task` (with or without `_meta`) leaks `routine_hidden_s1` into `from_session` and `launched.session`,
/// hiding `hand_back` in the hidden routine thread and leaving `launched_from(main)` empty (`pending.tasks == 0`,
/// main's Stop misses it).
#[tokio::test]
async fn start_task_from_card_resumed_routine_does_not_leak_hidden_routine_session() {
    let url = spawn_fake(Router::new().fallback(mini_hermes).with_state(MiniHermes::default())).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, quotidien, _) = setup(dir.path(), &url);
    let hermes = HermesClient::new(reqwest::Client::new());
    let hub = Arc::new(RunHub::new(hermes.clone(), None, 1000, None));
    let board = Arc::new(Jobs::new(SharedConfig::new(config.clone()), hermes, Some(hub.clone()), None, None));

    // Persist routine with its hidden `last_session` in routines.json (as routines.rs:1781 writes after the run)
    std::fs::create_dir_all(config.data_dir()).unwrap();
    std::fs::write(
        PathBuf::from(config.data_dir()).join("routines.json"),
        serde_json::to_vec(&json!({
            "routines": [{
                "id": "r000000000001",
                "agent": "quotidien",
                "name": "Tri de nuit",
                "prompt": "Trie mes factures.",
                "schedule": {"kind": "interval", "minutes": 60},
                "last_session": "routine_hidden_s1"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(bipbridge::routines::load(&config).routines[0].last_session, "routine_hidden_s1");

    // Previous Kind::Routine run finished; now card_place.rs:1152 resumes `routine_hidden_s1` with Kind::Card
    // (background_turn.rs:617-622: end_push=false, unattended=true, background=false because Kind::Card.long()==false)
    let prev = hub.watch(&quotidien, "r_routine_prev", Some("routine_hidden_s1"), false);
    hub.mark_unattended("quotidien", "r_routine_prev");
    hub.mark_background("quotidien", "r_routine_prev");
    prev.state.lock().unwrap().finished = true;

    let _card_sub = hub.watch(&quotidien, "r_card_resume_1", Some("routine_hidden_s1"), false);
    hub.mark_unattended("quotidien", "r_card_resume_1");

    let args: Dict = serde_json::from_value(json!({
        "title": "Factures du mois",
        "instructions": "Classe et resume les factures approuvees pendant la routine."
    }))
    .unwrap();
    let res = CALL_SESSION
        .scope(Some("routine_hidden_s1".into()), jobs::start_tool(Some(&board), &quotidien, &args))
        .await
        .unwrap();
    assert_eq!(res.get("isError"), Some(&json!(false)), "start_task should succeed: {res:?}");

    let [task] = jobs::tasks(&config).try_into().expect("one task created");
    let from_session = task.get("from_session").and_then(Value::as_str);
    let launched_session = task.get("launched").and_then(|l| l.get("session")).and_then(Value::as_str);
    let seen_from_main = jobs::launched_from(&config, "quotidien", &["botchat-main".into()], true);
    assert!(
        from_session != Some("routine_hidden_s1")
            && launched_session != Some("routine_hidden_s1")
            && seen_from_main.len() == 1,
        "F2 residual leak (Kind::Card resumed routine): start_task leaked hidden routine session into \
         from_session={from_session:?}, launched.session={launched_session:?}, launched_from(main).len()={}",
        seen_from_main.len()
    );
}

/// F2-res2 — A Hermes cron routine (`cron_<job>_<date>_<time>`, classified as `("routine", hidden=true)` in
/// `threads/mod.rs:144-148, 547-548`) runs outside `RunHub` (`run == None`). With Hermes patch 0028 (`CALL_SESSION`),
/// both `start_task` and `message_agent(start=true, back=true)` leak the hidden `cron_*` session into `from_session`,
/// `report_to.session`, and `launched.session`, leaving `launched_from(main)` empty.
#[tokio::test]
async fn hermes_cron_routine_does_not_leak_hidden_cron_session() {
    let url = spawn_fake(Router::new().fallback(mini_hermes).with_state(MiniHermes::default())).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, quotidien, _) = setup(dir.path(), &url);
    bipbridge::rules::change(&config, |r| {
        r.write = bipbridge::rules::Mode::All;
    })
    .unwrap();
    let app = TestApp::new(config.clone());
    let cron_sid = "cron_morning_20261129_0800";

    // 1. start_task from a Hermes cron session (no RunHub run)
    let start_args: Dict = serde_json::from_value(json!({
        "title": "Synthese matinale",
        "instructions": "Prepare la synthese des emails recus cette nuit pour la personne."
    }))
    .unwrap();
    let board = jobs::jobs_of(&app.app.state);
    let res = CALL_SESSION
        .scope(Some(cron_sid.into()), jobs::start_tool(Some(&board), &quotidien, &start_args))
        .await
        .unwrap();
    assert_eq!(res.get("isError"), Some(&json!(false)), "start_task should succeed: {res:?}");

    // 2. message_agent(start=true, back=true) from a Hermes cron session (no RunHub run)
    let msg_args: Dict = serde_json::from_value(json!({
        "target": "bip/coach",
        "start": true,
        "back": true,
        "message": "Prepare le bilan sportif de la semaine pour la personne."
    }))
    .unwrap();
    let called = CALL_SESSION
        .scope(Some(cron_sid.into()), agent_messages::launch(&app.app.state, &quotidien, &msg_args, false))
        .await;
    assert_eq!(called.result.get("isError"), Some(&json!(false)), "launch should succeed: {:?}", called.result);

    let all = jobs::tasks(&config);
    assert_eq!(all.len(), 2, "two tasks created");
    let leaked_from: Vec<_> = all.iter().filter(|t| t.get("from_session").and_then(Value::as_str) == Some(cron_sid)).collect();
    let leaked_launched: Vec<_> = all
        .iter()
        .filter(|t| t.get("launched").and_then(|l| l.get("session")).and_then(Value::as_str) == Some(cron_sid))
        .collect();
    let leaked_report: Vec<_> = all
        .iter()
        .filter(|t| t.get("report_to").and_then(|r| r.get("session")).and_then(Value::as_str) == Some(cron_sid))
        .collect();
    let seen_from_main = jobs::launched_from(&config, "quotidien", &["botchat-main".into()], true);
    assert!(
        leaked_from.is_empty() && leaked_launched.is_empty() && leaked_report.is_empty() && seen_from_main.len() == 2,
        "F2 residual leak (Hermes cron session): leaked_from={}, leaked_launched={}, leaked_report={}, \
         launched_from(main).len()={} (expected 2)",
        leaked_from.len(),
        leaked_launched.len(),
        leaked_report.len(),
        seen_from_main.len()
    );
}
