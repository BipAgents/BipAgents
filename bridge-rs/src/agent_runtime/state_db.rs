//! Hermes-compatible SQLite `state.db` persistence for the native Rust agent runtime.
//!
//! Uses the exact `sessions` and `messages` schema validated by `bridge-rs/src/threads/source.rs` (`STATE_DB_READS`)
//! and `bridge-rs/tests/golden/hermes_state_schema.sql` so existing places upgrade with zero data loss and all
//! `/v1/threads` + `message_search.rs` readers work unchanged.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::agents_admin::lab_profile::{ProfileAccess, StateFile};
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

// Reserve the writer before reading a snapshot that will be used to write.
// A deferred upgrade can fail immediately, even with a busy timeout.
fn write_transaction(conn: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_version (
    version INTEGER NOT NULL
);
INSERT INTO schema_version (version) SELECT 34 WHERE NOT EXISTS (SELECT 1 FROM schema_version);

CREATE TABLE IF NOT EXISTS state_meta (
    key TEXT PRIMARY KEY,
    value TEXT
);

CREATE TABLE IF NOT EXISTS system_prompts (
    hash TEXT PRIMARY KEY,
    prompt TEXT NOT NULL,
    created_at REAL
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    runtime_revision INTEGER NOT NULL DEFAULT 0,
    runtime_generation INTEGER NOT NULL DEFAULT 0,
    source TEXT NOT NULL DEFAULT 'api_server',
    created_source TEXT DEFAULT 'api_server',
    user_id TEXT,
    session_key TEXT,
    chat_id TEXT,
    chat_type TEXT,
    thread_id TEXT,
    display_name TEXT,
    origin_json TEXT,
    expiry_finalized INTEGER DEFAULT 0,
    model TEXT,
    model_config TEXT,
    system_prompt TEXT,
    system_prompt_hash TEXT,
    parent_session_id TEXT,
    started_at REAL NOT NULL,
    ended_at REAL,
    end_reason TEXT,
    message_count INTEGER DEFAULT 0,
    tool_call_count INTEGER DEFAULT 0,
    input_tokens INTEGER DEFAULT 0,
    output_tokens INTEGER DEFAULT 0,
    cache_read_tokens INTEGER DEFAULT 0,
    cache_write_tokens INTEGER DEFAULT 0,
    reasoning_tokens INTEGER DEFAULT 0,
    cwd TEXT,
    git_branch TEXT,
    git_repo_root TEXT,
    git_metadata_generation INTEGER NOT NULL DEFAULT 0,
    billing_provider TEXT,
    billing_base_url TEXT,
    billing_mode TEXT,
    estimated_cost_usd REAL,
    actual_cost_usd REAL,
    cost_status TEXT,
    cost_source TEXT,
    pricing_version TEXT,
    title TEXT,
    title_source TEXT,
    last_activity_at REAL,
    last_activity_description TEXT,
    last_activity_provenance TEXT,
    api_call_count INTEGER DEFAULT 0,
    handoff_state TEXT,
    handoff_platform TEXT,
    handoff_error TEXT,
    compression_failure_cooldown_until REAL,
    compression_failure_error TEXT,
    compression_fallback_streak INTEGER NOT NULL DEFAULT 0,
    compression_ineffective_count INTEGER NOT NULL DEFAULT 0,
    compression_recovery_deadline REAL,
    compression_overload_streak INTEGER NOT NULL DEFAULT 0,
    profile_name TEXT,
    transport_profile TEXT,
    rewind_count INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    auto_archived INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    hidden INTEGER NOT NULL DEFAULT 0,
    last_read_at REAL,
    tool_names TEXT,
    transcript_revision INTEGER NOT NULL DEFAULT 0,
    prompt_cache_clock TEXT,
    project_id TEXT,
    FOREIGN KEY (parent_session_id) REFERENCES sessions(id),
    FOREIGN KEY (system_prompt_hash) REFERENCES system_prompts(hash)
);

CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    role TEXT NOT NULL,
    content TEXT,
    tool_call_id TEXT,
    tool_calls TEXT,
    tool_name TEXT,
    effect_disposition TEXT,
    timestamp REAL NOT NULL,
    token_count INTEGER,
    finish_reason TEXT,
    reasoning TEXT,
    reasoning_content TEXT,
    reasoning_details TEXT,
    codex_reasoning_items TEXT,
    codex_message_items TEXT,
    platform_message_id TEXT,
    observed INTEGER DEFAULT 0,
    _compressed_summary INTEGER NOT NULL DEFAULT 0,
    active INTEGER NOT NULL DEFAULT 1,
    compacted INTEGER NOT NULL DEFAULT 0,
    api_content TEXT,
    display_kind TEXT,
    display_metadata TEXT,
    display_identity BLOB,
    display_order INTEGER,
    message_uid TEXT,
    absorbed_message_uids TEXT,
    tool_call_uids TEXT,
    tool_call_uid TEXT
);

CREATE TABLE IF NOT EXISTS session_model_usage (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    billing_provider TEXT NOT NULL DEFAULT '',
    billing_base_url TEXT NOT NULL DEFAULT '',
    billing_mode TEXT NOT NULL DEFAULT '',
    task TEXT NOT NULL DEFAULT '',
    api_call_count INTEGER NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    estimated_cost_usd REAL NOT NULL DEFAULT 0,
    actual_cost_usd REAL NOT NULL DEFAULT 0,
    cost_status TEXT,
    cost_source TEXT,
    first_seen REAL,
    last_seen REAL,
    PRIMARY KEY (session_id, model, billing_provider, billing_base_url, billing_mode, task)
);

CREATE TABLE IF NOT EXISTS runtime_epoch (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    epoch INTEGER NOT NULL CHECK (epoch > 0),
    instance_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS session_admissions (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    admission_id TEXT NOT NULL UNIQUE,
    request_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    target_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE RESTRICT,
    lineage_json TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    payload_digest TEXT NOT NULL,
    intent TEXT NOT NULL CHECK (intent IN ('queue','steer','redirect')),
    status TEXT NOT NULL CHECK (status IN ('queued','started','unknown','terminal')),
    outcome TEXT,
    owner_epoch INTEGER,
    generation INTEGER,
    UNIQUE (principal_id, target_session_id, request_id),
    CHECK (status != 'started' OR (owner_epoch IS NOT NULL AND generation IS NOT NULL))
);

CREATE TABLE IF NOT EXISTS worker_executions (
    execution_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE RESTRICT,
    kind TEXT NOT NULL CHECK (kind IN ('cron','child','compute','kanban')),
    owner_epoch INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('registered','running','unknown','terminal')),
    adoption_digest TEXT NOT NULL,
    last_sequence INTEGER NOT NULL DEFAULT 0 CHECK (last_sequence >= 0)
);

CREATE TABLE IF NOT EXISTS worker_receipts (
    execution_id TEXT NOT NULL REFERENCES worker_executions(execution_id) ON DELETE RESTRICT,
    sequence INTEGER NOT NULL CHECK (sequence > 0),
    payload_digest TEXT NOT NULL,
    result_json TEXT NOT NULL,
    PRIMARY KEY (execution_id, sequence)
);

CREATE TABLE IF NOT EXISTS gateway_routing (
    scope TEXT NOT NULL DEFAULT '',
    session_key TEXT NOT NULL,
    entry_json TEXT NOT NULL,
    updated_at REAL NOT NULL,
    PRIMARY KEY (scope, session_key)
);

CREATE TABLE IF NOT EXISTS gateway_hygiene_state (
    session_key TEXT PRIMARY KEY,
    failure_streak INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS conversation_generations (
    source TEXT NOT NULL,
    session_key TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (source, session_key)
);

CREATE TABLE IF NOT EXISTS gateway_heartbeats (
    backend_id TEXT PRIMARY KEY,
    pid INTEGER NOT NULL,
    started_at REAL NOT NULL,
    last_heartbeat REAL NOT NULL,
    profile TEXT NOT NULL DEFAULT '',
    host TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS compression_locks (
    session_id TEXT PRIMARY KEY,
    holder TEXT NOT NULL,
    acquired_at REAL NOT NULL,
    expires_at REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS session_turn_leases (
    conversation_id TEXT PRIMARY KEY,
    holder TEXT NOT NULL,
    acquired_at REAL NOT NULL,
    expires_at REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS async_delegations (
    delegation_id TEXT PRIMARY KEY,
    origin_session TEXT NOT NULL,
    origin_ui_session_id TEXT NOT NULL DEFAULT '',
    parent_session_id TEXT,
    state TEXT NOT NULL,
    dispatched_at REAL NOT NULL,
    completed_at REAL,
    updated_at REAL NOT NULL,
    event_json TEXT,
    result_json TEXT,
    delivery_state TEXT NOT NULL DEFAULT 'pending',
    delivery_attempts INTEGER NOT NULL DEFAULT 0,
    delivered_at REAL,
    owner_pid INTEGER,
    owner_started_at INTEGER,
    task_json TEXT,
    owner_execution_id TEXT,
    delivery_claim TEXT,
    delivery_claimed_at REAL,
    origin_session_id TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS resumable_subagents (
    subagent_id TEXT PRIMARY KEY,
    state TEXT NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0,
    stop_cause TEXT,
    owner_pid INTEGER,
    owner_started_at INTEGER,
    record_json TEXT NOT NULL,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL,
    expires_at REAL
);

CREATE VIEW IF NOT EXISTS messages_fts_src AS
    SELECT id,
           CASE WHEN role = 'tool'
                THEN substr(COALESCE(content, ''), 1, 8192)
                ELSE content END AS content,
           tool_name, tool_calls
    FROM messages;

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    content,
    tool_name,
    tool_calls,
    content='messages_fts_src',
    content_rowid='id'
);

CREATE TRIGGER IF NOT EXISTS messages_fts_insert AFTER INSERT ON messages
WHEN (new.id > COALESCE((SELECT CAST(value AS INTEGER) FROM state_meta WHERE key = 'fts_rebuild_high_water'), -1)
   OR new.id <= COALESCE((SELECT CAST(value AS INTEGER) FROM state_meta WHERE key = 'fts_rebuild_progress'), -1))
BEGIN
    INSERT INTO messages_fts(rowid, content, tool_name, tool_calls)
    VALUES (
        new.id,
        CASE WHEN new.role = 'tool' THEN substr(COALESCE(new.content, ''), 1, 8192) ELSE new.content END,
        new.tool_name,
        new.tool_calls
    );
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages
WHEN (old.id > COALESCE((SELECT CAST(value AS INTEGER) FROM state_meta WHERE key = 'fts_rebuild_high_water'), -1)
   OR old.id <= COALESCE((SELECT CAST(value AS INTEGER) FROM state_meta WHERE key = 'fts_rebuild_progress'), -1))
BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, content, tool_name, tool_calls)
    VALUES (
        'delete',
        old.id,
        CASE WHEN old.role = 'tool' THEN substr(COALESCE(old.content, ''), 1, 8192) ELSE old.content END,
        old.tool_name,
        old.tool_calls
    );
END;

CREATE INDEX IF NOT EXISTS idx_messages_session_id ON messages(session_id, id);
CREATE INDEX IF NOT EXISTS idx_sessions_started_at ON sessions(started_at DESC);
"#;

/// A column's name, and what follows it in `ADD COLUMN`.
type Columns = Vec<(String, String)>;

/// Each table of `SCHEMA_SQL` and its columns, as SQLite reads them. Left out: the search index (its own columns), and
/// what no `ADD COLUMN` can add (a key, a value required without a default), there since the table's first day.
static SCHEMA_COLUMNS: LazyLock<Vec<(String, Columns)>> = LazyLock::new(|| {
    let read = || -> rusqlite::Result<_> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA_SQL)?;
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'messages_fts%'")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        tables.into_iter().map(|table| {
            let columns = conn
                .prepare(&format!("PRAGMA table_info({table})"))?
                .query_map([], |r| {
                    let (name, kind, required): (String, String, bool) = (r.get(1)?, r.get(2)?, r.get(3)?);
                    let (default, key): (Option<String>, bool) = (r.get(4)?, r.get(5)?);
                    Ok(match default {
                        _ if key => None,
                        Some(value) => Some((name, format!("{kind}{} DEFAULT {value}", if required { " NOT NULL" } else { "" }))),
                        None => (!required).then_some((name, kind)),
                    })
                })?
                .filter_map(Result::transpose)
                .collect::<rusqlite::Result<_>>()?;
            Ok((table, columns))
        }).collect()
    };
    read().expect("the schema above is valid SQL")
});

static BIP_NOW_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*<!--\s*bip:now\b[^>]*-->\s*").expect("valid regex"));

/// Strips leading `<!--bip:now ...-->` anchor from user text when building conversation previews (patch 0015).
pub fn strip_bip_now_prefix(text: &str) -> String {
    BIP_NOW_PREFIX.replace(text, "").trim().to_string()
}

pub fn now_unix() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub id: i64,
    pub session_id: String,
    pub role: String,
    pub content: Option<String>,
    pub api_content: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_calls: Option<Value>,
    pub tool_name: Option<String>,
    pub timestamp: f64,
    pub finish_reason: Option<String>,
    pub reasoning: Option<String>,
    pub active: bool,
    pub compacted: bool,
    #[serde(skip)]
    pub(crate) is_summary: bool,
    pub display_kind: Option<String>,
    pub message_uid: Option<String>,
}

/// Highest Hermes `state.db` schema version (`schema_version.version` or `PRAGMA user_version`) this build
/// knows how to write safely (Hermes v0.23.6 = 34, latest Hermes HEAD = 35 adding `sessions.project_id`).
/// Any higher version (> 35) switches `StateDb` to strict read-only mode so a future Hermes self-update can
/// NEVER be corrupted by an older BipAgents binary!
pub const MAX_KNOWN_HERMES_SCHEMA_VERSION: i64 = 35;

#[derive(Debug, Clone)]
pub struct StateDb {
    path: PathBuf,
    read_only: bool,
    file: Option<Arc<StateFile>>,
    unknown_schema_version: Option<i64>,
    warned_model_usage: Arc<AtomicBool>,
    live_notes: Option<Arc<Mutex<Connection>>>,
}

// Profile connections remain independent. Only clones within one disposable
// run (including its usage tracker) share a handle, held for synchronous SQL.
enum DbConnection<'a> {
    Profile(Connection),
    Notes(MutexGuard<'a, Connection>),
}

impl std::ops::Deref for DbConnection<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match self {
            Self::Profile(db) => db,
            Self::Notes(db) => db,
        }
    }
}

// The lab only tags rows it creates in a private, non-cohabiting profile.
// No extra assistant message, tool history, or change to the Hermes schema.
pub(crate) const ROUTINE_REPLY: &str = "bip_routine_reply_v1";
pub(super) const ROUTINE_INPUT: &str = "bip_routine_input_v1";

/// Whether the session `child` goes on with `parent`, which Hermes compressed (threads/source.rs `continues`, in SQL): not
/// a branch, a sub-agent's run nor a reset.
fn continues(child: &str, parent: &str) -> String {
    let config = format!("COALESCE({child}.model_config, '')");
    format!(
        "{child}.parent_session_id = {parent}.id AND {parent}.end_reason = 'compression'
         AND {child}.source <> 'tool' AND instr({config}, '\"_branched_from\"') = 0
         AND instr({config}, '\"_delegate_from\"') = 0 AND instr({config}, '\"_reset_from\"') = 0"
    )
}

#[derive(Debug, PartialEq)]
pub(crate) enum RoutineResult {
    Reply(String),
    Silent,
    Files,
}

/// At the bridge's start: the stores already there get the schema's later additions now, not at each agent's next turn
/// (its conversation is read before that). Never creates a store; a personal Hermes is left alone.
pub(crate) fn update_stores(config: &crate::config::Config) {
    for agent in config.agents.values().filter(|a| crate::agent_runtime::is_enabled(Some(config), &a.name)) {
        let (dir, _) = crate::agent_runtime::profile::resolve_profile_dir(config, agent);
        if config.hermes.coexist_hermes || crate::profile_files::hands_off(&dir) || !dir.join("state.db").is_file() {
            continue;
        }
        if let Err(error) = StateDb::open_for_agent(&dir, config, agent) {
            tracing::warn!(agent = %agent.name, %error, "conversation store not updated at start");
        }
    }
}

/// A turn the program's stop cut, as its conversation kept it (`StateDb::cut_turn`).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct CutTurn {
    /// Its message is in the conversation: never sent there again.
    pub(crate) taken: bool,
    /// It had asked for a tool (kept before the tool starts): what it did is unknown, never done again by itself.
    pub(crate) acted: bool,
    /// It ended there, with its answer or with a failed turn's line.
    pub(crate) answered: bool,
    /// The last words given to it.
    pub(crate) words: Option<String>,
}

impl StateDb {
    pub fn open(profile_dir: &Path) -> rusqlite::Result<Self> {
        let file = if crate::threads::lab::enabled() && !crate::profile_files::hands_off(profile_dir) {
            std::fs::create_dir_all(profile_dir).map_err(|e| Self::profile_error(e.into()))?;
            Some(StateFile::standalone(profile_dir).map_err(Self::profile_error)?)
        } else {
            None
        };
        Self::open_with_policy(profile_dir, file)
    }

    pub(crate) fn open_for_agent(
        profile_dir: &Path,
        config: &crate::config::Config,
        agent: &crate::config::AgentConfig,
    ) -> rusqlite::Result<Self> {
        // Never bootstrap a missing enrolled database, nor open another
        // agent's history after its identity check has failed.
        if crate::threads::activation::read_only(&agent.name) {
            return Err(Self::profile_error(anyhow::anyhow!("conversation profile unavailable")));
        }
        let file = if crate::threads::lab::managed_profile(config, agent) && !crate::profile_files::hands_off(profile_dir) {
            Some(StateFile::for_agent(config, agent, profile_dir).map_err(Self::profile_error)?)
        } else {
            None
        };
        Self::open_with_policy(profile_dir, file)
    }

    fn open_with_policy(profile_dir: &Path, file: Option<StateFile>) -> rusqlite::Result<Self> {
        if file.is_none() {
            let _ = std::fs::create_dir_all(profile_dir);
        }
        let path = profile_dir.join("state.db");
        let file = file.map(Arc::new);
        let unknown_schema_version = if let Some(pin) = &file {
            match pin.initial_writer().map_err(Self::profile_error)? {
                ProfileAccess::Writer(conn) => {
                    Self::prepare_writer(&conn)?;
                    Self::initialize_schema(&conn, true)?;
                    None
                }
                ProfileAccess::Future(version) => Some(version),
            }
        } else if path.is_file() {
            Self::detect_unknown_schema_version(&path)
        } else {
            None
        };
        let db = Self {
            path, file, read_only: unknown_schema_version.is_some(), unknown_schema_version,
            warned_model_usage: Arc::default(), live_notes: None,
        };
        if db.file.is_none() && !db.read_only {
            let conn = db.conn()?;
            Self::initialize_schema(&conn, false)?;
        }
        Ok(db)
    }

    fn profile_error(err: anyhow::Error) -> rusqlite::Error {
        err.downcast::<rusqlite::Error>().unwrap_or_else(|e| rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN), Some(e.to_string()),
        ))
    }

    pub(crate) fn schema_version(conn: &Connection, require_schema: bool) -> rusqlite::Result<i64> {
        let user: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !require_schema && !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='schema_version')", [], |r| r.get::<_, bool>(0),
        )? {
            return Ok(user);
        }
        let table: i64 = conn.query_row("SELECT max(version) FROM schema_version", [], |r| r.get(0))?;
        Ok(user.max(table))
    }

    // Exclusive creation and the runtime use the same policy on the actual
    // connection, after the journal switch and before the first schema write.
    pub(crate) fn configure_profile_writer(conn: &Connection) -> rusqlite::Result<()> {
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if mode != "wal" {
            return Err(rusqlite::Error::InvalidQuery);
        }
        crate::store::durable_writer(conn)
    }

    pub(crate) fn initialize_schema(conn: &Connection, durable: bool) -> rusqlite::Result<()> {
        if durable {
            crate::store::check_writer(conn)?;
        }
        // Profile enrollment already holds an immediate transaction.
        let tx = conn.is_autocommit().then(|| write_transaction(conn)).transpose()?;
        conn.execute_batch(SCHEMA_SQL)?;
        Self::add_missing_columns(conn)?;
        if let Some(tx) = tx {
            tx.commit()?;
            // only a faster read: never a reason not to open
            if let Err(error) = Self::add_time_index(conn) {
                tracing::warn!(%error, "conversation index not made");
            }
        }
        if durable {
            crate::threads::lab_clock::profile(conn)?;
        }
        if let Err(error) = Self::index_places(conn) {
            tracing::warn!(%error, "conversation indexes not made: read whole meanwhile");
        }
        Ok(())
    }

    /// `messages` for a read of the rows still active, by their index: SQLite, without statistics, goes through every
    /// row of the session instead. Without it in a store not opened to write.
    pub(crate) fn active_messages(conn: &Connection) -> &'static str {
        let there = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='bip_messages_active')", [], |r| r.get(0),
        );
        if there.unwrap_or(false) { "messages INDEXED BY bip_messages_active" } else { "messages" }
    }

    /// What lets a read take a part of a conversation without going through the rest (threads/source.rs): its rows by
    /// place, a message by its uid (the conversation clock's own indexes where it is installed, lab_history.sql), a
    /// call's answers, the person's rows, the places and the times of what draws something, and the rows still active,
    /// which are the model's context.
    fn index_places(conn: &Connection) -> rusqlite::Result<()> {
        // a store from before one of these columns is read whole, as before
        let columns: i64 = conn.query_row(
            "SELECT count(*) FROM pragma_table_info('messages') WHERE name IN ('display_order', 'message_uid', 'display_kind')",
            [],
            |r| r.get(0),
        )?;
        if columns < 3 {
            return Ok(());
        }
        let places = crate::threads::source::PLACE;
        conn.execute_batch(&format!(
            // partial: never taken by a search for archived rows (threads/source.rs, 1.3's and Hermes' own too), which
            // it would slow down to the whole session for each row
            "CREATE INDEX IF NOT EXISTS bip_messages_active ON messages(session_id, COALESCE(display_order, id), id)
             WHERE active = 1 AND compacted = 0;
             CREATE INDEX IF NOT EXISTS bip_messages_answers ON messages(session_id, tool_call_id) WHERE role = 'tool';
             CREATE INDEX IF NOT EXISTS bip_messages_said ON messages(session_id, COALESCE(display_order, id)) WHERE role = 'user';
             CREATE INDEX IF NOT EXISTS bip_messages_places ON messages(session_id, COALESCE(display_order, id), id, timestamp)
             WHERE {places};
             CREATE INDEX IF NOT EXISTS bip_messages_times ON messages(session_id, timestamp, COALESCE(display_order, id), id)
             WHERE {places};"
        ))?;
        for (theirs, ours) in [
            ("lab_history_order", "bip_messages_order ON messages(session_id, COALESCE(display_order, id))"),
            ("lab_history_uid", "bip_messages_uid ON messages(message_uid)"),
        ] {
            if !conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)", [theirs], |r| r.get(0))? {
                conn.execute_batch(&format!("CREATE INDEX IF NOT EXISTS {ours};"))?;
            }
        }
        Ok(())
    }

    /// Hermes' own index, same name, absent from the stores 1.3 made. Without it the timeline's check for a later copy
    /// of a tool result (threads/source.rs) reads the whole session for each result: 30 s for a 30 MB conversation.
    /// Not made on a nearly full disk: it would take the room the next messages need.
    fn add_time_index(conn: &Connection) -> rusqlite::Result<()> {
        let there = "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_messages_session')";
        let room = conn.path().and_then(|p| crate::heavy_work::free_bytes(Path::new(p).parent()?))
            .is_none_or(|free| free >= 64 << 20);
        if conn.query_row(there, [], |r| r.get(0))?
            || (!room && conn.query_row("SELECT EXISTS(SELECT 1 FROM messages)", [], |r| r.get(0))?)
        {
            return Ok(());
        }
        conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, timestamp)")
    }

    /// Inspects an existing `state.db` in strict SQLite read-only mode BEFORE any DDL/write runs.
    /// Returns `Some(version)` if `schema_version.version` or `PRAGMA user_version` exceeds
    /// `MAX_KNOWN_HERMES_SCHEMA_VERSION`.
    fn detect_unknown_schema_version(path: &Path) -> Option<i64> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        let _ = conn.busy_timeout(Duration::from_secs(2));
        let user_ver: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap_or(0);
        let table_ver: i64 = conn
            .query_row("SELECT COALESCE(MAX(version), 0) FROM schema_version", [], |r| r.get(0))
            .unwrap_or(0);
        let highest = user_ver.max(table_ver);
        (highest > MAX_KNOWN_HERMES_SCHEMA_VERSION).then_some(highest)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn unknown_schema_version(&self) -> Option<i64> {
        self.unknown_schema_version
    }

    /// Short user-facing explanation in the person's language (zero technical jargon / no version number — C-n3)
    /// when `state.db` switched to read-only mode due to a newer Hermes format.
    pub fn read_only_notice_in(&self, lang: &str) -> Option<String> {
        let _ = self.unknown_schema_version?;
        let text = match lang.trim().to_ascii_lowercase().as_str() {
            "fr" => "La base de ton Hermes a changé de format : BipAgents passe en lecture seule pour ne rien abîmer. Mets BipAgents à jour pour réécrire dedans.",
            "de" => "Die Datenbank deines Hermes verwendet ein neueres Format: BipAgents bleibt im Lesemodus, um nichts zu beschädigen. Aktualisiere BipAgents, um wieder schreiben zu können.",
            "es" => "La base de datos de tu Hermes usa un formato más reciente: BipAgents pasa a modo solo lectura para no dañarla. Actualiza BipAgents para volver a escribir.",
            "nl" => "De database van je Hermes gebruikt een nieuwer formaat: BipAgents blijft in alleen-lezen modus om niets te beschadigen. Werk BipAgents bij om weer te kunnen schrijven.",
            _ => "Your Hermes database uses a newer format: BipAgents switched to read-only mode to keep it safe. Update BipAgents to write again.",
        };
        Some(text.to_string())
    }

    /// Short user-facing explanation when `state.db` switched to read-only mode due to a newer Hermes format.
    pub fn read_only_notice(&self, french: bool) -> Option<String> {
        self.read_only_notice_in(if french { "fr" } else { "en" })
    }

    /// Adds to an older Hermes' tables every column of `SCHEMA_SQL` they lack, the way Hermes itself does. A column
    /// left out is an agent that never answers: a Hermes of October 2026 had no `transcript_revision`, and every
    /// message was refused (22/12).
    fn add_missing_columns(conn: &Connection) -> rusqlite::Result<()> {
        for (table, columns) in SCHEMA_COLUMNS.iter() {
            let there: HashSet<String> =
                conn.prepare(&format!("PRAGMA table_info({table})"))?.query_map([], |r| r.get(1))?.collect::<Result<_, _>>()?;
            for (column, ddl) in columns.iter().filter(|(column, _)| !there.contains(column)) {
                conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {ddl}"), [])?;
            }
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn prepare_writer(conn: &Connection) -> rusqlite::Result<()> {
        conn.busy_timeout(Duration::from_secs(5))?;
        Self::configure_profile_writer(conn)
    }

    // Never register this session in scratch.json or delete it from the profile.
    // The last run-local handle drops its entire transcript, even on cancellation.
    pub(super) fn into_live_notes(mut self, id: &str, profile: &str, model: &str) -> rusqlite::Result<Self> {
        if self.read_only || self.file.is_none() || self.live_notes.is_some() {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let db = Connection::open_in_memory()?;
        db.execute_batch(SCHEMA_SQL)?;
        db.execute(
            "INSERT INTO sessions(id,title,title_source,hidden,profile_name,model,started_at,last_activity_at)
             VALUES(?1,?2,'user',1,?3,?4,?5,?5)",
            params![id, crate::live_brief::POINTS_TITLE, profile, model, now_unix()],
        )?;
        self.live_notes = Some(Arc::new(Mutex::new(db)));
        Ok(self)
    }

    fn conn(&self) -> rusqlite::Result<DbConnection<'_>> {
        if let Some(notes) = &self.live_notes {
            return notes.lock().map(DbConnection::Notes).map_err(|_| rusqlite::Error::InvalidQuery);
        }
        self.profile_conn().map(DbConnection::Profile)
    }

    fn profile_conn(&self) -> rusqlite::Result<Connection> {
        if self.read_only {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_READONLY),
                Some(format!(
                    "state.db is read-only (unknown Hermes schema version {})",
                    self.unknown_schema_version.unwrap_or(0)
                )),
            ));
        }
        if let Some(file) = &self.file {
            let conn = file.writer(false).map_err(Self::profile_error)?;
            Self::prepare_writer(&conn)?;
            return Ok(conn);
        }
        let conn = Connection::open(&self.path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        Ok(conn)
    }

    /// A write by another part of the bridge (old_results.rs), on a connection opened as this store's own.
    pub(crate) fn write<T>(&self, write: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        write(&self.profile_conn()?)
    }

    fn read_conn(&self) -> rusqlite::Result<DbConnection<'_>> {
        if self.read_only {
            if let Some(file) = &self.file {
                return file.reader().map(DbConnection::Profile).map_err(Self::profile_error);
            }
            let conn = Connection::open_with_flags(
                &self.path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(Duration::from_secs(5))?;
            return Ok(DbConnection::Profile(conn));
        }
        self.conn()
    }

    /// C5: walks `parent_session_id` up to the lineage root (matching upstream Hermes `_session_turn_lease_key_on_conn`)
    /// so `session_turn_leases` is always keyed by the conversation's lineage root across compressions.
    pub fn lease_root_id(&self, session_id: &str) -> String {
        self.read_conn().and_then(|conn| Self::lease_root_on(&conn, session_id)).unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the conversation root");
            session_id.to_string()
        })
    }

    fn lease_root_on(conn: &Connection, session_id: &str) -> rusqlite::Result<String> {
        let mut cur = session_id.to_string();
        let mut seen = HashSet::new();
        seen.insert(cur.clone());
        for _ in 0..64 {
            let parent: Option<Option<String>> = conn
                .query_row(
                    "SELECT parent_session_id FROM sessions WHERE id = ?1",
                    params![&cur],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(Some(p)) = parent else { break };
            let p_trim = p.trim();
            if p_trim.is_empty() || !seen.insert(p_trim.to_string()) {
                break;
            }
            cur = p_trim.to_string();
        }
        Ok(cur)
    }

    /// 1.3 cohabitation guardrail #4 + C5: acquires Hermes's own `session_turn_leases` row keyed by the lineage root
    /// of `session_id` if no other live holder (e.g. the person's Hermes gateway/CLI) currently owns the conversation.
    /// Returns `Ok(true)` if acquired, `Ok(false)` if another live holder holds the conversation right now.
    pub fn acquire_turn_lease(&self, session_id: &str, holder: &str, ttl_secs: f64) -> rusqlite::Result<bool> {
        let conn = self.conn()?;
        let tx = write_transaction(&conn)?;
        let lease_key = Self::lease_root_on(&tx, session_id)?;
        let now = now_unix();
        let expires = now + ttl_secs.max(15.0);
        let active_other: Option<String> = tx
            .query_row(
                "SELECT holder FROM session_turn_leases WHERE conversation_id = ?1 AND expires_at > ?2 AND holder != ?3",
                params![lease_key, now, holder],
                |r| r.get(0),
            )
            .optional()?;
        if active_other.is_some() {
            tx.commit()?;
            return Ok(false);
        }
        let inserted = tx.execute(
            "INSERT INTO session_turn_leases (conversation_id, holder, acquired_at, expires_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(conversation_id) DO UPDATE SET holder = excluded.holder, acquired_at = excluded.acquired_at, expires_at = excluded.expires_at",
            params![lease_key, holder, now, expires],
        )?;
        if inserted != 1 {
            return Err(rusqlite::Error::StatementChangedRows(inserted));
        }
        tx.commit()?;
        Ok(true)
    }

    /// C5: renews an active `session_turn_leases` entry owned by `holder` so turns lasting >180s keep their lease alive.
    pub fn renew_turn_lease(&self, session_id: &str, holder: &str, ttl_secs: f64) -> rusqlite::Result<bool> {
        if self.read_only {
            return Ok(false);
        }
        let conn = self.conn()?;
        let tx = write_transaction(&conn)?;
        let lease_key = Self::lease_root_on(&tx, session_id)?;
        let now = now_unix();
        let expires = now + ttl_secs.max(15.0);
        let updated = tx.execute(
            "UPDATE session_turn_leases SET expires_at = ?1 WHERE conversation_id = ?2 AND holder = ?3",
            params![expires, lease_key, holder],
        )?;
        tx.commit()?;
        Ok(updated > 0)
    }

    /// Releases a previously acquired `session_turn_leases` entry owned by `holder`.
    pub fn release_turn_lease(&self, session_id: &str, holder: &str) {
        if self.read_only {
            return;
        }
        let release = || {
            let conn = self.conn()?;
            let tx = write_transaction(&conn)?;
            let lease_key = Self::lease_root_on(&tx, session_id)?;
            tx.execute(
                "DELETE FROM session_turn_leases WHERE conversation_id = ?1 AND holder = ?2",
                params![lease_key, holder],
            )?;
            tx.commit()
        };
        if let Err(error) = release() {
            tracing::warn!(%error, "could not release the turn lease");
        }
    }

    /// Returns true if the session was created or written by an external Hermes channel (CLI, Telegram, Discord, etc.)
    /// rather than strictly by BipAgents turns — used in cohabitation mode to taint the turn as « lu dehors ».
    pub fn has_external_hermes_rows(&self, session_id: &str) -> bool {
        let Ok(conn) = self.read_conn() else { return false };
        let src: Option<(Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT source, created_source FROM sessions WHERE id = ?1",
                params![session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        if let Some((s, cs)) = src {
            let s_str = s.as_deref().unwrap_or("");
            let cs_str = cs.as_deref().unwrap_or("");
            // BipAgents-created sessions carry `created_source = 'bipagents'` (with `source = 'gui'` for Hermes
            // resumability, B4) or `'api_server'`. Only treat them as external if Hermes subsequently wrote a message
            // row into them (BipAgents' own messages always carry `message_uid LIKE 'msg_%'`).
            if cs_str == "bipagents" || cs_str == "api_server" {
                let external_msg: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM messages WHERE session_id = ?1 AND role IN ('user', 'assistant') AND (message_uid IS NULL OR message_uid NOT LIKE 'msg_%')",
                        params![session_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                return external_msg > 0;
            }
            let is_bip = |v: &str| v.is_empty() || v == "api_server" || v == "bipagents";
            if !is_bip(s_str) || !is_bip(cs_str) {
                return true;
            }
        }
        false
    }

    /// Creates a new API session (`POST /api/sessions`). Never hijacks `"Bot Chat"` (patch 0021).
    /// Enforces unique non-empty titles among non-archived sessions to match Hermes' contract (`create_numbered_session`).
    pub fn create_session(&self, title: &str, profile_name: &str, model: Option<&str>) -> Result<String, String> {
        self.create_session_for(title, profile_name, model, false)
    }

    /// Creates a new session. In cohabitation mode (`coexist_hermes = true`, B4), writes `source = 'gui'` (in upstream
    /// Hermes's `LEGACY_LOCAL_SOURCES`) and `created_source = 'bipagents'` with `session_key`/`chat_id`/`user_id` NULL
    /// so upstream Hermes (`hermes --resume`) adopts it as a writable conversation instead of `session_read_only`.
    pub fn create_session_for(
        &self,
        title: &str,
        profile_name: &str,
        model: Option<&str>,
        coexist_hermes: bool,
    ) -> Result<String, String> {
        self.create_session_with_source(title, profile_name, model, coexist_hermes, crate::hermes::TitleSource::Api)
    }

    pub(super) fn create_session_with_source(
        &self,
        title: &str,
        profile_name: &str,
        model: Option<&str>,
        coexist_hermes: bool,
        title_source: crate::hermes::TitleSource,
    ) -> Result<String, String> {
        let conn = self.conn().map_err(|e| e.to_string())?;
        Self::insert_session(&conn, title, profile_name, model, coexist_hermes, title_source)
    }

    pub(crate) fn insert_session(
        conn: &Connection,
        title: &str,
        profile_name: &str,
        model: Option<&str>,
        coexist_hermes: bool,
        title_source: crate::hermes::TitleSource,
    ) -> Result<String, String> {
        let tx = write_transaction(conn).map_err(|e| e.to_string())?;
        let trimmed = title.trim();
        if !trimmed.is_empty() && trimmed != crate::threads::LEGACY_MAIN_TITLE {
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM sessions WHERE title = ?1 AND archived = 0 LIMIT 1",
                    params![trimmed],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if exists.is_some() {
                return Err("title already in use".to_string());
            }
        }
        let id = format!("sess_{}", uuid::Uuid::new_v4().simple());
        let now = now_unix();
        let (source, created_source) = if coexist_hermes { ("gui", "bipagents") } else { ("api_server", "api_server") };
        let title_source = match title_source {
            crate::hermes::TitleSource::Api => "api",
            crate::hermes::TitleSource::Work => "work",
        };
        tx.execute(
            "INSERT INTO sessions (id, source, created_source, title, title_source, model, profile_name, started_at, last_activity_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                id,
                source,
                created_source,
                if trimmed.is_empty() { None } else { Some(trimmed) },
                (!trimmed.is_empty()).then_some(title_source),
                model,
                profile_name,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(id)
    }

    pub fn ensure_session(&self, session_id: &str, profile_name: &str, model: Option<&str>) -> rusqlite::Result<()> {
        self.ensure_session_for(session_id, profile_name, model, false)
    }

    pub fn ensure_session_for(
        &self,
        session_id: &str,
        profile_name: &str,
        model: Option<&str>,
        coexist_hermes: bool,
    ) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        let now = now_unix();
        let (source, created_source) = if coexist_hermes { ("gui", "bipagents") } else { ("api_server", "api_server") };
        conn.execute(
            "INSERT OR IGNORE INTO sessions (id, source, created_source, profile_name, model, started_at, last_activity_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![session_id, source, created_source, profile_name, model, now],
        )?;
        Ok(())
    }

    pub fn get_session(&self, session_id: &str) -> rusqlite::Result<Option<Map<String, Value>>> {
        let conn = self.read_conn()?;
        conn.query_row(
            "SELECT id, title, source, parent_session_id, started_at, ended_at, hidden, archived,
                    message_count, tool_call_count, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, model, end_reason, last_activity_at,
                    COALESCE(api_call_count, 0), COALESCE(pinned, 0)
             FROM sessions WHERE id = ?1",
            params![session_id],
            Self::row_to_session_map,
        )
        .optional()
    }

    pub fn list_sessions(
        &self,
        limit: i64,
        offset: i64,
        title: Option<&str>,
        include_children: bool,
        include_hidden: bool,
    ) -> rusqlite::Result<Vec<Map<String, Value>>> {
        let conn = self.read_conn()?;
        let mut sql = String::from(
            "SELECT id, title, source, parent_session_id, started_at, ended_at, hidden, archived,
                    message_count, tool_call_count, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, model, end_reason, last_activity_at,
                    COALESCE(api_call_count, 0), COALESCE(pinned, 0)
             FROM sessions WHERE archived = 0",
        );
        if !include_children && title.is_none() {
            // as Hermes' list: a conversation its older compression continued in a child session is that child
            sql.push_str(&format!(
                " AND (parent_session_id IS NULL OR EXISTS (SELECT 1 FROM sessions p WHERE {}))
                  AND NOT EXISTS (SELECT 1 FROM sessions c WHERE {})",
                continues("sessions", "p"),
                continues("c", "sessions"),
            ));
        } else if !include_children {
            sql.push_str(" AND parent_session_id IS NULL");
        }
        if !include_hidden {
            sql.push_str(" AND hidden = 0");
        }
        if title.is_some() {
            sql.push_str(" AND title = ?3");
        }
        sql.push_str(" ORDER BY COALESCE(last_activity_at, started_at) DESC LIMIT ?1 OFFSET ?2");

        let mut stmt = conn.prepare(&sql)?;
        let rows = if let Some(t) = title {
            stmt.query_map(params![limit.clamp(1, 500), offset.max(0), t], Self::row_to_session_map)?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            stmt.query_map(params![limit.clamp(1, 500), offset.max(0)], Self::row_to_session_map)?
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(rows)
    }

    fn row_to_session_map(row: &rusqlite::Row<'_>) -> rusqlite::Result<Map<String, Value>> {
        let mut m = Map::new();
        m.insert("id".into(), json!(row.get::<_, String>(0)?));
        if let Some(v) = row.get::<_, Option<String>>(1)? {
            m.insert("title".into(), json!(v));
        }
        m.insert("source".into(), json!(row.get::<_, Option<String>>(2)?.unwrap_or_else(|| "api_server".into())));
        if let Some(v) = row.get::<_, Option<String>>(3)? {
            m.insert("parent_session_id".into(), json!(v));
        }
        m.insert("started_at".into(), json!(row.get::<_, f64>(4)?));
        if let Some(v) = row.get::<_, Option<f64>>(5)? {
            m.insert("ended_at".into(), json!(v));
        }
        m.insert("hidden".into(), json!(row.get::<_, i64>(6).unwrap_or(0) != 0));
        m.insert("archived".into(), json!(row.get::<_, i64>(7).unwrap_or(0) != 0));
        m.insert("message_count".into(), json!(row.get::<_, i64>(8).unwrap_or(0)));
        m.insert("tool_call_count".into(), json!(row.get::<_, i64>(9).unwrap_or(0)));
        m.insert("input_tokens".into(), json!(row.get::<_, i64>(10).unwrap_or(0)));
        m.insert("output_tokens".into(), json!(row.get::<_, i64>(11).unwrap_or(0)));
        m.insert("cache_read_tokens".into(), json!(row.get::<_, i64>(12).unwrap_or(0)));
        m.insert("cache_write_tokens".into(), json!(row.get::<_, i64>(13).unwrap_or(0)));
        m.insert("reasoning_tokens".into(), json!(row.get::<_, i64>(14).unwrap_or(0)));
        if let Some(v) = row.get::<_, Option<String>>(15)? {
            m.insert("model".into(), json!(v));
        }
        // null when it has none: a reader tells « not ended » from « a store that does not say » (threads/source.rs)
        m.insert("end_reason".into(), json!(row.get::<_, Option<String>>(16)?));
        // Hermes' name for it, which every reader of a session asks (21/12: without it the Carnet's nightly pass took
        // each conversation for an old one and read none)
        let started: f64 = row.get(4)?;
        let last = row.get::<_, Option<f64>>(17)?;
        m.insert("last_active".into(), json!(last.unwrap_or(started)));
        if let Some(v) = last {
            m.insert("last_activity_at".into(), json!(v));
        }
        m.insert("api_call_count".into(), json!(row.get::<_, i64>(18).unwrap_or(0)));
        m.insert("pinned".into(), json!(row.get::<_, i64>(19)? != 0));
        Ok(m)
    }

    pub fn update_session(&self, session_id: &str, fields: &Map<String, Value>) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        if let Some(title) = fields.get("title").and_then(Value::as_str) {
            let source = fields.get("title_source").and_then(Value::as_str).unwrap_or("user");
            conn.execute(
                "UPDATE sessions SET title = ?1, title_source = ?2 WHERE id = ?3",
                params![title, source, session_id],
            )?;
        }
        if let Some(hidden) = fields.get("hidden").and_then(Value::as_bool) {
            conn.execute("UPDATE sessions SET hidden = ?1 WHERE id = ?2", params![i64::from(hidden), session_id])?;
        }
        if let Some(archived) = fields.get("archived").and_then(Value::as_bool) {
            conn.execute("UPDATE sessions SET archived = ?1 WHERE id = ?2", params![i64::from(archived), session_id])?;
        }
        Ok(())
    }

    /// Sets an LLM-generated conversation title (`title_source = 'llm'`), leaving user-renamed and pre-existing
    /// Hermes titles untouched (C10).
    pub fn set_llm_title(&self, session_id: &str, title: &str) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE sessions SET title = ?1, title_source = 'llm'
             WHERE id = ?2 AND (title IS NULL OR TRIM(title) = '' OR title_source = 'api')",
            params![title.trim(), session_id],
        )?;
        Ok(())
    }

    /// Atomically deletes a session and its child sessions inside a single SQLite transaction, cleaning up any
    /// Hermes v0.23.6 runtime ledger tables first so `sessions_runtime_ledger_delete_guard` never leaves partial
    /// half-deleted sessions (Claude Finding #11). Returns `Ok(true)` if the target session existed and was deleted,
    /// or `Ok(false)` if it was already absent (so callers can return HTTP 404 matching Hermes Gateway — D3).
    pub fn delete_session(&self, session_id: &str) -> rusqlite::Result<bool> {
        let conn = self.conn()?;
        let tx = write_transaction(&conn)?;

        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)", [session_id], |r| r.get::<_, bool>(0))? {
            return Ok(false);
        }

        // Gather target session plus any descendant sub-agent sessions (`parent_session_id`).
        let mut to_delete = vec![session_id.to_string()];
        let mut idx = 0;
        while idx < to_delete.len() {
            let parent = to_delete[idx].clone();
            idx += 1;
            let mut stmt = tx.prepare("SELECT id FROM sessions WHERE parent_session_id = ?1")?;
            let kids: Vec<String> = stmt
                .query_map(params![parent], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for k in kids {
                if !to_delete.contains(&k) {
                    to_delete.push(k);
                }
            }
        }

        // Delete bottom-up (children before parent) so foreign keys stay satisfied.
        to_delete.reverse();

        // Blocker #7 (Probe P1): clear Hermes v0.23.6 runtime ledger tables (`worker_receipts`,
        // `worker_executions`, `session_admissions`, `session_model_usage`, `compression_locks`,
        // `async_delegations`) AND any legacy auxiliary tables BEFORE deleting `sessions`, so
        // `sessions_runtime_ledger_delete_guard` never aborts deletion of a migrated Hermes 0.23.6 session!
        let has_table = |tx: &rusqlite::Transaction<'_>, tbl: &str| -> rusqlite::Result<bool> {
            Ok(tx
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
                    params![tbl],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false))
        };

        let has_receipts = has_table(&tx, "worker_receipts")?;
        let has_executions = has_table(&tx, "worker_executions")?;
        let has_admissions = has_table(&tx, "session_admissions")?;
        let has_usage = has_table(&tx, "session_model_usage")?;
        let has_locks = has_table(&tx, "compression_locks")?;
        let has_delegations = has_table(&tx, "async_delegations")?;

        let legacy_aux = [
            "session_runtime_events",
            "runtime_ledger",
            "session_leases",
            "runtime_runs",
            "session_artifacts",
        ];
        let mut existing_legacy = Vec::new();
        for tbl in legacy_aux {
            if has_table(&tx, tbl)? {
                existing_legacy.push(tbl);
            }
        }

        for sid in &to_delete {
            if has_receipts && has_executions {
                tx.execute(
                    "DELETE FROM worker_receipts WHERE execution_id IN (SELECT execution_id FROM worker_executions WHERE session_id = ?1)",
                    params![sid],
                )?;
            }
            if has_executions {
                tx.execute("DELETE FROM worker_executions WHERE session_id = ?1", params![sid])?;
            }
            if has_admissions {
                tx.execute("DELETE FROM session_admissions WHERE target_session_id = ?1", params![sid])?;
            }
            if has_usage {
                tx.execute("DELETE FROM session_model_usage WHERE session_id = ?1", params![sid])?;
            }
            if has_locks {
                tx.execute("DELETE FROM compression_locks WHERE session_id = ?1", params![sid])?;
            }
            if has_delegations {
                if let Err(error) = tx.execute(
                    "DELETE FROM async_delegations WHERE parent_session_id = ?1 OR origin_session_id = ?1 OR origin_session = ?1",
                    params![sid],
                ) {
                    tracing::warn!(%error, "could not clear legacy delegations");
                }
            }
            for tbl in &existing_legacy {
                let sql = format!("DELETE FROM {tbl} WHERE session_id = ?1");
                if let Err(error) = tx.execute(&sql, params![sid]) {
                    tracing::warn!(%error, table = %tbl, "could not clear legacy session rows");
                }
            }
            tx.execute("DELETE FROM messages WHERE session_id = ?1", params![sid])?;
            let removed = tx.execute("DELETE FROM sessions WHERE id = ?1", params![sid])?;
            if removed != 1 {
                return Err(rusqlite::Error::StatementChangedRows(removed));
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// One final answer per attempt. Its random run nonce is scoped to the profile and
    /// session so a restart can recover the exact committed row without changing Hermes'
    /// schema, consulting the model again or looking at a later answer. Intermediate
    /// messages (tool calls, interrupted fragments) keep independent random UIDs.
    pub(crate) fn reply_uid(agent: &str, session: &str, run: &str) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(json!([agent, session, run]).to_string());
        format!("msg_{}", hex::encode(&digest[..16]))
    }

    pub(super) fn routine_input_uid(agent: &str, session: &str, run: &str) -> String {
        Self::reply_uid(agent, session, &format!("routine-input:{run}"))
    }

    // Only the original input can receive a wordless completion, once.
    pub(super) fn finish_routine(&self, session: &str, row: i64, uid: &str, silent: bool) -> rusqlite::Result<()> {
        let kind = if silent { "bip_routine_silent_v1" } else { "bip_routine_files_v1" };
        let changed = self.conn()?.execute(
            "UPDATE messages SET display_kind=?1 WHERE id=?2 AND session_id=?3 AND message_uid=?4
             AND role='user' AND display_kind=?5 AND active=1 AND _compressed_summary=0",
            params![kind, row, session, uid, ROUTINE_INPUT],
        )?;
        if changed != 1 {
            return Err(rusqlite::Error::StatementChangedRows(changed));
        }
        Ok(())
    }

    // A missing result alone proves nothing. Require this attempt's active
    // input and reject even an inactive or malformed reply with its UID.
    pub(crate) fn routine_unfinished(
        db: &Connection, agent: &str, session: &str, run: &str,
    ) -> rusqlite::Result<bool> {
        db.query_row(
            "SELECT count(*)=1 AND count(CASE WHEN session_id=?1 AND message_uid=?2 AND role='user'
               AND display_kind=?4 AND active=1 AND _compressed_summary=0 AND tool_calls IS NULL
               AND finish_reason IS NULL THEN 1 END)=1 FROM messages WHERE message_uid IN (?2,?3)",
            params![session, Self::routine_input_uid(agent, session, run), Self::reply_uid(agent, session, run), ROUTINE_INPUT],
            |r| r.get(0),
        )
    }

    // Withholding a changed routine is irreversible. Require its exact live input
    // even for a reply, and reject extra rows (including inactive replies).
    pub(crate) fn routine_input_on(
        db: &Connection, agent: &str, session: &str, run: &str, result: Option<&RoutineResult>,
    ) -> rusqlite::Result<String> {
        let kind = match result {
            Some(RoutineResult::Silent) => "bip_routine_silent_v1",
            Some(RoutineResult::Files) => "bip_routine_files_v1",
            _ => ROUTINE_INPUT,
        };
        let reply = matches!(result, Some(RoutineResult::Reply(_)));
        db.query_row(
            "SELECT content FROM messages WHERE session_id=?1 AND message_uid=?2 AND role='user'
               AND display_kind=?4 AND active=1 AND _compressed_summary=0 AND tool_calls IS NULL
               AND finish_reason IS NULL AND (SELECT count(*) FROM messages WHERE message_uid IN (?2,?3))=?5",
            params![session, Self::routine_input_uid(agent, session, run), Self::reply_uid(agent, session, run),
                kind, if reply { 2 } else { 1 }],
            |row| row.get(0),
        )
    }

    pub(crate) fn routine_result(
        root: &Path, agent: &str, session: &str, run: &str,
    ) -> rusqlite::Result<Option<RoutineResult>> {
        let conn = Connection::open_with_flags(root.join("state.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Self::routine_result_on(&conn, agent, session, run)
    }

    pub(crate) fn routine_result_on(
        conn: &Connection, agent: &str, session: &str, run: &str,
    ) -> rusqlite::Result<Option<RoutineResult>> {
        let mut stmt = conn.prepare(
            "SELECT display_kind,CASE WHEN role='assistant' THEN content END FROM messages
             WHERE session_id=?1 AND (message_uid=?2 OR message_uid=?3)
             AND (active=1 OR compacted=1) AND _compressed_summary=0 AND tool_calls IS NULL
             AND COALESCE(finish_reason,'') NOT IN ('cancelled','interrupted_by_steer')
             AND COALESCE(finish_reason,'') <> 'content_filter'
             AND ((role='user' AND message_uid=?2 AND display_kind IN ('bip_routine_silent_v1','bip_routine_files_v1'))
               OR (role='assistant' AND message_uid=?3 AND display_kind=?4 AND content IS NOT NULL AND content<>''))
             ORDER BY id DESC LIMIT 2"
        )?;
        let mut rows = stmt.query(params![session, Self::routine_input_uid(agent, session, run),
            Self::reply_uid(agent, session, run), ROUTINE_REPLY])?;
        let Some(row) = rows.next()? else { return Ok(None) };
        let result = match row.get::<_, String>(0)?.as_str() {
            "bip_routine_silent_v1" => RoutineResult::Silent,
            "bip_routine_files_v1" => RoutineResult::Files,
            ROUTINE_REPLY => RoutineResult::Reply(row.get(1)?),
            _ => return Ok(None),
        };
        Ok(rows.next()?.is_none().then_some(result))
    }

    /// Recovery only. No CREATE, schema initialization, or change of journal
    /// mode. PASSIVE may return success with pages still outstanding, e.g.
    /// behind an old reader. In that case leave the bridge receipt pending.
    pub(crate) fn sync_recovered(root: &Path) -> anyhow::Result<Connection> {
        anyhow::ensure!(crate::threads::lab::enabled() && !crate::profile_files::hands_off(root));
        let file = StateFile::pin(root, false)?;
        let conn = file.writer(true)?;
        let version: i64 = conn.query_row("PRAGMA data_version", [], |row| row.get(0))?;
        let (busy, pages, copied): (i64, i64, i64) = conn.query_row(
            "PRAGMA wal_checkpoint(PASSIVE)", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        anyhow::ensure!(busy == 0 && pages >= 0 && copied == pages, "profile checkpoint incomplete");
        // Keep the proof on the same snapshot. A concurrent commit between
        // checkpoint and read must be synchronized by a subsequent attempt.
        conn.execute_batch("BEGIN; SELECT version FROM schema_version;")?;
        anyhow::ensure!(conn.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))? == version,
            "profile changed during checkpoint");
        Ok(conn)
    }

    /// Alert recovery may only read the reply bound to the journal's exact run.
    pub(crate) fn read_bound_reply(
        conn: &Connection,
        agent: &str,
        session: &str,
        run: &str,
        uid: &str,
    ) -> rusqlite::Result<Option<String>> {
        if Self::reply_uid(agent, session, run) != uid {
            return Ok(None);
        }
        Self::read_reply_on(conn, session, uid)
    }

    pub(super) fn read_reply(profile: &Path, session: &str, uid: &str) -> rusqlite::Result<Option<String>> {
        let conn = Connection::open_with_flags(profile.join("state.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Self::read_reply_on(&conn, session, uid)
    }

    /// What the turn started in `session` at `at` had left there when the program stopped.
    pub(super) fn cut_turn(profile: &Path, session: &str, at: f64) -> rusqlite::Result<CutTurn> {
        let conn = Connection::open_with_flags(profile.join("state.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.query_row(
            "SELECT COALESCE(MAX(role='user'),0),
                    COALESCE(MAX(role='tool' OR tool_calls IS NOT NULL),0),
                    COALESCE(MAX(role='assistant' AND tool_calls IS NULL AND COALESCE(content,'')<>''
                        AND COALESCE(display_kind,'')<>'hidden'
                        AND COALESCE(finish_reason,'') NOT IN ('cancelled','interrupted_by_steer')),0),
                    (SELECT content FROM messages WHERE session_id=?1 AND role='user'
                        AND COALESCE(_compressed_summary,0)=0 ORDER BY id DESC LIMIT 1)
             FROM messages WHERE session_id=?1 AND timestamp>=?2",
            params![session, at],
            |r| Ok(CutTurn { taken: r.get(0)?, acted: r.get(1)?, answered: r.get(2)?, words: r.get(3)? }),
        )
    }

    pub(crate) fn read_reply_on(conn: &Connection, session: &str, uid: &str) -> rusqlite::Result<Option<String>> {
        conn.query_row(
            "SELECT content FROM messages WHERE session_id=?1 AND message_uid=?2 AND role='assistant'
             AND (active=1 OR compacted=1) AND COALESCE(_compressed_summary,0)=0
             AND tool_calls IS NULL AND content IS NOT NULL AND COALESCE(display_kind,'') != 'hidden'
             AND COALESCE(finish_reason,'') NOT IN ('cancelled', 'interrupted_by_steer')
             ORDER BY id DESC LIMIT 1",
            params![session, uid],
            |r| r.get(0),
        )
        .optional()
    }

    /// Keep a streamed answer visible, but never recover a user-stopped turn as a success.
    pub(super) fn cancel_reply(&self, session: &str, uid: &str) -> rusqlite::Result<()> {
        self.conn()?.execute(
            "UPDATE messages SET finish_reason='cancelled' WHERE session_id=?1 AND message_uid=?2 AND role='assistant'",
            params![session, uid],
        )?;
        Ok(())
    }

    pub(super) fn append_reply(
        &self,
        session: &str,
        uid: String,
        words: &str,
        finish: Option<&str>,
        reasoning: Option<&str>,
        display: Option<&str>,
    ) -> rusqlite::Result<String> {
        self.insert_message(session, "assistant", Some(words), None, None, None, None, finish, reasoning, display, &uid)?;
        Ok(uid)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_message(
        &self,
        session_id: &str,
        role: &str,
        content: Option<&str>,
        api_content: Option<&str>,
        tool_call_id: Option<&str>,
        tool_calls: Option<&Value>,
        tool_name: Option<&str>,
        finish_reason: Option<&str>,
        reasoning: Option<&str>,
        display_kind: Option<&str>,
    ) -> rusqlite::Result<i64> {
        self.insert_message(
            session_id, role, content, api_content, tool_call_id, tool_calls, tool_name, finish_reason, reasoning,
            display_kind, &format!("msg_{}", uuid::Uuid::new_v4().simple()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_message(
        &self,
        session_id: &str,
        role: &str,
        content: Option<&str>,
        api_content: Option<&str>,
        tool_call_id: Option<&str>,
        tool_calls: Option<&Value>,
        tool_name: Option<&str>,
        finish_reason: Option<&str>,
        reasoning: Option<&str>,
        display_kind: Option<&str>,
        uid: &str,
    ) -> rusqlite::Result<i64> {
        let conn = self.conn()?;
        // A concurrent profile write (e.g. Live warm-up) can invalidate a deferred
        // read before the INSERT. Reserve the writer before reading display_order
        // so SQLite can wait for it instead of failing the read-to-write upgrade.
        let tx = write_transaction(&conn)?;
        let now = now_unix();
        let tc_json = tool_calls.map(Value::to_string);
        let next_order: i64 = tx.query_row(
            // the last place, from the index: a MAX over the column read every row of the session at each message
            // (a row an older Hermes left without an order is read at its id: what is said now comes after it)
            "SELECT COALESCE((SELECT COALESCE(display_order, id) FROM messages WHERE session_id = ?1
                              ORDER BY COALESCE(display_order, id) DESC LIMIT 1), 0) + 1",
            params![session_id],
            |r| r.get(0),
        )?;
        let inserted = tx.execute(
            "INSERT INTO messages (session_id, role, content, api_content, tool_call_id, tool_calls, tool_name,
                                   timestamp, finish_reason, reasoning, active, compacted, display_kind, display_order, message_uid)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, 0, ?11, ?12, ?13)",
            params![
                session_id,
                role,
                content,
                api_content,
                tool_call_id,
                tc_json,
                tool_name,
                now,
                finish_reason,
                reasoning,
                display_kind,
                next_order,
                uid
            ],
        )?;
        if inserted != 1 {
            return Err(rusqlite::Error::StatementChangedRows(inserted));
        }
        let row_id = tx.last_insert_rowid();
        let tc_inc: i64 = if role == "tool" { 1 } else { 0 };
        let updated = tx.execute(
            "UPDATE sessions
             SET message_count = COALESCE(message_count, 0) + 1,
                 tool_call_count = COALESCE(tool_call_count, 0) + ?2,
                 last_activity_at = ?3,
                 ended_at = ?3,
                 transcript_revision = transcript_revision + 1
             WHERE id = ?1",
            params![session_id, tc_inc, now],
        )?;
        if updated != 1 {
            return Err(rusqlite::Error::StatementChangedRows(updated));
        }
        tx.commit()?;
        Ok(row_id)
    }

    /// Compacts older active messages into a single summary message atomically inside a transaction when a long
    /// conversation approaches the model's context limit (Claude Finding #11).
    pub fn compact_old_messages(
        &self,
        session_id: &str,
        keep_from_id: i64,
        summary_text: &str,
    ) -> rusqlite::Result<usize> {
        let conn = self.conn()?;
        let tx = write_transaction(&conn)?;
        let keep_order: i64 = tx
            .query_row(
                "SELECT COALESCE(display_order, id) FROM messages
                 WHERE session_id = ?1 AND id = ?2 AND active = 1 AND compacted = 0",
                params![session_id, keep_from_id],
                |r| r.get(0),
            )?;
        let live = Self::active_messages(&tx);
        let marked = tx.execute(
            &format!("UPDATE {live} SET active = 0, compacted = 1
             WHERE session_id = ?1 AND active = 1 AND compacted = 0
               AND (COALESCE(display_order, id) < ?2 OR (COALESCE(display_order, id) = ?2 AND id < ?3))"),
            params![session_id, keep_order, keep_from_id],
        )?;
        if marked > 0 {
            let now = now_unix();
            let uid = format!("msg_{}", uuid::Uuid::new_v4().simple());
            // Insert summary right before the kept window (`keep_order - 1`).
            let min_order = keep_order - 1;
            let inserted = tx.execute(
                "INSERT INTO messages (session_id, role, content, api_content, timestamp, _compressed_summary, active, compacted, display_order, message_uid)
                 VALUES (?1, 'user', ?2, ?2, ?3, 1, 1, 0, ?4, ?5)",
                params![session_id, summary_text, now, min_order, uid],
            )?;
            if inserted != 1 {
                return Err(rusqlite::Error::StatementChangedRows(inserted));
            }
            // Update `sessions.message_count` to match the compacted active count (so `api/sessions` & probes detect compaction).
            tx.execute(
                &format!("UPDATE sessions
                 SET message_count = (SELECT COUNT(*) FROM {live} WHERE session_id = ?1 AND active = 1 AND compacted = 0)
                 WHERE id = ?1"),
                params![session_id],
            )?;
        }
        tx.commit()?;
        Ok(marked)
    }

    /// Marks rows from `from_row_id` onward as inactive so a provider `content_filter` refusal never permanently
    /// locks future turns while keeping the message visible in the conversation transcript (patch 0027).
    pub fn deactivate_from(&self, session_id: &str, from_row_id: i64) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE messages SET active = 0, display_kind = COALESCE(display_kind, 'content_refused')
             WHERE session_id = ?1 AND id >= ?2",
            params![session_id, from_row_id],
        )?;
        Ok(())
    }

    pub fn add_usage(
        &self,
        session_id: &str,
        input_tokens: i64,
        output_tokens: i64,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
        reasoning_tokens: i64,
    ) -> rusqlite::Result<()> {
        self.add_usage_for_model(
            session_id,
            "",
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_usage_for_model(
        &self,
        session_id: &str,
        model: &str,
        input_tokens: i64,
        output_tokens: i64,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
        reasoning_tokens: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        let now = now_unix();
        conn.execute(
            "UPDATE sessions
             SET input_tokens = COALESCE(input_tokens, 0) + ?2,
                 output_tokens = COALESCE(output_tokens, 0) + ?3,
                 cache_read_tokens = COALESCE(cache_read_tokens, 0) + ?4,
                 cache_write_tokens = COALESCE(cache_write_tokens, 0) + ?5,
                 reasoning_tokens = COALESCE(reasoning_tokens, 0) + ?6,
                 api_call_count = COALESCE(api_call_count, 0) + 1,
                 last_activity_at = ?7
             WHERE id = ?1",
            params![
                session_id,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                reasoning_tokens,
                now
            ],
        )?;
        if !model.is_empty() {
            // Hermes 0.23.6 keys a model by route and task too. These tokens are already included in the
            // session totals above, so keep the default empty task (an auxiliary task is added separately).
            if let Err(error) = conn.execute(
                "INSERT INTO session_model_usage (
                    session_id, model, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, api_call_count, first_seen, last_seen
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?8)
                 ON CONFLICT(session_id, model, billing_provider, billing_base_url, billing_mode, task) DO UPDATE SET
                    input_tokens = input_tokens + excluded.input_tokens,
                    output_tokens = output_tokens + excluded.output_tokens,
                    cache_read_tokens = cache_read_tokens + excluded.cache_read_tokens,
                    cache_write_tokens = cache_write_tokens + excluded.cache_write_tokens,
                    reasoning_tokens = reasoning_tokens + excluded.reasoning_tokens,
                    api_call_count = api_call_count + 1,
                    first_seen = COALESCE(first_seen, excluded.first_seen),
                    last_seen = excluded.last_seen",
                params![
                    session_id,
                    model,
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    reasoning_tokens,
                    now
                ],
            ) {
                // All model calls sharing this open database may fail for the same legacy schema.
                if !self.warned_model_usage.swap(true, Ordering::Relaxed) {
                    tracing::warn!(%error, "could not record per-model usage");
                }
            }
        }
        Ok(())
    }

    pub fn load_active_messages(&self, session_id: &str) -> rusqlite::Result<Vec<StoredMessage>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT id, session_id, role, content, api_content, tool_call_id, tool_calls, tool_name,
                    timestamp, finish_reason, COALESCE(reasoning_content, reasoning), active, compacted, display_kind, message_uid, _compressed_summary
             FROM {}
             WHERE session_id = ?1
               AND active = 1
               AND compacted = 0
               AND role IN ('user', 'assistant', 'tool')
               AND COALESCE(display_kind, '') != 'failed_turn'
             ORDER BY COALESCE(display_order, id) ASC, id ASC",
            Self::active_messages(&conn),
        ))?;
        let rows = stmt
            .query_map(params![session_id], Self::row_to_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn session_messages_page(
        &self,
        session_id: &str,
        offset: usize,
        limit: usize,
        include_compacted: bool,
    ) -> rusqlite::Result<Vec<Map<String, Value>>> {
        let filter = if include_compacted { "" } else { "AND compacted = 0" };
        let tail = format!("{filter} ORDER BY COALESCE(display_order, id) ASC, id ASC LIMIT ?2 OFFSET ?3");
        self.message_rows(&tail, params![session_id, limit.min(500) as i64, offset as i64])
    }

    /// The conversation's last `limit` rows, oldest first, those a summary replaced left out: what Hermes' API gives
    /// when no page is asked.
    pub fn session_messages_latest(
        &self,
        session_id: &str,
        limit: usize,
    ) -> rusqlite::Result<Vec<Map<String, Value>>> {
        let tail = "AND compacted = 0 ORDER BY COALESCE(display_order, id) DESC, id DESC LIMIT ?2";
        let mut rows = self.message_rows(tail, params![session_id, limit as i64])?;
        rows.reverse();
        Ok(rows)
    }

    /// What was said after `since` (Unix seconds), oldest first: the person's rows and the agent's, those a summary
    /// replaced since too, never the summary itself nor a tool's result.
    pub fn session_messages_since(
        &self,
        session_id: &str,
        since: f64,
    ) -> rusqlite::Result<Vec<Map<String, Value>>> {
        let tail = "AND timestamp > ?2 AND role IN ('user', 'assistant') AND (active = 1 OR compacted = 1)
                    AND COALESCE(_compressed_summary, 0) = 0 ORDER BY COALESCE(display_order, id) ASC, id ASC";
        self.message_rows(tail, params![session_id, since])
    }

    /// Rows of the session `?1`, as Hermes' API gives them; `tail`: the rest of the query. `api_content` is never given:
    /// it holds the photos whole.
    fn message_rows(&self, tail: &str, params: impl rusqlite::Params) -> rusqlite::Result<Vec<Map<String, Value>>> {
        let conn = self.read_conn()?;
        let sql = format!(
            "SELECT id, session_id, role, content, NULL AS api_content, tool_call_id, tool_calls, tool_name,
                    timestamp, finish_reason, reasoning, active, compacted, display_kind, message_uid, _compressed_summary
             FROM messages WHERE session_id = ?1 {tail}"
        );
        let mut stmt = conn.prepare(&sql)?;
        let msgs = stmt.query_map(params, Self::row_to_message)?.collect::<Result<Vec<_>, _>>()?;
        Ok(msgs
            .into_iter()
            .map(|m| {
                let mut obj = Map::new();
                obj.insert("id".into(), json!(m.id));
                obj.insert("session_id".into(), json!(m.session_id));
                obj.insert("role".into(), json!(m.role));
                // a row Hermes kept as JSON (a photo's parts) read as its API gives it, never as its raw text
                obj.insert("content".into(), crate::threads::source::stored_content(m.content.unwrap_or_default()));
                obj.insert("timestamp".into(), json!(m.timestamp));
                if let Some(id) = m.tool_call_id {
                    obj.insert("tool_call_id".into(), json!(id));
                }
                if let Some(tc) = m.tool_calls {
                    obj.insert("tool_calls".into(), tc);
                }
                if let Some(tn) = m.tool_name {
                    obj.insert("tool_name".into(), json!(tn));
                }
                if let Some(fr) = m.finish_reason {
                    obj.insert("finish_reason".into(), json!(fr));
                }
                if let Some(r) = m.reasoning {
                    obj.insert("reasoning".into(), json!(r));
                }
                if let Some(dk) = m.display_kind {
                    obj.insert("display_kind".into(), json!(dk));
                }
                if let Some(uid) = m.message_uid {
                    obj.insert("message_uid".into(), json!(uid));
                }
                obj.insert("active".into(), json!(m.active));
                obj.insert("compacted".into(), json!(m.compacted));
                obj
            })
            .collect())
    }

    fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredMessage> {
        let tc_raw: Option<String> = row.get(6)?;
        let tool_calls = tc_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok());
        Ok(StoredMessage {
            id: row.get(0)?,
            session_id: row.get(1)?,
            role: row.get(2)?,
            content: row.get(3)?,
            api_content: row.get(4)?,
            tool_call_id: row.get(5)?,
            tool_calls,
            tool_name: row.get(7)?,
            timestamp: row.get(8)?,
            finish_reason: row.get(9)?,
            reasoning: row.get(10)?,
            active: row.get::<_, i64>(11).unwrap_or(1) != 0,
            compacted: row.get::<_, i64>(12).unwrap_or(0) != 0,
            display_kind: row.get(13)?,
            message_uid: row.get(14)?,
            is_summary: row.get::<_, i64>(15)? != 0,
        })
    }

    /// The agent's own search (built-in `session_search` tool): the apps' (message_search.rs), newest first, without
    /// what the model still has in front of it in `reading`. The hits, and whether the time cap cut it short.
    pub fn search_messages(
        &self, query: &str, reading: Option<&str>, limit: usize,
    ) -> anyhow::Result<(Vec<crate::message_search::Hit>, bool)> {
        use crate::message_search::{search_conn, words, Scope, TIME_CAP};
        // Cross-session search still sees the same pinned profile. It cannot
        // write through this handle or search another notes run.
        let conn = if self.live_notes.is_some() {
            let file = self.file.as_ref().ok_or(rusqlite::Error::InvalidQuery)?;
            let profile = file.reader()?;
            if Self::schema_version(&profile, true)? > MAX_KNOWN_HERMES_SCHEMA_VERSION {
                return Err(rusqlite::Error::InvalidQuery.into());
            }
            DbConnection::Profile(profile)
        } else {
            self.read_conn()?
        };
        search_conn("", &conn, &words(query), limit, std::time::Instant::now() + TIME_CAP, Scope::Agent(reading))
    }

    /// Returns whether a session still needs an automatic LLM-generated title (Claude Re-measurement #8 + C10).
    /// Sessions created by `threads/send.rs` carry a temporary placeholder title with `title_source = 'api'`
    /// (or empty title), so they trigger `generate_title()` once until `title_source` is `'llm'` or `'user'`.
    /// Pre-existing Hermes sessions that already have a non-empty title (with `title_source` NULL/empty/other) are
    /// NEVER overwritten (C10)!
    pub fn needs_llm_title(&self, session_id: &str) -> bool {
        let Ok(conn) = self.read_conn() else { return false };
        let row: Option<(Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT title, title_source FROM sessions WHERE id = ?1",
                params![session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        match row {
            Some((title, src)) => {
                let src_s = src.as_deref().unwrap_or("");
                if matches!(src_s, "user" | "llm") {
                    return false;
                }
                let t = title.as_deref().unwrap_or("").trim();
                t.is_empty() || src_s == "api"
            }
            None => false,
        }
    }

    /// Returns whether a session already has a persisted title.
    pub fn has_title(&self, session_id: &str) -> bool {
        !self.needs_llm_title(session_id)
    }
}

#[cfg(test)]
mod durability_tests {
    use super::*;

    fn level(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA synchronous", [], |row| row.get(0)).unwrap()
    }

    fn block_writer(db: &mut StateDb) -> rusqlite::Result<()> {
        db.ensure_session("warm", "vie", None)?;
        // Release the other writer only when SQLite actually waits. A deferred
        // transaction reads the old snapshot, then fails without calling the handler.
        let writer = db.profile_conn()?;
        let mut live = db.profile_conn()?;
        writer.execute_batch("BEGIN IMMEDIATE; UPDATE sessions SET hidden=1, title='Taken' WHERE id='warm'")?;
        live.busy_handler(Some(move |retry| retry == 0 && writer.execute_batch("COMMIT").is_ok()))?;
        // Use the shared handle path to keep this connection's busy handler.
        db.live_notes = Some(Arc::new(Mutex::new(live)));
        Ok(())
    }

    /// A store 1.3 made has no index on the rows' times: opening it adds it, and a second opening changes nothing.
    #[test]
    fn a_store_without_hermes_time_index_gets_it() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let schema = |db: &StateDb| -> rusqlite::Result<(bool, i64)> {
            let conn = db.conn()?;
            let there = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_messages_session')", [], |r| r.get(0),
            )?;
            Ok((there, conn.query_row("PRAGMA schema_version", [], |r| r.get(0))?))
        };
        let db = StateDb::open(home.path())?;
        db.conn()?.execute_batch("DROP INDEX idx_messages_session")?;
        assert!(!schema(&db)?.0);
        let opened = schema(&StateDb::open(home.path())?)?;
        assert!(opened.0);
        assert_eq!(schema(&StateDb::open(home.path())?)?, opened);
        Ok(())
    }

    /// A person's own Hermes, older than ours (8 October 2026, schema 31): BipAgents beside it answers.
    #[test]
    fn an_older_hermes_takes_messages() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let columns = |conn: &Connection, table: &str| -> rusqlite::Result<HashSet<String>> {
            conn.prepare(&format!("PRAGMA table_info({table})"))?.query_map([], |r| r.get(1))?.collect()
        };
        {
            let old = Connection::open(home.path().join("state.db"))?;
            old.execute_batch(SCHEMA_SQL)?;
            old.execute_batch("UPDATE schema_version SET version = 31;
                INSERT INTO sessions(id, source, started_at) VALUES('before', 'cli', 1);
                INSERT INTO messages(session_id, role, content, timestamp) VALUES('before', 'user', 'Old', 1);")?;
            for (table, column) in [
                ("sessions", "runtime_revision"), ("sessions", "runtime_generation"), ("sessions", "transcript_revision"),
                ("sessions", "prompt_cache_clock"), ("sessions", "project_id"), ("system_prompts", "created_at"),
                ("async_delegations", "owner_execution_id"),
            ] {
                old.execute(&format!("ALTER TABLE {table} DROP COLUMN {column}"), [])?;
            }
        }
        let db = StateDb::open(home.path())?;
        db.append_message("before", "user", Some("New"), None, None, None, None, None, None, None)?;
        let said: Vec<_> = db.load_active_messages("before")?.into_iter().filter_map(|m| m.content).collect();
        assert_eq!(said, ["Old", "New"]);
        let conn = db.conn()?;
        let fresh = Connection::open_in_memory()?;
        fresh.execute_batch(SCHEMA_SQL)?;
        for (table, _) in SCHEMA_COLUMNS.iter() {
            assert_eq!(columns(&conn, table)?, columns(&fresh, table)?, "{table}");
        }
        // (its version stays its own: Hermes still has its changes of data to make)
        assert_eq!(StateDb::schema_version(&conn, true)?, 31);
        Ok(())
    }

    /// The oldest tables we read take messages too.
    #[test]
    fn the_oldest_tables_take_messages() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        Connection::open(home.path().join("state.db"))?.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT NOT NULL, title TEXT, started_at REAL NOT NULL, message_count INTEGER DEFAULT 0);
             CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT, timestamp REAL NOT NULL);
             INSERT INTO sessions VALUES ('before', 'api', 'Old', 1, 0);",
        )?;
        let db = StateDb::open(home.path())?;
        db.append_message("before", "user", Some("New"), None, None, None, None, None, None, None)?;
        assert_eq!(db.load_active_messages("before")?.len(), 1);
        Ok(())
    }

    /// No room for that index: the store opens without it, takes messages, and gets it once there is room.
    #[test]
    fn a_full_disk_only_costs_the_time_index() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path())?;
        db.ensure_session("live", "vie", None)?;
        let conn = db.conn()?;
        conn.execute_batch(
            "DROP INDEX idx_messages_session;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
             INSERT INTO messages(session_id, role, content, timestamp) SELECT 'live', 'user', 'hello', i FROM n;
             VACUUM;",
        )?;
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let there = |conn: &Connection| -> rusqlite::Result<bool> {
            conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='idx_messages_session')", [], |r| r.get(0))
        };
        conn.query_row(&format!("PRAGMA max_page_count={}", pages + 8), [], |r| r.get::<_, i64>(0))?;
        assert!(StateDb::add_time_index(&conn).is_err());
        StateDb::initialize_schema(&conn, false)?;
        assert!(!there(&conn)?);
        conn.execute("INSERT INTO messages(session_id, role, content, timestamp) VALUES('live', 'user', 'still here', 5001)", [])?;
        let again = StateDb::open(home.path())?;
        assert!(there(&*again.conn()?)?);
        Ok(())
    }

    #[test]
    fn title_check_waits_for_the_profile_writer() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let mut db = StateDb::open(home.path())?;
        block_writer(&mut db)?;
        assert_eq!(db.create_session("Taken", "vie", None).unwrap_err(), "title already in use");
        Ok(())
    }

    #[test]
    fn refused_deletion_keeps_the_session_messages() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path())?;
        db.ensure_session("live", "vie", None)?;
        db.append_message("live", "user", Some("Keep"), None, None, None, None, None, None, None)?;
        db.conn()?.execute_batch("CREATE TRIGGER skip_delete BEFORE DELETE ON sessions
            BEGIN SELECT RAISE(IGNORE); END")?;
        assert!(db.delete_session("live").is_err());
        assert_eq!(db.load_active_messages("live")?[0].content.as_deref(), Some("Keep"));
        Ok(())
    }

    #[test]
    fn lease_waits_for_the_profile_writer() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let mut db = StateDb::open(home.path())?;
        db.ensure_session("live", "vie", None)?;
        block_writer(&mut db)?;
        assert!(db.acquire_turn_lease("live", "one", 60.0)?);
        assert!(!db.acquire_turn_lease("live", "two", 60.0)?);
        Ok(())
    }

    #[test]
    fn deletion_waits_for_the_profile_writer() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let mut db = StateDb::open(home.path())?;
        db.ensure_session("live", "vie", None)?;
        db.ensure_session("child", "vie", None)?;
        db.conn()?.execute("UPDATE sessions SET parent_session_id='live' WHERE id='child'", [])?;
        block_writer(&mut db)?;
        assert!(db.delete_session("live")?);
        assert!(db.get_session("child")?.is_none());
        assert_eq!(db.get_session("warm")?.unwrap()["hidden"], true);
        Ok(())
    }

    #[test]
    fn compaction_waits_for_the_profile_writer() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let mut db = StateDb::open(home.path())?;
        db.ensure_session("live", "vie", None)?;
        db.append_message("live", "user", Some("Old"), None, None, None, None, None, None, None)?;
        let keep = db.append_message("live", "user", Some("New"), None, None, None, None, None, None, None)?;
        block_writer(&mut db)?;
        assert_eq!(db.compact_old_messages("live", keep, "Summary")?, 1);
        assert_eq!(db.load_active_messages("live")?[0].content.as_deref(), Some("Summary"));
        Ok(())
    }

    #[test]
    fn compaction_keeps_history_if_the_boundary_or_summary_is_missing() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path())?;
        db.ensure_session("live", "vie", None)?;
        db.append_message("live", "user", Some("Old"), None, None, None, None, None, None, None)?;
        let keep = db.append_message("live", "user", Some("New"), None, None, None, None, None, None, None)?;
        assert!(db.compact_old_messages("live", keep + 100, "Summary").is_err());
        db.conn()?.execute_batch("CREATE TRIGGER skip_summary BEFORE INSERT ON messages
            WHEN NEW._compressed_summary=1 BEGIN SELECT RAISE(IGNORE); END")?;
        assert!(db.compact_old_messages("live", keep, "Summary").is_err());
        assert_eq!(db.load_active_messages("live")?[0].content.as_deref(), Some("Old"));
        Ok(())
    }

    #[test]
    fn live_input_waits_for_another_session_writing_the_profile() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let mut db = StateDb::open(home.path())?;
        db.ensure_session("live", "vie", None)?;
        block_writer(&mut db)?;
        db.append_message("live", "user", Some("Send a list"), None, None, None, None, None, None, None)?;
        assert_eq!(db.get_session("warm")?.unwrap()["hidden"], true);
        assert_eq!(db.load_active_messages("live")?[0].content.as_deref(), Some("Send a list"));
        Ok(())
    }

    #[test]
    fn live_notes_keep_even_colliding_ids_separate() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path())?;
        let notes = || db.clone().into_live_notes("same", "vie", "model");
        if !crate::threads::lab::enabled() {
            assert!(notes().is_err());
            return Ok(());
        }
        db.ensure_session("same", "vie", None)?;
        db.ensure_session("other", "vie", None)?;
        db.append_reply("other", "msg_a".into(), "context", None, None, None)?;
        let tick = || db.conn()?.query_row("SELECT tick FROM lab_clock", [], |r| r.get::<_, i64>(0));
        let before = tick()?;
        let first = notes()?;
        let second = notes()?;
        assert!(!first.needs_llm_title("same"));
        assert!(first.list_sessions(10, 0, None, false, false)?.is_empty());
        first.ensure_session("same", "vie", None)?;
        first.append_message("same", "user", Some("private"), None, None, None, None, None, None, None)?;
        let tracker = first.clone();
        tracker.add_usage_for_model("same", "model", 12, 4, 0, 0, 0)?;
        first.append_reply("same", "msg_b".into(), "answer", None, None, None)?;
        assert_eq!(tracker.load_active_messages("same")?.len(), 2);
        assert_eq!(first.get_session("same")?.unwrap()["api_call_count"], 1);
        assert!(second.load_active_messages("same")?.is_empty());
        assert!(db.load_active_messages("same")?.is_empty());
        assert_eq!(first.search_messages("context", Some("same"), 5).unwrap().0.len(), 1);
        assert!(db.search_messages("private", None, 5).unwrap().0.is_empty());
        drop(first);
        tracker.cancel_reply("same", "msg_b")?;
        drop(tracker);
        assert_eq!(tick()?, before);
        db.append_reply("same", "msg_b".into(), "real", None, None, None)?;
        assert_eq!(tick()?, before + 2);
        assert!(second.load_active_messages("same")?.is_empty());
        db.conn()?.execute_batch("PRAGMA user_version=99999")?;
        assert!(second.search_messages("context", None, 5).is_err());
        assert!(StateDb::open(home.path())?.into_live_notes("same", "vie", "model").is_err());
        Ok(())
    }

    #[test]
    fn durability_profile_reopens_and_guards() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        let expected = if crate::threads::lab::enabled() { 2 } else { 1 };
        let pinned = db.conn().unwrap();
        assert_eq!(level(&pinned), expected, "profile writer synchronous");
        pinned.execute_batch("PRAGMA synchronous=OFF").unwrap();
        for _ in 0..2 {
            let reopened = StateDb::open(home.path()).unwrap();
            assert_eq!(level(&reopened.conn().unwrap()), expected);
            assert_eq!(level(&reopened.clone().conn().unwrap()), expected);
        }
        assert_eq!(level(&pinned), 0);
        pinned.execute_batch("PRAGMA user_version=99999").unwrap();
        let future = StateDb::open(home.path()).unwrap();
        assert!(future.is_read_only() && future.conn().is_err());
        assert!(future.read_conn().unwrap().execute("DELETE FROM sessions", []).is_err());

        let personal = tempfile::tempdir().unwrap();
        crate::profile_files::set_hands_off(Some(personal.path().to_owned()));
        assert_eq!(level(&StateDb::open(personal.path()).unwrap().conn().unwrap()), 1);
    }
}

#[test]
fn durability_checkpoint_waits_for_reader_and_rejects_unknown_schema() {
    if crate::test_process::lab() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(StateDb::sync_recovered(root).is_err());
    assert!(!root.join("state.db").exists());
    let db = StateDb::open(root).unwrap();
    let reader = db.conn().unwrap();
    reader.execute_batch("BEGIN; SELECT count(*) FROM messages;").unwrap();
    db.ensure_session("s", "bip", None).unwrap();
    let uid = StateDb::reply_uid("bip", "s", "r");
    db.append_reply("s", uid.clone(), "Train", None, None, None).unwrap();
    assert!(StateDb::sync_recovered(root).is_err());
    reader.execute_batch("ROLLBACK").unwrap();
    StateDb::sync_recovered(root).unwrap();
    assert_eq!(StateDb::read_reply(root, "s", &uid).unwrap().as_deref(), Some("Train"));
    reader.execute_batch("PRAGMA user_version=99999").unwrap();
    assert!(StateDb::sync_recovered(root).is_err());
}

/// What the bridge's readers get from the Rust engine for a session and a message, against what Hermes' API gives
/// (pinned v0.23.6, `_session_response` and `_message_response` of gateway/platforms/api_server.py). A name Hermes
/// gives is either given here or listed with why it is not: `last_active` was neither, and the Carnet's nightly pass
/// read no conversation from 1.3 on (review of 21/12, zone 9).
#[cfg(test)]
mod hermes_fields_tests {
    use super::*;

    const SESSION: [&str; 28] = [
        "id", "source", "user_id", "model", "title", "started_at", "ended_at", "end_reason", "message_count",
        "tool_call_count", "input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens",
        "reasoning_tokens", "estimated_cost_usd", "actual_cost_usd", "api_call_count", "parent_session_id",
        "last_active", "preview", "_lineage_root_id", "pinned", "archived", "hidden", "has_system_prompt",
        "has_model_config", "is_internal_child",
    ];
    const MESSAGE: [&str; 13] = [
        "id", "session_id", "role", "content", "tool_call_id", "tool_calls", "tool_name", "timestamp", "token_count",
        "finish_reason", "reasoning", "reasoning_content", "display_kind",
    ];

    /// No reader in the bridge asks them, but `is_internal_child` (live_brief.rs `is_conversation`): a sub-agent's run
    /// is never listed here (`continues`).
    const NOT_GIVEN_SESSION: [&str; 8] = [
        "user_id", "estimated_cost_usd", "actual_cost_usd", "preview", "_lineage_root_id", "has_system_prompt",
        "has_model_config", "is_internal_child",
    ];
    /// Asked by no reader either.
    const NOT_GIVEN_MESSAGE: [&str; 2] = ["token_count", "reasoning_content"];

    fn row(db: &StateDb, session: &str, role: &str, content: &str, at: f64) -> i64 {
        let conn = db.conn().unwrap();
        conn.execute(
            "INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session, role, content, at, format!("u{at}")],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn texts(rows: &[Map<String, Value>]) -> Vec<String> {
        rows.iter().map(|m| m["content"].as_str().map_or_else(|| m["content"].to_string(), str::to_string)).collect()
    }

    fn missing(given: &Map<String, Value>, wanted: &[&'static str]) -> Vec<&'static str> {
        wanted.iter().filter(|k| !given.contains_key(**k)).copied().collect()
    }

    #[test]
    fn a_session_and_a_message_have_the_fields_hermes_gives() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        // every value there: one that is null is left out
        db.ensure_session("before", "vie", None).unwrap();
        db.ensure_session("s", "vie", Some("model")).unwrap();
        db.conn()
            .unwrap()
            .execute_batch(
                "UPDATE sessions SET end_reason='compression' WHERE id='before';
                 UPDATE sessions SET title='T', parent_session_id='before', ended_at=9.5, last_activity_at=9.0, pinned=1
                 WHERE id='s'",
            )
            .unwrap();
        let n = row(&db, "s", "user", "Bonjour", 5.0);
        db.conn()
            .unwrap()
            .execute(
                "UPDATE messages SET tool_call_id='c', tool_calls='[]', tool_name='t', finish_reason='stop',
                 reasoning='r', display_kind='k' WHERE id=?1",
                [n],
            )
            .unwrap();
        let listed = db.list_sessions(10, 0, None, false, false).unwrap().remove(0);
        assert_eq!((&listed["last_active"], &listed["pinned"]), (&json!(9.0), &json!(true)));
        assert_eq!(missing(&listed, &SESSION), NOT_GIVEN_SESSION);
        let message = db.session_messages_latest("s", 10).unwrap().remove(0);
        assert_eq!(missing(&message, &MESSAGE), NOT_GIVEN_MESSAGE);
    }

    #[test]
    fn a_session_that_never_moved_was_last_active_when_it_started() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        db.ensure_session("s", "vie", None).unwrap();
        db.conn().unwrap().execute("UPDATE sessions SET started_at=4.0, last_activity_at=NULL WHERE id='s'", []).unwrap();
        assert_eq!(db.list_sessions(10, 0, None, false, false).unwrap()[0]["last_active"], 4.0);
    }

    #[test]
    fn past_the_limit_the_last_rows_are_given_oldest_first() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        db.ensure_session("s", "vie", None).unwrap();
        for n in 1..=7 {
            row(&db, "s", "user", &format!("m{n}"), n as f64);
        }
        assert_eq!(texts(&db.session_messages_latest("s", 3).unwrap()), ["m5", "m6", "m7"]);
    }

    /// The Carnet's pass: what a summary replaced is still what was said; the summary is not.
    #[test]
    fn what_was_said_since_holds_the_rows_a_summary_replaced() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        db.ensure_session("s", "vie", None).unwrap();
        for n in 1..=4 {
            row(&db, "s", if n == 3 { "tool" } else { "user" }, &format!("m{n}"), n as f64);
        }
        let keep = row(&db, "s", "assistant", "m5", 5.0);
        db.compact_old_messages("s", keep, "Summary").unwrap();
        assert_eq!(texts(&db.session_messages_since("s", 1.0).unwrap()), ["m2", "m4", "m5"]);
        assert_eq!(texts(&db.session_messages_latest("s", 10).unwrap()), ["Summary", "m5"]);
    }

    /// A photo's message of before (Hermes keeps its parts as JSON behind a mark): its parts, not the raw text.
    #[test]
    fn a_row_hermes_kept_as_json_is_decoded() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        db.ensure_session("s", "vie", None).unwrap();
        row(&db, "s", "user", "\u{0}json:[{\"type\": \"text\", \"text\": \"La facture\"}]", 1.0);
        assert_eq!(db.session_messages_latest("s", 10).unwrap()[0]["content"][0]["text"], "La facture");
    }

    /// A conversation Hermes' older compression continued in a child session is listed as that child, once; a branch or
    /// a sub-agent's run is not listed.
    #[test]
    fn a_continued_conversation_is_its_last_session() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        for id in ["root", "next", "agent"] {
            db.ensure_session(id, "vie", None).unwrap();
        }
        db.conn()
            .unwrap()
            .execute_batch(
                "UPDATE sessions SET end_reason='compression' WHERE id='root';
                 UPDATE sessions SET parent_session_id='root' WHERE id='next';
                 UPDATE sessions SET parent_session_id='root', model_config='{\"_delegate_from\": \"root\"}' WHERE id='agent'",
            )
            .unwrap();
        let ids: Vec<String> = db
            .list_sessions(10, 0, None, false, false)
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids, ["next"]);
    }
}
