// Only a complete inventory of the original profile can settle a claimed
// transfer. Never replay a DELETE or catch up deadlines Hermes may have run.
use super::*;

pub(super) fn owns_route(config: &Config, agent: &AgentConfig) -> bool {
    config.agent(Some(&agent.name)) == Some(agent)
        && !config.agents.values().any(|other| other.name != agent.name && other.hermes_url == agent.hermes_url)
        && migrates_jobs(config)
}

// source_stamp includes the job. Bind it to the profile separately so we can
// check the destination of a notice even when the row has disappeared.
pub(super) fn scope(agent: &AgentConfig, id: &str, source: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let identity = (&agent.name, &agent.hermes_url, &agent.hermes_home, &agent.space, &agent.hermes_key, id, source);
    Some(hex::encode(Sha256::digest(serde_json::to_vec(&identity).ok()?)))
}

fn bound(t: &HermesTransfer, agent: &AgentConfig) -> bool {
    t.routine.agent == agent.name && t.scope.is_some() && t.scope == scope(agent, &t.routine.id, &t.source)
}

// Best effort, after an explicit positive receipt and failed confirmation.
// A crash or failed save leaves the more conservative "outcome unknown".
// This evidence is advisory only, never permission to promote or retry.
pub(super) fn note_receipt(config: &Config, claimed: &HermesTransfer) -> io::Result<bool> {
    let Some(agent) = config.agent(Some(&claimed.routine.agent)) else { return Ok(false) };
    if !claimed.deleting || !bound(claimed, agent) || !owns_route(config, agent) {
        return Ok(false);
    }
    change(config, |book| {
        if !transfer_available(book, &claimed.routine) {
            return false;
        }
        let Some(t) = book.transfers.iter_mut().find(|t| **t == *claimed) else { return false };
        t.acknowledged = true;
        true
    })
}

pub(super) fn reconcile(config: &Config, book: &Book, agent: &AgentConfig, jobs: &[Dict]) -> io::Result<usize> {
    let mut moved = 0;
    for t in book.transfers.iter().filter(|t| t.deleting && t.routine.agent == agent.name) {
        let id = &t.routine.id;
        let status = if !bound(t, agent) || !transfer_available(book, &t.routine) || !owns_route(config, agent) {
            "unverified"
        } else if !jobs.iter().any(|job| job["id"].as_str() == Some(id.as_str())) {
            let zone = zone(config);
            let accepted = change(config, |current| {
                if !transfer_available(current, &t.routine) {
                    return false;
                }
                let Some(index) = current.transfers.iter().position(|saved| saved == t) else { return false };
                let mut r = current.transfers.remove(index).routine;
                if r.enabled {
                    r.next_run = next_run_of(&r, py::time_time(), zone);
                    if r.next_run.is_none() {
                        // A one-shot deadline may already have run on the other clock.
                        r.last_status = LAPSED.into();
                    }
                }
                current.routines.push(r);
                true
            })?;
            moved += usize::from(accepted);
            if accepted { continue; }
            "changed"
        } else if unique_job(jobs, id).and_then(|job| source_stamp(agent, job)).as_ref() == Some(&t.source) {
            "unchanged"
        } else {
            "changed"
        };
        tracing::info!(target: "bipbridge::routines", agent = %agent.name, status, "Hermes transfer still suspended after inventory");
    }
    Ok(moved)
}

impl Book {
    // The autonomous screen has its own, read-only item kind. Return no
    // actionable reference, prompt, receipt, schedule, source or credential.
    pub(crate) fn transfer_notices<'a>(
        &'a self, config: &Config, agent: &'a AgentConfig, native: bool,
    ) -> impl Iterator<Item = (&'static str, String)> + 'a {
        let trusted = !self.transfers.is_empty() && !native && owns_route(config, agent);
        self.transfers.iter().filter(move |t| t.routine.agent == agent.name).map(move |t| {
            let stage = if !t.deleting {
                "prepared"
            } else if t.acknowledged {
                "unconfirmed"
            } else {
                "uncertain"
            };
            let name = if trusted && bound(t, agent) && transfer_available(self, &t.routine) {
                flat(&t.routine.name, NAME_MAX)
            } else {
                String::new()
            };
            (stage, name)
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::profile_files::FAIL_FILE_SYNC;

    fn fixture() -> (tempfile::TempDir, Config, AgentConfig, HermesTransfer) {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Config::with_key("test");
        c.outbox.db_path = dir.path().join("bridge.db").display().to_string();
        c.source_path = Some(dir.path().join("bridge.toml").display().to_string());
        let a = AgentConfig {
            name: "a".into(), hermes_url: "synthetic".into(), hermes_key: "test-secret".into(), ..Default::default()
        };
        c.agents.insert(a.name.clone(), a.clone());
        let mut t: HermesTransfer = serde_json::from_value(json!({
            "routine":{"id":"x","agent":"a","name":"Mail","prompt":"private",
                       "schedule":{"kind":"once","at":100.0},"next_run":100.0},
            "source":"original", "deleting":true
        })).unwrap();
        assert!(t.scope.is_none() && !t.acknowledged);
        t.scope = scope(&a, "x", &t.source);
        (dir, c, a, t)
    }

    async fn forbidden() -> bool {
        panic!("no further remote operation")
    }

    #[tokio::test]
    async fn a_receipt_and_later_absence_cannot_arm_a_reserved_once() {
        let (_dir, c, a, t) = fixture();
        change_saved(&c, true, |b| b.transfers.push(t.clone())).unwrap();
        let mut stale = t.clone();
        stale.routine.prompt = "different".into();
        assert!(!note_receipt(&c, &stale).unwrap());
        FAIL_FILE_SYNC.set(true);
        assert!(note_receipt(&c, &t).is_err());
        assert_eq!(existing(&c).unwrap().transfers.as_slice(), std::slice::from_ref(&t));
        assert!(note_receipt(&c, &t).unwrap());
        assert!(!note_receipt(&c, &t).unwrap());
        let saved = existing(&c).unwrap();
        assert_eq!(saved.transfer_notices(&c, &a, false).collect::<Vec<_>>(), [("unconfirmed", String::from("Mail"))]);
        assert_eq!(reconcile(&c, &saved, &a, &[json!({"id":"x"}).as_object().unwrap().clone()]).unwrap(), 0);
        let mut fresh = t;
        fresh.deleting = false;
        assert!(!transfer_job(&c, fresh, forbidden(), forbidden()).await.unwrap());
        assert!(!finish_migration(&c, "a").unwrap());
        assert_eq!(existing(&c).unwrap(), saved);
        assert!(get(&c, "x").is_none() && all(&c, None).is_empty() && saved.attempts.is_empty());
        assert_eq!(reconcile(&c, &saved, &a, &[]).unwrap(), 1);
        assert_eq!(reconcile(&c, &saved, &a, &[]).unwrap(), 0);
        let expired = get(&c, "x").unwrap();
        assert_eq!(expired.next_run, None);
        assert_eq!(expired.last_status, LAPSED);
        assert!(finish_migration(&c, "a").unwrap());
    }

    #[test]
    fn only_a_bound_unambiguous_profile_sees_the_name() {
        let (_dir, mut c, a, t) = fixture();
        let mut b = Book::default();
        b.transfers.push(t.clone());
        let names = |b: &Book, c: &Config, a: &AgentConfig, native| {
            b.transfer_notices(c, a, native).map(|(_, name)| name).collect::<Vec<_>>()
        };
        assert_eq!(names(&b, &c, &a, false), ["Mail"]);
        assert_eq!(names(&b, &c, &a, true), [""]);
        for other in [
            AgentConfig { hermes_key: "other".into(), ..a.clone() },
            AgentConfig { hermes_home: Some("other".into()), ..a.clone() },
            AgentConfig { hermes_url: "other".into(), ..a.clone() },
            AgentConfig { space: Some("other".into()), ..a.clone() },
        ] {
            c.agents.insert(a.name.clone(), other.clone());
            assert_eq!(names(&b, &c, &other, false), [""]);
        }
        c.agents.insert(a.name.clone(), a.clone());
        b.transfers[0].scope = None;
        assert_eq!(names(&b, &c, &a, false), [""]);
        b.transfers[0] = t.clone();
        b.routines.push(t.routine);
        assert_eq!(names(&b, &c, &a, false), [""]);
        b.routines.clear();
        c.hermes.coexist_hermes = true;
        assert_eq!(names(&b, &c, &a, false), [""]);
        c.hermes.coexist_hermes = false;
        let other = AgentConfig { name: "b".into(), ..a.clone() };
        c.agents.insert(other.name.clone(), other.clone());
        assert!(names(&b, &c, &other, false).is_empty());
        assert_eq!(names(&b, &c, &a, false), [""]);
    }

    #[tokio::test]
    async fn a_different_authority_cannot_take_over_a_preparation() {
        let (_dir, c, a, mut t) = fixture();
        t.deleting = false;
        assert!(!transfer_job(&c, t.clone(), async { false }, forbidden()).await.unwrap());
        assert!(!note_receipt(&c, &t).unwrap());
        let mut other = t.clone();
        let changed = AgentConfig { hermes_key: "rotated".into(), ..a };
        other.scope = scope(&changed, "x", &other.source);
        assert!(!transfer_job(&c, other, forbidden(), forbidden()).await.unwrap());
        assert_eq!(existing(&c).unwrap().transfers, [t]);
    }
}
