//! Two agents' own conversation (agent_pairs.rs): the target answers in a hidden conversation of its own for the pair,
//! made once and used again, never in its Bot Chat; the bridge keeps the thread and its exchanges, listed for both
//! agents by the person's app only.

mod common;

use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::Router;
use bipbridge::agent_pairs::{self, Answer};
use bipbridge::config::parse_config;
use common::{auth, config_dict, spawn_fake, TestApp, Urls};
use serde_json::{json, Value};

#[derive(Clone, Default)]
struct Fake {
    /// (method, path, body) of each call.
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
}

async fn hermes(State(fake): State<Fake>, request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let n = {
        let mut calls = fake.calls.lock().unwrap();
        calls.push((method.clone(), path.clone(), body));
        calls.len()
    };
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/api/sessions") => {
            (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": format!("s{n}")}}))).into_response()
        }
        ("PATCH", _) => axum::Json(json!({})).into_response(),
        ("POST", p) if p.ends_with("/v1/runs") => {
            (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": format!("r{n}")}))).into_response()
        }
        ("GET", p) if p.contains("/v1/runs/") => {
            axum::Json(json!({"status": "completed", "output": "  Sept heures.  "})).into_response()
        }
        _ => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
    }
}

#[tokio::test]
async fn the_target_answers_in_the_pairs_own_conversation() {
    let fake = Fake::default();
    let url = spawn_fake(Router::new().fallback(hermes).with_state(fake.clone())).await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Quotidien": {"hermes_url": format!("{url}/p/quotidien"), "hermes_key": "q".repeat(32)},
        "Coach": {"hermes_url": format!("{url}/p/coach"), "hermes_key": "c".repeat(32)},
    });
    let config = parse_config(&d, None).unwrap();
    let asker = config.agent(Some("quotidien")).unwrap().clone();
    let target = config.agent(Some("coach")).unwrap().clone();
    let http = reqwest::Client::new();

    let answer = agent_pairs::ask_from_origin(&http, None, &config, &asker, &target, "Combien d'heures ?", 30.0, None, None, None, None).await;
    assert_eq!(answer, Answer::Text("Sept heures.".into()));
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &asker, &target, "Et hier ?", 30.0, None, None, None, None).await;
    assert_eq!(answer, Answer::Text("Sept heures.".into()));

    let calls = fake.calls.lock().unwrap().clone();
    let created: Vec<_> = calls.iter().filter(|(m, p, _)| m == "POST" && p.ends_with("/api/sessions")).collect();
    assert_eq!(created.len(), 1, "one conversation for the pair, used again");
    assert_eq!(created[0].1, "/p/coach/api/sessions");
    let id = agent_pairs::pair_id("quotidien", "coach");
    assert_eq!(created[0].2["title"], json!(format!("BipAgents · ⇄ {id}")));
    assert!(calls.iter().any(|(m, _, b)| m == "PATCH" && b["hidden"] == json!(true)));
    let runs: Vec<_> = calls.iter().filter(|(m, p, _)| m == "POST" && p.ends_with("/v1/runs")).collect();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|(_, p, b)| p == "/p/coach/v1/runs" && b["session_id"] == json!("s1")));
    let input = runs[0].2["input"].as_str().unwrap();
    assert!(input.contains("<!--bip:pair\nThis is your own conversation with Quotidien (@quotidien)"), "{input}");
    assert!(input.contains("\nMessage from Quotidien (@quotidien): Combien d'heures ?\n<!--bip:tell "), "{input}");

    // kept by the bridge: one exchange of four messages, the same pair for both agents
    let pair = agent_pairs::get(&config, &id).unwrap();
    assert_eq!(pair.agents, vec!["coach".to_string(), "quotidien".to_string()]);
    assert_eq!(pair.sessions.get("coach").map(String::as_str), Some("s1"));
    let kinds: Vec<_> = pair.messages.iter().map(|m| (m.from.as_str(), m.kind.as_str())).collect();
    assert_eq!(kinds, [("quotidien", "ask"), ("coach", "answer"), ("quotidien", "ask"), ("coach", "answer")]);
    assert_eq!(pair.exchanges.len(), 1);
    assert_eq!(pair.exchanges[0].count, 4);
    assert_eq!(agent_pairs::of_agent(&config, "quotidien").len(), 1);
    assert_eq!(agent_pairs::of_agent(&config, "coach").len(), 1);

    // the person's app reads them; nobody else
    let app = TestApp::new(config.clone());
    let (name, value) = auth();
    let listed = app.get("/v1/agent-pairs?agent=coach", &[(name, value.as_str())]).await;
    assert_eq!(listed.status, 200);
    let view = &listed.json()["pairs"][0];
    assert_eq!(view["messages"], json!(4));
    assert_eq!(view["agents"][1]["name"], json!("Quotidien"));
    assert_eq!(view["exchanges"][0]["from"], json!("quotidien"));
    let thread = app.get(&format!("/v1/agent-pairs/{id}"), &[(name, value.as_str())]).await;
    assert_eq!(thread.json()["thread"].as_array().unwrap().len(), 4);
    assert_eq!(app.get("/v1/agent-pairs?agent=coach", &[]).await.status, 401);
    assert_eq!(app.get("/v1/agent-pairs?agent=ghost", &[(name, value.as_str())]).await.status, 404);
}

/// A fake Hermes whose Coach turns run until `release` (Quotidien's end at once): a turn waiting on another.
#[derive(Clone, Default)]
struct Slow {
    calls: Calls,
    release: Arc<std::sync::atomic::AtomicBool>,
}

async fn slow_hermes(State(fake): State<Slow>, request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let n = {
        let mut calls = fake.calls.lock().unwrap();
        calls.push((method.clone(), path.clone(), body));
        calls.len()
    };
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/api/sessions") => {
            (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": format!("s{n}")}}))).into_response()
        }
        ("PATCH", _) => axum::Json(json!({})).into_response(),
        ("POST", p) if p.ends_with("/v1/runs") => {
            (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": format!("r{n}")}))).into_response()
        }
        ("GET", p) if p.starts_with("/p/coach/v1/runs/") => {
            if fake.release.load(std::sync::atomic::Ordering::SeqCst) {
                axum::Json(json!({"status": "completed", "output": "Sept heures."})).into_response()
            } else {
                axum::Json(json!({"status": "running"})).into_response()
            }
        }
        ("GET", p) if p.contains("/v1/runs/") => {
            axum::Json(json!({"status": "completed", "output": "Oui, le menu est prêt."})).into_response()
        }
        _ => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
    }
}

type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

fn started_by(calls: &Calls, agent: &str) -> usize {
    let path = format!("/p/{agent}/v1/runs");
    calls.lock().unwrap().iter().filter(|(m, p, _)| m == "POST" && *p == path).count()
}

#[tokio::test]
async fn a_reply_back_never_waits_on_the_pair_and_a_cycle_is_told_at_once() {
    use bipbridge::agent_hops::{self, Step};
    let fake = Slow::default();
    let url = spawn_fake(Router::new().fallback(slow_hermes).with_state(fake.clone())).await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Quotidien": {"hermes_url": format!("{url}/p/quotidien"), "hermes_key": "q".repeat(32)},
        "Coach": {"hermes_url": format!("{url}/p/coach"), "hermes_key": "c".repeat(32)},
    });
    let config = parse_config(&d, None).unwrap();
    let quotidien = config.agent(Some("quotidien")).unwrap().clone();
    let coach = config.agent(Some("coach")).unwrap().clone();
    let http = reqwest::Client::new();

    // Quotidien's turn asks Coach (hop 1): Coach's turn goes on
    let root = format!("root-{}", std::process::id());
    let Step::Go { chain, hop: 1 } = agent_hops::step("quotidien", Some(&root), "coach", 1.0) else { panic!("refused") };
    let first = {
        let (http, config, q, c, chain) = (http.clone(), config.clone(), quotidien.clone(), coach.clone(), chain.clone());
        tokio::spawn(async move { agent_pairs::ask_from_origin(&http, None, &config, &q, &c, "Combien ?", 30.0, Some(&chain), None, None, None).await })
    };
    let since = std::time::Instant::now();
    while started_by(&fake.calls, "coach") == 0 {
        assert!(since.elapsed().as_secs() < 5, "Coach's turn never started");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // from that turn, Coach writes back to Quotidien (A → B → A): answered in Quotidien's conversation of the pair,
    // at once, never waiting on Coach's turn (until 6/11: the pair's lock, 600 s)
    let back = std::time::Instant::now();
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &coach, &quotidien, "Le menu ?", 30.0, Some(&chain), None, None, None).await;
    assert_eq!(answer, Answer::Text("Oui, le menu est prêt.".into()));
    assert!(back.elapsed().as_secs_f64() < 5.0, "waited {:?}", back.elapsed());

    // and Quotidien writing to Coach again in this exchange (B → A → B): Coach waits for it, told at once
    let cycle = std::time::Instant::now();
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &quotidien, &coach, "Et hier ?", 30.0, Some(&chain), None, None, None).await;
    assert_eq!(answer, Answer::Cycle);
    assert!(cycle.elapsed().as_secs_f64() < 1.0, "waited {:?}", cycle.elapsed());
    assert_eq!(started_by(&fake.calls, "coach"), 1, "nothing sent to Coach");

    // Coach's turn ends: the first ask gets its answer; the thread has the four messages, not the refused one
    fake.release.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(first.await.unwrap(), Answer::Text("Sept heures.".into()));
    let pair = agent_pairs::get(&config, &agent_pairs::pair_id("quotidien", "coach")).unwrap();
    let kinds: Vec<_> = pair.messages.iter().map(|m| (m.from.as_str(), m.kind.as_str())).collect();
    assert_eq!(kinds, [("quotidien", "ask"), ("coach", "ask"), ("quotidien", "answer"), ("coach", "answer")]);
    // the conversation free again: a new message of the chain goes
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &quotidien, &coach, "Et hier ?", 30.0, Some(&chain), None, None, None).await;
    assert_eq!(answer, Answer::Text("Sept heures.".into()));
}

/// A fake Hermes whose Coach is busy: its turn is still running for `busy_polls` polls of its status (a long piece of
/// work, or a turn Hermes runs after another one of Coach's), then ends with its answer.
#[derive(Clone, Default)]
struct Busy {
    calls: Calls,
    polls: Arc<std::sync::atomic::AtomicUsize>,
    busy_polls: usize,
}

async fn busy_hermes(State(fake): State<Busy>, request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let n = {
        let mut calls = fake.calls.lock().unwrap();
        calls.push((method.clone(), path.clone(), body));
        calls.len()
    };
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/api/sessions") => {
            (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": format!("s{n}")}}))).into_response()
        }
        ("PATCH", _) => axum::Json(json!({})).into_response(),
        ("POST", p) if p.ends_with("/stop") => axum::Json(json!({"status": "stopping"})).into_response(),
        ("POST", p) if p.ends_with("/v1/runs") => {
            (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": format!("r{n}")}))).into_response()
        }
        ("GET", p) if p.contains("/v1/runs/") => {
            if fake.polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < fake.busy_polls {
                axum::Json(json!({"status": "running"})).into_response()
            } else {
                axum::Json(json!({"status": "completed", "output": "Trois offres sous 900 €."})).into_response()
            }
        }
        _ => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
    }
}

/// 27/11, Alex's place (1.1 final): Bip wrote to Chasseur Mac while Chasseur Mac was busy, its turn longer than the
/// call's wait. The bridge stopped Chasseur Mac's turn and noted « couldn't answer » (`Answer::Unreachable`; Bip:
/// « didn't answer, its server is busy or down »), its work and answer lost, every message after it the same. A busy
/// target's turn goes on: the asker is told it is still on it (`Waiting`), the answer is kept in the pair's thread.
#[tokio::test]
async fn a_busy_target_is_never_cut_nor_said_unreachable() {
    // its own pair (agents of its own): the pairs' turn locks are the process's, shared by the tests running alongside
    let fake = Busy { busy_polls: 3, ..Busy::default() };
    let url = spawn_fake(Router::new().fallback(busy_hermes).with_state(fake.clone())).await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Guide": {"hermes_url": format!("{url}/p/guide"), "hermes_key": "g".repeat(32)},
        "Veille": {"hermes_url": format!("{url}/p/veille"), "hermes_key": "v".repeat(32)},
    });
    let config = parse_config(&d, None).unwrap();
    let asker = config.agent(Some("guide")).unwrap().clone();
    let target = config.agent(Some("veille")).unwrap().clone();
    let http = reqwest::Client::new();

    // its turn ends after ~3 s, past the call's 1 s: its answer, never « couldn't answer »
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &asker, &target, "Tu as trouvé quoi ?", 1.0, None, None, None, None).await;
    assert_eq!(answer, Answer::Text("Trois offres sous 900 €.".into()));
    let calls = fake.calls.lock().unwrap().clone();
    assert!(!calls.iter().any(|(m, p, _)| m == "POST" && p.ends_with("/stop")), "the busy turn was stopped");
    let pair = agent_pairs::get(&config, &agent_pairs::pair_id("guide", "veille")).unwrap();
    let kinds: Vec<_> = pair.messages.iter().map(|m| (m.from.as_str(), m.kind.as_str(), m.text.as_str())).collect();
    assert_eq!(kinds, [("guide", "ask", "Tu as trouvé quoi ?"), ("veille", "answer", "Trois offres sous 900 €.")]);
}

/// A fake Hermes where every turn in the target's first conversation of the pair fails at once (a conversation Hermes
/// or the model no longer takes: a turn left there, a history refused), its other conversations as usual.
#[derive(Clone, Default)]
struct Broken {
    calls: Calls,
    /// run id -> its session
    runs: Arc<Mutex<std::collections::HashMap<String, String>>>,
}

async fn broken_hermes(State(fake): State<Broken>, request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let n = {
        let mut calls = fake.calls.lock().unwrap();
        calls.push((method.clone(), path.clone(), body.clone()));
        calls.len()
    };
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/api/sessions") => {
            (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": format!("s{n}")}}))).into_response()
        }
        ("PATCH", _) => axum::Json(json!({})).into_response(),
        ("POST", p) if p.ends_with("/v1/runs") => {
            let run = format!("r{n}");
            fake.runs.lock().unwrap().insert(run.clone(), body["session_id"].as_str().unwrap_or("").to_string());
            (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": run}))).into_response()
        }
        ("GET", p) if p.contains("/v1/runs/") => {
            let run = p.rsplit('/').next().unwrap_or("").to_string();
            let session = fake.runs.lock().unwrap().get(&run).cloned().unwrap_or_default();
            if session == "s1" {
                axum::Json(json!({"status": "failed", "error": "invalid_request_error: tool_call_ids did not have response \
messages", "output": ""})).into_response()
            } else {
                axum::Json(json!({"status": "completed", "output": "Trois offres sous 900 €."})).into_response()
            }
        }
        _ => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
    }
}

/// 27/11, Alex's place: once the target's conversation of the pair failed every turn at once, every message after it
/// came back « couldn't answer », for good (the conversation kept in the pair's book). Now the turn is tried once
/// more in a new hidden conversation, and that one is kept.
#[tokio::test]
async fn a_conversation_that_fails_every_turn_is_replaced_once() {
    let fake = Broken::default();
    let url = spawn_fake(Router::new().fallback(broken_hermes).with_state(fake.clone())).await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Bip": {"hermes_url": format!("{url}/p/bip"), "hermes_key": "b".repeat(32)},
        "Chasseur": {"hermes_url": format!("{url}/p/agent_a8c8e457"), "hermes_key": "c".repeat(32),
                     "display_name": "Chasseur Mac"},
    });
    let config = parse_config(&d, None).unwrap();
    let bip = config.agent(Some("bip")).unwrap().clone();
    let target = config.agent(Some("chasseur")).unwrap().clone();
    let http = reqwest::Client::new();

    let answer = agent_pairs::ask_from_origin(&http, None, &config, &bip, &target, "Tu as trouvé quoi ?", 30.0, None, None, None, None).await;
    assert_eq!(answer, Answer::Text("Trois offres sous 900 €.".into()));
    let pair = agent_pairs::get(&config, &agent_pairs::pair_id("bip", "chasseur")).unwrap();
    let kept = pair.sessions.get("chasseur").cloned().unwrap();
    assert_ne!(kept, "s1", "the failing conversation is replaced");
    // and the next message goes to the new one at once
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &bip, &target, "Et le budget ?", 30.0, None, None, None, None).await;
    assert_eq!(answer, Answer::Text("Trois offres sous 900 €.".into()));
    let created = fake.calls.lock().unwrap().iter().filter(|(m, p, _)| m == "POST" && p.ends_with("/api/sessions")).count();
    assert_eq!(created, 2, "one new conversation, kept");
}

async fn failing_hermes(State(fake): State<Fake>, request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    let n = {
        let mut calls = fake.calls.lock().unwrap();
        calls.push((method.clone(), path.clone(), Value::Null));
        calls.len()
    };
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/api/sessions") => {
            (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": format!("s{n}")}}))).into_response()
        }
        ("PATCH", _) => axum::Json(json!({})).into_response(),
        ("POST", p) if p.ends_with("/v1/runs") => {
            (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": format!("r{n}")}))).into_response()
        }
        ("GET", p) if p.contains("/v1/runs/") => {
            axum::Json(json!({"status": "failed", "error": "provider: 400 bad request", "output": ""})).into_response()
        }
        _ => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
    }
}

/// 27/11: a « couldn't answer » says why in the pair's thread (`cause`, a code the apps word), so it shows on a place
/// whose logs nobody reads. A turn failed in a new conversation too: « failed »; Hermes not answering: « restarting ».
#[tokio::test]
async fn a_couldnt_answer_notice_says_why() {
    let fake = Fake::default();
    let url = spawn_fake(Router::new().fallback(failing_hermes).with_state(fake.clone())).await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Ask": {"hermes_url": format!("{url}/p/ask"), "hermes_key": "a".repeat(32)},
        "Failing": {"hermes_url": format!("{url}/p/failing"), "hermes_key": "f".repeat(32)},
        "Gone": {"hermes_url": "http://127.0.0.1:9/p/gone", "hermes_key": "g".repeat(32)},
    });
    let config = parse_config(&d, None).unwrap();
    let asker = config.agent(Some("ask")).unwrap().clone();
    let http = reqwest::Client::new();

    let failing = config.agent(Some("failing")).unwrap().clone();
    assert_eq!(agent_pairs::ask_from_origin(&http, None, &config, &asker, &failing, "Tu es là ?", 30.0, None, None, None, None).await, Answer::Unreachable);
    let pair = agent_pairs::get(&config, &agent_pairs::pair_id("ask", "failing")).unwrap();
    let notice = pair.messages.last().unwrap();
    assert_eq!((notice.kind.as_str(), notice.text.as_str(), notice.cause.as_deref()), ("notice", "couldn't answer", Some("failed")));
    let shown = serde_json::to_value(notice).unwrap();
    assert_eq!(shown["cause"], json!("failed"));
    // an ask and an answer carry none (the field left out)
    assert!(serde_json::to_value(&pair.messages[0]).unwrap().get("cause").is_none());

    let gone = config.agent(Some("gone")).unwrap().clone();
    assert_eq!(agent_pairs::ask_from_origin(&http, None, &config, &asker, &gone, "Tu es là ?", 30.0, None, None, None, None).await, Answer::Unreachable);
    let pair = agent_pairs::get(&config, &agent_pairs::pair_id("ask", "gone")).unwrap();
    assert_eq!(pair.messages.last().unwrap().cause.as_deref(), Some("restarting"));
}

/// A fake Hermes whose turns end on its explanation of a turn without an answer (« ⚠️ No reply: … »): `/p/wellness`
/// in English the first time and answers on « continue »; `/p/mute` in French every time.
#[derive(Clone, Default)]
struct NoReply {
    calls: Calls,
    /// run id -> (profile path, input)
    runs: Arc<Mutex<std::collections::HashMap<String, (String, String)>>>,
}

async fn no_reply_hermes(State(fake): State<NoReply>, request: Request) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let n = {
        let mut calls = fake.calls.lock().unwrap();
        calls.push((method.clone(), path.clone(), body.clone()));
        calls.len()
    };
    match (method.as_str(), path.as_str()) {
        ("POST", p) if p.ends_with("/api/sessions") => {
            (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": format!("s{n}")}}))).into_response()
        }
        ("PATCH", _) => axum::Json(json!({})).into_response(),
        ("POST", p) if p.ends_with("/v1/runs") => {
            let run = format!("r{n}");
            let input = body["input"].as_str().unwrap_or("").to_string();
            fake.runs.lock().unwrap().insert(run.clone(), (p.to_string(), input));
            (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": run}))).into_response()
        }
        ("GET", p) if p.contains("/v1/runs/") => {
            let run = p.rsplit('/').next().unwrap_or("").to_string();
            let (profile, input) = fake.runs.lock().unwrap().get(&run).cloned().unwrap_or_default();
            let output = if profile.starts_with("/p/wellness") && input == "continue" {
                "Nuit du 7 au 8 : 7 h 12, dont 1 h 40 de sommeil profond."
            } else if profile.starts_with("/p/wellness") {
                "⚠️ No reply: dgx-spark didn't produce a reply this time, even after retries. Send `continue` to try \
again, or switch models with /model."
            } else {
                "⚠️ Pas de réponse : dgx-spark n'a pas produit de réponse cette fois, même après plusieurs essais. \
Envoie `continue` pour réessayer, ou change de modèle avec /model."
            };
            axum::Json(json!({"status": "completed", "output": output})).into_response()
        }
        _ => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
    }
}

/// 08/12, Alex's place: Vie asked Wellness for last night's sleep; Wellness' turn ended on Hermes' « ⚠️ No reply:
/// dgx-spark… /model », which Vie got as Wellness' answer and the person read in their exchange. Now that is no
/// answer: asked once more (« continue », as Hermes says, in the same conversation); still nothing: « answered
/// nothing », worded by the apps, and Hermes' line nowhere in the thread.
#[tokio::test]
async fn hermes_no_reply_is_never_the_other_agents_answer() {
    let fake = NoReply::default();
    let url = spawn_fake(Router::new().fallback(no_reply_hermes).with_state(fake.clone())).await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Vie": {"hermes_url": format!("{url}/p/vie"), "hermes_key": "v".repeat(32)},
        "Wellness": {"hermes_url": format!("{url}/p/wellness"), "hermes_key": "w".repeat(32)},
        "Mute": {"hermes_url": format!("{url}/p/mute"), "hermes_key": "m".repeat(32)},
    });
    let config = parse_config(&d, None).unwrap();
    let vie = config.agent(Some("vie")).unwrap().clone();
    let http = reqwest::Client::new();

    // English explanation, then an answer on « continue »: Vie gets the answer
    let wellness = config.agent(Some("wellness")).unwrap().clone();
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &vie, &wellness, "Les chiffres de la nuit ?", 30.0, None, None, None, None).await;
    assert_eq!(answer, Answer::Text("Nuit du 7 au 8 : 7 h 12, dont 1 h 40 de sommeil profond.".into()));
    let runs: Vec<_> = fake
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "POST" && p == "/p/wellness/v1/runs")
        .map(|(_, _, b)| (b["input"].as_str().unwrap_or("").to_string(), b["session_id"].clone()))
        .collect();
    assert_eq!(runs.len(), 2, "asked once more, once");
    assert_eq!(runs[1].0, "continue");
    assert_eq!(runs[0].1, runs[1].1, "in the same conversation");
    let pair = agent_pairs::get(&config, &agent_pairs::pair_id("vie", "wellness")).unwrap();
    let kinds: Vec<_> = pair.messages.iter().map(|m| (m.from.as_str(), m.kind.as_str())).collect();
    assert_eq!(kinds, [("vie", "ask"), ("wellness", "answer")]);

    // French explanation every time: no answer, a plain notice
    let mute = config.agent(Some("mute")).unwrap().clone();
    let answer = agent_pairs::ask_from_origin(&http, None, &config, &vie, &mute, "Tu es là ?", 30.0, None, None, None, None).await;
    assert_eq!(answer, Answer::Empty);
    let started = fake.calls.lock().unwrap().iter().filter(|(m, p, _)| m == "POST" && p == "/p/mute/v1/runs").count();
    assert_eq!(started, 2, "asked once more, never again and again");
    let pair = agent_pairs::get(&config, &agent_pairs::pair_id("vie", "mute")).unwrap();
    let notice = pair.messages.last().unwrap();
    assert_eq!((notice.kind.as_str(), notice.text.as_str(), notice.cause.as_deref()), ("notice", "answered nothing", None));

    // what the app reads: never Hermes' words
    let app = TestApp::new(config.clone());
    let (name, value) = auth();
    for id in [agent_pairs::pair_id("vie", "wellness"), agent_pairs::pair_id("vie", "mute")] {
        let thread = app.get(&format!("/v1/agent-pairs/{id}"), &[(name, value.as_str())]).await.json().to_string();
        for leak in ["dgx-spark", "/model", "No reply", "Pas de réponse", "`continue`"] {
            assert!(!thread.contains(leak), "{leak} in {thread}");
        }
    }
}

/// 09/12: a message in a pair tells the main conversation of each of this install's agents of the pair (`pair`), where
/// its line is, so that the apps read the pairs again (they read them every minute before); an ask, an answer, a
/// notice, a new exchange or one going on alike. Another household's agent, or an agent with no main conversation
/// yet, is told nothing; another agent's conversation neither.
#[tokio::test]
async fn a_pair_message_tells_both_agents_main_conversations() {
    use rusqlite::types::Value as P;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Gardien": {"hermes_url": "http://127.0.0.1:9/p/gardien", "hermes_key": "g".repeat(32)},
        "Traqueur": {"hermes_url": "http://127.0.0.1:9/p/traqueur", "hermes_key": "t".repeat(32)},
        "Budget": {"hermes_url": "http://127.0.0.1:9/p/budget", "hermes_key": "b".repeat(32)},
    });
    let config = parse_config(&d, None).unwrap();
    // (agents of their own: the other tests of this file record pairs too, and the bridge told is the process's)
    let app = TestApp::new(config.clone());
    let state = app.app.state.clone();
    let threads = bipbridge::threads::threads_of(&state);
    for (id, agent) in [("t_main_g", "gardien"), ("t_main_t", "traqueur"), ("t_main_b", "budget")] {
        state
            .store
            .run(
                "INSERT INTO threads (id, agent, kind, title, origin, hidden, version, created_at, updated_at) \
                 VALUES (?, ?, 'main', NULL, NULL, 0, 0, '2026-12-09T10:00:00Z', '2026-12-09T10:00:00Z')",
                vec![P::Text(id.into()), P::Text(agent.into())],
            )
            .await
            .unwrap();
    }
    let mut events = threads.subscribe();
    agent_pairs::init(&state);
    let told = |events: &mut tokio::sync::broadcast::Receiver<(String, String, Value)>| {
        let mut seen = Vec::new();
        while let Ok((_, kind, data)) = events.try_recv() {
            if kind == "thread" && data["reason"] == json!("pair") {
                seen.push(data["thread"].as_str().unwrap().to_string());
            }
        }
        seen.sort();
        seen
    };
    async fn settle() {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }

    // a new exchange, Gardien asking: both told
    agent_pairs::record(&config, "gardien", "traqueur", "ask", "Combien ?", 1000.0).unwrap();
    settle().await;
    assert_eq!(told(&mut events), ["t_main_g", "t_main_t"]);
    // the answer, in the same exchange; then a notice; then Traqueur asking much later (a new exchange): each time
    agent_pairs::record(&config, "traqueur", "gardien", "answer", "Sept.", 1010.0).unwrap();
    settle().await;
    assert_eq!(told(&mut events), ["t_main_g", "t_main_t"]);
    agent_pairs::record_with(&config, "traqueur", "gardien", "notice", "couldn't answer", 1020.0, Some("busy"), None).unwrap();
    settle().await;
    assert_eq!(told(&mut events), ["t_main_g", "t_main_t"]);
    agent_pairs::record(&config, "traqueur", "gardien", "ask", "Et demain ?", 9000.0).unwrap();
    settle().await;
    assert_eq!(told(&mut events), ["t_main_g", "t_main_t"]);
    // the version grew: the apps' hint
    let version = state.store.run("SELECT version FROM threads WHERE id = 't_main_t'", vec![]).await.unwrap();
    assert_eq!(version[0]["version"], json!(4));
    // another household's agent: only ours told
    agent_pairs::record(&config, "vie__alex", "traqueur", "ask", "On mange quoi ?", 9100.0).unwrap();
    settle().await;
    assert_eq!(told(&mut events), ["t_main_t"]);
}
