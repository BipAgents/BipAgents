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
