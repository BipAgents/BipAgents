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
    assert!(triggers::enqueue(&c, &raw[0].id, Event::default()).is_err());
    let on = triggers::Fields { enabled: Some(true), ..Default::default() };
    assert!(triggers::update(&c, &raw[0].id, &on).is_err());
}

#[test]
fn uncertain_stage_cannot_leave_a_live_watch() {
    let (_dir, c) = fixture();
    FAIL_FOLDER_SYNC.set(true);
    assert!(matches!(decide(&c, true), Ok(Some(Answer::Set { watch: Some(false), .. }))));
    assert_eq!(get(&c, "p").unwrap().trigger, None);
    let raw = triggers::try_change(&c, |s| s.triggers.clone()).unwrap();
    assert!(raw.is_empty());
    assert_eq!(crate::triggers_mail::mail_scope(&c, "a").unwrap(), (false, false));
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
    assert!(triggers::get(&c, &staged.id).is_none());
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

fn raw(c: &Config) -> Vec<Trigger> {
    triggers::try_change(c, |s| s.triggers.clone()).unwrap()
}

fn interrupt(c: &Config) -> Trigger {
    let t = watch_trigger(c, &get(c, "p").unwrap()).unwrap();
    assert!(!t.enabled);
    t
}

#[test]
fn retry_at_twenty_reuses_the_stage_and_preserves_every_other_slot() {
    let (_dir, c) = fixture();
    let staged = interrupt(&c);
    triggers::try_change(&c, |s| {
        for i in 1..triggers::MAX_PER_AGENT {
            s.triggers.push(Trigger {
                id: format!("other{i}"), agent: "vie".into(), by: "person".into(), ..Default::default()
            });
        }
    }).unwrap();
    let mut before = raw(&c);
    assert_eq!(before.len(), 20);
    assert!(matches!(decide(&c, true), Ok(Some(Answer::Set { watch: Some(true), .. }))));
    assert_eq!(get(&c, "p").unwrap().trigger, Some(staged.id));
    before[0].enabled = true;
    assert_eq!(raw(&c), before);
    assert!(decide(&c, true).unwrap().is_none());
    assert_eq!(raw(&c), before);
}

#[test]
fn repeated_failed_publications_keep_one_disabled_id_until_a_fresh_yes() {
    let (_dir, c) = fixture();
    let staged = interrupt(&c);
    for _ in 0..=triggers::MAX_PER_AGENT {
        // With no new trigger write this fault reaches plans.json.
        crate::profile_files::FAIL_FILE_SYNC.set(true);
        assert!(decide(&c, true).is_err());
        assert_eq!(get(&c, "p").unwrap().state, WAITING);
        assert_eq!(raw(&c), vec![staged.clone()]);
        assert!(!watch_ready(&c, &staged).unwrap());
    }
    assert!(matches!(decide(&c, true), Ok(Some(Answer::Set { watch: Some(true), .. }))));
    assert_eq!(get(&c, "p").unwrap().trigger, Some(staged.id));
    assert_eq!(raw(&c).len(), 1);
}

#[test]
fn uncertain_plan_publication_never_reclaims_or_reactivates_the_visible_link() {
    let (_dir, c) = fixture();
    let waiting = get(&c, "p").unwrap();
    let staged = interrupt(&c);
    FAIL_FOLDER_SYNC.set(true);
    let Err(e) = decide(&c, true) else { panic!("expected unconfirmed plan") };
    assert!(crate::routines::unconfirmed_rename(&e));
    let set = get(&c, "p").unwrap();
    assert_eq!(set.state, SET);
    assert_eq!(set.trigger.as_ref(), Some(&staged.id));
    assert!(decide(&c, true).unwrap().is_none());
    assert!(decide(&c, false).unwrap().is_none());
    assert!(!remove(&c, &waiting));
    assert_eq!(raw(&c), vec![staged]);
}

#[test]
fn retry_collapses_only_proven_duplicates() {
    let (_dir, c) = fixture();
    let first = interrupt(&c);
    let _second = interrupt(&c);
    let legacy = interrupt(&c);
    triggers::try_change(&c, |s| s.triggers[2].watch_plan = None).unwrap();
    let old = raw(&c)[2].clone();
    assert_eq!(old.id, legacy.id);
    assert!(matches!(decide(&c, true), Ok(Some(Answer::Set { watch: Some(true), .. }))));
    assert_eq!(raw(&c), vec![Trigger { enabled: true, ..first }, old]);
}

#[test]
fn expiration_cleans_interrupted_and_unlinked_failed_watches() {
    for state in [WAITING, SET] {
        let (_dir, c) = fixture();
        let _staged = interrupt(&c);
        change(&c, |s| {
            let p = &mut s.plans[0];
            p.state = state.into();
            p.moments[0].at = 1.0;
            p.ends = 2.0;
        });
        let p = get(&c, "p").unwrap();
        assert!(lapsed(&p, 3.0) || over(&p, 3.0));
        assert!(remove(&c, &p));
        assert!(raw(&c).is_empty());
    }
}

#[test]
fn decline_retries_a_failed_cleanup_without_losing_proof() {
    let (_dir, c) = fixture();
    let staged = interrupt(&c);
    crate::profile_files::FAIL_FILE_SYNC.set(true);
    assert!(decide(&c, false).is_err());
    assert_eq!(raw(&c), vec![staged]);
    assert_eq!(get(&c, "p").unwrap().state, WAITING);
    FAIL_FOLDER_SYNC.set(true);
    let Err(e) = decide(&c, false) else { panic!("expected unconfirmed cleanup") };
    assert!(crate::routines::unconfirmed_rename(&e));
    assert!(raw(&c).is_empty());
    assert_eq!(get(&c, "p").unwrap().state, WAITING);
    assert!(matches!(decide(&c, false), Ok(Some(Answer::Declined))));
    assert_eq!(load(&c).declined.len(), 1);
}

#[test]
fn decline_preserves_raw_active_linked_foreign_edited_and_ambiguous_rows() {
    let (_dir, c) = fixture();
    let original = interrupt(&c);
    let mut others = Vec::new();
    let variants: &[fn(&mut Trigger)] = &[
        |t| t.enabled = true,
        |t| t.agent = "other".into(),
        |t| t.by = "person".into(),
        |t| t.kind = triggers::LINK.into(),
        |t| t.watch_plan = None,
        |t| t.watch_plan = Some("other".into()),
        |t| t.mail.as_mut().unwrap().account = "b".into(),
        |t| t.mail.as_mut().unwrap().from = "other.example".into(),
        |t| t.mail.as_mut().unwrap().words = "delay".into(),
        |t| t.mail_epoch = Some("changed".into()),
        |t| t.updated += 1.0,
        |t| t.prompt.push('!'),
        |t| t.name.push('!'),
        |t| t.card = Some(Default::default()),
        |t| t.pending.push(Event::default()),
        |t| t.seen.push("old".into()),
        |t| t.events_total = 1,
        |t| { t.other.insert("future".into(), json!(true)); },
        |_| {}, // linked from another plan
    ];
    for (i, vary) in variants.iter().enumerate() {
        let mut row = original.clone();
        row.id = format!("g{i:012x}");
        vary(&mut row);
        others.push(row);
    }
    let mut owner = card();
    owner.id = "other".into();
    owner.agent = "other".into();
    owner.trigger = Some(others.last().unwrap().id.clone());
    change(&c, |s| s.plans.push(owner));
    triggers::try_change(&c, |s| s.triggers.extend(others.clone())).unwrap();
    assert!(!triggers::get(&c, &others[0].id).unwrap().enabled); // projection
    assert!(matches!(decide(&c, false), Ok(Some(Answer::Declined))));
    assert_eq!(raw(&c), others);
}

#[test]
fn duplicate_plan_ids_and_missing_mailbox_proof_do_not_authorize_cleanup() {
    for duplicate in [false, true] {
        let (_dir, c) = fixture();
        let staged = interrupt(&c);
        if duplicate {
            change(&c, |s| s.plans.push(card()));
            assert!(decide(&c, true).is_err());
        } else {
            crate::mailbox::of(&c).write(&[]).unwrap();
        }
        assert!(matches!(decide(&c, false), Ok(Some(Answer::Declined))));
        assert_eq!(raw(&c), vec![staged]);
    }
}

#[test]
fn interrupted_watch_and_confirmed_moment_resume_only_the_identical_batch() {
    let (_dir, c) = fixture();
    change(&c, |s| s.plans[0].moments[0].offer = Some(json!({})));
    let p = get(&c, "p").unwrap();
    let m = &p.moments[0];
    let mut r = crate::routines::said(
        &c, "vie", &format!("{} · {}", p.title, m.what), crate::routines::Schedule::Once { at: m.at },
        &m.what, false, Some("p"), None, Some(1), py::time_time(),
    );
    r.id.insert_str(0, MOMENT_PREFIX);
    crate::routines::insert_plan(&c, "p", vec![r.clone()], |_| false).unwrap();
    let staged = interrupt(&c);
    assert!(decide(&c, true).is_err()); // removing the selected moment cannot bless the old batch
    let retry = || try_answer(&c, "vie", "p", true, &[], "", py::time_time());
    crate::routines::change(&c, |b| b.routines[0].enabled = false).unwrap();
    assert!(retry().is_err());
    assert_eq!(raw(&c), vec![staged.clone()]);
    assert!(!moment_allowed(&c, &r));
    crate::routines::change(&c, |b| b.routines[0].enabled = true).unwrap();
    assert!(matches!(retry(), Ok(Some(Answer::Set { kept: 1, watch: Some(true), .. }))));
    let set = get(&c, "p").unwrap();
    assert_eq!(set.trigger, Some(staged.id));
    assert_eq!(set.routines, vec![r.id.clone()]);
    assert_eq!(set.moments[0].routine.as_ref(), Some(&r.id));
    assert_eq!(crate::routines::existing(&c).unwrap().routines, vec![r]);
}

#[test]
fn full_quota_without_a_proven_stage_never_borrows_a_slot() {
    let (_dir, c) = fixture();
    triggers::change(&c, |s| {
        for i in 0..triggers::MAX_PER_AGENT {
            s.triggers.push(Trigger {
                id: format!("other{i}"), agent: "vie".into(), by: "person".into(), ..Default::default()
            });
        }
    });
    let before = raw(&c);
    assert!(matches!(decide(&c, true), Ok(Some(Answer::Set { watch: Some(false), .. }))));
    assert_eq!(raw(&c), before);
    assert_eq!(get(&c, "p").unwrap().trigger, None);
}

#[test]
fn unreadable_stage_registry_keeps_the_waiting_proof_for_retry() {
    let (dir, c) = fixture();
    let staged = interrupt(&c);
    let file = dir.path().join("triggers.json");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    assert!(decide(&c, true).is_err());
    assert!(decide(&c, false).is_err());
    assert!(!remove(&c, &get(&c, "p").unwrap()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{");
    assert_eq!(get(&c, "p").unwrap().state, WAITING);
    std::fs::write(file, bytes).unwrap();
    assert_eq!(raw(&c), vec![staged]);
    assert!(matches!(decide(&c, false), Ok(Some(Answer::Declined))));
    assert!(raw(&c).is_empty());
}
