//! Port of bridge/tests/test_jobs.py: background tasks run in their own conversation of a fake Hermes, stopped at
//! their hidden limit (1.2: over, never paused for more), stopped with their conversation, followed again after a
//! restart; no route any more.

mod common;

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use bipbridge::config::{parse_config, AgentConfig, Config, SharedConfig};
use bipbridge::hermes::HermesClient;
use bipbridge::jobs::{self, Jobs, TellJob};
use bipbridge::runs::RunHub;
use bipbridge::Dict;
use common::{config_dict, spawn_fake, Urls};
use serde_json::{json, Map, Value};

/// A gateway with one conversation at a time: each poll of its counters adds `step` input tokens while a run goes
/// on; a run ends after `rounds` polls of its status, or when stopped.
#[derive(Default)]
struct Gateway {
    rounds: u32,
    step: i64,
    output: String,
    requests: Vec<(String, String, Option<Value>)>,
    runs: Map<String, Value>,
    counters: [i64; 3],
    messages: Vec<Value>,
    forget_runs: bool,
    failure: Option<String>,
    /// What each run streams on `/events` (`model.usage`, `tool.started`…), then `run.cancelled` once stopped.
    events: Vec<Value>,
}

type Fake = Arc<Mutex<Gateway>>;

async fn handle(State(fake): State<Fake>, request: Request) -> Response {
    let method = request.method().to_string();
    let full = request.uri().path().to_string();
    let bytes: Bytes = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
    let body: Option<Value> = if bytes.is_empty() { None } else { serde_json::from_slice(&bytes).ok() };
    let mut g = fake.lock().unwrap();
    g.requests.push((method.clone(), full.clone(), body.clone()));
    let path = full.strip_prefix("/p/coach").unwrap_or(&full).to_string();
    let parts: Vec<&str> = path.split('/').collect();
    if method == "POST" && path == "/api/sessions" {
        return Json(json!({"session": {"id": "s1", "title": body.unwrap()["title"]}})).into_response();
    }
    if method == "GET" && path == "/api/sessions/s1" {
        if g.runs.values().any(|r| r["status"] == "running") {
            g.counters[0] += g.step;
            g.counters[1] += g.step / 20;
        }
        let c = g.counters;
        return Json(
            json!({"session": {"id": "s1", "input_tokens": c[0], "output_tokens": c[1], "cache_read_tokens": c[2]}}),
        )
        .into_response();
    }
    if method == "GET" && path == "/api/sessions/s1/messages" {
        return Json(json!({"messages": g.messages})).into_response();
    }
    if method == "POST" && path == "/v1/runs" {
        let run_id = format!("r{}", g.runs.len() + 1);
        g.runs.insert(run_id.clone(), json!({"status": "running", "polls": 0, "input": body.unwrap()["input"]}));
        return (StatusCode::ACCEPTED, Json(json!({"run_id": run_id, "status": "started"}))).into_response();
    }
    if method == "GET" && path.ends_with("/events") {
        let (id, events) = (parts[3].to_string(), g.events.clone());
        drop(g);
        let fake = fake.clone();
        let stream = async_stream::stream! {
            for event in events {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                yield Ok::<_, std::io::Error>(Bytes::from(format!("data: {event}\n\n")));
            }
            for _ in 0..300 {
                if fake.lock().unwrap().runs[&id]["status"] != "running" {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            yield Ok(Bytes::from(format!("data: {}\n\n", json!({"event": "run.cancelled", "run_id": id}))));
        };
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from_stream(stream))
            .unwrap();
    }
    if method == "POST" && path.ends_with("/stop") {
        g.runs[parts[3]]["status"] = json!("cancelled");
        return Json(json!({"status": "stopping"})).into_response();
    }
    if method == "GET" && path.starts_with("/v1/runs/") {
        let failure = g.failure.clone();
        let (rounds, forget, output) = (g.rounds, g.forget_runs, g.output.clone());
        let Some(run) = g.runs.get_mut(parts[3]).filter(|_| !forget) else {
            return (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response();
        };
        let polls = run["polls"].as_u64().unwrap() + 1;
        run["polls"] = json!(polls);
        if run["status"] == "running" && polls >= rounds as u64 {
            if let Some(error) = failure {
                run["status"] = json!("failed");
                return Json(json!({"status": "failed", "error": error, "output": output})).into_response();
            }
            run["status"] = json!("completed");
            return Json(json!({"status": "completed", "output": output, "usage": {"input_tokens": 100_000, "output_tokens": 5_000}}))
                .into_response();
        }
        return Json(json!({"status": run["status"]})).into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn gateway(rounds: u32, step: i64) -> (Fake, String) {
    let fake: Fake = Arc::new(Mutex::new(Gateway {
        rounds,
        step,
        output: "Rapport : trois écoles comparées, page « Écoles ».".into(),
        ..Default::default()
    }));
    let url = spawn_fake(Router::new().fallback(any(handle)).with_state(fake.clone())).await;
    (fake, url)
}

type Told = Arc<Mutex<Vec<(String, Option<String>, String, String)>>>;

fn setup(dir: &std::path::Path, url: &str) -> (Config, AgentConfig) {
    let mut dict = config_dict(dir, &Urls::default());
    dict["agents"]["coach"] =
        json!({"display_name": "Coach", "hermes_url": format!("{url}/p/coach"), "hermes_key": "k"});
    let mut config = parse_config(&dict, None).unwrap();
    config.browser.language = "fr-FR".into(); // a French place: its pushes in French (names.rs)
    let agent = config.agent(Some("coach")).unwrap().clone();
    (config, agent)
}

fn board(config: &Config, told: Option<&Told>) -> Arc<Jobs> {
    let mut jobs =
        Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None);
    jobs.poll = 0.01;
    if let Some(told) = told {
        let told = told.clone();
        let tell: TellJob = Arc::new(move |agent, session, line, _job, body| {
            told.lock().unwrap().push((agent, session, line, body));
            Box::pin(async {})
        });
        jobs.tell = Some(tell);
    }
    Arc::new(jobs)
}

/// A task run's words, without its time line and its rules' note (every run of a task carries them).
fn words(input: &Value) -> String {
    let text = common::without_now(input.as_str().unwrap());
    let (words, rules) = text.split_once("\n\n<!--bip:task-rules\n").expect("the task's rules in its message");
    assert!(rules.ends_with("\n-->"));
    words.to_string()
}

fn id_of(job: &Dict) -> String {
    job["id"].as_str().unwrap().to_string()
}

/// A task started now, from no conversation (it reports to the agent's main one), under the place's hidden limit
/// (`limited`).
async fn create(board: &Arc<Jobs>, agent: &AgentConfig, title: &str, prompt: &str) -> anyhow::Result<Dict> {
    board.create_from(agent, title, prompt, None, "asked", None).await
}

/// The task as the bridge keeps it, in its view's shape (no route shows it since 1.2).
fn view(board: &Jobs, id: &str) -> Dict {
    jobs::task_view(&jobs::load(&board.config.get(), id).expect("the task is kept"))
}

/// The place's hidden limit set so that a task here (a home install: `HOME_LIMIT_SCALE` times it) may take `euros`.
fn limited(config: &mut Config, euros: f64) {
    config.jobs.limit_eur = euros / jobs::limit_scale(false);
}

/// The tests' own cleanup of a task (`DELETE /v1/jobs/{id}` before 1.2): its file and its own browser gone; its
/// watch ends with its file.
async fn forget(config: &Config, agent: &AgentConfig, id: &str) {
    let _ = std::fs::remove_file(std::path::Path::new(&config.data_dir()).join("jobs").join(format!("{id}.json")));
    bipbridge::browsers::remove_task(config, &agent.name, id).await;
}

#[tokio::test]
async fn a_task_runs_in_its_own_conversation_and_ends_with_its_report() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(3, 40_000).await;
    let (config, agent) = setup(dir.path(), &url);
    let told: Told = Default::default();
    let board = board(&config, Some(&told));
    let job = board
        .create_from(&agent, "Écoles du quartier", "Compare les trois écoles près de chez nous.", Some("research"), "asked", None)
        .await
        .unwrap();
    assert_eq!((job["state"].as_str(), job["session_id"].as_str()), (Some("running"), Some("s1")));
    board.wait(&id_of(&job)).await;
    let done = view(&board, &id_of(&job));
    assert_eq!(done["state"], "done");
    assert!(done["report"].as_str().unwrap().starts_with("Rapport"));
    // The run's own usage at the end, not the counters' guess.
    assert_eq!(done["tokens"], json!({"input": 100_000, "output": 5_000, "cached": 0}));
    let posted: Vec<Value> = fake
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, _, _)| m == "POST")
        .map(|(_, _, b)| b.clone().unwrap_or(Value::Null))
        .collect();
    assert_eq!(posted[0]["title"], "🧩 Écoles du quartier");
    assert_eq!(posted[1]["session_id"], "s1");
    // the rules in the message, the system prompt the conversations' own (background_turn.rs, cache audit #2)
    assert!(posted[1].get("instructions").is_none(), "{}", posted[1]);
    let input = common::without_now(posted[1]["input"].as_str().unwrap());
    assert!(input.starts_with("Écoles du quartier\n\nCompare"));
    // its few key comments' rule after its own (key_comments.rs)
    let rules = format!("{}\n{}", jobs::INSTRUCTIONS, bipbridge::key_comments::RULE);
    assert!(input.ends_with(&format!("<!--bip:task-rules\n{rules}\n-->")), "{input}");
    // no push of a task's own (1.2): its result is the agent's message in its conversation (handback.rs), and this
    // board has none to hand it back to
    assert!(told.lock().unwrap().is_empty(), "{:?}", told.lock().unwrap());
    let listed = jobs::tasks(&config);
    assert_eq!(listed[0]["id"], json!(id_of(&job)));
    assert!(!done.contains_key("base") && !done.contains_key("run_id"));
}

/// 1.2 (Alex 28/11): a hidden, hard limit; at it the task is over (« limit »), never paused for a « Continuer ».
#[tokio::test]
async fn a_task_stops_at_its_hidden_limit_and_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(50, 60_000).await;
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.05);
    let told: Told = Default::default();
    let board = board(&config, Some(&told));
    let job = create(&board, &agent, "Gros tri", "Range tout.").await.unwrap();
    let id = id_of(&job);
    board.wait(&id).await;
    let over = view(&board, &id);
    assert_eq!((over["state"].as_str(), over["reason"].as_str()), (Some("done"), Some("limit")));
    assert!(fake
        .lock()
        .unwrap()
        .requests
        .iter()
        .any(|(m, p, b)| m == "POST" && p == "/p/coach/v1/runs/r1/stop" && b.is_none()));
    assert!(over["tokens"]["input"].as_i64().unwrap() >= 100_000 * 20 / 21); // counted from the conversation's counters
    assert!(told.lock().unwrap().is_empty(), "no « Tâche de fond en pause »");
    // nothing to go on with: it is over
    assert!(board.resume(&id).await.unwrap_err().downcast_ref::<jobs::JobError>().is_some());
    assert_eq!(fake.lock().unwrap().runs.len(), 1);
}

/// The stop of the conversation a task came from stops it (`stop_launched`, threads/send.rs): over, nothing told.
#[tokio::test]
async fn the_stop_of_its_conversation_stops_a_task() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1000, 10).await;
    let (config, agent) = setup(dir.path(), &url);
    let board = board(&config, None);
    let mine = board.create_from(&agent, "Long", "Fais-le.", None, "asked", Some("api_c")).await.unwrap();
    let other = board.create_from(&agent, "Ailleurs", "Fais-le aussi.", None, "asked", Some("api_d")).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(board.stop_launched(&agent, &["api_c".to_string()], false).await, 1);
    board.wait(&id_of(&mine)).await;
    let stopped = view(&board, &id_of(&mine));
    assert_eq!((stopped["state"].as_str(), stopped["reason"].as_str()), (Some("done"), Some("stopped")));
    assert_eq!(fake.lock().unwrap().runs["r1"]["status"], "cancelled");
    assert_eq!(view(&board, &id_of(&other))["state"], "running", "another conversation's task goes on");
    assert!(board.resume(&id_of(&mine)).await.is_err(), "nothing goes on behind a stop");
    // the main conversation's stop takes what came from nowhere too
    let nowhere = create(&board, &agent, "Sans conversation", "Fais-le.").await.unwrap();
    assert_eq!(board.stop_launched(&agent, &["api_main".to_string()], true).await, 1);
    board.wait(&id_of(&nowhere)).await;
    assert_eq!(view(&board, &id_of(&nowhere))["reason"], "stopped");
    forget(&config, &agent, &id_of(&other)).await;
}

#[tokio::test]
async fn after_a_restart_a_finished_run_is_read_from_its_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1000, 40_000).await;
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 50.0);
    let first = board(&config, None);
    let job = create(&first, &agent, "Recherche", "Cherche.").await.unwrap();
    let id = id_of(&job);
    first.stop_followers(); // the bridge stops
    {
        let mut g = fake.lock().unwrap();
        g.forget_runs = true; // Hermes restarted meanwhile: the run is gone, its turns stay
        g.messages = vec![
            json!({"role": "user", "content": "Recherche\n\nCherche."}),
            json!({"role": "assistant", "content": "Voici le rapport."}),
        ];
    }
    let again = board(&config, None);
    assert_eq!(again.clone().resume_following().await, 1);
    again.wait(&id).await;
    let read = view(&again, &id);
    assert_eq!((read["state"].as_str(), read["report"].as_str()), (Some("done"), Some("Voici le rapport.")));
}

/// 1.2: the tasks' routes are gone with their screens (the apps 1.0 and 1.1 must update).
#[tokio::test]
async fn the_tasks_routes_are_gone() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::TestApp::new(common::config(dir.path(), &Urls::default()));
    let (k, v) = common::auth();
    // the 1.1 apps still read the list: an empty one, never a 404 (Alex's decision A, 1/12: Android 1.1 broke on it)
    let list = app.request("GET", "/v1/jobs", &[(k, &v)], None).await;
    assert_eq!(list.status.as_u16(), 200);
    assert_eq!(list.json(), serde_json::json!({"jobs": []}));
    for (method, path) in [("POST", "/v1/agents/wellness/jobs"), ("POST", "/v1/jobs/t000000000000/pause"),
                           ("POST", "/v1/jobs/t000000000000/resume"), ("POST", "/v1/jobs/t000000000000/start"),
                           ("POST", "/v1/jobs/t000000000000/seen"), ("DELETE", "/v1/jobs/t000000000000")] {
        let answer = app.request(method, path, &[(k, &v)], None).await;
        assert!([404, 405].contains(&answer.status.as_u16()), "{method} {path}: {}", answer.status);
    }
}

fn with_handback(config: &Config, told: &Told) -> Arc<Jobs> {
    let board = board(config, Some(told));
    let mut jobs = Arc::try_unwrap(board).ok().unwrap();
    let mut handback = bipbridge::background_turn::Pipeline::new(
        SharedConfig::new(config.clone()),
        HermesClient::new(reqwest::Client::new()),
    );
    handback.poll = 0.01;
    jobs.handback = Some(Arc::new(handback));
    Arc::new(jobs)
}

fn posted_runs(fake: &Fake) -> Vec<Value> {
    fake.lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "POST" && p == "/p/coach/v1/runs")
        .map(|(_, _, b)| b.clone().unwrap_or(Value::Null))
        .collect()
}

/// 2026-10-25: a task started from a conversation ends with the agent's own message there (fed with the report, the
/// full report kept as a page and linked), not only a push towards the task's conversation.
#[tokio::test]
async fn a_finished_task_is_handed_back_to_the_conversation_it_came_from() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(3, 40_000).await;
    fake.lock().unwrap().output =
        "J'ai comparé les écoles.\n\n- **Jules Ferry** : la plus proche\n- Pasteur : cantine bio\n\
- Curie : classes de 22"
            .into();
    let (config, agent) = setup(dir.path(), &url);
    let told: Told = Default::default();
    let board = with_handback(&config, &told);
    let job =
        board.create_from(&agent, "Écoles", "Compare les écoles.", None, "asked", Some("api_c")).await.unwrap();
    let id = id_of(&job);
    assert_eq!(job["from_session"], "api_c");
    board.wait(&id).await;
    let runs = posted_runs(&fake);
    assert_eq!(runs.len(), 2);
    let turn = &runs[1];
    assert_eq!(turn["session_id"], "api_c");
    // its rules in the note, the system prompt (and the conversation's prompt cache) untouched
    assert!(turn.get("instructions").is_none(), "{turn}");
    let note = &common::without_now(turn["input"].as_str().unwrap());
    // the message is the result itself (04/12, Alex: no report to open): no page in it, the report's words to write
    assert!(note.contains(bipbridge::handback::INSTRUCTIONS));
    let page = format!("/bipagents/pages/coach/rapport-{id}.html");
    assert!(note.starts_with("<!--bip:task\nYour background work « Écoles » is finished."), "{note}");
    assert!(note.contains("- Pasteur : cantine bio") && !note.contains("MEDIA:") && note.ends_with("-->"), "{note}");
    // the report page, still in the agent's pages (never attached to the message)
    let kept = dir.path().join(format!("data/agent-pages/coach/rapport-{id}.html"));
    let html = std::fs::read_to_string(kept).unwrap();
    assert!(html.contains("<li><strong>Jules Ferry</strong> : la plus proche</li>"));
    let done = jobs::load(&config, &id).unwrap();
    assert_eq!(done["state"], "done");
    assert_eq!(done["handed_back"]["by_agent"], true);
    assert_eq!(done["handed_back"]["links"], json!([]));
    assert_eq!(done["handed_back"]["report_page"], json!(page));
    // the turn's tokens are the task's too (its usage: 100,000 read, 5,000 written), each where it belongs: until 27/11
    // its 105,000 all went in as input, its answer at the input price
    assert_eq!(done["tokens"]["input"], 200_000);
    assert_eq!(done["tokens"]["output"], 10_000);
    // no « Tâche de fond terminée » push towards the task's own conversation: the message is the news
    assert!(told.lock().unwrap().is_empty());
}

/// 2026-10-31 (Alex's « Vérifier restaurants étoilés près du Pyla »): a task that made its own page delivers that page
/// alone — no « Rapport — » page beside it — and the agent's message only introduces it (one message, one version).
#[tokio::test]
async fn a_task_that_made_its_page_is_handed_back_with_that_page_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(3, 40_000).await;
    fake.lock().unwrap().output = "Vérification terminée : 3 tables étoilées.\n\n- Le Patio, Arcachon\n- Nacre, Arès\n\
MEDIA:/bipagents/pages/coach/tables-etoilees.html"
        .into();
    let (config, agent) = setup(dir.path(), &url);
    let told: Told = Default::default();
    let board = with_handback(&config, &told);
    let job = board
        .create_from(&agent, "Vérifier les tables", "Vérifie.", None, "asked", Some("api_c"))
        .await
        .unwrap();
    let id = id_of(&job);
    board.wait(&id).await;
    let runs = posted_runs(&fake);
    let note = &common::without_now(runs[1]["input"].as_str().unwrap());
    assert!(note.contains(bipbridge::handback::PAGE_INSTRUCTIONS), "{note}");
    assert!(note.contains("End your message with these lines:\nMEDIA:/bipagents/pages/coach/tables-etoilees.html\n-->"));
    assert!(!note.contains("rapport-"), "{note}");
    assert!(!dir.path().join(format!("data/agent-pages/coach/rapport-{id}.html")).exists());
    let done = jobs::load(&config, &id).unwrap();
    assert_eq!(done["handed_back"]["links"], json!(["/bipagents/pages/coach/tables-etoilees.html"]));
}

/// 2026-10-26: a task that ended with its budget (nearly) spent still gets the agent's own message (it used to get the
/// template, ids and all); only one far past it (`OVERRUN_MAX`) does not.
#[tokio::test]
async fn a_task_ending_at_its_budget_is_still_handed_back_by_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(3, 40_000).await;
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.0605);
    let told: Told = Default::default();
    let board = with_handback(&config, &told);
    let job = board.create_from(&agent, "Écoles", "Compare.", None, "asked", Some("api_c")).await.unwrap();
    let id = id_of(&job);
    board.wait(&id).await;
    assert_eq!(posted_runs(&fake).len(), 2, "the agent's turn, past the budget");
    let done = jobs::load(&config, &id).unwrap();
    assert_eq!((done["state"].as_str(), done["handed_back"]["by_agent"].as_bool()), (Some("done"), Some(true)));
    assert_eq!(done["handed_back"]["why"], Value::Null);
    // without a conversation to go back to: its agent's main one (none here, no threads: nothing told, never a
    // task's push of its own)
    let other = create(&board, &agent, "Autre", "Encore.").await.unwrap();
    board.wait(&id_of(&other)).await;
    assert!(told.lock().unwrap().is_empty());
}

/// 1.2 (Alex 28/11): « à la limite, l'agent s'arrête et dit en une ligne ce qu'il a trouvé »: its turn in the
/// conversation that asked, told what it found so far and to write ONE line; no report page.
#[tokio::test]
async fn a_task_over_at_its_limit_says_in_one_line_what_it_found() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(50, 60_000).await;
    fake.lock().unwrap().output = "J'ai trouvé deux mutuelles : Alan et MGEN.".into();
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.05);
    let told: Told = Default::default();
    let board = with_handback(&config, &told);
    let job = board.create_from(&agent, "Mutuelles", "Compare dix mutuelles.", None, "asked", Some("api_c")).await.unwrap();
    let id = id_of(&job);
    board.wait(&id).await;
    let runs = posted_runs(&fake);
    assert_eq!(runs.len(), 2, "the task, then the agent's one line");
    assert_eq!(runs[1]["session_id"], "api_c");
    let note = common::without_now(runs[1]["input"].as_str().unwrap());
    assert!(note.starts_with("<!--bip:task-limit\nYour background work « Mutuelles » stopped before its end: it reached \
the most it may spend."), "{note}");
    assert!(note.contains("Write ONE line to your person now") && note.contains("no amount"), "{note}");
    assert!(!note.contains('€') || note.contains("no amount"), "never an amount but the rule's word: {note}");
    let done = jobs::load(&config, &id).unwrap();
    assert_eq!((done["state"].as_str(), done["reason"].as_str()), (Some("done"), Some("limit")));
    assert_eq!(done["handed_back"]["by_agent"], true);
    assert!(!dir.path().join(format!("data/agent-pages/coach/rapport-{id}.html")).exists(), "no report page");
    assert!(told.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_month_s_credit_used_stops_a_task_after_its_step_refuses_new_ones_and_resumes_it_when_back() {
    // credit.rs (Alex 2026-10-26): no wall for conversations, but background tasks pause while the credit is used.
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1000, 10).await;
    let (config, agent) = setup(dir.path(), &url);
    let credit = dir.path().join("credit.json");
    let mut jobs =
        Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None);
    jobs.poll = 0.01;
    jobs.credit_file = Some(credit.clone());
    let board = Arc::new(jobs);
    let job = create(&board, &agent, "Long", "Fais-le.").await.unwrap();
    let id = id_of(&job);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    std::fs::write(&credit, json!({"state": "full", "resumes": 4.0e9}).to_string()).unwrap();
    board.wait(&id).await;
    let paused = view(&board, &id);
    assert_eq!((paused["state"].as_str(), paused["reason"].as_str()), (Some("paused"), Some("credit")));
    assert_eq!(fake.lock().unwrap().runs["r1"]["status"], "cancelled");
    // no new task meanwhile, said plainly
    let refused = create(&board, &agent, "Autre", "Encore.").await.unwrap_err();
    assert!(refused.to_string().contains("credit is used up"), "{refused}");
    // a stale file (its new month come) pauses nothing; the credit back: the task goes on by itself
    std::fs::write(&credit, json!({"state": "full", "resumes": 1.0}).to_string()).unwrap();
    assert!(!board.credit_used());
    std::fs::write(&credit, json!({"state": "ok"}).to_string()).unwrap();
    board.resume_after_credit(&config).await;
    assert_eq!(words(&fake.lock().unwrap().runs["r2"]["input"]), jobs::CONTINUE);
    assert_eq!(view(&board, &id)["state"], "running");
    forget(&config, &agent, &id).await;
}

/// 2026-10-31, Alex's home install: a task spent about twice its budget (« 0,071 € dépensés · au plus 0,037 € »).
/// Hermes writes a conversation's counters only at a run's end (its token counts are queued and drained when the turn
/// is saved), so the bridge, reading them every few seconds, saw nothing move and the run went on to its end. With
/// Hermes patch 0020 each model call's real tokens come on the run's stream: the hub stops the run before a call that
/// would pass what is left of the budget, and the task pauses at its budget with those tokens.
#[tokio::test]
async fn a_task_is_stopped_on_its_real_tokens_before_a_call_past_its_budget() {
    let usage = |call: u32, input: i64, total_in: i64, total_out: i64| {
        json!({"event": "model.usage", "call": call, "input_tokens": input, "output_tokens": 300,
               "totals": {"input_tokens": total_in, "output_tokens": total_out, "cache_read_tokens": 1_000}})
    };
    let step = |file: &str| json!({"event": "tool.started", "tool": "read_file", "preview": file});
    let dir = tempfile::tempdir().unwrap();
    // counters that never move while the run goes on, as Hermes' own; the run would go on for ever
    let (fake, url) = gateway(10_000, 0).await;
    fake.lock().unwrap().events = vec![
        usage(1, 20_000, 20_000, 300),
        step("a.md"),
        usage(2, 35_000, 55_000, 600),
        step("b.md"),
        usage(3, 40_000, 95_000, 900),
        step("c.md"),
    ];
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.05);
    let hub = Arc::new(RunHub::new(HermesClient::new(reqwest::Client::new()), None, 7200, None));
    let mut board =
        Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), Some(hub), None, None);
    board.poll = 0.05;
    let board = Arc::new(board);
    let job = create(&board, &agent, "Analyse interview", "Résume l'interview.").await.unwrap();
    let id = id_of(&job);
    tokio::time::timeout(std::time::Duration::from_secs(20), board.wait(&id)).await.expect("the task stopped");
    let paused = view(&board, &id);
    assert_eq!((paused["state"].as_str(), paused["reason"].as_str()), (Some("done"), Some("limit")), "{paused:?}");
    // after its 2nd call (55.6k, the next reading 35k at least) it goes on; after its 3rd (95.9k, the next 40k) a 4th
    // would pass 100k: stopped as it asks for tools, within its budget
    // at home (the test's HOME) its screens count a cache read a tenth of a fresh token; an offer place shows Hermes' own
    assert_eq!(paused["tokens"], json!({"input": 94_100, "output": 900, "cached": 100, "cache_reads": 1_000}));
    let raw = jobs::load(&config, &id).unwrap();
    assert_eq!(jobs::task_view_on(&raw, true)["tokens"], json!({"input": 95_000, "output": 900, "cached": 1_000}));
    assert!(jobs::spent(&paused) <= 100_000);
    let g = fake.lock().unwrap();
    assert!(g.requests.iter().any(|(m, p, _)| m == "POST" && p == "/p/coach/v1/runs/r1/stop"));
    assert_eq!(g.runs.len(), 1);
}

#[tokio::test]
async fn a_mixed_task_stops_before_a_fifth_flash_call_and_saves_the_real_bill() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(10_000, 0).await;
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.10);
    config.jobs.catalogue = Some((1.0, json!({
        "default":"nano", "models":[{"id":"nano","input_eur_per_mtok":0.1,"output_eur_per_mtok":0.3}],
        "offer_model":{"id":"nano","vision":false,"input_eur_per_mtok":0.1,"output_eur_per_mtok":0.3,
            "navigation_model":{"id":"flash","input_eur_per_mtok":0.2,"output_eur_per_mtok":0.6}}
    })));
    let flash = json!({"input":0.2,"cached":0.2,"output":0.6});
    let mut events = Vec::new();
    for step in 0..=4 {
        let input = if step == 0 { 50_000 } else { 100_000 };
        events.push(json!({"event":"model.usage","call":step+1,"input_tokens":input,
            "totals":{"input_tokens":50_000 + step*100_000,"output_tokens":0,"cache_read_tokens":0,
                "navigation_usage":{"prices":flash,"input":step*100_000,"cached":0,"output":0,
                    "last_input":if step == 0 { 0 } else { input }}}}));
        events.push(json!({"event":"tool.started","tool":"mcp__stealth__navigate","preview":step.to_string()}));
    }
    fake.lock().unwrap().events = events;
    let client = HermesClient::new(reqwest::Client::new());
    let hub = Arc::new(RunHub::new(client.clone(), None, 7200, None));
    let mut board = Jobs::new(SharedConfig::new(config.clone()), client, Some(hub), None, None);
    board.poll = 0.05;
    let board = Arc::new(board);
    let id = id_of(&create(&board, &agent, "Shopping", "Compare prices.").await.unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(20), board.wait(&id)).await.expect("the task stopped");
    let saved = jobs::load(&config, &id).unwrap();
    assert_eq!(saved["reason"], "limit");
    assert_eq!(saved["budget_eur"], 0.10);
    assert_eq!(saved["tokens"]["input"], 450_000);
    assert!((saved["eur"].as_f64().unwrap() - 0.085).abs() < 1e-6);
    assert_eq!(fake.lock().unwrap().runs["r1"]["status"], "cancelled");
}

/// Without patch 0020 (no `model.usage`) and with Hermes' counters still until the run's end, nothing tells the bridge
/// a run's tokens before it ends: it is counted at its end, with its own usage, past its budget. Kept to say why the
/// stop needs Hermes 0020 (the installer's patches).
#[tokio::test]
async fn without_real_tokens_a_run_is_counted_at_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(4, 0).await;
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.025);
    let board = board(&config, None);
    let job = create(&board, &agent, "Analyse interview", "Résume l'interview.").await.unwrap();
    board.wait(&id_of(&job)).await;
    let done = view(&board, &id_of(&job));
    assert_eq!(done["state"], "done");
    assert_eq!(jobs::spent(&done), 105_000, "its usage at the end, twice its budget");
    assert!(!fake.lock().unwrap().requests.iter().any(|(_, p, _)| p.ends_with("/stop")));
}

/// Cache audit #2 (2026-11-03): a turn taken without the person gets the same system prompt as the agent's
/// conversations, so its request carries no run instructions, whatever starts it (background_turn.rs); what the turn
/// must know is in its message. Same keys as a conversation's run (`input`, `session_id`), a task's thinking level
/// aside (`model_options`, not part of the prompt).
#[tokio::test]
async fn every_background_turn_keeps_the_conversations_system_prompt() {
    use bipbridge::background_turn::{Kind, Pipeline, Turn};
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1, 10).await;
    let (config, agent) = setup(dir.path(), &url);
    let mut pipeline = Pipeline::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()));
    pipeline.poll = 0.01;
    for kind in [Kind::Handback, Kind::Trigger, Kind::Watcher, Kind::Task] {
        let mut turn = Turn::new(&agent, kind, "api_c", format!("<!--bip:{} note -->", kind.as_str()));
        turn.max_seconds = 5.0;
        let ran = pipeline.run(&turn).await.unwrap();
        assert_eq!(ran.session, "api_c", "{kind:?}");
    }
    let runs = posted_runs(&fake);
    assert_eq!(runs.len(), 4);
    for run in &runs {
        let mut keys: Vec<&str> =
            run.as_object().unwrap().keys().map(String::as_str).filter(|k| *k != "model_options").collect();
        keys.sort_unstable();
        assert_eq!(keys, ["input", "session_id"], "{run}");
    }
    // the same request a background task sends through its board
    let board = board(&config, None);
    let job = create(&board, &agent, "Écoles", "Compare.").await.unwrap();
    board.wait(&id_of(&job)).await;
    let task = posted_runs(&fake).pop().unwrap();
    assert!(task.get("instructions").is_none(), "{task}");
}

/// Alex, 2026-11-04 (offer place): a task stopped at « 5 % of the month », he gave it more, and his credit still
/// showed about 97 % left. Its budget counted every prompt token at the full input price, while the router bills the
/// cache reads (nearly all of a task's prompt: its conversation read again at each step) at a fifth of it. Its euros
/// now are the router's bill for its calls: fresh input, cache reads and output at the model's prices, the numbers
/// the month's credit is metered with.
#[tokio::test]
async fn a_task_counts_its_euros_as_the_month_s_credit_does_cache_reads_included() {
    let usage = |call: u32, input: i64, total_in: i64, total_cached: i64, total_out: i64| {
        json!({"event": "model.usage", "call": call, "input_tokens": input, "output_tokens": 300,
               "totals": {"input_tokens": total_in, "output_tokens": total_out, "cache_read_tokens": total_cached}})
    };
    let step = |file: &str| json!({"event": "tool.started", "tool": "read_file", "preview": file});
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(10_000, 0).await;
    fake.lock().unwrap().events = vec![
        usage(1, 95_000, 95_000, 90_000, 900),
        step("a.md"),
        usage(2, 300_000, 400_000, 380_000, 3_000),
        step("b.md"),
    ];
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.015);
    // GLM-5.3 Flash at EUrouter, as the guichet lists it: 0.10 € fresh, 0.02 € from the cache, 0.35 € out
    (config.jobs.price_in, config.jobs.price_cached, config.jobs.price_out) = (0.10, 0.02, 0.35);
    let hub = Arc::new(RunHub::new(HermesClient::new(reqwest::Client::new()), None, 7200, None));
    let mut board =
        Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), Some(hub), None, None);
    board.poll = 0.05;
    let board = Arc::new(board);
    let job = create(&board, &agent, "Connecteur", "Installe le connecteur.").await.unwrap();
    let id = id_of(&job);
    tokio::time::timeout(std::time::Duration::from_secs(20), board.wait(&id)).await.expect("the task stopped");
    let paused = view(&board, &id);
    // its first call (95k read, 90k of it from the cache) cost 0.0026 €: the old count said 0.048 €, three times
    // this budget, and stopped it there; it went on to its second call (0.0107 €), whose next one would pass 0.015 €
    assert_eq!((paused["state"].as_str(), paused["reason"].as_str()), (Some("done"), Some("limit")), "{paused:?}");
    // a place of the offer shows Hermes' own counts; the test's HOME is a home install, whose screens weigh the cache
    // reads at their price (0.02 / 0.10), its euros the same
    let raw = jobs::load(&config, &id).unwrap();
    assert_eq!(jobs::task_view_on(&raw, true)["tokens"], json!({"input": 400_000, "output": 3_000, "cached": 380_000}));
    assert_eq!(paused["tokens"], json!({"input": 96_000, "output": 3_000, "cached": 76_000, "cache_reads": 380_000}));
    let bill = (20_000.0 * 0.10 + 380_000.0 * 0.02 + 3_000.0 * 0.35) / 1e6;
    assert!((paused["eur"].as_f64().unwrap() - bill).abs() < 1e-6, "{} vs {bill}", paused["eur"]);
    assert!((paused["budget_eur"].as_f64().unwrap() - 0.015).abs() < 1e-12, "{}", paused["budget_eur"]);
    assert!(!paused.contains_key("prices"), "its prices stay the bridge's");
}

/// Sub-tasks (Alex 19/11; five since 24/11): one agent runs up to five tasks at once (the install's five too), the
/// sixth refused.
#[tokio::test]
async fn several_tasks_of_one_agent_run_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (config, agent) = setup(dir.path(), &url);
    let board = board(&config, None);
    let mut ids = Vec::new();
    for title in ["Mails", "Assurances", "Vacances", "Impôts", "Garage"] {
        let job = create(&board, &agent, title, "Fais-le en entier.").await.unwrap();
        assert_eq!(job["state"], "running", "{title}");
        ids.push(id_of(&job));
    }
    let sixth = create(&board, &agent, "Encore", "Encore une.").await.unwrap_err();
    assert!(sixth.to_string().contains("five background tasks"), "{sixth}");
    assert_eq!((jobs::AGENT_RUNNING_MAX, jobs::RUNNING_MAX), (5, 5));
    for id in ids {
        forget(&config, &agent, &id).await;
    }
}

/// Review 1 (subtasks-redesign): the per-agent cap holds when the starts come at once (a model's parallel `start_task`
/// calls, two devices): `may_run` reads the running tasks, then `launch` awaits Hermes (heavy_work's check, the session,
/// the run) before the task is saved « running »; every start in between passes the same check.
#[tokio::test]
async fn starts_at_once_never_pass_the_agent_s_cap() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (config, agent) = setup(dir.path(), &url);
    let board = board(&config, None);
    let starts = (0..jobs::AGENT_RUNNING_MAX + 2).map(|n| {
        let (board, agent) = (board.clone(), agent.clone());
        async move { create(&board, &agent, &format!("Tâche {n}"), "Fais-le en entier.").await }
    });
    let outcomes = futures::future::join_all(starts).await;
    let running: Vec<String> = outcomes.iter().filter_map(|o| o.as_ref().ok()).map(id_of).collect();
    let on_disk = jobs::tasks(&config).into_iter().filter(|j| j["state"] == "running").count();
    for id in &running {
        forget(&config, &agent, id).await;
    }
    assert!(running.len() <= jobs::AGENT_RUNNING_MAX, "{} tasks of one agent started at once", running.len());
    assert!(on_disk <= jobs::AGENT_RUNNING_MAX, "{on_disk} running on disk");
}

/// One browser per running task (Alex 19/11, « vraiment en parallèle »): an agent with its own browser gets, for each
/// task it starts, a browser of the task's own (its container, its ports, a copy of the agent's profile with its
/// logins, its folder), announced to the agent's browser tools by the task's Hermes session (`sessions.json` beside
/// the agent's `busy`, patch 0028), and removed when the task ends. The person's conversations keep the agent's.
#[tokio::test]
async fn a_task_of_an_agent_with_a_browser_gets_a_browser_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(3, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    config.browser.root = dir.path().join("browsers").to_string_lossy().into_owned();
    let place = bipbridge::browsers::folder(&config, "coach");
    std::fs::create_dir_all(place.join("profile").join("Default")).unwrap();
    std::fs::write(place.join("profile").join("Default").join("Cookies"), "logged in").unwrap();
    std::fs::create_dir_all(place.join("profile/Default/Cache")).unwrap();
    std::fs::write(place.join("profile/Default/Cache/data_1"), "x".repeat(4096)).unwrap();
    std::fs::write(place.join("profile/Local State"), "{\"os_crypt\": {}}").unwrap();
    std::fs::write(place.join("ports.json"), r#"{"cdp": 19600, "vnc": 19601}"#).unwrap();
    std::fs::write(place.join("mcp.json"), r#"{"server": ["/usr/bin/podman", "exec", "-i", "bipagents-browser-coach", "/opt/stealth/mcp.sh"]}"#).unwrap();
    let board = board(&config, None);
    let job = create(&board, &agent, "Comparer", "Compare trois offres sur leurs sites.").await.unwrap();
    let id = id_of(&job);
    let own = bipbridge::browsers::task_browser("coach", &id);
    // its agent read back from its name (the egress proxy's policy gives it the agent's rules, send_guard.rs)
    assert_eq!(bipbridge::browsers::task_browser_agent(&own), Some("coach"));
    assert_eq!(bipbridge::browsers::task_browser_agent("coach"), None);
    let theirs = bipbridge::browsers::folder(&config, &own);
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(theirs.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(settings["server"][3], json!(bipbridge::browsers::container(&own)), "{settings}");
    assert_eq!(std::fs::read_to_string(theirs.join("profile/Default/Cookies")).unwrap(), "logged in", "the agent's logins");
    // only what keeps the logins (its cookies' key in « Local State »), never the agent's caches (disk)
    assert!(theirs.join("profile/Local State").exists());
    assert!(!theirs.join("profile/Default/Cache").exists(), "the agent's cache copied");
    let ports = bipbridge::browsers::ports_of(&config, &own).unwrap();
    assert!(ports["cdp"] != 19600 && ports["vnc"] != 19601, "ports of its own: {ports:?}");
    let sessions: Value = serde_json::from_str(&std::fs::read_to_string(place.join("sessions.json")).unwrap()).unwrap();
    assert_eq!(sessions["s1"], json!(theirs.join("mcp.json").to_string_lossy()));
    // Hermes' own browser tools (its vault fill, on the agent's Chrome) closed in its turns (patch 0024)
    let run = posted_runs(&fake).last().cloned().unwrap();
    assert_eq!(run["model_options"]["closed_tools"], json!(["browser_*"]), "{run}");
    // the task's own calls are told from the person's (patch 0028): a payment never happens in its browser
    let task_call = bipbridge::runs::CALL_SESSION
        .sync_scope(Some("s1".into()), || bipbridge::browsers::task_of_call(&config, "coach"));
    assert_eq!(task_call, Some(theirs.join("mcp.json")));
    let person_call = bipbridge::runs::CALL_SESSION
        .sync_scope(Some("api_person".into()), || bipbridge::browsers::task_of_call(&config, "coach"));
    assert_eq!(person_call, None);
    board.wait(&id).await;
    assert!(!theirs.exists(), "its browser removed with the task's end");
    let sessions: Value = serde_json::from_str(&std::fs::read_to_string(place.join("sessions.json")).unwrap()).unwrap();
    assert_eq!(sessions, json!({}));
    // an agent without a browser: nothing of the kind
    let other = bipbridge::browsers::folder(&config, &bipbridge::browsers::task_browser("vie", "t0"));
    assert!(!other.exists());
}

/// A task never logs in inside its own browser. It hands login over to the agent's main conversation,
/// which gets the request (what, which site, why) in the agent's own turn there and does it in the agent's browser
/// with the person's usual approval. The task is told it was handed over.
#[tokio::test]
async fn a_tasks_login_is_handed_over_to_the_agents_main_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1000, 10).await;
    let (config, agent) = setup(dir.path(), &url);
    let told: Told = Default::default();
    let board = with_handback(&config, &told);
    let job = create(&board, &agent, "Courses de la semaine", "Remplis le panier Leclerc Drive.").await.unwrap();
    let id = id_of(&job);
    let ask = jobs::Ask { what: "log in to the shop".into(),
                          site: "leclercdrive.fr".into(), why: "see the order history".into() };
    assert!(jobs::HANDED_OVER.starts_with("Handed over"));
    let outcome = board.hand_over(&agent, &id, &ask, "api_main").await;
    assert!(outcome.is_some(), "nothing delivered");
    let run = posted_runs(&fake).into_iter().find(|r| r["session_id"] == "api_main").expect("a turn in the main conversation");
    let input = run["input"].as_str().unwrap();
    for part in ["Courses de la semaine", "log in to the shop", "leclercdrive.fr", "see the order history"] {
        assert!(input.contains(part), "{part} missing: {input}");
    }
    assert!(input.contains("approval"), "the person's usual approval: {input}");
    forget(&config, &agent, &id).await;
}

/// Alex 26/11 (his offer place, a VPS of 8 GB for three places, ≈ 4.4 GB free): « Scan prix Mac mini — Black Friday »
/// waited « de la place pour son navigateur », 0 € spent, and « Reprendre » did nothing. A task that would browse in a
/// browser of its own waited while the server's MemAvailable was under twice `[jobs] browser_free_mb` (2 GB, the place's
/// first task browser; 1 GB more for each one set up and not started yet), and a resume only checked the same again.
/// Alex's rule (21/10): no blocking for capacity. Now, memory short for a browser of its own, the task starts at once in
/// its agent's browser; a second task while that one is taken gets its own anyway; it waits only under
/// `[jobs] browser_floor_mb` (512 MB).
#[tokio::test]
async fn short_of_memory_a_browsing_task_shares_its_agents_browser_and_waits_only_under_the_floor() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    config.browser.root = dir.path().join("browsers").to_string_lossy().into_owned();
    assert_eq!((config.jobs.browser_free_mb, config.jobs.browser_floor_mb), (1024, 512), "the defaults");
    let place = bipbridge::browsers::folder(&config, "coach");
    std::fs::create_dir_all(place.join("profile")).unwrap();
    std::fs::write(place.join("ports.json"), r#"{"cdp": 19600, "vnc": 19601}"#).unwrap();
    std::fs::write(place.join("mcp.json"), r#"{"server": ["/usr/bin/podman"]}"#).unwrap();
    let free = Arc::new(Mutex::new(Some(1700u64)));
    let mut jobs = Arc::try_unwrap(board(&config, None)).ok().unwrap();
    let probe = free.clone();
    jobs.memory = Arc::new(move || *probe.lock().unwrap());
    let board = Arc::new(jobs);
    let own = |id: &str| bipbridge::browsers::folder(&config, &bipbridge::browsers::task_browser("coach", id)).is_dir();
    // 1.7 GB free, under the 2 GB a first browser of its own asks: it goes at once, in its agent's browser
    let first = create(&board, &agent, "Comparer", "Compare trois offres sur leurs sites.").await.unwrap();
    assert_eq!((first["state"].as_str(), first["browser"].as_str()), (Some("running"), Some("agent")), "{first:?}");
    assert!(!own(&id_of(&first)), "no second browser for the same agent");
    assert!(words(&posted_runs(&fake)[0]["input"]).starts_with("Comparer\n\nCompare trois offres"), "its own words");
    assert!(posted_runs(&fake)[0].get("model_options").and_then(|o| o.get("closed_tools")).is_none(),
        "its agent's browser: Hermes' own browser tools stay open");
    // a second task while the agent's browser is taken: one of its own anyway, over the floor
    let second = create(&board, &agent, "Réserver", "Trouve un créneau chez le dentiste.").await.unwrap();
    assert_eq!((second["state"].as_str(), second["browser"].as_str()), (Some("running"), None), "{second:?}");
    assert!(own(&id_of(&second)));
    // under the floor (300 MB): a third waits, plainly, and goes by itself once over it
    *free.lock().unwrap() = Some(300);
    let third = create(&board, &agent, "Trier", "Trie les factures du mois sur le site.").await.unwrap();
    let id = id_of(&third);
    assert_eq!((third["state"].as_str(), third["reason"].as_str()), (Some("paused"), Some("memory")), "{third:?}");
    assert_eq!((third["memory_free_mb"].as_u64(), third["memory_floor_mb"].as_u64()), (Some(300), Some(512)));
    assert_eq!(board.resume_after_memory().await, 0, "still under the floor: it keeps waiting");
    assert!(!own(&id));
    // stopped before they are forgotten: a run still going (its rounds, slower on a loaded server) saved its task back
    // after its file was removed, so the agent's browser read as taken below (red once under load, 1/12)
    for job in [&first, &second, &third] {
        let _ = board.pause_for_move(&id_of(job)).await;
        forget(&config, &agent, &id_of(job)).await;
    }
    // over the floor, the bridge's own minute starts a waiting one; with room, a browser of its own as before
    *free.lock().unwrap() = Some(300);
    let waiting = id_of(&create(&board, &agent, "Comparer", "Compare trois offres.").await.unwrap());
    *free.lock().unwrap() = Some(600);
    assert_eq!(board.resume_after_memory().await, 1);
    assert_eq!(jobs::load(&config, &waiting).unwrap()["browser"], "agent");
    let _ = board.pause_for_move(&waiting).await;
    forget(&config, &agent, &waiting).await;
    *free.lock().unwrap() = Some(4096);
    let roomy = create(&board, &agent, "Comparer", "Compare trois offres.").await.unwrap();
    assert!(roomy["browser"].is_null() && own(&id_of(&roomy)), "{roomy:?}");
    forget(&config, &agent, &id_of(&roomy)).await;
}

// -- Review 2 (subtasks-redesign, 20/11, head 347bdad19): one browser per task ------------------------------------------

/// An agent with a browser of its own, as `a_task_of_an_agent_with_a_browser_gets_a_browser_of_its_own` makes it
/// (`big`: a site storage of that many bytes in its profile, what makes its copy take a while).
fn agent_browser(config: &mut Config, dir: &std::path::Path, big: usize) -> std::path::PathBuf {
    config.browser.root = dir.join("browsers").to_string_lossy().into_owned();
    let place = bipbridge::browsers::folder(config, "coach");
    std::fs::create_dir_all(place.join("profile/Default/Local Storage")).unwrap();
    std::fs::write(place.join("profile/Default/Cookies"), "logged in").unwrap();
    std::fs::write(place.join("profile/Default/Local Storage/big.ldb"), vec![b'x'; big]).unwrap();
    std::fs::write(place.join("profile/Local State"), "{\"os_crypt\": {}}").unwrap();
    std::fs::write(place.join("ports.json"), r#"{"cdp": 19600, "vnc": 19601}"#).unwrap();
    std::fs::write(
        place.join("mcp.json"),
        r#"{"server": ["/usr/bin/podman", "exec", "-i", "bipagents-browser-coach", "/opt/stealth/mcp.sh"]}"#,
    )
    .unwrap();
    place
}

/// Review 2: what a task's own browser downloads lands in ITS profile's Downloads (`downloads_dir(<agent>--<task>)`)
/// and is moved to the agent's only at the task's end (`remove_task`); meanwhile the task's `give_file` /
/// `send_file_to_service` of « /telechargements/… » (sent_files.rs `places`, service_files.rs `recent_downloads`) read
/// the agent's: an invoice fetched by a task can't be handed over by that task (it was, when tasks used the agent's
/// browser).
#[tokio::test]
async fn a_tasks_download_can_be_given_while_the_task_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    agent_browser(&mut config, dir.path(), 16);
    let board = board(&config, None);
    let job = create(&board, &agent, "Facture EDF", "Télécharge ma dernière facture et donne-la moi.").await.unwrap();
    let id = id_of(&job);
    let downloads = bipbridge::browsers::downloads_dir(&config, &bipbridge::browsers::task_browser("coach", &id));
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::write(downloads.join("facture-2026-11.pdf"), "%PDF-1.4 facture").unwrap();
    let given = bipbridge::runs::CALL_SESSION.sync_scope(Some("s1".into()), || {
        bipbridge::sent_files::capture(&config, &agent, "/telechargements/facture-2026-11.pdf")
    });
    forget(&config, &agent, &id).await;
    assert!(given.is_ok(), "the task's own download, given by the task: {given:?}");
}

/// Review 2: two tasks of one agent set up at once (a model's parallel start_task, two devices; `may_run` lets both
/// through) read the ports taken (`pick_ports`) before either writes its `ports.json`, the profile's copy in between:
/// the same two ports for both browsers (the second can't start, its DevTools secret shadows the first's in
/// `SECRETS`).
#[test]
fn two_tasks_set_up_at_once_get_ports_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _agent) = setup(dir.path(), "http://127.0.0.1:9");
    agent_browser(&mut config, dir.path(), 64 * 1024 * 1024);
    let gate = Arc::new(std::sync::Barrier::new(2));
    let starts: Vec<_> = ["t1", "t2"]
        .into_iter()
        .map(|job| {
            let (config, gate) = (config.clone(), gate.clone());
            std::thread::spawn(move || {
                gate.wait();
                bipbridge::browsers::setup_task(&config, "coach", job, &format!("s_{job}")).unwrap()
            })
        })
        .collect();
    for start in starts {
        assert!(start.join().unwrap().is_some());
    }
    let ports = |job: &str| bipbridge::browsers::ports_of(&config, &bipbridge::browsers::task_browser("coach", job)).unwrap();
    let (a, b) = (ports("t1"), ports("t2"));
    assert!(a["cdp"] != b["cdp"] && a["vnc"] != b["vnc"], "the same ports for two tasks' browsers: {a:?} {b:?}");
}

/// 15/12 (ALLEGEMENT-FABLE.md): a task's own profile was new each time, so each task's Chrome downloaded its Safe
/// Browsing lists, the revoked certificates' list, its dictionary and its default extensions again while the task
/// browsed (19.5 MB in five minutes on a CX23, 1.2 MB once they come with the profile). The task's profile starts with
/// its agent's copies; still never the agent's caches or history, and `lean_start = false` gives the logins alone.
#[test]
fn a_tasks_profile_starts_with_its_agents_chrome_downloads() {
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _agent) = setup(dir.path(), "http://127.0.0.1:9");
    let profile = agent_browser(&mut config, dir.path(), 16).join("profile");
    let downloads = [
        "Safe Browsing/UrlSoceng.store.4_13400000000000000",
        "CertificateRevocation/10644/crl-set",
        "Subresource Filter/Unindexed Rules/9.66.0/Filtering Rules",
        "Dictionaries/fr-FR-3-0.bdic",
        "component_crx_cache/hfnkpimlhhgieaddgfemjhofmfblmnib_1.crx",
        "Default/Extensions/ghbmnnjooekpmoecnnnilnnbdlolhkhi/1.99.1_0/manifest.json",
        "Default/Extension State/000003.log",
        "VariationsSeedV2",
        "Variations",
    ];
    let never = ["Default/Cache/Cache_Data/f_000001", "Default/History", "Default/Service Worker/Database/000003.log",
                 "GrShaderCache/data_1", "Safe Browsing/SingletonLock"];
    for file in downloads.iter().chain(&never) {
        std::fs::create_dir_all(profile.join(file).parent().unwrap()).unwrap();
        std::fs::write(profile.join(file), format!("the agent's {file}")).unwrap();
    }
    let own = |config: &Config, job: &str| {
        bipbridge::browsers::setup_task(config, "coach", job, &format!("s_{job}")).unwrap().expect("a task browser");
        bipbridge::browsers::folder(config, &bipbridge::browsers::task_browser("coach", job)).join("profile")
    };
    let task = own(&config, "t1");
    assert_eq!(std::fs::read_to_string(task.join("Default/Cookies")).unwrap(), "logged in");
    for file in downloads {
        assert_eq!(std::fs::read_to_string(task.join(file)).ok(), Some(format!("the agent's {file}")), "{file}");
    }
    for file in never {
        assert!(!task.join(file).exists(), "{file} is no download of Chrome's own");
    }
    config.browser.lean_start = false;
    let task = own(&config, "t2");
    assert_eq!(std::fs::read_to_string(task.join("Default/Cookies")).unwrap(), "logged in");
    for file in downloads {
        assert!(!task.join(file).exists(), "{file}: the logins alone, as before");
    }
}

/// 04/12 (Alex's Vinted job, background work): a task's own browser asked the phone exit's hub as `<agent>--<job>`
/// (`proxy_config` takes the browser's id): WHY found no reason, ASK no card (« not the person's own »), STATE never
/// the « Oui ». Its settings name the agent itself, with the hub's socket, as the agent's own browser does.
#[test]
fn a_tasks_browser_asks_the_phone_exit_as_its_agent() {
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _agent) = setup(dir.path(), "http://127.0.0.1:9");
    agent_browser(&mut config, dir.path(), 64 * 1024 * 1024);
    config.phone_exit.enabled = true;
    let path = bipbridge::browsers::setup_task(&config, "coach", "t9", "s_t9").unwrap().expect("a task browser");
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(settings["agent"], json!("coach"), "{settings}");
    assert!(settings["exit_sock"].as_str().is_some_and(|s| s.ends_with("hub.sock")), "{settings}");
    assert_eq!(settings["task"]["agent"], json!("coach"));
}

/// Review 2: an agent deleted while its task runs: the task fails (« this agent isn't on this install any more »,
/// `watch`) but its own browser (a copy of the agent's logins, its unit) is never removed — neither there nor by
/// `delete_agent` (browsers.rs `remove` takes the agent's folder only).
#[tokio::test]
async fn a_deleted_agents_task_leaves_no_copy_of_its_logins() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    agent_browser(&mut config, dir.path(), 16);
    let shared = SharedConfig::new(config.clone());
    let mut jobs = Jobs::new(shared.clone(), HermesClient::new(reqwest::Client::new()), None, None, None);
    jobs.poll = 0.01;
    let board = Arc::new(jobs);
    let job = create(&board, &agent, "Comparer", "Compare trois offres.").await.unwrap();
    let id = id_of(&job);
    let own = bipbridge::browsers::folder(&config, &bipbridge::browsers::task_browser("coach", &id));
    assert!(own.join("profile/Default/Cookies").is_file());
    shared.remove_agent("coach");
    for _ in 0..200 {
        if jobs::tasks(&config).iter().any(|j| j["id"] == json!(id) && j["state"] == "failed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(jobs::tasks(&config).iter().any(|j| j["id"] == json!(id) && j["state"] == "failed"), "the task didn't end");
    assert!(!own.exists(), "the deleted agent's logins copied for its task are still there: {}", own.display());
}

/// Review 2 (focus 4: measured 0.5–0.8 GB per browsing task, 20/11): a task whose browser can't fit in the place's
/// room waits for it (queued, never refused). 24/11: that is the place's SECOND task browser on: six places on a
/// VPS-2 (MemoryHigh 1 040 MB each, ≈ 380 MB taken at rest) left less than `browser_free_mb` (1 024 MB) under the
/// ceiling, so a browsing task never started there, with three tasks as with five, and waited for ever. The place's
/// first task browser now needs only the server's room (`memory_short`, MemAvailable): at worst the place's own slice
/// slows itself above its MemoryHigh (MemoryMax is 1 GB higher), its neighbours untouched; from the second on, the
/// place's ceiling counts as before (a 1.6 GB place at 1.0 GB: its second waits).
#[tokio::test]
async fn a_places_first_task_browser_needs_only_the_servers_room_and_the_second_waits() {
    use bipbridge::heavy_work::{task_gate, Memory, Room};
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    agent_browser(&mut config, dir.path(), 16);
    let mb = 1024 * 1024u64;
    let room = |high: u64, anon: u64| Room {
        disk_total: Some(50_000 * mb),
        disk_free: Some(40_000 * mb),
        memory: Memory {
            current: Some((anon + 40) * mb),
            high: Some(high * mb),
            stalled: Some(0.0),
            high_events: Some(0),
            anon: Some(anon * mb),
        },
        ..Default::default()
    };
    let (six, four) = (room(1040, 380), room(1600, 1000));
    assert!(!six.memory.pressed() && !four.memory.pressed(), "the case is the browser's room, not the pressure");
    let now = bipbridge::py::time_time();
    assert_eq!(task_gate(&config, "coach", &six, now), None, "six places: the first task browser never started");
    assert_eq!(task_gate(&config, "coach", &four, now), None);
    // the first one runs (its browser set up, not started yet: it starts on its first call)
    let mut jobs = Arc::try_unwrap(board(&config, None)).ok().unwrap();
    jobs.memory = Arc::new(|| Some(8000));
    let board = Arc::new(jobs);
    let first = create(&board, &agent, "Comparer", "Compare trois offres sur leurs sites.").await.unwrap();
    assert_eq!(first["state"], "running", "{first:?}");
    let own = bipbridge::browsers::folder(&config, &bipbridge::browsers::task_browser("coach", &id_of(&first)));
    assert!(own.join("mcp.json").is_file(), "no browser of its own");
    assert_eq!(task_gate(&config, "coach", &six, now), Some("busy"), "the second: the place's ceiling counts");
    assert_eq!(task_gate(&config, "coach", &four, now), Some("busy"), "0.6 GB left under a 1.6 GB ceiling");
    assert_eq!(task_gate(&config, "coach", &room(4096, 1000), now), None, "room in the place: it goes");
    forget(&config, &agent, &id_of(&first)).await;
    assert_eq!(task_gate(&config, "coach", &six, now), None, "the first gone: the next one is the first again");
}

/// 24/11, the server's own check (`memory_short`) for a task browser: MemAvailable read at each start knew nothing of
/// a browser just set up, which only takes its memory at its first page. Two starts at once with 1.5 GB free both
/// passed (two browsers: up to 1.6 GB). The browsers set up but not started yet now count, starts under way included:
/// one gets a browser of its own, the other, short of memory for a second one, its agent's (26/11: never waits over
/// `browser_floor_mb`). Finitions 1.1: the place's first browser asks 2 GB (`f5_…`), so the case is 2.5 GB free: the
/// first gets its own (2 GB), the second would need 1 GB for itself, 1 GB for the first one not started yet and 1 GB
/// more as the place's first is still unstarted: its agent's browser.
#[tokio::test]
async fn two_browsing_tasks_started_at_once_never_both_pass_the_servers_check() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    agent_browser(&mut config, dir.path(), 16);
    let mut jobs = Arc::try_unwrap(board(&config, None)).ok().unwrap();
    jobs.memory = Arc::new(|| Some(2500));
    let board = Arc::new(jobs);
    let (a, b) = tokio::join!(
        create(&board, &agent, "Comparer", "Compare trois offres sur leurs sites."),
        create(&board, &agent, "Réserver", "Trouve un créneau chez le dentiste."),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let mut states = vec![
        (a["state"].as_str().unwrap().to_string(), a["reason"].as_str().map(str::to_string)),
        (b["state"].as_str().unwrap().to_string(), b["reason"].as_str().map(str::to_string)),
    ];
    states.sort();
    assert_eq!(states, [("running".to_string(), None), ("running".to_string(), None)]);
    let mut browsers = vec![a["browser"].as_str(), b["browser"].as_str()];
    browsers.sort();
    assert_eq!(browsers, [None, Some("agent")], "one browser of its own, the other its agent's");
    // one alone with that much free: it goes
    for job in [&a, &b] {
        forget(&config, &agent, &id_of(job)).await;
    }
    let alone = create(&board, &agent, "Comparer", "Compare trois offres.").await.unwrap();
    assert_eq!(alone["state"], "running", "{alone:?}");
    forget(&config, &agent, &id_of(&alone)).await;
}

/// Finitions 1.1, point 5 (review subtasks-five A1): the place's FIRST task browser needs twice `browser_free_mb` of
/// the server's free memory. Each place's bridge reads MemAvailable at its own minute and a browser takes its memory
/// only at its first pages: two places starting their first browser in the same minute with 1.0–1.7 GB free both
/// passed at 1 GB each, and the server swapped. With 2 GB asked, two such starts fit. Short of it, never refused nor
/// waiting (26/11): its agent's browser.
#[tokio::test]
async fn f5_a_places_first_task_browser_needs_twice_the_free_memory() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    agent_browser(&mut config, dir.path(), 16);
    assert_eq!(config.jobs.browser_free_mb, 1024);
    let free = Arc::new(Mutex::new(Some(1700u64)));
    let mut jobs = Arc::try_unwrap(board(&config, None)).ok().unwrap();
    let probe = free.clone();
    jobs.memory = Arc::new(move || *probe.lock().unwrap());
    let board = Arc::new(jobs);
    let job = create(&board, &agent, "Comparer", "Compare trois offres sur leurs sites.").await.unwrap();
    assert_eq!((job["state"].as_str(), job["browser"].as_str()), (Some("running"), Some("agent")), "1.7 GB: {job:?}");
    forget(&config, &agent, &id_of(&job)).await;
    *free.lock().unwrap() = Some(2048);
    let job = create(&board, &agent, "Comparer", "Compare trois offres sur leurs sites.").await.unwrap();
    assert_eq!((job["state"].as_str(), job["browser"].as_str()), (Some("running"), None), "2 GB free: its own: {job:?}");
    forget(&config, &agent, &id_of(&job)).await;
}

/// 24/11, « une tâche ne doit jamais attendre sans fin » (Alex): a task waiting for room (« memory », « space ») is
/// never silent. Past `WAIT_TOLD_AFTER` the person is told once, in plain words, that it goes by itself as soon as
/// there is room and that they may cancel it; never again for that wait. A task paused for room mid-run (the
/// backstop) is timed from the first minute it is seen waiting.
#[tokio::test]
async fn a_task_waiting_long_for_room_is_told_to_the_person_once() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    agent_browser(&mut config, dir.path(), 16);
    let told: Told = Default::default();
    let mut jobs = Arc::try_unwrap(board(&config, Some(&told))).ok().unwrap();
    jobs.memory = Arc::new(|| Some(300)); // under `browser_floor_mb`: the only memory a task waits for (26/11)
    let board = Arc::new(jobs);
    let job = create(&board, &agent, "Comparer", "Compare trois offres sur leurs sites.").await.unwrap();
    let id = id_of(&job);
    assert_eq!(job["reason"], "memory");
    let told_after = std::hint::black_box(jobs::WAIT_TOLD_AFTER);
    assert!((600.0..=1800.0).contains(&told_after), "between 10 and 30 minutes");
    assert_eq!(board.tell_long_waits().await, 0, "just queued: nothing said");
    // a while later
    let mut saved = jobs::load(&config, &id).unwrap();
    let since = saved["waiting_since"].as_f64().expect("its wait timed from its queueing");
    saved.insert("waiting_since".into(), json!(since - jobs::WAIT_TOLD_AFTER - 60.0));
    jobs::save(&config, &saved).unwrap();
    assert_eq!(board.tell_long_waits().await, 1);
    let said = told.lock().unwrap().clone();
    assert_eq!(said.len(), 1);
    // the agent's word in the conversation that asked (1.2: no task's push of its own; here, a board without an
    // outbox, its `tell`)
    let (who, session, line, _) = &said[0];
    assert_eq!((who.as_str(), session.as_deref()), ("coach", None));
    assert_eq!(
        line,
        "Je n'ai pas encore pu m'y mettre : trop de choses tournent en ce moment. Je m'y mets tout seul dès qu'il y aura de la place."
    );
    for word in ["mémoire", "RAM", "Mo", "navigateur", "serveur"] {
        assert!(!line.contains(word), "plain words only: {line}");
    }
    assert_eq!(board.tell_long_waits().await, 0, "told once");
    // a task paused for room mid-run, never timed: from now
    let mut paused = jobs::load(&config, &id).unwrap();
    for key in ["waiting_since", "wait_told"] {
        paused.remove(key);
    }
    paused.insert("reason".into(), json!("space"));
    jobs::save(&config, &paused).unwrap();
    assert_eq!(board.tell_long_waits().await, 0);
    assert!(jobs::load(&config, &id).unwrap()["waiting_since"].as_f64().is_some());
    assert_eq!(told.lock().unwrap().len(), 1);
    forget(&config, &agent, &id).await;
}

/// Review 2: the bridge's MCP servers run each call in a spawned task (card_pay.rs `serve_call`: `let mut work =
/// tokio::spawn(… (server.call)(…) …)`, used by bipagents_pay, bipagents_vault — vault_login, vault_create_login,
/// ask_to_send —, connectors, handover, link_wallet; agent_tools.rs `mcp_call`: `let work = tokio::spawn(… call_tool
/// …)`). The task-local `runs::CALL_SESSION` set around the handler (patch 0028) is gone inside: `browsers::task_of_call`
/// is always None there, so pay_with_card / vault_login / vault_create_login from a task with a browser of its own are
/// never handed over to the main conversation (Alex 20/11) but done in the AGENT's browser, the « Oui » of
/// ask_to_send is never the task's own, and `from_background` / heavy_work's pause fall back on guessing. (The unit
/// tests call `task_of_call` in `sync_scope` directly; `a_tasks_payment_is_handed_over…` calls `hand_over` directly.)
#[tokio::test]
async fn a_call_to_the_bridges_pay_and_vault_servers_keeps_its_session() {
    static SEEN: Mutex<Option<Option<String>>> = Mutex::new(None);
    fn probe<'a>(
        _state: &'a bipbridge::AppState,
        _agent: &'a AgentConfig,
        _name: &'a str,
        _arguments: &'a Dict,
        _asker: &'a bipbridge::card_pay::Asker,
    ) -> futures::future::BoxFuture<'a, anyhow::Result<Dict>> {
        Box::pin(async move {
            *SEEN.lock().unwrap() = Some(bipbridge::runs::CALL_SESSION.try_with(|s| s.clone()).ok().flatten());
            Ok(Dict::new())
        })
    }
    static PROBE: bipbridge::card_pay::ToolServer =
        bipbridge::card_pay::ToolServer { name: "probe", instructions: "", tools: Vec::new, call: probe };
    let dir = tempfile::tempdir().unwrap();
    let (config, _agent) = setup(dir.path(), "http://127.0.0.1:9");
    let mut tokens = indexmap::IndexMap::new();
    tokens.insert("coach".to_string(), bipbridge::agent_tools::digest("tok-coach-0123456789abcdef"));
    bipbridge::agent_tools::save_tokens(&config, &tokens).unwrap();
    let app = common::TestApp::new(config);
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "vault_login", "arguments": {"site": "shop.example"},
        "_meta": {bipbridge::agent_tools::CALL_SESSION_META: "api_task"}}});
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("authorization", "Bearer tok-coach-0123456789abcdef".parse().unwrap());
    headers.insert("accept", "application/json".parse().unwrap());
    let _ = bipbridge::card_pay::serve(app.app.state.clone(), headers, Bytes::from(body.to_string()), &PROBE).await;
    let seen = SEEN.lock().unwrap().clone();
    assert_eq!(seen, Some(Some("api_task".to_string())), "the call's Hermes session inside the server's call");
}

// -- Review 3 (subtasks-redesign, 20/11, head 357a87a0c) ---------------------------------------------------------------

/// Alex 20/11: short of memory a task « attend de la place », never refused, and starts again by itself. The queue
/// (`resume_after_memory`) only ever tries its OLDEST task: when that one can't be started (its agent deleted while it
/// waited, its agent at its cap of running tasks), the call returns 0 every minute and every task behind it waits
/// for ever, memory free or not.
#[tokio::test]
async fn review3_a_waiting_task_that_cant_start_never_holds_the_others_back() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = gateway(1000, 10).await;
    let (mut config, agent) = setup(dir.path(), &url);
    config.browser.root = dir.path().join("browsers").to_string_lossy().into_owned();
    let place = bipbridge::browsers::folder(&config, "coach");
    std::fs::create_dir_all(place.join("profile")).unwrap();
    std::fs::write(place.join("ports.json"), r#"{"cdp": 19600, "vnc": 19601}"#).unwrap();
    std::fs::write(place.join("mcp.json"), r#"{"server": ["/usr/bin/podman"]}"#).unwrap();
    let free = Arc::new(Mutex::new(Some(300u64)));
    let mut jobs = Arc::try_unwrap(board(&config, None)).ok().unwrap();
    let probe = free.clone();
    jobs.memory = Arc::new(move || *probe.lock().unwrap());
    let board = Arc::new(jobs);
    let first = id_of(&create(&board, &agent, "Comparer", "Compare trois offres.").await.unwrap());
    // the oldest waiting task's agent deleted meanwhile (its task files stay: agents_admin.rs deletes no task)
    let mut orphan = bipbridge::jobs::load(&config, &first).unwrap();
    orphan.insert("agent".into(), json!("ancien"));
    let created = orphan.get("created").and_then(|v| v.as_f64()).unwrap_or(0.0);
    orphan.insert("created".into(), json!(created - 100.0));
    bipbridge::jobs::save(&config, &orphan).unwrap();
    let second = id_of(&create(&board, &agent, "Réserver", "Trouve un créneau chez le dentiste.").await.unwrap());
    assert_eq!(bipbridge::jobs::load(&config, &second).unwrap()["reason"], json!("memory"));
    *free.lock().unwrap() = Some(4096);
    for _ in 0..3 {
        board.resume_after_memory().await; // three minutes
    }
    assert_eq!(view(&board, &second)["state"], "running", "memory free again, the second task still waits behind the first");
    // review 4: the task of the deleted agent ends, plainly, instead of waiting for ever
    let orphan = bipbridge::jobs::load(&config, &first).unwrap();
    assert_eq!(orphan["state"], "failed", "{orphan:?}");
    assert_eq!(orphan["error"], json!(bipbridge::jobs::AGENT_GONE));
    forget(&config, &agent, &second).await;
}

/// A live checkout belongs to the exact conversation that is handing it off, even with ample memory.
#[tokio::test]
async fn navigation_handoff_keeps_the_live_tab_and_sanitized_steps() {
    for (by, payments) in [("asked", false), ("rescue", false), ("asked", true)] {
        let dir = tempfile::tempdir().unwrap();
        let (fake, url) = gateway(3, 10).await;
        let (mut config, mut agent) = setup(dir.path(), &url);
        if payments {
            config.hermes.isolated = true;
            config.payments.offer_cards = true;
            agent.isolated = true;
            agent.python = vec!["python3".into()];
            agent.hermes_home = Some(config.hermes.home.clone());
            config.agents.insert(agent.name.clone(), agent.clone());
            bipbridge::cards::set_enabled(&config, true).unwrap();
            assert!(bipbridge::card_pay::offered(&config, &agent));
        }
        config.browser.root = dir.path().join("browsers").to_string_lossy().into_owned();
        let place = bipbridge::browsers::folder(&config, "coach");
        std::fs::create_dir_all(&place).unwrap();
        std::fs::write(place.join("ports.json"), r#"{"cdp":19600,"vnc":19601}"#).unwrap();
        std::fs::write(place.join("mcp.json"), r#"{"server":["podman"]}"#).unwrap();
        let client = HermesClient::new(reqwest::Client::new());
        let hub = Arc::new(RunHub::new(client.clone(), None, 7200, None));
        fake.lock().unwrap().runs.insert("parent".into(), json!({"status":"running"}));
        let parent = hub.watch(&agent, "parent", Some("api_person"), true);
        {
            let mut state = parent.state.lock().unwrap();
            state.used_browser = true;
            for step in ["navigate", "type_text", "click_element"] {
                let data = json!({"tool":format!("mcp__stealth__{step}"), "preview":"secret123"});
                state.backlog.push_back(bipbridge::hermes::SSEEvent::new(
                    "tool.completed",
                    data.as_object().unwrap().clone(),
                    "{}",
                ));
            }
        }
        let mut jobs = Jobs::new(SharedConfig::new(config.clone()), client, Some(hub), None, None);
        jobs.memory = Arc::new(|| Some(8192));
        jobs.poll = 0.01;
        let board = Arc::new(jobs);
        let launch = jobs::Launch {
            launched: Some(json!({"agent":"coach","session":"api_person","run":"parent","job":null})),
            ..Default::default()
        };
        let job = board
            .create_launched(&agent, "Checkout", "Continue this checkout.", None, by, Some("api_person"), launch)
            .await
            .unwrap();
        assert_eq!(job.get("browser"), Some(&json!("agent")));
        assert!(!place.join("sessions.json").exists());
        let run = posted_runs(&fake).last().cloned().unwrap();
        let input = run["input"].as_str().unwrap();
        assert!(input.contains("same tab") && input.contains("navigate, type_text, click_element"), "{input}");
        assert!(!input.contains("secret123"));
        let closed = run["model_options"]["closed_tools"].as_array().unwrap();
        assert_eq!(closed.contains(&json!("mcp__bipagents_pay__*")), !payments);
        assert!(closed.contains(&json!("mcp__bipagents_vault__vault_login")));
        assert_eq!(input.contains("call pay_with_card"), payments);
        fake.lock().unwrap().runs.get_mut("parent").unwrap()["status"] = json!("completed");
        board.wait(&id_of(&job)).await;
        assert!(place.join("ports.json").exists());
    }
}

#[tokio::test]
async fn outage_background_task_waits_once_then_continues_the_same_session() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1, 0).await;
    fake.lock().unwrap().failure = Some("model HTTP 503: busy".into());
    let (config, agent) = setup(dir.path(), &url);
    let told: Told = Default::default();
    let board = board(&config, Some(&told));
    let job = board.create_from(&agent, "Schools", "Compare schools.", None, "asked", Some("research")).await.unwrap();
    let id = id_of(&job);
    board.wait(&id).await;
    let mut paused = jobs::load(&config, &id).unwrap();
    assert_eq!(paused["state"], "paused");
    assert_eq!(paused["reason"], "model");
    assert!(paused["report"].as_str().unwrap().contains("trois écoles"));
    assert!(!jobs::at_work_now(&paused, 0.0));
    assert_eq!(board.resume_after_model().await, 0);
    let since = paused["model_wait_since"].clone();
    for round in 2..=3 {
        paused.insert("waiting_since".into(), json!(1.0));
        jobs::save(&config, &paused).unwrap();
        fake.lock().unwrap().failure = (round == 2).then(|| "model stream unavailable: overloaded".into());
        assert_eq!(board.resume_after_model().await, 1);
        board.wait(&id).await;
        paused = jobs::load(&config, &id).unwrap();
        assert_eq!(paused["runs"], round);
        if round == 2 {
            assert_eq!(paused["state"], "paused");
            assert_eq!(paused["model_wait_since"], since);
            let messages = told.lock().unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].1.as_deref(), Some("research"));
            assert!(messages[0].2.contains("reprendrai"), "{messages:?}");
        }
    }
    assert_eq!(paused["state"], "done");
    let g = fake.lock().unwrap();
    assert_eq!(g.requests.iter().filter(|(m, p, _)| m == "POST" && p.ends_with("/api/sessions")).count(), 1);
    assert_eq!(words(&g.runs["r2"]["input"]), jobs::CONTINUE);
    assert_eq!(words(&g.runs["r3"]["input"]), jobs::CONTINUE);
}

#[tokio::test]
async fn outage_background_task_expires_without_another_request() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1, 0).await;
    fake.lock().unwrap().failure = Some("model request failed: operation timed out".into());
    let (config, agent) = setup(dir.path(), &url);
    let board = board(&config, None);
    let id = id_of(&create(&board, &agent, "Schools", "Compare schools.").await.unwrap());
    board.wait(&id).await;
    let mut job = jobs::load(&config, &id).unwrap();
    assert_eq!(job["state"], "paused");
    job.insert("model_wait_since".into(), json!(1.0));
    jobs::save(&config, &job).unwrap();
    assert_eq!(board.resume_after_model().await, 0);
    let job = jobs::load(&config, &id).unwrap();
    assert_eq!(job["state"], "failed");
    assert!(job["finished"].is_number());
    assert_eq!(fake.lock().unwrap().runs.len(), 1);
}

#[tokio::test]
async fn outage_background_task_never_resumes_a_refusal_or_a_partial_stream() {
    for error in ["model HTTP 402: unpaid", "model HTTP 429: insufficient_quota", "model stream error: 503"] {
        let dir = tempfile::tempdir().unwrap();
        let (fake, url) = gateway(1, 0).await;
        fake.lock().unwrap().failure = Some(error.into());
        let (config, agent) = setup(dir.path(), &url);
        let board = board(&config, None);
        let id = id_of(&create(&board, &agent, "Schools", "Compare schools.").await.unwrap());
        board.wait(&id).await;
        assert_eq!(view(&board, &id)["state"], "failed", "{error}");
    }
}

#[tokio::test]
async fn outage_background_task_stopped_while_waiting_stays_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(1, 0).await;
    fake.lock().unwrap().failure = Some("model HTTP 429: busy".into());
    let (config, agent) = setup(dir.path(), &url);
    let board = board(&config, None);
    let id = id_of(&create(&board, &agent, "Schools", "Compare schools.").await.unwrap());
    board.wait(&id).await;
    assert_eq!(view(&board, &id)["state"], "paused");
    assert_eq!(board.stop_launched(&agent, &["api_main".to_string()], true).await, 1);
    assert_eq!(board.resume_after_model().await, 0);
    assert_eq!(view(&board, &id)["reason"], jobs::STOPPED_REASON);
    assert_eq!(fake.lock().unwrap().runs.len(), 1);
}

#[tokio::test]
async fn outage_background_task_reserves_estimates_once_across_runs() {
    // At one euro per million, two abandoned 35k prompts plus another
    // prospective 35k cross ten cents. A repeated snapshot counts only once.
    let dir = tempfile::tempdir().unwrap();
    let (fake, url) = gateway(5, 0).await;
    let estimate = json!({"event": "model.interrupted_estimate", "input": 35_000, "last_input": 35_000, "output": 0});
    fake.lock().unwrap().events = vec![estimate.clone(), estimate];
    fake.lock().unwrap().failure = Some("model request failed: operation timed out".into());
    let (mut config, agent) = setup(dir.path(), &url);
    limited(&mut config, 0.10);
    config.jobs.price_in = 1.0;
    let client = HermesClient::new(reqwest::Client::new());
    let hub = Arc::new(RunHub::new(client.clone(), None, 7200, None));
    let mut board = Jobs::new(SharedConfig::new(config.clone()), client, Some(hub), None, None);
    board.poll = 0.05;
    let board = Arc::new(board);
    let id = id_of(&create(&board, &agent, "Schools", "Compare schools.").await.unwrap());
    board.wait(&id).await;
    let mut job = jobs::load(&config, &id).unwrap();
    assert_eq!(job["state"], "paused");
    assert_eq!(job["estimated_eur"], 0.035);
    assert_eq!(job["eur"], 0.0);
    job.insert("waiting_since".into(), json!(1.0));
    jobs::save(&config, &job).unwrap();
    assert_eq!(board.resume_after_model().await, 1);
    board.wait(&id).await;
    let job = jobs::load(&config, &id).unwrap();
    assert_eq!(job["reason"], "limit", "{job:?}");
    assert_eq!(job["estimated_eur"], 0.07);
    assert_eq!(job["eur"], 0.0);
    assert_eq!(jobs::spent(&job), 0);
}
