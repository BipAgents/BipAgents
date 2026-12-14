use super::*;
use crate::plans::{self, watch_tests::{accepted, cancel}};

#[test]
fn failed_cleanup_cannot_feed_claim_or_start_a_waiting_batch() {
    let (_dir, c, p, t) = accepted();
    assert_eq!(t.watch_plan.as_deref(), Some(p.id.as_str()));
    let agent = c.agent(Some("vie")).unwrap();
    let event = Event { kind: MAIL.into(), from: "x@flytap.com".into(), ..Default::default() };
    assert!(enqueue(&c, &t.id, event.clone()).unwrap());
    let prior = get(&c, &t.id).unwrap();
    assert!(still_allowed(&c, agent, &prior));
    FAIL_READ.set(true); // the trigger cleanup cannot read the registry
    assert!(cancel(&c, &p));
    assert_eq!(existing(&c).unwrap().triggers, vec![prior.clone()]);
    assert!(!still_allowed(&c, agent, &prior));
    assert!(!claim(&c, &prior, &prior.pending).unwrap());
    assert!(put_back(&c, &prior, &prior.pending, 0, "busy").is_none());
    assert!(enqueue_checked(&c, &t.id, event.clone(), Some(&prior)).is_err());
    assert_eq!(crate::triggers_mail::offer_checked(&c, "a", &event).unwrap(), 0);
    assert_eq!(existing(&c).unwrap().triggers, vec![prior]);
}

#[test]
fn a_unique_live_owner_and_current_mailbox_rights_are_both_required() {
    let (_dir, c, p, t) = accepted();
    let agent = c.agent(Some("vie")).unwrap();
    let mut waiting = p.clone();
    waiting.state = plans::WAITING.into();
    let mut expired = p.clone();
    expired.ends = py::time_time() - 10.0;
    let mut wrong_agent = p.clone();
    wrong_agent.agent = "other".into();
    let mut wrong_trigger = p.clone();
    wrong_trigger.trigger = Some("other".into());
    let mut wrong_plan = p.clone();
    wrong_plan.id = "other".into();
    let mut wrong_domains = p.clone();
    wrong_domains.watch[0].domain = "elsewhere.example".into();
    for plans in [
        vec![waiting], vec![expired], vec![wrong_agent], vec![wrong_trigger.clone()], vec![wrong_plan.clone()],
        vec![wrong_domains], vec![p.clone(), wrong_trigger], vec![p.clone(), wrong_plan],
    ] {
        plans::change(&c, |s| s.plans = plans);
        assert!(!still_allowed(&c, agent, &t));
        assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (false, false));
        assert!(!alert_allowed(&c, "vie", &t.id).unwrap());
    }
    plans::change(&c, |s| s.plans = vec![p]);
    assert!(still_allowed(&c, agent, &t));
    crate::mailbox::of(&c).write(&[]).unwrap();
    assert!(!still_allowed(&c, agent, &t));
    assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (false, false));
}

#[test]
fn unreadable_plans_do_not_revoke_alerts_or_persist_a_pause_on_other_edits() {
    let (dir, c, _p, t) = accepted();
    let file = dir.path().join("plans.json");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    assert!(alert_allowed(&c, "vie", &t.id).is_err());
    assert!(!get(&c, &t.id).unwrap().enabled);
    let f = Fields { name: Some("Other".into()), kind: Some(LINK.into()), prompt: Some("Note".into()), ..Default::default() };
    let other = create(&c, "vie", &f, "person").unwrap();
    assert!(alert_allowed(&c, "vie", &other.id).unwrap());
    std::fs::remove_file(&file).unwrap();
    assert!(alert_allowed(&c, "vie", &t.id).is_err());
    assert!(!still_allowed(&c, c.agent(Some("vie")).unwrap(), &t));
    std::fs::write(file, bytes).unwrap();
    assert!(alert_allowed(&c, "vie", &t.id).unwrap());
    assert_eq!(get(&c, &t.id).unwrap(), t);
}

#[test]
fn plan_mailbox_edit_keeps_domains_alert_generation_and_cleanup() {
    let (_dir, c, p, t) = accepted();
    let accounts: Vec<Dict> = serde_json::from_value(json!([
        {"id":"a", "agents":["vie"]}, {"id":"b", "agents":["vie"]}
    ])).unwrap();
    crate::mailbox::of(&c).write(&accounts).unwrap();
    let agent = c.agent(Some("vie")).unwrap();
    let before = std::fs::read(path(&c)).unwrap();
    let bad: Fields = serde_json::from_value(json!({
        "name":"partial", "mail":{"account":"b","from":"elsewhere.example"}
    })).unwrap();
    assert!(update(&c, &t.id, &bad).is_err());
    assert_eq!(std::fs::read(path(&c)).unwrap(), before);
    let edit: Fields = serde_json::from_value(json!({"mail":{"account":"b"}})).unwrap();
    let changed = update(&c, &t.id, &edit).unwrap();
    assert_eq!(changed.mail.as_ref().unwrap().account, "b");
    assert_eq!(changed.mail.as_ref().unwrap().from, "flytap.com");
    assert_eq!(get(&c, &t.id).unwrap(), changed);
    assert!(still_allowed(&c, agent, &changed));
    assert!(!still_allowed(&c, agent, &t));
    assert!(!alert_allowed(&c, "vie", &alert_producer(&t)).unwrap());
    assert!(alert_allowed(&c, "vie", &alert_producer(&changed)).unwrap());
    assert_eq!(crate::triggers_mail::mail_scope(&c, "b").unwrap(), (true, false));
    assert!(cancel(&c, &p));
    assert!(get(&c, &t.id).is_none());
}

#[test]
fn replies_mailbox_switch_cannot_report_success_or_pause_as_a_side_effect() {
    let (_dir, c, _p, plan) = accepted();
    let accounts: Vec<Dict> = serde_json::from_value(json!([
        {"id":"a", "agents":["vie"]}, {"id":"b", "agents":["vie"]}
    ])).unwrap();
    crate::mailbox::of(&c).write(&accounts).unwrap();
    let f = Fields {
        name: Some("Replies".into()), kind: Some(MAIL.into()), prompt: Some("Check.".into()),
        mail: Some(MailFilter { account: "a".into(), ..Default::default() }), ..Default::default()
    };
    let watch = create(&c, "vie", &f, REPLIES).unwrap();
    let before = std::fs::read(path(&c)).unwrap();
    for enabled in [None, Some(false)] {
        let edit = Fields {
            enabled, mail: Some(MailFilter { account: "b".into(), ..Default::default() }), ..Default::default()
        };
        assert!(update(&c, &watch.id, &edit).is_err());
        assert_eq!(std::fs::read(path(&c)).unwrap(), before);
    }
    let paused = update(&c, &watch.id, &Fields { enabled: Some(false), ..Default::default() }).unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.mail, watch.mail);
    assert_eq!(get(&c, &plan.id).unwrap(), plan);
}

#[test]
fn replies_edits_never_report_success_for_ignored_changes() {
    let (_dir, c, _p, plan) = accepted();
    let accounts: Vec<Dict> = serde_json::from_value(json!([{"id":"a", "agents":["vie"]}])).unwrap();
    crate::mailbox::of(&c).write(&accounts).unwrap();
    let original = Fields {
        name: Some("Replies".into()), kind: Some(MAIL.into()), prompt: Some("Check.".into()),
        mail: Some(MailFilter { account: "a".into(), ..Default::default() }), ..Default::default()
    };
    let watch = create(&c, "vie", &original, REPLIES).unwrap();
    let before = std::fs::read(path(&c)).unwrap();
    for body in [
        json!({"name":"Other"}), json!({"prompt":"Other."}), json!({"kind":LINK}),
        json!({"budget_tokens":watch.budget_tokens + 1}),
        json!({"mail":{"account":"a","from":"elsewhere.test"}}),
        json!({"mail":{"account":"a","words":"other"}}),
        json!({"name":"Replies","prompt":"Check.","mail":{"account":"a","from":"","words":"changed"}}),
    ] {
        let mut edit: Fields = serde_json::from_value(body).unwrap();
        for enabled in [None, Some(false)] {
            edit.enabled = enabled;
            assert!(update(&c, &watch.id, &edit).is_err());
            assert_eq!(std::fs::read(path(&c)).unwrap(), before);
        }
    }
    let echo = Fields { enabled: Some(false), budget_tokens: Some(watch.budget_tokens), ..original };
    let paused = update(&c, &watch.id, &echo).unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.mail, watch.mail);
    let resumed = update(&c, &watch.id, &Fields { enabled: Some(true), ..Default::default() }).unwrap();
    assert!(resumed.enabled);
    assert_eq!(resumed.name, watch.name);
    assert_eq!(resumed.prompt, watch.prompt);
    assert_eq!(get(&c, &plan.id).unwrap(), plan);
}

#[test]
fn suspended_mail_requires_a_grant_and_waits_for_a_verified_owner_before_claim() {
    use crate::triggers_mail::offer_checked;
    let (dir, c, _p, t) = accepted();
    let file = dir.path().join("plans.json");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    let mail = Event {
        kind: MAIL.into(), from: "TAP <x@flytap.com>".into(), message_id: "one".into(),
        text: "private".into(), ..Default::default()
    };
    assert!(enqueue_checked(&c, &t.id, mail.clone(), Some(&t)).is_err());
    assert!(enqueue(&c, &t.id, headers_of(&mail)).is_err());
    let other = Event { from: "x@unknown.example".into(), ..headers_of(&mail) };
    assert!(enqueue_checked(&c, &t.id, other, Some(&t)).is_err());
    assert_eq!(offer_checked(&c, "a", &mail), Ok(1));
    let waiting = existing(&c).unwrap().triggers.remove(0);
    assert_eq!(waiting.pending.len(), 1);
    assert!(waiting.pending[0].text.is_empty());
    assert!(!claim(&c, &waiting, &waiting.pending).unwrap());

    let accounts = crate::mailbox::of(&c).read().unwrap();
    crate::mailbox::of(&c).write(&[]).unwrap();
    let next = Event { message_id: "two".into(), ..mail };
    assert_eq!(offer_checked(&c, "a", &next), Ok(0));
    std::fs::write(file, bytes).unwrap();
    assert!(!claim(&c, &waiting, &waiting.pending).unwrap());
    crate::mailbox::of(&c).write(&accounts).unwrap();
    assert!(claim(&c, &waiting, &waiting.pending).unwrap());
    assert!(!claim(&c, &waiting, &waiting.pending).unwrap());
    assert!(get(&c, &t.id).unwrap().pending.is_empty());
}
