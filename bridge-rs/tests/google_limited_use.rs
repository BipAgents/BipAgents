//! Google's « Limited Use » (OAuth verification refused 30/11, Alex: option 2; an allow list since 09/12): an agent
//! with a model not known to keep nothing of what it receives (DeepSeek direct, OpenRouter, any other router, a public
//! custom server, anything unknown) never gets Google's data, by any door, even taken out of « Isoler »
//! (limited_use.rs). Black box: the bridge's own functions and its routes.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use bipbridge::agents_admin::Run;
use bipbridge::config::{AgentConfig, Config};
use bipbridge::drives::{Folder, Link};
use common::{auth, TestApp, Urls};
use serde_json::json;

/// A self-hosted place: the install on the person's own model (Ollama), Google Calendar and Drive on, three agents:
/// `vie` (own model), `gpt` (OpenAI's API), `ds` (DeepSeek direct).
fn place(dir: &std::path::Path) -> Config {
    let mut config = common::config(dir, &Urls::default());
    config.cloud = false;
    config.hermes.bin = "/opt/hermes".into();
    config.hermes.hub_url = "http://127.0.0.1:9".into();
    let hub = dir.join(".hermes");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::write(hub.join("config.yaml"), "model:\n  provider: ollama\n  default: qwen3\n").unwrap();
    config.hermes.home = hub.to_string_lossy().into_owned();
    config.google_calendar = bipbridge::google_calendar::Settings::from_table(&json!({"enabled": true}));
    config.drives = bipbridge::drives::Settings::from_table(&json!({
        "enabled": true,
        "google_drive": {"client_id": "g-1", "redirect_uri": "com.googleusercontent.apps.g-1:/oauth2redirect"},
        "dropbox": {"client_id": "d-1"},
    }));
    for name in ["vie", "gpt", "ds"] {
        let agent =
            AgentConfig { name: name.into(), hermes_url: format!("http://127.0.0.1:9/p/{name}"), ..Default::default() };
        config.agents.insert(name.into(), agent);
    }
    set_model(&config, "gpt", "openai-api", "gpt-6.1");
    set_model(&config, "ds", "deepseek", "deepseek-chat");
    config
}

/// `agent`'s own model, as the app or SSH writes it.
fn set_model(config: &Config, agent: &str, provider: &str, model: &str) {
    let folder = std::path::PathBuf::from(&config.hermes.home).join("profiles").join(agent);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.yaml"), format!("model:\n  provider: {provider}\n  default: {model}\n")).unwrap();
}

fn link(agents: &[&str], folders: Vec<Folder>) -> Link {
    Link {
        account: Some("alex@example.com".into()),
        connected_at: 1.0,
        state: "connected".into(),
        agents: agents.iter().map(|a| a.to_string()).collect(),
        folders,
        ..Default::default()
    }
}

fn folder(id: &str, agents: &[&str]) -> Folder {
    Folder { id: id.into(), name: id.into(), agents: agents.iter().map(|a| a.to_string()).collect(), ..Default::default() }
}

/// Google Calendar given to `calendar`, a Google Drive folder and a Dropbox folder given to `drive` (as an earlier
/// version, or a model changed since, left them).
fn connect(config: &Config, calendar: &[&str], drive: &[&str]) {
    let store = bipbridge::connections::store_of(config);
    let mut stored = store.read().unwrap();
    stored.google_calendar = Some(link(calendar, vec![]));
    stored.drives.insert("google_drive".into(), link(&[], vec![folder("gdocs", drive)]));
    stored.drives.insert("dropbox".into(), link(&[], vec![folder("dbox", drive)]));
    store.write(&stored).unwrap();
}

fn calendar_agents(config: &Config) -> Vec<String> {
    let mut a = bipbridge::connections::store_of(config).read().unwrap().google_calendar.map(|l| l.agents).unwrap_or_default();
    a.sort();
    a
}

fn folder_agents(config: &Config, drive: &str) -> Vec<String> {
    let stored = bipbridge::connections::store_of(config).read().unwrap();
    let mut a = stored.drives.get(drive).map(|l| l.folders[0].agents.clone()).unwrap_or_default();
    a.sort();
    a
}

fn quiet_run() -> Run {
    Arc::new(|_args: Vec<String>, _env: BTreeMap<String, String>| Box::pin(async { Ok(String::new()) }))
}

/// « Ne plus isoler » — the person's yes for that provider.
fn out_of_isolation(config: &Config, agent: &str) {
    let found = config.agent(Some(agent)).unwrap().clone();
    bipbridge::agent_shared_memory::guard_full_at(config, &found, 1.0);
    bipbridge::agent_shared_memory::apply_isolation(config, &found, false, 2.0).unwrap();
    assert!(!bipbridge::agent_shared_memory::isolated_now(config, &found), "{agent} out of isolation");
}

/// The tools (Hermes' MCP list, `calendar_list`, its writes, plans' and offers' sources, routines all ask
/// `google_calendar::offered`; the drive tools `drives::offered` and their folders): never on DeepSeek direct, taken
/// out of isolation or not; OpenAI's API, out of isolation, keeps them; a model changed by SSH counts at once.
#[tokio::test]
async fn an_agent_on_a_provider_that_may_train_never_gets_googles_tools() {
    let dir = tempfile::tempdir().unwrap();
    let config = place(dir.path());
    connect(&config, &["vie", "gpt", "ds"], &["vie", "gpt", "ds"]);
    out_of_isolation(&config, "gpt");
    assert!(!bipbridge::google_calendar::offered(&config, "ds"), "DeepSeek direct has Google Calendar");
    assert!(bipbridge::google_calendar::offered(&config, "gpt") && bipbridge::google_calendar::offered(&config, "vie"));
    // Drive: Google's folder never, Dropbox's still
    let ds = config.agent(Some("ds")).unwrap().clone();
    let listed = bipbridge::drives::call(&config, &ds, "drive_folders", &serde_json::Map::new()).await;
    let text = serde_json::to_string(&listed).unwrap();
    assert!(!text.contains("gdocs") && !text.contains("Google Drive"), "a Google Drive folder for DeepSeek: {text}");
    // DeepSeek direct is always isolated (fix-perso-google-limited-use): since int-1.2's drives fix (offered() and call()
    // read isolated_now), no drive tool at all for it, Dropbox included
    assert_eq!(listed.get("isError").and_then(|v| v.as_bool()), Some(true), "{text}");
    // an agent out of isolation on a provider that doesn't train keeps both
    let gpt = config.agent(Some("gpt")).unwrap().clone();
    let theirs = serde_json::to_string(&bipbridge::drives::call(&config, &gpt, "drive_folders", &serde_json::Map::new()).await).unwrap();
    assert!(theirs.contains("dbox") && theirs.contains("gdocs"), "{theirs}");
    let read = bipbridge::drives::call(&config, &ds, "drive_read", &json!({"file": "google_drive:gdocs"}).as_object().unwrap().clone()).await;
    assert_eq!(read.get("isError").and_then(|v| v.as_bool()), Some(true), "{read:?}");
    // by SSH, without any window: OpenAI → DeepSeek, at once (before any look or sync)
    set_model(&config, "gpt", "deepseek", "deepseek-chat");
    assert!(!bipbridge::google_calendar::offered(&config, "gpt"), "a model changed by SSH keeps Google Calendar");
    // a fallback on DeepSeek is enough (Hermes switches to it mid-conversation)
    let folder = std::path::PathBuf::from(&config.hermes.home).join("profiles/gpt");
    std::fs::write(
        folder.join("config.yaml"),
        "model:\n  provider: openai-api\n  default: gpt-6.1\nfallback_providers:\n- provider: deepseek\n  model: deepseek-chat\n",
    )
    .unwrap();
    assert!(!bipbridge::google_calendar::offered(&config, "gpt"), "a DeepSeek fallback keeps Google Calendar");
    // OpenRouter, by name or by address: kept from it too
    for yaml in [
        "model:\n  provider: openrouter\n  default: x\n",
        "model:\n  provider: custom\n  base_url: https://openrouter.ai/api/v1\n  default: x\n",
        "model:\n  provider: custom\n  base_url: https://api.deepseek.com/v1\n  default: x\n",
        // the allow list (Alex 09/12): any other router, a public custom server, anything unknown
        "model:\n  provider: custom\n  base_url: https://llm.example.org/v1\n  default: x\n",
        "model:\n  provider: nous\n  default: hermes-5\n",
        "model:\n  provider: groq\n  default: x\n",
        "model:\n  provider: somethingnew\n  default: x\n",
        "model:\n  provider: custom\n  base_url: http://192.168.1.9:8000/v1\n  default: x\nauxiliary:\n  vision:\n    provider: together\n    model: y\n",
        // Alex 09/12 after the terms' check: personal accounts' sign-ins, Gemini, Mistral
        "model:\n  provider: gemini\n  default: gemini-3\n",
        "model:\n  provider: mistral\n  default: mistral-large\n",
        "model:\n  provider: openai-codex\n  default: gpt-6.1\n",
        "model:\n  provider: claude-oauth\n  default: claude\n",
        "model:\n  provider: solstice\n  default: gemini-4\n",
        // `anthropic` without an API key in the profile: Claude's sign-in
        "model:\n  provider: anthropic\n  default: claude\n",
    ] {
        std::fs::write(folder.join("config.yaml"), yaml).unwrap();
        assert!(!bipbridge::google_calendar::offered(&config, "gpt"), "{yaml}");
    }
    // the allow list: OpenAI's, Anthropic's (with its API key) and xAI's APIs, the person's own network
    std::fs::write(folder.join(".env"), "ANTHROPIC_API_KEY=sk-ant-api-test\n").unwrap();
    for yaml in [
        "model:\n  provider: anthropic\n  default: claude\n",
        "model:\n  provider: openai-api\n  default: gpt-6.1\n",
        "model:\n  provider: xai\n  default: grok\n",
        "model:\n  provider: custom\n  base_url: https://api.openai.com/v1\n  default: gpt\n",
        "model:\n  provider: custom\n  base_url: http://192.168.1.9:8000/v1\n  default: deepseek-v4\n",
        "model:\n  provider: custom\n  base_url: http://100.91.112.69:8888/v1\n  default: x\n",
    ] {
        std::fs::write(folder.join("config.yaml"), yaml).unwrap();
        assert!(!bipbridge::limited_use::kept(&config, "gpt"), "{yaml}");
    }
    // EUrouter (no training, no retention asked on every call): kept
    std::fs::write(folder.join("config.yaml"), "model:\n  provider: custom\n  base_url: https://api.eurouter.ai/api/v1\n  default: glm\n").unwrap();
    assert!(bipbridge::google_calendar::offered(&config, "gpt"), "EUrouter loses Google Calendar");
}

/// The routes choosing agents for Google's tools refuse with `409 google_limited_use` (before « isolated »: taking
/// it out of isolation would change nothing), the Dropbox route does not.
#[tokio::test]
async fn the_routes_refuse_an_agent_on_a_provider_that_may_train() {
    let dir = tempfile::tempdir().unwrap();
    let config = place(dir.path());
    connect(&config, &["vie"], &["vie"]);
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    {
        let r = app.send_json("PUT", "/v1/google-calendar/agents", &h, &json!({"agents": ["vie", "ds"]})).await;
        assert_eq!((r.status.as_u16(), r.json()["detail"]["code"].as_str()), (409, Some("google_limited_use")), "{}", r.text());
        let r = app.send_json("POST", "/v1/google-calendar/start", &h, &json!({"agents": ["ds"], "client": "ios"})).await;
        assert_eq!((r.status.as_u16(), r.json()["detail"]["code"].as_str()), (409, Some("google_limited_use")), "{}", r.text());
        let r = app.send_json("POST", "/v1/drives/google_drive/start", &h, &json!({"agents": ["ds"]})).await;
        assert_eq!((r.status.as_u16(), r.json()["detail"]["code"].as_str()), (409, Some("google_limited_use")), "{}", r.text());
        let r = app.send_json("PUT", "/v1/tools/google_calendar/access", &h, &json!({"for": "limited", "agents": ["ds"]})).await;
        assert_eq!((r.status.as_u16(), r.json()["detail"]["code"].as_str()), (409, Some("google_limited_use")), "{}", r.text());
        let r = app
            .send_json("PUT", "/v1/tools/drive:google_drive:gdocs/access", &h, &json!({"for": "limited", "agents": ["ds"]}))
            .await;
        assert_eq!((r.status.as_u16(), r.json()["detail"]["code"].as_str()), (409, Some("google_limited_use")), "{}", r.text());
    }
    assert_eq!(calendar_agents(&config), ["vie"]);
    // Dropbox is not Google's: no such refusal
    let r = app.send_json("POST", "/v1/drives/dropbox/start", &h, &json!({"agents": ["ds"]})).await;
    assert_ne!(r.json()["detail"]["code"].as_str(), Some("google_limited_use"), "{}", r.text());
}

/// Already in that case (a list of before, a model changed since): the look takes it out of Google's lists for good
/// (« pour tous » and « limité »), never gives it back while it lasts, keeps its other tools; its conversations go on
/// in a new session (Hermes replays their history). The model routes' sync and the 15 s look do the same.
#[tokio::test]
async fn an_agent_already_in_that_case_is_cut_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let config = place(dir.path());
    connect(&config, &["vie", "gpt"], &["vie", "gpt"]);
    out_of_isolation(&config, "gpt");
    set_model(&config, "gpt", "deepseek", "deepseek-chat");
    assert!(bipbridge::limited_use::needs_cut(&config));
    let run = quiet_run();
    bipbridge::tool_access::sync(&config, &run).await;
    assert!(!calendar_agents(&config).contains(&"gpt".to_string()), "{:?}", calendar_agents(&config));
    assert!(calendar_agents(&config).contains(&"vie".to_string()));
    assert!(!folder_agents(&config, "google_drive").contains(&"gpt".to_string()), "{:?}", folder_agents(&config, "google_drive"));
    assert!(!bipbridge::limited_use::needs_cut(&config));
    assert!(bipbridge::agent_shared_memory::read(&config).fresh.contains_key("gpt"), "its conversations keep their history");
    // « pour tous » again: still never it
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let r = app.send_json("PUT", "/v1/tools/google_calendar/access", &h, &json!({"for": "all"})).await;
    assert_eq!(r.status, 200, "{}", r.text());
    bipbridge::tool_access::sync(&config, &run).await;
    assert!(!calendar_agents(&config).contains(&"gpt".to_string()), "« pour tous » gave DeepSeek Google Calendar");
}

/// No in-conversation ask grants a Google tool (tool_asks.rs: the person gives them on their screen only, with the
/// routes above).
#[test]
fn no_ask_in_a_conversation_grants_a_google_tool() {
    for entry in bipbridge::tool_asks::REGISTRY {
        assert!(!bipbridge::limited_use::is_google_key(entry.id) && !entry.id.starts_with("drive"), "{}", entry.id);
    }
}

/// Alex 30/11: an agent with a model at a provider that may train never leaves isolation. The route refuses
/// (409 `may_train`), the settings say `locked` (the apps show « Isoler » on and greyed), and one taken out before
/// (on OpenAI, then switched to DeepSeek by SSH, no window) is isolated at once and again for good by the guard.
#[tokio::test]
async fn an_agent_on_a_provider_that_may_train_never_leaves_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let config = place(dir.path());
    // (the lock holds while Google's data is on the place: Alex 09/12)
    connect(&config, &["vie"], &["vie"]);
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let ds = config.agent(Some("ds")).unwrap().clone();
    let shown = bipbridge::agent_shared_memory::view(&config, &ds).unwrap();
    assert_eq!((shown["on"].as_bool(), shown["locked"].as_bool()), (Some(true), Some(true)), "{shown}");
    let r = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "ds", "on": false})).await;
    assert_eq!((r.status.as_u16(), r.json()["detail"]["code"].as_str()), (409, Some("may_train")), "{}", r.text());
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &ds));
    assert!(bipbridge::agent_shared_memory::apply_isolation(&config, &ds, false, 3.0).is_err());
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &ds), "taken out of isolation another way");
    // OpenAI's API: the person's yes still works
    let r = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let gpt = config.agent(Some("gpt")).unwrap().clone();
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &gpt));
    assert_eq!(bipbridge::agent_shared_memory::view(&config, &gpt).unwrap()["locked"].as_bool(), Some(false));
    // switched to DeepSeek by SSH: isolated at once (every gate), then for good by the guard (start, 15 s, model change)
    set_model(&config, "gpt", "deepseek", "deepseek-chat");
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &gpt), "a model changed by SSH left it out of isolation");
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 4.0);
    assert!(!bipbridge::agent_shared_memory::read(&config).private_tools.contains_key("gpt"), "the old yes kept");
    // OpenRouter: locked too
    set_model(&config, "vie", "openrouter", "deepseek/deepseek-chat");
    let vie = config.agent(Some("vie")).unwrap().clone();
    assert_eq!(bipbridge::agent_shared_memory::view(&config, &vie).unwrap()["locked"].as_bool(), Some(true));
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &vie), "OpenRouter out of isolation");
    let r = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "vie", "on": false})).await;
    assert_eq!(r.status.as_u16(), 409, "{}", r.text());
    // a provider off the allow list (Alex 09/12): locked too
    set_model(&config, "vie", "nous", "hermes-5");
    assert_eq!(bipbridge::agent_shared_memory::view(&config, &vie).unwrap()["locked"].as_bool(), Some(true), "Nous");
    // ChatGPT's sign-in, Gemini, Mistral: locked as well (Alex 09/12)
    for provider in ["openai-codex", "gemini", "mistral", "claude-oauth"] {
        set_model(&config, "vie", provider, "m");
        assert_eq!(bipbridge::agent_shared_memory::view(&config, &vie).unwrap()["locked"].as_bool(), Some(true), "{provider}");
    }
    // OpenAI's and xAI's APIs, a model at home: never locked, the person's yes works
    for (agent, provider) in [("budget", "openai-api"), ("coach", "xai"), ("lan", "ollama")] {
        let mut c = config.clone();
        c.agents.insert(agent.into(), AgentConfig { name: agent.into(), hermes_url: format!("http://127.0.0.1:9/p/{agent}"), ..Default::default() });
        set_model(&c, agent, provider, "m");
        let found = c.agent(Some(agent)).unwrap().clone();
        assert_eq!(bipbridge::agent_shared_memory::view(&c, &found).unwrap()["locked"].as_bool(), Some(false), "{provider}");
        bipbridge::agent_shared_memory::guard_full_at(&c, &found, 6.0);
        bipbridge::agent_shared_memory::apply_isolation(&c, &found, false, 7.0).unwrap();
        assert!(!bipbridge::agent_shared_memory::isolated_now(&c, &found), "{provider} kept isolated");
    }
}

/// On update to the allow list (Alex 09/12): an agent that loses Google's data (a model allowed before: Nous, a public
/// custom server) gets the handling of a model change: out of Google's lists for good, its conversations in a new
/// session; the agents on the list keep theirs.
#[tokio::test]
async fn on_update_an_agent_off_the_allow_list_is_cut_like_a_model_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = place(dir.path());
    config.agents.insert("web".into(), AgentConfig { name: "web".into(), hermes_url: "http://127.0.0.1:9/p/web".into(), ..Default::default() });
    let folder = std::path::PathBuf::from(&config.hermes.home).join("profiles/web");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.yaml"), "model:\n  provider: custom\n  base_url: https://llm.example.org/v1\n  default: x\n").unwrap();
    set_model(&config, "gpt", "nous", "hermes-5");
    // the lists an earlier version left (it gave Google's data to Nous and to a public server)
    connect(&config, &["vie", "gpt", "web"], &["vie", "gpt", "web"]);
    assert!(bipbridge::limited_use::needs_cut(&config));
    bipbridge::tool_access::sync(&config, &quiet_run()).await;
    assert_eq!(calendar_agents(&config), ["vie"]);
    assert_eq!(folder_agents(&config, "google_drive"), ["vie"]);
    // (Dropbox: they leave it as isolated agents, « Isoler » now locked for them: an_agent_on_a_provider_that_may_train…)
    for agent in ["gpt", "web"] {
        let found = config.agent(Some(agent)).unwrap().clone();
        assert!(bipbridge::agent_shared_memory::locked(&config, &found), "{agent} not locked");
    }
    let fresh = bipbridge::agent_shared_memory::read(&config).fresh;
    assert!(fresh.contains_key("gpt") && fresh.contains_key("web") && !fresh.contains_key("vie"), "{fresh:?}");
    assert!(!bipbridge::limited_use::needs_cut(&config));
}

/// An offer place (EUrouter for every agent, the hub's model; helpers on the main model): nothing changes, nothing
/// is cut, every agent keeps Google's tools.
#[tokio::test]
async fn an_eurouter_offer_place_keeps_working_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = place(dir.path());
    config.cloud = true;
    std::fs::write(
        std::path::PathBuf::from(&config.hermes.home).join("config.yaml"),
        "model:\n  provider: custom\n  base_url: https://api.eurouter.ai/api/v1\n  default: glm-5.3\nauxiliary:\n  vision:\n    provider: auto\n    model: ''\n  compression:\n    provider: auto\n    model: ''\n",
    )
    .unwrap();
    for name in ["gpt", "ds"] {
        let _ = std::fs::remove_file(std::path::PathBuf::from(&config.hermes.home).join("profiles").join(name).join("config.yaml"));
    }
    connect(&config, &["vie", "gpt", "ds"], &["vie", "gpt", "ds"]);
    for agent in ["vie", "gpt", "ds"] {
        assert!(!bipbridge::limited_use::kept(&config, agent), "{agent}");
        let found = config.agent(Some(agent)).unwrap().clone();
        assert!(!bipbridge::agent_shared_memory::locked(&config, &found), "{agent} locked");
    }
    assert!(!bipbridge::limited_use::needs_cut(&config));
    bipbridge::tool_access::sync(&config, &quiet_run()).await;
    assert_eq!(calendar_agents(&config), ["ds", "gpt", "vie"]);
    assert_eq!(folder_agents(&config, "google_drive"), ["ds", "gpt", "vie"]);
    assert!(bipbridge::agent_shared_memory::read(&config).fresh.is_empty());
    let listing = bipbridge::tool_access::listing(&config);
    assert_eq!(listing["google_limited_use"], json!([]), "{listing}");
}

/// Alex 09/12: the « Isoler » lock holds only while Google's data is on the place (Google Calendar or a Google Drive
/// connection). Without it, an agent on a provider off the list is not locked (the person's yes works), though Google's
/// doors still refuse it. Google connected later: locked at once, isolated again by the look, its conversations in a
/// new session. Google disconnected: the lock stays (facts drawn from Google may remain in the Carnet and the shared
/// memory), as does its isolation.
#[tokio::test]
async fn the_lock_holds_only_once_google_is_on_the_place() {
    let dir = tempfile::tempdir().unwrap();
    let config = place(dir.path());
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    set_model(&config, "gpt", "nous", "hermes-5");
    let gpt = config.agent(Some("gpt")).unwrap().clone();
    // no Google: not locked, the person's yes works
    assert!(!bipbridge::limited_use::google_on(&config));
    assert!(!bipbridge::agent_shared_memory::locked(&config, &gpt));
    assert_eq!(bipbridge::agent_shared_memory::view(&config, &gpt).unwrap()["locked"].as_bool(), Some(false));
    let r = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &gpt));
    // … but Google's doors refuse it all the same
    assert!(bipbridge::limited_use::kept(&config, "gpt"));
    let listing = bipbridge::tool_access::listing(&config);
    assert!(listing["google_limited_use"].as_array().unwrap().iter().any(|g| g["agent"] == "gpt"), "{listing}");
    // (out of isolation, its conversations went on in a new session once already: a later one is a new mark)
    let before = bipbridge::agent_shared_memory::read(&config).fresh.get("gpt").cloned();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    // Google connected: locked at once (every gate), isolated again by the look, a new session
    connect(&config, &["vie"], &["vie"]);
    assert!(bipbridge::limited_use::google_on(&config));
    assert!(bipbridge::agent_shared_memory::locked(&config, &gpt));
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &gpt), "Google connected left it out of isolation");
    bipbridge::agent_shared_memory::guard_full_at(&config, &gpt, 5.0);
    let stored = bipbridge::agent_shared_memory::read(&config);
    assert!(!stored.private_tools.contains_key("gpt"), "the old yes kept");
    assert!(stored.fresh.get("gpt").is_some_and(|t| Some(t) != before.as_ref()), "no new session: {:?}", stored.fresh);
    let r = app.send_json("PUT", "/v1/agent-rules/isolated", &h, &json!({"agent": "gpt", "on": false})).await;
    assert_eq!((r.status.as_u16(), r.json()["detail"]["code"].as_str()), (409, Some("may_train")), "{}", r.text());
    // an agent on the list: never locked
    let vie = config.agent(Some("vie")).unwrap().clone();
    assert!(!bipbridge::agent_shared_memory::locked(&config, &vie));
    // Google disconnected: the lock stays (what was drawn from Google may remain in the Carnet, the shared memory)
    let store = bipbridge::connections::store_of(&config);
    let mut stored = store.read().unwrap();
    stored.google_calendar = None;
    stored.drives.remove("google_drive");
    store.write(&stored).unwrap();
    assert!(bipbridge::limited_use::google_on(&config), "the place had Google's data");
    assert!(bipbridge::agent_shared_memory::locked(&config, &gpt));
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &gpt));
}

/// A place that never had Google: nothing locked, whatever the models (an offer place without Google included).
#[test]
fn a_place_that_never_had_google_locks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let config = place(dir.path());
    // Dropbox only: not Google's
    let store = bipbridge::connections::store_of(&config);
    let mut stored = store.read().unwrap();
    stored.drives.insert("dropbox".into(), link(&[], vec![folder("dbox", &["ds"])]));
    store.write(&stored).unwrap();
    for agent in ["vie", "gpt", "ds"] {
        let found = config.agent(Some(agent)).unwrap().clone();
        assert!(!bipbridge::agent_shared_memory::locked(&config, &found), "{agent}");
    }
    assert!(bipbridge::limited_use::kept(&config, "ds"), "the doors still refuse DeepSeek");
    assert!(bipbridge::agent_shared_memory::read(&config).google_seen.is_none());
}

/// Alex 09/12: the person is told at a clear step. Before connecting Google Calendar or Google Drive, their screens
/// name the agents on a model off the list, which will stay isolated even after a later disconnect (the bridge's
/// ready-made line, `stays_isolated`); connected, the line is gone. A locked « Isoler » says why (`locked_line`).
#[test]
fn the_person_is_told_which_agents_will_stay_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = place(dir.path());
    config.browser.language = "fr".into();
    for (name, shown) in [("vie", "Vie"), ("gpt", "GPT"), ("ds", "Wellness")] {
        config.agents.get_mut(name).unwrap().display_name = shown.into();
    }
    set_model(&config, "gpt", "nous", "hermes-5");
    // before connecting: both screens name them (the agents on the list never)
    let calendar = bipbridge::google_calendar::view(&config, None);
    assert_eq!(
        calendar["stays_isolated"].as_str(),
        Some("Ces agents resteront isolés, même si tu déconnectes Google : GPT, Wellness."),
        "{calendar}"
    );
    let drives = bipbridge::drives::listing(&config).unwrap();
    let google = drives["drives"].as_array().unwrap().iter().find(|d| d["service"] == "google_drive").unwrap().clone();
    assert_eq!(google["stays_isolated"], calendar["stays_isolated"], "{google}");
    // the other drives are not Google's: no line
    let dropbox = drives["drives"].as_array().unwrap().iter().find(|d| d["service"] == "dropbox").unwrap().clone();
    assert!(dropbox.get("stays_isolated").is_none_or(|v| v.is_null()), "{dropbox}");
    // one agent: said for one
    set_model(&config, "gpt", "openai-api", "gpt-6.1");
    assert_eq!(
        bipbridge::google_calendar::view(&config, None)["stays_isolated"].as_str(),
        Some("Cet agent restera isolé, même si tu déconnectes Google : Wellness.")
    );
    // none: no line
    set_model(&config, "ds", "xai", "grok");
    assert!(bipbridge::google_calendar::view(&config, None)["stays_isolated"].is_null());
    set_model(&config, "ds", "deepseek", "deepseek-chat");
    // no lock line before Google: « Isoler » can be turned off
    let ds = config.agent(Some("ds")).unwrap().clone();
    assert!(bipbridge::agent_shared_memory::view(&config, &ds).unwrap().get("locked_line").is_none());
    // connected: the screens say nothing more, the locked switch says why
    connect(&config, &["vie"], &["vie"]);
    let stored = bipbridge::connections::store_of(&config).read().unwrap();
    assert!(bipbridge::google_calendar::view(&config, stored.google_calendar.as_ref())["stays_isolated"].is_null());
    let drives = bipbridge::drives::listing(&config).unwrap();
    let google = drives["drives"].as_array().unwrap().iter().find(|d| d["service"] == "google_drive").unwrap().clone();
    assert!(google.get("stays_isolated").is_none_or(|v| v.is_null()), "{google}");
    let shown = bipbridge::agent_shared_memory::view(&config, &ds).unwrap();
    assert_eq!(shown["locked"], json!(true));
    assert_eq!(
        shown["locked_line"].as_str(),
        Some("Son modèle peut garder ce qu’il reçoit, et Google a été connecté ici : il reste isolé."),
        "{shown}"
    );
    let vie = config.agent(Some("vie")).unwrap().clone();
    assert!(bipbridge::agent_shared_memory::view(&config, &vie).unwrap().get("locked_line").is_none());
}
