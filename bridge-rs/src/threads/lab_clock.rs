//! Mutation clocks are committed by SQLite with each source write. The two
//! stores are independent, so validate the pair before publishing a checkpoint.
//! lab_windows is only a bounded transport cache and never decides these clocks.
use super::{lab, lab_history, Threads};
use crate::{config::AgentConfig, web::ApiResult};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn install(db: &Connection, tables: &[&str]) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS lab_clock(
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), tick INTEGER NOT NULL CHECK(tick>=0));
        INSERT OR IGNORE INTO lab_clock(singleton,tick) VALUES(1,0);",
    )?;
    for table in tables {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            db.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS lab_tick_{table}_{event} AFTER {event} ON {table}
                 BEGIN
                   UPDATE lab_clock SET tick=tick+1 WHERE singleton=1;
                   SELECT CASE WHEN changes()<>1 THEN RAISE(ABORT,'missing lab clock') END;
                 END;"
            ))?;
        }
    }
    Ok(())
}

/// Create it, or replace the one an earlier version or schema left. Recreating it at every
/// restart would invalidate every schema proof.
pub(super) fn trigger(db: &Connection, name: &str, sql: &str) -> rusqlite::Result<()> {
    let sql = sql.trim();
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name=? AND sql=?)",
        [name, sql],
        |r| r.get(0),
    )? {
        return Ok(());
    }
    db.execute_batch(&format!("DROP TRIGGER IF EXISTS {name}; {sql};"))
}

/// Every column of the row but these is unchanged, those a later version adds too.
pub(super) fn same(db: &Connection, table: &str, but: &[&str]) -> rusqlite::Result<String> {
    db.query_row(
        &format!(
            r#"SELECT 'OLD.rowid IS NEW.rowid AND '||group_concat(printf('OLD."%w" IS NEW."%w"',name,name),' AND ')
               FROM pragma_table_info('{table}') WHERE name NOT IN ('{}')"#,
            but.join("','")
        ),
        [],
        |r| r.get(0),
    )
}

const OWNER_TABLES: &[&str] = &[
    "threads",
    "thread_segments",
    "thread_sends",
    "thread_instant",
    "thread_files",
    "turn_times",
    "notifications",
    "outbox",
    "lab_requests",
    "lab_dispatch",
    "lab_deletions",
];

pub(super) fn bridge(db: &Connection) -> rusqlite::Result<()> {
    // Called in the same transaction as the rest of the lab schema. A legacy
    // bridge-wide token cannot prove the history of one particular agent.
    let old: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='lab_clock')",
        [],
        |row| row.get(0),
    )?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS lab_agent_clock(
           agent TEXT PRIMARY KEY NOT NULL, tick INTEGER NOT NULL CHECK(typeof(tick)='integer' AND tick>=0));
         CREATE TRIGGER IF NOT EXISTS lab_phase_tick AFTER UPDATE OF phase,generation ON lab_migration
         WHEN OLD.phase<>NEW.phase OR OLD.generation<>NEW.generation
         BEGIN
           UPDATE lab_agent_clock SET tick=tick+1;
           SELECT CASE WHEN changes()<>(SELECT count(*) FROM lab_agent_clock)
             THEN RAISE(ABORT,'missing lab agent clock') END;
         END;",
    )?;
    if old {
        db.execute_batch(
            "INSERT INTO lab_agent_clock(agent,tick) SELECT DISTINCT agent,tick FROM threads CROSS JOIN lab_clock
               WHERE singleton=1 ON CONFLICT(agent) DO UPDATE SET tick=max(tick,excluded.tick);
             DELETE FROM lab_windows;",
        )?;
    }
    for table in OWNER_TABLES {
        for (event, owners, expected) in [
            ("INSERT", "SELECT NEW.agent AS owner", "1"),
            ("DELETE", "SELECT OLD.agent AS owner", "1"),
            ("UPDATE", "SELECT OLD.agent AS owner UNION SELECT NEW.agent", "1+(OLD.agent<>NEW.agent)"),
        ] {
            if old {
                db.execute_batch(&format!("DROP TRIGGER IF EXISTS lab_tick_{table}_{event};"))?;
            }
            if *table == "notifications" && event == "UPDATE" {
                // A reply's first read changes the badge, never the private timeline.
                // Mixed updates and moves must still tick every owner.
                let quiet = same(db, table, &["read_at"])?;
                let sql = format!(
                    "CREATE TRIGGER lab_owner_tick_notifications_UPDATE AFTER UPDATE ON notifications
                     WHEN NOT (OLD.type IS 'reply' AND OLD.state IS 'open' AND OLD.hidden IS 0
                       AND OLD.thread_id IS NOT NULL AND OLD.message_id IS NOT NULL AND OLD.read_at IS NULL
                       AND typeof(NEW.read_at)='text' AND length(NEW.read_at)>0 AND {quiet})
                     BEGIN
                       INSERT INTO lab_agent_clock(agent,tick) SELECT owner,1 FROM ({owners}) WHERE true
                         ON CONFLICT(agent) DO UPDATE SET tick=tick+1;
                       SELECT CASE WHEN changes()<>({expected}) THEN RAISE(ABORT,'missing lab agent clock') END;
                     END"
                );
                trigger(db, "lab_owner_tick_notifications_UPDATE", &sql)?;
                continue;
            }
            // Every changed owner, once each, including both ends of a move.
            // A suppressed write (RAISE IGNORE) must fail the source write too.
            db.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS lab_owner_tick_{table}_{event} AFTER {event} ON {table}
                 BEGIN
                   INSERT INTO lab_agent_clock(agent,tick) SELECT owner,1 FROM ({owners}) WHERE true
                     ON CONFLICT(agent) DO UPDATE SET tick=tick+1;
                   SELECT CASE WHEN changes()<>({expected}) THEN RAISE(ABORT,'missing lab agent clock') END;
                 END;"
            ))?;
        }
    }
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('lab_agent_clock') WHERE name='tail')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        db.execute_batch(
            "ALTER TABLE lab_agent_clock ADD COLUMN tail INTEGER NOT NULL DEFAULT 0;
             DROP TRIGGER IF EXISTS lab_turn_bump; DROP TRIGGER IF EXISTS lab_turn_reply;
             DROP TRIGGER IF EXISTS lab_turn_push;",
        )?;
    }
    // The writes that never touch an older message (lab_history.rs), each on its own: a turn may
    // make any number of them. mod.rs `bump` adds its own. Any other write is taken for a change.
    for (event, table, when) in [
        ("INSERT", "lab_requests", "true".to_owned()),
        ("UPDATE", "lab_requests", same(db, "lab_requests", &["run_id"])?),
        ("INSERT", "lab_dispatch", "true".to_owned()),
        ("UPDATE", "lab_dispatch", same(db, "lab_dispatch", &["phase", "plan"])?),
        // Its row does not exist yet. A send matched later to a stored row is an UPDATE.
        (
            "INSERT",
            "thread_sends",
            "EXISTS(SELECT 1 FROM lab_requests WHERE agent=NEW.agent AND client_id=NEW.client_id
             AND 'm_'||message_uid=NEW.message_id)"
                .to_owned(),
        ),
        ("INSERT", "notifications", "NEW.type='reply' AND NEW.state='open' AND NEW.hidden=0".to_owned()),
        (
            "UPDATE",
            "notifications",
            format!(
                "OLD.type='reply' AND OLD.push='pending' AND {}",
                same(db, "notifications", &["push", "push_attempts"])?
            ),
        ),
    ] {
        let name = format!("lab_tail_{table}_{event}");
        let sql = format!(
            "CREATE TRIGGER {name} AFTER {event} ON {table} WHEN {when}
             BEGIN UPDATE lab_agent_clock SET tail=tail+1 WHERE agent=NEW.agent; END"
        );
        trigger(db, &name, &sql)?;
    }
    if old {
        db.execute_batch("DROP TABLE lab_clock;")?;
    }
    Ok(())
}

pub(super) fn register_profile(db: &Connection) -> rusqlite::Result<()> {
    install(db, &["messages", "sessions"])?;
    lab_history::install(db)
}

pub(crate) fn profile(db: &Connection) -> rusqlite::Result<()> {
    if lab::enabled() {
        // Installation always writes. Reserve the writer before reading the schema so
        // concurrent profile opens can wait instead of racing to upgrade a read transaction.
        let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        register_profile(&tx)?;
        tx.commit()?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    generation: Option<i64>,
    bridge: i64,
    profile: i64,
    pub(super) proof: Option<lab_history::Proof>,
    // Also bind the in-process reader to the current file permissions.
    source: Option<SourceId>,
}

// A read-only connection has no live transaction between requests. Reopen on
// replacement, even if the new database has the very same generation and tick.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceId {
    path: PathBuf,
    dev: u64,
    ino: u64,
    permissions: (u32, u32, u32),
}

fn identity(path: &std::path::Path) -> std::io::Result<Option<SourceId>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = path.metadata()?;
        Ok(Some(SourceId {
            path: path.to_owned(),
            dev: meta.dev(),
            ino: meta.ino(),
            permissions: (meta.uid(), meta.gid(), meta.mode()),
        }))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

#[derive(Default)]
pub(super) struct Readers(Mutex<VecDeque<(SourceId, Connection)>>);

impl Readers {
    fn checkout(&self, id: &SourceId) -> Option<Connection> {
        let mut readers = self.0.lock().ok()?;
        let i = readers.iter().position(|(key, _)| key == id)?;
        Some(readers.remove(i)?.1)
    }

    fn put(&self, id: SourceId, db: Connection) {
        let mut readers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        readers.retain(|(key, _)| key.path != id.path);
        if readers.len() >= 32 {
            readers.pop_front();
        }
        readers.push_back((id, db));
    }
}

pub(super) async fn read(threads: &Threads, agent: &AgentConfig) -> ApiResult<Stamp> {
    observe(threads, agent, true).await
}

// A fresh projection will neither consume nor publish a checkpoint. Observe
// both databases and the file identity, without proving append-only history.
pub(super) async fn fresh(threads: &Threads, agent: &AgentConfig) -> ApiResult<Stamp> {
    observe(threads, agent, false).await
}

async fn observe(threads: &Threads, agent: &AgentConfig, history: bool) -> ApiResult<Stamp> {
    let config = threads.config.get();
    let readers = Arc::clone(&threads.lab_readers);
    let owner = agent.clone();
    let store = threads.store.clone();
    let name = agent.name.clone();
    let account = store.path().to_owned();
    let (generation, bridge, unexplained, schema) = store
        .lab_transaction(move |db| {
            let row = db.query_row(
                "SELECT (SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0),
                    COALESCE(tick,0),COALESCE(tick-tail,0) FROM (SELECT 1) LEFT JOIN lab_agent_clock ON agent=?",
                [name],
                |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
            )?;
            let schema = if history { Some(lab_history::bridge_schema(db, OWNER_TABLES)?) } else { None };
            Ok((row.0, row.1, row.2, schema))
        })
        .await?;
    let (profile, valid, source, proof) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&config, &owner);
        let path = root.join("state.db");
        if !path.try_exists()? {
            return Ok((-1, generation == Some(0), None, None));
        }
        let source = identity(&path)?;
        let mut conn = match source.as_ref().and_then(|id| readers.checkout(id)) {
            Some(conn) => conn,
            None => Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        };
        let db = conn.transaction()?;
        let exists = |name: &str| {
            db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)", [name], |r| {
                r.get::<_, bool>(0)
            })
        };
        let observed: bool = db.query_row(
            "SELECT count(*)=6 FROM sqlite_master WHERE type='trigger' AND name IN (
             'lab_tick_messages_INSERT','lab_tick_messages_UPDATE','lab_tick_messages_DELETE',
             'lab_tick_sessions_INSERT','lab_tick_sessions_UPDATE','lab_tick_sessions_DELETE')",
            [],
            |r| r.get(0),
        )?;
        let tick = if observed && exists("lab_clock")? {
            db.query_row("SELECT tick FROM lab_clock WHERE singleton=1", [], |r| r.get(0))?
        } else {
            // No installed observer yet. Fully project this page on every request.
            -1
        };
        let valid = if exists("lab_migration")? {
            let other: Option<i64> = db
                .query_row("SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active'", [], |r| {
                    r.get(0)
                })
                .optional()?;
            other.is_some() && other == generation
        } else {
            (generation == Some(0) || super::activation::ordinary(&owner.name))
                && !exists("lab_repair_keys")?
                && !exists("conversation_profile")?
                && !exists("lab_profile_origin")?
        };
        let proof = match schema {
            Some(schema) => lab_history::read(&db, &path, &account, &owner, &config, (schema, unexplained), tick)?,
            None => None,
        };
        db.commit()?;
        if let Some(id) = &source {
            anyhow::ensure!(identity(&path)? == source, "profile replaced during clock read");
            readers.put(id.clone(), conn);
        }
        Ok((tick, valid, source, proof))
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Stamp { generation: generation.filter(|_| valid), bridge, profile, source, proof })
}

impl Stamp {
    pub(super) fn same_sources(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.bridge == other.bridge
            && self.profile == other.profile
            && self.source == other.source
    }

    pub(super) fn reusable(&self) -> bool {
        self.source.is_some() && self.generation.is_some() && self.profile >= 0 && self.proof.is_some()
    }

    pub(super) fn bridge_tick(&self) -> i64 {
        self.bridge
    }

    pub(super) fn version(&self) -> i64 {
        self.bridge.saturating_add(self.profile.max(0))
    }
    pub(super) fn active(&self) -> Option<i64> {
        self.generation
    }
    pub(super) fn history(&self) -> String {
        format!("{:?}/{}/{}", self.generation, self.bridge, self.profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_reads_compare_both_clocks_generation_and_profile_identity() {
        let original = Stamp {
            generation: Some(0), bridge: 8, profile: 9, proof: None,
            source: Some(SourceId { path: "state.db".into(), dev: 1, ino: 2, permissions: (3, 4, 0o600) }),
        };
        assert!(original.same_sources(&original));
        assert!(!original.reusable());
        for changed in [
            Stamp { generation: None, ..original.clone() },
            Stamp { generation: Some(1), ..original.clone() },
            Stamp { bridge: 9, ..original.clone() },
            Stamp { profile: 10, ..original.clone() },
            Stamp { source: None, ..original.clone() },
        ] {
            assert!(!original.same_sources(&changed));
        }
        let mut replaced = original.clone();
        replaced.source.as_mut().unwrap().ino += 1;
        assert!(!original.same_sources(&replaced));
        let mut restricted = original.clone();
        restricted.source.as_mut().unwrap().permissions.2 = 0;
        assert!(!original.same_sources(&restricted));
    }

    #[test]
    fn only_a_pure_first_reply_read_leaves_the_conversation_clock_alone() -> rusqlite::Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        tx.execute_batch(crate::store::SCHEMA)?;
        tx.execute_batch(include_str!("lab.sql"))?;
        tx.execute_batch(include_str!("lab_dispatch.sql"))?;
        tx.execute_batch(
            "CREATE TRIGGER lab_owner_tick_notifications_UPDATE AFTER UPDATE ON notifications
                          BEGIN SELECT RAISE(ABORT,'legacy observer'); END;",
        )?;
        bridge(&tx)?;
        let schema = lab_history::bridge_schema(&tx, OWNER_TABLES)?;
        assert!(schema > 0);
        bridge(&tx)?;
        assert_eq!(lab_history::bridge_schema(&tx, OWNER_TABLES)?, schema);
        tx.execute_batch(
            "INSERT INTO notifications(id,agent,type,thread_id,message_id,state,created_at)
             VALUES('n','a','reply','t','m','open','1');
             UPDATE notifications SET read_at='2' WHERE id='n';",
        )?;
        let tick = |owner: &str| {
            tx.query_row("SELECT tick FROM lab_agent_clock WHERE agent=?", [owner], |r| r.get::<_, i64>(0))
        };
        assert_eq!(tick("a")?, 1);
        tx.execute_batch(
            "UPDATE notifications SET read_at=NULL;
                          UPDATE notifications SET read_at='3',agent='b';",
        )?;
        assert_eq!((tick("a")?, tick("b")?), (3, 1));
        Ok(())
    }
}
