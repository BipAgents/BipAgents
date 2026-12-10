//! Hermes-compatible SQLite `state.db` persistence for the native Rust agent runtime.
//!
//! Uses the exact `sessions` and `messages` schema validated by `bridge-rs/src/threads/source.rs` (`STATE_DB_READS`)
//! and `bridge-rs/tests/golden/hermes_state_schema.sql` so existing places upgrade with zero data loss and all
//! `/v1/threads` + `message_search.rs` readers work unchanged.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS state_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT OR IGNORE INTO state_meta (key, value) VALUES ('schema_version', '1');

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

CREATE INDEX IF NOT EXISTS idx_messages_session_id ON messages(session_id, id);
CREATE INDEX IF NOT EXISTS idx_sessions_started_at ON sessions(started_at DESC);
"#;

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
    pub display_kind: Option<String>,
    pub message_uid: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StateDb {
    path: PathBuf,
}

impl StateDb {
    pub fn open(profile_dir: &Path) -> rusqlite::Result<Self> {
        let _ = std::fs::create_dir_all(profile_dir);
        let path = profile_dir.join("state.db");
        let db = Self { path };
        let conn = db.conn()?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn conn(&self) -> rusqlite::Result<Connection> {
        let conn = Connection::open(&self.path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        Ok(conn)
    }

    /// Creates a new API session (`POST /api/sessions`). Never hijacks `"Bot Chat"` (patch 0021).
    /// Enforces unique non-empty titles among non-archived sessions to match Hermes' contract (`create_numbered_session`).
    pub fn create_session(&self, title: &str, profile_name: &str, model: Option<&str>) -> Result<String, String> {
        let conn = self.conn().map_err(|e| e.to_string())?;
        let trimmed = title.trim();
        if !trimmed.is_empty() && trimmed != crate::threads::LEGACY_MAIN_TITLE {
            let exists: Option<String> = conn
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
        conn.execute(
            "INSERT INTO sessions (id, source, created_source, title, title_source, model, profile_name, started_at, last_activity_at)
             VALUES (?1, 'api_server', 'api_server', ?2, ?3, ?4, ?5, ?6, ?6)",
            params![
                id,
                if trimmed.is_empty() { None } else { Some(trimmed) },
                if trimmed.is_empty() { None } else { Some("api") },
                model,
                profile_name,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    }

    pub fn ensure_session(&self, session_id: &str, profile_name: &str, model: Option<&str>) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        let now = now_unix();
        conn.execute(
            "INSERT OR IGNORE INTO sessions (id, source, created_source, profile_name, model, started_at, last_activity_at)
             VALUES (?1, 'api_server', 'api_server', ?2, ?3, ?4, ?4)",
            params![session_id, profile_name, model, now],
        )?;
        Ok(())
    }

    pub fn get_session(&self, session_id: &str) -> rusqlite::Result<Option<Map<String, Value>>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT id, title, source, parent_session_id, started_at, ended_at, hidden, archived,
                    message_count, tool_call_count, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, model, end_reason, last_activity_at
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
        let conn = self.conn()?;
        let mut sql = String::from(
            "SELECT id, title, source, parent_session_id, started_at, ended_at, hidden, archived,
                    message_count, tool_call_count, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, model, end_reason, last_activity_at
             FROM sessions WHERE archived = 0",
        );
        if !include_children {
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
        if let Some(v) = row.get::<_, Option<String>>(16)? {
            m.insert("end_reason".into(), json!(v));
        }
        if let Some(v) = row.get::<_, Option<f64>>(17)? {
            m.insert("last_activity_at".into(), json!(v));
        }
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

    /// Sets an LLM-generated conversation title (`title_source = 'llm'`), leaving user-renamed titles untouched.
    pub fn set_llm_title(&self, session_id: &str, title: &str) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE sessions SET title = ?1, title_source = 'llm'
             WHERE id = ?2 AND COALESCE(title_source, '') NOT IN ('user', 'llm')",
            params![title.trim(), session_id],
        )?;
        Ok(())
    }

    /// Atomically deletes a session and its child sessions inside a single SQLite transaction, cleaning up any
    /// Hermes v0.23.6 runtime ledger tables first so `sessions_runtime_ledger_delete_guard` never leaves partial
    /// half-deleted sessions (Claude Finding #11).
    pub fn delete_session(&self, session_id: &str) -> rusqlite::Result<()> {
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;

        // Gather target session plus any descendant sub-agent sessions (`parent_session_id`).
        let mut to_delete = vec![session_id.to_string()];
        let mut idx = 0;
        while idx < to_delete.len() {
            let parent = to_delete[idx].clone();
            idx += 1;
            let mut stmt = tx.prepare("SELECT id FROM sessions WHERE parent_session_id = ?1")?;
            let kids: Vec<String> = stmt
                .query_map(params![parent], |r| r.get(0))?
                .filter_map(Result::ok)
                .collect();
            for k in kids {
                if !to_delete.contains(&k) {
                    to_delete.push(k);
                }
            }
        }

        // Delete bottom-up (children before parent) so foreign keys stay satisfied.
        to_delete.reverse();

        // Check for Hermes v0.23.6 runtime ledger / auxiliary tables that may have FK or delete-guard triggers.
        let aux_tables = [
            "session_runtime_events",
            "runtime_ledger",
            "session_leases",
            "runtime_runs",
            "session_artifacts",
        ];
        let mut existing_aux = Vec::new();
        for tbl in aux_tables {
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
                    params![tbl],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if exists {
                existing_aux.push(tbl);
            }
        }

        for sid in &to_delete {
            for tbl in &existing_aux {
                let sql = format!("DELETE FROM {tbl} WHERE session_id = ?1");
                let _ = tx.execute(&sql, params![sid]);
            }
            tx.execute("DELETE FROM messages WHERE session_id = ?1", params![sid])?;
            tx.execute("DELETE FROM sessions WHERE id = ?1", params![sid])?;
        }
        tx.commit()?;
        Ok(())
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
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        let now = now_unix();
        let uid = format!("msg_{}", uuid::Uuid::new_v4().simple());
        let tc_json = tool_calls.map(|v| serde_json::to_string(v).unwrap_or_default());
        let next_order: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(display_order), 0) + 1 FROM messages WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        tx.execute(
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
        let row_id = tx.last_insert_rowid();
        let tc_inc: i64 = if role == "tool" { 1 } else { 0 };
        tx.execute(
            "UPDATE sessions
             SET message_count = COALESCE(message_count, 0) + 1,
                 tool_call_count = COALESCE(tool_call_count, 0) + ?2,
                 last_activity_at = ?3,
                 ended_at = ?3,
                 transcript_revision = transcript_revision + 1
             WHERE id = ?1",
            params![session_id, tc_inc, now],
        )?;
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
        let tx = conn.unchecked_transaction()?;
        let marked = tx.execute(
            "UPDATE messages SET compacted = 1 WHERE session_id = ?1 AND active = 1 AND compacted = 0 AND id < ?2",
            params![session_id, keep_from_id],
        )?;
        if marked > 0 {
            let now = now_unix();
            let uid = format!("msg_{}", uuid::Uuid::new_v4().simple());
            // Insert summary right before the kept window (`display_order = 0` or earliest kept - 1).
            let min_order: i64 = tx
                .query_row(
                    "SELECT COALESCE(MIN(display_order), 1) - 1 FROM messages WHERE session_id = ?1 AND id >= ?2",
                    params![session_id, keep_from_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            tx.execute(
                "INSERT INTO messages (session_id, role, content, api_content, timestamp, _compressed_summary, active, compacted, display_order, message_uid)
                 VALUES (?1, 'user', ?2, ?2, ?3, 1, 1, 0, ?4, ?5)",
                params![session_id, summary_text, now, min_order, uid],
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
        let conn = self.conn()?;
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
                now_unix()
            ],
        )?;
        Ok(())
    }

    pub fn load_active_messages(&self, session_id: &str) -> rusqlite::Result<Vec<StoredMessage>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, role, content, api_content, tool_call_id, tool_calls, tool_name,
                    timestamp, finish_reason, reasoning, active, compacted, display_kind, message_uid
             FROM messages
             WHERE session_id = ?1 AND active = 1 AND compacted = 0
             ORDER BY COALESCE(display_order, id) ASC, id ASC",
        )?;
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
        let conn = self.conn()?;
        let filter = if include_compacted { "" } else { "AND compacted = 0" };
        let sql = format!(
            "SELECT id, session_id, role, content, api_content, tool_call_id, tool_calls, tool_name,
                    timestamp, finish_reason, reasoning, active, compacted, display_kind, message_uid
             FROM messages
             WHERE session_id = ?1 {filter}
             ORDER BY COALESCE(display_order, id) ASC, id ASC
             LIMIT ?2 OFFSET ?3"
        );
        let mut stmt = conn.prepare(&sql)?;
        let msgs = stmt
            .query_map(params![session_id, limit.min(500) as i64, offset as i64], Self::row_to_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(msgs
            .into_iter()
            .map(|m| {
                let mut obj = Map::new();
                obj.insert("id".into(), json!(m.id));
                obj.insert("session_id".into(), json!(m.session_id));
                obj.insert("role".into(), json!(m.role));
                obj.insert("content".into(), json!(m.content.unwrap_or_default()));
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
        })
    }

    /// Searches past messages across sessions (built-in `session_search` tool).
    pub fn search_messages(&self, query: &str, exclude_session: Option<&str>, limit: usize) -> rusqlite::Result<Vec<Value>> {
        let conn = self.conn()?;
        let pattern = format!("%{}%", query.trim());
        let mut stmt = conn.prepare(
            "SELECT m.session_id, COALESCE(s.title, ''), m.role, m.content, m.timestamp
             FROM messages m
             LEFT JOIN sessions s ON s.id = m.session_id
             WHERE m.role IN ('user', 'assistant')
               AND m.content LIKE ?1
               AND (?2 IS NULL OR m.session_id != ?2)
               AND COALESCE(s.archived, 0) = 0
             ORDER BY m.timestamp DESC
             LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![pattern, exclude_session, limit.clamp(1, 50) as i64], |r| {
                let content = strip_bip_now_prefix(&r.get::<_, Option<String>>(3)?.unwrap_or_default());
                let preview: String = content.chars().take(360).collect();
                Ok(json!({
                    "session_id": r.get::<_, String>(0)?,
                    "title": r.get::<_, String>(1)?,
                    "role": r.get::<_, String>(2)?,
                    "excerpt": preview,
                    "timestamp": r.get::<_, f64>(4)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Returns whether a session still needs an automatic LLM-generated title (Claude Re-measurement #8).
    /// Sessions created by `threads/send.rs` carry a temporary placeholder title with `title_source = 'api'`
    /// (or empty title), so they MUST still trigger `generate_title()` once until `title_source` is `'llm'` or `'user'`.
    pub fn needs_llm_title(&self, session_id: &str) -> bool {
        let Ok(conn) = self.conn() else { return false };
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
                t.is_empty() || src_s == "api" || src_s.is_empty()
            }
            None => false,
        }
    }

    /// Returns whether a session already has a persisted title.
    pub fn has_title(&self, session_id: &str) -> bool {
        !self.needs_llm_title(session_id)
    }
}
