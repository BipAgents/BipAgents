//! Only the direct creator can hold this reservation. Never infer ownership
//! from an empty state.db, a session title, a retry, a claim or a spare.
use super::{ensure_rust_served, install_home, AgentConfig, Config, SharedConfig, PROFILE_ID};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const TABLES: &[&str] =
    &["messages", "sessions", "system_prompts", "session_model_usage", "state_meta", "gateway_routing"];
const ACTIVE: &str = "SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0";

fn open(path: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW)?)
}

fn identity(path: &Path, directory: bool) -> Result<(u64, u64)> {
    let m = path.symlink_metadata()?;
    ensure!(if directory { m.is_dir() } else { m.is_file() && m.nlink() == 1 }, "unsafe lab path");
    Ok((m.dev(), m.ino()))
}

fn active(db: &Connection) -> Result<i64> {
    Ok(db.query_row(ACTIVE, [], |r| r.get(0))?)
}

fn private(config: &Config, name: &str) -> bool {
    crate::threads::lab::enabled()
        && crate::agent_runtime::is_enabled(Some(config), name)
        && !crate::family_thread::is_common(config, name)
        && !crate::project_agent::is_project(config, name)
        && crate::agent_shares::shared_with(config, name).is_empty()
        && !crate::agent_shares::is_shared_with_me(config, name)
}

// A failed positive-generation creation must not fall through to the
// unguarded resume path or delete a pre-existing or already registered file.
pub(super) fn protected(config: &Config, name: &str) -> bool {
    private(config, name) && !matches!(open(Path::new(&config.outbox.db_path)).and_then(|db| active(&db)), Ok(0))
}

pub(super) struct Creation {
    bridge: (u64, u64),
    generation: i64,
    folder: PathBuf,
    reserved: Option<(u64, u64)>,
}

fn eligible(config: &Config, agent: &AgentConfig, folder: &Path) -> bool {
    let name = &agent.name;
    PROFILE_ID.is_match(name)
        && name != "default"
        && !config.agents.contains_key(name)
        && crate::profile_files::hands_off_home(config).is_none()
        && !crate::profile_files::hands_off(folder)
        && agent.space.is_none()
        && agent.host_home.is_none()
        && agent.hermes_home.is_none()
        && agent.hermes_url == format!("{}/p/{name}", config.hermes.hub_url)
        && crate::agent_runtime::profile::resolve_profile_dir(config, agent).0 == folder
}

impl Creation {
    pub(super) fn begin(config: &Config, agent: &AgentConfig, planned: &str, resume: bool) -> Result<Option<Self>> {
        if !private(config, planned) {
            return Ok(None);
        }
        let path = Path::new(&config.outbox.db_path);
        let bridge = identity(path, false)?;
        let generation = active(&open(path)?)?;
        let root = PathBuf::from(install_home(config)).join("profiles");
        let folder = root.join(planned);
        let reserved = if generation > 0 {
            ensure!(!resume && planned == agent.name && eligible(config, agent, &folder), "not a new private profile");
            fs::create_dir_all(&root)?;
            identity(&root, true)?;
            ensure!(!root.join(".deleted").join(planned).try_exists()?, "deleted profile");
            fs::create_dir(&folder)?;
            Some(identity(&folder, true)?)
        } else {
            None
        };
        Ok(Some(Self { bridge, generation, folder, reserved }))
    }

    pub(super) fn migrated(&self) -> bool {
        self.reserved.is_some()
    }

    // No await while locked. The registry must commit BEFORE publishing the
    // config. Reacquire and recheck both databases across that commit boundary.
    pub(super) fn publish(
        self,
        shared: &SharedConfig,
        agent: &AgentConfig,
        publish: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let config = shared.get();
        let path = Path::new(&config.outbox.db_path);
        let mut bridge = open(path)?;
        let tx = bridge.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let check = |db: &Connection| -> Result<()> {
            ensure!(identity(path, false)? == self.bridge && active(db)? == self.generation, "lab generation changed");
            Ok(())
        };
        check(&tx)?;
        let Some(dir) = self.reserved else {
            return publish();
        };
        ensure!(
            private(&config, &agent.name)
                && eligible(&config, agent, &self.folder)
                && identity(&self.folder, true)? == dir,
            "profile scope changed"
        );
        let state = self.folder.join("state.db");
        for suffix in ["-wal", "-shm", "-journal"] {
            ensure!(!self.folder.join(format!("state.db{suffix}")).try_exists()?, "unexpected profile journal");
        }
        let new = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&state)?;
        let file = (new.metadata()?.dev(), new.metadata()?.ino());
        let origin = uuid::Uuid::new_v4().simple().to_string();
        register(&tx, &agent.name, &origin, self.generation)?;
        let db = crate::agent_runtime::state_db::StateDb::open(&self.folder)?;
        ensure!(!db.is_read_only() && identity(&state, false)? == file, "profile replaced");
        let mut profile = open(&state)?;
        initialize(&mut profile, &agent.name, &origin, self.generation)?;
        ensure_rust_served(&config, agent, true)?;
        let proof = profile.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(active(&proof)? == self.generation && proof.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_profile_origin WHERE singleton=1 AND agent=? AND origin=? AND born=?)",
            params![agent.name, origin, self.generation], |r| r.get::<_,bool>(0))? && proof.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s JOIN lab_repair_keys k ON k.name='sessions' AND k.pk=json_array(s.id)
             WHERE s.title=? AND s.archived=0 AND s.hidden=0 AND s.parent_session_id IS NULL)",
            [crate::threads::LEGACY_MAIN_TITLE], |r| r.get::<_,bool>(0))?, "missing tracked Bot Chat");
        check(&tx)?;
        tx.commit()?;
        let gate = bridge.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check(&gate)?;
        let current = shared.get();
        ensure!(
            current.outbox.db_path == config.outbox.db_path
                && private(&current, &agent.name)
                && eligible(&current, agent, &self.folder)
                && identity(&self.folder, true)? == dir
                && identity(&state, false)? == file
                && registered(&gate, &agent.name, &origin, self.generation)?,
            "lab registration changed"
        );
        // gate and proof only hold locks. All writes have already committed.
        publish()
    }
}

// A pending welcome may outlive both the creator and its SQLite locks.
// Never initialize a database here. In particular, keep the mark and the
// pending welcome during maintenance or if a different profile was restored.
pub(super) fn finish_published(config: &Config, agent: &AgentConfig) -> Result<()> {
    let dir = super::profile_folder(config, agent);
    let path = dir.join("state.db");
    let file = identity(&path, false)?;
    let mut bridge = open(Path::new(&config.outbox.db_path))?;
    let gate = bridge.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let generation = active(&gate)?;
    let mut profile = open(&path)?;
    let proof = profile.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if generation == 0 {
        ensure!(
            !proof.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN
                 ('lab_migration','lab_profile_origin','lab_repair_keys'))",
                [],
                |r| r.get::<_, bool>(0)
            )?,
            "unexpected migrated profile"
        );
    } else {
        ensure!(active(&proof)? == generation, "inactive profile");
        let (origin, born): (String, i64) = proof.query_row(
            "SELECT origin,born FROM lab_profile_origin WHERE singleton=1 AND agent=?",
            [&agent.name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // Repair advances the active generation, never the generation of birth.
        let known: bool = gate.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_native_profiles p
             JOIN lab_repair_keys k ON k.name='lab_native_profiles' AND k.pk=json_array(p.agent)
             JOIN lab_migration m ON m.singleton=1 AND m.dirty=1 AND p.born BETWEEN 1 AND m.generation
             WHERE p.agent=? AND p.origin=? AND p.born=?)",
            params![agent.name, origin, born],
            |r| r.get(0),
        )?;
        ensure!(known, "profile registration changed");
    }
    ensure!(identity(&path, false)? == file, "profile replaced");
    let _ = fs::remove_file(dir.join(super::MAKING_MARK));
    Ok(())
}

fn registered(db: &Connection, agent: &str, origin: &str, generation: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM lab_native_profiles p JOIN lab_repair_keys k
        ON k.name='lab_native_profiles' AND k.pk=json_array(p.agent)
        JOIN lab_migration m ON m.singleton=1 AND m.phase='active' AND m.generation=p.born AND m.dirty=1
        WHERE p.agent=? AND p.origin=? AND p.born=?)",
        params![agent, origin, generation],
        |r| r.get(0),
    )?)
}

fn register(db: &Connection, agent: &str, origin: &str, generation: i64) -> Result<()> {
    // Older positive generations predate the registry. Require the actual
    // importer's journal and guard, never a manually incremented g0 marker.
    let guard: String =
        db.query_row("SELECT sql FROM sqlite_master WHERE type='trigger' AND name='guard_threads_INSERT'", [], |r| {
            r.get(0)
        })?;
    let expected = include_str!("lab_track.sql")
        .split_once("END;")
        .unwrap()
        .0
        .replace("{table}", "threads")
        .replace("{operation}", "INSERT")
        .replace("{generation}", &generation.to_string())
        + "END";
    ensure!(
        generation > 0
            && active(db)? == generation
            && guard.split_whitespace().eq(expected.split_whitespace())
            && db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM threads WHERE agent=? COLLATE NOCASE)
         AND NOT EXISTS(SELECT 1 FROM lab_import_gaps WHERE name='threads')",
                [agent],
                |r| r.get::<_, bool>(0)
            )?,
        "unproven migration or known profile"
    );
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='lab_native_profiles')", [], |r| {
        r.get::<_, bool>(0)
    })? {
        db.execute_batch(include_str!("lab_registry.sql"))?;
        track(db, "lab_native_profiles", generation)?;
    }
    db.execute("INSERT INTO lab_native_profiles VALUES(?,?,?)", params![agent, origin, generation])?;
    ensure!(registered(db, agent, origin, generation)?, "untracked profile");
    Ok(())
}

fn initialize(db: &mut Connection, agent: &str, origin: &str, generation: i64) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(
        generation > 0
            && tx.query_row(
                "SELECT (SELECT version FROM schema_version)=34
        AND NOT EXISTS(SELECT 1 FROM sessions) AND NOT EXISTS(SELECT 1 FROM messages)",
                [],
                |r| r.get::<_, bool>(0)
            )?
            && tx.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "not a fresh native schema"
    );
    tx.execute_batch(include_str!("lab_profile.sql"))?;
    tx.execute("INSERT INTO lab_profile_origin VALUES(1,?,?,?)", params![agent, origin, generation])?;
    tx.execute("INSERT INTO lab_migration VALUES(1,'active',?,1)", [generation])?;
    for table in TABLES {
        track(&tx, table, generation)?;
    }
    tx.commit()?;
    Ok(())
}

// Same key encoding and OLD + NEW semantics as migration.py::track.
fn track(db: &Connection, table: &str, generation: i64) -> Result<()> {
    let mut stmt = db.prepare("SELECT name FROM pragma_table_info(?) WHERE pk>0 ORDER BY pk")?;
    let fields = stmt.query_map([table], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(!fields.is_empty(), "missing profile key");
    let change = |row: &str| {
        let key = fields.iter().map(|f| format!(r#"{row}."{}""#, f.replace('"', "\"\""))).collect::<Vec<_>>().join(",");
        format!("INSERT INTO lab_repair_keys VALUES ('{table}',json_array({key})) ON CONFLICT DO NOTHING;")
    };
    let old = change("OLD");
    let new = change("NEW");
    for (operation, changes) in [("UPDATE", format!("{old} {new}")), ("INSERT", new), ("DELETE", old)] {
        db.execute_batch(
            &include_str!("lab_track.sql")
                .replace("{table}", table)
                .replace("{operation}", operation)
                .replace("{generation}", &generation.to_string())
                .replace("{changes}", &changes),
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn migrate_form_fixture(config: &Config) {
    let bridge = open(Path::new(&config.outbox.db_path)).unwrap();
    bridge
        .execute_batch(
            "UPDATE lab_migration SET generation=7;
         CREATE TABLE lab_import_gaps(name TEXT,pk TEXT,PRIMARY KEY(name,pk));
         CREATE TABLE lab_repair_keys(name TEXT,pk TEXT,PRIMARY KEY(name,pk));",
        )
        .unwrap();
    track(&bridge, "threads", 7).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents_admin::{hub_agent, publish_profile};

    fn place(root: &Path) -> (Config, AgentConfig, Connection) {
        assert!(crate::threads::lab::enabled());
        let mut cfg = Config::with_key("test");
        cfg.hermes.home = root.join("home").display().to_string();
        cfg.hermes.rust_agent = true;
        cfg.hermes.hub_url = "http://127.0.0.1:1".into();
        cfg.outbox.db_path = root.join("bridge.db").display().to_string();
        let db = Connection::open(&cfg.outbox.db_path).unwrap();
        db.execute_batch(include_str!("../threads/lab.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO lab_migration VALUES(1,'active',7,0);
            CREATE TABLE lab_import_gaps(name TEXT,pk TEXT,PRIMARY KEY(name,pk));
            CREATE TABLE lab_repair_keys(name TEXT,pk TEXT,PRIMARY KEY(name,pk));
            CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT);",
        )
        .unwrap();
        track(&db, "threads", 7).unwrap();
        let agent = hub_agent(&cfg, "lilas", "Lilas", "key");
        (cfg, agent, db)
    }

    #[test]
    #[ignore = "requires BIPAGENTS_LAB_REFONTE=1 in a separate process"]
    fn fresh_lab_keeps_unmarked_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let (cfg, agent, db) = place(temp.path());
        db.execute_batch(
            "UPDATE lab_migration SET generation=0; DROP TABLE lab_repair_keys; DROP TABLE lab_import_gaps",
        )
        .unwrap();
        let shared = SharedConfig::new(cfg.clone());
        let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
        assert!(!ticket.migrated());
        ensure_rust_served(&cfg, &agent, true).unwrap();
        let profile = open(&ticket.folder.join("state.db")).unwrap();
        ticket.publish(&shared, &agent, || publish_profile(&shared, &agent)).unwrap();
        assert!(active(&profile).is_err());
        assert!(shared.get().agents.contains_key("lilas"));
    }

    #[test]
    #[ignore = "requires BIPAGENTS_LAB_REFONTE=1 in a separate process"]
    fn registration_precedes_publication_and_survives_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let (cfg, agent, db) = place(temp.path());
        let shared = SharedConfig::new(cfg.clone());
        let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
        let path = ticket.folder.join("state.db");
        assert!(!shared.get().agents.contains_key("lilas"));
        ticket.publish(&shared, &agent, || publish_profile(&shared, &agent)).unwrap();
        assert!(shared.get().agents.contains_key("lilas"));
        let profile = open(&path).unwrap();
        let origin: String = profile.query_row("SELECT origin FROM lab_profile_origin", [], |r| r.get(0)).unwrap();
        assert!(registered(&db, "lilas", &origin, 7).unwrap());
        ensure_rust_served(&cfg, &agent, true).unwrap();
        assert_eq!(profile.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        profile.execute_batch("UPDATE lab_migration SET phase='maintenance'").unwrap();
        assert!(profile.execute("DELETE FROM sessions", []).is_err());
        profile.execute_batch("UPDATE lab_migration SET phase='active',generation=8").unwrap();
        assert!(profile.execute("DELETE FROM sessions", []).is_err());
    }

    #[test]
    #[ignore = "requires BIPAGENTS_LAB_REFONTE=1 in a separate process"]
    fn phase_generation_or_replacement_prevents_publication() {
        for change in ["phase='maintenance'", "generation=8", "generation=0", "dirty=0"] {
            let temp = tempfile::tempdir().unwrap();
            let (cfg, agent, db) = place(temp.path());
            let shared = SharedConfig::new(cfg.clone());
            let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
            let path = ticket.folder.join("state.db");
            if change == "dirty=0" {
                fs::write(&path, "foreign").unwrap();
            }
            db.execute(&format!("UPDATE lab_migration SET {change}"), []).unwrap();
            assert!(ticket.publish(&shared, &agent, || publish_profile(&shared, &agent)).is_err());
            assert!(!shared.get().agents.contains_key("lilas"));
            assert!(!path.exists() || fs::read(&path).unwrap() == b"foreign");
            assert_eq!(db.query_row("SELECT count(*) FROM lab_repair_keys", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    }

    #[test]
    #[ignore = "requires BIPAGENTS_LAB_REFONTE=1 in a separate process"]
    fn no_adoption_or_success_on_session_failure() {
        let temp = tempfile::tempdir().unwrap();
        let (mut cfg, mut agent, _db) = place(temp.path());
        let folder = PathBuf::from(&cfg.hermes.home).join("profiles/lilas");
        cfg.hermes.coexist_hermes = true;
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        cfg.hermes.coexist_hermes = false;
        agent.host_home = Some(cfg.hermes.home.clone());
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        agent.host_home = None;
        assert!(Creation::begin(&cfg, &agent, "lilas", true).is_err());
        assert!(!folder.exists());
        crate::agent_runtime::state_db::StateDb::open(&folder).unwrap();
        let profile = open(&folder.join("state.db")).unwrap();
        profile
            .execute_batch(
                "CREATE TRIGGER reject_session BEFORE INSERT ON sessions
            BEGIN SELECT RAISE(ABORT,'disk fault'); END;",
            )
            .unwrap();
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(ensure_rust_served(&cfg, &agent, true).is_err());
        assert!(active(&profile).is_err());
    }

    fn publish(cfg: &Config, agent: &AgentConfig) -> Result<()> {
        let shared = SharedConfig::new(cfg.clone());
        let ticket = Creation::begin(cfg, agent, &agent.name, false)?.unwrap();
        ticket.publish(&shared, agent, || publish_profile(&shared, agent))
    }

    #[test]
    #[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
    fn linked_ancestors_create_and_resume_but_never_follow_profile_links() {
        use std::os::unix::fs::symlink;
        for (outbox, home) in [(true, false), (false, true), (true, true)] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let real = root.join("real/account");
            fs::create_dir_all(&real).unwrap();
            symlink(root.join("real"), root.join("alias")).unwrap();
            let alias = root.join("alias/account");
            let (mut cfg, _, _db) = place(&real);
            if outbox {
                cfg.outbox.db_path = alias.join("bridge.db").display().to_string();
            }
            if home {
                cfg.hermes.home = alias.join("home").display().to_string();
            }
            let agent = hub_agent(&cfg, "lilas", "Lilas", "key");
            publish(&cfg, &agent).unwrap();
            let folder = real.join("home/profiles/lilas");
            let mark = folder.join(super::super::MAKING_MARK);
            fs::write(&mark, "pending").unwrap();
            let rose = hub_agent(&cfg, "rose", "Rose", "other");
            publish(&cfg, &rose).unwrap();
            let state = folder.join("state.db");
            let saved = folder.join("saved");
            fs::rename(&state, &saved).unwrap();
            for target in [&saved, &real.join("home/profiles/rose/state.db")] {
                symlink(target, &state).unwrap();
                assert!(finish_published(&cfg, &agent).is_err());
                fs::remove_file(&state).unwrap();
                fs::hard_link(target, &state).unwrap();
                assert!(finish_published(&cfg, &agent).is_err());
                fs::remove_file(&state).unwrap();
                fs::copy(target, &state).unwrap();
                if target != &saved {
                    assert!(finish_published(&cfg, &agent).is_err());
                }
                fs::remove_file(&state).unwrap();
                assert!(mark.is_file());
            }
            fs::rename(saved, &state).unwrap();
            let away = root.join("away");
            fs::rename(&folder, &away).unwrap();
            symlink(&away, &folder).unwrap();
            assert!(finish_published(&cfg, &agent).is_err());
            assert!(mark.is_file());
            fs::remove_file(&folder).unwrap();
            fs::rename(away, &folder).unwrap();
            finish_published(&cfg, &agent).unwrap();
            assert!(!mark.exists());
        }
    }

    #[test]
    #[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
    fn missing_bridge_is_never_bootstrapped_by_creation() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, agent, db) = place(tmp.path());
        drop(db);
        let path = Path::new(&cfg.outbox.db_path);
        fs::remove_file(path).unwrap();
        assert!(protected(&cfg, "lilas"));
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(!path.exists() && !Path::new(&cfg.hermes.home).join("profiles").exists());
        let _store = crate::store::Store::open(&cfg.outbox.db_path).unwrap();
        assert!(!protected(&cfg, "lilas"));
        assert!(!Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap().migrated());
    }

    #[test]
    #[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
    fn reject_replaced_anchors_and_unsafe_files() {
        use std::os::unix::fs::symlink;
        for fault in ["bridge", "hard", "profiles", "folder", "journal", "retarget", "personal"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let (mut cfg, agent, db) = place(&root);
            let profiles = root.join("home/profiles");
            let folder = profiles.join("lilas");
            let outside = root.join("personal");
            fs::create_dir(&outside).unwrap();
            let path = root.join("bridge.db");
            if fault == "personal" {
                cfg.hermes.coexist_hermes = true;
            }
            if fault == "profiles" {
                fs::create_dir_all(profiles.parent().unwrap()).unwrap();
                symlink(&outside, &profiles).unwrap();
            }
            if fault == "hard" {
                fs::hard_link(&path, root.join("hard")).unwrap();
            }
            if matches!(fault, "hard" | "profiles" | "personal") {
                assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
                assert!(!folder.exists());
            } else {
                let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
                match fault {
                    "bridge" => {
                        fs::rename(&path, root.join("old")).unwrap();
                        fs::copy(root.join("old"), &path).unwrap();
                    }
                    "folder" => {
                        fs::rename(&folder, root.join("old")).unwrap();
                        fs::create_dir(&folder).unwrap();
                    }
                    "journal" => symlink(outside.join("missing"), folder.join("state.db-wal")).unwrap(),
                    "retarget" => {
                        fs::rename(&profiles, root.join("old")).unwrap();
                        symlink(root.join("old"), &profiles).unwrap();
                    }
                    _ => unreachable!(),
                }
                let shared = SharedConfig::new(cfg);
                assert!(ticket.publish(&shared, &agent, || panic!("unsafe publication")).is_err());
                assert!(!folder.join("state.db").exists());
            }
            assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
            assert_eq!(db.query_row("SELECT count(*) FROM lab_repair_keys", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    }

    #[test]
    #[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
    fn encrypted_profile_requires_live_mount_and_exact_destinations() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let space = root.join("space");
        if std::env::var_os("BIP_TEST_PROFILE_CHILD").is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", std::thread::current().name().unwrap()])
                .env("BIP_TEST_PROFILE_CHILD", "1")
                .env(crate::space::DIR_ENV, &space)
                .env(crate::space::FAKE_ENV, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            return;
        }
        let space = crate::space::default_dir();
        let mount = space.join("open");
        let data = mount.join("data");
        let home = mount.join("hermes");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir(&home).unwrap();
        let alias = root.join("hub");
        symlink(&home, &alias).unwrap();
        let (mut cfg, _, _db) = place(&data);
        cfg.hermes.home = alias.display().to_string();
        let agent = hub_agent(&cfg, "lilas", "Lilas", "key");
        let marker = mount.join(crate::space::MARKER);
        let settings = space.join("space.json");
        fs::write(&settings, r#"{"enabled":true,"backend":"fake"}"#).unwrap();
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(!home.join("profiles").exists());
        fs::write(&marker, "open").unwrap();
        publish(&cfg, &agent).unwrap();
        let mark = home.join("profiles/lilas").join(super::super::MAKING_MARK);
        fs::write(&mark, "pending").unwrap();
        let rose = hub_agent(&cfg, "rose", "Rose", "other");
        let ticket = Creation::begin(&cfg, &rose, "rose", false).unwrap().unwrap();
        fs::remove_file(&marker).unwrap();
        assert!(ticket.publish(&SharedConfig::new(cfg.clone()), &rose, || panic!("closed")).is_err());
        assert!(!home.join("profiles/rose/state.db").exists());
        assert!(finish_published(&cfg, &agent).is_err());
        fs::write(&marker, "open").unwrap();
        fs::write(space.join("locked.json"), "{}").unwrap();
        assert!(finish_published(&cfg, &agent).is_err());
        fs::remove_file(space.join("locked.json")).unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&root, &alias).unwrap();
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(!root.join("profiles").exists());
        fs::remove_file(&alias).unwrap();
        symlink(&home, &alias).unwrap();
        let mut clear = cfg.clone();
        let (_other, _, _clear_db) = place(&root);
        clear.outbox.db_path = _other.outbox.db_path;
        assert!(Creation::begin(&clear, &rose, "rose", false).is_err());
        assert!(mark.exists());
        finish_published(&cfg, &agent).unwrap();
        assert!(!mark.exists());
    }
}
