//! tests/test_agents_admin.py: agents created, claimed, edited and deleted through the hermes CLI and their profile
//! files (SOUL.md, profile.yaml, config.yaml), and the bridge's config file rewritten.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::routing::any;
use axum::Router;
use bipbridge::agents_admin::pyyaml;
use bipbridge::agents_admin::{
    self, claim_profile, create_agent_ready as create_agent, delete_agent, editable, render_souls, managed, read_model,
    read_settings, read_soul, read_thinking, save_agent, set_language, set_model, set_thinking, unclaimed_profiles,
    write_settings, AgentSettings, NewAgent, Run,
};
use bipbridge::config::{load_config, parse_config, Config, SharedConfig};
use bipbridge::souls;
use common::{auth, config_dict, TestApp, Urls};
use serde_json::{json, Value};

type Commands = Arc<Mutex<Vec<Vec<String>>>>;

/// A `run` that records each command and succeeds.
fn recorder() -> (Run, Commands) {
    let commands: Commands = Arc::default();
    let seen = commands.clone();
    let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
        seen.lock().unwrap().push(args);
        Box::pin(async { Ok(String::new()) })
    });
    (run, commands)
}

type Sessions = Arc<Mutex<Vec<(String, Value)>>>;

/// The hub's gateway: `/v1/capabilities` answers, `/api/sessions` records the « Bot Chat », `/v1/toolsets` lists one.
async fn fake_gateway() -> (String, Sessions) {
    let sessions: Sessions = Arc::default();
    let seen = sessions.clone();
    let url = common::spawn_fake(Router::new().fallback(any(move |request: Request| {
        let seen = seen.clone();
        async move {
            let path = request.uri().path().to_string();
            let body = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
            if path.ends_with("/v1/capabilities") {
                return (axum::http::StatusCode::OK, axum::Json(json!({"runs": true})));
            }
            if path.ends_with("/v1/toolsets") {
                return (
                    axum::http::StatusCode::OK,
                    axum::Json(
                        json!({"data": [{"name": "web", "label": "Web", "description": "Search", "enabled": true,
                                                 "configured": true, "tools": ["web_search"]}]}),
                    ),
                );
            }
            if path.ends_with("/api/sessions") {
                seen.lock().unwrap().push((path, serde_json::from_slice(&body).unwrap()));
                return (axum::http::StatusCode::CREATED, axum::Json(json!({"id": "api_1", "title": "Bot Chat"})));
            }
            (axum::http::StatusCode::NOT_FOUND, axum::Json(json!({})))
        }
    })))
    .await;
    (url, sessions)
}

/// The `managed` fixture: a bridge managing the person's Hermes (its hub at `hub`), with a config file.
fn managed_config(dir: &Path, hub: &str) -> (SharedConfig, PathBuf) {
    let path = dir.join("bridge.toml");
    std::fs::write(&path, "# bridge config\n").unwrap();
    let mut d = config_dict(dir, &Urls::default());
    d["hermes"] = json!({"bin": "/opt/hermes", "home": dir.join(".hermes").to_string_lossy(),
                         "hub_url": hub, "public_hub_url": "https://mini.ts.net:8642"});
    // the install's model: the person's own (a model the bridge cannot tell is protected as outside:
    // agent_shared_memory.rs)
    std::fs::create_dir_all(dir.join(".hermes")).unwrap();
    std::fs::write(dir.join(".hermes/config.yaml"), "model:\n  provider: lmstudio\n").unwrap();
    let config = parse_config(&d, Some(&path.to_string_lossy())).unwrap();
    (SharedConfig::new(config), path)
}

/// `API_SERVER_KEY=<key>` in the profile's .env, a file only its owner reads.
fn assert_key_in_env(folder: &Path, key: &str) {
    use std::os::unix::fs::PermissionsExt;
    let env = folder.join(".env");
    let text = std::fs::read_to_string(&env).unwrap();
    assert!(text.lines().any(|l| l == format!("API_SERVER_KEY={key}")), "{env:?}");
    assert_eq!(std::fs::metadata(&env).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(agents_admin::profile_key(folder).as_deref(), Some(key));
}

fn new_agent(value: Value) -> NewAgent {
    serde_json::from_value(value).unwrap()
}

fn settings(value: Value) -> AgentSettings {
    serde_json::from_value(value).unwrap()
}

fn profiles(dir: &Path) -> PathBuf {
    dir.join(".hermes").join("profiles")
}

fn reread(path: &Path) -> Config {
    let mut data =
        bipbridge::config::toml_to_json(std::fs::read_to_string(path).unwrap().parse::<toml::Value>().unwrap());
    data["bridge_key"] = json!(common::BRIDGE_KEY);
    data["pocket"] = json!({"url": "http://p"});
    parse_config(&data, None).unwrap()
}

#[tokio::test]
async fn create_custom_agent() {
    let (hub, sessions) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, path) = managed_config(dir.path(), &hub);
    let (run, commands) = recorder();
    let body = new_agent(
        json!({"name": "Fougère", "custom": {"role": "suit mes plantes", "tone": "drôle", "category": "home"}}),
    );
    let agent = create_agent(&config, &body, &reqwest::Client::new(), &run).await.unwrap();
    assert_eq!((agent.name.as_str(), agent.display_name.as_str()), ("fougere", "Fougère"));
    assert_eq!(agent.hermes_url, format!("{hub}/p/fougere"));
    assert_eq!(agent.public_url.as_deref(), Some("https://mini.ts.net:8642/p/fougere"));
    let ran = commands.lock().unwrap().clone();
    assert_eq!(ran[0][..6], ["/opt/hermes", "profile", "create", "fougere", "--clone-from", "default"]);
    // Its key in the profile's .env (0600), never on a command line: every account of a shared server reads the
    // others' command lines in /proc (audit 11/11, BV-6).
    assert!(!ran.iter().any(|c| c.iter().any(|a| a.contains(&agent.hermes_key))), "{ran:?}");
    assert_key_in_env(&profiles(dir.path()).join("fougere"), &agent.hermes_key);
    // Nothing says this install's agents are isolated from the bridge: no terminal, files or code until turned on.
    assert_eq!(
        ran[1],
        [
            "/opt/hermes",
            "-p",
            "fougere",
            "tools",
            "disable",
            "terminal",
            "file",
            "code_execution",
            "browser",
            "--platform",
            "api_server"
        ]
    );
    let soul = std::fs::read_to_string(profiles(dir.path()).join("fougere/SOUL.md")).unwrap();
    assert!(soul.starts_with("Tu es Fougère") && soul.contains("suit mes plantes") && soul.contains("drôle"));
    assert!(!std::fs::read_to_string(profiles(dir.path()).join("fougere/profile.yaml"))
        .unwrap_or_default()
        .contains("hermes-bots")); // no Hermes Bot Mode in this household (peers.rs)
    assert_eq!(*sessions.lock().unwrap(), vec![("/p/fougere/api/sessions".to_string(), json!({"title": "Bot Chat"}))]);
    assert_eq!(config.get().agent(Some("fougere")), Some(&agent));
    // survives a restart
    assert_eq!(reread(&path).agent(Some("fougere")).unwrap().hermes_key, agent.hermes_key);
}

#[tokio::test]
async fn an_agent_created_in_english_thinks_in_english() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), &hub);
    let (run, _) = recorder();
    let http = reqwest::Client::new();
    let soul = |name: &str| std::fs::read_to_string(profiles(dir.path()).join(name).join("SOUL.md")).unwrap();
    create_agent(&config, &new_agent(json!({"name": "Max", "kind": "finance", "lang": "en"})), &http, &run)
        .await
        .unwrap();
    assert!(soul("max").starts_with("You are Max, your user's money agent"));
    create_agent(&config, &new_agent(json!({"name": "Hans", "kind": "daily", "lang": "de"})), &http, &run)
        .await
        .unwrap();
    assert!(soul("hans").starts_with("You are Hans"));
    create_agent(
        &config,
        &new_agent(json!({"name": "Ivy", "custom": {"role": "tracks my plants", "category": "home"}, "lang": "en"})),
        &http,
        &run,
    )
    .await
    .unwrap();
    let ivy = soul("ivy");
    assert!(ivy.starts_with("You are Ivy") && ivy.contains("tracks my plants") && ivy.contains("write in English"));
    create_agent(&config, &new_agent(json!({"name": "Léo", "kind": "daily"})), &http, &run).await.unwrap(); // an app from before
    assert!(soul("leo").starts_with("Tu es Léo"));
}

#[tokio::test]
async fn kinds_in_the_apps_language() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(common::config(dir.path(), &Urls::default()));
    let (k, v) = auth();
    let english = app.get("/v1/agent-kinds?lang=en", &[(k, &v)]).await.json();
    let finance = |kinds: &Value| {
        kinds["kinds"].as_array().unwrap().iter().find(|k| k["id"] == "finance").unwrap()["label"].clone()
    };
    assert_eq!(finance(&english), "Money");
    let french = app.get("/v1/agent-kinds", &[(k, &v)]).await.json();
    assert_eq!(finance(&french), "Finances");
}

#[tokio::test]
async fn kinds_route_on_a_bridge_without_hermes() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(common::config(dir.path(), &Urls::default()));
    let (k, v) = auth();
    let kinds = app.get("/v1/agent-kinds", &[(k, &v)]).await.json();
    assert_eq!(kinds["can_create"], false); // the test bridge does not manage a Hermes
    let ids: Vec<&str> = kinds["kinds"].as_array().unwrap().iter().map(|k| k["id"].as_str().unwrap()).collect();
    assert!(["daily", "finance", "custom"].iter().all(|id| ids.contains(id)));
    assert_eq!(kinds["kinds"].as_array().unwrap().iter().find(|k| k["id"] == "custom").unwrap()["custom"], true);
    let body = json!({"name": "Léa", "kind": "daily"});
    assert_eq!(app.send_json("POST", "/v1/agents", &[(k, &v)], &body).await.status, 409);
    assert_eq!(app.send_json("POST", "/v1/agents", &[], &body).await.status, 401);
    // pydantic's errors, nested model included
    let bad = app.send_json("POST", "/v1/agents", &[(k, &v)], &json!({"name": "", "custom": {"role": "x"}})).await;
    assert_eq!(bad.status, 422);
    let locs: Vec<Value> = bad.json()["detail"].as_array().unwrap().iter().map(|e| e["loc"].clone()).collect();
    assert_eq!(locs, vec![json!(["body", "name"]), json!(["body", "custom", "role"])]);
}

#[tokio::test]
async fn hermes_in_a_container() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), &hub);
    config.update(|c| c.hermes.container_home = "/home/hermes/.hermes".into());
    let (run, _) = recorder();
    let agent =
        create_agent(&config, &new_agent(json!({"name": "Budget", "kind": "finance"})), &reqwest::Client::new(), &run)
            .await
            .unwrap();
    assert_eq!(agent.upload_dir_host.as_deref(), Some(&*profiles(dir.path()).join("budget/uploads").to_string_lossy()));
    assert_eq!(agent.upload_dir_container.as_deref(), Some("/home/hermes/.hermes/profiles/budget/uploads"));
}

#[tokio::test]
async fn refusals() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), &hub);
    let (run, _) = recorder();
    let http = reqwest::Client::new();
    for body in [
        json!({"name": "X", "kind": "nope"}),
        json!({"name": "X"}),
        json!({"name": "X", "custom": {"role": "abc", "category": "zzz"}}),
    ] {
        let err = create_agent(&config, &new_agent(body), &http, &run).await.unwrap_err();
        assert!(err.downcast_ref::<agents_admin::AgentError>().is_some());
    }
    let taken =
        create_agent(&config, &new_agent(json!({"name": "Wellness", "kind": "wellness"})), &http, &run).await.unwrap();
    assert_eq!(taken.name, "wellness-2"); // « wellness » already exists in this bridge
}

#[tokio::test]
async fn settings_and_delete() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, path) = managed_config(dir.path(), &hub);
    let (run, commands) = recorder();
    let http = reqwest::Client::new();
    let agent =
        create_agent(&config, &new_agent(json!({"name": "Budget", "kind": "finance"})), &http, &run).await.unwrap();
    let read = read_settings(&config.get(), &agent, &http).await.unwrap();
    write_settings(
        &config,
        &agent,
        &settings(json!({"soul": "Tu es Budget, sobre.", "toolsets": {"terminal": true}})),
        &run,
    )
    .await
    .unwrap();
    // « le socle » (1.2, Alex 28/11): web search, memory, files, weather, the Carnet, routines are always there; the
    // settings never turn one off (red before: each was switched off)
    for body in [
        json!({"toolsets": {"web": false}}),
        json!({"toolsets": {"memory": false}}),
        json!({"toolsets": {"cronjob": false}}),
        json!({"weather": false}),
        json!({"notebook": false}),
    ] {
        let err = write_settings(&config, &agent, &settings(body.clone()), &run).await.unwrap_err();
        assert_eq!(err.downcast_ref::<agents_admin::AgentError>().map(|e| e.0.as_str()), Some(agents_admin::BASE_REFUSED), "{body}");
    }
    let err =
        write_settings(&config, &agent, &settings(json!({"toolsets": {"web; rm -rf": true}})), &run).await.unwrap_err();
    assert_eq!(err.downcast_ref::<agents_admin::AgentError>().unwrap().0, "invalid toolset name");
    assert!(read["soul"].as_str().unwrap().starts_with("Tu es Budget") && read["toolsets"][0]["name"] == "web");
    assert_eq!(
        read["toolsets"][0],
        json!({"name": "web", "label": "Web", "description": "Search", "enabled": true, "configured": true})
    );
    let written = std::fs::read_to_string(profiles(dir.path()).join("budget/SOUL.md")).unwrap();
    assert!(written.starts_with("Tu es Budget, sobre.\n") && written.contains("write in French.")); // its language block kept
    let ran = commands.lock().unwrap().clone();
    let cmd = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(ran.contains(&cmd(&[
        "/opt/hermes",
        "-p",
        "budget",
        "tools",
        "enable",
        "terminal",
        "--platform",
        "api_server"
    ])));
    assert!(!ran.contains(&cmd(&[
        "/opt/hermes",
        "-p",
        "budget",
        "tools",
        "disable",
        "web",
        "--platform",
        "api_server"
    ])));
    assert!(managed(&config.get(), "wellness").is_err()); // set up by hand: never edited or deleted from the app
    assert!(std::fs::read_to_string(&path).unwrap().contains("[agents.budget]"));
    delete_agent(&config, &agent, &run).await.unwrap();
    let ran = commands.lock().unwrap().clone();
    assert!(ran.contains(&cmd(&["/opt/hermes", "profile", "delete", "budget", "--yes"])));
    assert!(
        !std::fs::read_to_string(&path).unwrap().contains("[agents.budget]")
            && config.get().agent(Some("budget")).is_none()
    );
}

#[tokio::test]
async fn an_isolated_install_keeps_the_agents_tools() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), &hub);
    config.update(|c| c.hermes.isolated = true);
    let (run, commands) = recorder();
    create_agent(&config, &new_agent(json!({"name": "Budget", "kind": "finance"})), &reqwest::Client::new(), &run)
        .await
        .unwrap();
    assert!(!commands.lock().unwrap().iter().any(|c| c.iter().any(|a| a == "disable")));
}

#[tokio::test]
async fn profiles_created_on_the_server_can_be_claimed() {
    let (hub, sessions) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, path) = managed_config(dir.path(), &hub);
    let root = profiles(dir.path());
    std::fs::create_dir_all(root.join("cuisine")).unwrap();
    std::fs::write(root.join("cuisine/profile.yaml"), "description: Recettes et menus\n").unwrap();
    std::fs::create_dir(root.join("jardin")).unwrap();
    std::fs::write(root.join("jardin/SOUL.md"), "Tu es Jardin.").unwrap();
    std::fs::write(root.join("jardin/.env"), "API_SERVER_KEY=own-key\n").unwrap();
    std::fs::create_dir(root.join("ancien")).unwrap();
    std::fs::write(root.join("ancien/config.yaml"), "{}").unwrap();
    std::fs::create_dir(root.join(".deleted")).unwrap();
    std::fs::write(root.join(".deleted/ancien"), "deleted").unwrap(); // Hermes' tombstone
    std::fs::create_dir(root.join("logs-only")).unwrap(); // not a profile
    assert_eq!(
        Value::from(unclaimed_profiles(&config.get()).into_iter().map(Value::Object).collect::<Vec<_>>()),
        json!([{"id": "cuisine", "name": "Cuisine", "description": "Recettes et menus"}, {"id": "jardin", "name": "Jardin", "description": ""}])
    );
    let (run, commands) = recorder();
    let http = reqwest::Client::new();
    let jardin = claim_profile(&config, "jardin", Some("Mon jardin"), &http, &run).await.unwrap();
    // Its key kept; the only thing written is the bridge's tools (create_audio) in its profile, by the bridge itself.
    assert_eq!(jardin.hermes_key, "own-key");
    assert!(commands.lock().unwrap().is_empty());
    let profile = load(&root.join("jardin/config.yaml"));
    let entry = &profile["mcp_servers"]["bipagents"];
    assert!(entry["url"].as_str().unwrap().contains("/v1/agent-tools/mcp"), "{entry}");
    assert!(entry["headers"]["Authorization"].as_str().unwrap().starts_with("Bearer "));
    assert_eq!(entry["timeout"], 1800);
    commands.lock().unwrap().clear();
    assert_eq!(jardin.display_name, "Mon jardin");
    assert_eq!(jardin.public_url.as_deref(), Some("https://mini.ts.net:8642/p/jardin"));
    let cuisine = claim_profile(&config, "cuisine", None, &http, &run).await.unwrap();
    let ran = commands.lock().unwrap().clone();
    // A new key, written in its .env by the bridge: never on a command line (audit 11/11, BV-6).
    assert!(!ran.iter().any(|c| c.iter().any(|a| a.contains(&cuisine.hermes_key))), "{ran:?}");
    assert_key_in_env(&root.join("cuisine"), &cuisine.hermes_key);
    assert!(ran.iter().all(|a| a[5].starts_with("mcp_servers.bipagents.")));
    let urls: Vec<String> = sessions.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
    assert_eq!(urls, ["/p/jardin/api/sessions", "/p/cuisine/api/sessions"]); // their « Discussion »
    assert!(!std::fs::read_to_string(root.join("cuisine/profile.yaml")).unwrap_or_default().contains("hermes-bots"));
    assert!(
        unclaimed_profiles(&config.get()).is_empty()
            && std::fs::read_to_string(&path).unwrap().contains("[agents.cuisine]")
    );
    let err = claim_profile(&config, "ancien", None, &http, &run).await.unwrap_err();
    assert!(err.downcast_ref::<agents_admin::LookupError>().is_some());
}

#[tokio::test]
async fn agents_route_lists_unclaimed_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = "http://127.0.0.1:8642".into();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    std::fs::create_dir_all(dir.path().join(".hermes/profiles/cuisine")).unwrap();
    std::fs::write(dir.path().join(".hermes/profiles/cuisine/SOUL.md"), "Tu es Cuisine.").unwrap();
    let app = TestApp::new(config);
    let (k, v) = auth();
    let listing = app.get("/v1/agents", &[(k, &v)]).await.json();
    assert_eq!(listing["unclaimed"], json!([{"id": "cuisine", "name": "Cuisine", "description": ""}]));
    assert_eq!(app.send_json("POST", "/v1/agents/claim", &[(k, &v)], &json!({"id": "nope"})).await.status, 404);
}

#[tokio::test]
async fn the_language_is_changed_without_touching_the_personality() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), &hub);
    let (run, _) = recorder();
    let agent = create_agent(
        &config,
        &new_agent(json!({"name": "Max", "kind": "daily", "lang": "en"})),
        &reqwest::Client::new(),
        &run,
    )
    .await
    .unwrap();
    let c = config.get();
    assert!(read_soul(&c, &agent).unwrap().contains("write in English."));
    assert_eq!(set_language(&c, &agent, "es-ES").unwrap(), "es");
    let soul = read_soul(&c, &agent).unwrap();
    assert!(
        soul.contains("write in Spanish.")
            && soul.starts_with("You are Max")
            && soul.matches(souls::BLOCK_START).count() == 1
    );
    write_settings(&config, &agent, &settings(json!({"soul": "You are Max, blunt and funny."})), &run).await.unwrap();
    let soul = read_soul(&c, &agent).unwrap();
    assert!(soul.starts_with("You are Max, blunt and funny.") && soul.contains("write in Spanish."));
    let (body, lang) = souls::split_language(&soul);
    assert_eq!(lang.as_deref(), Some("es"));
    assert!(!body.contains(souls::BLOCK_START));
}

fn load(path: &Path) -> Value {
    pyyaml::to_json(&pyyaml::load(&std::fs::read_to_string(path).unwrap()).unwrap())
}

#[tokio::test]
async fn thinking_level_is_set_in_the_agents_config() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let c = config.get();
    let agent = c.agents.values().next().unwrap().clone();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.yaml"), "model:\n  provider: openrouter\n  default: x\n").unwrap();
    assert_eq!(read_thinking(&c, &agent), None);
    assert!(set_thinking(&c, &agent, "high").unwrap_err().downcast_ref::<agents_admin::LookupError>().is_some());
    std::fs::write(
        folder.join("config.yaml"),
        "model:\n  provider: custom\n  default: glm\n  base_url: http://gpu:8888/v1\nagent:\n  max_turns: 60\n",
    )
    .unwrap();
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("medium"));
    assert_eq!(set_thinking(&c, &agent, "xhigh").unwrap(), "xhigh");
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("xhigh"));
    let data = load(&folder.join("config.yaml"));
    assert!(data.get("providers").is_none()); // never enable_thinking on: it would win over a turn asking for none (Live)
    assert_eq!(data["agent"], json!({"max_turns": 60, "reasoning_effort": "xhigh"}));
    assert_eq!(data["model"]["default"], "glm");
    // the same bytes as PyYAML's safe_dump(allow_unicode=True, sort_keys=False)
    assert_eq!(
        std::fs::read_to_string(folder.join("config.yaml")).unwrap(),
        "model:\n  provider: custom\n  default: glm\n  base_url: http://gpu:8888/v1\nagent:\n  max_turns: 60\n  reasoning_effort: xhigh\n"
    );
    set_thinking(&c, &agent, "none").unwrap();
    let data = load(&folder.join("config.yaml"));
    assert_eq!(data["agent"]["reasoning_effort"], "none");
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("none"));
    assert_eq!(
        data["providers"]["bipagents-thinking"],
        json!({"api": "http://gpu:8888/v1", "extra_body": {"chat_template_kwargs": {"enable_thinking": false}}})
    );
    set_thinking(&c, &agent, "medium").unwrap();
    assert!(load(&folder.join("config.yaml")).get("providers").is_none());
    assert!(set_thinking(&c, &agent, "ultra").is_err());
}

#[tokio::test]
async fn an_agent_set_up_by_hand_gets_its_personality_and_thinking_changed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home-vie");
    std::fs::create_dir_all(home.join("profiles/vie")).unwrap();
    std::fs::write(home.join("profiles/vie/SOUL.md"), "Tu es Vie.\n").unwrap();
    std::fs::write(
        home.join("profiles/vie/config.yaml"),
        "model:\n  provider: custom\n  default: local-model\n  base_url: http://gpu:8888/v1\nagent:\n  reasoning_effort: medium\n",
    )
    .unwrap();
    let mut d = config_dict(dir.path(), &Urls::default());
    d["agents"]["vie"] = json!({"display_name": "Vie", "hermes_url": "http://127.0.0.1:8644", "hermes_key": "k".repeat(32),
                                "isolated": true, "host_home": home.to_string_lossy()});
    let config = SharedConfig::new(parse_config(&d, None).unwrap());
    let c = config.get();
    let agent = editable(&c, "vie").unwrap();
    assert!(managed(&c, "vie").is_err()); // no deleting, no space, no services from the app
    assert!(editable(&c, "wellness").is_err()); // set up by hand without its home: nothing changes
                                                // its gateway isn't asked for its tools (nothing listens there)
    let read = read_settings(&c, &agent, &reqwest::Client::new()).await.unwrap();
    assert_eq!(read["soul"], "Tu es Vie.");
    assert_eq!(read["by_hand"], true);
    assert_eq!(read["thinking"], "medium");
    set_language(&c, &agent, "fr").unwrap();
    let (run, _) = recorder();
    write_settings(&config, &agent, &settings(json!({"soul": "Tu es Vie, brève."})), &run).await.unwrap();
    let soul = read_soul(&c, &agent).unwrap();
    assert!(soul.starts_with("Tu es Vie, brève.") && soul.contains("French"));
    assert!(write_settings(&config, &agent, &settings(json!({"toolsets": {"web": false}})), &run).await.is_err());
    assert_eq!(set_thinking(&c, &agent, "high").unwrap(), "high");
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("high"));
}

#[test]
fn rewriting_an_agents_section_keeps_what_the_bridge_does_not_set() {
    let dir = tempfile::tempdir().unwrap();
    let key_file = dir.path().join("vie.key");
    std::fs::write(&key_file, "k".repeat(32)).unwrap();
    let path = dir.path().join("bridge.toml");
    std::fs::write(
        &path,
        format!(
            "bridge_key = \"{}\"\n\n[pocket]\nurl = \"http://p\"\n\n[agents.vie]\ndisplay_name = \"Vie\"\nhermes_url = \"http://127.0.0.1:9212/p/vie\"\nhermes_key_file = \"{}\"\n# her voice\nvoice = \"pocket:colibri\"\nntfy_topic = \"vie-out\"\nshares = \"external\"\n\n[agents.wellness]\ndisplay_name = \"Wellness\"\nhermes_url = \"http://127.0.0.1:9212/p/wellness\"\nhermes_key = \"{}\"\n",
            "b".repeat(40),
            key_file.to_string_lossy(),
            "w".repeat(32)
        ),
    )
    .unwrap();
    let config = SharedConfig::new(load_config(Some(&path.to_string_lossy())).unwrap());
    let mut moved = config.get().agent(Some("vie")).unwrap().clone();
    moved.hermes_url = "http://127.0.0.1:8660/p/vie".into();
    moved.space = Some("/s/vie".into());
    moved.isolated = true;
    save_agent(&config, &moved).unwrap();
    let again = load_config(Some(&path.to_string_lossy())).unwrap();
    let vie = again.agent(Some("vie")).unwrap();
    assert_eq!(vie.voice.as_deref(), Some("pocket:colibri"));
    assert_eq!(vie.shares, "external");
    assert!(
        vie.space.as_deref() == Some("/s/vie") && vie.isolated && vie.hermes_url.starts_with("http://127.0.0.1:8660")
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(vie.hermes_key, "k".repeat(32));
    assert!(text.contains("ntfy_topic = \"vie-out\"")); // a key the bridge no longer reads: kept, ignored
    assert!(!text.split("[agents.vie]").nth(1).unwrap().split("[agents").next().unwrap().contains("hermes_key = "));
    assert_eq!(text.matches("hermes_url").count(), 2);
    assert_eq!(again.agent(Some("wellness")).unwrap().hermes_key, "w".repeat(32));
}

/// The first agent, served by the hub (the bridge manages it).
fn hub_agent(config: &SharedConfig) -> bipbridge::config::AgentConfig {
    let mut agent = config.get().agents.values().next().unwrap().clone();
    agent.hermes_url = format!("http://127.0.0.1:8642/p/{}", agent.name);
    config.put_agent(agent.clone());
    agent
}

#[test]
fn thinking_forced_on_by_an_earlier_bridge_is_healed() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("config.yaml"),
        "model:\n  provider: custom\n  base_url: http://gpu:8888/v1\nagent:\n  reasoning_effort: xhigh\nproviders:\n  bipagents-thinking:\n    api: http://gpu:8888/v1\n    extra_body:\n      chat_template_kwargs:\n        enable_thinking: true\n",
    )
    .unwrap();
    bipbridge::profile_files::reconcile_all(&config.get());
    assert!(load(&folder.join("config.yaml")).get("providers").is_none());
    assert_eq!(read_thinking(&config.get(), &agent).as_deref(), Some("xhigh"));
}

const GLM_EU: &str =
    "model:\n  provider: custom\n  default: glm-5.3-flash\n  base_url: https://api.eurouter.ai/api/v1\nagent:\n  max_turns: 60\n";

#[test]
fn glm_through_eurouter_thinks_low_and_never_none() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("config.yaml");
    let chosen = || agents_admin::chosen_thinking(&folder);
    // nothing chosen: « low » shown, and written at start
    std::fs::write(&path, GLM_EU).unwrap();
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("low"));
    bipbridge::profile_files::reconcile_all(&c);
    let data = load(&path);
    assert_eq!(
        data["agent"],
        json!({"max_turns": 60, "instructions_as_note": true, "disabled_toolsets": ["cronjob", "connections"], "clarify_timeout": 3600,
               "reasoning_effort": "low"})
    );
    assert_eq!(data["clarify"], json!({"timeout": 3600})); // a question waits an hour (tool_diet.rs `with_clarify`)
    assert_eq!(data["providers"]["bipagents-route"]["extra_body"]["provider"]["allow_fallbacks"], true);
    // « none »: written « low », the person's choice kept for the app, no enable_thinking entry
    assert_eq!(agents_admin::choose_thinking(&c, &agent, "none").unwrap(), "none");
    let data = load(&path);
    assert_eq!(data["agent"]["reasoning_effort"], "low");
    assert!(data["providers"].get("bipagents-thinking").is_none());
    assert_eq!(chosen().as_deref(), Some("none"));
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("none"));
    assert_eq!(agents_admin::quick_turn_options(&c, &agent), json!({"reasoning": {"enabled": true, "effort": "low"}}));
    assert_eq!(
        agents_admin::task_turn_options(&c, &agent),
        Some(json!({"reasoning": {"enabled": true, "effort": "medium"}}))
    );
    // a level the person picks: theirs, kept at start; tasks follow it from « medium » up
    assert_eq!(agents_admin::choose_thinking(&c, &agent, "medium").unwrap(), "medium");
    assert_eq!(chosen().as_deref(), Some("medium"));
    bipbridge::profile_files::reconcile_all(&c);
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "medium");
    assert_eq!(agents_admin::task_turn_options(&c, &agent), None);
    // switched to DeepSeek with « none » chosen: really off there (DeepSeek follows it), and back to GLM: « low »
    agents_admin::choose_thinking(&c, &agent, "none").unwrap();
    set_model(&c, &agent, "deepseek/deepseek-v4.1-flash", None).unwrap();
    let data = load(&path);
    assert_eq!(data["agent"]["reasoning_effort"], "none");
    assert_eq!(chosen().as_deref(), Some("none"));
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("none"));
    assert_eq!(agents_admin::quick_turn_options(&c, &agent), json!({"reasoning": {"enabled": false}}));
    assert_eq!(agents_admin::task_turn_options(&c, &agent), None);
    set_model(&c, &agent, "glm-5.3-flash", None).unwrap();
    let data = load(&path);
    assert_eq!(data["agent"]["reasoning_effort"], "low");
    assert!(data["providers"].get("bipagents-thinking").is_none());
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("none"));
}

/// Real-day bench 2026-10-28: Hermes' config template writes `reasoning_effort: medium` in every new profile, which
/// the bridge took for the person's choice; and « Prof », set to « low » while a claim was still making it, was back
/// to « medium » at task time (Hermes' own `config set` commands rewrite the file meanwhile).
#[test]
fn hermes_template_medium_is_no_choice_and_a_lost_choice_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("config.yaml");
    let template = format!("{GLM_EU}  reasoning_effort: medium\n");
    // a fresh profile (or an existing place, the migration): « low », shown and written
    std::fs::write(&path, &template).unwrap();
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("low"));
    assert!(bipbridge::profile_files::reconcile(&c, &agent).unwrap());
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "low");
    assert!(!bipbridge::profile_files::reconcile(&c, &agent).unwrap()); // nothing more to do
    // the person sets « low », then a rewrite brings the template back: put back, and at each start too
    agents_admin::choose_thinking(&c, &agent, "low").unwrap();
    assert_eq!(agents_admin::chosen_thinking(&folder).as_deref(), Some("low"));
    std::fs::write(&path, &template).unwrap();
    assert!(bipbridge::profile_files::reconcile(&c, &agent).unwrap());
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "low");
    // « medium » the person chose stays, and comes back after a rewrite to « low »; background tasks follow it
    agents_admin::choose_thinking(&c, &agent, "medium").unwrap();
    bipbridge::profile_files::reconcile_all(&c);
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "medium");
    std::fs::write(&path, format!("{GLM_EU}  reasoning_effort: low\n")).unwrap();
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("medium"));
    bipbridge::profile_files::reconcile_all(&c);
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "medium");
    // the routing written again (each time the bridge gives the tools) keeps the person's level
    std::fs::write(&path, template.replace("medium", "low")).unwrap();
    bipbridge::profile_files::reconcile(&c, &agent).unwrap();
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "medium");
    // another model: the person's level put back too
    std::fs::write(&path, "model:\n  provider: custom\n  default: local\n  base_url: http://gpu:8888/v1\n").unwrap();
    agents_admin::choose_thinking(&c, &agent, "high").unwrap();
    std::fs::write(&path, "model:\n  provider: custom\n  default: local\n  base_url: http://gpu:8888/v1\nagent:\n  reasoning_effort: medium\n").unwrap();
    assert!(bipbridge::profile_files::reconcile(&c, &agent).unwrap());
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "high");
}

/// The offer (model fixed, nothing chosen): a claim's model files give GLM « low » in the hub every agent is cloned
/// from and in the agent made before the claim.
#[test]
fn a_claims_model_files_give_glm_low_over_the_template() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), "agent:\n  reasoning_effort: medium\n  max_turns: 60\n").unwrap();
    let model = bipbridge::cloud_setup::ModelChoice {
        provider: "custom".into(),
        name: "glm-5.3-flash".into(),
        navigation_model: None,
        base_url: Some("https://api.eurouter.ai/api/v1".into()),
        key: "k".into(),
        vision: true,
    };
    bipbridge::cloud_setup::write_model_files(dir.path(), &model, &[]).unwrap();
    assert_eq!(load(&dir.path().join("config.yaml"))["agent"]["reasoning_effort"], "low");
}

#[test]
fn glm_none_written_by_an_earlier_bridge_is_healed_to_low() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("config.yaml");
    std::fs::write(
        &path,
        format!("{GLM_EU}  reasoning_effort: none\nproviders:\n  bipagents-thinking:\n    api: https://api.eurouter.ai/api/v1\n    extra_body:\n      chat_template_kwargs:\n        enable_thinking: false\n"),
    )
    .unwrap();
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("none"));
    bipbridge::profile_files::reconcile_all(&c);
    let data = load(&path);
    assert_eq!(data["agent"]["reasoning_effort"], "low");
    assert!(data["providers"].get("bipagents-thinking").is_none());
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("none")); // the app still shows the person's choice
    // a self-hosted server keeps « none » and its enable_thinking entry
    std::fs::write(&path, "model:\n  provider: custom\n  default: glm-5.3\n  base_url: http://sparks:8000/v1\nagent:\n  reasoning_effort: none\n").unwrap();
    std::fs::remove_file(folder.join(bipbridge::profile_files::SETTINGS_FILE)).unwrap();
    bipbridge::profile_files::reconcile_all(&c);
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "none");
    assert_eq!(agents_admin::quick_turn_options(&c, &agent), json!({"reasoning": {"enabled": false}}));
}

/// A SOUL.md written by hand (an earlier bridge, Hermes): taken in again by the next render (its record forgotten).
fn hand_soul(folder: &std::path::Path, text: impl AsRef<[u8]>) {
    std::fs::write(folder.join("SOUL.md"), text).unwrap();
    let _ = std::fs::remove_file(folder.join(bipbridge::profile_files::SETTINGS_FILE));
}

#[test]
fn an_earlier_bridge_block_gets_the_rule_about_what_agents_read() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let old = format!(
        "Tu es Vie, ma personnalité à moi.\n\n{}\nLanguage: answer in the language your person writes in. When you write first (a routine, a report, a reminder), write in French.\nOld rule about tell_family.\n{}\n",
        souls::BLOCK_START,
        souls::BLOCK_END
    );
    hand_soul(&folder, old);
    render_souls(&c);
    let soul = read_soul(&c, &agent).unwrap();
    assert!(soul.starts_with("Tu es Vie, ma personnalité à moi.") && soul.contains(souls::CONTENT_RULE));
    assert!(!soul.contains("tell_family") && soul.contains(souls::DRAFT_RULE));
    assert_eq!(soul.matches(souls::REPLY_LANGUAGE_RULE).count(), 1);
    assert_eq!(souls::split_language(&soul).1.as_deref(), Some("fr"));
    assert!(soul.contains("write in French.") && soul.matches(souls::BLOCK_START).count() == 1);
    assert_eq!(soul.matches(souls::STYLE_RULE).count(), 1); // short answers (2026-10-30), without recreating it
    render_souls(&c);
    assert_eq!(read_soul(&c, &agent).unwrap(), soul); // once
                                                      // A personality written by hand gets the block too (owner 2026-10-22: every agent talks plainly), in the place's
                                                      // language; the person's words are kept.
    hand_soul(&folder, "Fait à la main, sans bloc.\n");
    render_souls(&c);
    let healed = read_soul(&c, &agent).unwrap();
    assert!(healed.starts_with("Fait à la main, sans bloc.\n\n") && healed.contains(souls::PLAIN_RULE));
    assert_eq!(healed.matches(souls::REPLY_LANGUAGE_RULE).count(), 1);
    render_souls(&c);
    assert_eq!(read_soul(&c, &agent).unwrap(), healed);
    hand_soul(&folder, "");
    render_souls(&c);
    assert_eq!(read_soul(&c, &agent).unwrap(), ""); // none at all: Hermes' own stays
}

/// The bridge's own rewrite of the souls (start, hourly): an agent whose SOUL.md really changed has its ongoing
/// conversations' prompts refreshed once (a new rule reaches its one thread without waiting for « /new »); an
/// identical rewrite asks nothing (the prompt cache stays). What the start rewrote is seen against the souls taken
/// before it (`souls_now`): review 19/11, the start's own render left nothing for the pass 20 s later.
#[tokio::test]
async fn a_changed_soul_refreshes_its_conversations_once() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let refresh = vec![
        "/opt/hermes".to_string(),
        "-p".into(),
        agent.name.clone(),
        "sessions".into(),
        "refresh-prompts".into(),
        "--json".into(),
    ];
    let now = std::time::Duration::ZERO;

    // a soul of an earlier bridge (no choice rule): rewritten, its conversations refreshed once
    let earlier = souls::language_block(Some("fr")).replace(&format!("\n{}", souls::CHOICE_RULE), "");
    hand_soul(&folder, format!("Tu es Vie.\n\n{earlier}\n"));
    let changed = render_souls(&c);
    assert_eq!(changed.iter().map(|a| a.name.clone()).collect::<Vec<_>>(), vec![agent.name.clone()]);
    assert!(read_soul(&c, &agent).unwrap().contains(souls::CHOICE_RULE));
    let (run, commands) = recorder();
    agents_admin::refresh_rewritten(c.clone(), changed, run, now).await;
    assert_eq!(*commands.lock().unwrap(), vec![refresh.clone()]);

    // the same text written again (the hourly pass): nothing changed, nothing asked
    let changed = render_souls(&c);
    assert!(changed.is_empty(), "{changed:?}");
    let (run, commands) = recorder();
    agents_admin::refresh_rewritten(c.clone(), changed, run, now).await;
    assert!(commands.lock().unwrap().is_empty());

    // the start: the souls taken first, then rewritten by someone else (reconcile_all, the guide…): seen as changed
    hand_soul(&folder, format!("Tu es Vie.\n\n{earlier}\n"));
    let before = agents_admin::souls_now(&c);
    assert!(before.contains_key(&agent.name));
    assert!(agents_admin::souls_changed(&c, &before).is_empty(), "nothing rewritten yet");
    bipbridge::profile_files::reconcile_all(&c);
    assert!(render_souls(&c).is_empty(), "the start's own render left nothing to the pass");
    let changed = agents_admin::souls_changed(&c, &before);
    assert_eq!(changed.iter().map(|a| a.name.clone()).collect::<Vec<_>>(), vec![agent.name.clone()]);
    let (run, commands) = recorder();
    agents_admin::refresh_rewritten(c.clone(), changed, run, now).await;
    assert_eq!(*commands.lock().unwrap(), vec![refresh]);
    // an agent without a soul before (made since): no conversation of before to tell
    assert!(agents_admin::souls_changed(&c, &Default::default()).is_empty());
}

#[test]
fn the_start_refresh_waits_a_random_while_of_five_minutes_at_most() {
    for _ in 0..50 {
        assert!(agents_admin::refresh_jitter() <= std::time::Duration::from_secs(300));
    }
}

/// The bridge's blocks of a rendered SOUL.md, in order.
fn blocks(soul: &str) -> Vec<String> {
    soul.split("<!-- bipagents:").skip(1).map(|b| b.split(" -->").next().unwrap_or("").to_string()).collect()
}

/// SOUL.md is rendered from the record (personality, language) in one fixed order of blocks, whatever was switched
/// last (cache audit 2026-11-03: the cache breaks at the first changed character): a block switched off and on comes
/// back at its place, and what is before it never changes.
#[test]
fn the_soul_is_rendered_in_one_fixed_order() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    bipbridge::profile_files::new_soul(&folder, "Tu es Vie.\n").unwrap();
    bipbridge::health::set_enabled(&c, &agent.name, true).unwrap();
    // A person in UTC without a country: no standard date ever, so no dates block whatever today is (the server's
    // zone and the calendar would else decide, e.g. « Mercredi 11 novembre : jour férié » from 4/11 in Paris).
    bipbridge::dates::change(&c, |p| p.time_zone = "UTC".into()).unwrap();
    assert!(agents_admin::render_soul(&c, &agent).unwrap());
    let full = read_soul(&c, &agent).unwrap();
    // golden order: the personality, its language, the rules that never change, the switches' rules
    assert!(full.starts_with("Tu es Vie.\n\n<!-- bipagents:language -->"), "{full}");
    // (the one approval rule for every agent since 10/12; the « Initiative » block last of them: its level's rule, the
    // default « Basique » too since bench 1.1)
    assert_eq!(blocks(&full), ["language", "payments", "notebook", "health", "shared-memory", "approval-level", "initiative"],
               "{full}");
    // today's line, the most volatile, comes after all of them: what is before it never changes with the day
    let dated = bipbridge::dates::with_dates(&full, Some("Mercredi 11 novembre : jour férié : Armistice"));
    assert!(dated.starts_with(full.trim_end()) && blocks(&dated).last().map(String::as_str) == Some("dates"), "{dated}");
    assert!(!agents_admin::render_soul(&c, &agent).unwrap(), "idempotent");
    // health off: the blocks before it unchanged byte for byte; on again: the same file as before
    let health = full.find("<!-- bipagents:health -->").unwrap();
    bipbridge::health::set_enabled(&c, &agent.name, false).unwrap();
    agents_admin::render_soul(&c, &agent).unwrap();
    let off = read_soul(&c, &agent).unwrap();
    assert_eq!(off[..health], full[..health]);
    bipbridge::health::set_enabled(&c, &agent.name, true).unwrap();
    agents_admin::render_soul(&c, &agent).unwrap();
    assert_eq!(read_soul(&c, &agent).unwrap(), full);
    // the personality and the language come from the record, never from the file
    std::fs::write(folder.join("SOUL.md"), "changed by hand\n").unwrap();
    agents_admin::render_soul(&c, &agent).unwrap();
    assert_eq!(read_soul(&c, &agent).unwrap(), full);
    agents_admin::write_soul(&c, &agent, "Tu es Vie, autrement.").unwrap();
    let written = read_soul(&c, &agent).unwrap();
    assert!(written.starts_with("Tu es Vie, autrement.\n\n") && written.ends_with(&full["Tu es Vie.".len()..]), "{written}");
    assert_eq!(agents_admin::editable_soul(&c, &agent).unwrap(), "Tu es Vie, autrement.");
    agents_admin::set_language(&c, &agent, "en").unwrap();
    let english = read_soul(&c, &agent).unwrap();
    assert!(english.contains("write in English.") && blocks(&english) == blocks(&full), "{english}");
    let record = bipbridge::profile_files::settings(&folder);
    assert_eq!((record.version, record.language.as_deref()), (2, Some("en")));
}

#[test]
fn the_places_rule_of_an_earlier_bridge_becomes_the_facts_rule_once() {
    // 2026-10-31: the places check (PLACES_RULE, one bridge before) widened to important facts (FACTS_RULE)
    const PLACES: &str = "A place you recommend by name (restaurant, hotel, shop, venue, practitioner) must exist where you say: unless your person named it, check it first with a quick web search (its own site, a guide, a map listing), and the address, hours, prices or awards you give with it. Name only places you checked, in the area asked; one you could not check, say so in a few words. Never guess a name. Checking a few places is quick: do it here.";
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let earlier = souls::language_block(Some("fr")).replace(souls::FACTS_RULE, PLACES);
    assert!(earlier.contains(PLACES) && !earlier.contains(souls::FACTS_RULE));
    hand_soul(&folder, format!("Tu es Vie.\n\n{earlier}\n"));
    render_souls(&c);
    let soul = read_soul(&c, &agent).unwrap();
    assert!(soul.starts_with("Tu es Vie.\n\n"), "{soul}");
    assert_eq!(soul.matches(souls::FACTS_RULE).count(), 1, "{soul}");
    assert!(!soul.contains("A place you recommend by name"), "the places rule is replaced, not kept beside: {soul}");
    assert_eq!(soul.matches(souls::BLOCK_START).count(), 1);
    render_souls(&c);
    assert_eq!(read_soul(&c, &agent).unwrap(), soul, "once");
}

#[test]
fn healing_tells_an_agent_whether_its_memory_is_shared() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    hand_soul(&folder, format!("Tu es Vie.\n\n{}\n", souls::language_block(Some("fr"))));
    // in the circle (the Carnet on by default): what it remembers of the person is common, and it knows it
    render_souls(&c);
    let soul = read_soul(&c, &agent).unwrap();
    assert_eq!(soul.matches(souls::SHARED_MEMORY_RULE).count(), 1, "{soul}");
    render_souls(&c);
    assert_eq!(read_soul(&c, &agent).unwrap(), soul, "once");
    assert!(!agents_admin::editable_soul(&c, &agent).unwrap().contains(souls::SHARED_MEMORY_START), "never shown");
    // the health given to it: the variant (what it learns stays its own)
    bipbridge::health::set_enabled(&c, &agent.name, true).unwrap();
    render_souls(&c);
    let soul = read_soul(&c, &agent).unwrap();
    assert!(soul.contains(souls::SHARED_MEMORY_HEALTH_RULE) && !soul.contains(souls::SHARED_MEMORY_RULE));
    // the Carnet off: out of the circle, the block goes
    bipbridge::notebook::set_enabled(&c, &agent.name, false).unwrap();
    render_souls(&c);
    let soul = read_soul(&c, &agent).unwrap();
    assert!(!soul.contains(souls::SHARED_MEMORY_START) && soul.starts_with("Tu es Vie.\n\n"), "{soul}");
}

#[test]
fn the_agents_model_is_switched_in_its_config() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let c = config.get();
    let agent = c.agents.values().next().unwrap().clone();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.yaml"), "model:\n  provider: anthropic\n").unwrap();
    assert_eq!(read_model(&c, &agent), None);
    assert!(set_model(&c, &agent, "glm-5.3-flash", Some(true)).is_err());
    std::fs::write(
        folder.join("config.yaml"),
        "model:\n  provider: custom\n  default: glm-5.3-flash\n  base_url: https://api.eurouter.ai/api/v1\n  supports_vision: true\nagent:\n  max_turns: 60\n",
    )
    .unwrap();
    assert_eq!(read_model(&c, &agent), Some(json!({"name": "glm-5.3-flash", "vision": true})));
    assert_eq!(
        set_model(&c, &agent, "deepseek-v4-flash-0731", Some(false)).unwrap(),
        json!({"name": "deepseek-v4-flash-0731", "vision": false})
    );
    let data = load(&folder.join("config.yaml"));
    assert_eq!(data["model"]["base_url"], "https://api.eurouter.ai/api/v1");
    assert_eq!(data["agent"], json!({"max_turns": 60}));
    assert_eq!(set_model(&c, &agent, "minimax-m3", None).unwrap()["vision"], false);
    // vision unsaid: kept
}

#[tokio::test]
async fn routes_for_settings_thinking_and_model() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    let mut agent = config.agents["wellness"].clone();
    agent.hermes_url = format!("{hub}/p/wellness");
    config.agents.insert("wellness".into(), agent);
    let folder = profiles(dir.path()).join("wellness");
    std::fs::create_dir_all(&folder).unwrap();
    hand_soul(&folder, souls::with_language("Tu es Wellness.\n", Some("fr")));
    std::fs::write(
        folder.join("config.yaml"),
        "model:\n  provider: custom\n  default: glm\n  base_url: http://gpu/v1\n",
    )
    .unwrap();
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let got = app.get("/v1/agents/wellness/settings", &h).await;
    assert_eq!(got.status, 200);
    let keys: Vec<String> = got.json().as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "id",
            "name",
            "soul",
            "language",
            "thinking",
            "model",
            "toolsets",
            "isolated",
            "protected",
            "unsandboxed",
            "services",
            "skills",
            "browser",
            "health",
            "base",
            "notebook",
            "guide",
            "answer_style",
            "model_choice",
            "group",
            "proactive",
            "isolation"
        ]
    );
    assert_eq!(got.json()["unsandboxed"], true);
    // « le socle » (tool_access.rs): always there, the apps no longer list them
    assert_eq!(got.json()["base"], json!(["web", "weather", "memory", "notebook", "cronjob", "file", "archives"]));
    // « Me prévenir… » always on (1.2): no key; « Initiative » « Intelligente », fixed; its model not benched yet
    assert!(got.json().get("notify").is_none());
    assert_eq!(got.json()["proactive"], json!({"level": "smart", "smart_ok": false}));
    // « Isoler » (1.2, rules.rs; with « Mémoire partagée »): not isolated, its model the person's own (a host of the
    // local network)
    assert_eq!(got.json()["isolation"]["on"], json!(false));
    assert_eq!(got.json()["isolation"]["outside"], Value::Null);
    assert_eq!(got.json()["answer_style"], json!({"style": "short", "custom": "", "custom_max": 300}));
    assert_eq!(got.json()["soul"], "Tu es Wellness.");
    assert_eq!(got.json()["language"], "fr");
    assert_eq!(got.json()["health"], json!({"on": false, "categories": []}));
    // « Santé » on: the rule goes in its personality, which the person still sees as they wrote it.
    let on = app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &json!({"health": true})).await.json();
    assert_eq!(
        (&on["health"], &on["soul"]),
        (&json!({"on": true, "categories": ["activity", "sleep", "heart"]}), &json!("Tu es Wellness."))
    );
    // Its categories: the known ones, in their order; an unknown one refused.
    let chosen = json!({"health_categories": ["glucose", "activity", "glucose"]});
    let chosen = app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &chosen).await.json();
    assert_eq!(chosen["health"], json!({"on": true, "categories": ["activity", "glucose"]}));
    let odd = json!({"health_categories": ["activity", "dreams"]});
    let odd = app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &odd).await;
    assert_eq!(odd.status, 422);
    assert_eq!(odd.json()["detail"][0]["loc"], json!(["body", "health_categories", 1]));
    assert!(std::fs::read_to_string(folder.join("SOUL.md")).unwrap().contains(souls::HEALTH_RULE));
    let edited = app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &json!({"soul": "Tu es Vie."})).await;
    assert_eq!(edited.json()["soul"], "Tu es Vie.");
    let soul = std::fs::read_to_string(folder.join("SOUL.md")).unwrap();
    assert!(soul.contains(souls::HEALTH_RULE) && soul.contains("write in French"));
    hand_soul(&folder, souls::with_language("Tu es Wellness.\n", Some("fr")));
    bipbridge::health::set_enabled(&config, "wellness", false).unwrap();
    // « Météo »: one of « le socle » (1.2), always there, no switch any more
    assert!(got.json().get("weather").is_none());
    assert!(bipbridge::weather::enabled(&config, "wellness"));
    let off = app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &json!({"weather": false})).await;
    assert_eq!(off.status, 400, "{}", off.text());
    let off = json!({"health_categories": ["activity"]});
    let off = app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &off).await;
    assert_eq!(off.status, 400, "{}", off.text()); // its switch off: nothing to choose
    assert_eq!(
        app.get("/v1/agents/nobody/settings", &h).await.json(),
        json!({"detail": "not an agent this install manages"})
    );
    assert_eq!(
        app.get("/v1/agents/wellness/thinking", &h).await.json(),
        json!({"id": "wellness", "thinking": "auto"})
    );
    let bad = app.send_json("PUT", "/v1/agents/wellness/thinking", &h, &json!({"level": "ultra"})).await;
    assert_eq!(bad.status, 422);
    assert_eq!(bad.json()["detail"][0]["type"], "string_pattern_mismatch");
    let put = app.send_json("PUT", "/v1/agents/wellness/thinking", &h, &json!({"level": "low"})).await;
    assert_eq!(put.json(), json!({"id": "wellness", "thinking": "low"}));
    let back = app.send_json("PUT", "/v1/agents/wellness/thinking", &h, &json!({"level": "auto"})).await;
    assert_eq!(back.json(), json!({"id": "wellness", "thinking": "auto"}));
    assert_eq!(app.get("/v1/agents/wellness/thinking", &h).await.json()["thinking"], "auto");
    app.send_json("PUT", "/v1/agents/wellness/thinking", &h, &json!({"level": "low"})).await;
    let model =
        app.send_json("PUT", "/v1/agents/wellness/model", &h, &json!({"name": "minimax-m3", "vision": "yes"})).await;
    assert_eq!(model.json(), json!({"id": "wellness", "model": {"name": "minimax-m3", "vision": true}}));
    let lang = app.send_json("PUT", "/v1/agents/wellness/language", &h, &json!({"lang": "en-GB"})).await;
    assert_eq!(lang.json(), json!({"id": "wellness", "language": "en"}));
    assert_eq!(app.send_json("PUT", "/v1/agents/wellness/language", &h, &json!({"lang": "e"})).await.status, 422);
    let catalog = app.get("/v1/tool-catalog", &h).await.json();
    assert!(!catalog["services"].as_array().unwrap().is_empty());
    // the older apps' « Qui peut écrire à qui » and « Qui peut lire quoi » are gone with 1.2 (rules.rs: « Isoler »)
    assert_eq!(app.get("/v1/agent-shares", &h).await.status, 404);
    assert_eq!(app.get("/v1/agent-links", &h).await.status, 404);
    let rules = app.get("/v1/agent-rules", &h).await.json();
    assert_eq!(rules["agents"][0]["id"], "wellness");
    assert_eq!(rules["isolated"], json!([]));
    assert_eq!(app.request("DELETE", "/v1/agents/claim", &h, None).await.status, 404);
}

#[tokio::test]
async fn the_answer_style_is_kept_and_switches_one_paragraph_of_the_soul() {
    // Alex 2026-10-30: short by default, balanced, detailed or the person's own style, per agent
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    let source = dir.path().join("bridge.toml");
    std::fs::write(&source, "[agents.wellness]\ndisplay_name = \"Wellness\"\n").unwrap();
    config.source_path = Some(source.to_string_lossy().into_owned());
    let mut agent = config.agents["wellness"].clone();
    agent.hermes_url = format!("{hub}/p/wellness");
    config.agents.insert("wellness".into(), agent);
    let folder = profiles(dir.path()).join("wellness");
    std::fs::create_dir_all(&folder).unwrap();
    hand_soul(&folder, souls::with_language("Tu es Wellness.\n", Some("fr")));
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let soul = || std::fs::read_to_string(folder.join("SOUL.md")).unwrap();
    let patch = |body: Value| {
        let app = &app;
        let h = &h;
        async move { app.send_json("PATCH", "/v1/agents/wellness/settings", h, &body).await }
    };

    let detailed = patch(json!({"answer_style": "detailed"})).await;
    assert_eq!(detailed.status, 200, "{}", detailed.text());
    assert_eq!(detailed.json()["answer_style"], json!({"style": "detailed", "custom": "", "custom_max": 300}));
    assert_eq!(detailed.json()["soul"], "Tu es Wellness.", "the person never sees the paragraph");
    assert!(soul().contains(souls::DETAILED_STYLE_RULE) && !soul().contains(souls::STYLE_RULE));
    assert!(std::fs::read_to_string(&source).unwrap().contains("answer_style = \"detailed\""));
    assert_eq!(app.get("/v1/agents/wellness/settings", &h).await.json()["answer_style"]["style"], "detailed");

    // « Perso »: cleaned, quoted, one paragraph; the 300 characters enforced here
    let mine = patch(json!({"answer_style": "custom",
                            "answer_style_custom": "Tutoie-moi,\u{0}\n\n\n des emojis <!-- bipagents -->"}))
    .await
    .json();
    assert_eq!(mine["answer_style"]["custom"], "Tutoie-moi,\ndes emojis bipagents");
    assert_eq!(soul().matches(souls::CUSTOM_STYLE_START).count(), 1);
    assert!(soul().contains("« Tutoie-moi,\ndes emojis bipagents ». It is about the form"), "{}", soul());
    assert!(!soul().contains(souls::DETAILED_STYLE_RULE));
    assert!(soul().contains(&format!("no lists. {}\n{}", souls::STYLE_CARD_RULE, souls::BLOCK_END)));
    assert_eq!(patch(json!({"answer_style": "custom", "answer_style_custom": "x".repeat(301)})).await.status, 422);
    assert_eq!(patch(json!({"answer_style": "custom", "answer_style_custom": " \n "})).await.status, 400);
    let odd = patch(json!({"answer_style": "verbose"})).await;
    assert_eq!((odd.status.as_u16(), &odd.json()["detail"][0]["loc"]), (422, &json!(["body", "answer_style"])));

    // its personality edited, its language changed: the style stays
    patch(json!({"soul": "Tu es Vie."})).await;
    assert!(soul().starts_with("Tu es Vie.") && soul().contains(souls::CUSTOM_STYLE_START));
    app.send_json("PUT", "/v1/agents/wellness/language", &h, &json!({"lang": "en"})).await;
    assert!(soul().contains("write in English.") && soul().contains("« Tutoie-moi"));

    // back to short: the soul as before, the custom text kept for « Perso » again
    let back = patch(json!({"answer_style": "short"})).await.json();
    assert_eq!(
        back["answer_style"],
        json!({"style": "short", "custom": "Tutoie-moi,\ndes emojis bipagents", "custom_max": 300})
    );
    // in English, the app's parts by their English names (names.rs: « Notebook »)
    let short = souls::for_language(souls::STYLE_RULE, Some("en"));
    assert!(short.ends_with("never a Notebook or memory note."), "{short}");
    assert_eq!(souls::style_paragraph(&soul()), Some(short));
    assert!(soul().contains(&souls::language_block(Some("en"))) && !soul().contains(souls::CUSTOM_STYLE_START));
    let file = std::fs::read_to_string(&source).unwrap();
    assert!(!file.contains("answer_style =") && file.contains("answer_style_custom = "), "{file}");

    // at start: a soul out of step with the setting is brought to it (and left alone after)
    let mut kept = app.app.state.config().agents["wellness"].clone();
    kept.answer_style = Some("balanced".into());
    app.app.state.config.put_agent(kept);
    render_souls(&app.app.state.config());
    let balanced = souls::for_language(souls::BALANCED_STYLE_RULE, Some("en"));
    assert!(soul().contains(&balanced) && !soul().contains(&souls::STYLE_RULE[..40]));
    assert_eq!(soul().matches("Answer first").count(), 1);
    let healed = soul();
    render_souls(&app.app.state.config());
    assert_eq!(soul(), healed);

    // « Sois plus détaillé »: a card, applied on the tap only
    let c = app.app.state.config();
    let agent = c.agents["wellness"].clone();
    let tools = bipbridge::guide::tools(&c, &agent);
    let style_tool = tools.iter().find(|t| t["name"] == bipbridge::guide::PROPOSE_PROFILE).expect("propose_profile");
    assert_eq!(style_tool["inputSchema"]["required"], json!(["answer_style"]));
    let args = |s: &str| json!({"answer_style": s}).as_object().unwrap().clone();
    let same = bipbridge::guide::call(&c, &agent, bipbridge::guide::PROPOSE_PROFILE, &args("balanced")).unwrap();
    assert_eq!(same["isError"], true, "already its style");
    let card = bipbridge::guide::call(&c, &agent, bipbridge::guide::PROPOSE_PROFILE, &args("detailed")).unwrap();
    assert_eq!(card["isError"], false, "{card:?}");
    assert!(soul().contains(&balanced), "nothing before the tap");
    let view = app.get("/v1/guide", &h).await.json();
    let proposal = view["proposals"].as_array().unwrap().iter().find(|p| p["type"] == "style").unwrap().clone();
    assert_eq!((&proposal["answer_style"], &proposal["agent"]), (&json!("detailed"), &json!("wellness")));
    let id = proposal["id"].as_str().unwrap();
    let done = app.request("POST", &format!("/v1/guide/proposals/{id}/accept"), &h, None).await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert_eq!(done.json()["type"], "style");
    assert_eq!(done.json()["answer_style"]["style"], "detailed");
    let detailed = souls::for_language(souls::DETAILED_STYLE_RULE, Some("en"));
    assert!(soul().contains(&detailed) && !soul().contains(&balanced));
    assert_eq!(app.app.state.config().agents["wellness"].answer_style.as_deref(), Some("detailed"));
}

/// The place's agents at most (Alex, 2026-10-30, « sans le dire »): 20 on a place of the offer unless its bridge.toml
/// says otherwise, none on a self-install; only new agents are refused, nothing is told before.
#[test]
fn the_place_limit_is_twenty_on_the_offer_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    assert_eq!(config.place_agents_max, None);
    assert_eq!(agents_admin::agents_max_on(&config, true), Some(agents_admin::OFFER_AGENTS_MAX));
    assert_eq!(agents_admin::OFFER_AGENTS_MAX, 20);
    assert_eq!(agents_admin::agents_max_on(&config, false), None); // a self-install: no limit
    assert!(agents_admin::room_for_on(&config, 1000, false));
    config.place_agents_max = Some(0); // written as 0: none, even on the offer
    assert_eq!(agents_admin::agents_max_on(&config, true), None);
    config.place_agents_max = Some(3);
    assert_eq!(
        (agents_admin::agents_max_on(&config, true), agents_admin::agents_max_on(&config, false)),
        (Some(3), Some(3))
    );
    // every agent the place runs counts (here: wellness)
    assert_eq!(agents_admin::agents_count(&config), 1);
    assert!(agents_admin::room_for_on(&config, 2, true) && !agents_admin::room_for_on(&config, 3, true));
    // at 20 on the offer: the 21st is refused
    config.place_agents_max = None;
    for n in 0..19 {
        let name = format!("a{n}");
        config.agents.insert(name.clone(), bipbridge::config::AgentConfig { name, ..Default::default() });
    }
    assert!(!agents_admin::room_for_on(&config, 1, true) && agents_admin::room_for_on(&config, 1, false));
}

fn capped(config: &SharedConfig, most: usize) {
    config.update(|c| c.place_agents_max = Some(most));
}

#[tokio::test]
async fn a_new_agent_past_the_limit_is_refused_and_nothing_is_made() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let (config, path) = managed_config(dir.path(), &hub);
    let (run, commands) = recorder();
    let http = reqwest::Client::new();
    let had = config.get().agents.len();
    capped(&config, had + 1);
    let body = new_agent(json!({"name": "Coach", "kind": "wellness"}));
    create_agent(&config, &body, &http, &run).await.unwrap();
    commands.lock().unwrap().clear();
    let err =
        create_agent(&config, &new_agent(json!({"name": "Chef", "kind": "home"})), &http, &run).await.unwrap_err();
    assert!(agents_admin::too_many(&err), "{err:#}");
    assert!(commands.lock().unwrap().is_empty(), "no profile made");
    assert_eq!(config.get().agents.len(), had + 1);
    assert!(!profiles(dir.path()).join("chef").exists() && !std::fs::read_to_string(&path).unwrap().contains("chef"));
    // a limit lowered below the agents there: none removed, new ones still refused
    capped(&config, 1);
    assert_eq!(config.get().agents.len(), had + 1);
    assert!(agents_admin::too_many(&create_agent(&config, &body, &http, &run).await.unwrap_err()));
    // a profile made on the server and claimed: an agent too
    std::fs::create_dir_all(profiles(dir.path()).join("jardin")).unwrap();
    std::fs::write(profiles(dir.path()).join("jardin/SOUL.md"), "Tu es Jardin.").unwrap();
    assert!(agents_admin::too_many(&claim_profile(&config, "jardin", None, &http, &run).await.unwrap_err()));
    // no limit (0): made again
    capped(&config, 0);
    create_agent(&config, &new_agent(json!({"name": "Chef", "kind": "home"})), &http, &run).await.unwrap();
}

/// Each way an agent is made answers the same plain refusal (409, a code, no number); the model's tools refuse
/// before any card.
#[tokio::test]
async fn every_way_to_make_an_agent_refuses_past_the_limit() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    let mut wellness = config.agents["wellness"].clone();
    wellness.hermes_url = format!("{hub}/p/wellness");
    wellness.host_home = Some(dir.path().to_string_lossy().into_owned());
    config.agents.insert("wellness".into(), wellness);
    config.place_agents_max = Some(1); // wellness is there: full
    let app = TestApp::new(config);
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let refused = json!({"detail": {"code": agents_admin::TOO_MANY_AGENTS}});
    std::fs::create_dir_all(profiles(dir.path()).join("jardin")).unwrap();
    std::fs::write(profiles(dir.path()).join("jardin/SOUL.md"), "Tu es Jardin.").unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let in_ten_days = now + 10.0 * 86400.0;
    let routes: [(&str, Value); 5] = [
        ("/v1/agents", json!({"name": "Chef", "kind": "home"})),
        ("/v1/agents/claim", json!({"id": "jardin"})),
        ("/v1/project-agents", json!({"name": "Voyage", "summary": "Le voyage à Rome", "ends": in_ten_days})),
        ("/v1/family-agent", json!({"name": "Famille"})),
        ("/v1/assistant-import/apply", json!({"agent": "", "name": "Grok", "soul": "Tu aides.", "source": "Grok"})),
    ];
    for (path, body) in routes {
        let got = app.send_json("POST", path, &h, &body).await;
        assert_eq!((got.status.as_u16(), got.json()), (409, refused.clone()), "{path}: {}", got.text());
    }
    assert_eq!(app.app.state.config().agents.len(), 1);

    // the model's tools: an error for it, and no card
    let c = app.app.state.config();
    let agent = c.agents["wellness"].clone();
    bipbridge::guide::change(&c, |s| s.guide = Some("wellness".into())).unwrap();
    let args = |v: Value| v.as_object().unwrap().clone();
    let member = |name: &str| {
        json!({"name": name, "kind": "work", "role": "Suit les ventes", "brief": "Le plan vise 200 abonnés.",
               "actions": ["Lister les prospects", "Préparer un mail"]})
    };
    let team = json!({"subject": "Plan", "agents": [member("Ventes"), member("Compta")]});
    let coach = json!({"kind": "wellness", "name": "Coach", "role": "Suit mes séances"});
    let project = json!({"name": "Voyage", "summary": "Rome en mai"});
    for (tool, given) in [
        (bipbridge::guide::PROPOSE_AGENT, coach.clone()),
        (bipbridge::guide_team::PROPOSE_TEAM, team.clone()),
        (bipbridge::guide::CREATE_PROJECT, project.clone()),
    ] {
        let result = bipbridge::guide::call(&c, &agent, tool, &args(given)).unwrap();
        assert_eq!(result["isError"], true, "{tool}");
        assert_eq!(result["content"][0]["text"], agents_admin::TOO_MANY_AGENTS_TOOL, "{tool}");
    }
    assert!(bipbridge::guide::load(&c).proposals.is_empty(), "no card past the limit");

    // cards made while there was room, tapped once the place is full: refused, the cards kept
    app.app.state.config.update(|c| c.place_agents_max = Some(3));
    let c = app.app.state.config();
    for (tool, given) in [
        (bipbridge::guide::PROPOSE_AGENT, coach),
        (bipbridge::guide_team::PROPOSE_TEAM, team),
        (bipbridge::guide::CREATE_PROJECT, project),
    ] {
        let result = bipbridge::guide::call(&c, &agent, tool, &args(given)).unwrap();
        assert_eq!(result["isError"], false, "{tool}: {result:?}");
    }
    app.app.state.config.update(|c| c.place_agents_max = Some(1));
    let cards = bipbridge::guide::load(&app.app.state.config()).proposals;
    assert_eq!(cards.len(), 3);
    for card in &cards {
        let id = card["id"].as_str().unwrap();
        let got = app.request("POST", &format!("/v1/guide/proposals/{id}/accept"), &h, None).await;
        assert_eq!((got.status.as_u16(), got.json()), (409, refused.clone()), "{}: {}", card["type"], got.text());
    }
    assert_eq!(bipbridge::guide::load(&app.app.state.config()).proposals.len(), 3);
    assert_eq!(app.app.state.config().agents.len(), 1);
}

/// A hub's gateway that serves a new profile only `pickup` after its first poll (the real one picks new profiles up
/// within 30 s).
async fn slow_gateway(pickup: std::time::Duration) -> String {
    let seen: Arc<Mutex<BTreeMap<String, std::time::Instant>>> = Arc::default();
    common::spawn_fake(Router::new().fallback(any(move |request: Request| {
        let seen = seen.clone();
        async move {
            let path = request.uri().path().to_string();
            let profile = path.split('/').nth(2).unwrap_or("").to_string();
            let first = *seen.lock().unwrap().entry(profile).or_insert_with(std::time::Instant::now);
            if first.elapsed() < pickup {
                return (axum::http::StatusCode::NOT_FOUND, axum::Json(json!({})));
            }
            if path.ends_with("/api/sessions") {
                return (axum::http::StatusCode::CREATED, axum::Json(json!({"id": "api_1", "title": "Bot Chat"})));
            }
            (axum::http::StatusCode::OK, axum::Json(json!({"runs": true})))
        }
    })))
    .await
}

static SLOW_RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A `run` whose every `hermes` command takes `command` (the CLI's start-up).
fn slow_run(command: std::time::Duration) -> Run {
    Arc::new(move |_args: Vec<String>, _env: BTreeMap<String, String>| {
        SLOW_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(async move {
            tokio::time::sleep(command).await;
            Ok(String::new())
        })
    })
}

/// Each made agent's preparation over (agent_prepare.rs; on a place without spares, as here, there is none left).
async fn ready_all(made: &[anyhow::Result<bipbridge::config::AgentConfig>]) {
    for agent in made.iter().flatten() {
        bipbridge::agent_prepare::ready(&agent.name).await.unwrap();
    }
}

#[tokio::test]
async fn a_team_is_made_as_one_batch() {
    // 2026-10-30: a 6-agent team made one agent after the other took minutes, past the app's wait. Scaled down: the
    // gateway serves a profile 1.2 s after its first poll (up to 30 s for real), each `hermes` command takes 40 ms.
    use std::time::{Duration, Instant};
    // MAKING tracks profile IDs across the whole process. Keep this slow batch separate from the claim tests:
    // creating "jardin" here would hide their waiting profile even though each test has its own Hermes home.
    let team: Vec<NewAgent> = ["Courses", "Jardin", "Budget", "Sport", "Voyages", "Devoirs"]
        .iter()
        .map(|n| new_agent(json!({"name": format!("Batch {n}"), "kind": "daily", "lang": "en"})))
        .collect();
    let http = reqwest::Client::new();
    let (pickup, command) = (Duration::from_millis(1200), Duration::from_millis(40));

    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), &slow_gateway(pickup).await);
    let started = Instant::now();
    for body in &team[..3] {
        create_agent(&config, body, &http, &slow_run(command)).await.unwrap();
    }
    let three_one_by_one = started.elapsed();
    for body in &team[3..] {
        create_agent(&config, body, &http, &slow_run(command)).await.unwrap();
    }
    let one_by_one = started.elapsed();

    let dir = tempfile::tempdir().unwrap();
    let (config, path) = managed_config(dir.path(), &slow_gateway(pickup).await);
    let started = Instant::now();
    let made = agents_admin::create_agents(&config, &team[..3], &http, &slow_run(command)).await;
    ready_all(&made).await;
    let three_batch = started.elapsed();
    assert!(made.iter().all(Result::is_ok));
    let made = agents_admin::create_agents(&config, &team[3..], &http, &slow_run(command)).await;
    ready_all(&made).await;
    assert!(made.iter().all(Result::is_ok));
    let dir6 = tempfile::tempdir().unwrap();
    let (config6, path6) = managed_config(dir6.path(), &slow_gateway(pickup).await);
    let started6 = Instant::now();
    let made6 = agents_admin::create_agents(&config6, &team, &http, &slow_run(command)).await;
    ready_all(&made6).await;
    let batch = started6.elapsed();
    eprintln!(
        "team timing: 3 agents one by one {three_one_by_one:?}, as one batch {three_batch:?}; \
         6 agents one by one {one_by_one:?}, as one batch {batch:?}; {} commands in all",
        SLOW_RUNS.load(std::sync::atomic::Ordering::Relaxed)
    );
    let names: Vec<String> = made6.into_iter().map(|r| r.unwrap().name).collect();
    assert_eq!(
        names,
        ["batch-courses", "batch-jardin", "batch-budget", "batch-sport", "batch-voyages", "batch-devoirs"]
    );
    let kept = reread(&path6);
    assert!(names.iter().all(|n| kept.agent(Some(n)).is_some()), "all six in the bridge's config");
    assert!(reread(&path).agent(Some("batch-devoirs")).is_some());
    assert!(one_by_one >= pickup * 6);
    assert!(batch * 3 < one_by_one * 2, "the gateway's pick-ups waited for side by side: {batch:?}");
    // the same name twice in one batch: two distinct profiles
    let twice = ["daily", "home"].map(|kind| new_agent(json!({"name": "Batch Léo", "kind": kind})));
    let made = agents_admin::create_agents(&config6, &twice, &http, &slow_run(Duration::ZERO)).await;
    let ids: Vec<String> = made.iter().map(|r| r.as_ref().map(|a| a.name.clone()).unwrap_or_default()).collect();
    assert!(!ids[0].is_empty() && ids[0] != ids[1], "{ids:?}");
}

#[test]
fn automatic_thinking_is_everyones_default_and_a_choice_back() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("config.yaml");
    let shown = || agents_admin::shown_thinking(&c, &agent);
    let auto = || agents_admin::auto_thinking(&c, &agent);
    // a model the bridge can't set: no choice at all, « auto » refused like a level
    std::fs::write(&path, "model:\n  provider: openrouter\n  default: x\n").unwrap();
    assert_eq!(shown(), None);
    let refused = agents_admin::choose_thinking(&c, &agent, "auto").unwrap_err();
    assert!(refused.downcast_ref::<agents_admin::LookupError>().is_some());
    // a custom server, nothing chosen: « auto » (over Hermes' template « medium » too)
    let custom =
        "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu:8888/v1\nagent:\n  max_turns: 60\n";
    std::fs::write(&path, format!("{custom}  reasoning_effort: medium\n")).unwrap();
    assert_eq!(shown().as_deref(), Some("auto"));
    assert_eq!(read_thinking(&c, &agent).as_deref(), Some("medium"));
    // a level chosen, then « Automatique »: the record forgotten, the default written, decided turn by turn again
    for level in ["none", "high", "xhigh", "low"] {
        agents_admin::choose_thinking(&c, &agent, level).unwrap();
        assert_eq!(shown().as_deref(), Some(level));
        assert_eq!(auto(), None);
        assert_eq!(agents_admin::choose_thinking(&c, &agent, "auto").unwrap(), "auto");
        assert_eq!(agents_admin::chosen_thinking(&folder), None);
        assert_eq!(shown().as_deref(), Some("auto"));
        assert_eq!(auto(), Some(agents_admin::AutoThinking { floor: false, glm: false }));
        let data = load(&path);
        assert_eq!(data["agent"]["reasoning_effort"], "medium");
        assert!(data.get("providers").is_none(), "{level}: the thinking entry stayed after « auto »");
    }
    // « xhigh » written by a bridge before the record (the person's): shown as such until « Automatique »
    std::fs::write(&path, format!("{custom}  reasoning_effort: xhigh\n")).unwrap();
    assert_eq!(shown().as_deref(), Some("xhigh"));
    agents_admin::choose_thinking(&c, &agent, "auto").unwrap();
    assert_eq!(shown().as_deref(), Some("auto"));
    // GLM through EUrouter: back to its floor « low », still automatic outside navigation (turn_thinking.rs)
    std::fs::write(&path, GLM_EU).unwrap();
    assert_eq!(shown().as_deref(), Some("auto"));
    agents_admin::choose_thinking(&c, &agent, "medium").unwrap();
    assert_eq!(shown().as_deref(), Some("medium"));
    agents_admin::choose_thinking(&c, &agent, "auto").unwrap();
    assert_eq!(load(&path)["agent"]["reasoning_effort"], "low");
    assert_eq!(auto(), Some(agents_admin::AutoThinking { floor: true, glm: true }));
    bipbridge::profile_files::reconcile_all(&c);
    assert_eq!(shown().as_deref(), Some("auto"));
    // set up by hand: its level is its administrator's, never automatic
    let mut by_hand = agent.clone();
    by_hand.host_home = Some(dir.path().join("home").display().to_string());
    assert!(agents_admin::choose_thinking(&c, &by_hand, "auto").is_err());
}

#[tokio::test]
async fn red_review_c_put_access_limited_on_empty_phone_tool_applies_agents() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = "http://127.0.0.1:9".into();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    std::fs::create_dir_all(dir.path().join(".hermes")).unwrap();
    std::fs::write(dir.path().join(".hermes/config.yaml"), "model:\n  provider: lmstudio\n").unwrap();
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    // Calendar starts with no agents (empty / not yet in connected())
    let resp = app
        .send_json("PUT", "/v1/tools/calendar/access", &h, &json!({"for": "limited", "agents": ["wellness"]}))
        .await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    let tools = resp.json()["tools"].as_array().cloned().unwrap_or_default();
    let cal = tools.iter().find(|t| t["tool"] == "calendar");
    assert_eq!(
        cal.and_then(|c| c.get("agents")),
        Some(&json!(["wellness"])),
        "PUT /v1/tools/calendar/access on empty phone tool dropped agents silently: {}",
        resp.text()
    );
}

#[tokio::test]
async fn red_review_n_delete_accord_normalizes_agent_name() {
    let dir = tempfile::tempdir().unwrap();
    let config = common::config(dir.path(), &Urls::default());
    bipbridge::approval_level::grant_always(&config, "wellness", "mail_move").unwrap();
    let app = TestApp::new(config);
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let resp = app.request("DELETE", "/v1/accords/always/Wellness/mail_move", &h, None).await;
    assert_eq!(resp.status, 200, "capitalized agent id not normalized: {}", resp.text());
    assert_eq!(resp.json()["items"], json!([]));
}

#[tokio::test]
/// « Isoler », one switch (Alex 30/11): the migration from 1.1, then taking an agent on OpenAI out and back in.
async fn isoler_toggle_and_migration() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    config.outlook = bipbridge::outlook::Settings { enabled: true };
    for name in ["wellness", "gpt", "full"] {
        let mut agent = config.agents["wellness"].clone();
        agent.name = name.into();
        agent.display_name = name.into();
        agent.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), agent);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        let model = if name == "wellness" {
            "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"
        } else {
            "model:\n  provider: openai-codex\n  default: gpt-6.1\n"
        };
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    // Pre-existing 1.1 state before migration:
    // - "full" had EVERYTHING explicitly turned back on (shared memory, Carnet, links, Outlook)
    // - "gpt" had only shared memory + Carnet turned on, NOT links (isolated) -> partial, must migrate OFF!
    let data = std::path::PathBuf::from(config.data_dir());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("agent_shared_memory.json"),
        json!({
            "off": [],
            "outside": {
                "full": {"provider": "openai-codex", "label": "OpenAI", "at": 1.0, "off": []},
                "gpt": {"provider": "openai-codex", "label": "OpenAI", "at": 1.0, "off": ["links"]}
            },
            "outlook_ok": {"full": "openai-codex"}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        data.join("agent-rules.json"),
        json!({"version": 2, "isolated": ["gpt"]}).to_string(),
    )
    .unwrap();
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    // 1. Settings exposure & migration result
    let full_s = app.get("/v1/agents/full/settings", &h).await.json();
    assert!(full_s.get("private_tools").is_none(), "« Outils privés » is gone: {full_s}");
    assert_eq!(
        full_s["isolation"]["on"],
        json!(false),
        "agent with everything explicitly turned back on must migrate out of isolation: {full_s}"
    );
    assert_eq!(full_s["isolation"]["outside"]["label"], json!("OpenAI"));
    let gpt_s = app.get("/v1/agents/gpt/settings", &h).await.json();
    assert_eq!(gpt_s["isolation"]["on"], json!(true), "partially open agent must migrate isolated (fail-closed): {gpt_s}");
    let own_s = app.get("/v1/agents/wellness/settings", &h).await.json();
    assert_eq!(own_s["isolation"], json!({"on": false, "outside": null, "locked": false}), "local-model agent not isolated: {own_s}");

    // 2. tool_access: "full" takes for_all tools, "gpt" does NOT
    let access = app.get("/v1/tools/access", &h).await.json();
    let for_all: Vec<&str> = access["for_all"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(for_all.contains(&"full") && !for_all.contains(&"gpt"), "for_all={for_all:?}");

    // 3. « Oui »: "gpt" taken out of isolation, treated like a normal own agent
    let on = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await;
    assert_eq!(on.status, 200, "{}", on.text());
    let gpt_after = app.get("/v1/agents/gpt/settings", &h).await.json();
    assert_eq!(gpt_after["isolation"]["on"], json!(false));
    assert_eq!(gpt_after["notebook"]["on"], json!(true));
    let for_all_after: Vec<String> = app
        .get("/v1/tools/access", &h)
        .await
        .json()["for_all"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(for_all_after.contains(&"gpt".to_string()), "gpt should take for-all tools out of isolation: {for_all_after:?}");

    // 4. "gpt" isolated again: all protections back on
    let off = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": true})).await;
    assert_eq!(off.status, 200, "{}", off.text());
    let gpt_off = app.get("/v1/agents/gpt/settings", &h).await.json();
    assert_eq!(gpt_off["isolation"]["on"], json!(true));
    assert_eq!(gpt_off["notebook"]["on"], json!(false));

    // 5. On cloud (`config.cloud == true`), an outside model never leaves isolation (409 outside_model); the old
    //    route is gone
    let mut cloud_cfg = config.clone();
    cloud_cfg.cloud = true;
    let cloud_app = TestApp::new(cloud_cfg);
    assert_eq!(cloud_app.get("/v1/agents/gpt/settings", &h).await.json()["isolation"]["on"], json!(true));
    let refused = cloud_app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await;
    assert_eq!(refused.status, 409, "{}", refused.text());
    assert!(refused.text().contains("outside_model"), "{}", refused.text());
    assert_eq!(app.send_json("PUT", "/v1/agents/gpt/private-tools", &h, &json!({"on": true})).await.status, 404);
}

#[tokio::test]
async fn red_confirm_p5_cloud_and_off_private_tools_not_bypassed_by_outlook_ok_or_isolated() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    config.outlook = bipbridge::outlook::Settings { enabled: true };
    let mut agent = config.agents["wellness"].clone();
    agent.name = "gpt".into();
    agent.display_name = "gpt".into();
    agent.hermes_url = format!("{hub}/p/gpt");
    config.agents.insert("gpt".into(), agent.clone());
    let folder = profiles(dir.path()).join("gpt");
    std::fs::create_dir_all(folder.join("memories")).unwrap();
    hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
    std::fs::write(folder.join("config.yaml"), "model:\n  provider: openai-codex\n  default: gpt-6.1\n").unwrap();
    bipbridge::agent_shared_memory::guard_full_at(&config, &agent, 1.0);
    let link = bipbridge::drives::Link {
        state: "connected".into(),
        agents: vec!["wellness".into()],
        tokens: bipbridge::connections::Tokens { scope: Some(bipbridge::outlook::SCOPES.into()), ..Default::default() },
        ..Default::default()
    };
    let stored = bipbridge::connections::Stored {
        outlook: Some(bipbridge::outlook::Account { link, parts: Default::default(), id: 1 }),
        ..Default::default()
    };
    bipbridge::connections::store_of(&config).write(&stored).unwrap();

    let mut cloud_cfg = config.clone();
    cloud_cfg.cloud = true;
    let cloud_app = TestApp::new(cloud_cfg.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let resp = cloud_app
        .send_json("PUT", "/v1/tools/outlook:1/access", &h, &json!({"for": "limited", "agents": ["gpt"]}))
        .await;
    assert!(
        !bipbridge::outlook::mail_for(&cloud_cfg, "gpt"),
        "cloud outside-model agent got Outlook via PUT /v1/tools/outlook:1/access (status={}): outlook_allowed={}",
        resp.status,
        bipbridge::agent_shared_memory::outlook_allowed(&cloud_cfg, &agent)
    );
}

#[tokio::test]
async fn p5_cloud_and_self_hosted_off_refuse_all_legacy_reopen_routes() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    config.outlook = bipbridge::outlook::Settings { enabled: true };
    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: openai-codex\n  default: gpt-6.1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let gpt = config.agents["gpt"].clone();
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 1.0);
    let link = bipbridge::drives::Link {
        state: "connected".into(),
        agents: vec!["wellness".into()],
        tokens: bipbridge::connections::Tokens { scope: Some(bipbridge::outlook::SCOPES.into()), ..Default::default() },
        ..Default::default()
    };
    let stored = bipbridge::connections::Stored {
        outlook: Some(bipbridge::outlook::Account { link, parts: Default::default(), id: 1 }),
        ..Default::default()
    };
    bipbridge::connections::store_of(&config).write(&stored).unwrap();
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    // 1. Cloud: every route refuses to open Outlook or other private tools for an outside-model agent.
    let mut cloud_cfg = config.clone();
    cloud_cfg.cloud = true;
    let cloud_app = TestApp::new(cloud_cfg.clone());
    assert_eq!(
        cloud_app.send_json("PUT", "/v1/tools/outlook:1/access", &h, &json!({"for": "limited", "agents": ["gpt"]})).await.status,
        409
    );
    assert_eq!(cloud_app.send_json("PUT", "/v1/outlook/agents", &h, &json!({"agents": ["gpt"]})).await.status, 409);
    assert_eq!(cloud_app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await.status, 409);
    assert_eq!(cloud_app.send_json("PATCH", "/v1/agents/gpt/settings", &h, &json!({"notebook": true})).await.status, 400);
    assert_eq!(cloud_app.send_json("PATCH", "/v1/agents/gpt/settings", &h, &json!({"health": true})).await.status, 400);
    assert!(!bipbridge::outlook::mail_for(&cloud_cfg, "gpt"));

    // 2. Self-hosted, isolated by default: every legacy reopen route refuses; isolating again still works;
    //    local/EU-model agent ("wellness") is completely unaffected.
    let app = TestApp::new(config.clone());
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": true})).await.status, 200);
    assert_eq!(app.send_json("PATCH", "/v1/agents/gpt/settings", &h, &json!({"notebook": true})).await.status, 400);
    assert_eq!(app.send_json("PATCH", "/v1/agents/gpt/settings", &h, &json!({"health": true})).await.status, 400);
    assert_eq!(app.send_json("PATCH", "/v1/agents/gpt/settings", &h, &json!({"health": false})).await.status, 200);
    assert_eq!(app.send_json("PUT", "/v1/outlook/agents", &h, &json!({"agents": ["gpt"]})).await.status, 409);
    assert_eq!(app.send_json("PUT", "/v1/outlook/agents", &h, &json!({"agents": ["wellness"]})).await.status, 200);
    assert_eq!(
        app.send_json("PUT", "/v1/tools/outlook:1/access", &h, &json!({"for": "limited", "agents": ["gpt"]})).await.status,
        409
    );
    assert_eq!(
        app.send_json("PUT", "/v1/tools/outlook:1/access", &h, &json!({"for": "limited", "agents": ["wellness"]})).await.status,
        200
    );
    assert!(!bipbridge::outlook::mail_for(&config, "gpt") && !bipbridge::notebook::enabled(&config, "gpt"));

    // Local/EU agent ("wellness") is unaffected on every route.
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "wellness", "on": true})).await.status, 200);
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "wellness", "on": false})).await.status, 200);
    assert_eq!(app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &json!({"health": true})).await.status, 200);
    assert_eq!(app.send_json("PATCH", "/v1/agents/wellness/settings", &h, &json!({"health": false})).await.status, 200);

    // 3. Once the person takes "gpt" out of isolation (« Oui ») on self-hosted, the routes work normally for it.
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await.status, 200);
    assert_eq!(app.send_json("PUT", "/v1/outlook/agents", &h, &json!({"agents": ["wellness", "gpt"]})).await.status, 200);
    assert!(bipbridge::outlook::mail_for(&config, "gpt"));
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": true})).await.status, 200);
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await.status, 200);
}

#[tokio::test]
/// Alex 30/11 (no more R0 exception): an agent set up by hand on a model outside or unknown is isolated by default, and
/// never trapped: « Isoler » is on its page, and the person's yes takes it out.
async fn red_review2_r0_by_hand_self_hosted_not_trapped_in_outside_model_dead_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    // Unmanaged/by-hand self-hosted place: no [hermes] bin/hub_url, home set with no config.yaml (Place::Unknown),
    // plus a host_home by-hand agent on OpenAI.
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    config.outlook = bipbridge::outlook::Settings { enabled: true };
    config.drives.clients.insert(
        "onedrive".into(),
        bipbridge::drives::ClientSettings {
            client_id: "ms-client".into(),
            redirect_uri: "bipagents://oauth/callback".into(),
            auth_url: Some("http://127.0.0.1:9/authorize".into()),
            token_url: Some("http://127.0.0.1:9/token".into()),
            api_url: Some("http://127.0.0.1:9/ms".into()),
            ..Default::default()
        },
    );
    let mut byhand = config.agents["wellness"].clone();
    byhand.name = "byhand".into();
    byhand.display_name = "byhand".into();
    let hand_home = dir.path().join("hand-hermes");
    let hand_profile = hand_home.join("profiles/byhand");
    std::fs::create_dir_all(&hand_profile).unwrap();
    std::fs::write(hand_profile.join("config.yaml"), "model:\n  provider: openai-codex\n  default: gpt-6.1\n").unwrap();
    byhand.host_home = Some(hand_home.to_string_lossy().into_owned());
    config.agents.insert("byhand".into(), byhand);

    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    // Both self-hosted by-hand agents are isolated by default: nothing private before the person's yes
    for agent in ["wellness", "byhand"] {
        // (its settings' `isolation`, read without its Hermes: none answers in this test)
        let shown = bipbridge::agent_shared_memory::view(&config, &config.agents[agent]);
        assert_eq!(shown.as_ref().map(|v| v["on"].clone()), Some(json!(true)), "{agent} isolated by default: {shown:?}");
        let refused = app.send_json("POST", "/v1/outlook/start", &h, &json!({"agents": [agent]})).await;
        assert_eq!(refused.status, 409, "{agent} isolated yet given Outlook: {}", refused.text());
    }
    let refused = app.send_json("PUT", "/v1/tools/calendar/access", &h, &json!({"for": "limited", "agents": ["byhand"]})).await;
    assert_eq!(refused.status, 409, "{}", refused.text());
    assert!(refused.text().contains("isolated"), "{}", refused.text());
    // « Oui »: taken out of isolation, knowingly (no dead end)
    for agent in ["wellness", "byhand"] {
        let out = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": agent, "on": false})).await;
        assert_eq!(out.status, 200, "{agent}: {}", out.text());
    }

    // Then explicitly starting Outlook or setting limited access for a self-hosted by-hand own agent works
    let start_unmanaged = app.send_json("POST", "/v1/outlook/start", &h, &json!({"agents": ["wellness"]})).await;
    let start_host_home = app.send_json("POST", "/v1/outlook/start", &h, &json!({"agents": ["byhand"]})).await;
    let limited_hand = app
        .send_json("PUT", "/v1/tools/calendar/access", &h, &json!({"for": "limited", "agents": ["byhand"]}))
        .await;
    assert_eq!(
        start_unmanaged.status, 200,
        "self-hosted unmanaged by-hand agent trapped in outside_model dead-end on /v1/outlook/start: {}",
        start_unmanaged.text()
    );
    assert_eq!(
        start_host_home.status, 200,
        "self-hosted host_home by-hand agent trapped in outside_model dead-end on /v1/outlook/start: {}",
        start_host_home.text()
    );
    assert_eq!(
        limited_hand.status, 200,
        "self-hosted host_home by-hand agent trapped in outside_model dead-end on /v1/tools/calendar/access: {}",
        limited_hand.text()
    );

    // Cloud remains strictly fail-closed and NEVER tells the user to toggle « Outils privés » (which doesn't exist on cloud).
    let mut cloud_cfg = config.clone();
    cloud_cfg.cloud = true;
    let cloud_app = TestApp::new(cloud_cfg);
    let cloud_refused = cloud_app.send_json("POST", "/v1/outlook/start", &h, &json!({"agents": ["byhand"]})).await;
    assert_eq!(cloud_refused.status, 409, "cloud must still reject outside model: {}", cloud_refused.text());
    assert!(
        !cloud_refused.text().contains("Outils privés"),
        "cloud refusal must not tell user to toggle non-existent Outils privés: {}",
        cloud_refused.text()
    );
}

#[tokio::test]
async fn red_review2_r1_unlinking_household_must_reisolate_outside_receiver() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: openai-codex\n  default: gpt-6.1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let gpt = config.agents["gpt"].clone();
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 1.0);
    let data = std::path::PathBuf::from(config.data_dir());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();

    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    // 1. Enable private_tools ON for gpt
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await.status, 200);
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &gpt));

    // 2. Make gpt a household_receiver (Way::In from lea) and enforce_ineligible_all (as rules_live does)
    bipbridge::rules::change(&config, |r| {
        let hh = r.households.entry("lea".into()).or_default();
        hh.incoming = bipbridge::rules::Rule::only(["gpt"]);
        hh.theirs = Some(bipbridge::rules::Theirs {
            incoming: bipbridge::rules::Rule::only(["gpt"]),
            ..Default::default()
        });
    })
    .unwrap();
    bipbridge::agent_shared_memory::enforce_ineligible_all(&app.app.state).await;
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &gpt));
    assert!(!bipbridge::rules::isolated(&config, "gpt"), "not isolated while household_receiver");

    // 3. Unlink household lea via DELETE /v1/family/lea -> gpt leaves household_receivers while still on OpenAI!
    assert_eq!(app.request("DELETE", "/v1/family/lea", &h, None).await.status, 204);
    // Even after the periodic guard runs, gpt must be re-isolated and barred from messaging/rooms!
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 10.0);

    let isolated = bipbridge::rules::isolated(&config, "gpt");
    let allows_out = bipbridge::rules::allows(&config, "gpt", "wellness");
    let allows_in = bipbridge::rules::allows(&config, "wellness", "gpt");
    let out_of_rooms = bipbridge::agent_shared_memory::out_of_rooms(&config, "gpt");
    assert!(
        isolated && !allows_out && !allows_in && out_of_rooms,
        "after DELETE /v1/family/lea, outside-model agent with private_tools=OFF permanently escaped isolation: isolated={isolated}, allows(gpt->wellness)={allows_out}, allows(wellness->gpt)={allows_in}, out_of_rooms={out_of_rooms}"
    );
}

#[tokio::test]
async fn red_review2_r2_limited_tools_must_strip_agent_when_private_tools_off() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: openai-codex\n  default: gpt-6.1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let gpt = config.agents["gpt"].clone();
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 1.0);
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    // 1. Enable private_tools ON for gpt, then limit phone calendar to ["wellness", "gpt"].
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await.status, 200);
    assert_eq!(
        app.send_json("PUT", "/v1/tools/calendar/access", &h, &json!({"for": "limited", "agents": ["wellness", "gpt"]})).await.status,
        200
    );
    assert!(bipbridge::calendar::enabled(&config, "gpt"));

    // 2. Switch « Outils privés » OFF: gpt must lose access to limited calendar too!
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": true})).await.status, 200);
    let listing = app.get("/v1/tools/access", &h).await.json();
    assert!(
        !bipbridge::calendar::enabled(&config, "gpt"),
        "switching private_tools OFF left outside-model agent `gpt` with access to limited `calendar`: listing={listing}"
    );
}

#[tokio::test]
async fn red_review2_r3_legacy_phone_agents_routes_bypass_outside_restricted_on_cloud_and_off() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = true;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    let mut agent = config.agents["wellness"].clone();
    agent.name = "gpt".into();
    agent.display_name = "gpt".into();
    agent.hermes_url = format!("{hub}/p/gpt");
    config.agents.insert("gpt".into(), agent.clone());
    let folder = profiles(dir.path()).join("gpt");
    std::fs::create_dir_all(folder.join("memories")).unwrap();
    hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
    std::fs::write(folder.join("config.yaml"), "model:\n  provider: openai-codex\n  default: gpt-6.1\n").unwrap();
    bipbridge::agent_shared_memory::guard_full_at(&config, &agent, 1.0);

    let cloud_app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    let r_cal = cloud_app.send_json("PUT", "/v1/calendar/agents", &h, &json!({"agents": ["gpt"]})).await;
    let r_con = cloud_app.send_json("PUT", "/v1/contacts/agents", &h, &json!({"agents": ["gpt"]})).await;
    let r_rem = cloud_app.send_json("PUT", "/v1/reminders/agents", &h, &json!({"agents": ["gpt"]})).await;
    assert!(
        r_cal.status != 200 && r_con.status != 200 && r_rem.status != 200
            && !bipbridge::calendar::enabled(&config, "gpt")
            && !bipbridge::contacts::enabled(&config, "gpt")
            && !bipbridge::reminders::allowed(&config, "gpt"),
        "cloud outside-model agent bypassed outside_restricted via legacy phone routes: cal={}({}), con={}({}), rem={}({})",
        r_cal.status,
        bipbridge::calendar::enabled(&config, "gpt"),
        r_con.status,
        bipbridge::contacts::enabled(&config, "gpt"),
        r_rem.status,
        bipbridge::reminders::allowed(&config, "gpt")
    );
}

#[tokio::test]
async fn red_review2_r3_other_legacy_connector_routes_and_tool_asks_reject_outside_restricted() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    config.hermes.isolated = true;
    config.hermes.python = vec!["/usr/bin/python3".into()];
    config.google_calendar.enabled = true;
    config.obsidian.enabled = true;
    config.obsidian.folder = Some(dir.path().join("vault").to_string_lossy().into_owned());
    std::fs::create_dir_all(dir.path().join("vault")).unwrap();
    config.drives.enabled = Some(true);
    config.drives.clients.insert(
        "onedrive".into(),
        bipbridge::drives::ClientSettings {
            client_id: "ms-client".into(),
            redirect_uri: "bipagents://oauth/callback".into(),
            auth_url: Some("http://127.0.0.1:9/authorize".into()),
            token_url: Some("http://127.0.0.1:9/token".into()),
            api_url: Some("http://127.0.0.1:9/ms".into()),
            ..Default::default()
        },
    );
    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: openai-codex\n  default: gpt-6.1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let gpt = config.agents["gpt"].clone();
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 1.0);

    // Pre-populate connected Google Calendar, OneDrive folder, Notion connection, and IMAP mailbox
    let mut stored = bipbridge::connections::Stored {
        google_calendar: Some(bipbridge::drives::Link {
            state: "connected".into(),
            agents: vec!["wellness".into()],
            ..Default::default()
        }),
        ..Default::default()
    };
    stored.drives.insert(
        "onedrive".into(),
        bipbridge::drives::Link {
            state: "connected".into(),
            folders: vec![bipbridge::drives::Folder {
                id: "D".into(),
                name: "Docs".into(),
                agents: vec!["wellness".into()],
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    stored.connections.insert(
        "notion".into(),
        bipbridge::connections::Connection {
            service: "notion".into(),
            state: "connected".into(),
            agents: vec!["wellness".into()],
            ..Default::default()
        },
    );
    bipbridge::connections::store_of(&config).write(&stored).unwrap();
    let mut acct = serde_json::Map::new();
    acct.insert("id".into(), json!("acc1"));
    acct.insert("provider".into(), json!("imap"));
    acct.insert("host".into(), json!("imap.example"));
    acct.insert("port".into(), json!(993));
    acct.insert("username".into(), json!("u@example"));
    acct.insert("password".into(), json!("pw"));
    acct.insert("label".into(), json!("Mail"));
    acct.insert("agents".into(), json!(["wellness"]));
    bipbridge::mailbox::of(&config).write(&[acct]).unwrap();

    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    let r_gcal = app.send_json("PUT", "/v1/google-calendar/agents", &h, &json!({"agents": ["gpt"]})).await;
    let r_obs = app.send_json("PUT", "/v1/obsidian/agents", &h, &json!({"agents": ["gpt"]})).await;
    let r_drv = app
        .send_json("PUT", "/v1/drives/onedrive/folders", &h, &json!({"folders": [{"id": "D", "agents": ["gpt"]}]}))
        .await;
    let r_mail = app.send_json("PATCH", "/v1/mail/accounts/acc1", &h, &json!({"agents": ["gpt"]})).await;
    let r_conn = app.send_json("PUT", "/v1/connections/notion/agents", &h, &json!({"agents": ["gpt"]})).await;
    let askable_ids: Vec<String> = bipbridge::tool_asks::askable(&config, &gpt).into_iter().map(|i| i.id).collect();
    let asks_phone = ["calendar", "contacts", "reminders"].iter().any(|t| askable_ids.iter().any(|id| id == t));

    assert!(
        r_gcal.status == 409
            && r_obs.status == 409
            && r_drv.status == 409
            && r_mail.status == 409
            && r_conn.status == 409
            && r_conn.text().contains("isolated")
            && !asks_phone,
        "legacy connector routes or tool_asks bypassed outside_restricted: gcal={}, obs={}, drv={}, mail={}, conn={}({}), askable={askable_ids:?}",
        r_gcal.status, r_obs.status, r_drv.status, r_mail.status, r_conn.status, r_conn.text()
    );
}

#[tokio::test]
async fn r1_shared_plus_receiver_then_unlink_and_unshare_reisolates() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: openai-codex\n  default: gpt-6.1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let gpt = config.agents["gpt"].clone();
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 1.0);
    let data = std::path::PathBuf::from(config.data_dir());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("households.json"),
        r#"{"households": {"lea": {"name": "Léa"}, "bob": {"name": "Bob"}}}"#,
    )
    .unwrap();
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await.status, 200);
    // Make gpt BOTH a household_receiver (lea) AND shared with bob
    bipbridge::rules::change(&config, |r| {
        let hh = r.households.entry("lea".into()).or_default();
        hh.incoming = bipbridge::rules::Rule::only(["gpt"]);
        hh.theirs = Some(bipbridge::rules::Theirs {
            incoming: bipbridge::rules::Rule::only(["gpt"]),
            ..Default::default()
        });
    })
    .unwrap();
    assert_eq!(
        app.send_json("PUT", "/v1/agents/gpt/shares", &h, &json!({"households": ["bob"], "confirmed": true})).await.status,
        200
    );
    assert!(!bipbridge::rules::isolated(&config, "gpt"), "not isolated while still a household_receiver");

    // Remove lea (gpt leaves household_receivers while still shared with bob) -> already re-isolated!
    assert_eq!(app.request("DELETE", "/v1/family/lea", &h, None).await.status, 204);
    assert!(bipbridge::rules::isolated(&config, "gpt"), "must re-isolate as soon as household_receiver ends");

    // Un-share bob via PUT /v1/agents/gpt/shares {"households": []} -> stays isolated and private_tools stays OFF!
    assert_eq!(
        app.send_json("PUT", "/v1/agents/gpt/shares", &h, &json!({"households": []})).await.status,
        200
    );
    assert!(bipbridge::rules::isolated(&config, "gpt"));
    assert!(!bipbridge::rules::allows(&config, "gpt", "wellness"));
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &gpt));
    assert!(bipbridge::agent_shared_memory::out_of_rooms(&config, "gpt"));
}

#[tokio::test]
async fn red_review3_f1_put_model_local_to_outside_must_sync_limited_and_all_tools() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    let link_secret = dir.path().join("link-secret");
    std::fs::write(&link_secret, "sec_test_f1").unwrap();
    config.link = bipbridge::link_wallet::Settings::from_table(&json!({
        "enabled": true,
        "client_id": "lnkcli_test",
        "client_secret_file": link_secret.to_string_lossy(),
        "publishable_key": "pk_test_123",
    }));
    config.connections.urls.insert("notion".into(), "http://127.0.0.1:9/mcp".into());
    config.connections.urls.insert("finary".into(), "http://127.0.0.1:9/mcp".into());
    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: custom\n  default: qwen3\n  base_url: http://127.0.0.1:11434/v1\n"),
        ("norm", "model:\n  provider: custom\n  default: qwen3\n  base_url: http://127.0.0.1:11434/v1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let data = PathBuf::from(config.data_dir());
    std::fs::create_dir_all(&data).unwrap();
    let link_store = bipbridge::connections::Store::new(&data.join("link"));
    let mut link_stored = bipbridge::connections::Stored::default();
    link_stored.connections.insert(
        "link".into(),
        bipbridge::connections::Connection {
            service: "link".into(),
            state: "connected".into(),
            agents: vec!["wellness".into(), "gpt".into(), "norm".into()],
            ..Default::default()
        },
    );
    link_store.write(&link_stored).unwrap();

    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    // `gpt` has its Carnet OFF; `norm` is a normal agent with Carnet ON & Health ON. (Neither is isolated: since
    // 30/11 an isolated agent has no private tool at all, so there would be nothing left to close.)
    bipbridge::notebook::set_enabled(&config, "gpt", false).unwrap();
    bipbridge::notebook::set_enabled(&config, "norm", true).unwrap();
    bipbridge::health::set_enabled(&config, "norm", true).unwrap();
    assert_eq!(
        app.send_json(
            "PUT",
            "/v1/tools/calendar/access",
            &h,
            &json!({"for": "limited", "agents": ["wellness", "gpt", "norm"]}),
        )
        .await
        .status,
        200
    );
    assert_eq!(
        app.send_json("PUT", "/v1/contacts/agents", &h, &json!({"agents": ["wellness", "gpt", "norm"]})).await.status,
        200
    );
    assert_eq!(app.send_json("PUT", "/v1/tools/contacts/access", &h, &json!({"for": "all"})).await.status, 200);
    assert!(bipbridge::calendar::enabled(&config, "gpt") && bipbridge::contacts::enabled(&config, "gpt"));
    assert!(bipbridge::calendar::enabled(&config, "norm") && bipbridge::contacts::enabled(&config, "norm"));
    assert!(bipbridge::link_wallet::offered(&config, &config.agents["gpt"]));
    assert!(bipbridge::link_wallet::offered(&config, &config.agents["norm"]));

    // Switch BOTH `gpt` (isolated, notebook off) and `norm` (normal, notebook+health on) local -> Ollama Cloud.
    for target in ["gpt", "norm"] {
        let switched = app
            .send_json("PUT", &format!("/v1/agents/{target}/model"), &h, &json!({"name": "gpt-oss:120b-cloud"}))
            .await;
        assert_eq!(switched.status, 200, "{target}: {}", switched.text());
        let agent = config.agents[target].clone();
        assert!(
            bipbridge::agent_shared_memory::isolated_now(&config, &agent),
            "{target} must now be blocked as outside (ollama-cloud)"
        );
        let cal_on = bipbridge::calendar::enabled(&config, target);
        let con_on = bipbridge::contacts::enabled(&config, target);
        let link_on = bipbridge::link_wallet::offered(&config, &agent);
        let nb_on = bipbridge::notebook::enabled(&config, target);
        let health_on = bipbridge::health::enabled(&config, target);
        assert!(
            !cal_on && !con_on && !link_on && !nb_on && !health_on,
            "PUT /v1/agents/{target}/model (local -> outside) left private tools open immediately: calendar={cal_on}, contacts={con_on}, link={link_on}, notebook={nb_on}, health={health_on}"
        );
    }
    assert!(bipbridge::rules::isolated(&config, "norm"), "norm must be isolated after switching to outside model");
    assert!(bipbridge::rules::isolated(&config, "gpt"), "gpt must be isolated after switching to outside model");
}

#[tokio::test]
async fn red_review3_f1_put_model_choice_local_to_outside_must_sync_tools_and_link() {
    let (hub, _) = fake_gateway().await;
    let fake_llm = common::spawn_fake(Router::new().fallback(any(|| async {
        (axum::http::StatusCode::OK, axum::Json(json!({"choices": [{"message": {"content": "ok"}}]})))
    })))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    let link_secret = dir.path().join("link-secret");
    std::fs::write(&link_secret, "sec_test_f1_mc").unwrap();
    config.link = bipbridge::link_wallet::Settings::from_table(&json!({
        "enabled": true,
        "client_id": "lnkcli_test",
        "client_secret_file": link_secret.to_string_lossy(),
        "publishable_key": "pk_test_123",
    }));
    config.connections.urls.insert("notion".into(), "http://127.0.0.1:9/mcp".into());
    config.connections.urls.insert("finary".into(), "http://127.0.0.1:9/mcp".into());
    // Hub's default model is Anthropic (outside), so `provider: "default"` (`back_to_default`) moves an agent
    // with a local custom override back to an outside model without any network call.
    std::fs::create_dir_all(dir.path().join(".hermes")).unwrap();
    std::fs::write(
        dir.path().join(".hermes/config.yaml"),
        "model:\n  provider: anthropic\n  default: claude-sonnet-4-6\n",
    )
    .unwrap();
    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: custom\n  default: qwen3\n  base_url: http://127.0.0.1:11434/v1\n"),
        ("norm", "model:\n  provider: custom\n  default: qwen3\n  base_url: http://127.0.0.1:11434/v1\n"),
        ("def_iso", "model:\n  provider: custom\n  default: qwen3\n  base_url: http://127.0.0.1:11434/v1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let data = PathBuf::from(config.data_dir());
    std::fs::create_dir_all(&data).unwrap();
    let link_store = bipbridge::connections::Store::new(&data.join("link"));
    let mut link_stored = bipbridge::connections::Stored::default();
    link_stored.connections.insert(
        "link".into(),
        bipbridge::connections::Connection {
            service: "link".into(),
            state: "connected".into(),
            agents: vec!["wellness".into(), "gpt".into(), "norm".into(), "def_iso".into()],
            ..Default::default()
        },
    );
    link_store.write(&link_stored).unwrap();

    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    bipbridge::notebook::set_enabled(&config, "gpt", false).unwrap();
    bipbridge::notebook::set_enabled(&config, "def_iso", false).unwrap();
    bipbridge::notebook::set_enabled(&config, "norm", true).unwrap();
    assert_eq!(
        app.send_json(
            "PUT",
            "/v1/tools/calendar/access",
            &h,
            &json!({"for": "limited", "agents": ["wellness", "gpt", "norm", "def_iso"]}),
        )
        .await
        .status,
        200
    );
    assert_eq!(
        app.send_json(
            "PUT",
            "/v1/contacts/agents",
            &h,
            &json!({"agents": ["wellness", "gpt", "norm", "def_iso"]}),
        )
        .await
        .status,
        200
    );
    assert_eq!(app.send_json("PUT", "/v1/tools/contacts/access", &h, &json!({"for": "all"})).await.status, 200);

    // 1. `use_model` path: local -> Ollama Cloud (`:cloud` tag on custom local endpoint)
    let custom_url = format!("{fake_llm}/v1");
    for target in ["gpt", "norm"] {
        let r = app
            .send_json(
                "PUT",
                &format!("/v1/agents/{target}/model-choice"),
                &h,
                &json!({"provider": "custom", "base_url": custom_url, "model": "gpt-oss:120b-cloud"}),
            )
            .await;
        assert_eq!(r.status, 200, "model-choice use_model {target}: {}", r.text());
        let agent = config.agents[target].clone();
        let cal_on = bipbridge::calendar::enabled(&config, target);
        let con_on = bipbridge::contacts::enabled(&config, target);
        let link_on = bipbridge::link_wallet::offered(&config, &agent);
        assert!(
            !cal_on && !con_on && !link_on,
            "PUT /v1/agents/{target}/model-choice (use_model local -> outside) left tools open: calendar={cal_on}, contacts={con_on}, link={link_on}"
        );
    }

    // 2. `back_to_default` path: local -> hub's outside Anthropic model on agent `def_iso` (Carnet off)
    let r_def = app
        .send_json("PUT", "/v1/agents/def_iso/model-choice", &h, &json!({"provider": "default"}))
        .await;
    assert_eq!(r_def.status, 200, "model-choice default: {}", r_def.text());
    let def_agent = config.agents["def_iso"].clone();
    let cal_on = bipbridge::calendar::enabled(&config, "def_iso");
    let con_on = bipbridge::contacts::enabled(&config, "def_iso");
    let link_on = bipbridge::link_wallet::offered(&config, &def_agent);
    assert!(
        !cal_on && !con_on && !link_on,
        "PUT /v1/agents/def_iso/model-choice (back_to_default -> outside) left tools open: calendar={cal_on}, contacts={con_on}, link={link_on}"
    );
}

#[tokio::test]
async fn red_review3_f2_connections_and_link_wallet_block_faces_others_and_revoke_link_when_off() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    config.hermes.isolated = true;
    config.hermes.python = vec!["/usr/bin/python3".into()];
    let link_secret = dir.path().join("link-secret");
    std::fs::write(&link_secret, "sec_test_123").unwrap();
    config.link = bipbridge::link_wallet::Settings::from_table(&json!({
        "enabled": true,
        "client_id": "lnkcli_test",
        "client_secret_file": link_secret.to_string_lossy(),
        "publishable_key": "pk_test_123",
    }));
    config.connections.urls.insert("notion".into(), "http://127.0.0.1:9/mcp".into());
    config.connections.urls.insert("finary".into(), "http://127.0.0.1:9/mcp".into());

    for (name, model) in [
        ("wellness", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("famille", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("projet", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("cuisine", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("recv", "model:\n  provider: custom\n  default: qwen\n  base_url: http://gpu/v1\n"),
        ("gpt", "model:\n  provider: openai-codex\n  default: gpt-6.1\n"),
    ] {
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        a.isolated = true;
        a.python = vec!["/usr/bin/python3".into()];
        a.hermes_home = Some(folder.to_string_lossy().into_owned());
        config.agents.insert(name.into(), a);
    }

    let data = PathBuf::from(config.data_dir());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("family-agent.json"), r#"{"agent": "famille"}"#).unwrap();
    std::fs::write(
        data.join("project-agents.json"),
        r#"{"projects": {"projet": {"name": "Lisbonne", "ends": 1.0e10, "archived": null}}}"#,
    )
    .unwrap();
    std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
    std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"cuisine": ["lea"]}}"#).unwrap();
    bipbridge::rules::change(&config, |r| {
        let hh = r.households.entry("lea".into()).or_default();
        hh.incoming = bipbridge::rules::Rule::only(["recv"]);
        hh.theirs = Some(bipbridge::rules::Theirs {
            incoming: bipbridge::rules::Rule::only(["recv"]),
            ..Default::default()
        });
    })
    .unwrap();

    // Pre-populate Notion, Finary, and Link connections (with a legacy restricted agent so removal is also verified).
    let mut stored = bipbridge::connections::Stored::default();
    for svc in ["notion", "finary"] {
        stored.connections.insert(
            svc.into(),
            bipbridge::connections::Connection {
                service: svc.into(),
                state: "connected".into(),
                agents: vec!["wellness".into(), "cuisine".into()],
                ..Default::default()
            },
        );
    }
    bipbridge::connections::store_of(&config).write(&stored).unwrap();

    let link_store = bipbridge::connections::Store::new(&data.join("link"));
    let mut link_stored = bipbridge::connections::Stored::default();
    link_stored.connections.insert(
        "link".into(),
        bipbridge::connections::Connection {
            service: "link".into(),
            state: "connected".into(),
            agents: vec!["wellness".into(), "cuisine".into()],
            ..Default::default()
        },
    );
    link_store.write(&link_stored).unwrap();

    let gpt = config.agents["gpt"].clone();
    let cuisine = config.agents["cuisine"].clone();
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 1.0);

    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];

    // (a) Notion and Finary must refuse family, project, shared, and household_receiver on BOTH /start and /agents,
    //     while still allowing removing restricted agents (`["wellness"]` and `[]`).
    for svc in ["notion", "finary"] {
        for bad in ["famille", "projet", "cuisine", "recv"] {
            let r_start = app
                .send_json("POST", &format!("/v1/connections/{svc}/start"), &h, &json!({"agents": [bad]}))
                .await;
            let r_agents = app
                .send_json("PUT", &format!("/v1/connections/{svc}/agents"), &h, &json!({"agents": [bad]}))
                .await;
            assert!(
                r_start.status == 400 && r_agents.status == 400,
                "{svc} must refuse faces_others agent `{bad}` with 400: start={} ({}), agents={} ({})",
                r_start.status,
                r_start.text(),
                r_agents.status,
                r_agents.text()
            );
        }
        assert_eq!(
            app.send_json("PUT", &format!("/v1/connections/{svc}/agents"), &h, &json!({"agents": ["wellness"]}))
                .await
                .status,
            200,
            "{svc} must still allow removing restricted agent"
        );
    }

    // (b) Link Agent Wallet must refuse family, project, shared, household_receiver, unknown, and outside_blocked on
    //     BOTH /start and /agents, and offered() must be false for faces_others even if pre-populated on disk.
    assert!(
        !bipbridge::link_wallet::offered(&config, &cuisine),
        "link_wallet::offered must be false for faces_others agent `cuisine` even if pre-populated in store"
    );
    for bad in ["famille", "projet", "cuisine", "recv"] {
        let r_start = app.send_json("POST", "/v1/connections/link/start", &h, &json!({"agents": [bad]})).await;
        let r_agents = app.send_json("PUT", "/v1/connections/link/agents", &h, &json!({"agents": [bad]})).await;
        assert!(
            r_start.status == 400 && r_agents.status == 400,
            "link must refuse faces_others agent `{bad}` with 400: start={} ({}), agents={} ({})",
            r_start.status,
            r_start.text(),
            r_agents.status,
            r_agents.text()
        );
    }
    assert_eq!(
        app.send_json("PUT", "/v1/connections/link/agents", &h, &json!({"agents": ["nobody"]})).await.status,
        404,
        "link/agents must reject unknown agent"
    );
    assert_eq!(
        app.send_json("PUT", "/v1/connections/link/agents", &h, &json!({"agents": ["gpt"]})).await.status,
        409,
        "link/agents must reject outside-restricted agent"
    );
    assert_eq!(
        app.send_json("PUT", "/v1/connections/link/agents", &h, &json!({"agents": ["wellness"]})).await.status,
        200,
        "link/agents must still allow removing restricted agent"
    );

    // (c) Link granted while private_tools=ON must be revoked immediately when private_tools switches OFF:
    //     offered()==false, GET /v1/link hides gpt, config.yaml drops bipagents_link, and MCP pay_with_link refuses.
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await.status, 200);
    assert_eq!(
        app.send_json("PUT", "/v1/connections/link/agents", &h, &json!({"agents": ["wellness", "gpt"]})).await.status,
        200
    );
    assert!(bipbridge::link_wallet::offered(&config, &gpt));
    assert_eq!(app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": true})).await.status, 200);
    let link_still_offered = bipbridge::link_wallet::offered(&config, &gpt);
    let link_status = app.get("/v1/link", &h).await.json();
    let listed_agents: Vec<String> = link_status["connection"]["agents"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let gpt_cfg = std::fs::read_to_string(profiles(dir.path()).join("gpt/config.yaml")).unwrap_or_default();
    // Save a known MCP token after `register` rotated tokens during `private-tools`, then call `pay_with_link` via MCP.
    let gpt_token = "agent-token-for-gpt-link-0123456789";
    let mut tokens = indexmap::IndexMap::new();
    tokens.insert("gpt".to_string(), bipbridge::agent_tools::digest(gpt_token));
    bipbridge::agent_tools::save_tokens(&config, &tokens).unwrap();
    let bearer = format!("Bearer {gpt_token}");
    let pay_http = app
        .send_json(
            "POST",
            bipbridge::link_wallet::PATH,
            &[("authorization", bearer.as_str()), ("accept", "application/json")],
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": bipbridge::link_wallet::PAY,
                    "arguments": {
                        "amount": "19.90",
                        "currency": "USD",
                        "merchant_name": "Shop",
                        "merchant_url": "https://shop.example/pay",
                        "items": "Book"
                    }
                }
            }),
        )
        .await;
    assert_eq!(pay_http.status, 200, "MCP pay_with_link status: {}", pay_http.text());
    let pay_resp = pay_http.json();
    let pay_text = pay_resp["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        !link_still_offered
            && !listed_agents.contains(&"gpt".to_string())
            && !gpt_cfg.contains(bipbridge::link_wallet::SERVER_NAME)
            && pay_text.contains("Link isn't connected for you"),
        "Link stayed active after private_tools OFF: offered={link_still_offered}, status_agents={listed_agents:?}, has_mcp_entry={}, pay_text={pay_text:?} (resp={pay_resp})",
        gpt_cfg.contains(bipbridge::link_wallet::SERVER_NAME)
    );
}

#[tokio::test]
async fn red_review3_f3_tool_asks_and_phone_allow_block_faces_others_private_tools() {
    let (hub, _) = fake_gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path(), &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = hub.clone();
    config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
    config.tool_asks.ask_in_conversation = true;
    let link_secret = dir.path().join("link-secret");
    std::fs::write(&link_secret, "sec_test_f3").unwrap();
    config.link = bipbridge::link_wallet::Settings::from_table(&json!({
        "enabled": true,
        "client_id": "lnkcli_test",
        "client_secret_file": link_secret.to_string_lossy(),
        "publishable_key": "pk_test_123",
    }));
    config.connections.urls.insert("notion".into(), "http://127.0.0.1:9/mcp".into());
    config.connections.urls.insert("finary".into(), "http://127.0.0.1:9/mcp".into());

    for (name, model) in [
        ("wellness", "model:\n  provider: lmstudio\n"),
        ("cuisine", "model:\n  provider: lmstudio\n"),
        ("recv", "model:\n  provider: lmstudio\n"),
        ("famille", "model:\n  provider: lmstudio\n"),
        ("projet", "model:\n  provider: lmstudio\n"),
        ("gpt", "model:\n  provider: openai-codex\n  default: gpt-6.1\n"),
    ] {
        let mut a = config.agents["wellness"].clone();
        a.name = name.into();
        a.display_name = name.into();
        a.hermes_url = format!("{hub}/p/{name}");
        config.agents.insert(name.into(), a);
        let folder = profiles(dir.path()).join(name);
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        hand_soul(&folder, souls::with_language("Tu es un agent.\n", Some("fr")));
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }
    let data = PathBuf::from(config.data_dir());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("family-agent.json"), r#"{"agent": "famille"}"#).unwrap();
    std::fs::write(
        data.join("project-agents.json"),
        r#"{"projects": {"projet": {"name": "Lisbonne", "ends": 1.0e10, "archived": null}}}"#,
    )
    .unwrap();
    std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
    std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"cuisine": ["lea"]}}"#).unwrap();
    bipbridge::rules::change(&config, |r| {
        let hh = r.households.entry("lea".into()).or_default();
        hh.incoming = bipbridge::rules::Rule::only(["recv"]);
        hh.theirs = Some(bipbridge::rules::Theirs {
            incoming: bipbridge::rules::Rule::only(["recv"]),
            ..Default::default()
        });
    })
    .unwrap();
    // Turn off notebook for cuisine/recv so notebook would be askable if not blocked.
    bipbridge::notebook::set_enabled(&config, "cuisine", false).unwrap();
    bipbridge::notebook::set_enabled(&config, "recv", false).unwrap();
    bipbridge::agent_shared_memory::guard_full_at(&config, &config.agents["gpt"], 1.0);

    let wellness = config.agents["wellness"].clone();
    let cuisine = config.agents["cuisine"].clone();
    let recv = config.agents["recv"].clone();
    let gpt = config.agents["gpt"].clone();

    // (a) `askable` must not expose any private personal tool to shared agent (`cuisine`) or household_receiver (`recv`)
    let forbidden_faces = [
        "calendar", "contacts", "reminders", "health", "notebook", "mail", "notion", "finary", "link",
        "whatsapp_import",
    ];
    for (label, agent) in [("cuisine", &cuisine), ("recv", &recv)] {
        let ids: Vec<String> = bipbridge::tool_asks::askable(&config, agent).into_iter().map(|i| i.id).collect();
        let leaked: Vec<&str> =
            forbidden_faces.iter().copied().filter(|t| ids.iter().any(|id| id == t)).collect();
        assert!(
            leaked.is_empty(),
            "tool_asks::askable exposed private tools to faces_others agent `{label}`: leaked={leaked:?} (all={ids:?})"
        );
        assert!(
            ids.contains(&"archives".to_string()),
            "non-private screen item `archives` should stay askable for `{label}`: {ids:?}"
        );
    }
    // Outside-restricted `gpt` must also not be offered private Account/Link items in askable.
    let gpt_ids: Vec<String> = bipbridge::tool_asks::askable(&config, &gpt).into_iter().map(|i| i.id).collect();
    for t in ["calendar", "contacts", "reminders", "health", "notebook", "mail", "notion", "finary", "link"] {
        assert!(!gpt_ids.iter().any(|id| id == t), "outside agent `gpt` offered `{t}` in askable: {gpt_ids:?}");
    }

    // (b) `also_for` from `wellness` must never offer `cuisine` or `recv` for private tools.
    for tool_id in ["calendar", "contacts", "reminders", "notebook", "mail", "notion", "finary"] {
        let item = bipbridge::tool_asks::item_of(&config, &wellness, tool_id).unwrap();
        let also: Vec<String> = bipbridge::tool_asks::also_for(&config, &wellness, &item)
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert!(
            !also.contains(&"cuisine".to_string()) && !also.contains(&"recv".to_string()),
            "tool_asks::also_for({tool_id}) offered faces_others agent: {also:?}"
        );
    }

    // (c) Answering a `wellness` ask that had `cuisine`/`recv` in `also` must NOT enable private tools for them.
    let app = TestApp::new(config.clone());
    let cal_item = bipbridge::tool_asks::item_of(&config, &wellness, "calendar").unwrap();
    let ask_cal = bipbridge::tool_asks::open(
        &config,
        "wellness",
        &cal_item,
        "Pour ton agenda",
        Some("s1"),
        None,
        None,
        vec!["cuisine".into(), "recv".into()],
    )
    .unwrap();
    let ans_cal = bipbridge::tool_asks::answer(
        &app.app.state,
        &ask_cal.id,
        &bipbridge::tool_asks::Answer { allow: true, also: vec!["cuisine".into(), "recv".into()], phone_ready: true },
        "app",
    )
    .await
    .unwrap();
    assert_eq!(ans_cal.agents, vec!["wellness".to_string()], "only wellness should be enabled");
    assert!(bipbridge::calendar::enabled(&config, "wellness"));
    assert!(!bipbridge::calendar::enabled(&config, "cuisine"));
    assert!(!bipbridge::calendar::enabled(&config, "recv"));

    // (d) Answering a pre-existing card opened directly for `cuisine` (calendar / health / notebook) must refuse.
    for tool_id in ["calendar", "health", "notebook"] {
        let item = bipbridge::tool_asks::item_of(&config, &cuisine, tool_id).unwrap();
        let ask = bipbridge::tool_asks::open(
            &config,
            "cuisine",
            &item,
            "Pour tester",
            Some(&format!("s_{tool_id}")),
            None,
            None,
            vec![],
        )
        .unwrap();
        let ans = bipbridge::tool_asks::answer(
            &app.app.state,
            &ask.id,
            &bipbridge::tool_asks::Answer { allow: true, also: vec![], phone_ready: true },
            "app",
        )
        .await;
        assert!(ans.is_err(), "tool_asks::answer must refuse `{tool_id}` for faces_others `cuisine`: {ans:?}");
        // Close the waiting card via `allow: false` so the next tool's card can be opened for `cuisine`.
        let _ = bipbridge::tool_asks::answer(
            &app.app.state,
            &ask.id,
            &bipbridge::tool_asks::Answer { allow: false, also: vec![], phone_ready: false },
            "app",
        )
        .await;
    }
    assert!(!bipbridge::calendar::enabled(&config, "cuisine"));
    assert!(!bipbridge::health::enabled(&config, "cuisine"));
    assert!(!bipbridge::notebook::enabled(&config, "cuisine"));

    // (e) Defense in depth: direct `calendar::allow`, `contacts::allow`, `reminders::allow` refuse faces_others and
    //     outside_restricted agents.
    for bad in ["cuisine", "recv", "famille", "projet", "gpt"] {
        assert!(
            bipbridge::calendar::allow(&config, &[bad.into()]).is_err()
                && !bipbridge::calendar::enabled(&config, bad),
            "calendar::allow must refuse `{bad}`"
        );
        assert!(
            bipbridge::contacts::allow(&config, &[bad.into()]).is_err()
                && !bipbridge::contacts::enabled(&config, bad),
            "contacts::allow must refuse `{bad}`"
        );
        assert!(
            bipbridge::reminders::allow(&config, &[bad.into()]).is_err()
                && !bipbridge::reminders::allowed(&config, bad),
            "reminders::allow must refuse `{bad}`"
        );
    }
}

#[test]
fn automatic_navigation_respects_the_model_floor_and_the_persons_choice() {
    use bipbridge::turn_thinking::{GLM_HIGH_NAVIGATION, turn_options};
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = managed_config(dir.path(), "http://127.0.0.1:8642");
    let agent = hub_agent(&config);
    let c = config.get();
    let folder = profiles(dir.path()).join(&agent.name);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("config.yaml");
    for model in ["glm-5.3-flash", "deepseek-v4.1-flash-1214"] {
        std::fs::write(&path, GLM_EU.replace("glm-5.3-flash", model)).unwrap();
        agents_admin::choose_thinking(&c, &agent, "auto").unwrap();
        let request = "Trouve-moi un bus Grenoble–Lyon demain";
        let floor = model.starts_with("glm");
        let trip = turn_options(&c, &agent, request, None).unwrap();
        assert_eq!(trip["reasoning"]["effort"], if floor && !GLM_HIGH_NAVIGATION { "low" } else { "high" });
        let chat = turn_options(&c, &agent, "Bonjour", None).unwrap();
        assert_eq!(chat["reasoning"]["effort"], "low");
        let phone = turn_options(&c, &agent, request, Some(false)).unwrap();
        assert_eq!(phone["reasoning"], chat["reasoning"]);
        assert!(phone.get("browser_reasoning").is_none());
        for level in ["low", "medium", "high"] {
            agents_admin::choose_thinking(&c, &agent, level).unwrap();
            assert!(turn_options(&c, &agent, request, None).is_none());
        }
    }
    // at home a conversation never thinks, whatever is asked (30/12)
    std::fs::write(&path, GLM_EU.replace("glm-5.3-flash", "dgx-spark").replace("https://api.eurouter.ai/api/v1", "http://sparks:8888/v1")).unwrap();
    agents_admin::choose_thinking(&c, &agent, "auto").unwrap();
    for request in ["Bonjour", "137/3 ?", "Compare ces trois plans et choisis"] {
        assert_eq!(turn_options(&c, &agent, request, None).unwrap()["reasoning"]["enabled"], false, "{request}");
    }
}
