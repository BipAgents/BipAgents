//! Witness: the bridge stops between a confirmed claim and any start, then its data folder is opened again cold.
//!
//! Reopen the folder between the claim, the durable start marker and settlement.
//! The original witness accepts a trace alone. The recovery tests below also
//! require real queue progress before the marker and no replay after it.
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
        let mut watch = watch.clone();
        let events = watch.pending.clone();
        assert!(mark_mail_start(&c, c.agent(Some("vie")).unwrap(), &mut watch, &events).unwrap());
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

fn start(c: &Config, watch: &Trigger) -> io::Result<Trigger> {
    let mut live = watch.clone();
    let agent = c.agent(Some(&watch.agent)).unwrap();
    if !mark_mail_start(c, agent, &mut live, &watch.pending)? {
        return Err(io::Error::other("start refused"));
    }
    Ok(live)
}

#[test]
fn cold_held_mail_rejoins_the_head_once_and_can_really_be_claimed_again() {
    let s = stopped_after_claim(false);
    let c = &s.cold;
    let held = intact(&s);
    assert!(held.pending.is_empty() && held.runs.is_empty());
    assert_eq!(held.fired.len(), 1);
    let later = Event { id: "later".into(), message_id: "later".into(), ..message() };
    assert!(enqueue(c, &held.id, later.clone()).unwrap());
    let busy = row(c, &held.id);
    assert!(!due(&busy, &c.triggers, f64::MAX));
    assert!(!claim(c, &busy, &busy.pending).unwrap());
    assert!(!ready_to_fire(c, &busy, f64::MAX, false));
    assert!(!recover_mail(c, &held).unwrap());
    let back = row(c, &held.id);
    assert_eq!(back.pending, [s.watch.pending[0].clone(), later]);
    assert!(back.mail_claim.is_none() && back.runs.is_empty());
    assert_eq!(back.fired, held.fired);
    assert_eq!(back.seen, busy.seen);
    assert_eq!(back.events_total, 2);
    assert_eq!(offer_checked(c, "a", &message()), Ok(0));
    assert_eq!(row(c, &s.near.id), s.near);
    assert_eq!(cursor(c, "a"), Some(Cursor { validity: 3, last_uid: 7 }));
    assert!(!ready_to_fire(c, &back, f64::MAX, true));
    assert!(ready_to_fire(c, &back, f64::MAX, false));
    assert!(claim(c, &back, &back.pending[..1]).unwrap());
    assert_eq!(row(c, &held.id).pending, back.pending[1..]);
    let mut live = back.clone();
    assert!(mark_mail_start(c, c.agent(Some("vie")).unwrap(), &mut live, &back.pending[..1]).unwrap());
    assert!(still_allowed(c, c.agent(Some("vie")).unwrap(), &live));
    record(c, &live, RunRecord { ok: true, events: 1, message: "sent".into(), ..Default::default() });
    let done = row(c, &held.id);
    assert!(done.mail_claim.is_none() && done.runs.len() == 1 && done.runs[0].ok);
    assert_eq!(done.fired.len(), 2);
    assert!(!recover_mail(c, &held).unwrap());
    assert_eq!(row(c, &held.id), done);
}

#[test]
fn lost_result_after_the_start_marker_leaves_one_failure_and_no_second_start() {
    let s = stopped_after_claim(false);
    let live = start(&s.cold, &s.watch).unwrap();
    let c = reopened(s._dir.path());
    let marked = row(&c, &live.id);
    assert!(marked.pending.is_empty() && marked.runs.is_empty());
    assert!(!named_outside_seen(&c, &live.id));
    assert!(start(&c, &s.watch).is_err());
    assert!(restore(&c, &s.watch, &s.watch.pending, 0, None).is_none());
    assert!(!ready_to_fire(&c, &marked, f64::MAX, true));
    let after = intact(&s);
    assert!(after.mail_claim.is_none() && after.pending.is_empty());
    assert_eq!(after.fired, marked.fired);
    assert_eq!(after.runs.len(), 1);
    assert_eq!(after.runs[0].events, 1);
    assert!(!after.runs[0].ok && after.runs[0].message == UNCONFIRMED);
    assert!(!due(&after, &c.triggers, f64::MAX));
    assert_eq!(offer_checked(&c, "a", &message()), Ok(0));
    assert!(!claim(&c, &after, &s.watch.pending).unwrap());
    assert!(!recover_mail(&c, &marked).unwrap());
    assert!(put_back(&c, &live, &s.watch.pending, 0, "busy").is_none());
    record(&c, &live, RunRecord::default());
    assert_eq!(row(&c, &live.id), after);
}

#[test]
fn neither_an_active_claim_nor_an_active_start_can_be_recovered() {
    let s = stopped_after_claim(false);
    let c = &s.cold;
    assert!(RUNNING.lock().unwrap().insert(s.watch.id.clone()));
    let running = Running(s.watch.id.clone());
    let held = intact(&s);
    assert!(!recover_mail(c, &held).unwrap());
    let live = start(c, &s.watch).unwrap();
    let marked = intact(&s);
    assert!(!recover_mail(c, &marked).unwrap());
    assert_eq!(intact(&s), marked);
    assert!(put_back(c, &live, &s.watch.pending, 0, "busy").is_some());
    drop(running);
    assert!(!recover_mail(c, &held).unwrap());
    assert!(!recover_mail(c, &marked).unwrap());
    let back = intact(&s);
    assert!(back.mail_claim.is_none());
    assert_eq!(back.pending.len(), 1);
    assert_eq!(back.pending[0].tries, 1);
    assert!(claim(c, &back, &back.pending).unwrap());
    let next = start(c, &back).unwrap();
    assert_ne!(next.mail_claim, live.mail_claim);
    assert!(!still_allowed(c, c.agent(Some("vie")).unwrap(), &live));
    assert!(put_back(c, &live, &s.watch.pending, 0, "busy").is_none());
    assert_eq!(intact(&s).mail_claim, next.mail_claim);
}

#[test]
fn denied_or_uncertain_marker_write_never_grants_start() {
    use crate::profile_files::{FAIL_FILE_SYNC, FAIL_FOLDER_SYNC};
    for visible in [false, true] {
        let s = stopped_after_claim(false);
        let c = &s.cold;
        let before = fs::read(path(c)).unwrap();
        if visible { FAIL_FOLDER_SYNC.set(true) } else { FAIL_FILE_SYNC.set(true) }
        let error = start(c, &s.watch).unwrap_err();
        assert_eq!(crate::routines::unconfirmed_rename(&error), visible);
        assert_eq!(fs::read(path(c)).unwrap() == before, !visible);
        let cold = reopened(s._dir.path());
        assert!(recover_mail(&cold, &intact(&s)).unwrap());
        let after = intact(&s);
        assert!(after.mail_claim.is_none());
        if visible {
            assert!(after.pending.is_empty());
            assert_eq!(after.runs[0].message, UNCONFIRMED);
        } else {
            assert_eq!(after.pending, s.watch.pending);
            assert!(after.runs.is_empty());
        }
    }
}

#[test]
fn a_failed_repair_retries_only_the_write_and_a_visible_repair_is_not_rewritten() {
    use crate::profile_files::{FAIL_FILE_SYNC, FAIL_FOLDER_SYNC};
    for started in [false, true] {
        let s = stopped_after_claim(false);
        let c = &s.cold;
        if started {
            let live = start(c, &s.watch).unwrap();
            FAIL_FILE_SYNC.set(true);
            record(c, &live, RunRecord { ok: true, ..Default::default() });
        }
        let interrupted = intact(&s);
        assert!(interrupted.runs.is_empty());
        let before = fs::read(path(c)).unwrap();
        FAIL_READ.set(true);
        assert!(recover_mail(c, &interrupted).is_err());
        FAIL_FILE_SYNC.set(true);
        assert!(recover_mail(c, &interrupted).is_err());
        assert_eq!(fs::read(path(c)).unwrap(), before);
        FAIL_FOLDER_SYNC.set(true);
        let error = recover_mail(c, &interrupted).unwrap_err();
        assert!(crate::routines::unconfirmed_rename(&error));
        let visible = intact(&s);
        assert!(visible.mail_claim.is_none());
        assert_eq!(visible.pending.len(), usize::from(!started));
        assert_eq!(visible.runs.len(), usize::from(started));
        if started {
            assert_eq!(visible.runs[0].message, UNCONFIRMED);
        }
        FAIL_FILE_SYNC.set(true);
        assert!(!recover_mail(c, &interrupted).unwrap());
        assert!(!recover_mail(c, &visible).unwrap());
        assert!(FAIL_FILE_SYNC.replace(false));
        assert_eq!(intact(&s), visible);
    }
}

#[test]
fn unreadable_rights_wait_then_recover_or_purge_on_proven_revocation() {
    for revoked in [false, true] {
        let s = stopped_after_claim(false);
        let c = &s.cold;
        let held = intact(&s);
        let file = s._dir.path().join("plans.json");
        let plans = fs::read(&file).unwrap();
        fs::write(&file, "{").unwrap();
        let projected = get(c, &held.id).unwrap();
        assert!(!projected.enabled);
        let before = fs::read(path(c)).unwrap();
        assert!(!recover_mail(c, &projected).unwrap());
        assert!(start(c, &s.watch).is_err());
        assert_eq!(fs::read(path(c)).unwrap(), before);
        if revoked {
            crate::mailbox::of(c).write(&[]).unwrap();
        } else {
            fs::write(&file, &plans).unwrap();
        }
        assert!(recover_mail(c, &projected).unwrap());
        fs::write(&file, plans).unwrap();
        fs::write(crate::mailbox::of(c).path, &s.account).unwrap();
        let after = intact(&s);
        assert!(after.mail_claim.is_none());
        if revoked {
            assert!(after.pending.is_empty() && !named_outside_seen(c, &held.id));
            assert!(!recover_mail(c, &held).unwrap());
        } else {
            assert_eq!(after.pending, s.watch.pending);
        }
    }
}

#[test]
fn a_different_agent_pause_or_mailbox_epoch_cannot_inherit_a_claim() {
    for case in ["agent", "pause", "switch", "gone", "delete"] {
        let mut s = stopped_after_claim(false);
        let held = intact(&s);
        let c = &mut s.cold;
        match case {
            "agent" => {
                c.agents.get_mut("vie").unwrap().hermes_url = "changed".into();
                assert!(start(c, &s.watch).is_err());
                assert!(recover_mail(c, &held).unwrap());
            }
            "pause" => {
                let live = start(c, &s.watch).unwrap();
                for on in [false, true] {
                    update(c, &held.id, &Fields { enabled: Some(on), ..Default::default() }).unwrap();
                }
                assert!(!still_allowed(c, c.agent(Some("vie")).unwrap(), &live));
                assert!(put_back(c, &live, &s.watch.pending, 0, "busy").is_none());
                assert_eq!(row(c, &held.id).runs[0].message, UNCONFIRMED);
            }
            "switch" => {
                let accounts: Vec<Dict> = serde_json::from_value(json!([
                    {"id":"a","agents":["vie"]}, {"id":"b","agents":["vie"]}
                ])).unwrap();
                crate::mailbox::of(c).write(&accounts).unwrap();
                let edit: Fields = serde_json::from_value(json!({"mail":{"account":"b"}})).unwrap();
                assert!(update(c, &held.id, &edit).unwrap_err().contains("pending messages"));
                assert_eq!(row(c, &held.id), held);
                // Only an explicit pause can drop the held mail. Restore the original
                // active state on return so the epoch check remains meaningful.
                for (account, enabled) in [("b", false), ("a", true)] {
                    let f = serde_json::from_value(json!({"mail":{"account":account}, "enabled":enabled})).unwrap();
                    update(c, &held.id, &f).unwrap();
                }
                assert!(active(&row(c, &held.id)));
                assert_ne!(row(c, &held.id).mail_epoch, held.mail_epoch);
            }
            "gone" => assert_eq!(mailbox_gone(c, "a"), 2),
            _ => assert!(remove(c, &held.id)),
        }
        let before = fs::read(path(c)).unwrap();
        assert!(!recover_mail(c, &held).unwrap());
        assert!(start(c, &s.watch).is_err());
        assert_eq!(fs::read(path(c)).unwrap(), before);
        if case != "delete" {
            let after = row(c, &held.id);
            assert!(after.mail_claim.is_none() && after.pending.is_empty(), "{case}");
            assert!(!named_outside_seen(c, &held.id));
        }
    }
}

#[test]
fn recovery_obeys_capacity_and_quota_without_spending_another_try() {
    let (_dir, mut c, _plan, t) = accepted();
    c.triggers.pending_max = 2;
    c.triggers.runs_per_hour = 1;
    for id in ["first", "second"] {
        let e = Event { id: id.into(), message_id: id.into(), tries: START_TRIES - 1, ..message() };
        assert!(enqueue(&c, &t.id, e).unwrap());
    }
    change(&c, |s| s.triggers[0].dropped = 3);
    let watch = row(&c, &t.id);
    assert!(claim(&c, &watch, &watch.pending).unwrap());
    let later = Event { id: "later".into(), message_id: "later".into(), ..message() };
    assert!(enqueue(&c, &t.id, later.clone()).unwrap());
    let held = row(&c, &t.id);
    assert!(recover_mail(&c, &held).unwrap());
    let restored = row(&c, &t.id);
    assert_eq!(restored.pending, [watch.pending[1].clone(), later]);
    assert_eq!(restored.dropped, 4);
    assert_eq!(restored.seen, held.seen);
    assert_eq!(restored.fired, held.fired);
    assert_eq!(restored.events_total, 3);
    assert!(!due(&restored, &c.triggers, held.fired[0] + 120.0));
    assert!(due(&restored, &c.triggers, held.fired[0] + 3601.0));
    assert!(!claim(&c, &restored, &restored.pending).unwrap());
    assert_eq!(row(&c, &t.id), restored);
}

#[test]
fn uncertain_claim_with_an_empty_queue_is_repaired_on_a_later_tick() {
    let (_dir, c, _plan, t) = accepted();
    assert!(enqueue(&c, &t.id, message()).unwrap());
    let watch = row(&c, &t.id);
    crate::profile_files::FAIL_FILE_SYNC.set(true);
    assert!(claim(&c, &watch, &watch.pending).is_err());
    assert_eq!(row(&c, &t.id), watch);
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    let error = claim(&c, &watch, &watch.pending).unwrap_err();
    assert!(crate::routines::unconfirmed_rename(&error));
    let interrupted = row(&c, &t.id);
    assert!(interrupted.pending.is_empty() && interrupted.runs.is_empty());
    assert!(!ready_to_fire(&c, &interrupted, f64::MAX, false));
    let restored = row(&c, &t.id);
    assert_eq!(restored.pending, watch.pending);
    assert_eq!(restored.fired, interrupted.fired);
    assert!(ready_to_fire(&c, &restored, f64::MAX, false));
}

#[test]
fn private_mail_is_removed_at_the_start_boundary_or_when_discarded() {
    for case in ["start", "pause", "revoke"] {
        let s = stopped_after_claim(false);
        let c = &s.cold;
        let id = &s.near.id;
        let secret = "private body of second mail";
        let e = Event { id: "next".into(), message_id: "next".into(), text: secret.into(), ..message() };
        assert!(enqueue(c, id, e).unwrap());
        let prior = row(c, id);
        assert!(claim(c, &prior, &prior.pending).unwrap());
        assert!(fs::read_to_string(path(c)).unwrap().contains(secret));
        match case {
            "start" => { start(c, &prior).unwrap(); }
            "pause" => { update(c, id, &Fields { enabled: Some(false), ..Default::default() }).unwrap(); }
            _ => {
                crate::mailbox::of(c).write(&[]).unwrap();
                assert!(start(c, &prior).is_err());
            }
        }
        assert!(!fs::read_to_string(path(c)).unwrap().contains(secret));
        assert!(row(c, id).pending.is_empty());
    }
}

#[test]
fn an_unknown_claim_phase_is_never_rewritten_as_recoverable() {
    let s = stopped_after_claim(false);
    let c = &s.cold;
    let held = intact(&s);
    let mut store: Value = serde_json::from_slice(&fs::read(path(c)).unwrap()).unwrap();
    let t = store["triggers"].as_array_mut().unwrap().iter_mut()
        .find(|t| t["id"].as_str() == Some(held.id.as_str())).unwrap();
    t["mail_claim"]["phase"] = json!("unknown");
    let broken = serde_json::to_vec(&store).unwrap();
    fs::write(path(c), &broken).unwrap();
    assert!(recover_mail(c, &held).is_err());
    assert!(start(c, &s.watch).is_err());
    assert_eq!(fs::read(path(c)).unwrap(), broken);
}

#[test]
fn both_lists_count_recoverable_mail_without_exposing_or_double_counting_it() {
    let s = stopped_after_claim(false);
    let c = &s.cold;
    let held = intact(&s);
    let check = |t: &Trigger, count: usize| {
        let list = view(c, t);
        let activity = autonomous_item(c, t);
        assert_eq!(list["pending"], count);
        assert_eq!(activity["detail"]["pending"], count);
        for item in [list, activity] {
            assert!(!item.to_string().contains(EVENT_ID));
            assert!(!item.to_string().contains(UID_REF));
        }
    };
    check(&held, 1);
    let later = Event { id: "later".into(), message_id: "later".into(), ..message() };
    assert!(enqueue(c, &held.id, later).unwrap());
    check(&row(c, &held.id), 2);
    assert!(recover_mail(c, &held).unwrap());
    let back = row(c, &held.id);
    check(&back, 2);
    assert!(claim(c, &back, &back.pending).unwrap());
    let starting = start(c, &back).unwrap();
    let live = row(c, &held.id);
    assert_eq!(live.mail_claim, starting.mail_claim);
    check(&live, 0);
    assert_eq!(row(c, &s.near.id), s.near);
}

#[test]
fn changing_the_filter_cannot_discard_mail_held_before_a_restart() {
    let s = stopped_after_claim(false);
    let c = &s.cold;
    let held = intact(&s);
    let mut filter = held.mail.clone().unwrap();
    filter.words.push_str("edited");
    let edit = Fields { mail: Some(filter), ..Default::default() };
    assert!(update(c, &held.id, &edit).unwrap_err().contains("pending messages"));
    assert_eq!(row(c, &held.id), held);
    assert!(recover_mail(c, &held).unwrap());
    assert_eq!(row(c, &held.id).pending, s.watch.pending);
    assert_eq!(row(c, &s.near.id), s.near);
}
