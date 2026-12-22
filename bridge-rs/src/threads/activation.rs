//! Offline, additive migration of the existing account. No replacement of
//! bridge.db, state.db, or the user's files. The bridge transaction is the
//! publication point. A crash before it commits leaves an explicit intent:
//! only the same generation can finish the interrupted operation.
use crate::agent_runtime::state_db::StateDb;
use crate::agents_admin::lab_profile::{delivery_root, migration_bridge, track, StateFile};
use crate::config::{load_config, Config};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;
use std::sync::OnceLock;

// One serving place per process. Only anomalies and known legacy profiles
// need an exception. A private profile created while serving still has to
// complete the normal native registration before it becomes writable.
#[derive(Default, Debug)]
struct Profiles {
    ordinary: BTreeSet<String>,
    blocked: BTreeSet<String>,
    changed: bool,
}

static SERVING: OnceLock<Profiles> = OnceLock::new();

pub(crate) fn serving() -> bool {
    SERVING.get().is_some()
}

pub(crate) fn read_only(name: &str) -> bool {
    SERVING.get().is_some_and(|p| p.blocked.contains(name))
}

pub(crate) fn ordinary(name: &str) -> bool {
    SERVING.get().is_some_and(|p| p.ordinary.contains(name))
}

pub(crate) const READ_ONLY_MESSAGE: &str = "This agent is read-only. Its conversation data could not be verified.";

pub(crate) fn check(name: &str) -> crate::web::ApiResult<()> {
    if read_only(name) {
        return Err(crate::web::HttpError::new(423, READ_ONLY_MESSAGE));
    }
    Ok(())
}

// The creation planner may reuse the display name but never the previous owner's id.
// Read birth receipts on each creation: private agents can be born and deleted
// without restarting the bridge. Failure to read the ledger stops only creation.
pub(crate) fn reserve_profile_ids(config: &Config, taken: &mut Vec<String>) -> Result<()> {
    let Some(profiles) = SERVING.get() else { return Ok(()) };
    let db = migration_bridge(config, false)?;
    let names: String =
        db.query_row("SELECT agents FROM conversation_release WHERE id=1 AND state='active'", [], |r| r.get(0))?;
    taken.extend(serde_json::from_str::<Vec<String>>(&names)?);
    let mut statement = db.prepare("SELECT agent FROM lab_native_profiles UNION SELECT agent FROM threads")?;
    for name in statement.query_map([], |row| row.get::<_, String>(0))? {
        taken.push(name?);
    }
    if table(&db, "conversation_retired")? {
        let mut retired = db.prepare("SELECT agent FROM conversation_retired")?;
        for name in retired.query_map([], |row| row.get::<_, String>(0))? {
            taken.push(name?);
        }
    }
    taken.extend(profiles.ordinary.iter().cloned());
    taken.extend(profiles.blocked.iter().cloned());
    Ok(())
}

// A project or family agent created after activation may have neither a birth
// receipt nor a conversation yet. Retire its id before removing its directory.
// On interruption the existing agent remains usable, only reuse is forbidden.
pub(crate) fn retire(config: &Config, name: &str) -> Result<()> {
    let mut db = migration_bridge(config, true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let status = current(&tx)?;
    ensure!(status.state == "active", "conversation migration unavailable");
    if !table(&tx, "conversation_retired")? {
        tx.execute_batch("CREATE TABLE conversation_retired(agent TEXT PRIMARY KEY NOT NULL)")?;
        track(&tx, "conversation_retired", status.generation)?;
    }
    tx.execute("INSERT INTO conversation_retired(agent) VALUES(?) ON CONFLICT DO NOTHING", [name])?;
    tx.commit()?;
    Ok(())
}

const BRIDGE: &[&str] = &[
    "devices",
    "threads",
    "thread_segments",
    "thread_sends",
    "thread_instant",
    "long_text_files",
    "thread_files",
    "notifications",
    "watched_runs",
    "outbox",
    "cron_jobs",
    "turn_times",
    "lab_native_profiles",
    "lab_requests",
    "lab_deliveries",
    "lab_dispatch",
    "lab_deletions",
    "lab_uploads",
    "lab_held_cards",
];
const PROFILE: &[&str] = &[
    "messages",
    "sessions",
    "system_prompts",
    "session_model_usage",
    "state_meta",
    "gateway_routing",
    "resumable_subagents",
];

#[derive(Debug, Serialize)]
struct Status {
    state: String,
    generation: i64,
    dirty: bool,
}

impl Status {
    fn inactive() -> Self {
        Self { state: "inactive".into(), generation: 0, dirty: false }
    }
}

fn table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=? AND type='table')", [name], |r| r.get(0))?)
}

fn clean_source(db: &Connection) -> Result<()> {
    ensure!(
        !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name GLOB 'lab_*')", [], |r| r
            .get::<_, bool>(0))?,
        "unidentified conversation generation"
    );
    ensure!(db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok", "damaged database");
    Ok(())
}

fn ensure_managed(cfg: &Config) -> Result<()> {
    ensure!(
        cfg.cloud
            && cfg.hermes.rust_agent
            && !cfg.hermes.coexist_hermes
            && crate::agent_runtime::all_agents_enabled(cfg)
            && std::env::var_os("BIPAGENTS_LAB_REFONTE").is_none()
            && !crate::agent_restart::existing_hermes(cfg)
            && crate::profile_files::hands_off_home(cfg).is_none(),
        "requires the managed native engine"
    );
    // The configuration parser deliberately ignores coexistence on cloud.
    // Reject a contradictory declaration instead of converting that home.
    let path = Path::new(cfg.source_path.as_deref().context("missing place config")?);
    let doc: toml::Table = std::fs::read_to_string(path)?.parse()?;
    let hermes = doc.get("hermes").context("missing engine")?;
    ensure!(
        doc.get("cloud").and_then(toml::Value::as_bool) == Some(true)
            && hermes.get("rust_agent").and_then(toml::Value::as_bool) == Some(true)
            && hermes.get("coexist_hermes").is_none_or(|v| v.as_bool() == Some(false)),
        "invalid place settings"
    );
    let existing = path.with_file_name("existing-hermes.json");
    if existing.try_exists()? {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(existing)?)?;
        ensure!(v["preexisting"] == false, "personal or unknown Hermes installation");
    }
    Ok(())
}

fn lock(cfg: &Config, exclusive: bool) -> Result<File> {
    let source = Path::new(cfg.source_path.as_deref().context("missing configuration")?);
    let file = File::open(source.parent().context("missing place")?)?;
    // A program being started here holds a copy of every open file until it runs: a lock just let go may last that
    // long. Wait for it, a real holder still refuses.
    let take = || if exclusive { file.try_lock() } else { file.try_lock_shared() };
    let mut tries = 25;
    while let Err(busy) = take() {
        tries -= 1;
        if tries == 0 {
            return Err(busy).context(if exclusive { "stop the bridge before changing conversation mode" } else { "conversation migration in progress" });
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(file)
}

fn current(db: &Connection) -> Result<Status> {
    if !table(db, "conversation_release")? {
        ensure!(!table(db, "lab_migration")?, "unmanaged conversation database");
        return Ok(Status::inactive());
    }
    let mut s = db.query_row("SELECT state,generation FROM conversation_release WHERE id=1", [], |r| {
        Ok(Status { state: r.get(0)?, generation: r.get(1)?, dirty: false })
    })?;
    ensure!(s.generation > 0, "missing generation");
    match s.state.as_str() {
        "active" => s.dirty = dirty(db, s.generation)?,
        "preparing" | "rolling_back" | "rolled_back" => {}
        _ => bail!("unknown conversation state"),
    }
    Ok(s)
}

fn dirty(db: &Connection, generation: i64) -> Result<bool> {
    let flag: i64 = db.query_row(
        "SELECT dirty FROM lab_migration WHERE singleton=1 AND phase='active' AND generation=?",
        [generation],
        |r| r.get(0),
    )?;
    ensure!(matches!(flag, 0 | 1), "invalid write marker");
    Ok(flag != 0)
}

fn observed(cfg: &Config) -> Result<Status> {
    let path = Path::new(&cfg.outbox.db_path);
    if !path.try_exists()? {
        return Ok(Status::inactive());
    }
    // Resolve the installation's data directory (including the open
    // encrypted volume), while still refusing a link at the database.
    let actual =
        path.parent().context("missing data root")?.canonicalize()?.join(path.file_name().context("missing database")?);
    let db = Connection::open_with_flags(actual, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    current(&db)
}

// One serving process per place. CLI utilities and the personal installation
// never enable the process-wide route table.
pub(crate) fn start(cfg: &Config) -> Result<Option<File>> {
    if !cfg.cloud || std::env::var("BIPAGENTS_LAB_REFONTE").as_deref() == Ok("1") {
        return Ok(None);
    }
    let (guard, profiles) = startup(cfg)?;
    if let Some(profiles) = profiles {
        for name in &profiles.blocked {
            tracing::error!(agent = %name, "Conversation profile could not be verified. This agent alone is read-only.");
        }
        SERVING.set(profiles).map_err(|_| anyhow::anyhow!("already serving"))?;
    }
    Ok(Some(guard))
}

fn startup(cfg: &Config) -> Result<(File, Option<Profiles>)> {
    let guard = lock(cfg, false)?;
    let modes = match observed(cfg)?.state.as_str() {
        "inactive" | "rolled_back" => None,
        "active" => {
            ensure_managed(cfg)?;
            let db = migration_bridge(cfg, false)?;
            let s = current(&db)?;
            ensure!(s.state == "active", "place changed");
            Some(inspect(cfg, &db, &s)?)
        }
        _ => bail!("interrupted migration, resume it before starting the bridge"),
    };
    Ok((guard, modes))
}

pub(crate) fn allow_engine_rollback(cfg: &Config) -> Result<Option<File>> {
    if !cfg.cloud {
        return Ok(None);
    }
    let guard = lock(cfg, false)?;
    // A failed first engine switch can be reverted while the legacy
    // service is still running. Once enrolled, require a stopped bridge.
    if observed(cfg)?.state == "inactive" {
        return Ok(Some(guard));
    }
    drop(guard);
    let guard = lock(cfg, true)?;
    ensure!(observed(cfg)?.state == "rolled_back", "roll back conversations before changing engines");
    Ok(Some(guard))
}

fn inventory(cfg: &Config) -> Result<String> {
    let mut names: Vec<_> = cfg.agents.values().map(|a| a.name.as_str()).collect();
    names.sort_unstable();
    ensure!(!names.windows(2).any(|p| p[0] == p[1]), "duplicate profile");
    Ok(serde_json::to_string(&names)?)
}

// The place ledger remains mandatory. A profile is enrolled either by
// the original migration or by a native birth receipt. A missing file or
// marker must NEVER turn either kind into an ordinary, writable profile.
fn inspect(cfg: &Config, db: &Connection, s: &Status) -> Result<Profiles> {
    let before: String = db.query_row("SELECT agents FROM conversation_release WHERE id=1", [], |r| r.get(0))?;
    let original: BTreeSet<String> = serde_json::from_str(&before)?;
    ensure!(serde_json::to_string(&original)? == before, "invalid initial inventory");
    let mut modes = Profiles { changed: s.dirty || before != inventory(cfg)?, ..Default::default() };
    for agent in cfg.agents.values() {
        let name = &agent.name;
        let native: bool =
            db.query_row("SELECT EXISTS(SELECT 1 FROM lab_native_profiles WHERE agent=?)", [name], |r| r.get(0))?;
        let initial = original.contains(name);
        let enrolled = initial || native;
        let verify = || -> Result<bool> {
            let root = delivery_root(cfg, agent)?;
            if !enrolled
                && root.join("state.db").symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                ensure!(!has_history(db, name)?, "missing history");
                return Ok(false);
            }
            StateFile::pin(&root, false)?.read_verified(|p| {
                if !enrolled {
                    // A family, project or ordinary import created after activation.
                    // Never downgrade an orphaned enrollment to the legacy path.
                    ensure!(
                        !table(p, "conversation_profile")?
                            && !table(p, "lab_profile_origin")?
                            && !table(p, "lab_migration")?
                            && !table(p, "lab_repair_keys")?,
                        "unregistered migration"
                    );
                    return Ok(false);
                }
                let modified = dirty(p, s.generation)?;
                if initial {
                    ensure!(
                        !native
                            && p.query_row("SELECT agent FROM conversation_profile WHERE id=1", [], |r| r
                                .get::<_, String>(0))?
                                == *name,
                        "profile mismatch"
                    );
                } else {
                    let origin: String = p.query_row(
                        "SELECT origin FROM lab_profile_origin WHERE singleton=1 AND agent=? AND born=?",
                        params![name, s.generation],
                        |r| r.get(0),
                    )?;
                    ensure!(modified && db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM lab_native_profiles WHERE agent=? AND origin=? AND born=?)",
                        params![name, origin, s.generation], |r| r.get::<_, bool>(0))?,
                        "profile registration mismatch");
                }
                Ok(modified)
            })
        };
        match verify() {
            Ok(modified) => {
                modes.changed |= modified;
                if !enrolled {
                    modes.ordinary.insert(name.clone());
                }
            }
            Err(_) => {
                modes.changed = true;
                modes.blocked.insert(name.clone());
            }
        }
    }
    Ok(modes)
}

// A migration/repair command may not certify a degraded place.
fn verify_active(cfg: &Config, db: &Connection, s: &Status) -> Result<bool> {
    let modes = inspect(cfg, db, s)?;
    ensure!(modes.blocked.is_empty(), "profile verification failed");
    Ok(modes.changed)
}

fn install_tracking(db: &Connection, generation: i64, tables: &[&str]) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE lab_repair_keys(name TEXT,pk TEXT,PRIMARY KEY(name,pk));
                      CREATE TABLE lab_import_gaps(name TEXT,pk TEXT,PRIMARY KEY(name,pk));",
    )?;
    db.execute("INSERT INTO lab_migration VALUES(1,'active',?,0)", [generation])?;
    for name in tables {
        track(db, name, generation)?;
    }
    Ok(())
}

fn validate_source(db: &Connection) -> Result<()> {
    clean_source(db)?;
    let v = StateDb::schema_version(db, false)?;
    ensure!(
        matches!(v, 33 | 34) || (v == 0 && !table(db, "sessions")? && !table(db, "messages")?),
        "unrecognized profile schema"
    );
    Ok(())
}

fn has_history(db: &Connection, agent: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM thread_segments WHERE agent=?1)
         OR EXISTS(SELECT 1 FROM thread_sends WHERE agent=?1)",
        [agent],
        |r| r.get(0),
    )?)
}

// Reject invalid inputs before persisting the intent. Check them again
// inside each write transaction to cover changes since this inspection.
fn preflight(cfg: &Config, db: &Connection) -> Result<()> {
    let mut paths = std::collections::HashSet::new();
    for agent in cfg.agents.values() {
        let root = delivery_root(cfg, agent)?;
        ensure!(paths.insert(root.clone()), "duplicate profile root");
        let known = has_history(db, &agent.name)?;
        if !known && !root.join("state.db").try_exists()? {
            continue;
        }
        StateFile::pin(&root, false)?.read_verified(|source| {
            if known {
                ensure!(table(source, "sessions")? && table(source, "messages")?, "missing history");
            }
            validate_source(source)
        })?;
    }
    Ok(())
}

fn enroll_profile(db: &Connection, name: &str, generation: i64) -> Result<()> {
    if table(db, "conversation_profile")? {
        ensure!(
            db.query_row("SELECT agent FROM conversation_profile WHERE id=1", [], |r| r.get::<_, String>(0))? == name
                && !dirty(db, generation)?,
            "different or modified profile"
        );
        return Ok(());
    }
    validate_source(db)?;
    // Schema extensions are additive. The existing sessions and messages
    // are the native source, including their original IDs and timestamps.
    StateDb::initialize_schema(db, false)?;
    super::lab_clock::register_profile(db)?;
    db.execute_batch("CREATE TABLE conversation_profile(id INTEGER PRIMARY KEY CHECK(id=1),agent TEXT NOT NULL);
        CREATE TABLE lab_migration(singleton INTEGER PRIMARY KEY CHECK(singleton=1),phase TEXT NOT NULL,generation INTEGER NOT NULL,dirty INTEGER NOT NULL DEFAULT 0);")?;
    db.execute("INSERT INTO conversation_profile VALUES(1,?)", [name])?;
    install_tracking(db, generation, PROFILE)
}

fn prepare(cfg: &Config, db: &mut Connection) -> Result<i64> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let s = current(&tx)?;
    let names = inventory(cfg)?;
    let generation = match s.state.as_str() {
        "inactive" => {
            clean_source(&tx)?;
            preflight(cfg, &tx)?;
            ensure!(table(&tx, "threads")? && table(&tx, "thread_segments")?, "missing bridge schema");
            tx.execute_batch(
                "CREATE TABLE conversation_release(id INTEGER PRIMARY KEY CHECK(id=1),
                state TEXT NOT NULL, generation INTEGER NOT NULL CHECK(generation>0), agents TEXT NOT NULL);",
            )?;
            // Random positive identity prevents borrowing a half-migrated
            // profile from a previous restoration of the same account.
            let g: i64 = tx.query_row("SELECT 1+(random() & 2147483647)", [], |r| r.get(0))?;
            tx.execute("INSERT INTO conversation_release VALUES(1,'preparing',?,?)", params![g, names])?;
            g
        }
        "preparing" => {
            ensure!(
                tx.query_row("SELECT agents FROM conversation_release WHERE id=1", [], |r| r.get::<_, String>(0))?
                    == names,
                "profile set changed"
            );
            s.generation
        }
        _ => bail!("conversation activation refused after rollback"),
    };
    tx.commit()?;
    Ok(generation)
}

pub(crate) fn activate(cfg: &Config, db: &mut Connection) -> Result<()> {
    let status = current(db)?;
    if status.state == "active" {
        verify_active(cfg, db, &status)?;
        return Ok(());
    }
    let generation = prepare(cfg, db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for agent in cfg.agents.values() {
        let root = delivery_root(cfg, agent)?;
        let has_history = has_history(&tx, &agent.name)?;
        let pin = StateFile::pin(&root, !has_history)?;
        let mut p = pin.writer(false)?;
        let pt = p.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if has_history {
            ensure!(table(&pt, "sessions")? && table(&pt, "messages")?, "missing history")
        }
        enroll_profile(&pt, &agent.name, generation)?;
        pt.commit()?;
    }
    tx.execute_batch(include_str!("lab.sql"))?;
    tx.execute_batch(include_str!("../lab_delivery.sql"))?;
    tx.execute_batch(include_str!("lab_dispatch.sql"))?;
    tx.execute_batch(include_str!("../held_approvals/cards.sql"))?;
    tx.execute_batch(include_str!("../agents/lab_registry.sql"))?;
    super::lab_clock::bridge(&tx)?;
    install_tracking(&tx, generation, BRIDGE)?;
    ensure!(
        tx.execute(
            "UPDATE conversation_release SET state='active' WHERE id=1 AND state='preparing' AND generation=?",
            [generation]
        )? == 1,
        "lost preparation"
    );
    let status = current(&tx)?;
    ensure!(!verify_active(cfg, &tx, &status)?, "modified during activation");
    tx.commit()?;
    Ok(())
}

// Revert routing, never restore an old snapshot over newer bytes. Once
// rolled back, the migration journal and the original rows remain in place.
fn untrack(db: &Connection, tables: &[&str], generation: i64) -> Result<()> {
    ensure!(!dirty(db, generation)?, "writes already recorded, rollback refused");
    for name in tables {
        for event in ["INSERT", "DELETE", "UPDATE"] {
            db.execute_batch(&format!("DROP TRIGGER guard_{name}_{event}; DROP TRIGGER repair_{name}_{event};"))?;
        }
    }
    ensure!(
        db.execute(
            "UPDATE lab_migration SET phase='rolled_back' WHERE singleton=1 AND generation=? AND dirty=0",
            [generation]
        )? == 1,
        "lost generation"
    );
    Ok(())
}

fn rollback(cfg: &Config, db: &mut Connection) -> Result<()> {
    let mut profiles = Vec::new();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let s = current(&tx)?;
    if s.state == "rolled_back" {
        return Ok(());
    }
    ensure!(
        matches!(s.state.as_str(), "active" | "rolling_back") && !s.dirty,
        "not active or writes already recorded, rollback refused"
    );
    ensure!(
        tx.query_row("SELECT agents FROM conversation_release WHERE id=1", [], |r| r.get::<_, String>(0))?
            == inventory(cfg)?,
        "profile set changed"
    );
    // Reserve all writers before changing any marker. If one profile is
    // missing, busy or dirty the active generation is left entirely intact.
    for agent in cfg.agents.values() {
        let pin = StateFile::pin(&delivery_root(cfg, agent)?, false)?;
        profiles.push((pin.writer(true)?, &agent.name));
    }
    let mut held = Vec::new();
    for (p, name) in &mut profiles {
        let pt = p.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            pt.query_row("SELECT agent FROM conversation_profile WHERE id=1", [], |r| r.get::<_, String>(0))? == **name,
            "profile mismatch"
        );
        if s.state == "rolling_back"
            && pt.query_row(
                "SELECT phase='rolled_back' AND dirty=0 AND generation=? FROM lab_migration WHERE singleton=1",
                [s.generation],
                |r| r.get::<_, bool>(0),
            )?
        {
            continue;
        }
        untrack(&pt, PROFILE, s.generation)?;
        held.push(pt);
    }
    tx.execute("UPDATE conversation_release SET state='rolling_back' WHERE id=1", [])?;
    tx.commit()?;
    for pt in held {
        pt.commit()?;
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    untrack(&tx, BRIDGE, s.generation)?;
    tx.execute("UPDATE conversation_release SET state='rolled_back' WHERE id=1", [])?;
    tx.commit()?;
    Ok(())
}

fn run(args: &[String]) -> Result<Status> {
    let [cmd, opt, path] = args else { bail!("expected activate, rollback or status and --config PATH") };
    ensure!(
        opt == "--config" && matches!(cmd.as_str(), "activate" | "rollback" | "status"),
        "invalid conversation operation"
    );
    let cfg = load_config(Some(path))?;
    if cmd == "status" {
        let mut s = observed(&cfg)?;
        if s.state == "active" {
            let db = migration_bridge(&cfg, false)?;
            s.dirty = inspect(&cfg, &db, &s)?.changed;
        }
        return Ok(s);
    }
    let _guard = lock(&cfg, true)?;
    ensure_managed(&cfg)?;
    let mut db = migration_bridge(&cfg, true)?;
    match cmd.as_str() {
        "activate" => activate(&cfg, &mut db)?,
        "rollback" => rollback(&cfg, &mut db)?,
        _ => unreachable!(),
    }
    let mut status = current(&db)?;
    if status.state == "active" {
        status.dirty = verify_active(&cfg, &db, &status)?;
    }
    Ok(status)
}

pub(crate) fn cli(args: &[String]) -> i32 {
    match run(args) {
        Ok(status) => {
            println!("{}", serde_json::to_string(&status).unwrap());
            0
        }
        Err(err) => {
            eprintln!("Conversation migration refused: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentConfig;

    fn place(dir: &Path) -> (Config, Connection) {
        let mut cfg = Config::with_key("fixture");
        let file = dir.join("bridge.toml");
        std::fs::write(&file, "cloud=true\n[hermes]\nrust_agent=true\n").unwrap();
        cfg.source_path = Some(file.to_string_lossy().into());
        cfg.cloud = true;
        cfg.hermes.rust_agent = true;
        cfg.hermes.home = dir.join("hub").to_string_lossy().into();
        cfg.hermes.hub_url = "http://127.0.0.1:1".into();
        cfg.outbox.db_path = dir.join("bridge.db").to_string_lossy().into();
        for name in ["lilas", "rose"] {
            cfg.agents.insert(name.into(), AgentConfig { name: name.into(), ..Default::default() });
            std::fs::create_dir_all(dir.join("hub/profiles").join(name)).unwrap();
        }
        let db = Connection::open(&cfg.outbox.db_path).unwrap();
        db.execute_batch(crate::store::SCHEMA).unwrap();
        crate::store::durable_writer(&db).unwrap();
        (cfg, db)
    }

    fn profile(dir: &Path, name: &str) -> Connection {
        Connection::open(dir.join("hub/profiles").join(name).join("state.db")).unwrap()
    }

    // Serving state belongs to one bridge process and must not affect neighbouring tests.
    fn isolated() -> bool {
        crate::test_process::isolated(&[])
    }

    #[tokio::test]
    async fn indirect_turns_cannot_break_the_neighbours_engine_health() {
        if isolated() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        drop(db);
        let path = root.path().join("hub/profiles/rose/state.db");
        std::fs::remove_file(&path).unwrap();
        let _guard = start(&cfg).unwrap();
        assert!(read_only("rose") && !read_only("lilas"));
        let rt = std::sync::Arc::new(crate::agent_runtime::RustAgentRuntime::new(
            reqwest::Client::new(),
            crate::config::SharedConfig::new(cfg.clone()),
        ));
        assert!(rt.health_lightweight().await.0);
        let attempts: Vec<_> = (0..3)
            .map(|i| {
                rt.start_run(&cfg.agents["rose"], serde_json::json!("Bonjour"), &format!("room-{i}"), None, None, None)
            })
            .collect();
        assert!(
            attempts.iter().all(|r| matches!(r, Err(crate::hermes::HermesError::Http { status: 423, .. }))),
            "unexpected admissions: {attempts:?}"
        );
        assert!(rt.health_lightweight().await.0);
        assert!(!rt.has_active_engine_failure_at(crate::py::time_time()));
        assert!(!path.exists());
    }

    #[test]
    fn deleted_profiles_keep_their_ids_but_not_their_display_names() {
        if isolated() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let (mut cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        drop(db);
        let _guard = start(&cfg).unwrap();
        cfg.agents.shift_remove("rose").unwrap();
        std::fs::remove_dir_all(root.path().join("hub/profiles/rose")).unwrap();
        let request = crate::agents_admin::NewAgent {
            name: "Rose".into(),
            kind: Some("daily".into()),
            lang: Some("fr".into()),
            ..Default::default()
        };
        let plan = crate::agents_admin::plan_agent(&cfg, &request).unwrap();
        assert_eq!(plan.name, "Rose");
        assert_eq!(plan.profile, "rose-2");
        let agent = crate::agents_admin::hub_agent(&cfg, &plan.profile, &plan.name, "fixture");
        assert_eq!(crate::agent_files::shown(&agent), "Rose");
        cfg.agents.insert(agent.name.clone(), agent);
        assert!(cfg.agent(Some("rose")).is_none());
        assert_eq!(crate::guide::find_agent(&cfg, "ROSE").unwrap().name, "rose-2");
    }

    #[tokio::test]
    async fn a_recreated_agent_keeps_its_label_even_when_it_leaves_a_room() {
        if isolated() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let (mut cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        drop(db);
        let _guard = start(&cfg).unwrap();
        let id = "jardin-2";
        let agent = crate::agents_admin::hub_agent(&cfg, id, "Jardin", "fixture");
        std::fs::create_dir_all(root.path().join("hub/profiles").join(id)).unwrap();
        cfg.agents.insert(id.into(), agent.clone());
        let room = crate::rooms::Room {
            id: "g000000000001".into(),
            title: "Sorties".into(),
            participants: vec!["lilas".into(), id.into()],
            ..Default::default()
        };
        crate::rooms::save(&cfg, &room).unwrap();
        assert_eq!(crate::routines::shown_agent(&cfg, id), "Jardin");
        assert_eq!(crate::agent_files::recipient(&cfg, "@Jardin").unwrap().name, id);
        let shared = crate::config::SharedConfig::new(cfg);
        let pushes = crate::push::PushService::new(
            shared.clone(),
            crate::store::Store::open(&shared.get().outbox.db_path).unwrap(),
            None,
            None,
            None,
        );
        assert_eq!(pushes.context(id).title, "Jardin");
        let run: crate::agents_admin::Run = std::sync::Arc::new(|_, _| Box::pin(async { Ok(String::new()) }));
        crate::agents_admin::delete_agent(&shared, &agent, &run).await.unwrap();
        let mut cfg = shared.get().as_ref().clone();
        assert!(crate::guide::find_agent(&cfg, "Jardin").is_none());
        let mut taken = Vec::new();
        reserve_profile_ids(&cfg, &mut taken).unwrap();
        assert!(taken.iter().any(|name| name == id));
        assert!(current(&migration_bridge(&cfg, false).unwrap()).unwrap().dirty);
        let next = crate::agents_admin::hub_agent(&cfg, "jardin-3", "Jardin", "fixture");
        cfg.agents.insert(next.name.clone(), next);
        let room = crate::rooms::load(&cfg, &room.id).unwrap();
        let data = crate::rooms::room_view(&cfg, &room, None);
        let member = &data["participants"][1];
        assert_eq!(member["gone"], true);
        assert_eq!(member["id"], id);
        assert_eq!(member["name"], "Jardin");
        assert_eq!(crate::rooms::names_of(&cfg, &room)[1].1, "Jardin");
        assert_eq!(crate::guide::find_agent(&cfg, "Jardin").unwrap().name, "jardin-3");
    }

    #[test]
    fn one_generation_and_clean_rollback() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        ensure_managed(&cfg).unwrap();
        assert_eq!(current(&db).unwrap().state, "inactive");
        activate(&cfg, &mut db).unwrap();
        let s = current(&db).unwrap();
        assert!(s.generation > 0 && !s.dirty);
        activate(&cfg, &mut db).unwrap();
        assert_eq!(current(&db).unwrap().generation, s.generation);
        assert!(allow_engine_rollback(&cfg).is_err());
        rollback(&cfg, &mut db).unwrap();
        rollback(&cfg, &mut db).unwrap();
        assert!(activate(&cfg, &mut db).is_err());
        assert_eq!(observed(&cfg).unwrap().state, "rolled_back");
        assert!(allow_engine_rollback(&cfg).is_ok());
        db.execute("INSERT INTO threads(id,agent,kind,created_at,updated_at) VALUES('t','rose','main','a','b')", [])
            .unwrap();
    }

    #[test]
    fn profile_write_fences_the_entire_place() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        profile(root.path(), "rose").execute("INSERT INTO state_meta(key,value) VALUES('x','y')", []).unwrap();
        let s = current(&db).unwrap();
        assert!(verify_active(&cfg, &db, &s).unwrap());
        assert!(rollback(&cfg, &mut db).is_err());
        assert_eq!(current(&db).unwrap().state, "active");
        assert!(!dirty(&profile(root.path(), "lilas"), s.generation).unwrap());
    }

    #[test]
    fn bridge_write_survives_restart() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        db.execute("INSERT INTO threads(id,agent,kind,created_at,updated_at) VALUES('t','rose','main','a','b')", [])
            .unwrap();
        drop(db);
        let mut db = migration_bridge(&cfg, true).unwrap();
        assert!(rollback(&cfg, &mut db).is_err());
        assert!(current(&db).unwrap().dirty);
    }

    #[test]
    fn interrupted_preparation_is_recoverable() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        let g = prepare(&cfg, &mut db).unwrap();
        let mut p = profile(root.path(), "lilas");
        let tx = p.transaction().unwrap();
        enroll_profile(&tx, "lilas", g).unwrap();
        tx.commit().unwrap();
        assert!(start(&cfg).is_err());
        assert!(allow_engine_rollback(&cfg).is_err());
        activate(&cfg, &mut db).unwrap();
        assert_eq!(current(&db).unwrap().generation, g);
        assert!(!dirty(&p, g).unwrap());
    }

    #[test]
    fn no_replacement_for_a_missing_history() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        db.execute("INSERT INTO thread_segments VALUES('lilas','s','t',1,'a','b')", []).unwrap();
        assert!(activate(&cfg, &mut db).is_err());
        assert!(!root.path().join("hub/profiles/lilas/state.db").exists());
        assert_eq!(current(&db).unwrap().state, "inactive");
    }

    #[test]
    fn serving_lock_and_personal_home() {
        let root = tempfile::tempdir().unwrap();
        let (mut cfg, _db) = place(root.path());
        let guard = start(&cfg).unwrap();
        assert!(lock(&cfg, true).is_err());
        assert!(allow_engine_rollback(&cfg).is_ok());
        drop(guard);
        assert!(lock(&cfg, true).is_ok());
        cfg.cloud = false;
        assert!(ensure_managed(&cfg).is_err());
        assert!(start(&cfg).unwrap().is_none());
    }

    #[test]
    fn foreign_generation_cannot_serve_or_roll_back() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        profile(root.path(), "rose").execute("UPDATE lab_migration SET generation=generation+1", []).unwrap();
        let modes = startup(&cfg).unwrap().1.unwrap();
        assert_eq!(modes.blocked, BTreeSet::from(["rose".into()]));
        assert!(modes.changed && modes.ordinary.is_empty());
        assert!(rollback(&cfg, &mut db).is_err());
        assert!(activate(&cfg, &mut db).is_err());
        assert_eq!(current(&db).unwrap().state, "active");
    }

    #[test]
    fn interrupted_rollback_can_only_resume_rollback() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        let g = current(&db).unwrap().generation;
        db.execute("UPDATE conversation_release SET state='rolling_back'", []).unwrap();
        untrack(&profile(root.path(), "rose"), PROFILE, g).unwrap();
        assert!(start(&cfg).is_err());
        assert!(activate(&cfg, &mut db).is_err());
        assert!(allow_engine_rollback(&cfg).is_err());
        rollback(&cfg, &mut db).unwrap();
        assert_eq!(current(&db).unwrap().state, "rolled_back");
        assert!(allow_engine_rollback(&cfg).is_ok());
    }

    /// 22/12, battery: the shared lock let go, a program starting in another thread still held it, « stop the bridge ».
    #[test]
    fn a_program_starting_beside_never_refuses_the_lock() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, _db) = place(root.path());
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        std::process::Command::new("true").status().unwrap();
                    }
                });
            }
            let refused = (0..300).filter(|_| {
                drop(lock(&cfg, false).unwrap());
                lock(&cfg, true).is_err()
            }).count();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(refused, 0);
        });
    }

    #[test]
    fn same_generation_does_not_authorize_another_agents_history() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        let dir = root.path().join("hub/profiles");
        std::fs::rename(dir.join("rose"), dir.join("tmp")).unwrap();
        std::fs::rename(dir.join("lilas"), dir.join("rose")).unwrap();
        std::fs::rename(dir.join("tmp"), dir.join("lilas")).unwrap();
        let s = current(&db).unwrap();
        assert!(verify_active(&cfg, &db, &s).is_err());
        let modes = startup(&cfg).unwrap().1.unwrap();
        assert_eq!(modes.blocked, BTreeSet::from(["rose".into(), "lilas".into()]));
        assert!(modes.changed && modes.ordinary.is_empty());
        assert!(activate(&cfg, &mut db).is_err());
        assert!(rollback(&cfg, &mut db).is_err());
    }

    #[test]
    fn ordinary_and_unused_profiles_added_after_activation_do_not_block_restart() {
        let root = tempfile::tempdir().unwrap();
        let (mut cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        for name in ["famille", "projet", "neuf"] {
            std::fs::create_dir(root.path().join("hub/profiles").join(name)).unwrap();
            cfg.agents.insert(name.into(), AgentConfig { name: name.into(), ..Default::default() });
            if name != "neuf" {
                StateDb::initialize_schema(&profile(root.path(), name), false).unwrap();
            }
        }
        let modes = startup(&cfg).unwrap().1.unwrap();
        assert!(modes.blocked.is_empty());
        assert_eq!(modes.ordinary, BTreeSet::from(["famille".into(), "projet".into(), "neuf".into()]));
        let s = current(&db).unwrap();
        assert!(verify_active(&cfg, &db, &s).unwrap());
        assert!(!root.path().join("hub/profiles/neuf/state.db").exists());
        assert!(rollback(&cfg, &mut db).is_err());
    }

    #[test]
    fn missing_enrolled_profile_does_not_block_restart_or_get_recreated() {
        let root = tempfile::tempdir().unwrap();
        let (cfg, mut db) = place(root.path());
        activate(&cfg, &mut db).unwrap();
        let file = root.path().join("hub/profiles/rose/state.db");
        std::fs::remove_file(&file).unwrap();
        let modes = startup(&cfg).unwrap().1.unwrap();
        assert_eq!(modes.blocked, BTreeSet::from(["rose".into()]));
        assert!(modes.changed && modes.ordinary.is_empty());
        assert!(rollback(&cfg, &mut db).is_err());
        assert!(!file.exists());
    }
}
