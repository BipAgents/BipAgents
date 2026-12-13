//! Isolated lab process. Exercise the mounted handlers without starting a server.
use super::*;
use crate::{agent_runtime::state_db::StateDb, app::Services, config::Config};
use axum::http::Request;
use std::{fs, path::Path};
use tower::ServiceExt;

fn place(root: &Path) -> Config {
    assert!(lab::enabled());
    let mut config = Config::with_key("test");
    config.outbox.db_path = root.join("bridge.db").display().to_string();
    config.source_path = Some(root.join("bridge.toml").display().to_string());
    config.hermes.home = root.join("home").display().to_string();
    config.hermes.rust_agent = true;
    config.agents.insert("bip".into(), AgentConfig { name: "bip".into(), ..Default::default() });
    config
}

async fn get(state: &AppState, path: &str, status: u16) -> Value {
    let request = Request::get(path).body(Body::empty()).unwrap();
    let response = router().with_state(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status().as_u16(), status, "{path}");
    let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
#[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
async fn unmanaged_native_profiles_keep_the_ordinary_timeline() {
    for case in ["coexist", "existing", "project"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut config = place(root);
        match case {
            "coexist" => config.hermes.coexist_hermes = true,
            "existing" => fs::write(root.join("existing-hermes.json"), r#"{"preexisting":true}"#).unwrap(),
            _ => fs::write(root.join("project-agents.json"), r#"{"projects":{"bip":{}}}"#).unwrap(),
        }
        let agent = config.agent(Some("bip")).unwrap().clone();
        assert!(!lab::managed_profile(&config, &agent), "{case}");
        let (profile, _) = crate::agent_runtime::profile::resolve_profile_dir(&config, &agent);
        StateDb::open_for_agent(&profile, &config, &agent).unwrap();
        let state = AppState(Arc::new(Services::new(config).unwrap()));
        assert!(state.hermes.is_rust_agent(&agent), "{case}");
        let threads = threads_of(&state);
        let main = threads.create("bip", "main", None, Value::Null, false).await.unwrap();
        get(&state, &format!("/threads/{}/changes?agent=bip", main.id), 404).await;
        assert!(state.store.run("SELECT 1 FROM lab_windows", vec![]).await.unwrap().is_empty());
        assert!(!lab::private_main(&state, &agent), "{case}");
        // No editable hub here. Only the lab override would force the local DB.
        assert!(matches!(threads.source(&agent), Source::Api(..)), "{case}");
        let page = get(&state, &format!("/threads/{}/timeline?agent=bip", main.id), 200).await;
        assert_eq!(page["thread"]["id"], main.id);
        assert!(page.get("read_only").is_none() && page["thread"].get("read_only").is_none());
    }
}

#[tokio::test]
#[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
async fn rejected_main_alias_never_adopts_a_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = place(dir.path());
    config.hermes.coexist_hermes = true;
    let agent = config.agent(Some("bip")).unwrap();
    let (profile, _) = crate::agent_runtime::profile::resolve_profile_dir(&config, agent);
    StateDb::open_for_agent(&profile, &config, agent).unwrap();
    let state = AppState(Arc::new(Services::new(config).unwrap()));
    get(&state, "/threads/main/changes?agent=bip", 404).await;
    let request = Request::post("/threads/main/lab-delivery?agent=bip").body(Body::empty()).unwrap();
    let response = router().with_state(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), 404);
    assert!(state.store.run("SELECT 1 FROM threads", vec![]).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process without engine override"]
async fn private_cursor_never_overrides_current_scope() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = AppState(Arc::new(Services::new(place(root)).unwrap()));
    let threads = threads_of(&state);
    let agent = state.config().agent(Some("bip")).unwrap().clone();
    let main = threads.create("bip", "main", None, Value::Null, false).await.unwrap();
    let side = threads.create("bip", "side", None, Value::Null, false).await.unwrap();
    get(&state, &format!("/threads/{}/changes", side.id), 404).await;
    assert!(!lab::scope(&state, &agent, &Thread { hidden: true, ..main.clone() }));
    let path = format!("/threads/{}/changes", main.id);
    let (profile, _) = crate::agent_runtime::profile::resolve_profile_dir(&state.config(), &agent);
    StateDb::open(&profile).unwrap();
    assert!(matches!(threads.source(&agent), Source::Db(_)));
    let first = get(&state, "/threads/main/changes?agent=bip", 200).await;
    assert_eq!(first["thread"]["id"], main.id);
    assert_eq!(first["reset"], true);
    let resume = format!("{path}?compact=1&since={}", first["sync_cursor"].as_str().unwrap());
    assert_eq!(state.store.run("SELECT 1 FROM lab_windows", vec![]).await.unwrap().len(), 1);
    fs::write(root.join("households.json"), r#"{"households":{"link":{"name":"A"}}}"#).unwrap();
    for (file, record) in [
        ("family-agent.json", r#"{"agent":"bip"}"#),
        ("agent-shares.json", r#"{"shared":{"bip":["link"]}}"#),
        ("project-agents.json", r#"{"projects":{"bip":{}}}"#),
        ("existing-hermes.json", r#"{"preexisting":true}"#),
    ] {
        fs::write(root.join(file), record).unwrap();
        get(&state, &resume, 404).await;
        fs::remove_file(root.join(file)).unwrap();
    }
    fs::write(
        root.join("shared-with-me.json"),
        r#"{"agents":{"bip__link":{"household":"link","state":"added"}}}"#,
    )
    .unwrap();
    let received = AgentConfig { name: "bip__link".into(), ..Default::default() };
    assert!(crate::agent_shares::is_shared_with_me(&state.config(), &received.name));
    assert!(!lab::private_main(&state, &received));
    state.config.update(|cfg| cfg.hermes.rust_agent = false);
    get(&state, &resume, 404).await;
}

#[tokio::test]
#[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
async fn configured_engine_without_attached_runtime_stays_out() {
    let dir = tempfile::tempdir().unwrap();
    let config = place(dir.path());
    let agent = config.agent(Some("bip")).unwrap().clone();
    assert!(lab::managed_profile(&config, &agent));
    let mut services = Services::new(config).unwrap();
    services.hermes = HermesClient::new(reqwest::Client::new());
    assert!(!lab::private_main(&AppState(Arc::new(services)), &agent));
}
