//! Mutation clocks are committed by SQLite with each source write. The two
//! stores are independent, so validate the pair before publishing a checkpoint.
//! lab_windows is only a bounded transport cache and never decides these clocks.
use super::{lab, lab_history, Segment, Thread};
use crate::{app::AppState, config::AgentConfig, store::Store, web::ApiResult};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;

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
    if old {
        db.execute_batch("DROP TABLE lab_clock;")?;
    }
    Ok(())
}

pub(crate) fn profile(db: &Connection) -> rusqlite::Result<()> {
    if lab::enabled() {
        let tx = db.unchecked_transaction()?;
        install(&tx, &["messages", "sessions"])?;
        lab_history::install(&tx)?;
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
}

pub(super) async fn read(state: &AppState, agent: &AgentConfig) -> ApiResult<Stamp> {
    let config = state.config();
    let owner = agent.clone();
    let store = state.store.clone();
    let name = agent.name.clone();
    let account = store.path().to_owned();
    let (generation, bridge, schema) = store
        .lab_transaction(move |db| {
            let row = db.query_row(
                "SELECT (SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0),
                    COALESCE((SELECT tick FROM lab_agent_clock WHERE agent=?),0)",
                [name],
                |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, i64>(1)?)),
            )?;
            let schema = lab_history::bridge_schema(db, OWNER_TABLES)?;
            Ok((row.0, row.1, schema))
        })
        .await?;
    let (profile, valid, proof) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&config, &owner);
        let path = root.join("state.db");
        if !path.try_exists()? {
            return Ok((-1, generation == Some(0), None));
        }
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let db = conn.unchecked_transaction()?;
        let exists = |name: &str| {
            db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)", [name], |r| {
                r.get::<_, bool>(0)
            })
        };
        let tick = if exists("lab_clock")? {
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
            generation == Some(0) && !exists("lab_repair_keys")?
        };
        let proof = lab_history::read(&db, &path, &account, &owner, &config, (schema, bridge), tick)?;
        Ok((tick, valid, proof))
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Stamp { generation: generation.filter(|_| valid), bridge, profile, proof })
}

impl Stamp {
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

// Cache only a no-change reply. The actual rows never go into the hot cache.
// A bounded set of private threads can be active on different devices.
struct Last {
    scope: (String, String, String, String),
    stamp: Stamp,
    sessions: Vec<String>,
    empty: Value,
}
const MAX_SCOPES: usize = 32;
static LAST: Mutex<VecDeque<Last>> = Mutex::new(VecDeque::new());

fn scope(store: &Store, thread: &Thread, tz: Option<&str>) -> (String, String, String, String) {
    (store.path().to_string(), thread.agent.clone(), thread.id.clone(), tz.unwrap_or_default().into())
}

pub(super) async fn hit(
    state: &AppState,
    thread: &Thread,
    stamp: &Stamp,
    since: Option<&str>,
    tz: Option<&str>,
    compact: bool,
) -> Option<Value> {
    let since = since?;
    let agent = &thread.agent;
    if stamp.generation.is_none()
        || stamp.proof.is_none()
        || !state.hub.pending_approvals(Some(agent)).is_empty()
        || !state.hub.pending_questions(agent).is_empty()
    {
        return None;
    }
    let (sessions, mut empty) = {
        let guard = LAST.lock().ok()?;
        let key = scope(&state.store, thread, tz);
        let last = guard.iter().find(|entry| entry.scope == key)?;
        if &last.stamp != stamp || last.empty["sync_cursor"] != since {
            return None;
        }
        (last.sessions.clone(), last.empty.clone())
    };
    if sessions.last().is_some_and(|s| state.hub.session_run(agent, s).is_some()) {
        return None;
    }
    let current = sessions.last().map(|s| crate::msg_queue::queues_of(state).get(agent).snapshot_of(agent, s));
    if empty["pending"]["queue"] != json!(current) {
        return None;
    }
    // A task can start outside either SQLite store. Conservatively take the full
    // path whenever the job registry has a launch for this conversation.
    let config = state.config();
    let name = agent.clone();
    if tokio::task::spawn_blocking(move || !crate::jobs::launched_all(&config, &name, &sessions, true).is_empty())
        .await
        .unwrap_or(true)
    {
        return None;
    }
    if compact {
        empty["unchanged"] = json!(true);
        empty.as_object_mut()?.remove("order");
        empty.as_object_mut()?.remove("window");
    }
    Some(empty)
}

pub(super) fn remember(
    store: &Store,
    thread: &Thread,
    segments: &[Segment],
    stamp: Stamp,
    tz: Option<&str>,
    answer: &Value,
) {
    let sessions = segments.iter().map(|s| s.session_id.clone()).collect();
    let p = &answer["pending"];
    if stamp.generation.is_none()
        || stamp.proof.is_none()
        || answer["read_only"] != false
        || !p["run"].is_null()
        || p["tasks"] != 0
        || !p["queue"]["running"].is_null()
        || p["queue"]["paused"] == true
        || p["queue"]["items"].as_array().is_some_and(|items| !items.is_empty())
        || ["background", "approvals", "questions"].iter().any(|k| p[*k].as_array().is_none_or(|a| !a.is_empty()))
    {
        return;
    }
    let mut empty = Value::Object(
        answer
            .as_object()
            .unwrap()
            .iter()
            .filter(|(k, _)| k.as_str() != "items")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    );
    for field in ["items", "deleted", "removed"] {
        empty[field] = json!([]);
    }
    empty["reset"] = json!(false);
    let scope = scope(store, thread, tz);
    let mut cache = LAST.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|entry| entry.scope != scope);
    if cache.len() >= MAX_SCOPES {
        cache.pop_front();
    }
    cache.push_back(Last { sessions, scope, stamp, empty });
}
