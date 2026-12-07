//! « Entre tes agents » as rules (rules.rs, rules_live.rs; Alex 21/11, piste A): the apps' screen and its changes, the
//! gates that obey them (message_agent, send_files_to_agent, the shared folders' mounts, the households' relay), the
//! migration at start, and two households agreeing way by way with two bridges on their own sockets.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::routing::any;
use axum::Router;
use bipbridge::agents_admin::Run;
use bipbridge::config::{parse_config, SharedConfig};
use bipbridge::rules;
use bipbridge::shares;
use common::{auth, config_dict, spawn_fake, TestApp, Urls};
use serde_json::{json, Value};

fn s(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn links(screen: &Value) -> Vec<(String, String)> {
    screen["effective"]["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["from"].as_str().unwrap().to_string(), l["to"].as_str().unwrap().to_string()))
        .collect()
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

/// A place with Vie, Budget and Wellness (Hermes unreachable: only the rules are looked at).
fn three(dir: &Path) -> TestApp {
    let mut d = config_dict(dir, &Urls::default());
    for name in ["Vie", "Budget"] {
        d["agents"][name] = json!({"hermes_url": "http://127.0.0.1:9", "hermes_key": "k".repeat(32)});
    }
    TestApp::new(parse_config(&d, None).unwrap())
}

#[tokio::test]
async fn the_screen_and_isolate() {
    let dir = tempfile::tempdir().unwrap();
    let app = three(dir.path());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    // 1.2: a place with no rules before is open, every agent of the person's writes to every other
    let screen = app.get("/v1/agent-rules", &h).await.json();
    assert_eq!((screen["version"].clone(), screen["isolated"].clone()), (json!(2), json!([])));
    assert_eq!(screen["family_talks"], json!(false));
    assert_eq!(links(&screen).len(), 6);
    let mut ids: Vec<&str> = screen["agents"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["budget", "vie", "wellness"]);
    let put = |path: &'static str, body: Value| {
        let app = &app;
        async move { app.send_json("PUT", path, &h, &body).await }
    };
    // Budget isolated: out of everything
    let screen = put("/v1/agent-rules/isolated", json!({"agent": "budget", "on": true})).await.json();
    assert_eq!(links(&screen), pairs(&[("vie", "wellness"), ("wellness", "vie")]));
    assert_eq!(screen["isolated"], json!(["budget"]));
    assert!(screen["agents"].as_array().unwrap().iter().any(|a| a["id"] == "budget" && a["isolated"] == true));
    let screen = put("/v1/agent-rules/isolated", json!({"agent": "budget", "on": false})).await.json();
    assert_eq!(links(&screen).len(), 6);
    // what is refused, and what is gone with 1.2
    for (path, body) in [
        ("/v1/agent-rules/isolated", json!({"agent": "nobody", "on": true})),
        ("/v1/agent-rules/isolated", json!({"agent": "vie"})),
        ("/v1/agent-rules/family", json!({"on": "yes"})),
    ] {
        let said = put(path, body.clone()).await;
        assert_eq!(said.status, 400, "{path} {body}: {}", said.text());
    }
    for gone in ["/v1/agent-rules/write", "/v1/agent-rules/read", "/v1/agent-rules/pairs", "/v1/agent-rules/reads",
                 "/v1/agent-rules/aside", "/v1/agent-rules/family/vie", "/v1/agent-links", "/v1/agent-shares"] {
        let said = put(gone, json!({"mode": "all"})).await;
        assert!(said.status == 404 || said.status == 405, "{gone}: {}", said.status);
    }
    let unknown = put("/v1/agent-rules/households/lea", json!({"way": "in", "mode": "all"})).await;
    assert_eq!(unknown.status, 404);
    // the file: 0600, version 2
    use std::os::unix::fs::PermissionsExt;
    let file = rules::path(&app.app.state.config());
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(rules::load(&app.app.state.config()).version, 2);
}

#[tokio::test]
async fn the_familys_agent_talks_to_your_agents_only_once_you_say_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    for name in ["Vie", "Famille"] {
        d["agents"][name] = json!({"hermes_url": "http://127.0.0.1:9", "hermes_key": "k".repeat(32)});
    }
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/family-agent.json"), r#"{"agent": "famille"}"#).unwrap();
    let app = TestApp::new(parse_config(&d, None).unwrap());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let config = app.app.state.config();
    // the family's agent is not one of « tes agents »: it asks no one, no one writes to it
    assert!(rules::allows(&config, "vie", "wellness"));
    assert!(!rules::allows(&config, "famille", "vie") && !rules::allows(&config, "vie", "famille"));
    assert!(!bipbridge::agent_messages::offered(&config, "famille"));
    // « Parle à tes agents »
    let said = app.send_json("PUT", "/v1/agent-rules/family", &h, &json!({"on": true})).await;
    assert_eq!(said.status, 200, "{}", said.text());
    assert_eq!(said.json()["family_talks"], json!(true));
    assert_eq!(said.json()["family"], json!([{"id": "famille", "name": "Famille"}]));
    assert!(rules::allows(&config, "famille", "vie") && rules::allows(&config, "famille", "wellness"));
    assert!(!rules::allows(&config, "vie", "famille"), "still no one writes to it");
    // the one gate (agent_files.rs `targets`) the family's agent's message_agent follows
    assert!(bipbridge::agent_messages::offered(&config, "famille"));
    // Vie isolated: the family's agent can't ask it either
    app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "vie", "on": true})).await;
    assert!(!rules::allows(&config, "famille", "vie") && rules::allows(&config, "famille", "wellness"));
}

#[tokio::test]
async fn the_screen_says_which_agent_is_apart_and_which_holds_the_health() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    for name in ["Vie", "Famille", "Chantier", "Sante"] {
        d["agents"][name] = json!({"hermes_url": "http://127.0.0.1:9", "hermes_key": "k".repeat(32)});
    }
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("family-agent.json"), r#"{"agent": "famille"}"#).unwrap();
    std::fs::write(
        data.join("project-agents.json"),
        r#"{"projects": {"chantier": {"created": 1.0, "ends": 9999999999.0, "archived": null}}}"#,
    )
    .unwrap();
    let app = TestApp::new(parse_config(&d, None).unwrap());
    bipbridge::health::set_enabled(&app.app.state.config(), "sante", true).unwrap();
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let screen = app.get("/v1/agent-rules", &h).await.json();
    let said: BTreeMap<String, (Value, Value, Value, Value)> = screen["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["id"].as_str().unwrap().to_string(), (a["family"].clone(), a["project"].clone(), a["apart"].clone(), a["health"].clone())))
        .collect();
    assert_eq!(said["vie"], (json!(false), json!(false), json!(false), json!(false)));
    assert_eq!(said["famille"], (json!(true), json!(false), json!(true), json!(false)));
    assert_eq!(said["chantier"], (json!(false), json!(true), json!(true), json!(false)));
    assert_eq!(said["sante"], (json!(false), json!(false), json!(false), json!(true)));
    // the apps show what the bridge does: the family's and the project agent apart, the health agent like any other
    // (Alex 05/12: no rule of its own; the apps ask « Isoler cet agent ? » when « Santé » is turned on)
    assert_eq!(
        links(&screen),
        pairs(&[("sante", "vie"), ("sante", "wellness"), ("vie", "sante"), ("vie", "wellness"), ("wellness", "sante"), ("wellness", "vie")])
    );
    // an agent other people talk to has no « Isoler »
    let said = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "chantier", "on": true})).await;
    assert_eq!(said.status, 409, "{}", said.text());
}

#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<(String, String)>>>);

/// A Hermes that answers every ask « Sept heures. ».
async fn hermes(calls: Calls) -> String {
    spawn_fake(Router::new().fallback(any(move |request: Request| {
        let calls = calls.clone();
        async move {
            let (method, path) = (request.method().as_str().to_string(), request.uri().path().to_string());
            calls.0.lock().unwrap().push((method.clone(), path.clone()));
            match (method.as_str(), path.as_str()) {
                ("POST", p) if p.ends_with("/api/sessions") => {
                    (axum::http::StatusCode::CREATED, axum::Json(json!({"session": {"id": "s1"}})))
                }
                ("POST", p) if p.ends_with("/v1/runs") => {
                    (axum::http::StatusCode::ACCEPTED, axum::Json(json!({"run_id": "r1"})))
                }
                ("GET", p) if p.contains("/v1/runs/") => {
                    (axum::http::StatusCode::OK, axum::Json(json!({"status": "completed", "output": "Sept heures."})))
                }
                _ => (axum::http::StatusCode::OK, axum::Json(json!({}))),
            }
        }
    })))
    .await
}

#[tokio::test]
async fn message_agent_and_send_files_obey_the_rules() {
    let calls = Calls::default();
    let url = hermes(calls.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"] = json!({
        "Quotidien": {"hermes_url": format!("{url}/p/quotidien"), "hermes_key": "q".repeat(32)},
        "Coach": {"hermes_url": format!("{url}/p/coach"), "hermes_key": "c".repeat(32)},
    });
    let mut config = parse_config(&d, None).unwrap();
    let http = reqwest::Client::new();
    let ask = |text: &str| {
        let mut args = bipbridge::Dict::new();
        args.insert("target".into(), json!("bip/coach"));
        args.insert("message".into(), json!(text));
        args
    };
    let said = |result: &bipbridge::Dict| result["content"][0]["text"].as_str().unwrap_or_default().to_string();
    let give = |config: &bipbridge::config::Config| {
        let mut args = bipbridge::Dict::new();
        args.insert("agent".into(), json!("coach"));
        args.insert("text".into(), json!("la liste"));
        args.insert("text_name".into(), json!("liste.md"));
        said(&bipbridge::agent_files::call(config, config.agent(Some("quotidien")).unwrap(), &args))
    };
    let quotidien = config.agent(Some("quotidien")).unwrap().clone();
    // Coach isolated: refused, nothing reaches it
    rules::change(&config, |r| r.isolated = vec!["coach".into()]).unwrap();
    assert!(!bipbridge::agent_messages::offered(&config, "quotidien"));
    let called = bipbridge::agent_messages::call(&http, None, &config, &quotidien, &ask("Combien ?"), None).await;
    assert!(said(&called.result).contains("Coach is isolated: you can change that on its page."), "{}", said(&called.result));
    assert!(give(&config).contains("Coach is isolated: you can change that on its page."), "{}", give(&config));
    assert!(calls.0.lock().unwrap().is_empty());
    // open (the default of 1.2): asked, answered
    rules::change(&config, |r| r.isolated.clear()).unwrap();
    assert!(bipbridge::agent_messages::offered(&config, "quotidien"));
    let called = bipbridge::agent_messages::call(&http, None, &config, &quotidien, &ask("Combien ?"), None).await;
    assert!(said(&called.result).contains("Sept heures."), "{}", said(&called.result));
    assert!(!give(&config).contains("can't pass things on"), "{}", give(&config));
    // Coach holds the health: asked like any other (Alex 05/12; 29/11 to 05/12 it was refused by rule)
    bipbridge::health::set_enabled(&config, "coach", true).unwrap();
    let called = bipbridge::agent_messages::call(&http, None, &config, &quotidien, &ask("Et demain ?"), None).await;
    assert!(said(&called.result).contains("Sept heures."), "{}", said(&called.result));
    // (its files may still fail here for want of a folder: never because of the rules)
    assert!(!give(&config).contains("isolated") && !give(&config).contains("apart"), "{}", give(&config));
    // isolated by the person: the refusal says so, never « unreachable » as a failure
    rules::change(&config, |r| r.isolated = vec!["coach".into()]).unwrap();
    let called = bipbridge::agent_messages::call(&http, None, &config, &quotidien, &ask("Et demain ?"), None).await;
    assert!(said(&called.result).contains("Coach is isolated: you can change that on its page."), "{}", said(&called.result));
    assert!(give(&config).contains("Coach is isolated: you can change that on its page."), "{}", give(&config));
    rules::change(&config, |r| r.isolated.clear()).unwrap();
    // a new agent is covered at once
    bipbridge::health::set_enabled(&config, "coach", false).unwrap();
    let mut jardin = config.agent(Some("coach")).unwrap().clone();
    jardin.name = "jardin".into();
    jardin.display_name = "Jardin".into();
    config.agents.insert("jardin".into(), jardin);
    let targets = rules::local_targets(&config, "quotidien");
    assert_eq!(targets, ["coach", "jardin"]);
}

type Commands = Arc<Mutex<Vec<Vec<String>>>>;

fn recorder() -> (Run, Commands) {
    let commands: Commands = Arc::default();
    let seen = commands.clone();
    let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
        seen.lock().unwrap().push(args);
        Box::pin(async move { Ok(String::new()) })
    });
    (run, commands)
}

/// The volumes `agent`'s profile has (`terminal.docker_volumes`), if any.
fn volumes(hub: &Path, agent: &str) -> Option<Value> {
    let folder = hub.join("profiles").join(agent);
    std::fs::read_to_string(folder.join("config.yaml")).unwrap().contains("docker_volumes")
        .then(|| json!(shares::docker_volumes(&folder)))
}

/// Hermes' `config set` commands run (none since 2/12: the bridge writes the settings itself, 2,2 s a command in
/// Hermes 0.23.5, one per agent whose mounts change at each creation).
fn config_sets(commands: &Commands) -> Vec<Vec<String>> {
    commands.lock().unwrap().iter().filter(|a| a.iter().any(|x| x == "config")).cloned().collect()
}

#[tokio::test]
async fn the_shared_folders_are_mounted_again_once_per_change() {
    let dir = tempfile::tempdir().unwrap();
    let hub = dir.path().join(".hermes");
    // the person's own model: a model nobody can tell is isolated (« Isoler », Alex 30/11)
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::write(hub.join("config.yaml"), "model:\n  provider: lmstudio\n").unwrap();
    for name in ["vie", "wellness"] {
        let folder = hub.join("profiles").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("config.yaml"), "terminal:\n  backend: docker\n").unwrap();
    }
    let mut d = config_dict(dir.path(), &Urls::default());
    d["hermes"] = json!({"bin": "/opt/hermes", "home": s(&hub), "hub_url": "http://127.0.0.1:8642"});
    d["agents"] = json!({});
    for name in ["Vie", "Wellness"] {
        d["agents"][name] = json!({"hermes_url": format!("http://127.0.0.1:8642/p/{}", name.to_lowercase()),
                                   "hermes_key": "k".repeat(32)});
    }
    let config = SharedConfig::new(parse_config(&d, None).unwrap());
    let c = config.get();
    let (run, commands) = recorder();
    let root = dir.path().join("data/shares");
    // 1.2: the person's agents read each other's folders by default → both mounted, once (from what was mounted at
    // the rules' start: nothing)
    rules::at_start(&c).unwrap();
    assert_eq!(shares::sync(&c, &run).await.unwrap(), pairs(&[("vie", "wellness"), ("wellness", "vie")]));
    assert_eq!(
        volumes(&hub, "vie"),
        Some(json!([format!("{}/vie:/partage:z", s(&root)), format!("{}/wellness:/lecture/wellness:ro,z", s(&root))]))
    );
    assert!(volumes(&hub, "wellness").is_some());
    assert!(config_sets(&commands).is_empty(), "{:?}", config_sets(&commands));
    let env = std::fs::read_to_string(hub.join("profiles/vie/.env")).unwrap();
    assert!(env.starts_with("TERMINAL_DOCKER_VOLUMES=\"[") && env.contains("/lecture/wellness:ro,z"), "{env}");
    // nothing changed (another tap, « Parle à tes agents »): nothing mounted again, not a byte written (review m8)
    commands.lock().unwrap().clear();
    let written = |name: &str| std::fs::read(hub.join("profiles").join(name).join("config.yaml")).unwrap();
    let (vie_before, wellness_before) = (written("vie"), written("wellness"));
    shares::sync(&c, &run).await.unwrap();
    rules::change(&c, |r| r.family_talks = true).unwrap();
    shares::sync(&c, &run).await.unwrap();
    assert!(commands.lock().unwrap().is_empty(), "{:?}", commands.lock().unwrap());
    assert_eq!((written("vie"), written("wellness")), (vie_before, wellness_before));
    // Wellness isolated: out of the mounts
    rules::change(&c, |r| r.isolated = vec!["wellness".into()]).unwrap();
    assert!(shares::sync(&c, &run).await.unwrap().is_empty());
    assert_eq!(volumes(&hub, "vie"), Some(json!([])));
    assert!(config_sets(&commands).is_empty(), "{:?}", config_sets(&commands));
}

#[tokio::test]
async fn the_rules_of_11_become_version_2_once_at_start() {
    // 1.1's « Certains » with one pair, Budget « à l'écart », Wellness linked to no one: the migration keeps what
    // protected (Budget, Wellness isolated), opens the rest (Vie), and the households stay as they were
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let v1 = json!({"version": 1, "write": "some", "pairs": [["vie", "wellness"]], "read": "none", "aside": ["budget"],
                    "households": {"lea": {"in": {"mode": "none"}, "out": {"mode": "only", "agents": ["cuisine"]}}}});
    std::fs::write(data.join("agent-rules.json"), v1.to_string()).unwrap();
    std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa", "url": "http://127.0.0.1:9", "key_out": "o"}}}"#).unwrap();
    let app = three(dir.path());
    let config = app.app.state.config();
    let made = rules::load(&config);
    assert_eq!(made.version, 2);
    assert_eq!(made.isolated, ["budget"], "Vie and Wellness had their pair");
    assert_eq!(made.households["lea"].out, rules::Rule::only(["cuisine"]));
    let notes = made.migrated.as_ref().unwrap()["notes"].as_array().unwrap().clone();
    assert!(notes.iter().any(|n| n.as_str().unwrap().contains("budget")), "{notes:?}");
    assert!(rules::allows(&config, "vie", "wellness") && !rules::allows(&config, "budget", "vie"));
    // a second start changes nothing
    let text = std::fs::read_to_string(rules::path(&config)).unwrap();
    assert!(!text.contains("\"pairs\"") && !text.contains("\"write\""), "{text}");
    app.shutdown().await;
    let again = three(dir.path());
    assert_eq!(std::fs::read_to_string(rules::path(&again.app.state.config())).unwrap(), text);
}

// -- two households -------------------------------------------------------------------------------------------------

type Received = Arc<Mutex<Vec<(String, Value)>>>;

/// A bridge served on a socket of its own, its agents in a fake Hermes (`<hermes>/<name>/p/<agent>`).
async fn serve_bridge(dir: &Path, name: &str, agents: &[&str], hermes: &str) -> TestApp {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut d = config_dict(dir, &Urls::default());
    d["public_url"] = json!(url);
    d["outbox"] = json!({"db_path": s(&dir.join(name).join("bridge.db"))});
    let mut table = serde_json::Map::new();
    for a in agents {
        let title = format!("{}{}", a[..1].to_uppercase(), &a[1..]);
        table.insert(title, json!({"hermes_url": format!("{hermes}/{name}/p/{a}"), "hermes_key": format!("{a}-key-{}", "x".repeat(24))}));
    }
    d["agents"] = Value::Object(table);
    let app = bipbridge::app::create_app(parse_config(&d, None).unwrap(), bipbridge::app::AppOptions { start_background: false })
        .unwrap();
    let router = app.router.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
    });
    TestApp { app, peer: "198.51.100.7:50000".parse().unwrap() }
}

fn way<'a>(screen: &'a Value, which: &str) -> &'a Value {
    &screen["households"][0][which]
}

/// `agent` of this bridge asks `target` with the bridge's `message_agent`: what it is told.
async fn ask_agent(app: &TestApp, agent: &str, target: &str, message: &str) -> String {
    let config = app.app.state.config();
    let asker = config.agent(Some(agent)).unwrap().clone();
    let mut args = bipbridge::Dict::new();
    args.insert("target".into(), json!(target));
    args.insert("message".into(), json!(message));
    let called = bipbridge::agent_messages::call(&reqwest::Client::new(), None, &config, &asker, &args, None).await;
    called.result["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn two_households_agree_way_by_way() {
    let received: Received = Arc::default();
    let seen = received.clone();
    let hermes = spawn_fake(Router::new().fallback(any(move |request: Request| {
        let seen = seen.clone();
        async move {
            let (parts, body) = request.into_parts();
            let path = parts.uri.path().to_string();
            if parts.method == "GET" && path.ends_with("/api/sessions") {
                return axum::Json(json!({"data": [{"id": "bot-1", "title": "Bot Chat"}]}));
            }
            if parts.method == "POST" && path.ends_with("/api/sessions") {
                return axum::Json(json!({"session": {"id": "pair-1"}}));
            }
            if parts.method == "GET" && path.contains("/v1/runs/") {
                return axum::Json(json!({"status": "completed", "output": "Des pâtes."}));
            }
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            seen.lock().unwrap().push((path.clone(), body));
            if parts.method == "POST" && path.ends_with("/v1/runs") {
                return axum::Json(json!({"run_id": "run-1"}));
            }
            axum::Json(json!({"ok": true}))
        }
    })))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let a = serve_bridge(dir.path(), "a", &["vie", "budget"], &hermes).await;
    let b = serve_bridge(dir.path(), "b", &["cuisine", "jardin"], &hermes).await;
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    assert_eq!(a.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Alex"})).await.status, 200);
    assert_eq!(b.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Léa"})).await.status, 200);
    let invitation = a.request("POST", "/v1/family/invite", &h, None).await.json();
    let joined = b
        .send_json("POST", "/v1/family/join", &h, &json!({"url": invitation["url"], "code": invitation["code"]}))
        .await;
    assert_eq!(joined.status, 200, "{}", joined.text());
    // both sides know nothing of each other's rules yet: nothing works between them
    let screen = a.get("/v1/agent-rules", &h).await.json();
    assert_eq!(screen["households"][0]["id"], "lea");
    assert_eq!((way(&screen, "in")["state"].clone(), way(&screen, "out")["state"].clone()), (json!("off"), json!("off")));
    let names: Vec<&str> = screen["households"][0]["agents"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(names, ["cuisine", "jardin"], "her agents, as her bridge lists them");

    // Alex opens Vie to Léa's agents: « en attente de Léa »
    let set = a.send_json("PUT", "/v1/agent-rules/households/lea", &h, &json!({"way": "in", "mode": "only", "agents": ["vie"]})).await;
    assert_eq!(set.status, 200, "{}", set.text());
    assert_eq!(way(&set.json(), "in")["state"], "waiting");
    // Léa's Boîte: « Alex ouvre son agent Vie à tes agents »
    let screen = b.get("/v1/agent-rules", &h).await.json();
    assert_eq!(way(&screen, "out")["state"], "proposed");
    let items = b.get("/v1/approvals", &h).await.json()["items"].clone();
    let card = items.as_array().unwrap().iter().find(|i| i["run_id"].as_str().unwrap().starts_with("bip-rules-")).unwrap().clone();
    // in her agent's language (no Carnet, no personality here: English; a French one reads « Alex ouvre son agent Vie
    // à tes agents »)
    assert_eq!(card["description"], "Alex opens their agent Vie to your agents");
    assert_eq!(card["bip_rules"]["agents"], json!([{"id": "vie", "name": "Vie"}]));
    assert_eq!(card["choices"], json!(["once", "deny"]));
    // what crossed was signed with the link's own key: an unsigned side is refused
    let key = b.app.state.households.get("alex").unwrap()["key_out"].as_str().unwrap().to_string();
    let forged = a
        .send_json("POST", "/family/rules", &[("authorization", &format!("Bearer {key}"))],
                   &json!({"rules": {"v": 1, "from_you": {"mode": "all"}, "to_you": {"mode": "all"}}}))
        .await;
    assert_eq!(forged.status, 403, "{}", forged.text());
    // « D'accord »: both sides agree, the card goes
    let answered = b.send_json("POST", "/v1/approve", &h, &json!({"agent": card["agent"], "run_id": card["run_id"], "choice": "once"})).await;
    assert_eq!(answered.status, 200, "{}", answered.text());
    let items = b.get("/v1/approvals", &h).await.json()["items"].clone();
    assert!(!items.as_array().unwrap().iter().any(|i| i["run_id"].as_str().unwrap().starts_with("bip-rules-")));
    let screen = a.get("/v1/agent-rules", &h).await.json();
    assert_eq!(way(&screen, "in")["state"], "agreed");
    assert!(links(&screen).contains(&("cuisine__lea".into(), "vie".into())));
    assert_eq!(way(&b.get("/v1/agent-rules", &h).await.json(), "out")["state"], "agreed");

    // Cuisine asks Vie (Alex) with the bridge's message_agent: through both bridges, a relative's turn in their pair's
    // conversation at Alex's, its answer back in the same call; never Hermes' Bot Mode, no agent out of the hub
    let runs = || -> Vec<(String, Value)> {
        received.lock().unwrap().iter().filter(|(p, _)| p.ends_with("/v1/runs")).cloned().collect()
    };
    let b_config = b.app.state.config();
    assert!(bipbridge::agent_messages::offered(&b_config, "cuisine") && bipbridge::agent_messages::offered(&b_config, "jardin"));
    let said = ask_agent(&b, "cuisine", "bip/vie__alex", "On mange quoi ?").await;
    assert!(said.contains("Vie (Alex) (bip/vie__alex) answered:\nDes pâtes."), "{said}");
    let (path, run) = runs().last().unwrap().clone();
    assert_eq!(path, "/a/p/vie/v1/runs");
    assert_eq!(run["session_id"], "pair-1");
    assert!(run["guest_turn"]["tools"].as_array().unwrap().iter().any(|t| t == "web_search"), "{run}");
    let input = run["input"].as_str().unwrap();
    assert!(input.contains("This is your own conversation with Cuisine (Léa) (@cuisine__lea), an agent of another household"), "{input}");
    assert!(input.ends_with("Message from Cuisine (Léa) (@cuisine__lea): On mange quoi ?"), "{input}");
    let thread = |app: &TestApp, x: &str, y: &str| {
        let pair = bipbridge::agent_pairs::get(&app.app.state.config(), &bipbridge::agent_pairs::pair_id(x, y)).unwrap();
        pair.messages.iter().map(|m| (m.from.clone(), m.kind.clone(), m.text.clone())).collect::<Vec<_>>()
    };
    let both = vec![("cuisine__lea".to_string(), "ask".to_string(), "On mange quoi ?".to_string()),
                    ("vie".to_string(), "answer".to_string(), "Des pâtes.".to_string())];
    assert_eq!(thread(&a, "cuisine__lea", "vie"), both);
    assert_eq!(thread(&b, "cuisine", "vie__alex"), vec![
        ("cuisine".to_string(), "ask".to_string(), "On mange quoi ?".to_string()),
        ("vie__alex".to_string(), "answer".to_string(), "Des pâtes.".to_string())]);
    for app in [&a, &b] {
        assert_eq!(app.app.state.links.load()["tokens"], json!({}), "no Bot Mode token");
    }
    // writing to another household never takes an agent out of the hub; being written to, as RECEIVERS_FACE_OTHERS
    assert!(!bipbridge::vault::others_facing(&b_config, "cuisine") && !bipbridge::vault::others_facing(&b_config, "jardin"));
    assert_eq!(bipbridge::vault::others_facing(&a.app.state.config(), "vie"), rules::RECEIVERS_FACE_OTHERS);
    assert!(!bipbridge::vault::others_facing(&a.app.state.config(), "budget"));
    // To Budget: Léa's rules don't allow it, nothing leaves her bridge
    let before = runs().len();
    let said = ask_agent(&b, "cuisine", "bip/budget__alex", "Et toi ?").await;
    assert!(said.contains("hasn't let you write to Budget (Alex)"), "{said}");
    // and Alex's bridge checks again: Vie taken back on his side while Léa's still believes it open
    let set = a.send_json("PUT", "/v1/agent-rules/households/lea", &h, &json!({"way": "in", "mode": "none"})).await;
    assert_eq!(way(&set.json(), "in")["state"], "off");
    rules::change(&b_config, |r| {
        r.households.get_mut("alex").unwrap().theirs.as_mut().unwrap().out = rules::Rule::only(["vie"]);
    })
    .unwrap();
    let said = ask_agent(&b, "cuisine", "bip/vie__alex", "Toujours là ?").await;
    assert!(said.contains("Vie (Alex)'s person hasn't allowed your message (nothing was sent)"), "{said}");
    assert_eq!(runs().len(), before, "nothing reached Alex's Hermes");
    // an ask not signed with the link's own key is refused at Alex's
    let forged = a
        .send_json("POST", "/family/ask", &[("authorization", &format!("Bearer {key}"))],
                   &json!({"body": {"v": 1, "sender": "cuisine", "target": "vie", "message": "x"}}))
        .await;
    assert_eq!(forged.status, 403, "{}", forged.text());
    // a late answer (its turn waited for its person) comes back signed, into the asker's thread; unsigned: refused
    let seal = b.app.state.households.get("alex").unwrap()["seal"].as_str().unwrap().to_string();
    let late = bipbridge::household_asks::Late { v: 1, from: "vie".into(), to: "cuisine".into(), kind: "answer".into(),
                                                 text: "Finalement, une soupe.".into(), at: 1.0 };
    let sig = rules::mac(&rules::link_key(&seal, b"answer").unwrap(), &serde_json::to_vec(&late).unwrap());
    let alex_key = a.app.state.households.get("lea").unwrap()["key_out"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {alex_key}");
    let unsigned = b.send_json("POST", "/family/answer", &[("authorization", &bearer)], &json!({"body": late})).await;
    assert_eq!(unsigned.status, 403);
    let given = b.send_json("POST", "/family/answer", &[("authorization", &bearer)], &json!({"body": late, "sig": sig})).await;
    assert_eq!(given.status, 204, "{}", given.text());
    assert_eq!(thread(&b, "cuisine", "vie__alex").last().unwrap().2, "Finalement, une soupe.");

    // Alex proposes his agents write to Léa's Cuisine; she says « Non merci »: he sees it, nothing works
    a.send_json("PUT", "/v1/agent-rules/households/lea", &h, &json!({"way": "out", "mode": "only", "agents": ["cuisine"]})).await;
    let card = common::answer_card(&b, "bip-rules-in-", "deny").await;
    assert_eq!(card["description"], "Alex suggests their agents write to your agent Cuisine");
    let screen = a.get("/v1/agent-rules", &h).await.json();
    assert_eq!(way(&screen, "out")["state"], "declined");
    assert!(!links(&screen).iter().any(|(_, to)| to == "cuisine__lea"));
    assert!(b.get("/v1/approvals", &h).await.json()["items"].as_array().unwrap().iter()
        .all(|i| !i["run_id"].as_str().unwrap().starts_with("bip-rules-")));

    // unlinked: the rules go
    assert_eq!(b.request("DELETE", "/v1/family/alex", &h, None).await.status, 204);
    assert!(rules::load(&b.app.state.config()).households.is_empty());
}
