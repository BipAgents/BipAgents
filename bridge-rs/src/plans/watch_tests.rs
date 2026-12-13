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

fn new_mail() -> Event {
    Event {
        kind: triggers::MAIL.into(), from: "TAP <x@flytap.com>".into(), subject: "Gate".into(),
        message_id: "<gate@flytap.com>".into(), mail_ref: "a|INBOX|8".into(), text: "private".into(),
        ..Default::default()
    }
}

#[test]
fn mail_cursor_waits_for_a_move_and_retries_once() {
    use crate::triggers_mail::{mail_scope, offer_checked};
    let (_dir, c, p, t) = accepted();
    let mail = new_mail();
    assert_eq!(mail_scope(&c, "a"), Ok((true, false)));
    try_change(&c, |s| {
        s.moving.insert(p.id.clone(), PendingMove {
            event: EventRef::default(), registry_start: 10.0, target: 20.0, before: Clocks::new(),
        });
    }).unwrap();
    assert!(!triggers::get(&c, &t.id).unwrap().enabled);
    assert!(!triggers::load(&c).triggers[0].enabled);
    assert!(crate::triggers_mail::needed(&c).is_empty());
    assert!(offer_checked(&c, "a", &mail).is_err()); // move started after scope
    assert!(mail_scope(&c, "a").is_err());
    assert_eq!(triggers::try_change(&c, |s| s.triggers.clone()).unwrap(), vec![t.clone()]);

    try_change(&c, |s| s.moving.clear()).unwrap();
    assert_eq!(mail_scope(&c, "a"), Ok((true, false)));
    assert_eq!(offer_checked(&c, "a", &mail), Ok(1));
    assert_eq!(offer_checked(&c, "a", &mail), Ok(0));
    let stored = triggers::get(&c, &t.id).unwrap();
    assert_eq!((stored.events_total, stored.pending.len()), (1, 1));
    assert_eq!(stored.pending[0].from, "x@flytap.com");
    assert!(stored.pending[0].text.is_empty());

    // A readable registry with no owner is a refusal, even with a residual trigger.
    try_change(&c, |s| s.plans.clear()).unwrap();
    assert_eq!(mail_scope(&c, "a"), Ok((false, false)));
    assert_eq!(offer_checked(&c, "a", &Event { message_id: "other".into(), ..mail }), Ok(0));
    assert_eq!(triggers::get(&c, &t.id).unwrap().events_total, 1);
}

#[test]
fn mail_cursor_checks_all_watches_of_just_this_account_before_offering() {
    use crate::triggers_mail::{mail_scope, offer_checked};
    let (dir, c, _p, t) = accepted();
    let accounts = serde_json::from_value::<Vec<Dict>>(json!([
        {"id":"a","agents":["vie"]}, {"id":"b","agents":["vie"]}
    ])).unwrap();
    crate::mailbox::of(&c).write(&accounts).unwrap();
    let ordinary = |id: &str| Trigger {
        id: id.into(), agent: "vie".into(), by: "person".into(), enabled: true, kind: triggers::MAIL.into(),
        mail: Some(triggers::MailFilter { account: id.into(), ..Default::default() }), ..Default::default()
    };
    triggers::try_change(&c, |s| {
        s.triggers.insert(0, ordinary("a")); // whole text requested before the uncertain watch
        s.triggers.push(ordinary("b"));
    }).unwrap();
    let file = dir.path().join("plans.json");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    assert!(mail_scope(&c, "a").is_err());
    assert!(offer_checked(&c, "a", &new_mail()).is_err());
    assert_eq!(triggers::get(&c, "a").unwrap().events_total, 0);
    assert!(!triggers::get(&c, &t.id).unwrap().enabled);
    std::fs::remove_file(&file).unwrap();
    assert!(mail_scope(&c, "a").is_err());
    assert!(offer_checked(&c, "a", &new_mail()).is_err());
    assert_eq!(mail_scope(&c, "b"), Ok((true, true)));
    let other = Event { mail_ref: "b|INBOX|8".into(), ..new_mail() };
    assert_eq!(offer_checked(&c, "b", &other), Ok(1));
    assert_eq!(mail_scope(&c, "unused"), Ok((false, false)));
    std::fs::write(file, bytes).unwrap();
    assert_eq!(mail_scope(&c, "a"), Ok((true, true)));
    assert_eq!(offer_checked(&c, "a", &new_mail()), Ok(2));
    assert_eq!(offer_checked(&c, "a", &new_mail()), Ok(0));
    assert_eq!(triggers::get(&c, "a").unwrap().pending[0].text, "private");
    assert!(triggers::get(&c, &t.id).unwrap().pending[0].text.is_empty());
}

// Independent of the write fault: target a particular read, including the
// last authorization under the trigger lock after another watch has queued.
thread_local! {
    pub(crate) static FAIL_WATCH_SYNC_ON: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn before_watch_sync() -> io::Result<()> {
    let n = FAIL_WATCH_SYNC_ON.get();
    if n > 0 {
        FAIL_WATCH_SYNC_ON.set(n - 1);
        if n == 1 {
            return Err(io::Error::other("injected watch directory sync failure"));
        }
    }
    Ok(())
}

#[test]
fn mail_cursor_retries_a_partial_offer_after_the_locked_check_fails() {
    use crate::triggers_mail::{mail_scope, offer_checked};
    let (_dir, c, _p, t) = accepted();
    let mut ordinary = t.clone();
    ordinary.id = "ordinary".into();
    ordinary.by = "person".into();
    ordinary.watch_plan = None;
    triggers::try_change(&c, |s| s.triggers.insert(0, ordinary)).unwrap();
    let mail = new_mail();
    assert_eq!(mail_scope(&c, "a"), Ok((true, true)));
    FAIL_WATCH_SYNC_ON.set(2); // offer succeeds, enqueue fails
    let error = offer_checked(&c, "a", &mail).unwrap_err();
    assert_eq!(FAIL_WATCH_SYNC_ON.get(), 0);
    assert_eq!(error, triggers::storage_error(io::Error::other("unavailable")));
    assert_eq!(triggers::get(&c, "ordinary").unwrap().events_total, 1);
    assert_eq!(triggers::get(&c, &t.id).unwrap(), t);
    assert_eq!(offer_checked(&c, "a", &mail), Ok(1));
    assert_eq!(offer_checked(&c, "a", &mail), Ok(0));
    for row in triggers::load(&c).triggers {
        assert_eq!((row.events_total, row.pending.len()), (1, 1));
    }
}

#[test]
fn mail_cursor_ignores_disabled_watches_and_respects_revoked_access() {
    use crate::triggers_mail::{mail_scope, offer_checked};
    let (dir, c, _p, t) = accepted();
    crate::mailbox::of(&c).write(&[]).unwrap();
    assert_eq!(mail_scope(&c, "a"), Ok((false, false)));
    assert_eq!(offer_checked(&c, "a", &new_mail()), Ok(0));
    assert!(triggers::get(&c, &t.id).unwrap().pending.is_empty());

    let account: Dict = serde_json::from_value(json!({"id":"a","agents":["vie"]})).unwrap();
    crate::mailbox::of(&c).write(&[account]).unwrap();
    triggers::try_change(&c, |s| {
        s.triggers[0].enabled = false;
        s.triggers.push(Trigger {
            id: "replies".into(), by: triggers::REPLIES.into(), watch_plan: None, ..t
        });
    }).unwrap();
    std::fs::write(dir.path().join("plans.json"), "{").unwrap();
    assert_eq!(mail_scope(&c, "a"), Ok((true, false)));
    std::fs::remove_file(dir.path().join("triggers.json")).unwrap();
    assert!(offer_checked(&c, "a", &new_mail()).is_err());
    assert_eq!(mail_scope(&c, "a"), Ok((false, false))); // rules alone need no registry
}
