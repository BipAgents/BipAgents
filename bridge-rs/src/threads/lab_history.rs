//! A positive proof of append-only writes, independent of the visible window.
//! Every profile write already costs one tick. Only two kinds can earn it back.
//! No credit for bridge writes (including late files and ownership changes).
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) fn install(db: &Connection) -> rusqlite::Result<()> {
    if db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('lab_clock') WHERE name='appends')", [], |r| {
        r.get::<_, bool>(0)
    })? {
        return Ok(());
    }
    // Older Hermes schemas may lack identity/order. Keep their ordinary clocks.
    if !super::source::missing_columns(db)?.is_empty() {
        return Ok(());
    }
    db.execute_batch(include_str!("lab_history.sql"))?;
    // Accept a pure count increment only. Include extensions to the Hermes schema.
    let same: String = db.query_row(
        r#"SELECT group_concat(printf('OLD."%w" IS NEW."%w"',name,name),' AND ')
           FROM pragma_table_info('sessions') WHERE name<>'message_count'"#,
        [],
        |row| row.get(0),
    )?;
    db.execute_batch(&format!(
        "CREATE TRIGGER lab_history_count AFTER UPDATE OF message_count ON sessions
         WHEN NEW.message_count=OLD.message_count+1 AND NEW.rowid=OLD.rowid AND {same}
         BEGIN
           UPDATE lab_clock SET counts=counts+1 WHERE singleton=1 AND tail_session=NEW.id;
         END;"
    ))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Proof {
    pub(super) scope: String,
    observer: (i64, i64, i64),
    appends: i64,
    counts: i64,
    tick: i64,
    session: Option<String>,
}

// A schema change breaks continuity even if an observer was removed and
// restored between two reads. While one is absent, decline compact hits too.
pub(super) fn bridge_schema(db: &Connection, tables: &[&str]) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT CASE WHEN count(*)=? THEN (SELECT schema_version FROM pragma_schema_version) ELSE -1 END
         FROM sqlite_master WHERE type='trigger' AND (name GLOB 'lab_owner_tick_*' OR name='lab_phase_tick')",
        [3 * tables.len() + 1],
        |r| r.get(0),
    )
}

pub(super) fn read(
    db: &Connection,
    path: &Path,
    account: &str,
    owner: &crate::config::AgentConfig,
    config: &crate::config::Config,
    bridge: (i64, i64),
    tick: i64,
) -> anyhow::Result<Option<Proof>> {
    // A second unique key could make REPLACE silently delete an unrelated row.
    if tick < 0
        || bridge.0 < 0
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
    let observer = (bridge.0, bridge.1, schema);
    Ok(Some(db.query_row("SELECT appends,counts,tail_session FROM lab_clock WHERE singleton=1", [], |r| {
        Ok(Proof { scope, observer, appends: r.get(0)?, counts: r.get(1)?, session: r.get(2)?, tick })
    })?))
}

impl Proof {
    // Subtract only observed, committed writes. No amount of innocent traffic
    // cancels even one uncredited mutation, including a change undone before GET.
    pub(super) fn appended(&self, old: &Self, tip: &Value) -> Option<usize> {
        let n = self.appends.checked_sub(old.appends)?;
        let counts = self.counts.checked_sub(old.counts)?;
        (self.scope == old.scope
            && self.observer == old.observer
            && self.session.is_some()
            && self.session.as_deref() == tip.as_str()
            && n > 0
            && counts >= 0
            && counts <= n
            && self.tick.checked_sub(old.tick)? == n.checked_add(counts)?)
        .then_some(usize::try_from(n).ok()?)
    }
}
