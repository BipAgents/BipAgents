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
    let entry = agent_prepare::Entry { id: lea.name.clone(), make: None, before: vec![], after: vec![], failed: 0 };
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
    let gone = agent_prepare::Entry { id: "agent_deadbeef".into(), make: None, before: vec![], after: vec![], failed: 0 };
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

// From the review of e708c9cf3 (2/12, briefs/review-creation-agent-1-2.md): the start's clean-up and the pool.

fn marked(p: &Place, id: &str) -> bool {
    p.root.join(".hermes/profiles").join(id).join(agents_admin::MAKING_MARK).exists()
}

fn deleted(p: &Place, id: &str) -> bool {
    p.commands.lock().unwrap().iter().any(|c| c.iter().any(|a| a == "delete") && c.iter().any(|a| a == id))
}

/// R1. A spare whose batch was cut (mark, half a profile, not in the pool) is still removed at start; the pooled
/// spare with the old (1.1) mark is kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_spare_is_removed_at_start_the_pooled_one_kept() {
    let p = place(&["agent_aa000001"], Duration::from_millis(10), Duration::ZERO).await;
    let profiles = p.root.join(".hermes/profiles");
    std::fs::write(profiles.join("agent_aa000001").join(agents_admin::MAKING_MARK), b"").unwrap();
    std::fs::create_dir_all(profiles.join("agent_bb000002")).unwrap();
    std::fs::write(profiles.join("agent_bb000002").join(agents_admin::MAKING_MARK), b"").unwrap();
    agents_admin::discard_all_unfinished(p.shared.clone(), p.run.clone()).await;
    assert!(deleted(&p, "agent_bb000002"), "the cut spare removed: {:?}", p.commands.lock().unwrap());
    // (the fake `hermes profile delete` removes nothing: the command run is what counts)
    assert!(!deleted(&p, "agent_aa000001"));
    assert_eq!(bipbridge::agent_pool::spares(&p.shared.get()).len(), 1);
}

/// R2. A spare listed in the pool but broken (no config.yaml) is never handed out, and is removed by the refill's
/// clean-up once the pool file was rewritten without it.
#[tokio::test(flavor = "multi_thread")]
async fn a_broken_listed_spare_is_never_taken_and_goes_later() {
    let p = place(&["agent_cc000003", "agent_dd000004"], Duration::from_millis(10), Duration::ZERO).await;
    let profiles = p.root.join(".hermes/profiles");
    std::fs::remove_file(profiles.join("agent_cc000003/config.yaml")).unwrap();
    std::fs::write(profiles.join("agent_cc000003").join(agents_admin::MAKING_MARK), b"").unwrap();
    agents_admin::discard_all_unfinished(p.shared.clone(), p.run.clone()).await;
    let config = p.shared.get();
    assert!(bipbridge::agent_pool::pooled(&config).contains("agent_cc000003"), "still listed, kept at start");
    let taken = bipbridge::agent_pool::take(&config).expect("one usable");
    assert_eq!(taken.id, "agent_dd000004", "never the broken one");
    assert!(!bipbridge::agent_pool::pooled(&config).contains("agent_cc000003"), "dropped from the file");
    assert_eq!(bipbridge::agent_pool::abandoned(&config), vec!["agent_cc000003".to_string()]);
    bipbridge::agent_pool::discard_abandoned(&config, &p.run).await;
    assert!(deleted(&p, "agent_cc000003"));
    bipbridge::agent_pool::release(&[taken.id]);
}

/// R4. Upgrade 1.1 -> 1.2: a spare made by 1.1 (pooled, mark still there) survives the start and is usable: taken,
/// its mark off, listed; a new start then keeps the agent.
#[tokio::test(flavor = "multi_thread")]
async fn a_spare_made_by_1_1_is_kept_and_usable() {
    let p = place(&["agent_ee000005"], Duration::from_millis(10), Duration::ZERO).await;
    let profiles = p.root.join(".hermes/profiles");
    std::fs::write(profiles.join("agent_ee000005").join(agents_admin::MAKING_MARK), b"").unwrap();
    agents_admin::discard_all_unfinished(p.shared.clone(), p.run.clone()).await;
    assert!(!deleted(&p, "agent_ee000005"));
    let http = reqwest::Client::new();
    let lea = agents_admin::create_agent(&p.shared, &new("Léa"), &http, &p.run).await.unwrap();
    assert_eq!(lea.name, "agent_ee000005");
    assert!(!marked(&p, "agent_ee000005"), "mark taken off when taken");
    until("prepared", Duration::from_secs(10), || !SESSIONS.preparing(&lea.name)).await;
    agents_admin::discard_all_unfinished(p.shared.clone(), p.run.clone()).await;
    assert!(!deleted(&p, "agent_ee000005"));
    assert!(p.shared.get().agents.contains_key("agent_ee000005"));
}

/// R5. Spares made by a refill enter the pool without the mark, and a start then keeps them all.
#[tokio::test(flavor = "multi_thread")]
async fn refilled_spares_lose_the_mark_and_survive_a_start() {
    let p = place(&["agent_ff000006"], Duration::from_millis(10), Duration::ZERO).await;
    p.shared.update(|c| c.place_spare_agents = Some(3));
    let http = reqwest::Client::new();
    let made = bipbridge::agent_pool::refill(&p.shared, &http, &p.run).await;
    assert_eq!(made.len(), 2, "two made");
    let pooled = bipbridge::agent_pool::pooled(&p.shared.get());
    for id in &made {
        assert!(pooled.contains(id));
        assert!(!marked(&p, id), "{id} still marked in the pool");
    }
    agents_admin::discard_all_unfinished(p.shared.clone(), p.run.clone()).await;
    assert!(made.iter().all(|id| !deleted(&p, id)));
    assert_eq!(bipbridge::agent_pool::spares(&p.shared.get()).len(), 3);
}

/// The start: the clean-up first, then the refill (agent_pool.rs `clean_then_refill`): a spare cut short goes, the
/// pooled one stays, and the pool is made up again; and a spare held by this bridge (being made, or taken) is never
/// removed by the clean-up (review m1).
#[tokio::test(flavor = "multi_thread")]
async fn a_start_cleans_up_then_makes_the_pool_up() {
    let p = place(&["agent_a1000007"], Duration::from_millis(10), Duration::ZERO).await;
    p.shared.update(|c| c.place_spare_agents = Some(2));
    let profiles = p.root.join(".hermes/profiles");
    std::fs::write(profiles.join("agent_a1000007").join(agents_admin::MAKING_MARK), b"").unwrap();
    std::fs::create_dir_all(profiles.join("agent_b2000008")).unwrap();
    std::fs::write(profiles.join("agent_b2000008").join(agents_admin::MAKING_MARK), b"").unwrap();
    std::fs::create_dir_all(profiles.join("agent_c3000009")).unwrap();
    std::fs::write(profiles.join("agent_c3000009").join(agents_admin::MAKING_MARK), b"").unwrap();
    bipbridge::agent_pool::hold("agent_c3000009");
    bipbridge::agent_pool::clean_then_refill(p.shared.clone(), reqwest::Client::new(), p.run.clone()).await;
    assert!(deleted(&p, "agent_b2000008"), "the spare cut short removed");
    assert!(!deleted(&p, "agent_a1000007"), "the pooled spare kept");
    assert!(!deleted(&p, "agent_c3000009"), "the spare held by this bridge kept");
    until("pool made up", Duration::from_secs(20), || bipbridge::agent_pool::spares(&p.shared.get()).len() == 2).await;
    bipbridge::agent_pool::release(&["agent_c3000009".to_string()]);
}

/// 7/12 public CI: one flag for the whole process said « a refill runs »; another test's refill, running or cut short
/// with its runtime, left `a_start_cleans_up_then_makes_the_pool_up`'s pool unfilled for good. A place's refill waits
/// for its own only, and one cut short never stops the next.
#[test]
fn a_refill_elsewhere_or_cut_short_never_stops_the_next() {
    let runtime = || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (main, cut) = (runtime(), runtime());
    // A: its `hermes profile create` never ends; its refill runs on a runtime cut below
    let a = main.block_on(place(&["agent_d4000010"], Duration::from_millis(10), Duration::from_secs(3600)));
    a.shared.update(|c| c.place_spare_agents = Some(3));
    cut.block_on(bipbridge::agent_pool::clean_then_refill(a.shared.clone(), reqwest::Client::new(), a.run.clone()));
    let pool_a = || bipbridge::agent_pool::spares(&a.shared.get()).len();
    main.block_on(async {
        until("A's refill under way", Duration::from_secs(20), || {
            a.commands.lock().unwrap().iter().any(|c| c.join(" ").contains(" profile create "))
        })
        .await;
        let b = place(&["agent_e5000011"], Duration::from_millis(10), Duration::ZERO).await;
        b.shared.update(|c| c.place_spare_agents = Some(2));
        bipbridge::agent_pool::clean_then_refill(b.shared.clone(), reqwest::Client::new(), b.run.clone()).await;
        until("B's pool made up while A's refill runs", Duration::from_secs(20), || {
            bipbridge::agent_pool::spares(&b.shared.get()).len() == 2
        })
        .await;
    });
    assert_eq!(pool_a(), 1, "A's refill ended: the test proves nothing");
    // its refill dropped with it (its workers gone before this returns)
    cut.shutdown_timeout(Duration::from_secs(10));
    let quick = fake_hermes(a.root.join(".hermes"), a.created.clone(), a.commands.clone(), Duration::ZERO);
    main.block_on(async {
        bipbridge::agent_pool::refill_soon(&a.shared, &reqwest::Client::new(), &quick);
        until("A's pool made up after its refill was cut", Duration::from_secs(20), || pool_a() == 3).await;
    });
}

/// 2/12 lab (Bip's burst of 10, 40 agents): the spares' queue ended first and mounted every agent's shared folders
/// while the profiles of the burst were still being made; each agent's config written made its Hermes rebuild it
/// (~2 s each, one at a time), and the new profiles were served only after all of them (61 s). The shared folders are
/// mounted once, by the last queue of the place to end.
#[tokio::test(flavor = "multi_thread")]
async fn the_shared_folders_are_mounted_once_both_queues_of_a_burst_are_done() {
    let p = place(&["agent_5f607182"], Duration::from_millis(100), Duration::from_millis(700)).await;
    // agents with a sandbox share their folders (shares.rs `why_not`): the hub's setting, cloned into each profile
    let home = p.root.join(".hermes");
    for config in [home.join("config.yaml"), home.join("profiles/agent_5f607182/config.yaml")] {
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{text}terminal:\n  backend: docker\n")).unwrap();
    }
    // a place whose reads were mounted before (none then): the first pass ever only notes them (shares.rs `sync_held`)
    bipbridge::rules::change(&p.shared.get(), |r| r.applied_reads = Some(Vec::new())).unwrap();
    let http = reqwest::Client::new();
    let made = agents_admin::create_agents(&p.shared, &[new("Cuisine"), new("Jardin")], &http, &p.run).await;
    let ids: Vec<String> = made.into_iter().map(|m| m.unwrap().name).collect();
    let (spare, other) = (ids[0].clone(), ids[1].clone());
    assert_eq!(spare, "agent_5f607182");
    let env = p.root.join(".hermes/profiles").join(&spare).join(".env");
    let mounted = || std::fs::read_to_string(&env).unwrap_or_default().contains("TERMINAL_DOCKER_VOLUMES");
    until("the spare prepared", Duration::from_secs(10), || !SESSIONS.preparing(&spare)).await;
    // the other one still being made (its `hermes` commands take 0.7 s each)
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(SESSIONS.preparing(&other), "{other} made already: the test proves nothing");
    assert!(!mounted(), "the spare's shared folders mounted while {other} was still made");
    until("all prepared", Duration::from_secs(30), || !SESSIONS.preparing(&other)).await;
    until("mounted once both are done", Duration::from_secs(10), mounted).await;
    let text = std::fs::read_to_string(&env).unwrap();
    assert!(text.contains(&format!("/lecture/{other}:ro")), "{other}'s folder not read by the spare: {text}");
}

/// An upgrade can leave both a listed spare and a half-made one. Neither belongs to
/// the next native creation, even when the offer explicitly requested a pool.
#[tokio::test]
async fn native_creation_leaves_old_spares_and_returns_ready() {
    use bipbridge::agent_pool;
    let p = place(&["agent_8abc1234"], Duration::ZERO, Duration::ZERO).await;
    p.shared.update(|c| {
        c.cloud = true;
        c.hermes.rust_agent = true;
        c.place_spare_agents = Some(3);
    });
    let profiles = p.root.join(".hermes/profiles");
    let orphan = profiles.join("agent_abcde789");
    std::fs::create_dir(&orphan).unwrap();
    std::fs::write(orphan.join(agents_admin::MAKING_MARK), "").unwrap();
    std::fs::write(orphan.join("config.yaml"), "# keep").unwrap();
    let pool = p.root.join(agent_pool::POOL_FILE);
    let bytes = std::fs::read(&pool).unwrap();
    let http = reqwest::Client::new();
    agent_pool::clean_then_refill(p.shared.clone(), http.clone(), p.run.clone()).await;
    assert!(orphan.join(agents_admin::MAKING_MARK).exists());
    assert_eq!(agent_pool::wanted(&p.shared.get()), 0);
    assert!(agent_pool::take(&p.shared.get()).is_none());
    assert!(agent_pool::refill(&p.shared, &http, &p.run).await.is_empty());
    let one = agents_admin::create_agent(&p.shared, &new("Lilas"), &http, &p.run).await.unwrap();
    let team = agents_admin::create_agents(&p.shared, &[new("Iris"), new("Rose")], &http, &p.run).await;
    for (a, id) in [one, team[0].as_ref().unwrap().clone(), team[1].as_ref().unwrap().clone()]
        .iter().zip(["lilas", "iris", "rose"])
    {
        assert_eq!(a.name, id);
        assert!(profiles.join(id).join("state.db").is_file());
        assert!(std::fs::read_to_string(profiles.join(id).join(".env")).unwrap().contains(&a.hermes_key));
        assert!(!SESSIONS.preparing(id));
    }
    assert!(agent_prepare::read(&p.shared.get()).is_empty());
    assert_eq!(std::fs::read(pool).unwrap(), bytes);
    assert!(p.commands.lock().unwrap().is_empty());
    assert!(p.reloads.lock().unwrap().is_empty());
    p.shared.update(|c| c.hermes.rust_agent = false);
    assert_eq!(agent_pool::wanted(&p.shared.get()), 3);
    assert_eq!(agent_pool::take(&p.shared.get()).unwrap().id, "agent_8abc1234");
}

/// An old, journalled creation is still a real agent, even after switching engines.
#[tokio::test]
async fn native_creation_resumes_previously_queued_profiles() {
    let p = place(&[], Duration::ZERO, Duration::ZERO).await;
    p.shared.update(|c| c.hermes.rust_agent = true);
    let planned = agents_admin::plan_agent(&p.shared.get(), &new("Sureau")).unwrap();
    let agent = agents_admin::hub_agent(&p.shared.get(), &planned.profile, &planned.name, "old-reserved-key");
    agents_admin::reserve_agent(&p.shared, &agent).unwrap();
    let id = agent.name;
    let entry = agent_prepare::Entry { id: id.clone(), make: Some(planned), before: vec![], after: vec![], failed: 0 };
    std::fs::write(p.root.join(agent_prepare::FILE), serde_json::to_vec(&vec![entry]).unwrap()).unwrap();
    agent_prepare::resume(&p.shared, &reqwest::Client::new(), &p.run);
    assert!(SESSIONS.preparing(&id));
    until("resumed", Duration::from_secs(8), || agent_prepare::read(&p.shared.get()).is_empty()).await;
    assert!(!SESSIONS.preparing(&id));
    let folder = p.root.join(".hermes/profiles").join(id);
    assert!(folder.join("state.db").is_file());
    assert!(std::fs::read_to_string(folder.join(".env")).unwrap().contains("old-reserved-key"));
    assert!(p.commands.lock().unwrap().is_empty());
}
