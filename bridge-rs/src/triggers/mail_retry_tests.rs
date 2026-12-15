use super::*;
use crate::plans::watch_tests::accepted;
use crate::triggers_mail::{mail_scope, offer_checked};
use std::fs;

fn mail(key: &str) -> Event {
    Event { kind: MAIL.into(), from: "a@flytap.com".into(), message_id: key.into(), ..Default::default() }
}

fn raw(c: &Config, t: &Trigger) -> Trigger {
    existing(c).unwrap().triggers.into_iter().find(|row| row.id == t.id).unwrap()
}

fn take(c: &Config, t: &Trigger) -> Trigger {
    assert!(enqueue(c, &t.id, mail("first")).unwrap());
    let prior = raw(c, t);
    assert!(claim(c, &prior, &prior.pending).unwrap());
    prior
}

#[test]
fn a_move_after_claim_keeps_the_prefix_without_spending_the_last_try() {
    let (dir, c, p, t) = accepted();
    let mut first = mail("first");
    first.tries = START_TRIES - 1;
    assert!(enqueue(&c, &t.id, first).unwrap());
    assert!(enqueue(&c, &t.id, mail("second")).unwrap());
    change(&c, |s| s.triggers[0].dropped = 2);
    let prior = raw(&c, &t);
    assert!(claim(&c, &prior, &prior.pending).unwrap());
    assert!(enqueue(&c, &t.id, mail("later")).unwrap());
    let later = raw(&c, &t);
    let file = dir.path().join("plans.json");
    let bytes = fs::read(&file).unwrap();
    let mut plans: Value = serde_json::from_slice(&bytes).unwrap();
    plans["moving"] = json!({(p.id): {
        "event":{"source":"phone","id":"e","start":10.0}, "registry_start":10.0, "target":20.0, "before":{}
    }});
    fs::write(&file, serde_json::to_vec(&plans).unwrap()).unwrap();
    assert!(crate::plans::watch_ready(&c, &t).unwrap_err().to_string().contains("move pending"));
    assert!(!still_allowed(&c, c.agent(Some("vie")).unwrap(), &prior));
    assert!(put_back(&c, &prior, &prior.pending, prior.dropped, "busy").is_some());
    let held = raw(&c, &t);
    assert_eq!(held.pending, [prior.pending.clone(), later.pending.clone()].concat());
    assert_eq!(held.dropped, 2);
    assert_eq!(held.seen, later.seen);
    assert_eq!(held.events_total, 3);
    assert_eq!(held.fired, later.fired);
    assert!(!claim(&c, &held, &held.pending).unwrap());
    fs::write(file, bytes).unwrap();
    assert_eq!(offer_checked(&c, "a", &mail("first")), Ok(0));
    assert!(claim(&c, &held, &held.pending).unwrap());
    assert!(!claim(&c, &held, &held.pending).unwrap());
}

#[test]
fn unreadable_mailbox_blocks_scope_offer_claim_and_alert_until_repaired() {
    let (_dir, c, _p, t) = accepted();
    assert_eq!(offer_checked(&c, "a", &mail("first")), Ok(1));
    let prior = raw(&c, &t);
    let file = crate::mailbox::of(&c).path;
    let bytes = fs::read(&file).unwrap();
    let before = fs::read(path(&c)).unwrap();
    for missing in [false, true] {
        if missing {
            fs::remove_file(&file).unwrap();
        } else {
            fs::write(&file, "broken").unwrap();
        }
        assert!(checked_source(&c, &prior).is_err());
        assert!(!reads_mailbox(&c, "vie", "a"));
        assert!(mail_scope(&c, "a").is_err());
        assert_eq!(mail_scope(&c, "other"), Ok((false, false)));
        assert!(offer_checked(&c, "a", &mail("next")).is_err());
        assert!(enqueue_checked(&c, &t.id, mail("next"), Some(&prior)).is_err());
        assert!(!claim(&c, &prior, &prior.pending).unwrap());
        assert!(!still_allowed(&c, c.agent(Some("vie")).unwrap(), &prior));
        assert!(alert_allowed(&c, "vie", &alert_producer(&t)).is_err());
        assert_eq!(fs::read(path(&c)).unwrap(), before);
    }
    fs::write(file, bytes).unwrap();
    assert_eq!(offer_checked(&c, "a", &mail("next")), Ok(1));
    assert_eq!(offer_checked(&c, "a", &mail("next")), Ok(0));
    assert_eq!(raw(&c, &t).pending.len(), 2);
}

#[test]
fn unreadable_mail_after_claim_waits_but_an_explicit_revocation_does_not() {
    let (_dir, c, _p, t) = accepted();
    let prior = take(&c, &t);
    let boxes = crate::mailbox::of(&c);
    let bytes = fs::read(&boxes.path).unwrap();
    fs::write(&boxes.path, "broken").unwrap();
    assert!(put_back(&c, &prior, &prior.pending, 0, "busy").is_some());
    assert_eq!(raw(&c, &t).pending, prior.pending);
    fs::write(&boxes.path, bytes).unwrap();
    assert!(claim(&c, &prior, &prior.pending).unwrap());
    boxes.write(&[serde_json::from_value(json!({"id":"a","agents":[]})).unwrap()]).unwrap();
    assert!(!checked_source(&c, &prior).unwrap());
    assert_eq!(mail_scope(&c, "a"), Ok((false, false)));
    assert!(put_back(&c, &prior, &prior.pending, 0, "busy").is_none());
    assert!(raw(&c, &t).pending.is_empty());
}

#[test]
fn outlook_rights_need_a_readable_grant_and_leave_imap_independent() {
    let (dir, mut c, _p, t) = accepted();
    c.outlook.enabled = true;
    let mut a = crate::outlook::Account { id: 2, ..Default::default() };
    a.link.agents.push("vie".into());
    a.link.state = "connected".into();
    a.link.tokens.scope = Some(crate::outlook::MAIL_SCOPE.into());
    let store = crate::connections::store_of(&c);
    let mut grants = crate::connections::Stored { outlook: Some(a), ..Default::default() };
    store.write(&grants).unwrap();
    let f = Fields {
        name: Some("Other".into()), kind: Some(MAIL.into()), prompt: Some("Note.".into()),
        mail: Some(MailFilter { account: "outlook-2".into(), ..Default::default() }), ..Default::default()
    };
    let other = create(&c, "vie", &f, "person").unwrap();
    let prior = take(&c, &other);
    let file = dir.path().join("connections/connections.json.enc");
    fs::write(&file, "broken").unwrap();
    assert!(mail_scope(&c, "outlook-2").is_err());
    assert!(offer_checked(&c, "outlook-2", &mail("next")).is_err());
    assert!(!still_allowed(&c, c.agent(Some("vie")).unwrap(), &prior));
    assert!(put_back(&c, &prior, &prior.pending, 0, "busy").is_some());
    assert_eq!(mail_scope(&c, "a"), Ok((true, false)));
    assert_eq!(offer_checked(&c, "a", &mail("first")), Ok(1));
    assert_eq!(raw(&c, &t).pending.len(), 1);
    fs::remove_file(file).unwrap();
    assert!(checked_source(&c, &prior).is_err());
    store.write(&grants).unwrap();
    assert!(claim(&c, &prior, &prior.pending).unwrap());
    grants.outlook.as_mut().unwrap().parts.mail = false;
    store.write(&grants).unwrap();
    assert!(!checked_source(&c, &prior).unwrap());
    assert!(put_back(&c, &prior, &prior.pending, 0, "busy").is_none());
    assert!(raw(&c, &other).pending.is_empty());
}

#[test]
fn session_error_restores_only_before_a_turn_and_only_to_the_same_owner() {
    let (dir, c, _p, t) = accepted();
    let agent = c.agent(Some("vie")).unwrap();
    let prior = take(&c, &t);
    let file = dir.path().join("plans.json");
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, "{").unwrap();
    let fail = || Err(io::Error::other("session check failed"));
    assert!(session_or_retry(&c, agent, &prior, &prior.pending, 1.0, fail()).is_none());
    let held = raw(&c, &t);
    assert_eq!(held.pending, prior.pending);
    assert_eq!(held.runs.len(), 1);
    assert!(!held.runs[0].ok);
    assert_eq!(held.runs[0].tokens, 0);
    assert!(!claim(&c, &held, &held.pending).unwrap());
    fs::write(&file, bytes).unwrap();
    assert!(claim(&c, &held, &held.pending).unwrap());
    let mut other = agent.clone();
    other.name = "other".into();
    assert!(session_or_retry(&c, &other, &held, &held.pending, 2.0, fail()).is_none());
    assert!(raw(&c, &t).pending.is_empty());
    assert_eq!(session_or_retry(&c, agent, &held, &held.pending, 3.0, Ok(Some("s".into()))).as_deref(), Some("s"));
    assert!(raw(&c, &t).pending.is_empty());
    assert_eq!(raw(&c, &t).runs.len(), 1);
}

#[test]
fn session_error_cannot_restore_over_pause_switch_or_revocation_during_plan_outage() {
    for case in ["pause", "switch", "revoke", "remove"] {
        let (dir, c, _p, t) = accepted();
        let prior = take(&c, &t);
        let boxes = crate::mailbox::of(&c);
        let plan = dir.path().join("plans.json");
        let original = fs::read(&plan).unwrap();
        fs::write(&plan, "{").unwrap();
        match case {
            "pause" => {
                update(&c, &t.id, &Fields { enabled: Some(false), ..Default::default() }).unwrap();
            }
            "switch" => {
                let accounts: Vec<Dict> = serde_json::from_value(json!([
                    {"id":"a","agents":["vie"]}, {"id":"b","agents":["vie"]}
                ])).unwrap();
                boxes.write(&accounts).unwrap();
                let held = raw(&c, &t);
                let edit: Fields = serde_json::from_value(json!({"mail":{"account":"b"}})).unwrap();
                assert!(update(&c, &t.id, &edit).unwrap_err().contains("pending messages"));
                assert_eq!(raw(&c, &t), held);
                // Only an explicit pause may discard a recoverable claim.
                update(&c, &t.id, &Fields { enabled: Some(false), ..Default::default() }).unwrap();
                for account in ["b", "a"] {
                    let edit: Fields = serde_json::from_value(json!({"mail":{"account":account}})).unwrap();
                    update(&c, &t.id, &edit).unwrap();
                    let switched = raw(&c, &t);
                    assert_eq!(switched.mail.as_ref().unwrap().account, account);
                    assert!(!switched.enabled);
                }
                // Restore an active watch on A. A mere pause must not be
                // the reason a stale session cannot return the old mail.
                let on = Fields { enabled: Some(true), ..Default::default() };
                assert!(update(&c, &t.id, &on).is_err());
                fs::write(&plan, &original).unwrap();
                let back = update(&c, &t.id, &on).unwrap();
                assert!(active(&back));
                assert_ne!(back.mail_epoch, prior.mail_epoch);
                assert!(back.mail_claim.is_none() && back.pending.is_empty());
                fs::write(&plan, "{").unwrap();
                assert!(crate::plans::watch_ready(&c, &back).is_err());
            }
            "revoke" => boxes.write(&[]).unwrap(),
            _ => change(&c, |s| s.triggers.clear()),
        }
        let before = fs::read(path(&c)).unwrap();
        let error = Err(io::Error::other("session check failed"));
        assert!(session_or_retry(&c, c.agent(Some("vie")).unwrap(), &prior, &prior.pending, 1.0, error).is_none());
        assert_eq!(fs::read(path(&c)).unwrap(), before, "{case}");
    }
}

#[test]
fn a_visible_but_unconfirmed_restore_is_never_repeated_or_reported() {
    let (dir, c, _p, t) = accepted();
    let prior = take(&c, &t);
    fs::write(dir.path().join("plans.json"), "{").unwrap();
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    let error = Err(io::Error::other("session check failed"));
    assert!(session_or_retry(&c, c.agent(Some("vie")).unwrap(), &prior, &prior.pending, 1.0, error).is_none());
    let held = raw(&c, &t);
    assert_eq!(held.pending, prior.pending);
    assert!(held.runs.is_empty());
    assert!(!claim(&c, &held, &held.pending).unwrap());
}

#[test]
fn only_known_non_starts_can_retry() {
    use crate::background_turn::NotRun::{Busy, Credit, Gone, Refused};
    use crate::hermes::HermesError;
    for why in [Busy, Credit, Gone, Refused(HermesError::http(429, "full")), Refused(HermesError::http(409, "session_busy: occupied"))] {
        assert!(retryable_start(&why));
    }
    for error in [
        HermesError::ReadTimeout, HermesError::Decode("lost".into()), HermesError::http(502, "no run id"),
        HermesError::http(503, "queued"), HermesError::http(409, "unknown"), HermesError::http(500, "unknown"),
    ] {
        assert!(!retryable_start(&Refused(error)));
    }
}

#[test]
fn malformed_or_duplicate_grant_cannot_hide_or_authorize_a_watch() {
    let (_dir, c, _p, t) = accepted();
    for invalid in [json!({"id":"a","agents":"vie"}), json!({"id":"a","agents":["vie",42]}),
                    json!({"id":"a"}), json!({"id":"a","agents":["vie"]})] {
        let mut rows = vec![invalid];
        if rows[0]["agents"] == json!(["vie"]) {
            rows.push(json!({"id":"a","agents":[]}));
        }
        rows.push(json!({"id":"b","agents":["vie"]}));
        let accounts: Vec<Dict> = serde_json::from_value(Value::Array(rows)).unwrap();
        crate::mailbox::of(&c).write(&accounts).unwrap();
        assert!(checked_source(&c, &t).is_err());
        assert!(!reads_mailbox(&c, "vie", "a"));
        assert!(reads_mailbox(&c, "vie", "b"));
    }
}

#[test]
fn an_unidentified_row_cannot_prove_removal_or_block_an_identified_neighbor() {
    let (_dir, c, _p, t) = accepted();
    let accounts: Vec<Dict> = serde_json::from_value(json!([
        {"agents":["vie"]}, {"id":"b","agents":["vie"]}
    ])).unwrap();
    crate::mailbox::of(&c).write(&accounts).unwrap();
    assert!(checked_source(&c, &t).is_err());
    assert!(reads_mailbox(&c, "vie", "b"));
}

fn replay_after_seen_eviction(held: bool) {
    let (_dir, mut c, _p, t) = accepted();
    c.triggers.pending_max = SEEN_KEPT + 2;
    let mut original = mail("first");
    if held {
        original.message_id.clear();
        original.mail_ref = "a|INBOX|7".into();
    }
    assert!(enqueue(&c, &t.id, original.clone()).unwrap());
    if held {
        let prior = raw(&c, &t);
        assert!(claim(&c, &prior, &prior.pending).unwrap());
    }
    // Seed later arrivals in one write. The next real enqueue evicts
    // the first key from the history, but the original is still live.
    change(&c, |s| {
        let slot = s.triggers.iter_mut().find(|row| row.id == t.id).unwrap();
        for n in 1..SEEN_KEPT {
            let mut later = mail(&format!("later-{n}"));
            later.id = format!("event-{n}");
            later.at = n as f64;
            slot.seen.push(seen_key(&later));
            slot.pending.push(later);
            slot.events_total += 1;
        }
    });
    assert!(enqueue(&c, &t.id, mail("new")).unwrap());
    let before = raw(&c, &t);
    assert!(!before.seen.contains(&seen_key(&original)));
    assert_eq!(before.mail_claim.is_some(), held);
    assert!(!enqueue(&c, &t.id, original).unwrap());
    assert_eq!(raw(&c, &t), before);
    assert!(enqueue(&c, &t.id, mail("other")).unwrap());
}

#[test]
fn pending_mail_outlives_the_recent_key_window() {
    replay_after_seen_eviction(false);
}

#[test]
fn held_mail_by_reference_outlives_the_recent_key_window() {
    replay_after_seen_eviction(true);
}

#[test]
fn regression_held_mail_survives_a_cosmetic_agent_change() {
    let (_dir, mut c, _p, t) = accepted();
    let prior = take(&c, &t);
    let held = raw(&c, &t);
    assert!(matches!(held.mail_claim, Some(MailClaim::Held { .. })));
    c.agents.get_mut("vie").unwrap().color = Some("#123456".into());
    assert!(recover_mail(&c, &held).unwrap());
    let back = raw(&c, &t);
    assert!(back.mail_claim.is_none());
    assert_eq!(back.pending, prior.pending);
    assert!(back.runs.is_empty());
}

#[test]
fn a_pre_upgrade_mail_claim_still_checks_the_original_agent() {
    for changed in [false, true] {
        let (_dir, mut c, _p, t) = accepted();
        let prior = take(&c, &t);
        let old = mail_digest(&t, &prior.pending, 0, c.agent(Some("vie")).unwrap()).unwrap();
        change(&c, |store| {
            let Some(MailClaim::Held { binding, .. }) = &mut store.triggers[0].mail_claim else { panic!() };
            *binding = old;
        });
        if changed {
            c.agents.get_mut("vie").unwrap().hermes_url = "other".into();
        }
        assert!(recover_mail(&c, &raw(&c, &t)).unwrap());
        assert_eq!(raw(&c, &t).pending.is_empty(), changed);
    }
}
