//! A positive proof of append-only writes, independent of the visible window.
//! Every write costs one tick. A native turn must also account for each
//! bridge write and match the actual user and reply at the window boundary.
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

fn install_base(db: &Connection) -> rusqlite::Result<()> {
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

pub(super) fn install(db: &Connection) -> rusqlite::Result<()> {
    install_base(db)?;
    let (base, native, installed) = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('lab_clock') WHERE name='appends'),
                EXISTS(SELECT 1 FROM pragma_table_info('lab_clock') WHERE name='native'),
                EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='lab_history_native')",
        [],
        |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?, r.get::<_, bool>(2)?)),
    )?;
    if !base || installed {
        return Ok(());
    }
    if !native {
        // Upgrade in the install transaction without resetting high_id or the old counters.
        let (_, upgrade) = include_str!("lab_history.sql")
            .split_once("-- Native text turns")
            .ok_or(rusqlite::Error::InvalidQuery)?;
        db.execute_batch(upgrade)?;
    }
    let columns = "'message_count','transcript_revision','last_activity_at','ended_at','api_call_count',
                   'input_tokens','output_tokens','cache_read_tokens','cache_write_tokens','reasoning_tokens'";
    let same: Option<String> = db.query_row(
        &format!(
            r#"SELECT CASE WHEN sum(name IN ({columns}))=10 THEN
               group_concat(printf('OLD."%w" IS NEW."%w"',name,name),' AND ') FILTER (WHERE name NOT IN ({columns}))
               END FROM pragma_table_info('sessions')"#
        ),
        [],
        |r| r.get(0),
    )?;
    if let Some(same) = same {
        db.execute_batch(&include_str!("lab_native.sql").replace("{same}", &same))?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Proof {
    pub(super) scope: String,
    observer: (i64, i64, i64),
    appends: i64,
    counts: i64,
    native: i64,
    usages: i64,
    tick: i64,
    session: Option<String>,
}

// A schema change breaks continuity even if an observer was removed and
// restored between two reads. While one is absent, decline compact hits too.
pub(super) fn bridge_schema(db: &Connection, tables: &[&str]) -> rusqlite::Result<i64> {
    if !db.query_row(
        "SELECT count(*)=3 FROM sqlite_master WHERE type='trigger'
         AND name IN ('lab_turn_bump','lab_turn_reply','lab_turn_push')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(-1);
    }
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
    // A profile may still be on the previous clock until its first native open.
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='lab_history_native')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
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
    Ok(Some(db.query_row(
        "SELECT appends,counts,tail_session,native,usages FROM lab_clock WHERE singleton=1",
        [],
        |r| {
            Ok(Proof {
                scope,
                observer,
                appends: r.get(0)?,
                counts: r.get(1)?,
                session: r.get(2)?,
                native: r.get(3)?,
                usages: r.get(4)?,
                tick,
            })
        },
    )?))
}

#[derive(Clone, Copy)]
pub(super) enum NativeStep {
    Question,
    Reply,
    Complete,
}

impl Proof {
    // Subtract only observed, committed writes. No amount of innocent traffic
    // cancels even one uncredited mutation, including a change undone before GET.
    pub(super) fn appended(&self, old: &Self, tip: &Value) -> Option<usize> {
        let n = self.appends.checked_sub(old.appends)?;
        let counts = self.counts.checked_sub(old.counts)?;
        (self.scope == old.scope
            && self.observer == old.observer
            && self.native == old.native
            && self.usages == old.usages
            && self.session.is_some()
            && self.session.as_deref() == tip.as_str()
            && n > 0
            && counts >= 0
            && counts <= n
            && self.tick.checked_sub(old.tick)? == n.checked_add(counts)?)
        .then_some(usize::try_from(n).ok()?)
    }

    // Each native row costs exactly its insert and session update. Only the
    // reply accounts for usage. A write undone between reads still costs ticks.
    pub(super) fn native_step(&self, old: &Self, tip: &Value, step: NativeStep) -> bool {
        let (rows, usage) = match step {
            NativeStep::Question => (1, 0),
            NativeStep::Reply => (1, 1),
            NativeStep::Complete => (2, 1),
        };
        self.scope == old.scope
            && self.observer.0 == old.observer.0
            && self.observer.2 == old.observer.2
            && self.session.is_some()
            && self.session.as_deref() == tip.as_str()
            && (!matches!(step, NativeStep::Reply) || self.session == old.session)
            && self.appends.checked_sub(old.appends) == Some(rows)
            && self.counts == old.counts
            && self.native.checked_sub(old.native) == Some(rows)
            && self.usages.checked_sub(old.usages) == Some(usage)
            && self.tick.checked_sub(old.tick) == Some(2 * rows + usage)
    }

    pub(super) fn bridge_tick(&self) -> i64 {
        self.observer.1
    }
}
