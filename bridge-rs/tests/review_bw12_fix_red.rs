//! Confirmation review of bridge-work-1-2 (8b664933f, 29/11): red tests for the remaining holes in
//! agent_hops.rs and jobs.rs (red on 8b664933f, green after bridge-work-fix2-1-2).

mod common;

use bipbridge::agent_hops;
use bipbridge::config::{parse_config, AgentConfig, Config, SharedConfig};
use bipbridge::hermes::HermesClient;
use bipbridge::jobs::{self, Jobs};
use bipbridge::runs::RunHub;
use bipbridge::Dict;
use common::{config_dict, Urls};
use serde_json::{json, Value};
use std::sync::Arc;

fn setup(dir: &std::path::Path) -> (Config, AgentConfig, AgentConfig) {
    let mut dict = config_dict(dir, &Urls::default());
    dict["agents"]["quotidien"] = json!({"display_name": "Quotidien", "hermes_url": "http://127.0.0.1:9/p/quotidien", "hermes_key": "k"});
    dict["agents"]["coach"] = json!({"display_name": "Coach", "hermes_url": "http://127.0.0.1:9/p/coach", "hermes_key": "k"});
    let config = parse_config(&dict, None).unwrap();
    let quotidien = config.agent(Some("quotidien")).unwrap().clone();
    let coach = config.agent(Some("coach")).unwrap().clone();
    (config, quotidien, coach)
}

fn job(id: &str, agent: &str, state: &str, extra: Value) -> Dict {
    let mut job = json!({
        "id": id, "kind": "task", "agent": agent, "title": "T", "prompt": format!("Travail {id}."),
        "state": state, "created": 1.0, "finished": 2.0,
        "budget_eur": 1.0, "prices": {"input": 1.0, "cached": 0.1, "output": 1.0},
        "tokens": {"input": 0, "output": 0, "cached": 0},
    });
    for (k, v) in extra.as_object().unwrap() {
        job[k] = v.clone();
    }
    job.as_object().unwrap().clone()
}

/// 1. Stop: `stop_launched` writes `stopping: "stopped"` on disk and calls `hermes.stop_run`,
///    but NEVER calls `hub.ask_stop(&owner.name, &run_id)`. Any in-flight `message_agent(start=true)`
///    from that stopping task still sees `stop_asked == false` in both `agent_messages.rs:197` and
///    `jobs::asker_stopped` (`jobs.rs:1092`), so a child task starts behind the person's stop.
#[tokio::test]
async fn stop_launched_marks_the_stopped_tasks_run_in_the_hub() {
    let dir = tempfile::tempdir().unwrap();
    let (config, quotidien, coach) = setup(dir.path());
    let hermes = HermesClient::new(reqwest::Client::new());
    let hub = Arc::new(RunHub::new(hermes.clone(), None, 1000, None));
    let sub = hub.watch(&coach, "r_task_1", Some("task_s"), false);
    let board = Arc::new(Jobs::new(SharedConfig::new(config.clone()), hermes, Some(hub.clone()), None, None));
    let one = job(
        "t0000000000a1",
        "coach",
        "running",
        json!({
            "run_id": "r_task_1", "session_id": "task_s",
            "launched": {"agent": "quotidien", "session": "api_q", "job": null, "run": "r_q"},
        }),
    );
    jobs::save(&config, &one).unwrap();
    let stopped = board.stop_launched(&quotidien, &["api_q".to_string()], false).await;
    assert_eq!(stopped, 1);
    let stop_asked = sub.state.lock().unwrap().stop_asked;
    assert!(stop_asked, "stop_launched never called hub.ask_stop on the stopped task's run");
}

/// 2. Money (`by_agents`): when `run` is `None` (untracked turn / no `_meta` / lost SSE watch),
///    `agent_hops::link_for_task` sets `by_agents = false` even on hops 2..4 of the SAME chain,
///    so `chain_left` counts none of them (each gets full `limit_eur`).
#[test]
fn subsequent_untracked_launches_in_the_same_chain_count_as_by_agents() {
    let a = format!("quotidien-ut-{}", bipbridge::py::uuid4_hex());
    let b = format!("coach-ut-{}", bipbridge::py::uuid4_hex());
    assert!(matches!(agent_hops::step(&a, None, &b, 100.0), agent_hops::Step::Go { hop: 1, .. }));
    let first = agent_hops::link_for_task(&a, None, 100.0);
    assert!(matches!(agent_hops::step(&a, None, &b, 101.0), agent_hops::Step::Go { hop: 2, .. }));
    let second = agent_hops::link_for_task(&a, None, 101.0);
    assert_eq!(second.uid, first.uid);
    assert!(
        second.by_agents,
        "hop 2 in an untracked chain gets by_agents=false, bypassing chain_left: {second:?}"
    );
}

/// 3. Money (`chain_left` vs `trim`): `chain_left` sums only task files still on disk, while
///    `new_task` trims finished tasks past `KEPT_PER_AGENT` (40). Combined with `start_task` from
///    `hand_back` having no hop cap, 55 small finished tasks of 0.02 € each (1.10 € > 1.00 € limit)
///    trim down to 40 (0.80 €), so `chain_left` stays at +0.20 € forever.
#[test]
fn chain_left_does_not_forget_spend_when_old_finished_tasks_are_trimmed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _, coach) = setup(dir.path());
    config.jobs.limit_eur = 0.2; // 1.00 € at home (5x)
    let board = Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None);
    let link = agent_hops::Link {
        key: "r_root".into(),
        uid: "cuid_trim_loop".into(),
        by_agents: true,
        ..Default::default()
    };
    // 55 finished tasks in the same chain, 0.02 € each = 1.10 € total (> 1.00 € limit)
    for n in 0..55u32 {
        let mut t = board.new_task(&coach, &format!("Etape {n}"), &format!("Fais l'etape {n}."), None, "asked", None).unwrap();
        t.insert("state".into(), json!("done"));
        t.insert("finished".into(), json!(1000.0 + f64::from(n)));
        t.insert("chain".into(), link.to_value());
        t.insert("prices".into(), json!({"input": 1.0, "cached": 0.1, "output": 1.0}));
        t.insert("tokens".into(), json!({"input": 20_000, "output": 0, "cached": 0})); // 0.02 €
        jobs::save(&config, &t).unwrap();
    }
    // one more trim (as the 56th `create_launched` does via `new_task`)
    let _ = board.new_task(&coach, "Etape 55", "Fais l'etape 55.", None, "asked", None).unwrap();
    let left = jobs::chain_left(&config, "cuid_trim_loop");
    assert!(
        left <= 0.0,
        "after 1.10 € spent across 55 tasks in one chain (limit 1.00 €), chain_left still reports {left:.2} € left"
    );
}
