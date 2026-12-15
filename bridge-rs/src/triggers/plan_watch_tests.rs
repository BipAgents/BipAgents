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

fn plan_email(n: usize) -> Event {
    Event {
        kind: MAIL.into(), from: "TAP <x@flytap.com>".into(), message_id: format!("flight-{n}"),
        subject: format!("Flight {n}"), text: "private".into(), ..Default::default()
    }
}

#[test]
fn suspended_plan_reports_the_51st_email_once_and_resumes_in_order() {
    use crate::triggers_mail::offer_checked;
    let (dir, c, _p, t) = accepted();
    let file = dir.path().join("plans.json");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    for n in 1..=50 {
        assert_eq!(offer_checked(&c, "a", &plan_email(n)), Ok(1));
    }
    assert!(get(&c, &t.id).unwrap().runs.is_empty());
    assert_eq!(offer_checked(&c, "a", &plan_email(51)), Ok(1));
    let full = get(&c, &t.id).unwrap();
    assert_eq!(full.runs.len(), 1);
    let line = &full.runs[0].message;
    assert!(line.to_lowercase().contains("e-mail") && !line.contains(|c: char| c.is_ascii_digit()));
    assert_eq!(autonomous_item(&c, &full)["last_run"]["error"], *line);
    assert_eq!(view(&c, &full)["runs"][0]["message"], *line);
    assert_eq!(offer_checked(&c, "a", &plan_email(52)), Ok(1));
    assert_eq!(offer_checked(&c, "a", &plan_email(51)), Ok(0));
    let waiting = get(&c, &t.id).unwrap();
    assert_eq!(waiting.runs, full.runs);
    assert_eq!(waiting.pending.len(), 50);
    assert_eq!(waiting.dropped, 0);
    assert_eq!(view(&c, &waiting)["pending"], 52);
    assert!(!claim(&c, &waiting, &waiting.pending).unwrap());
    assert!(!std::fs::read_to_string(path(&c)).unwrap().contains("private"));

    std::fs::write(file, bytes).unwrap();
    let mut delivered = Vec::new();
    for _ in 0..6 {
        let mut live = get(&c, &t.id).unwrap();
        let events: Vec<_> = live.pending.iter().take(c.triggers.events_per_run).cloned().collect();
        assert!(claim(&c, &live, &events).unwrap());
        assert!(mark_mail_start(&c, c.agent(Some("vie")).unwrap(), &mut live, &events).unwrap());
        delivered.extend(events.iter().map(|e| e.message_id.clone()));
        record(&c, &live, RunRecord { ok: true, events: events.len(), ..Default::default() });
    }
    assert_eq!(delivered, (1..=52).map(|n| plan_email(n).message_id).collect::<Vec<_>>());
    let done = get(&c, &t.id).unwrap();
    assert_eq!(pending_count(&done), 0);
    assert_eq!(done.runs.iter().filter(|r| !r.ok).count(), 1);
    assert_eq!(offer_checked(&c, "a", &plan_email(1)), Ok(0));
}

#[test]
fn suspended_plan_reports_actual_losses_once_when_the_reserve_fills() {
    let (dir, mut c, _p, t) = accepted();
    c.triggers.pending_max = 2;
    std::fs::write(dir.path().join("plans.json"), "{").unwrap();
    for n in 1..=6 {
        assert_eq!(crate::triggers_mail::offer_checked(&c, "a", &plan_email(n)), Ok(1));
    }
    let full = get(&c, &t.id).unwrap();
    assert_eq!(full.runs.len(), 1);
    assert_eq!(full.dropped, 2);
    assert_eq!(pending_count(&full), 4);
    assert_eq!(full.runs[0].message, "Les e-mails les plus anciens n’ont pas été lus.");
    assert_eq!(full.pending[0].message_id, "flight-3");
    mailbox_gone(&c, "a");
    assert_eq!(pending_count(&get(&c, &t.id).unwrap()), 0);
}

#[test]
fn suspended_plan_recovery_keeps_the_oldest_email_after_a_failed_start() {
    let (dir, mut c, _p, t) = accepted();
    c.triggers.pending_max = 2;
    let file = dir.path().join("plans.json");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    for n in 1..=3 {
        assert_eq!(crate::triggers_mail::offer_checked(&c, "a", &plan_email(n)), Ok(1));
    }
    std::fs::write(file, bytes).unwrap();
    let prior = get(&c, &t.id).unwrap();
    assert!(claim(&c, &prior, &prior.pending[..1]).unwrap());
    assert!(recover_mail(&c, &get(&c, &t.id).unwrap()).unwrap());
    let restored = get(&c, &t.id).unwrap();
    assert_eq!(restored.pending[0].message_id, "flight-1");
    assert_eq!(pending_count(&restored), 3);
    assert_eq!(restored.runs.len(), 1);
    assert_eq!(restored.dropped, 0);
}

#[test]
fn backlog_notices_are_short_and_plain_in_each_language() {
    for lang in ["fr", "en", "de", "es"] {
        assert_ne!(backlog_notice(lang, false), backlog_notice(lang, true));
        for lost in [false, true] {
            let line = backlog_notice(lang, lost);
            assert!(line.to_lowercase().contains("e-mail"), "{line}");
            assert!(line.chars().count() < 60 && !line.contains(|c: char| c.is_ascii_digit() || c == '\n'), "{line}");
        }
    }
}

#[test]
fn a_pre_upgrade_drop_is_reported_once_even_if_the_claim_is_recovered() {
    let (_dir, c, _p, t) = accepted();
    assert_eq!(crate::triggers_mail::offer_checked(&c, "a", &plan_email(1)), Ok(1));
    change(&c, |s| s.triggers[0].dropped = 1);
    let watch = get(&c, &t.id).unwrap();
    assert!(claim(&c, &watch, &watch.pending).unwrap());
    let held = get(&c, &t.id).unwrap();
    assert_eq!(held.runs.len(), 1);
    assert!(recover_mail(&c, &held).unwrap());
    let recovered = get(&c, &t.id).unwrap();
    assert!(claim(&c, &recovered, &recovered.pending).unwrap());
    assert_eq!(get(&c, &t.id).unwrap().runs, held.runs);
}
