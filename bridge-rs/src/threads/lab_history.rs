//! A positive proof of append-only writes, independent of the visible window.
//! Every write costs one tick. A write that by its nature only adds at the end of
//! the conversation says so in the same transaction (`appends` here, `tail` in the
//! bridge: lab_clock.rs). The ticks nobody explained are the older history's: any
//! number of turns leaves them alone, one other write, even undone, moves them.
use super::lab_clock::{same, trigger};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

/// What makes timeline.rs `segment_items` or `quiet` go back over earlier lines. Any other note of
/// the bridge's in a message (the clock, the spoken summary, a quote…) concerns that message alone.
const BACK: [&str; 4] = [crate::msg_queue::CARRIED_OPEN, crate::turn_restart::NOTE_OPEN, "[bipagents:", "[SILENT]"];

/// What `insert_message` and `add_usage_for_model` count in the session, never drawn.
const COUNTERS: [&str; 11] = [
    "message_count", "tool_call_count", "transcript_revision", "last_activity_at", "ended_at", "api_call_count",
    "input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "reasoning_tokens",
];

pub(super) fn install(db: &Connection) -> rusqlite::Result<()> {
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('lab_clock') WHERE name='appends')", [], |r| {
        r.get::<_, bool>(0)
    })? {
        // Older Hermes schemas may lack identity/order. Keep their ordinary clocks.
        if !super::source::missing_columns(db)?.is_empty() {
            return Ok(());
        }
        db.execute_batch(include_str!("lab_history.sql"))?;
    }
    let ahead = BACK.map(|note| format!("instr(NEW.content,'{note}')=0")).join(" AND ");
    trigger(db, "lab_history_insert", &include_str!("lab_insert.sql").replace("{ahead}", &ahead))?;
    let counted = format!(
        "CREATE TRIGGER lab_history_count AFTER UPDATE ON sessions
         WHEN NEW.message_count>=OLD.message_count AND {}
         BEGIN
           UPDATE lab_clock SET appends=appends+1 WHERE singleton=1 AND tail_session=NEW.id;
         END",
        same(db, "sessions", &COUNTERS)?
    );
    trigger(db, "lab_history_count", &counted)?;
    db.execute_batch("DROP TRIGGER IF EXISTS lab_history_native;")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Proof {
    pub(super) scope: String,
    schemas: (i64, i64),
    /// The ticks nobody explained, in the bridge and in the profile.
    unexplained: (i64, i64),
    /// Where the explained rows went. Only the visible tip's are at the end.
    pub(super) session: Option<String>,
}

// A schema change breaks continuity even if an observer was removed and
// restored between two reads. While one is absent, decline compact hits too.
pub(super) fn bridge_schema(db: &Connection, tables: &[&str]) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT CASE WHEN count(*)=? THEN (SELECT schema_version FROM pragma_schema_version) ELSE -1 END
         FROM sqlite_master WHERE type='trigger' AND (name GLOB 'lab_owner_tick_*' OR name='lab_phase_tick')",
        [3 * tables.len() as i64 + 1],
        |r| r.get(0),
    )
}

pub(super) fn read(
    db: &Connection,
    path: &Path,
    account: &str,
    owner: &crate::config::AgentConfig,
    config: &crate::config::Config,
    (bridge_schema, bridge): (i64, i64),
    tick: i64,
) -> anyhow::Result<Option<Proof>> {
    // A second unique key could make REPLACE silently delete an unrelated row.
    if tick < 0
        || bridge_schema < 0
        || !db.query_row(
            "SELECT count(*)=9 AND NOT EXISTS(SELECT 1 FROM pragma_index_list('messages') WHERE \"unique\")
         FROM sqlite_master WHERE type='trigger' AND name IN (
         'lab_tick_messages_INSERT','lab_tick_messages_UPDATE','lab_tick_messages_DELETE',
         'lab_tick_sessions_INSERT','lab_tick_sessions_UPDATE','lab_tick_sessions_DELETE',
         'lab_history_insert','lab_history_count','lab_history_move')",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(None);
    }
    let schema: i64 = db.query_row("PRAGMA schema_version", [], |r| r.get(0))?;
    let meta = path.metadata()?;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let file = meta.created()?;
    // Bound to the owner's grants, not which phone asked or its last-seen time.
    // Only the digest enters the checkpoint.
    let devices: Vec<_> =
        crate::device_keys::of(config).listed(None).into_iter().filter_map(|mut d| d.remove("id")).collect();
    let scope =
        hex::encode(Sha256::digest(serde_json::to_vec(&(account, &config.bridge_key, devices, owner, path, file))?));
    Ok(Some(db.query_row("SELECT tick-appends,tail_session FROM lab_clock WHERE singleton=1", [], |r| {
        Ok(Proof {
            scope,
            schemas: (bridge_schema, schema),
            unexplained: (bridge, r.get(0)?),
            session: r.get(1)?,
        })
    })?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place from before: its triggers are replaced once, its counters kept.
    #[test]
    fn an_installed_clock_takes_the_new_rule_once() -> rusqlite::Result<()> {
        let home = tempfile::tempdir().unwrap();
        drop(crate::agent_runtime::state_db::StateDb::open(home.path())?);
        let db = Connection::open(home.path().join("state.db"))?;
        super::super::lab_clock::register_profile(&db)?;
        db.execute_batch(
            "DROP TRIGGER lab_history_insert; DROP TRIGGER lab_history_count;
             CREATE TRIGGER lab_history_insert AFTER INSERT ON messages BEGIN SELECT RAISE(ABORT,'1.3.1'); END;
             CREATE TRIGGER lab_history_count AFTER UPDATE ON sessions BEGIN SELECT RAISE(ABORT,'1.3.1'); END;
             CREATE TRIGGER lab_history_native AFTER UPDATE ON sessions BEGIN SELECT RAISE(ABORT,'1.3.1'); END;
             ALTER TABLE sessions ADD COLUMN later TEXT;
             UPDATE lab_clock SET tick=40,appends=30;",
        )?;
        super::super::lab_clock::register_profile(&db)?;
        let schema = |db: &Connection| db.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0));
        let installed = schema(&db)?;
        super::super::lab_clock::register_profile(&db)?;
        assert_eq!(schema(&db)?, installed);
        let unexplained = || db.query_row("SELECT tick-appends FROM lab_clock", [], |r| r.get::<_, i64>(0));
        let say = |n: i64, content: &str| {
            db.execute(
                "INSERT INTO messages(session_id,role,content,timestamp,active,compacted,message_uid)
                 VALUES('s','user',?,?,1,0,'msg_'||?)",
                rusqlite::params![content, n, n],
            )
        };
        db.execute("INSERT INTO sessions(id,source,started_at,message_count) VALUES('s','api',1,0)", [])?;
        assert_eq!(unexplained()?, 11);
        // notes about that message alone, whatever their number
        say(1, "<!--bip:now lundi-->\n<!--bip:one\nlong-->\n<!--bip:two-->\nBonjour")?;
        db.execute("UPDATE sessions SET message_count=1,ended_at=2", [])?;
        assert_eq!(unexplained()?, 11);
        // a column nobody described, then the words that go back over earlier lines
        db.execute("UPDATE sessions SET message_count=2,later='x'", [])?;
        for (n, back) in BACK.iter().enumerate() {
            say(n as i64 + 2, &format!("<!--bip:now lundi-->\n{back}"))?;
            assert_eq!(unexplained()?, 13 + n as i64, "{back}");
        }
        Ok(())
    }
}
