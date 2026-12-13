use super::*;
use crate::profile_files::FAIL_FOLDER_SYNC;
use crate::triggers::{self, Event, Trigger};

fn card() -> Plan {
    let now = py::time_time();
    serde_json::from_value(json!({
        "id": "p", "agent": "vie", "kind": "trip", "title": "Lisbonne", "city": "", "zone": "UTC",
        "made": now, "state": WAITING, "watch": [{"name": "TAP", "domain": "flytap.com"}],
        "moments": [{"id": "m", "at": now + 3600.0, "zone": "UTC", "what": "Vol", "say": "Départ"}]
    })).unwrap()
}

// Old plans have no back-reference on the trigger. Keep the existing header test
// on that format, including an omitted optional end.
pub(crate) fn legacy_owner(config: &Config, id: &str) {
    let mut plan = card();
    plan.state = SET.into();
    plan.trigger = Some(id.into());
    change(config, |s| s.plans.push(plan));
}

fn fixture() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::with_key("test");
    c.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
    c.agents.insert("vie".into(), AgentConfig { name: "vie".into(), ..Default::default() });
    let account: Dict = serde_json::from_value(json!({"id": "a", "agents": ["vie"]})).unwrap();
    crate::mailbox::of(&c).write(&[account]).unwrap();
    change(&c, |s| s.plans.push(card()));
    (dir, c)
}

// Skip the only moment so the next registry fault can target the watch or
// the plan itself without the routine registry consuming it first.
fn decide(c: &Config, yes: bool) -> io::Result<Option<Answer>> {
    try_answer(c, "vie", "p", yes, &["m".into()], "", py::time_time())
}

pub(crate) fn accepted() -> (tempfile::TempDir, Config, Plan, Trigger) {
    let (dir, c) = fixture();
    assert!(matches!(decide(&c, true), Ok(Some(Answer::Set { watch: Some(true), .. }))));
    let p = get(&c, "p").unwrap();
    let t = triggers::get(&c, p.trigger.as_ref().unwrap()).unwrap();
    assert!(t.enabled);
    assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (true, false));
    (dir, c, p, t)
}

pub(crate) fn cancel(c: &Config, p: &Plan) -> bool {
    remove(c, p)
}

#[test]
fn visible_but_unconfirmed_creation_is_inert_even_without_a_saved_id() {
    let (_dir, c) = fixture();
    change(&c, |s| s.plans[0].state = SET.into());
    FAIL_FOLDER_SYNC.set(true);
    assert!(watch_trigger(&c, &get(&c, "p").unwrap()).is_none());
    let raw = triggers::try_change(&c, |s| s.triggers.clone()).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (false, false));
    assert!(!raw[0].enabled);
}

#[test]
fn uncertain_stage_cannot_leave_a_live_watch() {
    let (_dir, c) = fixture();
    FAIL_FOLDER_SYNC.set(true);
    assert!(matches!(decide(&c, true), Ok(Some(Answer::Set { watch: Some(false), .. }))));
    assert_eq!(get(&c, "p").unwrap().trigger, None);
    let raw = triggers::try_change(&c, |s| s.triggers.clone()).unwrap();
    assert_eq!(raw.len(), 1);
    assert!(!raw[0].enabled);
    assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (false, false));
    assert!(triggers::enqueue(&c, &raw[0].id, Event::default()).is_err());
    let on = triggers::Fields { enabled: Some(true), ..Default::default() };
    assert!(triggers::update(&c, &raw[0].id, &on).is_err());
}

#[test]
fn decline_and_failed_publication_never_enable_a_stage() {
    let (_dir, c) = fixture();
    let staged = watch_trigger(&c, &get(&c, "p").unwrap()).unwrap();
    assert!(!triggers::enable_plan_watch(&c, "p", &staged).unwrap());
    crate::profile_files::FAIL_FILE_SYNC.set(true);
    assert!(try_change(&c, |s| {
        s.plans[0].state = SET.into();
        s.plans[0].trigger = Some(staged.id.clone());
    }).is_err());
    assert!(matches!(decide(&c, false), Ok(Some(Answer::Declined))));
    assert!(get(&c, "p").is_none());
    assert_eq!(load(&c).declined.len(), 1);
    assert!(!triggers::enable_plan_watch(&c, "p", &staged).unwrap());
    assert!(!triggers::get(&c, &staged.id).unwrap().enabled);
}

#[test]
fn final_sync_failure_can_only_expose_a_linked_watch() {
    let (_dir, c) = fixture();
    let staged = watch_trigger(&c, &get(&c, "p").unwrap()).unwrap();
    try_change(&c, |s| {
        s.plans[0].state = SET.into();
        s.plans[0].trigger = Some(staged.id.clone());
    }).unwrap();
    FAIL_FOLDER_SYNC.set(true);
    let error = triggers::enable_plan_watch(&c, "p", &staged).unwrap_err();
    assert!(crate::routines::unconfirmed_rename(&error));
    assert!(triggers::get(&c, &staged.id).unwrap().enabled);
    assert!(remove(&c, &get(&c, "p").unwrap()));
    assert!(triggers::get(&c, &staged.id).is_none());
}

#[test]
fn unconfirmed_removal_with_a_visible_trigger_withholds_mail() {
    let (_dir, c, plan, t) = accepted();
    FAIL_FOLDER_SYNC.set(true);
    assert!(!remove(&c, &plan));
    assert!(get(&c, "p").is_none());
    assert!(triggers::try_change(&c, |s| s.triggers[0].enabled).unwrap());
    assert!(!triggers::get(&c, &t.id).unwrap().enabled);
    assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (false, false));
    assert!(crate::triggers_mail::needed(&c).is_empty());
    assert!(!triggers::alert_allowed(&c, "vie", &t.id).unwrap());
}

#[test]
fn cancellation_never_deletes_an_unrelated_trigger() {
    let (_dir, c, plan, t) = accepted();
    triggers::try_change(&c, |s| {
        s.triggers[0].by = "person".into();
        s.triggers[0].watch_plan = None;
    }).unwrap();
    assert!(remove(&c, &plan));
    assert!(triggers::get(&c, &t.id).unwrap().enabled);
    assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (true, true));
}

#[test]
fn an_unresolved_move_suspends_the_watch_without_permanently_revoking_it() {
    let (_dir, c, p, t) = accepted();
    change(&c, |s| {
        s.moving.insert(p.id.clone(), PendingMove {
            event: EventRef::default(), registry_start: 10.0, target: 20.0, before: Clocks::new(),
        });
    });
    assert!(!triggers::still_allowed(&c, c.agent(Some("vie")).unwrap(), &t));
    assert!(triggers::alert_allowed(&c, "vie", &t.id).is_err());
    change(&c, |s| s.moving.clear());
    assert!(triggers::still_allowed(&c, c.agent(Some("vie")).unwrap(), &t));
}
