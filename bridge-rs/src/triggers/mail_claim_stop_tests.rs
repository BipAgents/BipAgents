//! Witness: the bridge stops between a confirmed claim and any start, then its data folder is opened again cold.
//!
//! `fire` writes twice: `claim` takes the batch out of the queue, and only a later write (`restore`, `record`) says
//! what became of it. Nothing but the process's memory holds the batch in between. Each test here stops right after
//! the claim (the first Config is dropped, no session, no turn, no `put_back`), then reads the same folder with a
//! Config built from nothing, as a restarted bridge would.
//!
//! No clock, no network, no model: the registry, the mailbox grant and the cursor are the real files.
use super::*;
use crate::plans::watch_tests::accepted;
use crate::triggers_mail::{cursor, mail_scope, offer_checked, Cursor};
use std::fs;

const EVENT_ID: &str = "e-claimed-7";
const UID_REF: &str = "a|INBOX|7";
/// The mailbox worker already acknowledged UID 7: after a restart it asks for 8 and above.
const CURSOR: &str = r#"{"a":{"validity":3,"last_uid":7}}"#;
/// The line `fire` records when `run_trigger` fails in a way that may hide an accepted turn.
const UNCONFIRMED: &str = "start unconfirmed, not retried";

fn message() -> Event {
    Event {
        id: EVENT_ID.into(), at: 1.0, kind: MAIL.into(), from: "a@flytap.com".into(),
        message_id: "<claimed@flytap.com>".into(), mail_ref: UID_REF.into(), ..Default::default()
    }
}

fn row(c: &Config, id: &str) -> Trigger {
    existing(c).unwrap().triggers.into_iter().find(|t| t.id == id).unwrap()
}

/// A Config made from nothing on the same folder: only what is on disk is left.
fn reopened(dir: &std::path::Path) -> Config {
    let mut c = Config::with_key("test");
    c.outbox.db_path = dir.join("bridge.db").to_string_lossy().into_owned();
    c.agents.insert("vie".into(), AgentConfig { name: "vie".into(), ..Default::default() });
    c
}

struct Stopped {
    _dir: tempfile::TempDir,
    cold: Config,
    /// The watch as `fire` read it just before its claim.
    watch: Trigger,
    /// The other watch of the same mailbox, as stored before the claim.
    near: Trigger,
    account: Vec<u8>,
}

/// A plan's watch and a person's watch on mailbox `a` both queue the same message; the plan's watch claims it; the
/// process stops there (`doubtful`: after `fire` also recorded an unconfirmed start).
fn stopped_after_claim(doubtful: bool) -> Stopped {
    let (dir, c, _plan, t) = accepted();
    let f = Fields {
        name: Some("Voisine".into()), kind: Some(MAIL.into()), prompt: Some("Note.".into()),
        mail: Some(MailFilter { account: "a".into(), ..Default::default() }), ..Default::default()
    };
    let near = create(&c, "vie", &f, "person").unwrap();
    fs::write(dir.path().join("triggers-mail.json"), CURSOR).unwrap();
    assert_eq!(offer_checked(&c, "a", &message()), Ok(2));
    let watch = row(&c, &t.id);
    let near = row(&c, &near.id);
    assert_eq!(watch.pending.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), [EVENT_ID]);
    assert_eq!(near.pending.len(), 1);
    let account = fs::read(crate::mailbox::of(&c).path).unwrap();
    assert!(claim(&c, &watch, &watch.pending).unwrap());
    if doubtful {
        record(&c, &watch, RunRecord { at: 2.0, ok: false, events: 1, tokens: 0, message: UNCONFIRMED.into() });
    }
    drop(c);
    let cold = reopened(dir.path());
    Stopped { _dir: dir, cold, watch, near, account }
}

/// The mailbox grant, its cursor, the other watch and the claimed watch's own rights and keys are as before the stop.
fn intact(s: &Stopped) -> Trigger {
    assert_eq!(fs::read(crate::mailbox::of(&s.cold).path).unwrap(), s.account);
    assert_eq!(cursor(&s.cold, "a"), Some(Cursor { validity: 3, last_uid: 7 }));
    assert_eq!(mail_scope(&s.cold, "a"), Ok((true, true)));
    assert_eq!(row(&s.cold, &s.near.id), s.near);
    let after = row(&s.cold, &s.watch.id);
    assert!(same_source(&after, &s.watch) && active(&after));
    assert!(checked_source(&s.cold, &after).unwrap());
    assert_eq!(after.seen, s.watch.seen);
    assert_eq!(after.events_total, 1);
    after
}

/// Whether the stored row still names the message anywhere but in its seen keys (the queue, or any later field).
fn named_outside_seen(c: &Config, id: &str) -> bool {
    let store: Value = serde_json::from_slice(&fs::read(path(c)).unwrap()).unwrap();
    let mut found = store["triggers"].as_array().unwrap().iter()
        .find(|t| t["id"].as_str() == Some(id)).cloned().unwrap();
    found.as_object_mut().unwrap().remove("seen");
    let text = found.to_string();
    text.contains(EVENT_ID) || text.contains(UID_REF)
}

/// Claimed, never started, restarted: the message must either wait again or have left a durable trace. Neither is a
/// silent loss; nothing here asks for a turn to be run again.
#[test]
fn a_stop_after_claim_and_before_any_start_cannot_lose_the_mail_without_a_trace() {
    let s = stopped_after_claim(false);
    let after = intact(&s);
    let waiting = after.pending.iter().any(|e| e.id == EVENT_ID);
    let traced = !after.runs.is_empty() || named_outside_seen(&s.cold, &after.id);
    // What an ordinary later round could still do with the reopened state: the scheduler at any later time, and the
    // mailbox offering this very message once more.
    let due_later = due(&after, &s.cold.triggers, f64::MAX);
    let offered = offer_checked(&s.cold, "a", &message());
    let again = row(&s.cold, &after.id).pending.iter().any(|e| e.id == EVENT_ID);
    assert_eq!(row(&s.cold, &s.near.id), s.near);
    let verdict = if again {
        "a later normal offer can still bring it back"
    } else {
        "final loss, no later round or normal offer returns it"
    };
    assert!(
        waiting || traced,
        "claimed mail {EVENT_ID} left neither the queue nor a trace after the restart (pending {}, runs {}, \
         due later {due_later}, same message offered again {offered:?}, queued again {again}): {verdict}",
        after.pending.len(), after.runs.len(),
    );
}

/// The other side, which must hold before and after any fix: once a start was attempted and left unconfirmed, a
/// restart never queues, offers or claims the message again. Its one line stays.
#[test]
fn a_doubtful_start_before_the_stop_is_never_queued_or_offered_again() {
    let s = stopped_after_claim(true);
    let after = intact(&s);
    assert!(after.pending.is_empty());
    assert_eq!(after.runs.len(), 1);
    assert!(!after.runs[0].ok && after.runs[0].message == UNCONFIRMED);
    assert!(!due(&after, &s.cold.triggers, f64::MAX));
    assert_eq!(offer_checked(&s.cold, "a", &message()), Ok(0));
    assert!(!claim(&s.cold, &after, &s.watch.pending).unwrap());
    assert_eq!(row(&s.cold, &after.id), after);
    assert_eq!(row(&s.cold, &s.near.id), s.near);
}
