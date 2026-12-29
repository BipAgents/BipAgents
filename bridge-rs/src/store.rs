//! SQLite storage (devices, outbox, watched runs, threads, notifications). sqlite3 calls run in a worker thread.
//!
//! The same file, schema and queries as the Python bridge (`bridge.db`, WAL, mode 0600): an install switches
//! between the two without losing anything. Rows come back as JSON objects with the columns in table order, as
//! Python's `dict(row)`.

use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use rusqlite::types::ValueRef;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Map, Value};

use crate::py;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS devices (
    token TEXT PRIMARY KEY,
    environment TEXT NOT NULL,
    agent_ids TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS outbox (
    id TEXT PRIMARY KEY,
    agent TEXT NOT NULL,
    ntfy_id TEXT,
    title TEXT,
    text TEXT NOT NULL,
    created_at TEXT NOT NULL,
    sent_at TEXT,
    session_id TEXT,
    audio_path TEXT,
    UNIQUE (agent, ntfy_id)
);
CREATE INDEX IF NOT EXISTS outbox_created_at ON outbox (created_at);
CREATE TABLE IF NOT EXISTS cron_jobs (
    agent TEXT NOT NULL,
    job TEXT NOT NULL,
    name TEXT,
    notify INTEGER NOT NULL DEFAULT 1,
    last_seen TEXT,
    PRIMARY KEY (agent, job)
);
CREATE TABLE IF NOT EXISTS watched_runs (
    agent TEXT NOT NULL,
    run_id TEXT NOT NULL,
    reply_run TEXT,
    session_id TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (agent, run_id)
);
DROP TABLE IF EXISTS ntfy_cursor;
CREATE TABLE IF NOT EXISTS threads (
    id TEXT PRIMARY KEY,
    agent TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT,
    origin TEXT,
    hidden INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS threads_one_main ON threads (agent) WHERE kind = 'main';
CREATE TABLE IF NOT EXISTS thread_segments (
    agent TEXT NOT NULL,
    session_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    linked TEXT NOT NULL,
    added_at TEXT NOT NULL,
    PRIMARY KEY (agent, session_id)
);
CREATE INDEX IF NOT EXISTS thread_segments_thread ON thread_segments (thread_id, position);
DROP TABLE IF EXISTS thread_messages;
CREATE TABLE IF NOT EXISTS thread_sends (
    agent TEXT NOT NULL,
    client_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    text TEXT NOT NULL,
    attachments TEXT,
    message_id TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (agent, client_id)
);
-- Begin reply and reaction migration
CREATE INDEX IF NOT EXISTS bubble_sends ON thread_sends(thread_id,message_id);
CREATE TABLE IF NOT EXISTS bubble_sources (
    thread TEXT NOT NULL, id TEXT NOT NULL, segment TEXT NOT NULL, row_id INTEGER NOT NULL,
    meta TEXT NOT NULL, PRIMARY KEY(thread,id)
);
CREATE INDEX IF NOT EXISTS bubble_segments ON bubble_sources(thread,segment);
CREATE TABLE IF NOT EXISTS bubble_quotes (
    thread TEXT NOT NULL, item TEXT NOT NULL, source TEXT NOT NULL, PRIMARY KEY(thread,item)
);
CREATE TABLE IF NOT EXISTS bubble_signs (
    thread TEXT NOT NULL, id TEXT NOT NULL, author TEXT NOT NULL, emoji TEXT NOT NULL,
    pending INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(thread,id,author)
);
CREATE INDEX IF NOT EXISTS bubble_pending ON bubble_signs(thread,pending,id);
CREATE TABLE IF NOT EXISTS bubble_links (
    thread TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY(thread,id)
);
CREATE TRIGGER IF NOT EXISTS bubble_quoted AFTER INSERT ON bubble_quotes BEGIN
    INSERT OR IGNORE INTO bubble_links VALUES(NEW.thread,NEW.source);
END;
CREATE TRIGGER IF NOT EXISTS bubble_reacted AFTER INSERT ON bubble_signs BEGIN
    INSERT OR IGNORE INTO bubble_links VALUES(NEW.thread,NEW.id);
END;
CREATE TRIGGER IF NOT EXISTS bubble_removed AFTER DELETE ON bubble_sources BEGIN
    DELETE FROM bubble_links WHERE thread=OLD.thread AND id=OLD.id;
    DELETE FROM bubble_signs WHERE thread=OLD.thread AND id=OLD.id;
    DELETE FROM bubble_quotes WHERE thread=OLD.thread AND item=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS bubble_segment_removed AFTER DELETE ON thread_segments BEGIN
    DELETE FROM bubble_sources WHERE thread=OLD.thread_id AND segment=OLD.session_id;
END;
CREATE TRIGGER IF NOT EXISTS bubble_send_removed AFTER DELETE ON thread_sends BEGIN
    DELETE FROM bubble_quotes WHERE thread=OLD.thread_id AND item='s_'||OLD.client_id;
END;
CREATE TRIGGER IF NOT EXISTS bubble_thread_removed AFTER DELETE ON threads BEGIN
    DELETE FROM bubble_sources WHERE thread=OLD.id;
    DELETE FROM bubble_quotes WHERE thread=OLD.id;
    DELETE FROM bubble_signs WHERE thread=OLD.id;
END;
-- End reply and reaction migration
CREATE INDEX IF NOT EXISTS thread_sends_recent ON thread_sends(agent,thread_id,created_at);
CREATE TABLE IF NOT EXISTS thread_instant (
    agent TEXT NOT NULL,
    client_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    text TEXT NOT NULL,
    by_model INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    PRIMARY KEY (agent, client_id)
);
CREATE TABLE IF NOT EXISTS long_text_files (
    agent TEXT NOT NULL,
    path TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (agent, path)
);
CREATE INDEX IF NOT EXISTS long_text_files_thread ON long_text_files (agent, thread_id);
CREATE TABLE IF NOT EXISTS turn_times (
    agent TEXT NOT NULL,
    run_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    started REAL NOT NULL,
    ended REAL NOT NULL,
    took TEXT NOT NULL,
    PRIMARY KEY (agent, run_id)
);
CREATE INDEX IF NOT EXISTS turn_times_session ON turn_times (agent, session_id, ended);
CREATE TABLE IF NOT EXISTS thread_files (
    agent TEXT NOT NULL,
    message_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    files TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (agent, message_id)
);
CREATE TABLE IF NOT EXISTS notifications (
    id TEXT PRIMARY KEY,
    agent TEXT NOT NULL,
    type TEXT NOT NULL,
    thread_id TEXT,
    message_id TEXT,
    ref_id TEXT,
    session_id TEXT,
    title TEXT,
    body_key TEXT,
    preview TEXT,
    args TEXT,
    state TEXT NOT NULL,
    created_at TEXT NOT NULL,
    read_at TEXT,
    hidden INTEGER NOT NULL DEFAULT 0,
    push TEXT,
    dedupe_key TEXT UNIQUE,
    push_attempts INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS notifications_agent ON notifications (agent, created_at);
CREATE INDEX IF NOT EXISTS notifications_thread ON notifications (thread_id, read_at);
";

/// A row as Python's `dict(row)`.
pub type Row = Map<String, Value>;

pub fn utcnow() -> DateTime<Utc> {
    Utc::now()
}

/// Canonical, lexicographically sortable UTC timestamp: 2026-10-04T08:15:00.123Z.
pub fn iso(dt: DateTime<Utc>) -> String {
    format!("{}{:03}Z", dt.format("%Y-%m-%dT%H:%M:%S."), dt.timestamp_subsec_micros() / 1000)
}

/// ISO 8601 (with `Z` or an offset; naive = UTC) or Unix seconds. Err: Python's ValueError.
pub fn parse_since(value: &str) -> Result<DateTime<Utc>, String> {
    let value = value.trim();
    if let Ok(seconds) = py::py_float(&Value::String(value.to_string())) {
        if seconds.is_finite() {
            let micros = (seconds * 1_000_000.0).round() as i64;
            return Utc.timestamp_micros(micros).single().ok_or_else(|| "year is out of range".to_string());
        }
        if seconds.is_nan() {
            return Err("cannot convert float NaN to integer".into());
        }
        return Err("cannot convert float infinity to integer".into());
    }
    let mut text = value.to_string();
    if text.ends_with('Z') || text.ends_with('z') {
        text.truncate(text.len() - 1);
        text.push_str("+00:00");
    }
    fromisoformat(&text)
        .ok_or_else(|| format!("Invalid isoformat string: {}", py::py_repr(&Value::String(text.clone()))))
}

/// Python 3.11+'s `datetime.fromisoformat` (the forms an app or a person sends), as UTC.
pub fn fromisoformat(text: &str) -> Option<DateTime<Utc>> {
    let chars: Vec<char> = text.chars().collect();
    // The date: YYYY-MM-DD or YYYYMMDD.
    let (date, rest) = if chars.len() >= 10 && chars[4] == '-' && chars[7] == '-' {
        (NaiveDate::parse_from_str(&chars[..10].iter().collect::<String>(), "%Y-%m-%d").ok()?, &chars[10..])
    } else if chars.len() >= 8 && chars[..8].iter().all(|c| c.is_ascii_digit()) {
        (NaiveDate::parse_from_str(&chars[..8].iter().collect::<String>(), "%Y%m%d").ok()?, &chars[8..])
    } else {
        return None;
    };
    if rest.is_empty() {
        return Some(Utc.from_utc_datetime(&date.and_time(NaiveTime::MIN)));
    }
    // Any single character separates the date from the time.
    let time_text: String = rest[1..].iter().collect();
    let (time_part, offset_seconds) = split_offset(&time_text)?;
    let time = parse_time(&time_part)?;
    let naive = NaiveDateTime::new(date, time);
    let utc = naive - Duration::seconds(offset_seconds);
    Some(Utc.from_utc_datetime(&utc))
}

fn split_offset(text: &str) -> Option<(String, i64)> {
    if let Some(pos) = text.find(['+', '-']) {
        let (time, off) = text.split_at(pos);
        let sign = if off.starts_with('-') { -1 } else { 1 };
        let off = &off[1..];
        let digits: String = off.chars().filter(|c| c.is_ascii_digit()).collect();
        let (h, m, s) = match digits.len() {
            2 => (digits[..2].parse::<i64>().ok()?, 0, 0),
            4 => (digits[..2].parse::<i64>().ok()?, digits[2..4].parse::<i64>().ok()?, 0),
            6.. => {
                (digits[..2].parse::<i64>().ok()?, digits[2..4].parse::<i64>().ok()?, digits[4..6].parse::<i64>().ok()?)
            }
            _ => return None,
        };
        if h >= 24 || m >= 60 {
            return None;
        }
        Some((time.to_string(), sign * (h * 3600 + m * 60 + s)))
    } else {
        Some((text.to_string(), 0))
    }
}

fn parse_time(text: &str) -> Option<NaiveTime> {
    let (main, frac) = match text.split_once(['.', ',']) {
        Some((a, b)) => (a, Some(b)),
        None => (text, None),
    };
    let digits: String = main.chars().filter(|c| *c != ':').collect();
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (h, m, s) = match digits.len() {
        2 => (digits[..2].parse().ok()?, 0, 0),
        4 => (digits[..2].parse().ok()?, digits[2..4].parse().ok()?, 0),
        6 => (digits[..2].parse().ok()?, digits[2..4].parse().ok()?, digits[4..6].parse().ok()?),
        _ => return None,
    };
    let micros = match frac {
        Some(f) if !f.is_empty() && f.chars().all(|c| c.is_ascii_digit()) => {
            let mut f6: String = f.chars().take(6).collect();
            while f6.len() < 6 {
                f6.push('0');
            }
            f6.parse::<u32>().ok()?
        }
        Some(_) => return None,
        None => 0,
    };
    NaiveTime::from_hms_micro_opt(h, m, s, micros)
}

struct Inner {
    path: String,
    conn: Mutex<Option<Connection>>,
}

/// An outbox message's `created_at`, a millisecond after the previous one when two land in the same millisecond.
/// The apps page with `since=<last created_at>` (strictly after): Python, slower, practically never stores two in one
/// millisecond; Rust does (two messages stored at once), and the second would never be fetched.
pub(crate) fn outbox_stamp() -> String {
    static LAST: std::sync::Mutex<Option<DateTime<Utc>>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let mut now = utcnow();
    if let Some(previous) = *last {
        let next = previous + chrono::Duration::milliseconds(1);
        if iso(now) <= iso(previous) {
            now = next;
        }
    }
    *last = Some(now);
    iso(now)
}

/// The bridge's database. Cheap to clone (one connection, shared, behind a lock, as in Python).
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

/// The optional columns of a new outbox message (`add_outbox`'s keyword arguments).
#[derive(Debug, Clone, Default)]
pub struct NewOutbox {
    pub title: Option<String>,
    /// The producer's key (column `ntfy_id`, its first producer's name): one message per key and agent.
    pub ntfy_id: Option<String>,
    pub session_id: Option<String>,
    /// Its files, a JSON list of attachments.
    pub attachments: Option<String>,
}

type Param = rusqlite::types::Value;

fn text(v: &str) -> Param {
    Param::Text(v.to_string())
}

fn opt(v: Option<&str>) -> Param {
    v.map(text).unwrap_or(Param::Null)
}

fn row_to_map(row: &rusqlite::Row<'_>, names: &[String]) -> rusqlite::Result<Row> {
    let mut map = Map::new();
    for (i, name) in names.iter().enumerate() {
        let value = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(f) => json!(f),
            ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
        };
        map.insert(name.clone(), value);
    }
    Ok(map)
}

/// A connection in WAL that waits up to `busy` for another connection's lock, for a database other connections open
/// too. Turning a new file into WAL reads its header then writes it, and SQLite never waits to turn a read into a
/// write (the busy timeout doesn't apply): two connections making the same file at once, one failed at once with
/// « database is locked ». That switch is tried again until `busy` is spent (public CI 07/12: an archive's first
/// records sample failed while the app's view and the nightly check opened the store it was making).
pub fn open_wal(path: &std::path::Path, busy: std::time::Duration) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(busy)?;
    let started = std::time::Instant::now();
    loop {
        match conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())) {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::DatabaseBusy && started.elapsed() < busy =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => return other.map(|()| conn),
        }
    }
}

// SQLite synchronous is connection-local. Check the effective setting, including
// on builds with a different default or a disabled/ignored PRAGMA. Never change
// the generic WAL opener (archives have their own policy).
pub(crate) fn durable_writer(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "synchronous", "FULL")?;
    check_writer(conn)
}

pub(crate) fn check_writer(conn: &Connection) -> rusqlite::Result<()> {
    let level: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
    let journal: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    // In-memory stores are used by unit tests. Never accept MEMORY/OFF for a file.
    let memory = journal == "memory" && conn.query_row(
        "SELECT file='' FROM pragma_database_list WHERE name='main'", [], |row| row.get::<_, bool>(0),
    )?;
    if level < 2 || !(memory || matches!(journal.as_str(), "wal" | "delete" | "truncate" | "persist")) {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some("unsafe SQLite delivery writer".into()),
        ));
    }
    Ok(())
}

/// How long after its start a message cut by a stop still gets its line (`watched_runs`).
const CUT_MESSAGE_DAYS: i64 = 30;

impl Store {
    pub fn open(path: &str) -> anyhow::Result<Store> {
        if path != ":memory:" {
            let dir = py::dirname(path);
            py::makedirs(if dir.is_empty() { "." } else { &dir }, 0o700)
                .with_context(|| format!("cannot create {dir}"))?;
        }
        // Python's sqlite3 waits 5 s for a lock by default.
        let conn = open_wal(std::path::Path::new(path), std::time::Duration::from_secs(5))
            .with_context(|| format!("cannot open {path}"))?;
        durable_writer(&conn)?;
        // what is deleted is written over, never left readable in the file's free pages (erase.rs)
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.execute_batch(SCHEMA)?;
        Self::migrate(&conn)?;
        crate::threads::lab::init(&conn)?;
        if path != ":memory:" {
            let _ = py::chmod(path, 0o600);
        }
        Ok(Store { inner: Arc::new(Inner { path: path.to_string(), conn: Mutex::new(Some(conn)) }) })
    }

    /// Columns added since the first schema (the Python bridge reads rows by name and ignores them).
    fn migrate(conn: &Connection) -> anyhow::Result<()> {
        let has = |table: &str, column: &str| -> anyhow::Result<bool> {
            let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
            let names = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<Vec<_>, _>>()?;
            Ok(names.iter().any(|n| n == column))
        };
        // a phone's key for sealed notifications (push.rs seal.rs): dropped with its row
        if !has("devices", "push_key")? {
            conn.execute_batch("ALTER TABLE devices ADD COLUMN push_key TEXT")?;
        }
        // NULL means an old registration whose owner is unknown. The bridge key uses an empty ID.
        if !has("devices", "device_id")? {
            conn.execute_batch("ALTER TABLE devices ADD COLUMN device_id TEXT")?;
        }
        // a Boîte message's files, as items (JSON list), never `MEDIA:` lines in its text (outbox.rs `ingest`)
        if !has("outbox", "attachments")? {
            conn.execute_batch("ALTER TABLE outbox ADD COLUMN attachments TEXT")?;
        }
        // Only messages journaled atomically by OutboxService opt into replay.
        // Old messages and the native delivery protocol keep NULL.
        if !has("outbox", "alert_urgent")? {
            conn.execute_batch("ALTER TABLE outbox ADD COLUMN alert_urgent INTEGER")?;
        }
        if !has("notifications", "push_attempts")? {
            conn.execute_batch("ALTER TABLE notifications ADD COLUMN push_attempts INTEGER NOT NULL DEFAULT 0")?;
        }
        // A pre-upgrade watch may have been silent. Only explicitly opted-in
        // foreground answers may be delivered after a restart.
        if !has("watched_runs", "reply_run")? {
            conn.execute_batch("ALTER TABLE watched_runs ADD COLUMN reply_run TEXT")?;
        }
        // the legacy push payload a notification's row kept: never read
        if has("notifications", "legacy")? {
            conn.execute_batch("ALTER TABLE notifications DROP COLUMN legacy")?;
        }
        Self::clean_titles(conn)
    }

    /// Titles kept with Hermes' wrapper of a steer or a note of the app's (21/11: a rescued task « [OUT-OF-BAND USER
    /// MESSAGE… », and from 29/10 « <!--bip:now … »; its conversation « 🧩 … », its report's Boîte title): cleaned at
    /// each opening until none is left (one cheap look once they are), NULL when nothing of the person's is left (the
    /// apps show their own words).
    fn clean_titles(conn: &Connection) -> anyhow::Result<()> {
        let like = format!("%{}%", crate::threads::timeline::STEER_OPEN);
        for table in ["threads", "outbox"] {
            let rows: Vec<(String, String)> = {
                let sql = format!("SELECT id, title FROM {table} WHERE title LIKE ?1 OR title LIKE '%<!--%'");
                let mut stmt = conn.prepare(&sql)?;
                let found = stmt.query_map([&like], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                found
                    .filter(|row| !matches!(row, Ok((_, t)) if !crate::threads::timeline::has_machinery(t)))
                    .collect::<Result<_, _>>()?
            };
            for (id, title) in &rows {
                let clean = crate::threads::timeline::title_text(title);
                conn.execute(&format!("UPDATE {table} SET title = ?1 WHERE id = ?2"), rusqlite::params![clean, id])?;
            }
            if !rows.is_empty() {
                tracing::info!(table, titles = rows.len(), "titles cleaned of Hermes' wrapper and the app's notes");
            }
        }
        Ok(())
    }

    pub fn path(&self) -> &str {
        &self.inner.path
    }

    pub fn close(&self) {
        let mut conn = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
        *conn = None;
    }

    pub(crate) async fn lab_transaction<T, F>(&self, f: F) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>) -> anyhow::Result<T> + Send + 'static,
    {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = store.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
            let conn = guard.as_mut().ok_or_else(|| anyhow!("closed database"))?;
            // A shared connection may have been reconfigured. Refuse before
            // running any reservation, publication or transport claim closure.
            check_writer(conn)?;
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let out = f(&tx)?;
            tx.commit()?;
            Ok(out)
        })
        .await?
    }

    fn exec_sync(&self, sql: &str, params: &[Param]) -> anyhow::Result<Vec<Row>> {
        let guard = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.as_ref().ok_or_else(|| anyhow!("Cannot operate on a closed database."))?;
        let mut stmt = conn.prepare(sql)?;
        let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
        let rows = stmt.query_map(params_from_iter(params.iter()), |row| row_to_map(row, &names))?;
        Ok(rows.collect::<rusqlite::Result<Vec<Row>>>()?)
    }

    fn count_sync(&self, sql: &str, params: &[Param]) -> anyhow::Result<usize> {
        let guard = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.as_ref().ok_or_else(|| anyhow!("Cannot operate on a closed database."))?;
        Ok(conn.execute(sql, params_from_iter(params.iter()))?)
    }

    /// `_run`: the query in a worker thread, its rows.
    pub async fn run(&self, sql: &str, params: Vec<Param>) -> anyhow::Result<Vec<Row>> {
        let store = self.clone();
        let sql = sql.to_string();
        tokio::task::spawn_blocking(move || store.exec_sync(&sql, &params)).await?
    }

    /// `_run_count`: the statement in a worker thread, how many rows it changed.
    pub async fn run_count(&self, sql: &str, params: Vec<Param>) -> anyhow::Result<usize> {
        let store = self.clone();
        let sql = sql.to_string();
        tokio::task::spawn_blocking(move || store.count_sync(&sql, &params)).await?
    }

    // -- runs watched for push (survive a restart) ----------------------------------------------

    pub async fn remember_run(&self, agent: &str, run_id: &str, session_id: Option<&str>) -> anyhow::Result<()> {
        self.remember_watch(agent, run_id, session_id, false).await
    }

    pub(crate) async fn remember_watch(
        &self,
        agent: &str,
        run_id: &str,
        session_id: Option<&str>,
        recover_reply: bool,
    ) -> anyhow::Result<()> {
        self.run(
            "INSERT INTO watched_runs (agent, run_id, session_id, created_at, reply_run) VALUES (?,?,?,?,?) \
             ON CONFLICT(agent, run_id) DO UPDATE SET session_id=COALESCE(excluded.session_id, session_id), \
             reply_run=CASE WHEN excluded.reply_run IS NULL THEN NULL ELSE watched_runs.reply_run END",
            vec![text(agent), text(run_id), opt(session_id), text(&iso(utcnow())), opt(recover_reply.then_some(run_id))],
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn follow_reply(&self, agent: &str, run: &str, next: &str) -> anyhow::Result<()> {
        self.run(
            "UPDATE watched_runs SET reply_run=? WHERE agent=? AND run_id=? AND reply_run IS NOT NULL",
            vec![text(next), text(agent), text(run)],
        )
        .await?;
        Ok(())
    }

    /// When the agent's replies (`outbox`) or watched runs (`watched_runs`) were made since `since` (agent_restart.rs:
    /// its quiet hour).
    pub async fn activity_times(&self, table: &str, agent: &str, since: &str) -> anyhow::Result<Vec<Row>> {
        let table = if table == "outbox" { "outbox" } else { "watched_runs" };
        let sql = format!("SELECT created_at FROM {table} WHERE agent=? AND created_at > ?");
        self.run(&sql, vec![text(agent), text(since)]).await
    }

    /// Where a long turn's time went (turn_status.rs `took`), for its last reply (threads `with_took`): numbers and the
    /// sites it went to; deleted with its conversation, its agent's, or after a while (`purge_turn_times`).
    pub async fn save_turn_time(&self, agent: &str, run_id: &str, session_id: &str, started: f64, ended: f64, took: &Value)
        -> anyhow::Result<()> {
        self.run(
            "INSERT OR REPLACE INTO turn_times (agent, run_id, session_id, started, ended, took) VALUES (?,?,?,?,?,?)",
            vec![text(agent), text(run_id), text(session_id), Param::Real(started), Param::Real(ended), text(&took.to_string())],
        )
        .await?;
        Ok(())
    }

    /// Every long turn's summary of the agent (all its conversations let go: threads `forget_agent`).
    pub async fn forget_agent_turn_times(&self, agent: &str) -> anyhow::Result<()> {
        self.run("DELETE FROM turn_times WHERE agent=?", vec![text(agent)]).await?;
        Ok(())
    }

    /// The long turns' summaries ended more than `older_than_days` ago (the outbox's retention, app.rs `purge_loop`):
    /// they name sites, never kept for ever (review R1). How many went.
    pub async fn purge_turn_times(&self, older_than_days: i64) -> anyhow::Result<usize> {
        let cutoff = crate::py::time_time() - older_than_days.max(0) as f64 * 86400.0;
        self.run_count("DELETE FROM turn_times WHERE ended < ?", vec![Param::Real(cutoff)]).await
    }

    /// A push reaching zero phones can still be a successful delivery (no
    /// device, muted, or already seen). The journal is the acknowledgement.
    pub(crate) async fn acknowledge_reply(&self, agent: &str, run_id: &str, message: &str) -> anyhow::Result<()> {
        self.run(
            "DELETE FROM watched_runs WHERE agent=?1 AND run_id=?2 AND EXISTS \
             (SELECT 1 FROM notifications WHERE dedupe_key='reply:' || ?1 || ':' || ?3)",
            vec![text(agent), text(run_id), text(message)],
        )
        .await?;
        Ok(())
    }

    pub async fn forget_run(&self, agent: &str, run_id: &str) -> anyhow::Result<()> {
        self.run("DELETE FROM watched_runs WHERE agent=? AND run_id=?", vec![text(agent), text(run_id)]).await?;
        Ok(())
    }

    /// The runs to look at after a restart. A person's message (`reply_run`) stays longer: it gets its answer's alert
    /// or a line however long the program was down, within `CUT_MESSAGE_DAYS`.
    pub async fn watched_runs(&self, max_age_seconds: f64) -> anyhow::Result<Vec<Row>> {
        let cutoff = iso(utcnow() - Duration::microseconds((max_age_seconds * 1_000_000.0) as i64));
        let messages = iso(utcnow() - Duration::days(CUT_MESSAGE_DAYS));
        self.run(
            "DELETE FROM watched_runs WHERE created_at < ? AND (reply_run IS NULL OR created_at < ?)",
            vec![text(&cutoff), text(&messages)],
        )
        .await?;
        self.run("SELECT * FROM watched_runs ORDER BY created_at", vec![]).await
    }

    /// The mute of each routine Hermes ran before the bridge did (routines.rs `migrate` reads it once).
    pub async fn cron_jobs(&self, agent: Option<&str>) -> anyhow::Result<Vec<Row>> {
        let (mut sql, mut params) = ("SELECT * FROM cron_jobs".to_string(), vec![]);
        if let Some(agent) = agent.filter(|a| !a.is_empty()) {
            sql.push_str(" WHERE agent=?");
            params.push(text(agent));
        }
        sql.push_str(" ORDER BY last_seen DESC");
        let rows = self.run(&sql, params).await?;
        Ok(rows
            .into_iter()
            .map(|mut r| {
                let notify = py::truthy(&r["notify"]);
                r.insert("notify".into(), Value::Bool(notify));
                r
            })
            .collect())
    }

    // -- devices -----------------------------------------------------------------------------

    pub async fn upsert_device(&self, token: &str, environment: &str, agent_ids: &[String]) -> anyhow::Result<Row> {
        self.upsert_device_keyed(token, environment, agent_ids, None).await
    }

    /// `upsert_device` with the phone's key for sealed notifications: each registration says it again; one without
    /// a key (an older app, a phone that lost it) drops the one kept, so nothing is sealed for a key nobody holds.
    pub async fn upsert_device_keyed(
        &self,
        token: &str,
        environment: &str,
        agent_ids: &[String],
        push_key: Option<&str>,
    ) -> anyhow::Result<Row> {
        let store = self.clone();
        let args = (token.to_owned(), environment.to_owned(), agent_ids.to_vec(), push_key.map(str::to_owned));
        tokio::task::spawn_blocking(move || store.register_device(&args.0, &args.1, &args.2, args.3.as_deref(), None))
            .await?
    }

    pub(crate) fn register_device(
        &self,
        token: &str,
        environment: &str,
        agent_ids: &[String],
        push_key: Option<&str>,
        owner: Option<&str>,
    ) -> anyhow::Result<Row> {
        let now = iso(utcnow());
        let mut ids = agent_ids.to_vec();
        ids.sort();
        ids.dedup();
        let ids_json = py::dumps(&json!(ids));
        let rows = self.exec_sync(
            "INSERT INTO devices (token, environment, agent_ids, created_at, updated_at, push_key, device_id) \
             VALUES (?,?,?,?,?,?,?) ON CONFLICT(token) DO UPDATE SET environment=excluded.environment, \
             agent_ids=excluded.agent_ids, updated_at=excluded.updated_at, push_key=excluded.push_key, \
             device_id=excluded.device_id RETURNING *",
            &[text(token), text(environment), text(&ids_json), text(&now), text(&now), opt(push_key), opt(owner)],
        )?;
        rows.first().map(Self::device).ok_or_else(|| anyhow!("device not stored"))
    }

    pub(crate) fn revoke_devices(&self, gone: Option<&[String]>) -> anyhow::Result<()> {
        if let Some(ids) = gone {
            if ids.is_empty() {
                return Ok(());
            }
            // A legacy token has no known owner until its phone registers again.
            self.count_sync(
                "DELETE FROM devices WHERE device_id IN (SELECT value FROM json_each(?))",
                &[text(&json!(ids).to_string())],
            )?;
        } else {
            self.count_sync("DELETE FROM devices", &[])?;
        }
        Ok(())
    }

    /// The phones registered with the bridge key, once that key became the device `id`'s (home_link.rs).
    pub(crate) fn own_devices(&self, id: &str) -> anyhow::Result<()> {
        self.count_sync("UPDATE devices SET device_id=? WHERE device_id=''", &[text(id)])?;
        Ok(())
    }

    pub async fn get_device(&self, token: &str) -> anyhow::Result<Option<Row>> {
        let rows = self.run("SELECT * FROM devices WHERE token=?", vec![text(token)]).await?;
        Ok(rows.first().map(Self::device))
    }

    pub async fn delete_device(&self, token: &str) -> anyhow::Result<bool> {
        Ok(self.run_count("DELETE FROM devices WHERE token=?", vec![text(token)]).await? > 0)
    }

    /// The same phone's other rows (same `push_key`, the phone's own key, never shared): a phone that moved to the
    /// publisher's relay keeps one row, not its APNs or Firebase token beside (two notifications per event). The
    /// tokens dropped are returned.
    pub async fn delete_same_phone(&self, token: &str, push_key: &str) -> anyhow::Result<Vec<String>> {
        let rows = self
            .run("SELECT token FROM devices WHERE push_key=? AND token<>?", vec![text(push_key), text(token)])
            .await?;
        let tokens: Vec<String> = rows.iter().filter_map(|r| r["token"].as_str().map(str::to_string)).collect();
        for other in &tokens {
            self.delete_device(other).await?;
        }
        Ok(tokens)
    }

    /// A device's row dropped only when it has this environment (a phone's former token, replaced).
    pub async fn delete_device_in(&self, token: &str, environment: &str) -> anyhow::Result<bool> {
        Ok(self.run_count("DELETE FROM devices WHERE token=? AND environment=?", vec![text(token), text(environment)]).await?
            > 0)
    }

    pub async fn devices_for_agent(&self, agent: &str) -> anyhow::Result<Vec<Row>> {
        let rows = self.run("SELECT * FROM devices", vec![]).await?;
        Ok(rows
            .iter()
            .map(Self::device)
            .filter(|dev| {
                let ids = dev["agent_ids"].as_array().cloned().unwrap_or_default();
                ids.is_empty() || ids.iter().any(|a| a.as_str() == Some(agent))
            })
            .collect())
    }

    fn device(row: &Row) -> Row {
        let mut out = Map::new();
        out.insert("token".into(), row["token"].clone());
        out.insert("environment".into(), row["environment"].clone());
        let ids = row["agent_ids"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or(json!([]));
        out.insert("agent_ids".into(), ids);
        out.insert("created_at".into(), row["created_at"].clone());
        out.insert("updated_at".into(), row["updated_at"].clone());
        for name in ["push_key", "device_id"] {
            if let Some(value) = row.get(name).filter(|v| v.is_string()) {
                out.insert(name.into(), value.clone());
            }
        }
        out
    }

    // -- outbox ------------------------------------------------------------------------------

    /// Insert a message; returns `None` when a message with this key was already stored.
    pub async fn add_outbox(&self, agent: &str, text_: &str, extra: NewOutbox) -> anyhow::Result<Option<Row>> {
        self.store_message(agent, text_, extra, None).await
    }

    /// The journal row is also the durable work item. Neither half can commit alone.
    pub(crate) async fn store_message(
        &self, agent: &str, body: &str, extra: NewOutbox, alert: Option<(&crate::notifications::NewRow<'_>, bool)>,
    ) -> anyhow::Result<Option<Row>> {
        let id = alert.and_then(|(row, _)| row.ref_id).map(str::to_owned).unwrap_or_else(py::uuid4_hex);
        let at = alert.and_then(|(row, _)| row.created_at).map(str::to_owned).unwrap_or_else(outbox_stamp);
        let values = vec![
            text(&id), text(agent), opt(extra.ntfy_id.as_deref()), opt(extra.title.as_deref()), text(body), text(&at),
            opt(extra.session_id.as_deref()), opt(extra.attachments.as_deref()),
            alert.map_or(Param::Null, |(_, urgent)| Param::Integer(i64::from(urgent))),
        ];
        let notice = alert.map(|(row, _)| crate::notifications::values(row));
        self.lab_transaction(move |tx| {
            let count = tx.execute(
                "INSERT OR IGNORE INTO outbox (id,agent,ntfy_id,title,text,created_at,session_id,attachments,alert_urgent)
                 VALUES (?,?,?,?,?,?,?,?,?)", params_from_iter(values),
            )?;
            if count == 0 {
                return Ok(None);
            }
            if let Some(params) = notice {
                anyhow::ensure!(tx.execute(crate::notifications::INSERT, params_from_iter(params))? == 1,
                    "outbox notification conflict");
            }
            let mut query = tx.prepare("SELECT * FROM outbox WHERE id=?")?;
            let names = query.column_names().map(str::to_owned).collect::<Vec<_>>();
            Ok(Some(query.query_row([id], |row| row_to_map(row, &names))?))
        }).await
    }

    /// Snapshot before starting any producers, so a live delivery never races its own replay.
    pub(crate) fn pending_messages(&self) -> anyhow::Result<Vec<Row>> {
        // Building the index reads old pages. A damaged journal must only disable replay.
        self.count_sync(
            "CREATE INDEX IF NOT EXISTS pending_boite ON notifications(ref_id) WHERE type='boite' AND push='pending'",
            &[],
        )?;
        self.exec_sync(
            "SELECT o.*, n.id AS notification, n.thread_id FROM notifications n
             JOIN outbox o ON o.id=n.ref_id AND o.agent=n.agent
             WHERE n.type='boite' AND n.push='pending' AND o.alert_urgent IS NOT NULL
             ORDER BY o.created_at", &[],
        )
    }

    pub async fn set_outbox_audio(&self, item_id: &str, path: &str) -> anyhow::Result<()> {
        self.run("UPDATE outbox SET audio_path=? WHERE id=?", vec![text(path), text(item_id)]).await?;
        Ok(())
    }

    pub async fn get_outbox(&self, item_id: &str) -> anyhow::Result<Option<Row>> {
        Ok(self.run("SELECT * FROM outbox WHERE id=?", vec![text(item_id)]).await?.into_iter().next())
    }

    pub async fn purge_outbox(&self, older_than_days: i64) -> anyhow::Result<Vec<Row>> {
        let cutoff = iso(utcnow() - Duration::days(older_than_days));
        let rows = self.run("SELECT id, audio_path FROM outbox WHERE created_at < ?", vec![text(&cutoff)]).await?;
        self.run("DELETE FROM outbox WHERE created_at < ?", vec![text(&cutoff)]).await?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_failed_notification_insert_rolls_back_the_message() {
        let store = Store::open(":memory:").unwrap();
        let notice = crate::notifications::NewRow {
            id: "n_1", agent: "test", kind: "boite", ref_id: Some("first"), dedupe: "duplicate",
            ..Default::default()
        };
        crate::notifications::insert(&store, &notice).await.unwrap();
        let conflict = crate::notifications::NewRow { id: "n_2", ref_id: Some("second"), ..notice };
        assert!(store.store_message("test", "Hello", NewOutbox::default(), Some((&conflict, false))).await.is_err());
        assert!(store.get_outbox("second").await.unwrap().is_none());
    }

    /// 21/11: titles kept with Hermes' wrapper (a rescued task's conversation « 🧩 [OUT-OF-BAND USER MESSAGE… », its
    /// report's Boîte title) cleaned when the store opens; the others untouched; nothing left, no title.
    #[test]
    fn titles_kept_with_hermes_wrapper_are_cleaned_at_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let cut = "[OUT-OF-BAND USER MESSAGE — a direct message from the user, d…";
        let wrapped = "[OUT-OF-BAND USER MESSAGE — a direct message from the user]\nVestes\n[/OUT-OF-BAND USER MESSAGE]";
        {
            let store = Store::open(&path).unwrap();
            let noted = "🧩 <!--bip:now samedi 21 novembre 2026, 01:44, Europe/Paris (UTC…";
            let titles =
                [("t_a", format!("🧩 {cut}")), ("t_b", format!("🧩 {wrapped}")), ("t_c", "Vacances".into()), ("t_d", noted.into())];
            for (id, title) in titles {
                store
                    .exec_sync(
                        "INSERT INTO threads (id, agent, kind, title, hidden, version, created_at, updated_at) \
                         VALUES (?,?,?,?,0,0,?,?)",
                        &[text(id), text(&format!("vie{id}")), text("task"), text(&title), text("x"), text("x")],
                    )
                    .unwrap();
            }
            store
                .exec_sync(
                    "INSERT INTO outbox (id, agent, title, text, created_at) VALUES (?,?,?,?,?)",
                    &[text("o1"), text("vie"), text(cut), text("Fini."), text("x")],
                )
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let titles: Vec<Value> = store
            .exec_sync("SELECT title FROM threads ORDER BY id", &[])
            .unwrap()
            .into_iter()
            .map(|r| r["title"].clone())
            .collect();
        assert_eq!(titles, [Value::Null, json!("🧩 Vestes"), json!("Vacances"), Value::Null]);
        assert_eq!(store.exec_sync("SELECT title FROM outbox", &[]).unwrap()[0]["title"], Value::Null);
    }

    #[test]
    fn iso_and_since() {
        let dt = Utc.with_ymd_and_hms(2026, 10, 4, 8, 15, 0).unwrap() + Duration::microseconds(123_999);
        assert_eq!(iso(dt), "2026-10-04T08:15:00.123Z");
        assert_eq!(iso(parse_since("2026-10-04T08:15:00.123Z").unwrap()), "2026-10-04T08:15:00.123Z");
        assert_eq!(iso(parse_since("2026-10-04T10:15:00+02:00").unwrap()), "2026-10-04T08:15:00.000Z");
        assert_eq!(iso(parse_since("2026-10-04T08:15:00").unwrap()), "2026-10-04T08:15:00.000Z");
        assert_eq!(iso(parse_since("2026-10-04").unwrap()), "2026-10-04T00:00:00.000Z");
        assert_eq!(iso(parse_since(" 0 ").unwrap()), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(parse_since("1.5").unwrap()), "1970-01-01T00:00:01.500Z");
        assert!(parse_since("yesterday").is_err());
    }

    /// Review R1 (17/11): where a long turn's time went (`turn_times`) names sites: never kept for ever. A row goes after
    /// `days` (the outbox's retention, app.rs `purge_loop`), with its conversation (threads `delete_thread`) and with all
    /// of the agent's (`forget_agent`).
    #[tokio::test]
    async fn review_r1_turn_times_go_after_a_while_with_their_conversation_and_their_agent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("bridge.db").to_str().unwrap()).unwrap();
        let now = crate::py::time_time();
        let took = json!({"secs": 80, "top": [{"what": "site", "site": "pharmacie-exemple.fr", "secs": 60}]});
        store.save_turn_time("vie", "r_old", "s1", now - 91.0 * 86400.0, now - 91.0 * 86400.0 + 80.0, &took).await.unwrap();
        store.save_turn_time("vie", "r_new", "s1", now - 100.0, now - 20.0, &took).await.unwrap();
        store.save_turn_time("vie", "r_side", "s2", now - 100.0, now - 20.0, &took).await.unwrap();
        store.save_turn_time("budget", "r_b", "s9", now - 100.0, now - 20.0, &took).await.unwrap();
        let runs = |rows: Vec<Row>| rows.iter().filter_map(|r| r["run_id"].as_str().map(str::to_string)).collect::<Vec<_>>();
        let all = || async { runs(store.run("SELECT run_id FROM turn_times ORDER BY run_id", vec![]).await.unwrap()) };

        assert_eq!(store.purge_turn_times(90).await.unwrap(), 1);
        assert_eq!(all().await, ["r_b", "r_new", "r_side"]);
        let of = crate::erase::Conversation { thread: "t2".into(), kind: "side".into(), sessions: vec!["s2".into()] };
        crate::erase::rows(&store, &crate::erase::Gone::conversation("vie", of), false).await.unwrap();
        assert_eq!(all().await, ["r_b", "r_new"]);
        store.forget_agent_turn_times("vie").await.unwrap();
        assert_eq!(all().await, ["r_b"]);
    }

    #[tokio::test]
    async fn devices_outbox_cron() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("bridge.db");
        let store = Store::open(path.to_str().unwrap()).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let dev = store.upsert_device("ab", "sandbox", &["b".into(), "a".into(), "a".into()]).await.unwrap();
        assert_eq!(dev["agent_ids"], json!(["a", "b"]));
        let raw = store.run("SELECT agent_ids FROM devices", vec![]).await.unwrap();
        assert_eq!(raw[0]["agent_ids"], "[\"a\", \"b\"]");
        assert_eq!(store.devices_for_agent("a").await.unwrap().len(), 1);
        assert_eq!(store.devices_for_agent("z").await.unwrap().len(), 0);
        assert!(store.delete_device("ab").await.unwrap());
        assert!(!store.delete_device("ab").await.unwrap());
        store.upsert_device("cd", "fcm", &["a".into()]).await.unwrap();
        assert!(!store.delete_device_in("cd", "relay").await.unwrap());
        assert!(store.delete_device_in("cd", "fcm").await.unwrap());
        assert!(store.get_device("cd").await.unwrap().is_none());
        // the same phone (its key) moved to the relay: its APNs row goes, another phone's stays
        store.upsert_device_keyed("apns1", "production", &["a".into()], Some("K1")).await.unwrap();
        store.upsert_device_keyed("apns2", "production", &["a".into()], Some("K2")).await.unwrap();
        store.upsert_device_keyed("r2.x", "relay", &["a".into()], Some("K1")).await.unwrap();
        assert_eq!(store.delete_same_phone("r2.x", "K1").await.unwrap(), vec!["apns1".to_string()]);
        assert!(store.get_device("apns1").await.unwrap().is_none() && store.get_device("apns2").await.unwrap().is_some());
        assert!(store.get_device("r2.x").await.unwrap().is_some());

        let item = store
            .add_outbox("lea", "Bonjour", NewOutbox { ntfy_id: Some("n1".into()), ..Default::default() })
            .await
            .unwrap()
            .unwrap();
        let keys: Vec<&String> = item.keys().collect();
        assert_eq!(
            keys,
            ["id", "agent", "ntfy_id", "title", "text", "created_at", "sent_at", "session_id", "audio_path", "attachments", "alert_urgent"]
        );
        assert!(store
            .add_outbox("lea", "Bonjour", NewOutbox { ntfy_id: Some("n1".into()), ..Default::default() })
            .await
            .unwrap()
            .is_none());


        store.remember_run("lea", "r1", None).await.unwrap();
        store.remember_run("lea", "r1", Some("s1")).await.unwrap();
        let runs = store.watched_runs(3600.0).await.unwrap();
        assert_eq!(runs[0]["session_id"], "s1");
        store.forget_run("lea", "r1").await.unwrap();
        assert!(store.watched_runs(3600.0).await.unwrap().is_empty());
        store.close();
    }
}

#[tokio::test]
async fn durability_store_rejects_downgraded_writer() {
    if !crate::threads::lab::enabled() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bridge.db");
    for _ in 0..2 {
        let db = Store::open(path.to_str().unwrap()).unwrap();
        let level: i64 = db.lab_transaction(|tx| {
            Ok(tx.query_row("PRAGMA synchronous", [], |row| row.get(0))?)
        }).await.unwrap();
        assert_eq!(level, 2);
        db.run("PRAGMA synchronous=NORMAL", vec![]).await.unwrap();
        let write = db.lab_transaction(|tx| {
            tx.execute("UPDATE lab_migration SET dirty=1", [])?;
            Ok(())
        }).await;
        assert!(write.is_err(), "downgraded bridge writer accepted");
        assert_eq!(db.run("SELECT dirty FROM lab_migration", vec![]).await.unwrap()[0]["dirty"], 0);
        db.close();
    }
}

#[test]
fn durability_configuration_is_fallible() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA synchronous=OFF; BEGIN").unwrap();
    assert!(durable_writer(&db).is_err());
    db.execute_batch("ROLLBACK").unwrap();
    durable_writer(&db).unwrap();
    assert_eq!(db.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0)).unwrap(), 2);
}
