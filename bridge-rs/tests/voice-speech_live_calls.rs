//! A Live call lands in the conversation it continued, by the bridge (live_calls.rs): at the hang-up, after its last
//! turn ends in the background, or when the app never said (nothing for IDLE_SECONDS).

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use bipbridge::live_calls::{end_idle, Ending, LiveCalls, OpenCall, IDLE_SECONDS};
use bipbridge::py::time_time;
use common::{auth, config_dict, spawn_fake, TestApp, HERMES_KEY};
use serde_json::{json, Value};

#[derive(Default)]
struct Hermes {
    reads: usize,
    posts: Vec<String>,
    refuse: Option<StatusCode>,
    missing_run_id: bool,
    /// id -> (row, messages)
    sessions: std::collections::HashMap<String, (Value, Vec<Value>)>,
    /// run id -> status
    runs: std::collections::HashMap<String, String>,
}

type Fake = Arc<Mutex<Hermes>>;

async fn handle(State(fake): State<Fake>, request: Request) -> Response {
    assert_eq!(request.headers()["authorization"], format!("Bearer {HERMES_KEY}"));
    let path = request.uri().path().trim_matches('/').to_string();
    let parts: Vec<&str> = path.split('/').collect();
    let mut h = fake.lock().unwrap();
    if matches!(parts.as_slice(), ["api", "sessions", "live1", "messages"]) {
        h.reads += 1;
    }
    match parts.as_slice() {
        ["v1", "runs"] if request.method() == "POST" => {
            h.posts.push(request.headers()["idempotency-key"].to_str().unwrap().to_owned());
            if let Some(status) = h.refuse {
                return status.into_response();
            }
            let ack = if h.missing_run_id { json!({}) } else { json!({"run_id": "after"}) };
            (StatusCode::ACCEPTED, Json(ack)).into_response()
        }
        ["api", "sessions"] if request.method() == "POST" => Json(json!({"session": {"id": "live1"}})).into_response(), // the call's session
        ["api", "sessions", id] => match h.sessions.get(*id) {
            Some((row, _)) => Json(json!({"session": row})).into_response(),
            None => (StatusCode::NOT_FOUND, Json(json!({"error": "Session not found"}))).into_response(),
        },
        ["api", "sessions", id, "messages"] => match h.sessions.get(*id) {
            Some((_, messages)) => Json(json!({"messages": messages})).into_response(),
            None => (StatusCode::NOT_FOUND, Json(json!({"error": "Session not found"}))).into_response(),
        },
        ["v1", "runs", id] => match h.runs.get(*id) {
            Some(status) => Json(json!({"run_id": id, "status": status})).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    fake: Fake,
    app: TestApp,
}

async fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let fake: Fake = Arc::new(Mutex::new(Hermes::default()));
    fake.lock()
        .unwrap()
        .sessions
        .insert("api_main".into(), (json!({"id": "api_main", "title": "Discussion", "message_count": 4}), vec![]));
    let url = spawn_fake(Router::new().fallback(any(handle)).with_state(fake.clone())).await;
    let urls = common::Urls { hermes: url, ..Default::default() };
    let app = TestApp::new(bipbridge::config::parse_config(&config_dict(dir.path(), &urls), None).unwrap());
    Setup { _dir: dir, fake, app }
}

fn call(started: f64, last: f64, messages: Vec<Value>) -> (Value, Vec<Value>) {
    (
        json!({"id": "live1", "title": "Live · 10:05", "started_at": started, "last_active": last,
            "message_count": messages.len()}),
        messages,
    )
}

fn said() -> Vec<Value> {
    vec![
        json!({"role": "user", "content": "<!--bip:call-start\nThe person just started a voice call\n-->"}),
        json!({"role": "assistant", "content": "Salut !"}),
        json!({"role": "user", "content": "Fais-moi une fiche des boulangeries du quartier"}),
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1"}]}),
        json!({"role": "tool", "content": "{\"ok\": true}"}),
        json!({"role": "assistant", "content": "La voilà, je te la mets dans la conversation.\nMEDIA:/bipagents/pages/boulangeries.html"}),
    ]
}

/// What waits for the next message written in `session` (threads/send.rs takes it), the current time left out.
async fn notes(app: &TestApp, session: &str) -> String {
    common::without_now(&common::notes(app, "Wellness", session, "").await)
}

async fn records_of(app: &TestApp, session: &str) -> Vec<Value> {
    let (k, v) = auth();
    app.get(&format!("/v1/live/calls?agent=Wellness&session={session}"), &[(k, v.as_str())]).await.json()["calls"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// The background end, waited for (a few seconds at most).
async fn wait_for(app: &TestApp, session: &str, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    for _ in 0..100 {
        let records = records_of(app, session).await;
        if done(&records) {
            return records;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the call never landed in {session}");
}

#[tokio::test]
async fn a_hung_up_call_lands_in_its_conversation() {
    let s = setup().await;
    let now = time_time();
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(now - 250.0, now - 5.0, said()));
    let (k, v) = auth();
    let a = [(k, v.as_str())];
    let started = s
        .app
        .send_json(
            "POST",
            "/v1/live/calls/start",
            &a,
            &json!({"agent": "Wellness", "session": "api_main"}),
        )
        .await;
    assert_eq!(started.json(), json!({"ok": true, "live_session": "live1"}));
    let name = s.app.app.state.config().agent(Some("Wellness")).unwrap().name.clone();
    let calls = LiveCalls::of(&s.app.app.state.briefs);
    assert_eq!(calls.open_calls().len(), 1);

    let ended = s
        .app
        .send_json(
            "POST",
            "/v1/live/calls",
            &a,
            &json!({"agent": "Wellness", "session": "api_main", "live_session": "live1"}),
        )
        .await;
    assert_eq!(ended.json(), json!({"ok": true}));
    let records = wait_for(&s.app, "api_main", |r| !r.is_empty()).await;
    let record = &records[0];
    assert_eq!(record["id"], "live1");
    assert_eq!(record["working"], false);
    assert_eq!(record["late"], false);
    assert_eq!(record["ended_by"], "hangup");
    assert!(record["seconds"].as_f64().unwrap() >= 240.0, "{record}");
    assert_eq!(record["media"], json!(["/bipagents/pages/boulangeries.html"]));
    let lines = record["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 3, "the opening and the tools left out: {record}");
    assert_eq!(lines[1], json!({"role": "user", "text": "Fais-moi une fiche des boulangeries du quartier"}));
    assert!(record.get("recapped").is_none(), "bookkeeping not listed");
    assert!(calls.open_calls().is_empty());
    // the agent gets the call with the next message written there, the page named
    let recap = notes(&s.app, "api_main").await;
    assert!(recap.starts_with("<!--bip:call\nVoice call of "), "{recap}");
    assert!(recap.contains("The person: Fais-moi une fiche"));
    assert!(recap.contains("MEDIA:/bipagents/pages/boulangeries.html"));
    // and its next briefs know it
    assert_eq!(s.app.app.state.briefs.load(&name, "api_main")["calls"][0]["live_session"], "live1");
}

#[tokio::test]
async fn a_turn_going_on_at_the_hang_up_ends_in_the_background() {
    let s = setup().await;
    let now = time_time();
    let mut messages = said();
    messages.truncate(5); // the person asked, a tool runs
    {
        let mut h = s.fake.lock().unwrap();
        h.sessions.insert("live1".into(), call(now - 120.0, now, messages));
        h.runs.insert("run_7".into(), "running".into());
    }
    let agent = s.app.app.state.config().agent(Some("Wellness")).unwrap().clone();
    let mut ending = Ending::hangup(agent, "api_main", "live1", Some("run_7".into()));
    ending.poll = 0.05;
    let state = s.app.app.state.clone();
    let task = tokio::spawn(async move { bipbridge::live_calls::end_call(&state, ending).await });
    // shown at once, « still working »
    let records = wait_for(&s.app, "api_main", |r| !r.is_empty()).await;
    assert_eq!(records[0]["working"], true);
    assert_eq!(records[0]["media"], json!([]));
    // the turn ends: its answer and its page land there
    {
        let mut h = s.fake.lock().unwrap();
        h.sessions.insert("live1".into(), call(now - 120.0, time_time(), said()));
        h.runs.insert("run_7".into(), "completed".into());
    }
    let record = tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap().unwrap();
    assert_eq!(record["working"], false);
    assert_eq!(record["late"], true);
    assert_eq!(record["media"], json!(["/bipagents/pages/boulangeries.html"]));
    let records = records_of(&s.app, "api_main").await;
    assert_eq!(records.len(), 1, "the same call, updated");
    assert_eq!(records[0]["late"], true);
}

#[tokio::test]
async fn a_turn_hermes_keeps_no_run_for_is_read_from_its_messages() {
    let s = setup().await;
    let now = time_time();
    let mut messages = said();
    messages.truncate(3); // asked, no answer yet; no run on /v1/runs (a chat/stream turn)
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(now - 60.0, now, messages));
    let agent = s.app.app.state.config().agent(Some("Wellness")).unwrap().clone();
    let mut ending = Ending::hangup(agent, "api_main", "live1", Some("stream_run".into()));
    ending.poll = 0.05;
    let state = s.app.app.state.clone();
    let task = tokio::spawn(async move { bipbridge::live_calls::end_call(&state, ending).await });
    wait_for(&s.app, "api_main", |r| r.first().is_some_and(|c| c["working"] == true)).await;
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(now - 60.0, time_time(), said()));
    let record = tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap().unwrap();
    assert_eq!(record["late"], true);
    assert_eq!(record["lines"].as_array().unwrap().len(), 3);
}

fn idle_closing(s: &Setup, now: f64) -> std::path::PathBuf {
    let calls = LiveCalls::of(&s.app.app.state.briefs);
    let at = now - IDLE_SECONDS - 400.0;
    let name = s.app.app.state.config().agent(Some("Wellness")).unwrap().name.clone();
    let saved = json!({"calls": [], "closing": [{
        "agent": name, "session": "api_main", "live_session": "live1", "started_at": at, "after": []
    }]});
    std::fs::create_dir_all(&calls.folder).unwrap();
    let path = std::path::Path::new(&calls.folder).join("open.json");
    std::fs::write(&path, saved.to_string()).unwrap();
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(at, now - IDLE_SECONDS - 30.0, said()));
    path
}

#[tokio::test]
async fn credit_used_up_every_sweep_ends_the_call_again() {
    // Credit is process-wide. Never write the caller's file or affect sibling tests.
    let Some(home) = std::env::var_os("LIVE_CREDIT_TEST_HOME") else {
        let home = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "credit_used_up_every_sweep_ends_the_call_again", "--nocapture"])
            .env("HOME", home.path())
            .env("LIVE_CREDIT_TEST_HOME", home.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };
    assert_eq!(bipbridge::credit::home(), std::path::PathBuf::from(home));
    let credit = bipbridge::credit::file_of(&bipbridge::credit::home());
    std::fs::create_dir_all(credit.parent().unwrap()).unwrap();
    std::fs::write(credit, json!({"state": "full", "resumes": 4.0e9}).to_string()).unwrap();
    let s = setup().await;
    let now = time_time();
    let path = idle_closing(&s, now);
    let mut ends = Vec::new();
    for i in 0..4 {
        ends.push(end_idle(&s.app.app.state, now + f64::from(i) * 60.0).await);
        if i == 0 {
            wait_for(&s.app, "api_main", |_| !path.exists()).await;
        }
    }
    let h = s.fake.lock().unwrap();
    println!("ends per sweep {ends:?}, live reads {}, posts {}, entry kept {}", h.reads, h.posts.len(), path.exists());
    assert_eq!(ends, [1, 0, 0, 0]);
    assert_eq!(h.reads, 1);
    assert!(h.posts.is_empty() && !path.exists());
}

/// 26/12: « voilà ta page » at the goodbye (a file nobody made), then silence, the page noted never made.
#[tokio::test]
async fn a_note_is_owed_whatever_the_agent_said_in_the_call() {
    for (after, asked) in [(json!(["the page of the bakeries"]), 2), (json!([]), 1)] {
        let s = setup().await;
        let now = time_time();
        let path = idle_closing(&s, now);
        let mut open: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        open["closing"][0]["after"] = after;
        std::fs::write(&path, open.to_string()).unwrap();
        s.fake.lock().unwrap().runs.insert("after".into(), "completed".into()); // without a word
        assert_eq!(end_idle(&s.app.app.state, now).await, 1);
        wait_for(&s.app, "api_main", |_| s.fake.lock().unwrap().posts.len() >= asked).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(s.fake.lock().unwrap().posts.len(), asked);
    }
}

#[tokio::test]
async fn restart_after_recording_dispatches_from_the_record_even_if_the_live_session_is_gone() {
    let s = setup().await;
    let now = time_time();
    let path = idle_closing(&s, now);
    let agent = s.app.app.state.config().agent(Some("Wellness")).unwrap().clone();
    let calls = LiveCalls::of(&s.app.app.state.briefs);
    let record = json!({
        "id": "live1", "working": false, "ended_by": "app", "media": [],
        "lines": [{"role": "user", "text": "Links?"}, {"role": "assistant", "text": "I'll send them."}]
    });
    calls.keep(&agent.name, "api_main", record.clone()).unwrap();
    s.fake.lock().unwrap().sessions.remove("live1");
    for i in 0..3 {
        assert_eq!(end_idle(&s.app.app.state, now + 60.0 * f64::from(i)).await, 0);
    }
    wait_for(&s.app, "api_main", |_| !s.fake.lock().unwrap().posts.is_empty()).await;
    assert!(!path.exists());
    assert_eq!(calls.record(&agent.name, "api_main", "live1"), Some(record));
    let h = s.fake.lock().unwrap();
    assert_eq!(h.reads, 0);
    assert_eq!(h.posts.len(), 1);
}

#[tokio::test]
async fn rejected_starts_retry_only_dispatch_with_increasing_delays() {
    let s = setup().await;
    let now = time_time();
    let path = idle_closing(&s, now);
    s.fake.lock().unwrap().refuse = Some(StatusCode::CONFLICT);
    assert_eq!(end_idle(&s.app.app.state, now).await, 1);
    let pending = || std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    for attempt in 1..=2 {
        wait_for(&s.app, "api_main", |_| pending().is_some_and(|b| b["closing"][0]["attempts"] == attempt)).await;
        let due = pending().unwrap()["closing"][0]["retry_at"].as_f64().unwrap();
        assert!(due >= now + 60.0 * f64::from(attempt));
        assert_eq!(end_idle(&s.app.app.state, due - 1.0).await, 0);
        assert_eq!(s.fake.lock().unwrap().posts.len(), attempt as usize);
        s.fake.lock().unwrap().refuse = (attempt == 1).then_some(StatusCode::CONFLICT);
        assert_eq!(end_idle(&s.app.app.state, due + 1.0).await, 0);
    }
    wait_for(&s.app, "api_main", |_| s.fake.lock().unwrap().posts.len() == 3).await;
    assert!(!path.exists());
    let h = s.fake.lock().unwrap();
    assert_eq!(h.reads, 1);
    assert!(h.posts.iter().all(|key| key == &h.posts[0]));
}

#[tokio::test]
async fn a_conversation_deleted_during_backoff_stops_the_sweeps() {
    let s = setup().await;
    let now = time_time();
    let path = idle_closing(&s, now);
    s.fake.lock().unwrap().refuse = Some(StatusCode::CONFLICT);
    assert_eq!(end_idle(&s.app.app.state, now).await, 1);
    wait_for(&s.app, "api_main", |_| {
        std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|b| b["closing"][0]["attempts"] == 1)
    }).await;
    s.fake.lock().unwrap().refuse = Some(StatusCode::GONE);
    assert_eq!(end_idle(&s.app.app.state, now + 600.0).await, 0);
    wait_for(&s.app, "api_main", |_| s.fake.lock().unwrap().posts.len() == 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!path.exists());
    assert_eq!(end_idle(&s.app.app.state, now + 3600.0).await, 0);
    assert_eq!(s.fake.lock().unwrap().posts.len(), 2);
}

#[tokio::test]
async fn accepted_without_run_id_never_reopens_the_call() {
    let s = setup().await;
    let now = time_time();
    let path = idle_closing(&s, now);
    s.fake.lock().unwrap().missing_run_id = true;
    assert_eq!(end_idle(&s.app.app.state, now).await, 1);
    wait_for(&s.app, "api_main", |_| !s.fake.lock().unwrap().posts.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(end_idle(&s.app.app.state, now + 3600.0).await, 0);
    assert!(!path.exists());
    assert_eq!(s.fake.lock().unwrap().posts.len(), 1);
}

#[tokio::test]
async fn idle_recovers_a_closing_call_only_in_the_original_conversation() {
    let s = setup().await;
    let now = time_time();
    let name = s.app.app.state.config().agent(Some("Wellness")).unwrap().name.clone();
    let calls = LiveCalls::of(&s.app.app.state.briefs);
    let at = now - IDLE_SECONDS - 400.0;
    let saved = json!({"calls": [], "closing": [{
        "agent": name, "session": "api_main", "live_session": "live1", "started_at": at, "after": ["two links"]
    }]});
    std::fs::create_dir_all(&calls.folder).unwrap();
    let path = std::path::Path::new(&calls.folder).join("open.json");
    std::fs::write(&path, saved.to_string()).unwrap();
    assert!(calls.open_calls().is_empty());
    assert!(calls.note_after(&name, None, "another task").is_err());
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(at, now - 30.0, said()));
    assert_eq!(end_idle(&s.app.app.state, now).await, 0);
    assert!(path.exists());
    assert_eq!(end_idle(&s.app.app.state, now + IDLE_SECONDS).await, 1);
    // The closing entry is now consumed by the background turn at dispatch.
    wait_for(&s.app, "api_main", |_| !path.exists()).await;
    let records = records_of(&s.app, "api_main").await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["ended_by"], "idle");
    assert_eq!(end_idle(&s.app.app.state, now + IDLE_SECONDS).await, 0);
}

#[tokio::test]
async fn a_call_the_app_never_ended_lands_after_a_quiet_while() {
    let s = setup().await;
    let now = time_time();
    let name = s.app.app.state.config().agent(Some("Wellness")).unwrap().name.clone();
    let calls = LiveCalls::of(&s.app.app.state.briefs);
    calls
        .note_start(OpenCall {
            agent: name.clone(),
            session: "api_main".into(),
            live_session: "live1".into(),
            started_at: now - IDLE_SECONDS - 400.0,
            after: Vec::new(),
        })
        .unwrap();
    // still active a moment ago: left alone
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(now - IDLE_SECONDS - 400.0, now - 30.0, said()));
    assert_eq!(end_idle(&s.app.app.state, now).await, 0);
    assert_eq!(calls.open_calls().len(), 1);
    // quiet for long enough (the app was quit): ended, from its last activity
    let last = now - IDLE_SECONDS - 60.0;
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(now - IDLE_SECONDS - 400.0, last, said()));
    assert_eq!(end_idle(&s.app.app.state, now).await, 1);
    assert!(calls.open_calls().is_empty());
    let records = records_of(&s.app, "api_main").await;
    assert_eq!(records[0]["ended_by"], "idle");
    assert_eq!(records[0]["seconds"], json!(340.0));
    // the app comes back and hangs up later: the same call, no second recap of what was given already
    assert!(notes(&s.app, "api_main").await.contains("bip:call"));
    let agent = s.app.app.state.config().agent(Some("Wellness")).unwrap().clone();
    bipbridge::live_calls::end_call(&s.app.app.state, Ending::hangup(agent, "api_main", "live1", None)).await.unwrap();
    assert_eq!(records_of(&s.app, "api_main").await.len(), 1);
    // nothing new said since: no second recap
    let again = notes(&s.app, "api_main").await;
    assert!(!again.contains("The person:"), "{again}");
}

#[tokio::test]
async fn a_call_where_nothing_was_said_leaves_nothing() {
    let s = setup().await;
    let now = time_time();
    let opening = said()[..2].to_vec();
    s.fake.lock().unwrap().sessions.insert("live1".into(), call(now - 20.0, now, opening));
    let agent = s.app.app.state.config().agent(Some("Wellness")).unwrap().clone();
    assert!(bipbridge::live_calls::end_call(&s.app.app.state, Ending::hangup(agent, "api_main", "live1", None))
        .await
        .is_none());
    assert!(records_of(&s.app, "api_main").await.is_empty());
}

#[tokio::test]
async fn the_routes_check_what_they_get() {
    let s = setup().await;
    let (k, v) = auth();
    let a = [(k, v.as_str())];
    assert_eq!(s.app.get("/v1/live/calls?agent=Wellness&session=x", &[]).await.status, 401);
    assert_eq!(s.app.get("/v1/live/calls?agent=Nobody&session=x", &a).await.status, 404);
    assert_eq!(s.app.get("/v1/live/calls?agent=Wellness", &a).await.status, 422);
    assert_eq!(s.app.get("/v1/live/calls?agent=Wellness&session=x", &a).await.json(), json!({"calls": []}));
    let resp = s
        .app
        .send_json(
            "POST",
            "/v1/live/calls/start",
            &a,
            &json!({"agent": "Wellness", "prelude": "x".repeat(40_001)}),
        )
        .await;
    assert_eq!(resp.status, 422);
}
