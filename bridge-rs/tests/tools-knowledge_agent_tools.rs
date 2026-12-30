//! Port of bridge/tests/test_agent_tools.py: the agents' MCP tools (audio, podcasts, registration in the profiles,
//! tokens, purge) and the knowledge tools of test_mail_scan.py.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bipbridge::agent_tools::{self, AudioMaker};
use bipbridge::agents_admin::Run;
use bipbridge::config::{parse_config, AgentConfig, SharedConfig};
use bipbridge::Dict;
use common::fakes::FakeBackend;
use common::{auth, config, config_dict, TestApp, Urls};
use indexmap::IndexMap;
use serde_json::{json, Value};

type Commands = Arc<Mutex<Vec<(Vec<String>, BTreeMap<String, String>)>>>;

/// The bridge's tools entry in a profile's config.yaml, as `mcp_servers.bipagents.<key>` → value.
fn registered(profile: &std::path::Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(profile.join("config.yaml")).unwrap_or_default();
    let data: Value = serde_yaml::from_str(&text).unwrap_or(Value::Null);
    let entry = &data["mcp_servers"]["bipagents"];
    let mut out = BTreeMap::new();
    for (key, value) in [("url", &entry["url"]), ("headers.Authorization", &entry["headers"]["Authorization"]), ("timeout", &entry["timeout"]), ("call_context", &entry["call_context"])] {
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Null => continue,
            other => other.to_string(),
        };
        out.insert(format!("mcp_servers.bipagents.{key}"), text);
    }
    out
}

fn recording_run(commands: &Commands) -> Run {
    let commands = commands.clone();
    Arc::new(move |args, env| {
        commands.lock().unwrap().push((args, env));
        Box::pin(async { Ok(String::new()) })
    })
}

#[tokio::test]
async fn each_agent_of_the_install_gets_the_tools_with_a_token_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let hub = dir.path().join(".hermes");
    std::fs::create_dir_all(hub.join("profiles").join("vie")).unwrap();
    std::fs::write(hub.join("profiles/vie/config.yaml"), "model:\n  default: x\n").unwrap();
    // the install's model: the person's own (a model the bridge cannot tell is protected as outside:
    // agent_shared_memory.rs)
    std::fs::write(hub.join("config.yaml"), "model:\n  provider: lmstudio\n").unwrap();
    let mut dict = config_dict(dir.path(), &Urls::default());
    dict["hermes"] = json!({"bin": "/opt/hermes", "home": hub.to_string_lossy(), "hub_url": "http://127.0.0.1:8642"});
    dict["agents"]["Vie"] = json!({"hermes_url": "http://127.0.0.1:8642/p/vie", "hermes_key": "k".repeat(32)});
    let config = parse_config(&dict, None).unwrap();
    let commands: Commands = Default::default();
    let run = recording_run(&commands);
    agent_tools::register_all(SharedConfig::new(config.clone()), run.clone()).await;
    // Only the agents this install manages (Wellness is set up by hand), written straight into its profile.
    assert!(commands.lock().unwrap().is_empty());
    let values = registered(&hub.join("profiles/vie"));
    assert_eq!(
        values["mcp_servers.bipagents.url"],
        // the Carnet's tools are on by default: the install's tools and those
        format!(
            "http://127.0.0.1:{}/v1/agent-tools/mcp?v={}",
            config.port,
            agent_tools::version_of(&agent_tools::tools_for(&config, config.agent(Some("vie")).unwrap()))
        )
    );
    assert_eq!(values["mcp_servers.bipagents.timeout"], agent_tools::TOOL_TIMEOUT.to_string());
    // each call says its Hermes session (patch 0028): several runs of the agent told apart
    assert_eq!(values["mcp_servers.bipagents.call_context"], "true", "{values:?}");
    let token = values["mcp_servers.bipagents.headers.Authorization"].strip_prefix("Bearer ").unwrap().to_string();
    assert_eq!(agent_tools::agent_for(&config, &token).unwrap().name, "vie");
    assert!(agent_tools::agent_for(&config, "nope").is_none());
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(agent_tools::store_path(&config)).unwrap().permissions().mode() & 0o777, 0o600);
    // Once Hermes holds it: nothing to do at the next start, and the same token.
    std::fs::write(
        hub.join("profiles/vie/config.yaml"),
        format!(
            "mcp_servers:\n  bipagents:\n    url: {}\n    headers:\n      Authorization: Bearer {token}\n    timeout: {}\n    call_context: true\n\
             \x20 bipagents_checkout:\n    url: {}\n    headers:\n      Authorization: Bearer {token}\n    timeout: {}\n",
            values["mcp_servers.bipagents.url"],
            agent_tools::TOOL_TIMEOUT,
            // the checkout tool every agent gets (handover.rs), same token
            bipbridge::handover::tools_url(&config),
            bipbridge::handover::TOOL_TIMEOUT
        ),
    )
    .unwrap();
    agent_tools::register_all(SharedConfig::new(config.clone()), run.clone()).await;
    assert_eq!(registered(&hub.join("profiles/vie")), values);
    // New tools in a later version: a new entry, so Hermes fetches the list again (the token stays).
    let vie = config.agent(Some("vie")).unwrap().clone();
    let later = agent_tools::url_with(&config, "later12345");
    assert!(agent_tools::register_at(&config, &vie, &run, &later).await.unwrap());
    let changed = registered(&hub.join("profiles/vie"));
    assert_ne!(changed["mcp_servers.bipagents.url"], values["mcp_servers.bipagents.url"]);
    assert_eq!(changed["mcp_servers.bipagents.headers.Authorization"], format!("Bearer {token}"));
    // A deleted agent's token no longer opens anything.
    agent_tools::forget(&config, "vie");
    assert!(agent_tools::agent_for(&config, &token).is_none());
}

/// Hermes 0.22.5's API toolset has no `clarify` (the app's question card): at start every agent the bridge manages
/// gets it in `platform_toolsets.api_server`, whether its profile saved a list (`hermes tools enable/disable`, which
/// leaves it out) or none; the other choices and platforms stay, and a second start changes nothing.
#[tokio::test]
async fn every_agent_can_ask_the_person_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let hub = dir.path().join(".hermes");
    for name in ["vie", "jardin"] {
        std::fs::create_dir_all(hub.join("profiles").join(name)).unwrap();
    }
    std::fs::write(hub.join("profiles/vie/config.yaml"), "model:\n  default: x\n").unwrap();
    std::fs::write(
        hub.join("profiles/jardin/config.yaml"),
        "model:\n  default: x\nplatform_toolsets:\n  api_server:\n  - memory\n  - web\n  cli:\n  - web\n",
    )
    .unwrap();
    let mut dict = config_dict(dir.path(), &Urls::default());
    dict["hermes"] = json!({"bin": "/opt/hermes", "home": hub.to_string_lossy(), "hub_url": "http://127.0.0.1:8642"});
    dict["agents"]["Vie"] = json!({"hermes_url": "http://127.0.0.1:8642/p/vie", "hermes_key": "k".repeat(32)});
    dict["agents"]["Jardin"] = json!({"hermes_url": "http://127.0.0.1:8642/p/jardin", "hermes_key": "j".repeat(32)});
    let config = parse_config(&dict, None).unwrap();
    let commands: Commands = Default::default();
    let run = recording_run(&commands);
    agent_tools::register_all(SharedConfig::new(config.clone()), run.clone()).await;
    let read = |name: &str| -> Value {
        let text = std::fs::read_to_string(hub.join("profiles").join(name).join("config.yaml")).unwrap();
        serde_yaml::from_str(&text).unwrap()
    };
    assert_eq!(read("vie")["platform_toolsets"]["api_server"], json!(["hermes-api-server", "clarify"]));
    let jardin = read("jardin");
    assert_eq!(jardin["platform_toolsets"]["api_server"], json!(["memory", "web", "clarify"]));
    assert_eq!(jardin["platform_toolsets"]["cli"], json!(["web"]));
    let before = std::fs::read_to_string(hub.join("profiles/jardin/config.yaml")).unwrap();
    agent_tools::register_all(SharedConfig::new(config.clone()), run).await;
    assert_eq!(std::fs::read_to_string(hub.join("profiles/jardin/config.yaml")).unwrap(), before);
}

#[tokio::test]
async fn agents_registered_at_once_all_keep_their_token() {
    // At start the bridge registers its agents and its spares at the same time: each one's `hermes config set` lets
    // the others run, and a store written from a read made before another's token lost that token (CI, 2026-10-31).
    let dir = tempfile::tempdir().unwrap();
    let hub = dir.path().join(".hermes");
    let mut dict = config_dict(dir.path(), &Urls::default());
    dict["hermes"] = json!({"bin": "/opt/hermes", "home": hub.to_string_lossy(), "hub_url": "http://127.0.0.1:8642"});
    for name in ["vie", "coach", "budget"] {
        std::fs::create_dir_all(hub.join("profiles").join(name)).unwrap();
        std::fs::write(hub.join("profiles").join(name).join("config.yaml"), "model:\n  default: x\n").unwrap();
        dict["agents"][name] =
            json!({"hermes_url": format!("http://127.0.0.1:8642/p/{name}"), "hermes_key": "k".repeat(32)});
    }
    let config = parse_config(&dict, None).unwrap();
    let commands: Commands = Default::default();
    let recorded = commands.clone();
    let run: Run = Arc::new(move |args, env| {
        recorded.lock().unwrap().push((args, env));
        Box::pin(async {
            tokio::task::yield_now().await; // a real command takes a while: the other registrations go on meanwhile
            Ok(String::new())
        })
    });
    let url = agent_tools::tools_url(&config);
    let agents: Vec<AgentConfig> =
        ["vie", "coach", "budget"].iter().map(|n| config.agent(Some(n)).unwrap().clone()).collect();
    let (a, b, c) = tokio::join!(
        agent_tools::register_at(&config, &agents[0], &run, &url),
        agent_tools::register_at(&config, &agents[1], &run, &url),
        agent_tools::register_at(&config, &agents[2], &run, &url),
    );
    assert!(a.unwrap() && b.unwrap() && c.unwrap());
    for name in ["vie", "coach", "budget"] {
        let values = registered(&hub.join("profiles").join(name));
        let token = values["mcp_servers.bipagents.headers.Authorization"].strip_prefix("Bearer ").unwrap();
        assert_eq!(agent_tools::agent_for(&config, token).map(|a| a.name), Some(name.to_string()));
    }
    assert_eq!(agent_tools::load_tokens(&config).len(), 3);
}

const TOKEN: &str = "agent-token-for-wellness-0123456789";

async fn app_with_token(dir: &std::path::Path, backend: &FakeBackend) -> TestApp {
    let config = config(dir, &backend.urls());
    let mut tokens = IndexMap::new();
    tokens.insert("wellness".to_string(), agent_tools::digest(TOKEN));
    agent_tools::save_tokens(&config, &tokens).unwrap();
    TestApp::new(config)
}

async fn rpc(
    app: &TestApp,
    token: &str,
    method: &str,
    params: Value,
    request_id: Option<i64>,
    accept: &str,
) -> common::TestResponse {
    let mut body = json!({"jsonrpc": "2.0", "method": method, "params": params});
    if let Some(id) = request_id {
        body["id"] = json!(id);
    }
    let bearer = format!("Bearer {token}");
    app.send_json("POST", "/v1/agent-tools/mcp", &[("authorization", &bearer), ("accept", accept)], &body).await
}

async fn call(app: &TestApp, name: &str, arguments: Value) -> Value {
    rpc(app, TOKEN, "tools/call", json!({"name": name, "arguments": arguments}), Some(1), "application/json")
        .await
        .json()["result"]
        .clone()
}

fn text_of(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap_or("").to_string()
}

#[tokio::test]
async fn an_agent_turns_a_text_into_audio_with_its_voice() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::start().await;
    let app = app_with_token(dir.path(), &backend).await;
    assert_eq!(rpc(&app, "wrong", "initialize", json!({}), Some(1), "application/json").await.status, 401);
    let init = rpc(&app, TOKEN, "initialize", json!({"protocolVersion": "2025-06-18"}), Some(1), "application/json")
        .await
        .json();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(!init["result"]["capabilities"]["tools"].is_null());
    assert_eq!(rpc(&app, TOKEN, "notifications/initialized", json!({}), None, "application/json").await.status, 202);
    let tools = rpc(&app, TOKEN, "tools/list", json!({}), Some(1), "application/json").await.json();
    let names: Vec<&str> =
        tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(&names[..3], &["create_audio", "create_podcast", "list_voices"]);

    let text = "Bonjour et bienvenue dans ce podcast.\n\nVoici les nouvelles du jour.";
    let result = call(&app, "create_audio", json!({"text": text, "title": "Podcast du matin"})).await;
    assert_eq!(result["isError"], false, "{result}");
    let media = text_of(&result).split("MEDIA:").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    assert!(media.starts_with("/bipagents/audio/wellness/") && media.contains("podcast-du-matin"), "{media}");
    // Read with the agent's reading voice, one paragraph at a time, in the background queue.
    let voices: Vec<Value> = backend.with(|s| s.pocket_inputs.iter().map(|b| b["voice"].clone()).collect());
    assert_eq!(voices, vec![json!("colibri"), json!("colibri")]);
    // The app gets the file like any MEDIA: file.
    let (k, v) = auth();
    let audio = app.get(&format!("/v1/media?path={}", urlencoding(&media)), &[(k, &v)]).await;
    assert!(audio.status == 200 && audio.body.len() > 44, "{}", audio.status);
    assert_eq!(app.get("/v1/media?path=/bipagents/audio/../bridge.db", &[(k, &v)]).await.status, 404);
}

fn urlencoding(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_./".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[tokio::test]
async fn a_long_call_is_streamed_and_errors_are_the_tools_not_the_protocols() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::start().await;
    let app = app_with_token(dir.path(), &backend).await;
    let streamed = rpc(
        &app,
        TOKEN,
        "tools/call",
        json!({"name": "create_audio", "arguments": {"text": "Une phrase."}}),
        Some(1),
        "application/json, text/event-stream",
    )
    .await;
    assert!(streamed.header("content-type").unwrap().starts_with("text/event-stream"));
    let text = streamed.text();
    let event = text.lines().rfind(|l| l.starts_with("data: ")).unwrap();
    let parsed: Value = serde_json::from_str(&event["data: ".len()..]).unwrap();
    assert_eq!(parsed["result"]["isError"], false);
    let too_long = call(&app, "create_audio", json!({"text": "x".repeat(agent_tools::MAX_CHARS + 1)})).await;
    assert!(common::refused(&too_long) && text_of(&too_long).contains("too long"));
    backend.with(|s| s.pocket_status = 500);
    let failed = call(&app, "create_audio", json!({"text": "Autre phrase."})).await;
    assert!(common::refused(&failed), "{failed}"); // the voice failed: said plainly (tool_answers.rs)
    let unknown = rpc(&app, TOKEN, "resources/list", json!({}), Some(1), "application/json").await.json();
    assert_eq!(unknown["error"]["code"], -32601);
    // No server stream; the session's end is acknowledged.
    let bearer = format!("Bearer {TOKEN}");
    let get = app.get("/v1/agent-tools/mcp", &[("authorization", &bearer)]).await;
    assert_eq!(get.status.as_u16(), 405);
    assert!(get.header("allow").is_some_and(|allow| allow.contains("POST")));
    assert_eq!(app.request("DELETE", "/v1/agent-tools/mcp", &[("authorization", &bearer)], None).await.status, 200);
    let bad = app.request("POST", "/v1/agent-tools/mcp", &[("authorization", &bearer)], Some("{".into())).await;
    assert_eq!(bad.status, 400);
    assert_eq!(bad.json()["error"]["code"], -32700);
}

#[test]
fn old_audio_files_are_purged() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &Urls::default());
    let folder = agent_tools::audio_root(&config).join("wellness");
    std::fs::create_dir_all(&folder).unwrap();
    let (old, new) = (folder.join("old.m4a"), folder.join("new.m4a"));
    std::fs::write(&old, b"x").unwrap();
    std::fs::write(&new, b"y").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
        .unwrap();
    assert_eq!(agent_tools::purge_audio(&config, 30, None), 1);
    assert!(!old.exists() && new.exists());
}

#[tokio::test]
async fn a_podcast_gives_each_host_a_voice_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::start().await;
    let app = app_with_token(dir.path(), &backend).await;
    let listed = call(&app, "list_voices", json!({})).await;
    let lines: Vec<String> = text_of(&listed).lines().map(str::to_string).collect();
    assert_eq!(&lines[..2], &["pocket:colibri (your voice)", "pocket:galet (Bip)"]);
    let turns = json!([{"speaker": "Max", "text": "Bonjour à tous, bienvenue."},
                       {"speaker": "Léa", "text": "Salut Max ! Alors, quoi de neuf ?"},
                       {"speaker": "Max", "text": "Trois nouvelles aujourd'hui."}]);
    let result = call(&app, "create_podcast", json!({"title": "Le point", "turns": turns})).await;
    assert_eq!(result["isError"], false, "{result}");
    assert!(text_of(&result).contains("Max: pocket:colibri") && text_of(&result).contains("Léa: pocket:galet"));
    // The first host with the agent's voice, the other with another one; turns read in order.
    let pocket: Vec<Value> = backend.with(|s| s.pocket_inputs.iter().map(|b| b["voice"].clone()).collect());
    assert_eq!(pocket, vec![json!("colibri"), json!("galet"), json!("colibri")]);
    // A voice picked by the agent, from list_voices; an unknown one is refused.
    let picked = call(&app, "create_podcast", json!({"turns": turns, "voices": {"Léa": "pocket:lumen"}})).await;
    assert_eq!(picked["isError"], false);
    assert_eq!(backend.with(|s| s.pocket_inputs.last().unwrap()["voice"].clone()), "lumen");
    let bad = call(&app, "create_podcast", json!({"turns": turns, "voices": {"Léa": "pocket:dragon"}})).await;
    assert!(common::refused(&bad) && text_of(&bad).contains("unknown voice"));
    let empty = call(&app, "create_podcast", json!({"turns": [{"speaker": "Max"}]})).await;
    assert!(common::refused(&empty), "{empty}");
}

fn voice(v: &str, kind: &str) -> Dict {
    serde_json::from_value(json!({"voice": v, "kind": kind})).unwrap()
}

#[test]
fn with_a_voice_model_the_hosts_get_its_natural_voices() {
    let dir = tempfile::tempdir().unwrap();
    let mut dict = config_dict(dir.path(), &Urls::default());
    dict["voice_server"] = json!({"url": "http://voices.test"});
    dict["agents"]["Wellness"]["voice"] = json!("pocket:mousse");
    let mut config = parse_config(&dict, None).unwrap();
    let available = vec![
        voice("pocket:mousse", "your voice"),
        voice("server:fr/fr-mascotte-s17", "voice model"),
        voice("server:fr/fr-naturelle-s15", "voice model"),
        voice("server:fr/fr-naturelle-s21", "voice model"),
        voice("pocket:galet", "Bip"),
    ];
    let speakers = vec!["Max".to_string(), "Léa".to_string()];
    let cast = agent_tools::cast_from(&config, &available, &speakers, &IndexMap::new()).unwrap();
    // The agent speaks with a Bip, but a podcast takes the model's natural voices, two different ones.
    assert_eq!(cast["Max"], "server:fr/fr-naturelle-s15");
    assert_eq!(cast["Léa"], "server:fr/fr-naturelle-s21");
    // the person keeps the voice model away from reading: Bips
    config.voice_server.as_mut().unwrap().uses.insert("reading".into(), false);
    let cast = agent_tools::cast_from(&config, &available, &speakers, &IndexMap::new()).unwrap();
    assert_eq!((cast["Max"].as_str(), cast["Léa"].as_str()), ("pocket:mousse", "pocket:galet"));
}

#[tokio::test]
async fn the_agent_reads_and_searches_its_knowledge_pages() {
    let dir = tempfile::tempdir().unwrap();
    let mut dict = config_dict(dir.path(), &Urls::default());
    dict["hermes"] = json!({"bin": "/opt/hermes", "home": dir.path().join(".hermes").to_string_lossy(), "hub_url": "http://127.0.0.1:8642"});
    dict["agents"]["coach"] =
        json!({"display_name": "Coach", "hermes_url": "http://127.0.0.1:8642/p/coach", "hermes_key": "k"});
    let config = parse_config(&dict, None).unwrap();
    let agent: AgentConfig = config.agent(Some("coach")).unwrap().clone();
    let profile = dir.path().join(".hermes/profiles/coach");
    std::fs::create_dir_all(profile.join("knowledge/mail/people")).unwrap();
    std::fs::write(profile.join("knowledge/mail/index.md"), "# Index\n- [Sam](people/sam.md)\n").unwrap();
    std::fs::write(profile.join("knowledge/mail/people/sam.md"), "# Sam\n- 2026-10-18 — Repas chez Sam dimanche\n")
        .unwrap();
    let args = |v: Value| -> Dict { serde_json::from_value(v).unwrap() };
    let text = |d: Dict| Value::Object(d)["content"][0]["text"].as_str().unwrap().to_string();
    use bipbridge::memory_edit::KnowledgeAccess::{Owner, Shared};
    let read = |access, path: &str| {
        agent_tools::knowledge_tool(&config, &agent, "knowledge_read", &args(json!({"path": path})), access).unwrap()
    };
    let search = |access| {
        text(agent_tools::knowledge_tool(&config, &agent, "knowledge_search", &args(json!({"words": "sam"})), access).unwrap())
    };
    std::fs::create_dir_all(profile.join("knowledge/notes")).unwrap();
    std::fs::write(profile.join("knowledge/notes/import.txt"), "Sam import").unwrap();
    std::fs::create_dir_all(profile.join("knowledge/mailing")).unwrap();
    std::fs::write(profile.join("knowledge/mailing/plan.md"), "Sam commun").unwrap();
    assert_eq!(text(read(Owner, "")), "mail/index.md\nmail/people/sam.md\nmailing/plan.md\nnotes/import.txt");
    assert!(text(read(Owner, "mail/people/sam.md")).contains("Repas"));
    assert_eq!(text(read(Owner, "notes/import.txt")), "Sam import");
    let words = args(json!({"words": "repas dimanche"}));
    let found = agent_tools::knowledge_tool(&config, &agent, "knowledge_search", &words, Owner).unwrap();
    assert_eq!(text(found), "mail/people/sam.md: - 2026-10-18 — Repas chez Sam dimanche");
    assert!(search(Owner).contains("Sam import"));
    assert_eq!(read(Owner, "../../outside.md")["isError"], true);

    assert_eq!(text(read(Shared, "")), "mailing/plan.md");
    assert_eq!(text(read(Shared, "mailing/plan.md")), "Sam commun");
    assert_eq!(search(Shared), "mailing/plan.md: Sam commun");
    for path in ["/mail/index.md", "mailing/../mail/people/sam.md", "notes/import.txt"] {
        assert_eq!(read(Shared, path)["isError"], true, "{path}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("mail", profile.join("knowledge/alias")).unwrap();
        assert_eq!(read(Shared, "alias/index.md")["isError"], true);
        assert!(text(read(Owner, "alias/index.md")).starts_with("# Index"));
    }
    let _ = AudioMaker::new; // the type is public for the app
}

#[test]
fn the_tools_version_is_the_pythons() {
    // tools_version() of bridge/bipbridge/agent_tools.py (tests/golden/agent_tools_version.txt), until the Rust bridge's
    // own tools changed: reminders_add's place and `route`, create_page for an infographic and its link to the Carnet
    // (2026-10-22, the Python bridge doesn't have them), start_task, the page kit and map_image (2026-10-22), map_image's
    // live map, line and directions (2026-10-23), upcoming_dates (2026-10-24), mail_attachment and space_estimate (2026-10-28),
    // space_estimate in plain words (2026-10-28), create_podcast's length in minutes (2026-10-30), its 180 words a
    // minute (2026-10-30, release bench), give_file and room_history (2026-10-30), mail_overview and mail_bulk
    // (2026-10-30), map_image finding the places itself (names, area, title, notes; 2026-10-31), map_image's travel and
    // reorder (the way along the streets, 2026-11-01), routine_trigger (routines started by an e-mail or a link,
    // 2026-11-02), routine_schedule (routines on a clock, the bridge's own, 2026-11-03), after_call (what to make once a
    // voice call ends, 2026-11-04), start_task never for a later time (2026-11-04, release bench), mail_bulk's ONE call for
    // several senders (2026-11-04), routine_schedule proposes and asks silent or not (`silent`, 2026-11-06), then makes it
    // at once with the suggestion (2026-11-06 afternoon), reminders_add's time in `due` and no phone named for
    // the steps (2026-11-07), then the Android phone's calendar and the phone asked from (2026-11-07), named in
    // reminders_add's description (2026-11-07 afternoon), reminders_list's `words` and 30 at most (Carnet v2, 2026-11-09),
    // routine_schedule's `create` starting only with the person's yes (2026-11-11, audit PI-6), then without `silent`, its
    // card showing all it will run (2026-11-11, review PI-6-2), page_data and create_page's pages that remember
    // (2026-11-15, page_store.rs), then in whole cents, what people typed as text only, writing only when the person
    // acts (the review of 15/11), mail_search's folders as a person says them, mail_read's Reply-To, mail_draft to the
    // Reply-To without `to` (support mail, 2026-11-17), create_page in the conversation's language (2026-11-19),
    // create_page designing each page for its content, phone first, its layout checked (2026-11-20), then no layout
    // example, totals worked out in the script, starting data in a constant (review and second bench, 2026-11-20),
    // routine_schedule's `until`, `repeat` and `approx` (the task frame, proactive agents part 4, 2026-11-23), create_page's
    // A-page rules: the top the conversation shows, 3 columns, amounts never cut, the best in green (2026-11-27),
    // propose_task gone and start_task with no budget under a hidden limit (1.2, sub-tasks hidden, 2026-11-29),
    // create_page's `keep` and list_pages saying when a page goes (1.2: 7 days without a signet), and create_page /
    // page_data saying pages keep their localStorage and fields by default (1.2, bridge-pages, 2026-11-30), then create_page's
    // three broad rules and its check in dark mode (fix-perso-pages-design, 2026-11-30), then innerHTML fine on pages
    // that remember, cleaned by the kit's guard (fix-page-raw-html, 2026-12-03), then no first name in the examples
    // (create_page's, tell_family's, rename_self's, the Carnet's page; fix-offers-grounded, 2026-12-06), then app_help,
    // the app's help (its topics in its schema: a topic added or renamed changes it too; app-help, 2026-12-07), then
    // app_help's optional `screen` (the button under the reply, agent-opens-screen, 2026-12-09), then tell_person, tell_task
    // and stop_task (tasks without a sub-conversation, 2026-12-09), then after_call for a written answer, links or a
    // search too, called before the promise and announced only on its « Noted » (1.3, 2026-12-14), then start_task
    // keeping short browser interactions in the current turn (1.3, 2026-12-15), then start_task's `purchase` that
    // prepares one app-approved checkout (the payment card never received, 1.3.1, 2026-12-18).
    // Named lists read clock and event routines in full (1.3.1, 2026-12-21).
    // Then start_task for everything done on a website (browser, url, say), tell_task for one just over (1.3.2, 2026-12-23),
    // its instructions never holding a choice the person didn't make (1.3.2, 2026-12-24).
    // Then app_help's screen for every tool, asked first, the card under the reply, the cards' answers quoted, `say` in
    // the person's language (1.3.2, 2026-12-24).
    // Then no example in French, and the language of `say` and of a task's title named (1.3.2, 2026-12-26).
    // Then start_task's instructions never saying to stop before the card (1.3.2, 2026-12-26).
    // Then create_page's 3D exercises, and the Famille topics of app_help (1.3.2, 2026-12-28).
    // Then mail_draft's `files` and `replace` (1.3.3, 2026-12-29).
    // Then routine_schedule's `question` (1.3.3, 2026-12-29).
    // Then two sentences of routine_schedule its answers already say taken out, and mail_draft's « they may send it as it
    // stands » (1.3.3, 2026-12-30).
    // daily_ideas_settings (1.3.1, 2026-12-18) belongs to eligible agents only.
    // It changes their own tool lists and leaves this shared version unchanged.
    assert!(!agent_tools::tools().iter().any(|t| t["name"] == bipbridge::plans::offers::daily::TOOL));
    let expected = include_str!("golden/agent_tools_version.txt").trim();
    assert_eq!(agent_tools::tools_version(), expected);
}

/// Cache audit 2026-11-03 (#1): the tools common to every agent come first in one fixed order (`tools.order_first`,
/// Hermes patch 0022), and the bridge's own common tools are byte-identical for two agents of different kinds and
/// from one start to the next; nothing in the lists follows an agent's history.
#[tokio::test]
async fn the_common_tools_are_the_same_bytes_for_every_agent_and_every_start() {
    use bipbridge::tool_diet::{BRIDGE_PREFIX, COMMON_FIRST};
    let dir = tempfile::tempdir().unwrap();
    let hub = dir.path().join(".hermes");
    // the install's model: the person's own (a model the bridge cannot tell is protected as outside:
    // agent_shared_memory.rs)
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::write(hub.join("config.yaml"), "model:\n  provider: lmstudio\n").unwrap();
    for (name, soul) in [("vie", "Tu es Vie.\n"), ("budget", "Tu es Budget.\n")] {
        std::fs::create_dir_all(hub.join("profiles").join(name)).unwrap();
        std::fs::write(hub.join("profiles").join(name).join("config.yaml"), "model:\n  default: x\n").unwrap();
        std::fs::write(hub.join("profiles").join(name).join("SOUL.md"), soul).unwrap();
    }
    let mut dict = config_dict(dir.path(), &Urls::default());
    dict["hermes"] = json!({"bin": "/opt/hermes", "home": hub.to_string_lossy(), "hub_url": "http://127.0.0.1:8642"});
    dict["agents"]["Vie"] = json!({"hermes_url": "http://127.0.0.1:8642/p/vie", "hermes_key": "k".repeat(32), "category": "wellness"});
    dict["agents"]["Budget"] = json!({"hermes_url": "http://127.0.0.1:8642/p/budget", "hermes_key": "b".repeat(32), "category": "finance"});
    let config = parse_config(&dict, None).unwrap();
    let common = |agent: &str| -> String {
        let tools = agent_tools::tools_for(&config, config.agent(Some(agent)).unwrap());
        assert!(tools.iter().any(|t| t["name"] == bipbridge::plans::offers::daily::TOOL));
        let mine: Vec<&Value> = COMMON_FIRST
            .iter()
            .filter_map(|n| n.strip_prefix(BRIDGE_PREFIX))
            .filter_map(|n| tools.iter().find(|t| t["name"] == n))
            .collect();
        serde_json::to_string(&mine).unwrap()
    };
    let (vie, budget) = (common("vie"), common("budget"));
    assert_eq!(vie, budget, "the same bytes for two kinds of agents");
    assert!(vie.contains("\"create_page\"") && vie.contains("\"start_task\""), "{vie}");
    let run = recording_run(&Default::default());
    agent_tools::register_all(SharedConfig::new(config.clone()), run.clone()).await;
    let read = |name: &str| std::fs::read_to_string(hub.join("profiles").join(name).join("config.yaml")).unwrap();
    let first: Value = serde_yaml::from_str(&read("vie")).unwrap();
    let order: Vec<&str> = first["tools"]["order_first"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(order, COMMON_FIRST, "the fixed order");
    let mut sorted = order.clone();
    sorted.sort();
    assert_eq!(order, sorted, "Hermes' sorted order of their names: any tool added later lands at its sorted place");
    let other: Value = serde_yaml::from_str(&read("budget")).unwrap();
    assert_eq!(first["tools"]["order_first"], other["tools"]["order_first"]);
    // both kinds keep the bridge's common tools in view
    for profile in [&first, &other] {
        let defer: Vec<&str> = profile["tools"]["tool_search"]["defer"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(defer.contains(&"!mcp__bipagents__create_page") && defer.contains(&"!mcp__bipagents__notebook_search"));
    }
    // a second start: the same bytes, the same tools
    let (vie_config, budget_config) = (read("vie"), read("budget"));
    agent_tools::register_all(SharedConfig::new(config.clone()), run).await;
    assert_eq!((read("vie"), read("budget")), (vie_config, budget_config));
    assert_eq!(common("vie"), vie);
}

// -- the session's server stream (GET), mcp_sessions.rs ---------------------------------------------------------------

/// An `initialize` then a `tools/list` in a new session for `token`: the session's id (it has listed its tools).
async fn listed_session(app: &TestApp, token: &str) -> String {
    let init = rpc(app, token, "initialize", json!({}), Some(1), "application/json").await;
    assert_eq!(init.status, 200, "{}", init.text());
    let id = init.header("mcp-session-id").expect("a session id");
    let bearer = format!("Bearer {token}");
    let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}});
    let list = app
        .send_json("POST", "/v1/agent-tools/mcp", &[("authorization", &bearer), ("accept", "application/json"), ("mcp-session-id", &id)], &body)
        .await;
    assert!(list.json()["result"]["tools"].is_array(), "{}", list.text());
    id
}

/// The session's GET stream, open (its body read frame by frame).
async fn open_stream(app: &TestApp, token: &str, session: &str) -> axum::body::Body {
    use tower::ServiceExt;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/agent-tools/mcp")
        .header("authorization", format!("Bearer {token}"))
        .header("accept", "text/event-stream")
        .header("mcp-session-id", session)
        .body(axum::body::Body::empty())
        .unwrap();
    let mut request = request;
    request.extensions_mut().insert(axum::extract::ConnectInfo(app.peer));
    let response = app.app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    response.into_body()
}

/// What the stream does within `wait`: Err(()) nothing (still open), Ok(None) it ended, Ok(Some(text)) it sent.
async fn next_on(body: &mut axum::body::Body, wait: std::time::Duration) -> Result<Option<String>, ()> {
    use http_body_util::BodyExt;
    match tokio::time::timeout(wait, body.frame()).await {
        Err(_) => Err(()),
        Ok(None) => Ok(None),
        Ok(Some(frame)) => {
            let frame = frame.expect("a frame");
            Ok(Some(frame.into_data().map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default()))
        }
    }
}

/// Lab 09/12: an offer place keeps 3 spare profiles, not in `[agents]` until taken. Their stream ended at once
/// (`config.agent` knew no such agent), so each spare's Hermes opened it again about once a second, forever. A
/// spare's stream stays open like an agent's, and still ends on DELETE or when a newer stream of the session opens.
#[tokio::test]
async fn a_spares_stream_stays_open_and_ends_on_delete_or_a_newer_stream() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::start().await;
    let config = config(dir.path(), &backend.urls());
    let spare = bipbridge::agent_pool::new_id();
    let token = "spare-token-for-the-stream-0123456789";
    let mut tokens = IndexMap::new();
    tokens.insert(spare.clone(), agent_tools::digest(token));
    agent_tools::save_tokens(&config, &tokens).unwrap();
    bipbridge::agent_pool::hold(&spare); // a spare being made: its Hermes is served already (agent_pool.rs)
    let app = TestApp::new(config);
    let session = listed_session(&app, token).await;

    let mut first = open_stream(&app, token, &session).await;
    assert_eq!(next_on(&mut first, std::time::Duration::from_millis(1500)).await, Err(()), "a spare's stream stays open");
    // a newer stream of the session: the older one ends
    let mut second = open_stream(&app, token, &session).await;
    assert_eq!(next_on(&mut first, std::time::Duration::from_secs(7)).await, Ok(None), "the older stream ends");
    assert_eq!(next_on(&mut second, std::time::Duration::from_millis(500)).await, Err(()), "the newer one is open");
    // DELETE: the session ends, its stream with it
    let bearer = format!("Bearer {token}");
    let delete = app.request("DELETE", "/v1/agent-tools/mcp", &[("authorization", &bearer), ("mcp-session-id", &session)], None).await;
    assert_eq!(delete.status, 200);
    assert_eq!(next_on(&mut second, std::time::Duration::from_secs(7)).await, Ok(None), "DELETE ends it");
    bipbridge::agent_pool::release(std::slice::from_ref(&spare));
}

/// Lab 09/12: an idle stream woke every 5 s and worked its agent's tool set out again (a quarter of a core at rest
/// on 15 profiles). It now does nothing between pokes, and a poke reaches it at once.
#[tokio::test]
async fn an_idle_stream_works_nothing_out_until_a_poke_which_it_hears_at_once() {
    use bipbridge::mcp_sessions::{worked_out, SESSIONS};
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::start().await;
    let app = app_with_token(dir.path(), &backend).await;
    let session = listed_session(&app, TOKEN).await;
    let mut stream = open_stream(&app, TOKEN, &session).await;
    // its first look (the body runs as it is read)
    assert_eq!(next_on(&mut stream, std::time::Duration::from_millis(200)).await, Err(()));
    // idle past the old 5 s tick: nothing sent, nothing worked out (but for the pokes of the file's other tests)
    let (before, poked) = (worked_out("wellness"), SESSIONS.generation());
    assert_eq!(next_on(&mut stream, std::time::Duration::from_millis(6000)).await, Err(()), "nothing to say");
    let pokes = SESSIONS.generation() - poked;
    assert!(worked_out("wellness") - before <= pokes, "idle: {} worked out for {pokes} pokes", worked_out("wellness") - before);
    // its tools change (another agent of the person's: it may write to it), the configuration pokes: told at once
    let wellness = app.app.state.config().agent(Some("wellness")).cloned().unwrap();
    let old = agent_tools::version_of(&agent_tools::tools_for(&app.app.state.config(), &wellness));
    app.app.state.config.update(|c| {
        let other = AgentConfig { name: "coach".into(), display_name: "Coach".into(), ..Default::default() };
        c.agents.insert("coach".into(), other);
    });
    assert_ne!(agent_tools::version_of(&agent_tools::tools_for(&app.app.state.config(), &wellness)), old, "a new tool set");
    let told = next_on(&mut stream, std::time::Duration::from_millis(500)).await;
    assert!(told.as_ref().is_ok_and(|t| t.as_deref().is_some_and(|t| t.contains("notifications/tools/list_changed"))), "{told:?}");
}

/// The process's CPU time so far (user + system), in seconds.
fn cpu_seconds() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
    t(usage.ru_utime) + t(usage.ru_stime)
}

/// Bench (lab 09/12, idle CPU of a place): 16 agents × 5 idle sessions' streams, 30 s; the process's CPU time.
/// `cargo test --release --test tools-knowledge_agent_tools idle_streams_bench -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn idle_streams_bench() {
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::start().await;
    let config = config(dir.path(), &backend.urls());
    let mut tokens = IndexMap::new();
    let names: Vec<String> = (1..=16).map(|i| format!("bench{i:02}")).collect();
    for name in &names {
        tokens.insert(name.clone(), agent_tools::digest(&format!("bench-token-{name}-0123456789abcdef")));
    }
    agent_tools::save_tokens(&config, &tokens).unwrap();
    let app = TestApp::new(config);
    app.app.state.config.update(|c| {
        for name in &names {
            c.agents.insert(name.clone(), AgentConfig { name: name.clone(), display_name: name.clone(), ..Default::default() });
        }
    });
    let mut streams = Vec::new();
    for name in &names {
        let token = format!("bench-token-{name}-0123456789abcdef");
        for _ in 0..5 {
            let session = listed_session(&app, &token).await;
            let mut body = open_stream(&app, &token, &session).await;
            streams.push(tokio::spawn(async move {
                use http_body_util::BodyExt;
                while let Some(Ok(_)) = body.frame().await {}
            }));
        }
    }
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let (cpu, worked) = (cpu_seconds(), names.iter().map(|n| bipbridge::mcp_sessions::worked_out(n)).sum::<u64>());
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    let worked = names.iter().map(|n| bipbridge::mcp_sessions::worked_out(n)).sum::<u64>() - worked;
    println!("BENCH {} idle streams, 30 s: CPU {:.3} s, tool sets worked out {worked}", streams.len(), cpu_seconds() - cpu);
}


/// Review 10/12: what a session lists is the agent's print from then on, never one kept up to SAFETY_SECONDS from
/// before (each list was followed by a spurious list_changed when a clock- or file-driven tool had changed).
#[tokio::test]
async fn a_list_is_the_agents_print_from_then_on() {
    use bipbridge::mcp_sessions::{fingerprint, listed_now};
    let dir = tempfile::tempdir().unwrap();
    let backend = FakeBackend::start().await;
    let app = app_with_token(dir.path(), &backend).await;
    let config = app.app.state.config();
    let wellness = config.agent(Some("wellness")).cloned().unwrap();
    let kept = fingerprint(&config, &wellness);
    let generation = bipbridge::mcp_sessions::SESSIONS.generation();
    listed_now(&config, &wellness, "what-it-was-just-given", generation);
    assert_eq!(fingerprint(&config, &wellness), "what-it-was-just-given");
    assert_ne!(kept, "what-it-was-just-given");
    // re-check 10/12: a poke between reading the generation and the list: the list is not kept as the new print
    let before = bipbridge::mcp_sessions::SESSIONS.generation();
    bipbridge::mcp_sessions::poke();
    listed_now(&config, &wellness, "listed-before-the-poke", before);
    assert_ne!(fingerprint(&config, &wellness), "listed-before-the-poke");
}
