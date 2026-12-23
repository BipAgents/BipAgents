//! The space encrypted at rest (src/space.rs), black-box with fakes: the « fake » backend (no encryption: a folder
//! moved in and out), a key service answering from memory, systemctl recorded. Real gocryptfs needs Linux and FUSE:
//! the integration test at the end runs only when BIPAGENTS_SPACE_GOCRYPTFS=1 (a Linux machine with gocryptfs).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bipbridge::space::{self, EnableOptions, KeyService, LockedDeps, ShareError, ShareSource, Space};
use serde_json::Value;
use zeroize::Zeroizing;

/// The key service: one share, its answers scripted (unreachable, refused, then the share).
struct Service {
    share: Vec<u8>,
    script: Mutex<Vec<&'static str>>,
    asked: Mutex<u32>,
}

impl Service {
    fn new() -> Arc<Service> {
        Arc::new(Service { share: space::new_share().to_vec(), script: Mutex::new(Vec::new()), asked: Mutex::new(0) })
    }
}

#[async_trait::async_trait]
impl ShareSource for Service {
    async fn share(&self) -> Result<Zeroizing<Vec<u8>>, ShareError> {
        *self.asked.lock().unwrap() += 1;
        let next = {
            let mut script = self.script.lock().unwrap();
            if script.is_empty() {
                "ok"
            } else {
                script.remove(0)
            }
        };
        match next {
            "down" => Err(ShareError::Unreachable("connection refused".into())),
            "no" => Err(ShareError::Refused("HTTP 403: stopped".into())),
            "other" => Ok(Zeroizing::new(space::new_share().to_vec())),
            _ => Ok(Zeroizing::new(self.share.clone())),
        }
    }
}

/// The same service, owned (the locked bridge's dependencies are boxed).
struct Shared(Arc<Service>);

#[async_trait::async_trait]
impl ShareSource for Shared {
    async fn share(&self) -> Result<Zeroizing<Vec<u8>>, ShareError> {
        self.0.share().await
    }
}

fn recorder() -> (space::Exec, Arc<Mutex<Vec<Vec<String>>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let exec: space::Exec = Arc::new(move |args: Vec<String>| {
        seen.lock().unwrap().push(args);
        Box::pin(async { Ok(()) })
    });
    (exec, calls)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Home {
    _dir: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    space: PathBuf,
    port: u16,
}

/// An account as the installer leaves it: Hermes' home, the bridge's config and data folder (with its binaries and
/// the door's certificate, which stay outside), some state.
fn home() -> Home {
    std::env::set_var(space::FAKE_ENV, "1");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let w = |rel: &str, body: &str| {
        let p = home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };
    w(".hermes/profiles/vie/memories/MEMORY.md", "Alex aime le thé.");
    w(".hermes/profiles/vie/SOUL.md", "Tu es Vie.");
    w(".hermes/media/photo.jpg", "jpeg");
    w(".local/share/bipagents/bridge.db", "SQLite format 3");
    w(".local/share/bipagents/device-keys.json", "[]");
    w(".local/share/bipagents/notebook/people/alex.md", "# Alex");
    w(".local/share/bipagents/browsers/vie/profile/Cookies", "cookies");
    w(".local/share/bipagents/bridge/abc/bipbridge", "binary");
    w(".local/share/bipagents/voices/fr.onnx", "voice");
    w(".local/share/bipagents/lan/cert.pem", "cert");
    w(".local/share/bipagents/migrations.json", "[]");
    w(".local/state/bipagents/backup.json", "{\"last_ok\": 1}");
    w(".config/bipagents/backup.json", "{\"password\": \"restic key\"}");
    let port = free_port();
    let data = home.join(".local/share/bipagents");
    let config = home.join(".config/bipagents/bridge.toml");
    let text = format!(
        "# Written by the BipAgents installer.\nbridge_key = \"{key}\"\nhost = \"127.0.0.1\"\nport = {port}\ndata_dir = \"{data}\"\n\n[hermes]\nhome = \"{hermes}\"\n\n[media.roots]\n\"{media}\" = \"{media}\"\n\n[lan]\nenabled = false\nport = 8650\n\n[agents.vie]\ndisplay_name = \"Vie\"\nhermes_url = \"http://127.0.0.1:1/p/vie\"\nhermes_key = \"hk\"\nupload_dir_host = \"{uploads}\"\nupload_dir_container = \"{uploads}\"\n",
        key = "k".repeat(43),
        data = data.display(),
        hermes = home.join(".hermes").display(),
        media = home.join(".hermes/media").display(),
        uploads = home.join(".hermes/profiles/vie/uploads").display(),
    );
    std::fs::write(&config, text).unwrap();
    std::env::set_var("HOME", &home);
    let space = data.join("space");
    Home { _dir: dir, home, config, space, port }
}

fn options(h: &Home, keep_rollback: bool) -> EnableOptions {
    EnableOptions {
        config_path: h.config.to_string_lossy().into(),
        home: h.home.clone(),
        key_service: KeyService {
            url: "https://keys.test".into(),
            token: "t".repeat(40),
            grant: None,
            signature: None,
        },
        units: vec!["bipagents-hermes.service".into()],
        allow_other: false,
        keep_rollback,
        backend: "fake".into(),
    }
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

// One test at a time: they set HOME and the fake backend's switch for the whole process.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn cleanup_overwrites_private_originals_in_read_only_directories_but_spares_external_links() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = SERIAL.lock().await;
    let h = home();
    let folder = h.home.join(".hermes/media");
    let photo = folder.join("photo.jpg");
    let old = std::fs::File::open(&photo).unwrap();
    let outside = h.home.join("outside");
    std::fs::write(&outside, "independent").unwrap();
    std::fs::hard_link(&outside, folder.join("alias")).unwrap();
    std::fs::set_permissions(&photo, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (exec, _) = recorder();
    let report = space::enable(&options(&h, false), &h.space, &*Service::new(), &space::FakeMounter, &exec).await.unwrap();
    assert_eq!(report["cleanup_pending"], false);
    assert!(!h.space.join("rollback").exists());
    assert_eq!(std::io::read_to_string(old).unwrap().as_bytes(), &[0; 4]);
    assert_eq!(read(&photo), "jpeg");
    assert_eq!(read(&outside), "independent");
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_cleanup_error_after_the_receipt_does_not_disable_the_space() {
    let _guard = SERIAL.lock().await;
    let h = home();
    // Linux refuses to open a running executable for writing (ETXTBSY). bash waiting on its stdin, not sleep: Ubuntu
    // 26.04's sleep is one multi-call program that picks its job from its file name, so its copy exits at once.
    let executable = h.home.join(".hermes/running");
    std::fs::copy("/bin/bash", &executable).unwrap();
    let mut child = std::process::Command::new(executable)
        .args(["-c", "read -r _"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (exec, _) = recorder();
    let report = space::enable(&options(&h, false), &h.space, &*Service::new(), &space::FakeMounter, &exec).await.unwrap();
    assert_eq!(report["state"], "on");
    assert_eq!(report["cleanup_pending"], true);
    let s = Space::load(&h.space).unwrap().unwrap();
    assert!(s.settings.enabled && s.is_open() && s.settings.reopen_proof.is_some());
    assert!(child.try_wait().unwrap().is_none(), "the program must still have been running");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(s.rollback_dir().is_dir());
}

#[tokio::test]
async fn enable_moves_everything_personal_inside_and_keeps_the_door_outside() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    let report = space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    assert_eq!(report["state"], "on");
    let s = Space::load(&h.space).unwrap().unwrap();
    assert!(s.settings.enabled && s.is_open());
    assert_eq!(s.settings.rollback, None, "the originals go once opening again worked");
    assert!(!read(&h.space.join("space.json")).contains("device-keys.json"));
    assert!(!h.space.join("rollback").exists());
    // the key service was asked twice: to enrol, then to open again from scratch
    assert_eq!(*service.asked.lock().unwrap(), 2);
    // Hermes' home, the config and the state are links into the open folder
    for (link, name) in [(".hermes", "hermes"), (".config/bipagents", "config"), (".local/state/bipagents", "state")] {
        let p = h.home.join(link);
        assert!(std::fs::symlink_metadata(&p).unwrap().file_type().is_symlink(), "{link}");
        assert_eq!(std::fs::read_link(&p).unwrap(), s.mount().join(name));
    }
    assert_eq!(read(&h.home.join(".hermes/profiles/vie/memories/MEMORY.md")), "Alex aime le thé.");
    assert_eq!(read(&h.home.join(".config/bipagents/backup.json")), "{\"password\": \"restic key\"}");
    // the bridge's data: inside, the config pointed there, folders linked for the installer's old paths
    let data = h.home.join(".local/share/bipagents");
    assert_eq!(read(&s.mount().join("data/bridge.db")), "SQLite format 3");
    assert!(!data.join("bridge.db").exists(), "no unencrypted copy left");
    assert!(std::fs::symlink_metadata(data.join("notebook")).unwrap().file_type().is_symlink());
    let config = bipbridge::config::load_config(Some(&h.config.to_string_lossy())).unwrap();
    assert_eq!(config.data_dir(), s.mount().join("data").to_string_lossy());
    assert_eq!(config.lan.cert_dir, data.join("lan").to_string_lossy());
    assert!(space::outside_paths(&config, &s.mount()).is_empty());
    // what the locked bridge needs stays where it was
    for kept in ["bridge/abc/bipbridge", "voices/fr.onnx", "lan/cert.pem", "migrations.json"] {
        assert!(std::fs::symlink_metadata(data.join(kept)).unwrap().is_file(), "{kept}");
    }
    // the door, and this server's share (alone, it says nothing): outside
    assert_eq!(s.settings.door.port, h.port);
    assert_eq!(read(&h.space.join("share")).trim().len(), 43);
    assert!(read(&h.space.join("keyservice.json")).contains("keys.test"));
    // closed: nothing personal readable anywhere
    space::lock(&s, &space::FakeMounter, &exec).await.unwrap();
    assert!(!s.is_open());
    assert!(!h.home.join(".hermes/profiles/vie/SOUL.md").exists());
    assert!(!h.home.join(".config/bipagents/bridge.toml").exists());
    assert_eq!(s.locked().unwrap()["reason"], "closed by hand");
}

#[tokio::test]
async fn first_backup_after_migration_uses_the_open_state_even_when_initially_absent() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = SERIAL.lock().await;
    let h = home();
    let state = h.home.join(".local/state/bipagents");
    std::fs::remove_dir_all(state.parent().unwrap()).unwrap();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let s = Space::load(&h.space).unwrap().unwrap();
    assert_eq!(std::fs::read_link(&state).unwrap(), s.mount().join("state"));
    assert_eq!(std::fs::metadata(&state).unwrap().permissions().mode() & 0o777, 0o700);
    let stage = state.join("backup-stage/sqlite");
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(stage.join("state.db"), "synthetic").unwrap();
    assert_eq!(read(&s.mount().join("state/backup-stage/sqlite/state.db")), "synthetic");
    space::lock(&s, &space::FakeMounter, &exec).await.unwrap();
    assert!(!stage.exists());
    assert!(std::fs::create_dir_all(&stage).is_err());
    space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
    assert_eq!(read(&stage.join("state.db")), "synthetic");
}

#[tokio::test]
async fn plan_refuses_personal_hermes_and_redirected_state() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let path = h.config.to_string_lossy();
    let mut cfg = bipbridge::config::load_config(Some(&path)).unwrap();
    cfg.hermes.coexist_hermes = true;
    assert!(space::plan(&cfg, &path, &h.home, &h.space).is_err());
    cfg.hermes.coexist_hermes = false;
    let record = h.config.with_file_name("existing-hermes.json");
    std::fs::write(&record, r#"{"preexisting":true}"#).unwrap();
    assert!(space::plan(&cfg, &path, &h.home, &h.space).is_err());
    std::fs::remove_file(record).unwrap();
    let state = h.home.join(".local/state/bipagents");
    std::fs::remove_dir_all(&state).unwrap();
    let (items, _) = space::plan(&cfg, &path, &h.home, &h.space).unwrap();
    assert!(items.iter().any(|item| item.name == "state"));
    assert!(!state.exists(), "planning alone creates nothing");
    std::os::unix::fs::symlink(h.home.join("absent"), &state).unwrap();
    assert!(space::plan(&cfg, &path, &h.home, &h.space).is_err());
    assert!(!h.space.exists());
}

#[tokio::test]
async fn failed_reopen_restores_an_empty_state_without_a_dangling_link() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let state = h.home.join(".local/state/bipagents");
    std::fs::remove_dir_all(&state).unwrap();
    let service = Service::new();
    *service.script.lock().unwrap() = vec!["ok", "other"];
    let (exec, _) = recorder();
    assert!(space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.is_err());
    assert_eq!(*service.asked.lock().unwrap(), 2);
    assert!(std::fs::symlink_metadata(&state).unwrap().is_dir());
    assert!(std::fs::read_dir(state).unwrap().next().is_none());
    assert!(!h.space.join("rollback").exists());
}

#[tokio::test]
async fn enable_is_refused_while_the_bridge_runs_and_twice() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    let listener = std::net::TcpListener::bind(("127.0.0.1", h.port)).unwrap();
    let e = space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
    assert!(format!("{e:#}").contains("the bridge is running"));
    drop(listener);
    assert!(!h.space.join("space.json").exists());
    space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let e = space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
    assert!(format!("{e:#}").contains("already encrypted"));
}

#[tokio::test]
async fn a_refused_key_service_changes_nothing() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    service.script.lock().unwrap().push("no");
    let (exec, _) = recorder();
    let e = space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
    assert!(format!("{e:#}").contains("refused"));
    assert!(!h.space.join("share").exists() && !h.space.join("cipher").exists());
    assert!(std::fs::symlink_metadata(h.home.join(".hermes")).unwrap().is_dir());
}

#[tokio::test]
async fn opening_again_with_another_key_puts_everything_back() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    // enrolment gives one share, the check after the switch another (a key service that lost it)
    service.script.lock().unwrap().extend(["ok", "other"]);
    let (exec, _) = recorder();
    let e = space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
    assert!(format!("{e:#}").contains("encryption undone"), "{e:#}");
    assert!(std::fs::symlink_metadata(h.home.join(".hermes")).unwrap().is_dir());
    assert_eq!(read(&h.home.join(".hermes/profiles/vie/SOUL.md")), "Tu es Vie.");
    assert_eq!(read(&h.home.join(".local/share/bipagents/bridge.db")), "SQLite format 3");
    assert!(std::fs::symlink_metadata(h.home.join(".local/share/bipagents/notebook")).unwrap().is_dir());
    let config = bipbridge::config::load_config(Some(&h.config.to_string_lossy())).unwrap();
    assert_eq!(config.data_dir(), h.home.join(".local/share/bipagents").to_string_lossy());
    let s = Space::load(&h.space).unwrap().unwrap();
    assert!(!s.settings.enabled && !h.space.join("cipher").exists() && !h.space.join("share").exists());
}

// Include symlink targets (even when closed), retained originals, settings, the local share and SQLite sidecars.
fn snapshot(home: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn visit(path: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        let kind = path.symlink_metadata().unwrap();
        if kind.is_symlink() {
            out.insert(path.to_owned(), std::fs::read_link(path).unwrap().into_os_string().into_encoded_bytes());
        } else if kind.is_dir() {
            out.insert(path.to_owned(), vec![]);
            for entry in path.read_dir().unwrap() {
                visit(&entry.unwrap().path(), out);
            }
        } else {
            out.insert(path.to_owned(), std::fs::read(path).unwrap());
        }
    }
    let mut out = std::collections::BTreeMap::new();
    visit(home, &mut out);
    out
}

async fn refused(h: &Home, s: &mut Space) {
    let before = snapshot(&h.home);
    let settings = s.settings.clone();
    let exec: space::Exec = Arc::new(|_| panic!("late rollback must not stop or start services"));
    let e = space::rollback(s, &space::FakeMounter, &exec).await.unwrap_err();
    assert!(e.to_string().contains("rollback refused"));
    assert_eq!(s.settings, settings);
    assert_eq!(snapshot(&h.home), before);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_bipbridge"))
        .env_clear()
        .env("HOME", &h.home)
        .env("PATH", &h.home)
        .env(space::DIR_ENV, &h.space)
        .env(space::FAKE_ENV, "1")
        .args(["space", "rollback"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("rollback refused"));
    assert_eq!(snapshot(&h.home), before);
}

#[tokio::test]
async fn retained_originals_allow_finish_but_never_a_late_restore() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, calls) = recorder();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let mut s = Space::load(&h.space).unwrap().unwrap();
    assert!(s.settings.rollback.is_some());
    refused(&h, &mut s).await;
    let profile = h.home.join(".hermes/profiles/vie");
    std::fs::write(profile.join("SOUL.md"), "Tu es Bob.").unwrap();
    assert_eq!(read(&profile.join("SOUL.md")).len(), "Tu es Vie.".len());
    refused(&h, &mut s).await;
    std::fs::write(s.mount().join("data/new.bin"), [0, 255]).unwrap();
    refused(&h, &mut s).await;
    let memory = profile.join("memories/MEMORY.md");
    std::fs::remove_file(&memory).unwrap();
    refused(&h, &mut s).await;
    assert!(!memory.exists());
    assert!(s.rollback_dir().join("hermes/profiles/vie/memories/MEMORY.md").is_file());
    space::finish(&mut s).unwrap();
    assert!(s.settings.enabled && s.is_open() && s.settings.rollback.is_none());
    assert!(!s.rollback_dir().exists() && s.cipher().exists() && h.space.join("share").is_file());
    assert_eq!(read(&profile.join("SOUL.md")), "Tu es Bob.");
    assert!(!memory.exists());
    refused(&h, &mut s).await;
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn late_rollback_preserves_wal_closed_and_legacy_spaces() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let mut s = Space::load(&h.space).unwrap().unwrap();
    let db = s.mount().join("data/live.db");
    let writer = rusqlite::Connection::open(&db).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE notes(body TEXT); INSERT INTO notes VALUES ('new');")
        .unwrap();
    assert!(db.with_file_name("live.db-wal").metadata().unwrap().len() > 0);
    refused(&h, &mut s).await;
    drop(writer);
    space::lock(&s, &space::FakeMounter, &exec).await.unwrap();
    refused(&h, &mut s).await;
    space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
    s.clear_locked();
    let reader = rusqlite::Connection::open(&db).unwrap();
    assert_eq!(reader.query_row("SELECT body FROM notes", [], |row| row.get::<_, String>(0)).unwrap(), "new");
    drop(reader);
    let settings = h.space.join("space.json");
    std::fs::write(&settings, serde_json::json!({"enabled":true, "rollback":s.rollback_dir()}).to_string()).unwrap();
    let mut legacy = Space::load(&h.space).unwrap().unwrap();
    refused(&h, &mut legacy).await;
    legacy.settings.rollback = Some(s.cipher().to_string_lossy().into_owned());
    let before = snapshot(&h.home);
    assert!(space::finish(&mut legacy).is_err());
    assert_eq!(snapshot(&h.home), before);
    std::fs::write(settings, "{").unwrap(); // stale handle and unreadable state on disk
    refused(&h, &mut s).await;
}

fn outside_upload(h: &Home) -> String {
    read(&h.config).replace(
        &format!(r#"upload_dir_host = "{}""#, h.home.join(".hermes/profiles/vie/uploads").display()),
        &format!(r#"upload_dir_host = "{}""#, h.home.join("outside").display()),
    )
}

#[tokio::test]
async fn switch_failure_recovers_only_while_enable_still_owns_the_switch() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, calls) = recorder();
    let config = outside_upload(&h);
    std::fs::write(&h.config, &config).unwrap();
    let e = space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
    let why = format!("{e:#}");
    assert!(why.contains("stay unencrypted") && why.contains("encryption undone"), "{why}");
    assert_eq!(*service.asked.lock().unwrap(), 1);
    assert_eq!(read(&h.config), config);
    let s = Space::load(&h.space).unwrap().unwrap();
    assert!(!s.settings.enabled);
    assert!(std::fs::symlink_metadata(h.home.join(".hermes")).unwrap().is_dir());
    assert!(std::fs::symlink_metadata(h.home.join(".config/bipagents")).unwrap().is_dir());
    assert_eq!(read(&h.home.join(".local/share/bipagents/device-keys.json")), "[]");
    assert!(std::fs::symlink_metadata(h.home.join(".local/share/bipagents/browsers")).unwrap().is_dir());
    assert!(!h.space.join("rollback").exists() && !h.space.join("cipher").exists());
    assert_eq!(
        calls.lock().unwrap().last().unwrap(),
        &vec!["--user".to_string(), "stop".into(), "bipagents-hermes.service".into()]
    );
}

#[tokio::test]
async fn failed_stop_during_switch_recovery_leaves_the_open_space_intact() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    std::fs::write(&h.config, outside_upload(&h)).unwrap();
    let exec: space::Exec = Arc::new(|_| Box::pin(async { anyhow::bail!("stop refused") }));
    let e = space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
    let why = format!("{e:#}");
    assert!(
        why.contains("stay unencrypted") && why.contains("stop refused") && why.contains("rollback failed"),
        "{why}"
    );
    assert!(!why.contains("encryption undone") && !why.contains("as before"));
    let mut s = Space::load(&h.space).unwrap().unwrap();
    assert!(s.settings.enabled && s.is_open() && s.server_share().is_ok());
    assert!(h.home.join(".hermes").is_symlink() && s.cipher().exists());
    assert_eq!(read(&s.rollback_dir().join("data/bridge.db")), "SQLite format 3");
    assert_eq!(read(&s.mount().join("data/bridge.db")), "SQLite format 3");
    refused(&h, &mut s).await;
}

#[tokio::test]
async fn failed_automatic_undo_reports_both_errors_without_discarding_either_copy() {
    let _guard = SERIAL.lock().await;
    for failure in ["stop", "collision", "missing", "replacement", "save"] {
        let h = home();
        let service = Service::new();
        service.script.lock().unwrap().extend(["ok", "other"]);
        let root = h.space.clone();
        let exec: space::Exec = Arc::new(move |args| {
            assert_eq!(args[1], "stop");
            let root = root.clone();
            Box::pin(async move {
                match failure {
                    "stop" => anyhow::bail!("synthetic stop failure"),
                    "collision" => std::fs::write(root.parent().unwrap().join("bridge.db"), "new")?,
                    "save" => std::fs::create_dir(root.join("space.tmp"))?,
                    _ => {
                        std::fs::rename(root.join("rollback/state"), root.join("displaced"))?;
                        if failure == "replacement" {
                            std::fs::create_dir(root.join("rollback/state"))?;
                        }
                    }
                }
                Ok(())
            })
        });
        let e = space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
        let why = format!("{e:#}");
        assert!(why.contains("wrong key") && why.contains("rollback failed"), "{why}");
        assert!(!why.contains("encryption undone") && !why.contains("as before"), "{why}");
        let mut s = Space::load(&h.space).unwrap().unwrap();
        assert!(s.settings.enabled && s.settings.rollback.is_some() && !s.is_open());
        assert_eq!(read(&s.cipher().join("store/data/bridge.db")), "SQLite format 3");
        assert!(s.server_share().is_ok());
        if failure == "save" {
            assert!(h.home.join(".hermes").symlink_metadata().unwrap().is_dir());
            assert_eq!(read(&h.space.parent().unwrap().join("bridge.db")), "SQLite format 3");
        } else {
            assert!(h.home.join(".hermes").is_symlink());
            assert_eq!(read(&s.rollback_dir().join("data/bridge.db")), "SQLite format 3");
        }
        match failure {
            "stop" => assert!(why.contains("synthetic stop failure")),
            "collision" => assert_eq!(read(&h.space.parent().unwrap().join("bridge.db")), "new"),
            "replacement" => assert!(why.contains("original replaced")),
            "missing" => assert!(why.contains("missing")),
            _ => assert!(h.space.join("space.tmp").is_dir()),
        }
        refused(&h, &mut s).await;
    }
}

async fn get(port: u16, path: &str) -> (u16, Value) {
    let response = reqwest::get(format!("http://127.0.0.1:{port}{path}")).await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn after_a_reboot_the_bridge_waits_locked_then_opens_and_starts_the_agents() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, calls) = recorder();
    space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let s = Space::load(&h.space).unwrap().unwrap();
    space::lock(&s, &space::FakeMounter, &exec).await.unwrap(); // the reboot
    calls.lock().unwrap().clear();
    // the key service is down twice, then refuses once, then answers
    service.script.lock().unwrap().extend(["down", "down", "no"]);
    let deps = LockedDeps {
        source: Box::new(Shared(service.clone())),
        mounter: Box::new(space::FakeMounter),
        exec,
        pace: Duration::from_millis(40),
    };
    let port = h.port;
    let space_dir = h.space.clone();
    let serving =
        tokio::spawn(async move { space::serve_locked(Space::load(&space_dir).unwrap().unwrap(), deps).await });
    // while locked: /health says so and why, the rest is 423, the seat agent's file says why
    let mut seen_reason = String::new();
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if let Ok(response) = reqwest::get(format!("http://127.0.0.1:{port}/health")).await {
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["space"], "locked");
            assert_eq!(body["ok"], false);
            seen_reason = body["reason"].as_str().unwrap_or("").to_string();
            if seen_reason == "key service unreachable" {
                break;
            }
        }
    }
    assert_eq!(seen_reason, "key service unreachable");
    let (status, body) = get(port, "/v1/agents").await;
    assert_eq!((status, body["detail"].as_str()), (423, Some("space locked")));
    assert_eq!(Space::load(&h.space).unwrap().unwrap().locked().unwrap()["reason"], "key service unreachable");
    // then it opens by itself (the exec into the normal bridge is the caller's: here, the end of serve_locked)
    let code = tokio::time::timeout(Duration::from_secs(10), serving).await.unwrap().unwrap();
    assert_eq!(code, 0);
    let s = Space::load(&h.space).unwrap().unwrap();
    assert!(s.is_open() && s.locked().is_none());
    assert_eq!(read(&h.home.join(".hermes/profiles/vie/SOUL.md")), "Tu es Vie.");
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        &[vec!["--user".to_string(), "start".into(), "--no-block".into(), "bipagents-hermes.service".into()]]
    );
    assert_eq!(*service.asked.lock().unwrap(), 2 + 4);
    // the door is closed again: the normal bridge takes the port
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
}

#[tokio::test]
async fn a_wrong_share_keeps_it_locked_and_says_so() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let s = Space::load(&h.space).unwrap().unwrap();
    space::lock(&s, &space::FakeMounter, &exec).await.unwrap();
    service.script.lock().unwrap().push("other");
    let e = space::unlock(&s, &*service, &space::FakeMounter).await.unwrap_err();
    assert!(e.to_string().contains("wrong key"));
    assert!(!s.is_open());
    space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
    assert!(s.is_open());
}

#[test]
fn the_fake_backend_is_refused_without_its_test_switch() {
    // (the switch is set by the other tests of this file: checked by name only)
    assert!(space::mounter("gocryptfs").is_ok());
    assert!(space::mounter("plain").is_err());
}

fn finish_cli(h: &Home, code: i32) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_bipbridge"))
        .env_clear()
        .env("HOME", &h.home)
        .env("PATH", &h.home)
        .env(space::DIR_ENV, &h.space)
        .env(space::FAKE_ENV, "1")
        .args(["space", "finish", "--config"])
        .arg(&h.config)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    if code == 0 {
        assert_eq!(serde_json::from_slice::<Value>(&output.stdout).unwrap()["rollback"], false);
    } else {
        assert!(output.stdout.is_empty());
    }
}

fn finish_refused(h: &Home) {
    let mut s = Space::load(&h.space).unwrap().unwrap();
    let before = snapshot(&h.home);
    let initial = s.settings.clone();
    assert!(space::finish(&mut s).is_err());
    assert_eq!(s.settings, initial);
    assert_eq!(snapshot(&h.home), before);
    finish_cli(h, 1);
    assert_eq!(snapshot(&h.home), before);
}

#[tokio::test]
async fn finish_refuses_interrupted_switch_legacy_and_phase_flag_alone() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let mut s = Space::new(h.space.clone());
    std::fs::create_dir_all(s.rollback_dir()).unwrap();
    std::fs::create_dir_all(s.mount()).unwrap();
    std::fs::write(s.mount().join(space::MARKER), "open").unwrap();
    s.settings.enabled = true;
    s.settings.rollback = Some(s.rollback_dir().to_str().unwrap().into());
    s.save().unwrap();
    let hub = h.home.join(".hermes");
    std::fs::rename(&hub, s.rollback_dir().join("hermes")).unwrap();
    finish_refused(&h); // original already moved, its link still missing
    assert!(!hub.exists());
    let legacy = serde_json::json!({"enabled":true, "rollback":s.rollback_dir()});
    std::fs::write(h.space.join("space.json"), legacy.to_string()).unwrap();
    finish_refused(&h);
    let mut guessed = legacy;
    guessed["reopen_verified"] = Value::Bool(true);
    std::fs::write(h.space.join("space.json"), guessed.to_string()).unwrap();
    finish_refused(&h);
}

#[tokio::test]
async fn finish_rechecks_the_persisted_switch_and_never_uses_an_external_target() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    let outside = h.home.join("preservation");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "external").unwrap();
    std::os::unix::fs::symlink(&outside, h.home.join(".hermes/external")).unwrap();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let mut stale = Space::load(&h.space).unwrap().unwrap();
    let settings = h.space.join("space.json");
    let good = std::fs::read(&settings).unwrap();
    assert!(!String::from_utf8_lossy(&good).contains("device-keys.json"));
    std::fs::remove_file(&settings).unwrap();
    let before = snapshot(&h.home);
    assert!(space::finish(&mut stale).is_err());
    finish_cli(&h, 1);
    assert_eq!(snapshot(&h.home), before);
    for invalid in ["{", "", "{}", "null"] {
        std::fs::write(&settings, invalid).unwrap();
        let before = snapshot(&h.home);
        assert!(space::finish(&mut stale).is_err());
        finish_cli(&h, 1);
        assert_eq!(snapshot(&h.home), before);
    }
    for (field, value) in [
        ("enabled", Value::Bool(false)),
        ("enabled_at", Value::from(1)),
        ("rollback", serde_json::json!(outside)),
        ("v", Value::from(999)),
        ("items", serde_json::json!([])),
        ("reopen_proof", Value::Null),
    ] {
        let mut changed: Value = serde_json::from_slice(&good).unwrap();
        changed[field] = value;
        std::fs::write(&settings, serde_json::to_vec_pretty(&changed).unwrap()).unwrap();
        let before = snapshot(&h.home);
        assert!(space::finish(&mut stale).is_err());
        assert_eq!(snapshot(&h.home), before);
        finish_refused(&h);
    }
    std::fs::write(&settings, &good).unwrap();
    let kept = stale.rollback_dir();
    std::fs::rename(&kept, h.space.join("displaced")).unwrap();
    finish_refused(&h);
    std::os::unix::fs::symlink(&outside, &kept).unwrap();
    finish_refused(&h);
    std::fs::remove_file(&kept).unwrap();
    std::fs::create_dir(&kept).unwrap();
    std::fs::write(kept.join("keep"), "replacement").unwrap();
    finish_refused(&h);
    assert_eq!(read(&outside.join("keep")), "external");
}

#[tokio::test]
async fn finish_requires_the_verified_view_and_the_same_originals() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let s = Space::load(&h.space).unwrap().unwrap();
    space::lock(&s, &space::FakeMounter, &exec).await.unwrap();
    finish_refused(&h);
    space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
    s.clear_locked();
    let marker = s.mount().join(space::MARKER);
    let original = std::fs::read(&marker).unwrap();
    std::fs::write(&marker, "open").unwrap();
    finish_refused(&h);
    std::fs::write(&marker, original).unwrap();
    for rel in [".hermes", ".local/state/bipagents", ".config/bipagents", ".local/share/bipagents/notebook"] {
        let path = h.home.join(rel);
        let target = std::fs::read_link(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        finish_refused(&h);
        std::os::unix::fs::symlink(target, path).unwrap();
    }
    let config = read(&h.config);
    std::fs::write(&h.config, outside_upload(&h)).unwrap();
    finish_refused(&h);
    std::fs::write(&h.config, config).unwrap();
    let kept = s.rollback_dir().join("hermes/profiles/vie/SOUL.md");
    std::fs::write(&kept, "Tu es Bob.").unwrap();
    finish_refused(&h);
}

#[tokio::test]
async fn finish_can_retry_a_failed_save_then_consume_once_after_reopening() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    let outside = h.home.join("independent");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "external").unwrap();
    std::os::unix::fs::symlink(&outside, h.home.join(".hermes/external")).unwrap();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let mut s = Space::load(&h.space).unwrap().unwrap();
    let old = read(&h.space.join("space.json"));
    space::lock(&s, &space::FakeMounter, &exec).await.unwrap();
    space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
    s.clear_locked();
    std::fs::write(s.mount().join("data/new.bin"), "live").unwrap();
    let obstacle = h.space.join("space.tmp");
    std::fs::create_dir(&obstacle).unwrap();
    let before = snapshot(&h.home);
    assert!(space::finish(&mut s).is_err());
    assert!(s.settings.rollback.is_some());
    assert_eq!(snapshot(&h.home), before);
    std::fs::remove_dir(obstacle).unwrap();
    space::finish(&mut s).unwrap();
    space::finish(&mut s).unwrap();
    finish_cli(&h, 0);
    assert_eq!(read(&outside.join("keep")), "external");
    assert_eq!(read(&s.mount().join("data/new.bin")), "live");
    assert!(!s.rollback_dir().exists());
    std::fs::write(h.space.join("space.json"), old).unwrap();
    std::fs::create_dir(s.rollback_dir()).unwrap();
    std::fs::write(s.rollback_dir().join("stranger"), "other").unwrap();
    finish_refused(&h);
}

// Interrupt the real enable around unmount and remount, before it can check the second view.
// A panic simulates loss of the call stack: no ordinary error path can undo the fixture.
struct Cut(&'static str);

#[async_trait::async_trait]
impl space::Mounter for Cut {
    fn check(&self) -> anyhow::Result<()> {
        Ok(())
    }

    async fn init(&self, cipher: &Path, password: &str) -> anyhow::Result<()> {
        space::Mounter::init(&space::FakeMounter, cipher, password).await
    }

    async fn mount(&self, cipher: &Path, mount: &Path, password: &str, allow_other: bool) -> anyhow::Result<()> {
        space::Mounter::mount(&space::FakeMounter, cipher, mount, password, allow_other).await?;
        if mount.join(space::MARKER).exists() {
            match self.0 {
                "remounted" => panic!("cut"),
                "save" => std::fs::create_dir(mount.parent().unwrap().join("space.tmp"))?,
                "changed" => std::fs::write(mount.join(space::MARKER), "another view")?,
                "equal-size" => std::fs::write(mount.join("hermes/profiles/vie/SOUL.md"), "Tu es Bob.")?,
                _ => {}
            }
        }
        Ok(())
    }

    async fn unmount(&self, mount: &Path) -> anyhow::Result<()> {
        if self.0 == "switched" {
            panic!("cut");
        }
        space::Mounter::unmount(&space::FakeMounter, mount).await?;
        if self.0 == "closed" {
            panic!("cut");
        }
        Ok(())
    }
}

#[tokio::test]
async fn finish_cannot_be_authorized_by_an_interrupted_or_unpublished_check() {
    use futures::FutureExt;
    let _guard = SERIAL.lock().await;
    for cut in ["switched", "closed", "remounted", "save", "changed", "equal-size"] {
        for keep in [false, true] {
            let h = home();
            let service = Service::new();
            let opts = options(&h, keep);
            let stop: space::Exec = Arc::new(|_| Box::pin(async { anyhow::bail!("keep both copies") }));
            let mounter = Cut(cut);
            let work = space::enable(&opts, &h.space, &*service, &mounter, &stop);
            let result = std::panic::AssertUnwindSafe(work).catch_unwind().await;
            if matches!(cut, "save" | "changed" | "equal-size") {
                assert!(result.unwrap().is_err());
            } else {
                assert_eq!(*result.unwrap_err().downcast::<&str>().unwrap(), "cut");
            }
            if cut == "save" {
                std::fs::remove_dir(h.space.join("space.tmp")).unwrap();
            }
            let s = Space::load(&h.space).unwrap().unwrap();
            assert!(s.settings.enabled && s.settings.rollback.is_some());
            if !s.is_open() {
                space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
            }
            finish_refused(&h);
            assert_eq!(read(&s.rollback_dir().join("data/bridge.db")), "SQLite format 3");
            assert!(space::enable(&opts, &h.space, &*service, &space::FakeMounter, &stop).await.is_err());
        }
    }
}

#[tokio::test]
async fn finish_cli_consumes_only_a_complete_receipt_and_recovers_the_last_rename() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let settings = h.space.join("space.json");
    let good = std::fs::read(&settings).unwrap();
    let mut stale = Space::load(&h.space).unwrap().unwrap();
    for bad in [serde_json::json!({}), serde_json::json!({"originals":"x"}), Value::Bool(true)] {
        let mut partial: Value = serde_json::from_slice(&good).unwrap();
        partial["reopen_proof"] = bad;
        std::fs::write(&settings, serde_json::to_vec_pretty(&partial).unwrap()).unwrap();
        let before = snapshot(&h.home);
        finish_cli(&h, 1);
        assert!(space::finish(&mut stale).is_err());
        assert_eq!(snapshot(&h.home), before);
    }
    std::fs::write(&settings, &good).unwrap();
    finish_cli(&h, 0);
    let done = std::fs::read(&settings).unwrap();
    assert!(!stale.rollback_dir().exists());
    assert!(space::finish(&mut stale).is_err());
    assert_eq!(std::fs::read(&settings).unwrap(), done);
    // Exact disk state between deleting the last directory and renaming space.tmp.
    std::fs::write(&settings, &good).unwrap();
    std::fs::write(h.space.join("space.tmp"), &done).unwrap();
    finish_cli(&h, 0);
    assert_eq!(std::fs::read(&settings).unwrap(), done);
    assert!(!h.space.join("space.tmp").exists());
    finish_cli(&h, 0);
}

#[tokio::test]
async fn finish_does_not_inherit_a_receipt_after_failed_undo_or_retry() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    service.script.lock().unwrap().extend(["ok", "other"]);
    let (exec, _) = recorder();
    let opts = options(&h, true);
    let error = space::enable(&opts, &h.space, &*service, &space::FakeMounter, &exec).await.unwrap_err();
    assert!(format!("{error:#}").contains("encryption undone"));
    let mut off = Space::load(&h.space).unwrap().unwrap();
    assert!(!off.settings.enabled && off.settings.rollback.is_none());
    space::enable(&opts, &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let before = snapshot(&h.home);
    assert!(space::finish(&mut off).is_err());
    assert_eq!(snapshot(&h.home), before);
    finish_cli(&h, 0);
    let h = home();
    service.script.lock().unwrap().extend(["ok", "other"]);
    let stop: space::Exec = Arc::new(|_| Box::pin(async { anyhow::bail!("stop failed") }));
    let error = space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &stop).await.unwrap_err();
    assert!(format!("{error:#}").contains("rollback failed"));
    let s = Space::load(&h.space).unwrap().unwrap();
    space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
    finish_refused(&h);
}

#[tokio::test]
async fn finish_rechecks_local_keys_and_rejects_replayed_or_partial_inventories() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let mut s = Space::load(&h.space).unwrap().unwrap();
    let receipt = s.settings.reopen_proof.clone().unwrap();
    for rel in ["share", "keyservice.json", "cipher/fake.conf"] {
        let path = h.space.join(rel);
        let saved = std::fs::read(&path).unwrap();
        std::fs::write(&path, vec![b'x'; saved.len()]).unwrap();
        finish_refused(&h);
        std::fs::write(path, saved).unwrap();
    }
    let other = home();
    space::enable(&options(&other, true), &other.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let mut second = Space::load(&other.space).unwrap().unwrap();
    second.settings.reopen_proof = Some(receipt);
    second.save().unwrap();
    finish_refused(&other);
    std::env::set_var("HOME", &h.home);
    space::finish(&mut s).unwrap();
    assert!(s.settings.reopen_proof.is_none());
    // Simulate an interrupted deletion after staging, then removing just one original.
    let h = home();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let partial = Space::load(&h.space).unwrap().unwrap();
    let mut done = partial.settings.clone();
    done.reopen_proof = None;
    done.rollback = None;
    std::fs::write(h.space.join("space.tmp"), serde_json::to_vec_pretty(&done).unwrap()).unwrap();
    std::fs::remove_file(partial.rollback_dir().join("data/bridge.db")).unwrap();
    finish_refused(&h);
}

#[tokio::test]
async fn space_without_receipt_can_still_be_finished_after_a_full_reopen() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    // As a 1.2 bridge left it, or a failed save right after the check: the same switch, no receipt.
    let path = h.space.join("space.json");
    let mut legacy: Value = serde_json::from_str(&read(&path)).unwrap();
    assert!(legacy.as_object_mut().unwrap().remove("reopen_proof").is_some());
    std::fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();
    let mut s = Space::load(&h.space).unwrap().unwrap();
    assert!(s.settings.rollback.is_some() && s.settings.reopen_proof.is_none());
    let old = s.rollback_dir().join("hermes/profiles/vie/SOUL.md");
    let live = s.mount().join("hermes/profiles/vie/SOUL.md");
    std::fs::write(&live, "new content").unwrap();
    assert!(space::finish(&mut s).is_err());
    let archive = space::verify(&mut s, h.config.to_str().unwrap(), &*service, &space::FakeMounter, &exec).await.unwrap();
    let copy = archive.join("hermes/profiles/vie/SOUL.md");
    assert_eq!(read(&copy), read(&old));
    std::fs::write(&copy, "changed").unwrap();
    assert!(space::finish(&mut s).is_err());
    assert_eq!(read(&old), "Tu es Vie.");
    std::fs::write(&copy, read(&old)).unwrap();
    let mut s = Space::load(&h.space).unwrap().unwrap();
    space::finish(&mut s).unwrap();
    assert_eq!(read(&copy), "Tu es Vie.");
    assert_eq!(read(&live), "new content");
    assert!(!s.rollback_dir().exists() && s.settings.rollback.is_none());
}

#[tokio::test]
async fn legacy_text_marker_requires_a_real_reopen_before_cleanup() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, _) = recorder();
    space::enable(&options(&h, true), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let mut s = Space::load(&h.space).unwrap().unwrap();
    s.settings.reopen_proof = None;
    s.save().unwrap();
    std::fs::write(s.mount().join(space::MARKER), "BipAgents: this folder is the encrypted space, open.\n").unwrap();
    service.script.lock().unwrap().push("other");
    let config = h.config.to_str().unwrap();
    assert!(space::verify(&mut s, config, &*service, &space::FakeMounter, &exec).await.is_err());
    assert!(!s.is_open() && s.rollback_dir().exists());
    space::unlock(&s, &*service, &space::FakeMounter).await.unwrap();
    assert!(space::finish(&mut s).is_err());
    space::verify(&mut s, config, &*service, &space::FakeMounter, &exec).await.unwrap();
    space::finish(&mut s).unwrap();
    assert!(!s.rollback_dir().exists());
}

#[tokio::test]
async fn a_switch_to_rust_does_not_restart_the_old_gateways_on_unlock() {
    let _guard = SERIAL.lock().await;
    let h = home();
    let service = Service::new();
    let (exec, calls) = recorder();
    space::enable(&options(&h, false), &h.space, &*service, &space::FakeMounter, &exec).await.unwrap();
    let s = Space::load(&h.space).unwrap().unwrap();
    let original = read(&h.config);
    let rust = original.replace("[hermes]", "[hermes]\nrust_agent = true");
    std::fs::write(&h.config, rust).unwrap();
    calls.lock().unwrap().clear();
    space::start_units(&s, &exec).await.unwrap();
    assert!(calls.lock().unwrap().is_empty());
    std::fs::write(&h.config, original).unwrap();
    space::start_units(&s, &exec).await.unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn hosted_named_volumes_are_protected_including_the_first_one_created_later() {
    let _guard = SERIAL.lock().await;
    for existing in [false, true] {
        let h = home();
        std::fs::write(&h.config, format!("cloud = true\n{}", read(&h.config))).unwrap();
        let volumes = h.home.join(".local/share/containers/storage/volumes");
        if existing {
            std::fs::create_dir_all(volumes.join("share/_data")).unwrap();
            std::fs::write(volumes.join("share/_data/file"), "shared").unwrap();
        }
        let (exec, _) = recorder();
        space::enable(&options(&h, false), &h.space, &*Service::new(), &space::FakeMounter, &exec).await.unwrap();
        assert_eq!(std::fs::read_link(&volumes).unwrap(), h.space.join("open/volumes"));
        if existing {
            assert_eq!(read(&volumes.join("share/_data/file")), "shared");
        }
        let cfg = bipbridge::config::load_config(Some(&h.config.to_string_lossy())).unwrap();
        assert_eq!(cfg.place_home.as_deref().map(Path::new), Some(h.home.as_path()));
    }
}
