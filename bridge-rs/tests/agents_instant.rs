//! Agents made at once, prepared right after (agent_prepare.rs; Alex, 2/12: « créer l'agent instantanément et après
//! mettre à jour pendant que la personne commence à taper ou à parler à l'agent »; « Bip peut en créer 5, 6 ou même 10
//! à la fois »). A fake gateway (HTTP, and its control socket answering `reload-plugins` slowly, as a busy Hermes
//! 0.23.5 does) and a fake `hermes` whose commands take their time.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Path as UrlPath;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use bipbridge::agent_prepare;
use bipbridge::agents_admin::{self, NewAgent, Run};
use bipbridge::config::{parse_config, SharedConfig};
use bipbridge::hermes::HermesClient;
use bipbridge::mcp_sessions::SESSIONS;
use common::{config_dict, Urls};
use serde_json::{json, Value};

type Seen = Arc<Mutex<Vec<(String, Instant)>>>;

struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
    shared: SharedConfig,
    run: Run,
    /// `reload-plugins` answered, by profile.
    reloads: Seen,
    /// A turn's chat the gateway got, by profile.
    chats: Seen,
    /// `profile create` done, by profile.
    created: Seen,
    /// Every `hermes` command run.
    commands: Arc<Mutex<Vec<Vec<String>>>>,
}

fn seen(list: &Seen, who: &str) -> Option<Instant> {
    list.lock().unwrap().iter().find(|(w, _)| w == who).map(|(_, at)| *at)
}

/// The gateway's control socket (hermes_control.rs): `reload-plugins` answered after `delay`.
fn control_socket(home: &Path, delay: Duration, reloads: Seen) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let listener = tokio::net::UnixListener::bind(home.join("gateway.sock")).unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let reloads = reloads.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                let _ = tokio::io::BufReader::new(read).read_line(&mut line).await;
                let asked: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                if asked["verb"] == "reload-plugins" {
                    tokio::time::sleep(delay).await;
                    let profile = asked["params"]["home"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
                    reloads.lock().unwrap().push((profile, Instant::now()));
                }
                let _ = write.write_all(b"{\"ok\": true, \"result\": {\"reloaded\": true}}\n").await;
            });
        }
    });
}

/// A fake `hermes`: `profile create` clones the hub's folder (noted with its time), each command taking `delay`.
fn fake_hermes(home: PathBuf, created: Seen, commands: Arc<Mutex<Vec<Vec<String>>>>, delay: Duration) -> Run {
    Arc::new(move |args: Vec<String>, _env| {
        let (home, created) = (home.clone(), created.clone());
        commands.lock().unwrap().push(args.clone());
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            if args.get(1..3) == Some(&["profile".to_string(), "create".to_string()][..]) {
                let folder = home.join("profiles").join(&args[3]);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::copy(home.join("config.yaml"), folder.join("config.yaml")).unwrap();
                std::fs::copy(home.join(".env"), folder.join(".env")).unwrap();
                created.lock().unwrap().push((args[3].clone(), Instant::now()));
            }
            Ok(String::new())
        })
    })
}

/// A place with Bip and `spares` spare agents; its gateway reloads a profile's tools in `reload`, each `hermes`
/// command takes `command`.
async fn place(spares: &[&str], reload: Duration, command: Duration) -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let chats: Seen = Arc::default();
    let heard = chats.clone();
    let gateway = common::spawn_fake(
        Router::new()
            .route("/p/{profile}/v1/capabilities", get(|| async { Json(json!({})) }))
            .route(
                "/p/{profile}/api/sessions/{session}/chat",
                post(move |UrlPath((profile, _session)): UrlPath<(String, String)>| {
                    let heard = heard.clone();
                    async move {
                        heard.lock().unwrap().push((profile, Instant::now()));
                        Json(json!({"message": {"content": "Bien reçu."}}))
                    }
                }),
            )
            .fallback(any(|| async { (axum::http::StatusCode::CREATED, Json(json!({"id": "s1"}))) })),
    )
    .await;
    let home = root.join(".hermes");
    std::fs::create_dir_all(home.join("profiles")).unwrap();
    std::fs::write(home.join("config.yaml"), "model:\n  provider: lmstudio\n  default: qwen3\n").unwrap();
    std::fs::write(home.join(".env"), "API_SERVER_ENABLED=true\n").unwrap();
    let path = root.join("bridge.toml");
    std::fs::write(&path, "# bridge config\n").unwrap();
    let mut d = config_dict(&root, &Urls::default());
    d["hermes"]["bin"] = json!("/opt/hermes");
    d["hermes"]["home"] = json!(home.to_string_lossy());
    d["hermes"]["hub_url"] = json!(gateway);
    d["agents"] = json!({"Bip": {"hermes_url": format!("{gateway}/p/bip"), "hermes_key": "b".repeat(32)}});
    let mut config = parse_config(&d, Some(&path.to_string_lossy())).unwrap();
    config.place_spare_agents = Some(spares.len().max(1));
    let mut pool = Vec::new();
    for id in spares {
        let folder = home.join("profiles").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(home.join("config.yaml"), folder.join("config.yaml")).unwrap();
        std::fs::copy(home.join(".env"), folder.join(".env")).unwrap();
        pool.push(json!({"id": id, "key": format!("{id}-key-0123456789abcdefghijkl")}));
    }
    std::fs::write(root.join("spare-agents.json"), Value::Array(pool).to_string()).unwrap();
    let reloads: Seen = Arc::default();
    control_socket(&home, reload, reloads.clone());
    let created: Seen = Arc::default();
    let commands: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let run = fake_hermes(home.clone(), created.clone(), commands.clone(), command);
    Place { _dir: dir, root, shared: SharedConfig::new(config), run, reloads, chats, created, commands }
}

async fn until(what: &str, limit: Duration, check: impl Fn() -> bool) {
    let deadline = Instant::now() + limit;
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn new(name: &str) -> NewAgent {
    NewAgent { name: name.into(), kind: Some("daily".into()), lang: Some("fr".into()), ..Default::default() }
}

/// A spare taken: the creation answers before its gateway reloads its tools (2 s here); the person's first message,
/// sent at once, is kept and goes once the agent is ready, and is answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_agent_answers_at_once_and_its_first_message_waits_for_its_preparation() {
    let p = place(&["agent_0a1b2c3d"], Duration::from_secs(2), Duration::from_millis(300)).await;
    let http = reqwest::Client::new();
    let started = Instant::now();
    let lea = agents_admin::create_agent(&p.shared, &new("Léa"), &http, &p.run).await.unwrap();
    let answered = started.elapsed();
    assert_eq!((lea.name.as_str(), lea.display_name.as_str()), ("agent_0a1b2c3d", "Léa"));
    assert!(answered < Duration::from_secs(1), "answered after {answered:?}: its tools take 2 s to reload");
    assert!(p.shared.get().agents.contains_key(&lea.name), "listed at once");
    assert!(SESSIONS.preparing(&lea.name), "prepared right after");
    assert_eq!(agent_prepare::read(&p.shared.get()).len(), 1, "noted for the next start");
    let agent = p.shared.get().agents[&lea.name].clone();
    let reply = HermesClient::new(http.clone()).session_chat(&agent, "s1", "Bonjour", None, 30.0).await.unwrap();
    assert_eq!(reply, "Bien reçu.");
    let (reloaded, chatted) = (seen(&p.reloads, &lea.name).expect("reloaded"), seen(&p.chats, &lea.name).expect("chat"));
    assert!(chatted >= reloaded, "its first message went before its tools");
    assert!(chatted.duration_since(started) >= Duration::from_secs(2), "kept while it was prepared");
    until("prepared", Duration::from_secs(10), || !SESSIONS.preparing(&lea.name)).await;
    until("no longer noted", Duration::from_secs(10), || agent_prepare::read(&p.shared.get()).is_empty()).await;
    assert!(!p.root.join(agent_prepare::FILE).exists());
}

/// A bridge stopped while an agent was prepared: at the next start the agent is held again and prepared, and its
/// turns wait meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_preparation_cut_by_a_stop_is_finished_at_the_next_start() {
    let p = place(&["agent_1b2c3d4e"], Duration::from_millis(800), Duration::from_millis(100)).await;
    let http = reqwest::Client::new();
    let lea = agents_admin::create_agent(&p.shared, &new("Léa"), &http, &p.run).await.unwrap();
    until("first preparation over", Duration::from_secs(10), || !SESSIONS.preparing(&lea.name)).await;
    // as a stop would leave it: still noted, nothing held in this new process
    let entry = agent_prepare::Entry { id: lea.name.clone(), make: None, before: vec![] };
    std::fs::write(p.root.join(agent_prepare::FILE), serde_json::to_vec(&vec![entry]).unwrap()).unwrap();
    p.reloads.lock().unwrap().clear();
    agent_prepare::resume(&p.shared, &http, &p.run);
    assert!(SESSIONS.preparing(&lea.name), "held again at start");
    let agent = p.shared.get().agents[&lea.name].clone();
    let reply = HermesClient::new(http.clone()).session_chat(&agent, "s2", "Tu es là ?", None, 30.0).await.unwrap();
    assert_eq!(reply, "Bien reçu.");
    let reloaded = seen(&p.reloads, &lea.name).expect("its tools reloaded again");
    assert!(p.chats.lock().unwrap().iter().any(|(w, at)| w == &lea.name && *at >= reloaded));
    until("prepared again", Duration::from_secs(10), || agent_prepare::read(&p.shared.get()).is_empty()).await;
    // an entry whose agent is gone is dropped
    let gone = agent_prepare::Entry { id: "agent_deadbeef".into(), make: None, before: vec![] };
    std::fs::write(p.root.join(agent_prepare::FILE), serde_json::to_vec(&vec![gone]).unwrap()).unwrap();
    agent_prepare::resume(&p.shared, &http, &p.run);
    assert!(!SESSIONS.preparing("agent_deadbeef") && agent_prepare::read(&p.shared.get()).is_empty());
}

/// A burst (a team Bip makes): five agents, two spares. Every creation answers at once; the three no spare was left
/// for are listed at once and made right after; a message to each, sent at once, is kept and delivered once, after
/// its agent is ready.
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_agents_answers_at_once_and_every_first_message_is_delivered() {
    let p = place(&["agent_2c3d4e5f", "agent_3d4e5f60"], Duration::from_millis(500), Duration::from_millis(300)).await;
    let http = reqwest::Client::new();
    let names = ["Cuisine", "Jardin", "Sport", "Voyage", "Budget"];
    let bodies: Vec<NewAgent> = names.iter().map(|n| new(n)).collect();
    let started = Instant::now();
    let made = agents_admin::create_agents(&p.shared, &bodies, &http, &p.run).await;
    let answered = started.elapsed();
    assert!(answered < Duration::from_millis(1500), "five answered after {answered:?}");
    let ids: Vec<String> = made.into_iter().map(|m| m.unwrap().name).collect();
    assert_eq!(ids.len(), 5);
    assert_eq!(ids.iter().filter(|id| id.starts_with("agent_")).count(), 2, "{ids:?}");
    let config = p.shared.get();
    for id in &ids {
        assert!(config.agents.contains_key(id), "{id} listed at once");
        assert!(SESSIONS.preparing(id), "{id} prepared right after");
    }
    // Bip's instructions to each, at once
    let hermes = HermesClient::new(http.clone());
    let sends = ids.iter().map(|id| {
        let (hermes, agent) = (hermes.clone(), config.agents[id].clone());
        async move { hermes.session_chat(&agent, "s1", "Voici ta mission.", None, 60.0).await }
    });
    for reply in futures::future::join_all(sends).await {
        assert_eq!(reply.unwrap(), "Bien reçu.");
    }
    for id in &ids {
        let chats: Vec<Instant> = p.chats.lock().unwrap().iter().filter(|(w, _)| w == id).map(|(_, at)| *at).collect();
        assert_eq!(chats.len(), 1, "{id}: delivered once");
        let ready = if id.starts_with("agent_") {
            seen(&p.reloads, id).expect("its tools reloaded")
        } else {
            seen(&p.created, id).expect("its profile made")
        };
        assert!(chats[0] >= ready, "{id}: its message went before it was ready");
    }
    until("all prepared", Duration::from_secs(30), || ids.iter().all(|id| !SESSIONS.preparing(id))).await;
    until("none noted", Duration::from_secs(10), || agent_prepare::read(&p.shared.get()).is_empty()).await;
}

/// 2/12 lab: a spare kept the mark of a creation under way, and each start of the bridge (every update wave) removed
/// the whole pool as « unfinished ». A spare of the pool is never removed.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_of_the_bridge_keeps_the_spares_of_the_pool() {
    let p = place(&["agent_4e5f6071"], Duration::from_millis(10), Duration::ZERO).await;
    let config = p.shared.get();
    let profiles = std::path::PathBuf::from(agents_admin::install_home(&config)).join("profiles");
    std::fs::write(profiles.join("agent_4e5f6071").join(agents_admin::MAKING_MARK), b"").unwrap();
    agents_admin::discard_all_unfinished(p.shared.clone(), p.run.clone()).await;
    let deleted = p.commands.lock().unwrap().iter().any(|c| c.iter().any(|a| a == "delete") && c.iter().any(|a| a == "agent_4e5f6071"));
    assert!(!deleted, "the spare's profile deleted: {:?}", p.commands.lock().unwrap());
    assert!(profiles.join("agent_4e5f6071/config.yaml").is_file(), "the spare is kept");
    assert_eq!(bipbridge::agent_pool::spares(&p.shared.get()).len(), 1);
}
