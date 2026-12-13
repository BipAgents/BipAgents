//! Admission for the account's automations, independent of which delivery
//! protocol a particular turn uses. Never cache a positive result across ticks.
use super::{enabled, locked, writable, writable_profile};
use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::store::Store;
use crate::web::{ApiResult, HttpError};

pub(crate) async fn ready(store: &Store) -> ApiResult<()> {
    if enabled() {
        writable(store).await?;
    }
    Ok(())
}

// Only after the link has been authorized. Decide from the same marker read as
// admission: a generic 423 can also mean checking, a bad marker or a DB error.
pub(crate) async fn ready_for_link(store: &Store) -> ApiResult<()> {
    if !enabled() {
        return Ok(());
    }
    let rows = store
        .run(
            "SELECT phase FROM lab_migration WHERE singleton=1 AND typeof(generation)='integer' AND generation>=0 \
             AND phase IN ('active','maintenance')",
            vec![],
        )
        .await
        .map_err(|_| locked())?;
    match rows.first().and_then(|row| row["phase"].as_str()) {
        Some("active") => Ok(()),
        Some("maintenance") => Err(
            HttpError::new(423, "Temporary maintenance. This event was not queued. Please retry later.")
                .with_header("retry-after", "60"),
        ),
        _ => Err(locked()),
    }
}

// IMAP and archive workers have only a Config. Do not initialize a missing
// database or assume that a missing marker means a fresh installation.
pub(crate) fn open(config: &Config) -> bool {
    if !enabled() {
        return true;
    }
    use rusqlite::{Connection, OpenFlags};
    Connection::open_with_flags(&config.outbox.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|db| {
            db.query_row(
                "SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0",
                [],
                |row| row.get::<_, i64>(0),
            )
        })
        .is_ok()
}

pub(crate) async fn check(state: &AppState, agent: &AgentConfig) -> ApiResult<()> {
    ready(&state.store).await?;
    if enabled() && state.hermes.is_rust_agent(agent) {
        writable_profile(state, agent).await?;
    }
    Ok(())
}

// Claim the right to start before consuming a file-backed occurrence. A
// concurrent freeze wins if it commits first. Even a model-free effect must
// close the rollback window. No SQLite lock is held during the work.
pub(crate) async fn admit(state: &AppState, agent: &AgentConfig) -> ApiResult<()> {
    if !enabled() {
        return Ok(());
    }
    let generation = writable(&state.store).await?;
    if state.hermes.is_rust_agent(agent) && writable_profile(state, agent).await? != generation {
        return Err(locked());
    }
    let affected = state
        .store
        .run_count(
            "UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND phase='active' AND generation=?",
            vec![generation.into()],
        )
        .await
        .map_err(|_| locked())?;
    if affected != 1 {
        return Err(locked());
    }
    Ok(())
}

// Only for an already admitted turn that has a result in memory or that
// had to wait for an idle thread. Never queue a new manual request here.
pub(crate) async fn after_pause(store: &Store) -> bool {
    if !enabled() {
        return true;
    }
    let mut observed = None;
    loop {
        let Ok(rows) =
            store.run("SELECT phase,generation FROM lab_migration WHERE singleton=1 AND generation>=0", vec![]).await
        else {
            return false;
        };
        let Some(row) = rows.first() else { return false };
        let Some(generation) = row["generation"].as_i64() else { return false };
        if observed.replace(generation).is_some_and(|old| old != generation) {
            return false;
        }
        match row["phase"].as_str() {
            Some("active") => return true,
            Some("checking" | "maintenance") => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires BIPAGENTS_LAB_REFONTE=1 in a separate process"]
    async fn pause_is_local_and_invalid_markers_fail_closed() {
        assert!(enabled());
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::with_key("test");
        cfg.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        assert!(!open(&cfg));
        assert!(!std::path::Path::new(&cfg.outbox.db_path).exists());
        let here = Store::open(&cfg.outbox.db_path).unwrap();
        let other = Store::open(":memory:").unwrap();
        assert!(open(&cfg));
        ready_for_link(&here).await.unwrap();
        for (change, retry) in [
            ("phase='checking'", false),
            ("phase='maintenance'", true),
            ("phase='unknown'", false),
            ("phase=CAST('active' AS BLOB)", false),
            ("phase=CAST('maintenance' AS BLOB)", false),
            ("phase='active',generation=-1", false),
            ("phase='maintenance',generation=-1", false),
            ("phase='maintenance',generation=0.5", false),
        ] {
            here.run(&format!("UPDATE lab_migration SET {change}"), vec![]).await.unwrap();
            let ordinary = ready(&here).await.unwrap_err();
            assert_eq!(ordinary.status.as_u16(), 423);
            assert!(ordinary.headers.is_empty());
            let link = ready_for_link(&here).await.unwrap_err();
            assert_eq!(link.status.as_u16(), 423);
            if retry {
                assert!(link.headers.iter().any(|(n, v)| n == "retry-after" && v == "60"));
            } else {
                assert!(link.headers.is_empty());
                assert_eq!(link.detail, ordinary.detail);
            }
            assert!(!open(&cfg));
            assert_eq!(writable(&other).await.unwrap(), 0);
        }
        here.run("UPDATE lab_migration SET phase='checking',generation=7", vec![]).await.unwrap();
        let resume = async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            here.run("UPDATE lab_migration SET phase='active',generation=8", vec![]).await.unwrap();
        };
        let (continued, ()) = tokio::join!(after_pause(&here), resume);
        assert!(!continued);
        assert!(open(&cfg));
        assert!(after_pause(&here).await);
        here.run("DELETE FROM lab_migration", vec![]).await.unwrap();
        assert!(!open(&cfg));
        assert!(!after_pause(&here).await);
        assert_eq!(ready(&here).await.unwrap_err().status.as_u16(), 423);
        assert!(ready_for_link(&here).await.unwrap_err().headers.is_empty());
        here.close();
        assert!(ready(&here).await.is_err());
        assert!(ready_for_link(&here).await.unwrap_err().headers.is_empty());
    }
}
