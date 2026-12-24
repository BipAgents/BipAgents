use super::*;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

fn fixture() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::with_key("test");
    c.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
    c.agents.insert("vie".into(), AgentConfig { name: "vie".into(), ..Default::default() });
    (dir, c)
}

fn add(c: &Config, by: &str) -> Result<Trigger, String> {
    let fields = Fields {
        name: Some("Note".into()), kind: Some(LINK.into()), prompt: Some("Note.".into()), ..Default::default()
    };
    create(c, "vie", &fields, by)
}

#[test]
fn first_use_is_not_a_deletion_or_a_write_permission_for_edits() {
    let (_dir, c) = fixture();
    assert!(snapshot(&c).unwrap().triggers.is_empty());
    assert!(alert_allowed(&c, "vie", "g").is_err());
    let refused: io::Result<()> = try_change(&c, |_| panic!("missing registry"));
    assert!(refused.is_err());
    assert!(!remove(&c, "g"));
    assert!(enqueue(&c, "g", Event::default()).is_err());
    assert!(!path(&c).exists());
    let made = add(&c, "person").unwrap();
    assert_eq!(fs::metadata(path(&c)).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(alert_allowed(&c, "vie", &made.id).unwrap());
    assert!(remove(&c, &made.id));
    assert!(!alert_allowed(&c, "vie", &made.id).unwrap());
}

#[test]
fn unreadable_or_ambiguous_registry_never_runs_the_edit() {
    let (dir, c) = fixture();
    let file = path(&c);
    for bytes in [
        b"".as_slice(), b"{", b"\xff", b"{}", b"[[]]", br#"{"triggers":false}"#,
        br#"{"triggers":[["g","vie"]]}"#, br#"{"triggers":[{}]}"#, br#"{"triggers":[],"triggers":[]}"#,
        br#"{"triggers":[{"id":"g","agent":"a"},{"id":"g","agent":"b"}]}"#,
    ] {
        fs::write(&file, bytes).unwrap();
        let inode = fs::metadata(&file).unwrap().ino();
        let refused: io::Result<()> = try_change(&c, |_| panic!("edited {bytes:?}"));
        assert!(refused.is_err());
        assert_eq!(add(&c, "person").unwrap_err(), UNAVAILABLE);
        assert!(alert_allowed(&c, "vie", "g").is_err());
        assert!(headers_only_session(&c, "vie", "s") && outside_session(&c, "vie", "s"));
        assert!(crate::triggers_mail::mail_scope(&c, "box").is_err());
        assert!(crate::triggers_mail::offer_checked(&c, "box", &Event::default()).is_err());
        assert_eq!(fs::metadata(&file).unwrap().ino(), inode);
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    fs::remove_file(&file).unwrap();
    let target = dir.path().join("target");
    symlink(&target, &file).unwrap();
    assert!(add(&c, "person").is_err() && file.is_symlink() && !target.exists());
    fs::write(&target, br#"{"triggers":[]}"#).unwrap();
    assert!(add(&c, "person").is_err() && file.is_symlink());
    assert_eq!(fs::read(&target).unwrap(), br#"{"triggers":[]}"#);
}

#[test]
fn failed_read_after_metadata_preserves_queue_and_quota() {
    let (_dir, c) = fixture();
    let t = add(&c, "person").unwrap();
    let event = Event { kind: LINK.into(), text: "once".into(), ..Default::default() };
    let before = fs::read(path(&c)).unwrap();
    FAIL_READ.set(true);
    assert_eq!(add(&c, "person").unwrap_err(), UNAVAILABLE);
    FAIL_READ.set(true);
    assert_eq!(enqueue_checked(&c, &t.id, event.clone(), Some(&t)).unwrap_err(), UNAVAILABLE);
    assert!(!HOOK_CALLS.lock().unwrap().contains_key(&t.id));
    assert_eq!(fs::read(path(&c)).unwrap(), before);
    crate::profile_files::FAIL_FILE_SYNC.set(true);
    assert_eq!(enqueue_checked(&c, &t.id, event.clone(), Some(&t)).unwrap_err(), UNAVAILABLE);
    assert!(!HOOK_CALLS.lock().unwrap().contains_key(&t.id));
    let rotated = try_rotate(&c, &t.id).unwrap().unwrap();
    assert!(enqueue_checked(&c, &t.id, event.clone(), Some(&t)).is_err());
    assert!(!HOOK_CALLS.lock().unwrap().contains_key(&t.id));
    assert_eq!(enqueue_checked(&c, &t.id, event, Some(&rotated)), Ok(true));
    assert_eq!(get(&c, &t.id).unwrap().events_total, 1);
}

#[test]
fn older_rows_keep_defaults_and_refusals_keep_the_exact_file() {
    let (_dir, c) = fixture();
    let text = r#" { "version":9, "triggers": [{"id":"g","agent":"vie","kind":"mail","name":"Note","enabled":true,"future":42,
        "prompt":"Note.","mail":{"account":"old"},"pending":[{"id":"before","text":"old"}],"seen":["first"]}] }"#;
    fs::write(path(&c), text).unwrap();
    let inode = fs::metadata(path(&c)).unwrap().ino();
    let old = existing(&c).unwrap().triggers.remove(0);
    assert_eq!(old.pending[0].tries, 0);
    assert!(!old.pending[0].bulk && old.ends.is_none());
    let bad = Fields { name: Some("partial".into()), prompt: Some(String::new()), ..Default::default() };
    assert!(update(&c, "g", &bad).is_err());
    assert!(!remove(&c, "missing"));
    assert!(try_rotate(&c, "g").unwrap().is_none());
    assert_eq!(fs::metadata(path(&c)).unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(path(&c)).unwrap(), text);
    add(&c, "person").unwrap();
    assert_eq!(get(&c, "g").unwrap(), old);
    let restored: Value = serde_json::from_slice(&fs::read(path(&c)).unwrap()).unwrap();
    assert_eq!(restored["version"], 9);
    assert_eq!(restored["triggers"][0]["future"], 42);
}

#[test]
fn file_sync_failure_never_confirms_or_emits_a_card() {
    use crate::profile_files::FAIL_FILE_SYNC;
    let (dir, c) = fixture();
    let t = add(&c, "person").unwrap();
    let proposed = add(&c, "agent").unwrap();
    let card = proposed.card.unwrap().id;
    let before = fs::read(path(&c)).unwrap();
    let args = json!({"action":"create","kind":"link","name":"Other","prompt":"Note."});
    FAIL_FILE_SYNC.set(true);
    let (reply, notice) = call(&c, "vie", args.as_object().unwrap(), false);
    assert_eq!(reply["isError"], true);
    assert!(notice.is_none() && crate::approval_level::lines(&c, Some("vie"), 10).is_empty());
    FAIL_FILE_SYNC.set(true);
    assert!(try_answer(&c, "vie", &card, true).is_err());
    FAIL_FILE_SYNC.set(true);
    assert!(try_answer(&c, "vie", &card, false).is_err());
    FAIL_FILE_SYNC.set(true);
    assert!(!remove(&c, &t.id));
    FAIL_FILE_SYNC.set(true);
    assert!(try_rotate(&c, &t.id).is_err());
    FAIL_FILE_SYNC.set(true);
    assert_eq!(enqueue(&c, &t.id, Event::default()).unwrap_err(), UNAVAILABLE);
    FAIL_FILE_SYNC.set(true);
    let edit = Fields { enabled: Some(false), ..Default::default() };
    assert_eq!(update(&c, &t.id, &edit).unwrap_err(), UNAVAILABLE);
    assert_eq!(fs::read(path(&c)).unwrap(), before);
    assert!(!fs::read_dir(dir.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("bipagents-tmp")));
}

#[test]
fn directory_sync_failure_reports_one_visible_change_without_replay() {
    use crate::profile_files::FAIL_FOLDER_SYNC;
    let (_dir, c) = fixture();
    FAIL_FOLDER_SYNC.set(true);
    assert_eq!(add(&c, "person").unwrap_err(), UNCERTAIN);
    let store = existing(&c).unwrap();
    assert_eq!(store.triggers.len(), 1);
    let t = &store.triggers[0];
    let mut calls = 0;
    FAIL_FOLDER_SYNC.set(true);
    let err = try_change(&c, |s| {
        calls += 1;
        s.triggers[0].events_total += 1;
    }).unwrap_err();
    assert!(crate::routines::unconfirmed_rename(&err));
    assert_eq!(storage_http(err).status.as_u16(), 503);
    assert_eq!((calls, get(&c, &t.id).unwrap().events_total), (1, 1));
    FAIL_FOLDER_SYNC.set(true);
    assert_eq!(enqueue(&c, &t.id, Event::default()).unwrap_err(), UNCERTAIN);
    assert_eq!(get(&c, &t.id).unwrap().pending.len(), 1);
}

#[test]
fn a_failed_or_revoked_retry_cannot_report_requeue() {
    let (_dir, c) = fixture();
    let t = add(&c, "person").unwrap();
    let items = [Event { id: "queued".into(), ..Default::default() }];
    crate::profile_files::FAIL_FILE_SYNC.set(true);
    assert!(put_back(&c, &t, &items, 0, "offline").is_none());
    update(&c, &t.id, &Fields { enabled: Some(false), ..Default::default() }).unwrap();
    assert!(put_back(&c, &t, &items, 0, "offline").is_none());
    assert!(!still_allowed(&c, c.agent(Some("vie")).unwrap(), &t));
    assert!(get(&c, &t.id).unwrap().pending.is_empty());
}

mod mailbox_change {
    use super::*;

    fn grant(c: &Config, allow_a: bool) {
        let agents = if allow_a { vec!["vie"] } else { vec![] };
        let accounts: Vec<Dict> = serde_json::from_value(json!([
            {"id":"a", "agents":agents}, {"id":"b", "agents":["vie"]}
        ])).unwrap();
        crate::mailbox::of(c).write(&accounts).unwrap();
    }

    fn mailbox(account: &str) -> Fields {
        Fields { mail: Some(MailFilter { account: account.into(), ..Default::default() }), ..Default::default() }
    }

    fn watch(c: &Config, by: &str) -> Trigger {
        let fields = Fields {
            name: Some("Note".into()), kind: Some(MAIL.into()), prompt: Some("Note.".into()), ..mailbox("a")
        };
        create(c, "vie", &fields, by).unwrap()
    }

    fn message(account: &str) -> Event {
        Event {
            kind: MAIL.into(), message_id: "<same@example.org>".into(), mail_ref: format!("{account}|INBOX|1"),
            text: format!("private {account}"), ..Default::default()
        }
    }

    #[test]
    fn pending_mail_cannot_follow_an_edit_even_if_both_boxes_are_readable() {
        let (_dir, c) = fixture();
        grant(&c, true);
        let t = watch(&c, "person");
        let plan = watch(&c, crate::plans::MAKER);
        let replies = watch(&c, REPLIES);
        let link = add(&c, "person").unwrap();
        assert_eq!(enqueue_checked(&c, &t.id, message("a"), Some(&t)), Ok(true));
        let before = fs::read(path(&c)).unwrap();
        for enabled in [None, Some(true)] {
            let edit = Fields { enabled, name: Some("partial".into()), ..mailbox(" b ") };
            assert!(update(&c, &t.id, &edit).unwrap_err().contains("mailbox busy"));
            assert_eq!(fs::read(path(&c)).unwrap(), before);
        }
        let mut edit = mailbox(" ");
        edit.mail.as_mut().unwrap().words = "important".into();
        let same = update(&c, &t.id, &edit).unwrap();
        assert_eq!(same.pending[0].mail_ref, "a|INBOX|1");
        assert_eq!(same.mail.as_ref().unwrap().words, "important");
        assert!(alert_allowed(&c, "vie", &t.id).unwrap());
        grant(&c, false);
        assert!(reads_mailbox(&c, "vie", "b"));
        assert!(!claim(&c, &same, &same.pending).unwrap());
        assert!(!alert_allowed(&c, "vie", &t.id).unwrap());
        assert_eq!(get(&c, &t.id).unwrap(), same);
        assert_eq!(get(&c, &plan.id).unwrap(), plan);
        assert_eq!(get(&c, &replies.id).unwrap(), replies);
        assert_eq!(get(&c, &link.id).unwrap(), link);
        assert!(alert_allowed(&c, "vie", &link.id).unwrap());
    }

    #[test]
    fn an_already_claimed_alert_cannot_borrow_b_after_a_is_revoked() {
        let (_dir, c) = fixture();
        grant(&c, true);
        let t = watch(&c, "person");
        assert_eq!(crate::triggers_mail::offer_checked(&c, "a", &message("a")), Ok(1));
        let a = get(&c, &t.id).unwrap();
        assert!(claim(&c, &a, &a.pending).unwrap());
        assert!(alert_allowed(&c, "vie", &a.id).unwrap());
        let held = get(&c, &a.id).unwrap();
        assert!(matches!(&held.mail_claim, Some(MailClaim::Held { .. })));
        assert!(update(&c, &a.id, &mailbox("b")).unwrap_err().contains("pending messages"));
        assert_eq!(get(&c, &a.id).unwrap(), held);
        assert!(alert_allowed(&c, "vie", &a.id).unwrap());
        // Restore an active watch with its own authority before revoking A.
        let paused = update(&c, &a.id, &Fields { enabled: Some(false), ..mailbox("b") }).unwrap();
        assert!(!paused.enabled && paused.mail_claim.is_none() && paused.pending.is_empty());
        let b = update(&c, &a.id, &Fields { enabled: Some(true), ..Default::default() }).unwrap();
        assert!(active(&b));
        assert_ne!(b.mail_epoch, a.mail_epoch);
        let current = format!("{}@{}", b.id, b.mail_epoch.as_deref().unwrap());
        assert!(alert_allowed(&c, "vie", &current).unwrap());
        assert!(!alert_allowed(&c, "vie", &a.id).unwrap());
        grant(&c, false);
        assert!(alert_allowed(&c, "vie", &current).unwrap());
        assert!(reads_mailbox(&c, "vie", "b") && !reads_mailbox(&c, "vie", "a"));
        assert_eq!(mailbox_gone(&c, "a"), 0);
        FAIL_READ.set(true);
        assert!(alert_allowed(&c, "vie", &a.id).is_err());
        assert!(!alert_allowed(&c, "vie", &a.id).unwrap());
        assert_eq!(b.id, a.id);
        assert_eq!(crate::triggers_mail::offer_checked(&c, "b", &message("b")), Ok(1));
        let now = get(&c, &b.id).unwrap();
        assert_eq!(now.pending.len(), 1);
        assert_eq!(now.pending[0].text, "private b");
        assert!(claim(&c, &now, &now.pending).unwrap());
    }

    #[test]
    fn switch_waits_for_the_running_turn_and_changes_session_with_the_mailbox() {
        let (_dir, c) = fixture();
        grant(&c, true);
        let t = watch(&c, "person");
        try_change(&c, |store| {
            let slot = &mut store.triggers[0];
            slot.session = "old".into();
            slot.session_day = "today".into();
            slot.fired.push(12.0);
            slot.dropped = 2;
        }).unwrap();
        let before = fs::read(path(&c)).unwrap();
        assert!(RUNNING.lock().unwrap().insert(t.id.clone()));
        let running = Running(t.id.clone());
        assert!(update(&c, &t.id, &mailbox("b")).is_err());
        drop(running);
        assert_eq!(fs::read(path(&c)).unwrap(), before);
        crate::profile_files::FAIL_FOLDER_SYNC.set(true);
        assert_eq!(update(&c, &t.id, &mailbox("b")).unwrap_err(), UNCERTAIN);
        let visible = get(&c, &t.id).unwrap();
        assert_eq!(visible.mail.as_ref().unwrap().account, "b");
        assert!(visible.session.is_empty() && visible.session_day.is_empty());
        assert_eq!(visible.dropped, 0);
        assert_eq!(visible.fired, [12.0]);
        assert!(!alert_allowed(&c, "vie", &t.id).unwrap());
    }

    #[test]
    fn unconfirmed_mail_cannot_follow_a_switch_or_confirm_the_next_mailbox() {
        use crate::profile_files::FAIL_FOLDER_SYNC;
        let (_dir, c) = fixture();
        grant(&c, true);
        let a = watch(&c, "person");
        FAIL_FOLDER_SYNC.set(true);
        assert_eq!(enqueue_checked(&c, &a.id, message("a"), Some(&a)).unwrap_err(), UNCERTAIN);
        let before = fs::read(path(&c)).unwrap();
        assert!(update(&c, &a.id, &mailbox("b")).unwrap_err().contains("mailbox busy"));
        assert_eq!(fs::read(path(&c)).unwrap(), before);
        assert_eq!(enqueue_checked(&c, &a.id, message("a"), Some(&a)), Ok(false));
        // Explicitly discard A, then queue the same Message-ID for B.
        update(&c, &a.id, &Fields { enabled: Some(false), ..mailbox("b") }).unwrap();
        let b = update(&c, &a.id, &Fields { enabled: Some(true), ..Default::default() }).unwrap();
        FAIL_FOLDER_SYNC.set(true);
        assert_eq!(enqueue_checked(&c, &b.id, message("b"), Some(&b)).unwrap_err(), UNCERTAIN);
        let visible = fs::read(path(&c)).unwrap();
        FAIL_FOLDER_SYNC.set(true);
        assert!(enqueue_checked(&c, &a.id, message("a"), Some(&a)).is_err());
        assert_eq!(enqueue_checked(&c, &b.id, message("b"), Some(&b)).unwrap_err(), UNCERTAIN);
        assert_eq!(enqueue_checked(&c, &b.id, message("b"), Some(&b)), Ok(false));
        assert_eq!(fs::read(path(&c)).unwrap(), visible);
        let stored = get(&c, &b.id).unwrap();
        assert_eq!(stored.pending.len(), 1);
        assert_eq!(stored.pending[0].mail_ref, "b|INBOX|1");
        assert_eq!(stored.events_total, 2);
    }

    #[test]
    fn return_to_a_does_not_restore_old_claims_retries_or_alerts() {
        let (_dir, c) = fixture();
        grant(&c, true);
        let t = watch(&c, "person");
        let mut event = message("a");
        event.id = "same".into();
        event.at = 1.0;
        enqueue(&c, &t.id, event.clone()).unwrap();
        let a = get(&c, &t.id).unwrap();
        let pause = Fields { enabled: Some(false), ..mailbox("b") };
        crate::profile_files::FAIL_FILE_SYNC.set(true);
        let before = fs::read(path(&c)).unwrap();
        assert_eq!(update(&c, &t.id, &pause).unwrap_err(), UNAVAILABLE);
        assert_eq!(fs::read(path(&c)).unwrap(), before);
        let paused = update(&c, &t.id, &pause).unwrap();
        assert!(paused.pending.is_empty() && paused.seen.is_empty() && !paused.enabled);
        let resume = Fields { enabled: Some(true), ..Default::default() };
        let b = update(&c, &t.id, &resume).unwrap();
        let b_key = alert_producer(&b);
        assert!(alert_allowed(&c, "vie", &b_key).unwrap());
        assert!(!alert_allowed(&c, "vie", &a.id).unwrap());
        assert!(enqueue_checked(&c, &t.id, event.clone(), Some(&a)).is_err());
        let current = update(&c, &t.id, &mailbox("a")).unwrap();
        assert!(!alert_allowed(&c, "vie", &b_key).unwrap());
        assert!(!alert_allowed(&c, "vie", &a.id).unwrap());
        assert!(alert_allowed(&c, "vie", &alert_producer(&current)).unwrap());
        assert!(!still_allowed(&c, c.agent(Some("vie")).unwrap(), &a));
        assert!(put_back(&c, &a, &a.pending, 0, "offline").is_none());
        assert_eq!(enqueue_checked(&c, &t.id, event, Some(&current)), Ok(true));
        let fresh = get(&c, &t.id).unwrap();
        assert_eq!(fresh.pending, a.pending);
        assert!(!claim(&c, &a, &a.pending).unwrap());
        assert!(claim(&c, &fresh, &fresh.pending).unwrap());
    }
}

#[test]
fn revoked_mailbox_never_reactivates_by_card_or_patch() {
    let (_dir, c) = fixture();
    let t = Trigger {
        id: "g".into(), agent: "vie".into(), kind: MAIL.into(),
        mail: Some(MailFilter { account: "revoked".into(), ..Default::default() }),
        card: Some(Card { id: "consent".into(), ..Default::default() }),
        ..Default::default()
    };
    change(&c, |s| s.triggers.push(t));
    let before = fs::read(path(&c)).unwrap();
    assert_eq!(try_answer(&c, "vie", "consent", true).unwrap_err().status.as_u16(), 409);
    assert!(update(&c, "g", &Fields { enabled: Some(true), ..Default::default() }).is_err());
    assert_eq!(fs::read(path(&c)).unwrap(), before);
    assert_eq!(try_answer(&c, "vie", "consent", false).unwrap(), Some(false));
}

#[test]
fn no_start_receipt_on_failed_or_unconfirmed_claim() {
    let (_dir, c) = fixture();
    let made = add(&c, "person").unwrap();
    enqueue(&c, &made.id, Event::default()).unwrap();
    let t = get(&c, &made.id).unwrap();
    let before = fs::read(path(&c)).unwrap();
    FAIL_READ.set(true);
    assert!(claim(&c, &t, &t.pending).is_err());
    crate::profile_files::FAIL_FILE_SYNC.set(true);
    assert!(claim(&c, &t, &t.pending).is_err());
    assert_eq!(fs::read(path(&c)).unwrap(), before);
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    let error = claim(&c, &t, &t.pending).unwrap_err();
    assert!(crate::routines::unconfirmed_rename(&error));
    let visible = get(&c, &made.id).unwrap();
    assert!(visible.pending.is_empty() && visible.runs.is_empty() && visible.session.is_empty());
    assert_eq!(visible.fired.len(), 1);
    assert!(!claim(&c, &t, &t.pending).unwrap());
    assert_eq!(get(&c, &made.id).unwrap(), visible);
}

#[test]
fn duplicate_must_confirm_the_visible_queue_before_cursor_advance() {
    use crate::profile_files::{FAIL_FILE_SYNC, FAIL_FOLDER_SYNC};
    let (_dir, c) = fixture();
    let t = add(&c, "person").unwrap();
    let event = Event { kind: LINK.into(), message_id: "mail-1".into(), ..Default::default() };
    FAIL_FOLDER_SYNC.set(true);
    assert_eq!(enqueue_checked(&c, &t.id, event.clone(), Some(&t)).unwrap_err(), UNCERTAIN);
    let bytes = fs::read(path(&c)).unwrap();
    let inode = fs::metadata(path(&c)).unwrap().ino();
    for _ in 0..2 {
        FAIL_FOLDER_SYNC.set(true);
        assert_eq!(enqueue_checked(&c, &t.id, event.clone(), Some(&t)).unwrap_err(), UNCERTAIN);
        assert!(!FAIL_FOLDER_SYNC.replace(false));
    }
    // A confirmed duplicate is not an edit or another billable call.
    FAIL_FILE_SYNC.set(true);
    assert_eq!(enqueue_checked(&c, &t.id, event.clone(), Some(&t)), Ok(false));
    assert!(FAIL_FILE_SYNC.replace(false));
    assert_eq!(fs::read(path(&c)).unwrap(), bytes);
    assert_eq!(fs::metadata(path(&c)).unwrap().ino(), inode);
    let stored = get(&c, &t.id).unwrap();
    assert_eq!(stored.pending.len(), 1);
    assert_eq!(stored.events_total, 1);
    assert_eq!(stored.seen.len(), 1);
    assert!(!HOOK_CALLS.lock().unwrap().contains_key(&t.id));
    let rotated = try_rotate(&c, &t.id).unwrap().unwrap();
    FAIL_FOLDER_SYNC.set(true);
    assert!(enqueue_checked(&c, &t.id, event, Some(&t)).is_err());
    assert!(FAIL_FOLDER_SYNC.replace(false));
    assert_ne!(rotated.token, t.token);
}

#[test]
fn duplicate_mail_reference_also_requires_confirmation_after_dequeue() {
    use crate::profile_files::FAIL_FOLDER_SYNC;
    let (_dir, c) = fixture();
    let t = add(&c, "person").unwrap();
    let event = Event { mail_ref: "test|inbox|123".into(), ..Default::default() };
    assert_eq!(enqueue(&c, &t.id, event.clone()), Ok(true));
    try_change(&c, |store| store.triggers[0].pending.clear()).unwrap();
    FAIL_FOLDER_SYNC.set(true);
    assert_eq!(enqueue(&c, &t.id, event.clone()).unwrap_err(), UNCERTAIN);
    assert_eq!(enqueue(&c, &t.id, event), Ok(false));
    let stored = get(&c, &t.id).unwrap();
    assert!(stored.pending.is_empty());
    assert_eq!(stored.events_total, 1);
}

#[test]
fn mail_cursor_cannot_advance_past_a_duplicate_whose_directory_sync_failed() {
    if crate::test_process::lab() {
        return;
    }
    use crate::profile_files::FAIL_FOLDER_SYNC;
    assert!(crate::threads::lab::enabled());
    let (_dir, c) = fixture();
    let account: Dict = serde_json::from_value(json!({"id":"a","label":"Test","agents":["vie"]})).unwrap();
    crate::mailbox::of(&c).write(&[account]).unwrap();
    change(&c, |store| store.triggers.push(Trigger {
        id: "g1".into(), agent: "vie".into(), name: "Test".into(), prompt: "Test.".into(),
        kind: MAIL.into(), enabled: true, by: "person".into(),
        mail: Some(MailFilter { account: "a".into(), from: "sender.example".into(), words: String::new() }),
        ..Default::default()
    }));
    assert!(reads_mailbox(&c, "vie", "a"));
    let event = Event {
        kind: MAIL.into(), message_id: "<mail-1@sender.example>".into(),
        from: "a@sender.example".into(), mail_ref: "a|INBOX|1".into(), ..Default::default()
    };
    let offer = || crate::triggers_mail::offer_checked(&c, "a", &event);
    for _ in 0..2 {
        FAIL_FOLDER_SYNC.set(true);
        assert_eq!(offer().unwrap_err(), UNCERTAIN);
        assert!(!FAIL_FOLDER_SYNC.replace(false));
        let stored = get(&c, "g1").unwrap();
        assert_eq!(stored.events_total, 1);
        assert_eq!(stored.pending.len(), 1);
    }
    assert_eq!(offer(), Ok(0));
    let stored = get(&c, "g1").unwrap();
    assert_eq!(stored.events_total, 1);
    assert_eq!(stored.pending.len(), 1);
    assert_eq!(stored.pending[0].mail_ref, event.mail_ref);
}

#[test]
fn regression_rotating_the_link_keeps_an_accepted_batch() {
    for during_session in [false, true] {
        let (_dir, c) = fixture();
        let made = add(&c, "person").unwrap();
        let event = Event { kind: LINK.into(), text: "order 42".into(), ..Default::default() };
        assert_eq!(enqueue(&c, &made.id, event.clone()), Ok(true));
        let prior = get(&c, &made.id).unwrap();
        assert!(claim(&c, &prior, &prior.pending).unwrap());
        let next = try_rotate(&c, &made.id).unwrap().unwrap();
        let agent = c.agent(Some("vie")).unwrap();
        assert!(!still_allowed(&c, agent, &prior));
        assert!(enqueue_checked(&c, &made.id, event, Some(&prior)).is_err());
        let later = Event { kind: LINK.into(), text: "order 43".into(), ..Default::default() };
        assert_eq!(enqueue_checked(&c, &made.id, later, Some(&next)), Ok(true));
        if during_session {
            let error = Err(io::Error::other("trigger revoked"));
            assert!(session_or_retry(&c, agent, &prior, &prior.pending, 1.0, error).is_none());
        } else {
            assert!(put_back(&c, &prior, &prior.pending, prior.dropped, "busy").is_some());
        }
        let now = get(&c, &made.id).unwrap();
        assert_eq!(now.pending.len(), 2);
        assert_eq!(now.pending[0].text, "order 42");
        assert_eq!(now.pending[1].text, "order 43");
        assert_eq!(now.token, next.token);
    }
}
