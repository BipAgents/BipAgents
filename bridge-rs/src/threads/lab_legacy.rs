//! A legacy response is built from the sources, never from a sync checkpoint.
//! Keep the observation local to this request, including while reading a photo.
use super::{lab, lab_clock, text, Thread, Threads};
use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::web::{ApiResult, HttpError};
use std::sync::Arc;

const CHECK_OWNER: &str =
    "SELECT COALESCE((SELECT tick FROM lab_agent_clock WHERE agent=?1),0) AS tick,
            (SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0) AS generation
     FROM threads WHERE id=?2 AND agent=?1 AND kind='main' AND hidden=0";

// Even an unqualified id or an old task alias must resolve to the same
// private conversation on a retry. Never fall through to a different route.
#[derive(Default)]
pub(super) struct Target(Option<(String, String)>);

impl Target {
    pub fn check(&mut self, read: Option<&LegacyRead>) -> ApiResult<()> {
        self.bind(read.map(|r| (r.thread.agent.as_str(), r.thread.id.as_str())))
    }

    fn bind(&mut self, resolved: Option<(&str, &str)>) -> ApiResult<()> {
        if let Some((agent, id)) = &self.0 {
            if resolved != Some((agent.as_str(), id.as_str())) {
                return Err(HttpError::not_found());
            }
        } else if let Some((agent, id)) = resolved {
            self.0 = Some((agent.to_owned(), id.to_owned()));
        }
        Ok(())
    }
}

pub(super) struct LegacyRead {
    config: Arc<Config>,
    thread: Thread,
    before: Option<lab_clock::Stamp>,
}

impl LegacyRead {
    pub async fn begin(state: &AppState, threads: &Threads, agent: &AgentConfig, thread: &Thread) -> Option<Self> {
        if !lab::scope(state, agent, thread) {
            return None;
        }
        let config = state.config();
        let before = lab_clock::fresh(threads, agent).await.ok();
        Some(Self { config, thread: thread.clone(), before })
    }

    // The old apps take their write state from the *last* read. Preserve
    // fail-closed behavior even if inspecting the history schema itself fails.
    pub async fn page(self, state: &AppState, threads: &Threads, agent: &AgentConfig) -> ApiResult<bool> {
        match lab_clock::read(threads, agent).await {
            Ok(after) => self.finish(state, threads, agent, Some(after)).await,
            Err(_) => {
                // A proof error must not mask a concurrent change or enable writes.
                let after = lab_clock::fresh(threads, agent).await.ok();
                self.finish(state, threads, agent, after).await?;
                Ok(true)
            }
        }
    }

    pub async fn attachment(self, state: &AppState, threads: &Threads, agent: &AgentConfig) -> ApiResult<()> {
        let after = lab_clock::fresh(threads, agent).await.ok();
        self.finish(state, threads, agent, after).await.map(|_| ())
    }

    async fn finish(
        self,
        state: &AppState,
        threads: &Threads,
        agent: &AgentConfig,
        after: Option<lab_clock::Stamp>,
    ) -> ApiResult<bool> {
        // The bridge and profile are independent. Recheck ownership and
        // close the gap for a detach or a pause during the profile read.
        match (&self.before, &after) {
            (Some(before), Some(now)) => {
                if !before.same_sources(now) {
                    return Err(lab::changed());
                }
                let params = vec![text(&agent.name), text(&self.thread.id)];
                let rows = threads.store.run(CHECK_OWNER, params).await?;
                let row = rows.first().ok_or_else(HttpError::not_found)?;
                if row["tick"].as_i64() != Some(now.bridge_tick())
                    || now.active().is_some_and(|g| row["generation"].as_i64() != Some(g))
                {
                    return Err(lab::changed());
                }
            }
            (None, None) => {
                // Unavailable clocks have always allowed an ordinary, read-only
                // page. Refuse a missing or reassigned thread even in that case.
                if threads.get(&self.thread.id).await?.as_ref() != Some(&self.thread) {
                    return Err(HttpError::not_found());
                }
            }
            _ => return Err(lab::changed()),
        }
        let config = state.config();
        if !Arc::ptr_eq(&self.config, &config)
            || config.agent(Some(&agent.name)) != Some(agent)
            || !lab::scope(state, agent, &self.thread)
        {
            return Err(HttpError::not_found());
        }
        Ok(after.as_ref().and_then(lab_clock::Stamp::active).is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, OptionalExtension};

    #[test]
    fn a_retry_cannot_change_owner_thread_or_leave_the_private_scope() {
        let mut target = Target::default();
        assert!(target.bind(Some(("vie", "t"))).is_ok());
        assert!(target.bind(Some(("vie", "t"))).is_ok());
        assert!(target.bind(Some(("other", "t"))).is_err());
        assert!(target.bind(Some(("vie", "u"))).is_err());
        assert!(target.bind(None).is_err());
    }

    #[test]
    fn final_owner_check_sees_late_files_and_maintenance_only_in_scope() -> rusqlite::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(crate::store::SCHEMA)?;
        db.execute_batch(include_str!("lab.sql"))?;
        db.execute_batch(include_str!("lab_dispatch.sql"))?;
        lab_clock::bridge(&db)?;
        db.execute_batch(
            "INSERT INTO lab_migration VALUES(1,'active',7,0);
             INSERT INTO threads(id,agent,kind,created_at,updated_at)
             VALUES('t','vie','main','a','a'),('u','other','main','a','a');",
        )?;
        let read = |agent: &str| {
            db.query_row(CHECK_OWNER, [agent, "t"], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?)))
                .optional()
        };
        assert_eq!(read("other")?, None);
        let before = read("vie")?;
        assert_eq!(before, Some((1, Some(7))));
        db.execute_batch("INSERT INTO thread_files VALUES('other','m','u','[]','a');")?;
        assert_eq!(read("vie")?, before);
        db.execute_batch("INSERT INTO thread_files VALUES('vie','m','t','[]','a');")?;
        assert_eq!(read("vie")?, Some((2, Some(7))));
        db.execute_batch("DELETE FROM thread_files WHERE agent='vie';")?;
        assert_eq!(read("vie")?, Some((3, Some(7))));
        db.execute_batch("UPDATE lab_migration SET phase='maintenance';")?;
        assert_eq!(read("vie")?, Some((4, None)));
        db.execute_batch("UPDATE threads SET hidden=1 WHERE id='t';")?;
        assert_eq!(read("vie")?, None);
        Ok(())
    }
}
