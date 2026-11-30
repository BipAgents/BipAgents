//! « Télécharger mes données » (data_export, 26/11): the archive the person downloads from the app. What it holds,
//! that no secret of the place is ever in it (each kind tried), that a link an agent or a sandbox put is never
//! followed, that a big place comes in parts written as they are sent, and who may ask for it (the app's key, one
//! archive at a time).

mod common;

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use bipbridge::config::parse_config;
use bipbridge::data_export::{self, plan};
use common::{auth, config_dict, TestApp, Urls, BRIDGE_KEY};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const HERMES_KEY: &str = "hermes-key-of-vie-SECRET-0123456789";
/// Every secret planted around the place: none may be in the archive, whatever its kind.
const SECRETS: [(&str, &str); 14] = [
    ("the bridge's key", BRIDGE_KEY),
    ("the agent's Hermes key", HERMES_KEY),
    ("Hermes' .env (profile)", "sk-or-ENV-SECRET-profile"),
    ("Hermes' .env (hub)", "sk-or-ENV-SECRET-hub"),
    ("Hermes' auth.json", "AUTH-JSON-TOKEN-SECRET"),
    ("Hermes' config.yaml", "CONFIG-YAML-APIKEY-SECRET"),
    ("a mailbox password", "MAILBOX-PASSWORD-SECRET"),
    ("the backup key", "BACKUP-KEY-SECRET"),
    ("the vault", "VAULT-ITEM-PASSWORD-SECRET"),
    ("an agent's Hermes vault", "HERMES-VAULT-CARD-SECRET"),
    ("a browser session", "BROWSER-COOKIE-SESSION-SECRET"),
    ("a connector's secret", "CONNECTOR-TOKEN-SECRET"),
    ("a file behind a link", "LINKED-SSH-KEY-SECRET"),
    ("a secret-looking file in a folder taken", "TOKEN-FILE-IN-UPLOADS-SECRET"),
];

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn write(path: &Path, text: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A place in a folder of the home (what the archive may take is below the home only).
struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
    profile: PathBuf,
    data: PathBuf,
}

/// A Hermes store with the person's main conversation (a photo, a document sent, a file the agent made), a side
/// conversation and a routine's run (hidden).
fn conversations(profile: &Path) {
    let golden = include_str!("golden/hermes_state_schema.sql")
        .replace("REFERENCES system_prompts(hash)", "REFERENCES sessions(id)");
    let db = rusqlite::Connection::open(profile.join("state.db")).unwrap();
    db.execute_batch(&golden).unwrap();
    db.execute_batch(
        "INSERT INTO sessions (id, source, title, started_at, ended_at, hidden) VALUES
            ('api_main', 'api_server', 'Bot Chat', 1762117000, 1762200000, 0),
            ('api_side', 'api_server', 'Vacances à Lisbonne', 1762336800, 1762336900, 0),
            ('cron_r1_20251104_0700', 'cron', 'Le point du matin', 1762236000, 1762236100, 1);",
    )
    .unwrap();
    let photo = format!("data:image/png;base64,{}", base64_of(b"PNG-PHOTO-BYTES-OF-THE-PERSON"));
    let parts = json!([{"type": "text", "text": "Voilà la photo du tableau"},
                       {"type": "image_url", "image_url": {"url": photo}}]);
    let rows: Vec<(&str, &str, String, f64, &str)> = vec![
        ("api_main", "user", format!("\u{0}json:{parts}"), 1762117081.0, "u1"),
        ("api_main", "assistant", "Bien reçu, je l'ai rangé.".into(), 1762117089.0, "u2"),
        ("api_main", "user",
         "Voici le devis.\n[Pièce jointe : devis.pdf (application/pdf, 12 Ko) → /home/hermes/.hermes/profiles/vie/uploads/2025-11/0a1b2c3d4e5f-devis.pdf]".into(),
         1762117200.0, "u3"),
        ("api_main", "assistant", "Le podcast est prêt.\nMEDIA:/bipagents/audio/vie/podcast.mp3".into(), 1762117300.0, "u4"),
        ("api_side", "user", "On part quand à Lisbonne ?".into(), 1762336810.0, "u5"),
        ("api_side", "assistant", "Le vol de 9 h le 12.".into(), 1762336820.0, "u6"),
        ("cron_r1_20251104_0700", "assistant", "Trois mails importants ce matin.".into(), 1762236050.0, "u7"),
    ];
    for (i, (session, role, content, at, uid)) in rows.iter().enumerate() {
        db.execute(
            "INSERT INTO messages (session_id, role, content, timestamp, message_uid, active, compacted, _compressed_summary, display_order)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, 0, 0, ?6)",
            rusqlite::params![session, role, content, at, uid, i as i64 + 1],
        )
        .unwrap();
    }
}

/// Bytes no compression shrinks (xorshift), as photos are.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn base64_of(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The place: its agent « Vie », what it keeps, and secrets everywhere around.
fn place() -> (Place, bipbridge::config::Config) {
    let dir = tempfile::tempdir_in(bipbridge::place_backup::home()).unwrap();
    let root = dir.path().to_path_buf();
    let hub = root.join(".hermes");
    let profile = hub.join("profiles/vie");
    let data = root.join("data");
    let mut d = config_dict(&root, &Urls::default());
    // the place's home (config.rs `place_home`, what the route walks below): the place's own folder
    d["place_home"] = json!(s(&root));
    d["hermes"] =
        json!({"bin": "/opt/hermes", "home": s(&hub), "hub_url": "http://127.0.0.1:9", "root": d["hermes"]["root"]});
    d["agents"] = json!({"vie": {"display_name": "Vie", "hermes_url": "http://127.0.0.1:9/p/vie", "hermes_key": HERMES_KEY,
                                 "upload_dir_host": s(&profile.join("uploads")),
                                 "upload_dir_container": "/home/hermes/.hermes/profiles/vie/uploads",
                                 "category": "daily", "voice": "pocket:colibri"}});
    let config = parse_config(&d, None).unwrap();
    // what Vie is
    write(&profile.join("SOUL.md"), "Tu es Vie, l'agente du quotidien.");
    write(&profile.join("memories/MEMORY.md"), "Aime le thé vert.");
    write(&profile.join("memories/USER.md"), "Prénom : Sam");
    write(&profile.join("knowledge/mail/index.md"), "# Mails importants");
    conversations(&profile);
    // what it was sent, made and keeps
    write(&profile.join("uploads/2025-11/0a1b2c3d4e5f-devis.pdf"), "%PDF devis de la cuisine");
    let made = bipbridge::sent_files::root(&config).join("vie/0123456789abcdef/menu.xlsx");
    write(&made, "tableau des menus");
    write(&bipbridge::agent_tools::audio_root(&config).join("vie/podcast.mp3"), "ID3 podcast du matin");
    let pages = bipbridge::pages::root(&config).join("vie");
    write(&pages.join("menu-semaine.html"), "<html>Menu de la semaine</html>");
    write(
        &pages.join("menu-semaine.json"),
        r#"{"title": "Menu de la semaine", "created": 1762117000, "updated": 1762117000}"#,
    );
    write(&bipbridge::shares::share_dir(&config, "vie").join("Recettes/tarte.md"), "Tarte aux pommes");
    write(&profile.join("sandboxes/docker/task1/workspace/rapport.md"), "Rapport du travail");
    write(&data.join("notebook/carnet/Personnes/Léa.md"), "- Anniversaire : 12 mars — *Vie, 2025-11-02*");
    write(&data.join("notebook/private/Domaines/Santé.md"), "- Tension : 12/8");
    write(
        &data.join("routines.json"),
        r#"{"routines": [{"id": "r1", "agent": "vie", "name": "Le point du matin", "prompt": "Fais le point de mes mails",
            "schedule": {"kind": "cron", "expr": "0 7 * * *"}}]}"#,
    );
    // the secrets around it
    write(&profile.join(".env"), "OPENROUTER_API_KEY=sk-or-ENV-SECRET-profile\n");
    write(&hub.join(".env"), "OPENROUTER_API_KEY=sk-or-ENV-SECRET-hub\n");
    write(&profile.join("auth.json"), r#"{"token": "AUTH-JSON-TOKEN-SECRET"}"#);
    write(&profile.join("config.yaml"), "model:\n  api_key: CONFIG-YAML-APIKEY-SECRET\n");
    write(&data.join("mail/accounts.json"), r#"{"accounts": [{"password": "MAILBOX-PASSWORD-SECRET"}]}"#);
    write(
        &root.join(".config/bipagents/backup.json"),
        r#"{"url": "https://g", "token": "t", "password": "BACKUP-KEY-SECRET"}"#,
    );
    write(&data.join("vault/items.json"), r#"{"items": [{"password": "VAULT-ITEM-PASSWORD-SECRET"}]}"#);
    write(&profile.join("vault/cards.json"), r#"{"number": "HERMES-VAULT-CARD-SECRET"}"#);
    write(&data.join("browsers/vie/Default/Cookies"), "BROWSER-COOKIE-SESSION-SECRET");
    write(&data.join("connectors/vie/meteo/secrets.json"), r#"{"token": "CONNECTOR-TOKEN-SECRET"}"#);
    write(&root.join(".ssh/id_ed25519"), "LINKED-SSH-KEY-SECRET");
    write(&profile.join("uploads/2025-11/token.json"), "TOKEN-FILE-IN-UPLOADS-SECRET");
    write(&profile.join("uploads/.hidden/notes.txt"), "TOKEN-FILE-IN-UPLOADS-SECRET");
    write(&bipbridge::shares::share_dir(&config, "vie").join(".env"), "TOKEN-FILE-IN-UPLOADS-SECRET");
    // links an agent or a sandbox put: a file, a folder, a whole root
    std::os::unix::fs::symlink(root.join(".ssh/id_ed25519"), profile.join("uploads/2025-11/notes.txt")).unwrap();
    std::os::unix::fs::symlink(&root, bipbridge::shares::share_dir(&config, "vie").join("tout")).unwrap();
    std::os::unix::fs::symlink(root.join(".ssh"), profile.join("sandboxes/docker/task1/workspace/cles")).unwrap();
    std::os::unix::fs::symlink(root.join(".config"), profile.join("sandboxes/docker/task2")).unwrap();
    let place = Place { _dir: dir, root, profile, data };
    (place, config)
}

/// Every entry of a zip: name → bytes.
fn entries(zip: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip.to_vec())).expect("a zip");
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        out.insert(entry.name().unwrap().to_string(), bytes);
    }
    out
}

fn text(files: &BTreeMap<String, Vec<u8>>, name: &str) -> String {
    String::from_utf8(files.get(name).unwrap_or_else(|| panic!("{name} missing: {:?}", files.keys())).clone()).unwrap()
}

/// A request whose answer's body is left unread (a download going on).
async fn open(app: &TestApp, method: &str, path: &str, key: &str) -> axum::response::Response {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {key}"))
        .body(Body::empty())
        .unwrap();
    request.extensions_mut().insert(ConnectInfo(app.peer));
    app.app.router.clone().oneshot(request).await.unwrap()
}

async fn body_of(response: axum::response::Response) -> Result<Vec<u8>, String> {
    let mut body = response.into_body();
    let mut out = Vec::new();
    while let Some(frame) = body.frame().await {
        match frame {
            Ok(frame) => {
                if let Ok(data) = frame.into_data() {
                    out.extend_from_slice(&data);
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(out)
}

/// The place's export once nothing is being sent (at most 10 s).
async fn idle(app: &TestApp) -> Value {
    let (k, v) = auth();
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let now = app.get("/v1/export", &[(k, &v)]).await.json();
        if now["sending"].is_null() || Instant::now() > until {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_archive_holds_what_the_person_has_and_none_of_the_places_secrets() {
    let (place, config) = place();
    let app = TestApp::new(config);
    let (k, v) = auth();
    // the app's own key for this phone (device_keys.rs): the archive asked with it
    let device = app.send_json("POST", "/v1/device-keys", &[(k, &v)], &json!({"name": "iPhone de Sam"})).await;
    assert_eq!(device.status, 200, "{}", device.text());
    let device_key = device.json()["key"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {device_key}");
    let asked = app.send_json("POST", "/v1/export", &[("authorization", &bearer)], &json!({"lang": "fr"})).await;
    assert_eq!(asked.status, 200, "{}", asked.text());
    let plan = asked.json();
    assert_eq!(plan["parts"].as_array().unwrap().len(), 1, "{plan}");
    let file = plan["parts"][0]["file"].as_str().unwrap();
    assert!(file.starts_with("BipAgents-") && file.ends_with(".zip"), "{file}");
    let id = plan["id"].as_str().unwrap();
    let got = app.get(&format!("/v1/export/{id}/parts/1"), &[("authorization", &bearer)]).await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(got.header("content-type").as_deref(), Some("application/zip"));
    assert!(got.header("content-disposition").unwrap().contains(file));
    let raw = got.body.clone();
    let files = entries(&raw);
    // the README first, in the person's language
    let first =
        zip::ZipArchive::new(Cursor::new(raw.clone())).unwrap().by_index(0).unwrap().name().unwrap().to_string();
    assert_eq!(first, "BipAgents/LISEZ-MOI.txt");
    let readme = text(&files, "BipAgents/LISEZ-MOI.txt");
    assert!(readme.contains("Tes données BipAgents") && readme.contains("Ton coffre"), "{readme}");
    assert!(readme.contains("« Santé (privé) »"), "{readme}");
    assert!(readme.contains("Laissé de côté : 4 liens posés dans un dossier (jamais suivis)."), "{readme}");
    // the conversations, readable, with the photo and links to the files they name
    let main = text(&files, "BipAgents/Agents/Vie/Conversations/2025-11-02 Discussion.md");
    assert!(main.starts_with("# Discussion\n"), "{main}");
    assert!(main.contains("**Toi** · ") && main.contains("Voilà la photo du tableau"), "{main}");
    assert!(main.contains("**Vie** · ") && main.contains("Bien reçu, je l'ai rangé."), "{main}");
    assert!(
        main.contains("Pi%C3%A8ces%20jointes/2025-11-02%20Discussion/2025-11-02%20"),
        "the photo, beside it: {main}"
    );
    assert!(main.contains("[devis.pdf](../Fichiers/Re%C3%A7us/2025-11/devis.pdf)"), "the document it names: {main}");
    assert!(main.contains("[podcast.mp3](../Fichiers/Audios/podcast.mp3)"), "the agent's file: {main}");
    let photos: Vec<&String> = files.keys().filter(|n| n.contains("/Pièces jointes/2025-11-02 Discussion/")).collect();
    assert_eq!(photos.len(), 1, "{photos:?}");
    assert_eq!(files[photos[0]], b"PNG-PHOTO-BYTES-OF-THE-PERSON");
    assert!(photos[0].ends_with(" photo.png"), "{photos:?}");
    let json_main: Value =
        serde_json::from_slice(&files["BipAgents/Agents/Vie/Conversations/2025-11-02 Discussion.json"]).unwrap();
    assert_eq!(json_main["conversation"]["kind"], "main");
    assert_eq!(json_main["messages"].as_array().unwrap().len(), 4);
    assert_eq!(json_main["messages"][0]["role"], "person");
    let side = text(&files, "BipAgents/Agents/Vie/Conversations/2025-11-05 Vacances à Lisbonne.md");
    assert!(side.contains("Le vol de 9 h le 12."), "{side}");
    let routine_run =
        files.keys().find(|n| n.starts_with("BipAgents/Agents/Vie/Conversations/Autres/") && n.ends_with(".md"));
    assert!(routine_run.is_some(), "a routine's run, with what the app doesn't show: {:?}", files.keys());
    // its personality and memory, its files, the Carnet
    assert!(text(&files, "BipAgents/Agents/Vie/Personnalité et mémoire/SOUL.md")
        .contains("Tu es Vie, l'agente du quotidien."));
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Personnalité et mémoire/MEMORY.md"), "Aime le thé vert.");
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Personnalité et mémoire/USER.md"), "Prénom : Sam");
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Personnalité et mémoire/Pages/mail/index.md"), "# Mails importants");
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Fichiers/Reçus/2025-11/devis.pdf"), "%PDF devis de la cuisine");
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Fichiers/Faits pour toi/menu.xlsx"), "tableau des menus");
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Fichiers/Audios/podcast.mp3"), "ID3 podcast du matin");
    assert_eq!(
        text(&files, "BipAgents/Agents/Vie/Fichiers/Pages/Menu de la semaine.html"),
        "<html>Menu de la semaine</html>"
    );
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Fichiers/Partagé/Recettes/tarte.md"), "Tarte aux pommes");
    assert_eq!(text(&files, "BipAgents/Agents/Vie/Fichiers/Espace de travail/task1/rapport.md"), "Rapport du travail");
    assert_eq!(text(&files, "BipAgents/Carnet/Personnes/Léa.md"), "- Anniversaire : 12 mars — *Vie, 2025-11-02*");
    assert_eq!(text(&files, "BipAgents/Carnet/Santé (privé)/Domaines/Santé.md"), "- Tension : 12/8");
    // what it does on its own, its settings, the place's
    let routines: Value = serde_json::from_slice(&files["BipAgents/Agents/Vie/Routines et veilleurs.json"]).unwrap();
    assert_eq!(routines["routines"][0]["name"], "Le point du matin");
    assert_eq!(routines["routines"][0]["prompt"], "Fais le point de mes mails");
    let settings: Value = serde_json::from_slice(&files["BipAgents/Agents/Vie/Réglages.json"]).unwrap();
    assert_eq!((settings["id"].as_str(), settings["name"].as_str()), (Some("vie"), Some("Vie")));
    let place_settings: Value = serde_json::from_slice(&files["BipAgents/Réglages.json"]).unwrap();
    assert_eq!(place_settings["language"], "fr");
    // the manifest: everything, and what was left out
    let manifest: Value = serde_json::from_slice(&files["BipAgents/manifest.json"]).unwrap();
    assert_eq!(manifest["agents"][0]["conversations"], 3, "{manifest}");
    assert_eq!(manifest["left_out"]["links_never_followed"], 4, "{manifest}");
    assert!(manifest["left_out"]["secret_looking_files"].as_u64().unwrap() >= 2, "{manifest}");
    assert!(manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["path"] == "Agents/Vie/Fichiers/Reçus/2025-11/devis.pdf"));
    // never a secret, of any kind, in any entry or in the raw bytes
    for (what, secret) in SECRETS {
        assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()), "{what} in the archive's bytes");
        for (name, bytes) in &files {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()), "{what} in {name}");
        }
    }
    assert!(!raw.windows(device_key.len()).any(|w| w == device_key.as_bytes()), "the phone's own key");
    for (name, bytes) in &files {
        assert!(!bytes.windows(device_key.len()).any(|w| w == device_key.as_bytes()), "the phone's key in {name}");
        let lower = name.to_lowercase();
        for never in [
            ".env",
            "auth.json",
            "config.yaml",
            "cookies",
            "/vault",
            "secrets.json",
            "id_ed25519",
            "token.json",
            "state.db",
        ] {
            assert!(!lower.contains(never), "{name}");
        }
    }
    // the file the link stood for: never read (its own target stays untouched, nothing written in the place)
    assert_eq!(std::fs::read_to_string(place.root.join(".ssh/id_ed25519")).unwrap(), "LINKED-SSH-KEY-SECRET");
    assert!(!files.keys().any(|n| n.ends_with("2025-11/notes.txt")));
    assert!(!files.keys().any(|n| n.contains("/tout/") || n.contains("/cles/") || n.contains("task2")));
    assert!(
        !place.data.join("export").exists() && !place.profile.join("export").exists(),
        "nothing written on the place"
    );
    // the plan goes once the app says so
    assert_eq!(
        app.request("DELETE", &format!("/v1/export/{id}"), &[("authorization", &bearer)], None).await.status,
        204
    );
    assert_eq!(app.get("/v1/export", &[(k, &v)]).await.status, 404);
}

/// A link put in the place of a whole folder the archive takes (the agent's memory pages) is never followed either.
#[tokio::test]
async fn a_link_in_place_of_a_folder_is_never_followed() {
    let (place, config) = place();
    std::fs::remove_dir_all(place.profile.join("knowledge")).unwrap();
    std::os::unix::fs::symlink(place.root.join(".config"), place.profile.join("knowledge")).unwrap();
    std::fs::remove_dir_all(place.profile.join("memories")).unwrap();
    std::os::unix::fs::symlink(place.root.join(".ssh"), place.profile.join("memories")).unwrap();
    std::fs::rename(place.root.join(".ssh/id_ed25519"), place.root.join(".ssh/MEMORY.md")).unwrap();
    let home = bipbridge::place_backup::home();
    let made = plan::make(&config, data_export::words::words("en"), &home, plan::Limits::default());
    let names: Vec<&String> = made.files.iter().map(|f| &f.name).collect();
    assert!(
        names.iter().all(|n| !n.starts_with("Agents/Vie/Personality and memory/Pages/") && !n.ends_with("MEMORY.md")),
        "{names:?}"
    );
    assert!(names.iter().all(|n| !n.contains("backup.json")), "{names:?}");
    // the 4 links of the place, the memory pages' folder, MEMORY.md and USER.md behind the memories' one
    assert_eq!(made.left_out.links, 7, "{:?}", made.left_out);
    assert!(made.files.iter().any(|f| f.name == "Agents/Vie/Personality and memory/SOUL.md"));
}

/// A big place: parts of about their size, each a zip of its own written in chunks as it goes, every file in one
/// of them; a file over the limit left out and said.
#[tokio::test]
async fn a_big_place_comes_in_parts_written_as_they_are_sent() {
    let (place, config) = place();
    for i in 0..6 {
        write(&place.profile.join(format!("uploads/2025-12/{i:012x}-photo-{i}.jpg")), noise(400_000, i + 1));
    }
    write(&place.profile.join("uploads/2025-12/film.mp4"), vec![7u8; 3_200_000]);
    let app = TestApp::new(config.clone());
    let home = bipbridge::place_backup::home();
    let limits = plan::Limits { part_bytes: 1_000_000, max_file: 3_000_000, max_files: 1000 };
    let made = Arc::new(data_export::make_plan(&app.app.state, "fr", home, limits).await.unwrap());
    assert!(made.parts.len() >= 3, "{:?}", made.parts);
    assert_eq!(made.left_out.too_big, ["Agents/Vie/Fichiers/Reçus/2025-12/film.mp4"]);
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut chunked = 0;
    for part in 0..made.parts.len() {
        let ended: Arc<Mutex<Option<(u64, String)>>> = Arc::default();
        let end = ended.clone();
        let body = data_export::stream(
            app.app.state.clone(),
            made.clone(),
            part,
            "fr",
            1_764_150_000.0,
            Arc::new(AtomicBool::new(false)),
            move |sent, how| *end.lock().unwrap() = Some((sent, how.into())),
        );
        let mut body = body;
        let (mut zip, mut frames, mut biggest) = (Vec::new(), 0, 0);
        while let Some(frame) = body.frame().await {
            let data = frame.unwrap().into_data().unwrap();
            frames += 1;
            biggest = biggest.max(data.len());
            zip.extend_from_slice(&data);
        }
        let until = Instant::now() + Duration::from_secs(10);
        while ended.lock().unwrap().is_none() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(ended.lock().unwrap().clone(), Some((zip.len() as u64, "sent".to_string())));
        let files = entries(&zip);
        if zip.len() > 2 * data_export::zip_out::CHUNK {
            assert!(frames >= 2, "part {part} written in chunks: {frames}");
            chunked += 1;
        }
        assert!(biggest <= data_export::zip_out::CHUNK + 128 * 1024, "{biggest}");
        for name in files.keys() {
            *seen.entry(name.clone()).or_default() += 1;
        }
        if part == 0 {
            let readme = text(&files, "BipAgents/LISEZ-MOI.txt");
            assert!(readme.contains(&format!("Ton archive est en {} parties", made.parts.len())), "{readme}");
            assert!(readme.contains("1 fichier de plus de 4 Go"), "{readme}");
            let manifest: Value = serde_json::from_slice(&files["BipAgents/manifest.json"]).unwrap();
            assert_eq!(manifest["parts"].as_array().unwrap().len(), made.parts.len());
            assert_eq!(manifest["left_out"]["over_4_gb"], json!(["Agents/Vie/Fichiers/Reçus/2025-12/film.mp4"]));
        } else {
            assert!(files.contains_key(&format!("BipAgents/LISEZ-MOI ({}).txt", part + 1)), "{:?}", files.keys());
        }
    }
    assert!(chunked >= 2, "the big parts came in chunks");
    for f in &made.files {
        assert_eq!(seen.get(&format!("BipAgents/{}", f.name)), Some(&1), "{} once, in one part", f.name);
    }
    for i in 0..6 {
        assert_eq!(seen.get(&format!("BipAgents/Agents/Vie/Fichiers/Reçus/2025-12/photo-{i}.jpg")), Some(&1));
    }
}

/// Only the app's keys (the bridge key or a device's), one archive at a time; called off, the part being sent stops.
#[tokio::test]
async fn only_the_app_asks_and_one_archive_at_a_time() {
    let (place, config) = place();
    // enough for the part to wait for its reader (a body left unread holds it)
    for i in 0..4 {
        write(&place.profile.join(format!("uploads/2025-12/big-{i}.jpg")), noise(900_000, i + 11));
    }
    let app = TestApp::new(config);
    let (k, v) = auth();
    assert_eq!(app.send_json("POST", "/v1/export", &[], &json!({})).await.status, 401);
    assert_eq!(
        app.send_json("POST", "/v1/export", &[("authorization", "Bearer not-the-key")], &json!({})).await.status,
        401
    );
    // what was a web console's session (gone since 1.1, console_removed.rs): no key, no archive
    let console = [("x-bip-console", "1"), ("cookie", "bip_console=anything")];
    assert_eq!(app.send_json("POST", "/v1/export", &console, &json!({})).await.status, 401);
    let plan = app.send_json("POST", "/v1/export", &[(k, &v)], &json!({"lang": "en"})).await.json();
    let id = plan["id"].as_str().unwrap().to_string();
    assert!(plan["parts"][0]["file"].as_str().unwrap().starts_with("BipAgents-"));
    assert_eq!(app.get(&format!("/v1/export/{id}/parts/2"), &[(k, &v)]).await.status, 404);
    assert_eq!(app.get("/v1/export/x_other/parts/1", &[(k, &v)]).await.status, 404);
    // a part being sent: no second one, no new plan for another device (the same one asking again: see below)
    let device = app.send_json("POST", "/v1/device-keys", &[(k, &v)], &json!({"name": "iPad"})).await;
    let other = format!("Bearer {}", device.json()["key"].as_str().unwrap());
    let first = open(&app, "GET", &format!("/v1/export/{id}/parts/1"), BRIDGE_KEY).await;
    assert_eq!(first.status(), 200);
    assert_eq!(app.get("/v1/export", &[(k, &v)]).await.json()["sending"], 1);
    let second = app.get(&format!("/v1/export/{id}/parts/1"), &[("authorization", &other)]).await;
    assert_eq!(second.status, 409, "{}", second.text());
    assert_eq!(second.json()["code"], "export_busy");
    assert_eq!(app.send_json("POST", "/v1/export", &[("authorization", &other)], &json!({})).await.status, 409);
    // the phone went away: the place may send it again, whole
    drop(first);
    assert!(idle(&app).await["sending"].is_null());
    let again = app.get(&format!("/v1/export/{id}/parts/1"), &[(k, &v)]).await;
    assert_eq!(again.status, 200);
    let files = entries(&again.body);
    assert!(
        files.contains_key("BipAgents/README.txt")
            && files.contains_key("BipAgents/Agents/Vie/Files/Received/2025-12/big-3.jpg")
    );
    // called off while it is sent: the download is cut (never a short zip that looks whole), the plan gone
    let going = open(&app, "GET", &format!("/v1/export/{id}/parts/1"), BRIDGE_KEY).await;
    assert_eq!(app.request("DELETE", &format!("/v1/export/{id}"), &[(k, &v)], None).await.status, 204);
    assert!(body_of(going).await.is_err(), "the download is cut");
    assert_eq!(app.get(&format!("/v1/export/{id}/parts/1"), &[(k, &v)]).await.status, 404);
    assert_eq!(app.request("DELETE", &format!("/v1/export/{id}"), &[(k, &v)], None).await.status, 404);
    drop(place);
}

// -- review of export-my-data (27/11): what the branch doesn't do yet (red until fixed) ------------------------------

/// Only what the person wrote, never what her relatives did (Alex 30/11): a member's turn in the family's
/// conversation (her words and the agent's answer to her), a relative's notes in the family Carnet, a relative's
/// agent in a discussion. Her own turn after it, her notes and her messages are there.
#[tokio::test]
async fn nothing_a_relative_wrote_is_in_the_archive() {
    let (place, config) = place();
    write(&place.data.join("family-agent.json"), r#"{"agent": "vie"}"#);
    write(
        &place.data.join("households.json"),
        r#"{"name": "Alex", "households": {"marie": {"name": "Marie", "url": "http://127.0.0.1:9", "key_out": "o"}}}"#,
    );
    let db = rusqlite::Connection::open(place.profile.join("state.db")).unwrap();
    for (role, content, at, uid, order) in [
        ("user", "[Marie, a member of the family (household « marie »), writes to you:]\nMOT-DE-MARIE pour Noël ?", 1762117400.0, "u9", 9),
        ("assistant", "REPONSE-A-MARIE : une bûche.", 1762117410.0, "u10", 10),
        ("user", "MOT-D-ALEX : et le Nouvel An ?", 1762117500.0, "u11", 11),
        ("assistant", "REPONSE-A-ALEX : des huîtres.", 1762117510.0, "u12", 12),
    ] {
        db.execute(
            "INSERT INTO messages (session_id, role, content, timestamp, message_uid, active, compacted, _compressed_summary, display_order)
             VALUES ('api_main', ?1, ?2, ?3, ?4, 1, 0, 0, ?5)",
            rusqlite::params![role, content, at, uid, order],
        )
        .unwrap();
    }
    drop(db);
    write(
        &place.data.join("family-notebook.json"),
        json!({"pages": [{"id": "p1", "title": "PAGE-D-ALEX", "text": "TEXTE-D-ALEX", "by": "Alex"},
                         {"id": "p2", "title": "PAGE-DE-MARIE", "text": "TEXTE-DE-MARIE", "by": "Marie"}],
               "lists": [{"id": "l1", "title": "LISTE-DE-MARIE", "kind": "shopping", "by": "Marie",
                          "items": [{"id": "i1", "text": "ARTICLE-D-ALEX", "by": "Alex"},
                                    {"id": "i2", "text": "ARTICLE-DE-MARIE", "by": "Marie"}]}]})
        .to_string(),
    );
    write(
        &place.data.join("rooms/g0123456789ab.json"),
        json!({"id": "g0123456789ab", "title": "Vacances", "participants": ["vie", "cuisine__marie"],
               "messages": [{"id": 1, "at": 1762117600.0, "from": "person", "kind": "person", "text": "SALON-ALEX"},
                            {"id": 2, "at": 1762117610.0, "from": "cuisine__marie", "kind": "agent", "text": "SALON-MARIE"}]})
        .to_string(),
    );
    let app = TestApp::new(config);
    let (k, v) = auth();
    let plan = app.send_json("POST", "/v1/export", &[(k, &v)], &json!({"lang": "fr"})).await.json();
    let id = plan["id"].as_str().unwrap().to_string();
    let mut all = String::new();
    for n in 1..=plan["parts"].as_array().unwrap().len() {
        let got = app.get(&format!("/v1/export/{id}/parts/{n}"), &[(k, &v)]).await;
        assert_eq!(got.status, 200, "{}", got.text());
        for (name, bytes) in entries(&got.body) {
            all.push_str(&format!("\n=== {name}\n{}", String::from_utf8_lossy(&bytes)));
        }
    }
    for theirs in ["MOT-DE-MARIE", "REPONSE-A-MARIE", "TEXTE-DE-MARIE", "PAGE-DE-MARIE", "LISTE-DE-MARIE", "ARTICLE-DE-MARIE", "SALON-MARIE"] {
        assert!(!all.contains(theirs), "« {theirs} » (a relative's) is in the archive");
    }
    for hers in ["MOT-D-ALEX", "REPONSE-A-ALEX", "PAGE-D-ALEX", "TEXTE-D-ALEX", "ARTICLE-D-ALEX", "SALON-ALEX"] {
        assert!(all.contains(hers), "« {hers} » (hers) is not in the archive");
    }
}

/// The phone's network went away without a word (Wi-Fi to 4G, the iPhone locked and the app suspended): the place
/// still « sends » that part until `STALLED` (10 min). The same phone asking for it again must get it — today 409
/// `export_busy`, which the apps show as « depuis un autre appareil » and which « Reprendre » hits for 10 minutes.
#[tokio::test]
async fn review_the_same_phone_asking_its_part_again_after_a_silent_cut_gets_it() {
    let (place, config) = place();
    for i in 0..4 {
        write(&place.profile.join(format!("uploads/2025-12/big-{i}.jpg")), noise(900_000, i + 21));
    }
    let app = TestApp::new(config);
    let (k, v) = auth();
    let device = app.send_json("POST", "/v1/device-keys", &[(k, &v)], &json!({"name": "iPhone de Sam"})).await;
    let device_key = device.json()["key"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {device_key}");
    let plan = app.send_json("POST", "/v1/export", &[("authorization", &bearer)], &json!({"lang": "fr"})).await.json();
    let id = plan["id"].as_str().unwrap().to_string();
    // the first try: its answer held, never read again (the phone's connection silently gone)
    let silent = open(&app, "GET", &format!("/v1/export/{id}/parts/1"), &device_key).await;
    assert_eq!(silent.status(), 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let again = app.get(&format!("/v1/export/{id}/parts/1"), &[("authorization", &bearer)]).await;
    assert_eq!(
        again.status,
        200,
        "the same phone after a cut is refused as if another device were downloading: {}",
        again.text()
    );
    drop(silent);
}

/// A device taken off (`DELETE /v1/device-keys/{id}`: lost, stolen, given away) gets nothing more from the place —
/// not the rest of the part it was being sent either (the first part holds every conversation and photo).
#[tokio::test]
async fn review_a_device_removed_while_its_part_is_sent_gets_no_more_of_it() {
    let (place, config) = place();
    for i in 0..4 {
        write(&place.profile.join(format!("uploads/2025-12/big-{i}.jpg")), noise(900_000, i + 31));
    }
    let app = TestApp::new(config);
    let (k, v) = auth();
    let device = app.send_json("POST", "/v1/device-keys", &[(k, &v)], &json!({"name": "Téléphone perdu"})).await;
    let device_id = device.json()["id"].as_str().unwrap().to_string();
    let device_key = device.json()["key"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {device_key}");
    let plan = app.send_json("POST", "/v1/export", &[("authorization", &bearer)], &json!({"lang": "fr"})).await.json();
    let id = plan["id"].as_str().unwrap().to_string();
    let going = open(&app, "GET", &format!("/v1/export/{id}/parts/1"), &device_key).await;
    assert_eq!(going.status(), 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let removed = app.request("DELETE", &format!("/v1/device-keys/{device_id}"), &[(k, &v)], None).await;
    assert!(removed.status.as_u16() < 300, "{}", removed.text());
    assert_eq!(app.get("/v1/export", &[("authorization", &bearer)]).await.status, 401, "the key is gone");
    let got = body_of(going).await;
    assert!(
        got.is_err(),
        "the removed device received its whole part after its removal: {} bytes",
        got.map(|b| b.len()).unwrap_or(0)
    );
}

/// Parts of « about 1 GB, so a cut costs one part »: the first part holds every conversation with its photos, however
/// many (photos are stored in the conversations). Here 12 photos of 300 kB for parts of 1 MB: the first part must
/// stay about its size (a heavy photo user's first part is today many GB, past 4 GB a ZIP64, cut whole every time).
#[tokio::test]
async fn review_the_first_part_stays_about_its_size_whatever_the_photos() {
    let (place, config) = place();
    let db = rusqlite::Connection::open(place.profile.join("state.db")).unwrap();
    db.execute_batch(
        "INSERT INTO sessions (id, source, title, started_at, ended_at, hidden) VALUES
            ('api_photos', 'api_server', 'Photos de vacances', 1762400000, 1762500000, 0);",
    )
    .unwrap();
    for i in 0..12u64 {
        let photo = format!("data:image/jpeg;base64,{}", base64_of(&noise(300_000, 100 + i)));
        let parts = json!([{"type": "text", "text": format!("photo {i}")},
                           {"type": "image_url", "image_url": {"url": photo}}]);
        db.execute(
            "INSERT INTO messages (session_id, role, content, timestamp, message_uid, active, compacted, _compressed_summary, display_order)
             VALUES ('api_photos', 'user', ?1, ?2, ?3, 1, 0, 0, ?4)",
            rusqlite::params![format!("\u{0}json:{parts}"), 1762400000.0 + i as f64 * 60.0, format!("p{i}"), 100 + i as i64],
        )
        .unwrap();
    }
    drop(db);
    let app = TestApp::new(config.clone());
    let home = bipbridge::place_backup::home();
    let limits = plan::Limits { part_bytes: 1_000_000, max_file: 3_000_000, max_files: 1000 };
    let made = Arc::new(data_export::make_plan(&app.app.state, "fr", home, limits).await.unwrap());
    // (fixed 27/11 by the author: the photos are counted in every part — 12 × 300 kB can't be in a first part of
    // less than 2 MB — and every part stays about its size)
    let mut photos: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut first: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for part in 0..made.parts.len() {
        let mut body = data_export::stream(
            app.app.state.clone(),
            made.clone(),
            part,
            "fr",
            1_764_150_000.0,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        );
        let mut zip = Vec::new();
        while let Some(frame) = body.frame().await {
            zip.extend_from_slice(&frame.unwrap().into_data().unwrap());
        }
        assert!(
            (zip.len() as u64) < 2 * limits.part_bytes,
            "part {} is {} bytes for parts of {} ({} parts planned)",
            part + 1,
            zip.len(),
            limits.part_bytes,
            made.parts.len()
        );
        let files = entries(&zip);
        photos.extend(files.iter().filter(|(n, _)| n.contains("/Pièces jointes/")).map(|(n, b)| (n.clone(), b.clone())));
        if part == 0 {
            first = files;
        }
    }
    assert!(photos.len() >= 12, "the photos are in the archive: {:?}", photos.keys());
    assert!(made.parts.len() >= 4, "{:?}", made.parts);
    // the conversation (in the first part) links to each of its photos, wherever they are
    let md = text(&first, "BipAgents/Agents/Vie/Conversations/2025-11-06 Photos de vacances.md");
    for name in photos.keys().filter(|n| n.contains("/Photos de vacances/")) {
        let file = name.rsplit('/').next().unwrap();
        let link = format!("Pi%C3%A8ces%20jointes/2025-11-06%20Photos%20de%20vacances/{}", file.replace(' ', "%20"));
        assert!(md.contains(&link), "{link} in:\n{md}");
    }
    let manifest: Value = serde_json::from_slice(&first["BipAgents/manifest.json"]).unwrap();
    let listed = manifest["files"].as_array().unwrap().iter().filter(|f| f["path"].as_str().unwrap().contains("/Pièces jointes/"));
    assert_eq!(listed.count(), photos.len(), "each photo in the manifest, with its part");
}

/// A whole reopen (cloud_setup.rs: every device taken off): the part being sent stops too, the plan goes.
#[tokio::test]
async fn a_reopen_stops_the_part_being_sent() {
    let (place, config) = place();
    for i in 0..4 {
        write(&place.profile.join(format!("uploads/2025-12/big-{i}.jpg")), noise(900_000, i + 41));
    }
    let app = TestApp::new(config.clone());
    let (k, v) = auth();
    let plan = app.send_json("POST", "/v1/export", &[(k, &v)], &json!({"lang": "fr"})).await.json();
    let id = plan["id"].as_str().unwrap().to_string();
    let going = open(&app, "GET", &format!("/v1/export/{id}/parts/1"), BRIDGE_KEY).await;
    assert_eq!(going.status(), 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(data_export::forget_all(&config), 1);
    assert!(body_of(going).await.is_err(), "cut at once");
    assert_eq!(app.get("/v1/export", &[(k, &v)]).await.status, 404, "the plan gone");
}

/// The walk stops after so many names (a workspace of millions of small files never holds the plan): said in the
/// manifest and the README.
#[tokio::test]
async fn the_walk_stops_after_so_many_names() {
    let (place, config) = place();
    for i in 0..40 {
        write(&place.profile.join(format!("sandboxes/docker/task1/workspace/cache/f{i}.txt")), "x");
    }
    let home = bipbridge::place_backup::home();
    let w = data_export::words::words("fr");
    let all = plan::make(&config, w, &home, plan::Limits::default());
    assert!(!all.left_out.walk_stopped);
    let cut = plan::make_seeing(&config, w, &home, plan::Limits::default(), 20);
    assert!(cut.left_out.walk_stopped, "{:?}", cut.left_out);
    assert!(cut.files.len() < all.files.len() && !cut.files.is_empty(), "{} of {}", cut.files.len(), all.files.len());
    let readme = data_export::readme(&cut, w, 1_764_150_000.0, "Europe/Paris".parse().unwrap());
    assert!(readme.contains("le reste des dossiers après 500 000 éléments parcourus"), "{readme}");
    drop(place);
}

/// A phone that stopped waiting for its plan (its request's time past, the app sent away): the place makes it all the
/// same, and `GET /v1/export` gives it (202 while it is still being made).
#[tokio::test]
async fn a_plan_the_phone_stopped_waiting_for_is_made_all_the_same() {
    let (place, config) = place();
    for i in 0..3000 {
        write(&place.profile.join(format!("sandboxes/docker/task1/workspace/notes/n{i}.txt")), "note");
    }
    let app = TestApp::new(config);
    let (k, v) = auth();
    // the request is dropped once the place says it makes the plan (or once it answered, on a fast machine)
    let (headers, body) = ([(k, v.as_str())], json!({"lang": "fr"}));
    let mut asked = Box::pin(app.send_json("POST", "/v1/export", &headers, &body));
    loop {
        tokio::select! {
            _ = &mut asked => break,
            _ = tokio::time::sleep(Duration::from_millis(1)) => {
                if app.get("/v1/export", &[(k, &v)]).await.status == 202 {
                    break;
                }
            }
        }
    }
    drop(asked); // the phone went away
    let until = Instant::now() + Duration::from_secs(10);
    let plan = loop {
        let now = app.get("/v1/export", &[(k, &v)]).await;
        if now.status != 202 || Instant::now() > until {
            break now;
        }
        assert_eq!(now.json()["preparing"], true);
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(plan.status, 200, "{}", plan.text());
    assert!(plan.json()["id"].as_str().unwrap().starts_with("x_"));
    drop(place);
}
