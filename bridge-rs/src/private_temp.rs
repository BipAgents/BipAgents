//! Scratch space for a single bridge operation. Keep it beside data, outside the trees exported to
//! agents and backups. Never create the mount point or use a cached decision that it is still open.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::beneath::{Dir, Kind};
use crate::sealed_keys::Place;
use crate::space;

const ROOT: &str = ".bridge-tmp";

fn unavailable() -> io::Error {
    io::Error::other("private scratch space unavailable")
}

fn exists(dir: &Dir, name: &str) -> io::Result<bool> {
    match dir.stat(name.as_ref()) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Only a genuinely unprotected place can use the system temporary directory. A vault alone
/// (vault.share, keyservice.json) is independent. A rollback leaves an empty open/ and enabled=false.
pub(crate) fn verified_mount(place: &Place) -> io::Result<Option<Dir>> {
    let mount = place.space.join("open");
    let inside = place.data.starts_with(&mount)
        || place.data.ends_with(".local/share/bipagents/space/open/data")
        || place.data.canonicalize().is_ok_and(|data| data.starts_with(&mount));
    let control = match Dir::open_exact(&place.space) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !inside => {
            return match place.space.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                _ => Err(unavailable()),
            };
        }
        Err(e) => return Err(e),
    };
    let settings = if exists(&control, "space.json")? {
        let mut bytes = Vec::new();
        control.open_file(Path::new("space.json"))?.take((1 << 20) + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 1 << 20 {
            return Err(unavailable());
        }
        // Settings has serde defaults. Do not let a missing flag silently mean "off".
        #[derive(serde::Deserialize)]
        struct Switch {
            enabled: bool,
        }
        let switch: Switch = serde_json::from_slice(&bytes)?;
        let settings: space::Settings = serde_json::from_slice(&bytes)?;
        switch.enabled.then_some(settings)
    } else {
        None
    };
    let Some(settings) = settings else {
        if inside
            || exists(&control, "cipher")?
            || exists(&control, "share")?
            || exists(&control, "locked.json")?
            || (exists(&control, "open")? && exists(&control.sub(Path::new("open"))?, space::MARKER)?)
        {
            return Err(unavailable());
        }
        return Ok(None);
    };
    if place.data != mount.join("data") || exists(&control, "locked.json")? {
        return Err(unavailable());
    }
    let open = control.sub(Path::new("open"))?;
    let dev = open.stat_self()?.dev;
    let fake = settings.backend == "fake" && std::env::var(space::FAKE_ENV).as_deref() == Ok("1");
    if !fake
        && (!cfg!(target_os = "linux")
            || !matches!(settings.backend.as_str(), "gocryptfs" | "")
            || dev == control.stat_self()?.dev)
    {
        return Err(unavailable());
    }
    #[cfg(target_os = "linux")]
    if !fake && !open.is_fuse()? {
        return Err(unavailable());
    }
    let marker = open.stat(space::MARKER.as_ref())?;
    if marker.kind != Kind::File || marker.dev != dev || open.sub(Path::new("data"))?.stat_self()?.dev != dev {
        return Err(unavailable());
    }
    Ok(Some(open))
}

fn protected_root(place: &Place) -> io::Result<Option<Dir>> {
    let Some(open) = verified_mount(place)? else { return Ok(None) };
    let dev = open.stat_self()?.dev;
    if !exists(&open, ROOT)? {
        match open.mkdir(ROOT.as_ref(), 0o700) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            result => result?,
        }
    }
    let root = open.sub(Path::new(ROOT))?;
    let st = root.stat_self()?;
    // SAFETY: geteuid has no preconditions.
    if st.dev != dev || st.mode != 0o700 || st.uid != unsafe { libc::geteuid() } {
        return Err(unavailable());
    }
    Ok(Some(root))
}

pub(crate) struct Folder {
    pub dir: Dir,
    pub path: PathBuf,
    pub name: String,
    parent: Option<Dir>,
}

impl Folder {
    pub fn protected(&self) -> bool {
        self.parent.is_some()
    }

    pub fn upload(place: &Place) -> io::Result<Option<Self>> {
        protected_root(place)?.map(|root| Self::create(root, "bipbridge-upload")).transpose()
    }

    pub fn page(place: &Place) -> io::Result<Self> {
        if let Some(root) = protected_root(place)? {
            return Self::create(root, "bip-page-check");
        }
        use std::os::unix::fs::DirBuilderExt;
        let name = new_name("bip-page-check");
        let path = std::env::temp_dir().join(&name);
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        let dir = Dir::open(&path).inspect_err(|_| {
            let _ = std::fs::remove_dir(&path);
        })?;
        Ok(Self { dir, path, name, parent: None })
    }

    fn create(root: Dir, prefix: &str) -> io::Result<Self> {
        let name = new_name(prefix);
        // Only creation and acquiring the lease need serialization with recovery, never the job.
        root.lock_exclusive()?;
        sweep_if_due(&root)?;
        root.mkdir(name.as_ref(), 0o700)?;
        let dir = root.sub_one(name.as_ref())?;
        dir.try_lock_exclusive()?;
        let path = dir.real_path()?;
        root.unlock()?;
        Ok(Self { dir, path, name, parent: Some(root) })
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Some(root) = &self.parent {
            if let (Ok(held), Ok(named)) = (self.dir.stat_self(), root.stat(self.name.as_ref())) {
                if (held.dev, held.ino) == (named.dev, named.ino) {
                    let _ = root.remove(self.name.as_ref());
                }
            }
        } else {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn new_name(prefix: &str) -> String {
    format!("{prefix}-{}-{}", std::process::id(), crate::py::uuid4_hex())
}

fn ours(name: &str) -> bool {
    let Some(tail) = name.strip_prefix("bip-page-check-").or_else(|| name.strip_prefix("bipbridge-upload-")) else {
        return false;
    };
    let Some((pid, id)) = tail.split_once('-') else { return false };
    pid.parse::<u32>().is_ok() && id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

// First use after a restart, then at most once per five minutes. No PID or age heuristic for liveness.
fn sweep_if_due(root: &Dir) -> io::Result<()> {
    static LAST: Mutex<Option<(PathBuf, Instant)>> = Mutex::new(None);
    let path = root.real_path()?;
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_ref().is_some_and(|(p, t)| *p == path && t.elapsed() < Duration::from_secs(300)) {
        return Ok(());
    }
    *last = Some((path, Instant::now()));
    drop(last);
    sweep(root)
}

fn sweep(root: &Dir) -> io::Result<()> {
    let owner = root.stat_self()?;
    for (name, st) in root.entries()? {
        if st.kind != Kind::Dir
            || st.dev != owner.dev
            || st.uid != owner.uid
            || st.mode != 0o700
            || !name.to_str().is_some_and(ours)
        {
            continue;
        }
        let Ok(dir) = root.sub_one(&name) else { continue };
        if dir.try_lock_exclusive().is_ok() {
            let _ = root.remove(&name);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    // Isolate both environment switches from other tests. The system temp path is deliberately
    // unusable in the child: even a short-lived cleartext copy must fail.
    pub fn isolated(test: impl FnOnce(Place)) {
        const LAB: &str = "BIP_TEST_TEMP_ROOT";
        if let Some(base) = std::env::var_os(LAB) {
            let tmp = tempfile::tempdir_in(base).unwrap();
            let space = tmp.path().canonicalize().unwrap().join("space");
            let place = Place::new(space.join("open/data"), space);
            fs::create_dir_all(&place.data).unwrap();
            fs::write(place.space.join("space.json"), r#"{"enabled":true,"backend":"fake"}"#).unwrap();
            fs::write(place.space.join("open").join(space::MARKER), "synthetic").unwrap();
            test(place);
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let blocked = base.join("not-a-directory");
        fs::write(&blocked, "untouched").unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", std::thread::current().name().unwrap()])
            .env("HOME", base.join("home"))
            .env_remove("BIPAGENTS_SPACE_DIR")
            .env(LAB, &base)
            .env(space::FAKE_ENV, "1")
            .env("TMPDIR", &blocked)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && log.contains("1 passed"), "{log} {}", String::from_utf8_lossy(&child.stderr));
        assert_eq!(fs::read_to_string(blocked).unwrap(), "untouched");
    }

    #[test]
    fn private_temp_refuses_a_lost_mount_bad_settings_or_redirected_storage() {
        isolated(|place| {
            let open = place.space.join("open");
            let marker = open.join(space::MARKER);
            let settings = place.space.join("space.json");
            let outside = place.space.join("outside");
            fs::create_dir(&outside).unwrap();
            let refused = || {
                assert!(Folder::upload(&place).is_err());
                assert!(Folder::page(&place).is_err());
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
            };
            assert!(Folder::upload(&Place::new(&outside, &place.space)).is_err());
            fs::write(place.space.join("locked.json"), "{}").unwrap();
            refused();
            fs::remove_file(place.space.join("locked.json")).unwrap();
            fs::remove_file(&marker).unwrap();
            refused();
            symlink(&settings, &marker).unwrap();
            refused();
            fs::remove_file(&marker).unwrap();
            fs::write(&marker, "synthetic").unwrap();
            fs::remove_file(&settings).unwrap();
            refused();
            for body in ["{", "{}", r#"{"enabled":false}"#, r#"{"enabled":true,"backend":"gocryptfs"}"#] {
                fs::write(&settings, body).unwrap();
                refused();
            }
            fs::write(&settings, r#"{"enabled":true,"backend":"fake"}"#).unwrap();
            symlink(&outside, open.join(ROOT)).unwrap();
            refused();
            fs::remove_file(open.join(ROOT)).unwrap();
            fs::create_dir(open.join(ROOT)).unwrap();
            fs::set_permissions(open.join(ROOT), fs::Permissions::from_mode(0o755)).unwrap();
            refused();
            fs::remove_dir(open.join(ROOT)).unwrap();
            fs::remove_dir(&place.data).unwrap();
            symlink(&outside, &place.data).unwrap();
            refused();
            fs::rename(&open, place.space.join("away")).unwrap();
            symlink(&outside, &open).unwrap();
            refused();
        });
    }

    #[test]
    fn private_temp_recovers_only_abandoned_jobs_and_never_follows_links() {
        isolated(|place| {
            let root = place.space.join("open").join(ROOT);
            let dir = protected_root(&place).unwrap().unwrap();
            let lost = new_name("bip-page-check");
            dir.mkdir(lost.as_ref(), 0o700).unwrap();
            fs::write(root.join(&lost).join("p.html"), "lost-page").unwrap();
            let other = root.join("unrelated");
            fs::write(&other, "keep").unwrap();
            symlink(&other, root.join(&lost).join("link")).unwrap();
            let decoy = root.join(new_name("bipbridge-upload"));
            symlink(&other, &decoy).unwrap();
            let first = Folder::page(&place).unwrap();
            assert!(!root.join(lost).exists());
            let second = Folder::upload(&place).unwrap().unwrap();
            assert_ne!(first.path, second.path);
            dir.lock_exclusive().unwrap();
            sweep(&dir).unwrap();
            dir.unlock().unwrap();
            assert!(first.path.is_dir() && second.path.is_dir());
            assert_eq!(fs::read_to_string(&decoy).unwrap(), "keep");
            let path = first.path.clone();
            drop(first);
            assert!(!path.exists() && second.path.is_dir());
            drop(second);
            assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
            // Even a replacement with the same name must not be deleted on drop.
            let swapped = Folder::page(&place).unwrap();
            let original = swapped.path.clone();
            fs::rename(&original, root.join("moved")).unwrap();
            fs::create_dir(&original).unwrap();
            fs::write(original.join("keep"), "other").unwrap();
            drop(swapped);
            assert_eq!(fs::read_to_string(original.join("keep")).unwrap(), "other");
        });
    }

    // Run explicitly with the installer's Python dependencies. The parent test
    // isolates HOME; no service, key server or real mount participates.
    #[test]
    #[ignore = "requires installer Python environment and an isolated loopback"]
    fn restored_roots_reopen_and_rollback() {
        struct Synthetic(std::sync::atomic::AtomicBool);
        #[async_trait::async_trait]
        impl space::ShareSource for Synthetic {
            async fn share(&self) -> Result<zeroize::Zeroizing<Vec<u8>>, space::ShareError> {
                let first = self.0.swap(false, std::sync::atomic::Ordering::SeqCst);
                Ok(zeroize::Zeroizing::new(vec![if first { 9 } else { 7 }; 32]))
            }
        }

        isolated(|_| {
            let home = PathBuf::from(std::env::var_os("BIP_TEST_TEMP_ROOT").unwrap()).join("home");
            assert_eq!(PathBuf::from(std::env::var_os("HOME").unwrap()), home);
            fs::create_dir(&home).unwrap();
            let data = home.join(".local/share/bipagents");
            let config = home.join(".config/bipagents/bridge.toml");
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            fs::create_dir_all(&data).unwrap();
            fs::create_dir(home.join(".hermes")).unwrap();
            let original = format!(
                "cloud=true\nbridge_key=\"synthetic\"\nhost=\"127.0.0.1\"\nport=0\ndata_dir=\"{}\"\n",
                data.display()
            );
            fs::write(&config, &original).unwrap();
            let options = space::EnableOptions {
                config_path: config.to_str().unwrap().into(),
                home: home.clone(),
                key_service: space::KeyService::default(),
                units: Vec::new(),
                allow_other: false,
                keep_rollback: true,
                backend: "fake".into(),
            };
            let load = || crate::config::load_config(config.to_str()).unwrap();
            let exec: space::Exec = std::sync::Arc::new(|_| panic!("unexpected service command"));
            let python = |code: &str| {
                let status = std::process::Command::new("python3")
                    .args(["-B", "-c", code])
                    .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../installer/tests"))
                    .env("TMPDIR", &home)
                    .status()
                    .unwrap();
                assert!(status.success());
            };
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
                let dir = data.join("space");
                let fake = space::FakeMounter;
                // First fail the reopen inside enable. This is the only safe restore window.
                let source = Synthetic(std::sync::atomic::AtomicBool::new(true));
                let error = space::enable(&options, &dir, &source, &fake, &exec).await.unwrap_err();
                assert!(format!("{error:#}").contains("encryption undone"));
                assert_eq!(fs::read_to_string(&config).unwrap(), original);
                let stale = Place::new(dir.join("open/data"), &dir);
                assert!(Folder::upload(&stale).is_err() && Folder::page(&stale).is_err());
                let plain = Place::of(&load());
                assert_eq!(plain.data, data);
                assert!(Folder::upload(&plain).unwrap().is_none());
                python("from pathlib import Path\nfrom bipinstall import backup\nassert backup._check_staging(Path.home(), backup.STAGE) is None");

                space::enable(&options, &dir, &source, &fake, &exec).await.unwrap();
                let mut s = space::Space::load(&dir).unwrap().unwrap();
                let service = fs::read(dir.join("keyservice.json")).unwrap();
                python(r#"from pathlib import Path
from test_space_roots import layout, restore_from, backup
base = Path.home()
backup.keep_fresh(base)
restore_from(layout(base.parent / "source", "custom.db"), base)"#);
                let before = Place::of(&load());
                assert_eq!(before, Place::new(s.mount().join("data"), &dir));
                space::lock(&s, &fake, &exec).await.unwrap();
                assert!(Folder::upload(&before).is_err() && Folder::page(&before).is_err());
                assert!(!config.exists());
                space::unlock(&s, &source, &fake).await.unwrap();
                s.clear_locked(); // as in the unlock command
                let restored = load();
                assert_eq!(Path::new(&restored.outbox.db_path), before.data.join("custom.db"));
                assert_eq!(fs::read(home.join(".hermes/witness")).unwrap(), b"restored");
                assert_eq!(fs::read(dir.join("keyservice.json")).unwrap(), service);
                let check = |place: Place| {
                    assert_eq!(place, before);
                    let root = s.mount().join(ROOT);
                    let upload = Folder::upload(&place).unwrap().unwrap();
                    let page = Folder::page(&place).unwrap();
                    assert_eq!(upload.path.parent(), Some(root.as_path()));
                    assert_eq!(page.path.parent(), Some(root.as_path()));
                };
                check(Place::of(&restored));
                python("from pathlib import Path\nfrom bipinstall import backup\nassert backup.back_to_fresh(Path.home())");
                check(Place::of(&load()));
                let fresh = fs::read(&config).unwrap();
                assert!(space::rollback(&mut s, &fake, &exec).await.is_err());
                assert_eq!(fs::read(&config).unwrap(), fresh);
                assert_eq!(fs::read_to_string(s.rollback_dir().join("config/bridge.toml")).unwrap(), original);
                assert!(s.settings.enabled && s.is_open());
                assert_eq!(Place::of(&load()), before);
                assert!(Folder::upload(&before).unwrap().is_some());
                python("from pathlib import Path\nfrom bipinstall import backup\nassert backup._check_staging(Path.home(), backup.STAGE) is not None");
            });
        });
    }

    #[test]
    fn private_temp_plain_vault_only_and_rollback_keep_system_temp() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let place = Place::new(base.join("data"), base.join("space"));
        assert!(Folder::upload(&place).unwrap().is_none());
        fs::create_dir(&place.space).unwrap();
        fs::write(place.space.join("vault.share"), "fake").unwrap();
        fs::write(place.space.join("keyservice.json"), "{}").unwrap();
        assert!(Folder::upload(&place).unwrap().is_none());
        fs::write(place.space.join("space.json"), r#"{"enabled":false}"#).unwrap();
        fs::create_dir(place.space.join("open")).unwrap();
        let folder = Folder::page(&place).unwrap();
        assert!(!folder.protected());
        assert_eq!(folder.path.parent().unwrap(), std::env::temp_dir());
        let path = folder.path.clone();
        drop(folder);
        assert!(!path.exists());
    }
}
