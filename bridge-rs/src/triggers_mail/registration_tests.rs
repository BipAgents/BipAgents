use super::*;
use crate::plans::{sources::watch_on, watch_tests::accepted};
use crate::triggers::{Fields, MailFilter};

fn seed(c: &Config) {
    save_cursor(c, "a", &Cursor { validity: 3, last_uid: 6 });
    save_cursor(c, "b", &Cursor { validity: 3, last_uid: 3 });
}

fn run(c: &Config, id: &str) {
    let (port, _news) = tests::serve(true); // one batch, UID 7, then disconnect
    let account = serde_json::from_value(json!({
        "host":"127.0.0.1", "port":port, "starttls":true, "username":"test", "password":"test"
    })).unwrap();
    session(&crate::config::SharedConfig::new(c.clone()), id, &account, &AtomicBool::new(false));
}

#[test]
fn replies_advance_during_a_move_then_deliver_the_plan_headers_once() {
    let (dir, c, p, t) = accepted();
    seed(&c);
    let path = dir.path().join("plans.json");
    let original = std::fs::read(&path).unwrap();
    let mut plans: Value = serde_json::from_slice(&original).unwrap();
    plans["moving"][&p.id] = json!({
        "event":{"source":"phone","id":"e","start":10.0}, "registry_start":10.0, "target":20.0, "before":{}
    });
    std::fs::write(&path, plans.to_string()).unwrap();
    assert_eq!(crate::plans::load(&c).plans.len(), 1);
    assert!(needed(&c).contains_key("a"));
    assert_eq!(mail_scope(&c, "a"), Ok((true, false)));
    let before = std::fs::read(cursors_path(&c)).unwrap();
    watch_on(&c, "vie", "a").unwrap();
    assert_eq!(std::fs::read(cursors_path(&c)).unwrap(), before);
    assert_eq!(mail_scope(&c, "a"), Ok((true, false)));
    run(&c, "a");
    assert_eq!(cursor(&c, "a").unwrap().last_uid, 7);
    let waiting = triggers::get(&c, &t.id).unwrap();
    assert!(!waiting.enabled);
    assert_eq!(waiting.pending.len(), 1);
    assert!(waiting.pending[0].text.is_empty());
    std::fs::write(path, original).unwrap();
    run(&c, "a");
    let resumed = triggers::get(&c, &t.id).unwrap();
    assert!(resumed.enabled);
    assert_eq!(resumed.events_total, 1);
    assert_eq!(resumed.pending, waiting.pending);
    assert_eq!(cursor(&c, "b").unwrap().last_uid, 3);
}

#[test]
fn replies_keep_the_cursor_on_registry_errors() {
    for file in ["plans.json", "triggers.json"] {
        let (dir, c, _, _) = accepted();
        seed(&c);
        std::fs::write(dir.path().join(file), "{").unwrap();
        assert_eq!(mail_scope(&c, "a").is_err(), file == "triggers.json");
        assert_eq!(watch_on(&c, "vie", "a").is_ok(), file == "plans.json");
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 6);
    }
}

#[test]
fn replies_keep_a_rule_cursor_even_if_discovery_cannot_see_it() {
    for body in [
        r#"{"rules":[{"account":"a","agent":"vie"}]}"#,
        r#"{"rules":[{"account":"a","agent":"unavailable"}]}"#,
        "{", "{}", r#"{"rules":[{}]}"#,
    ] {
        let (dir, c, _, t) = accepted();
        assert!(triggers::remove(&c, &t.id));
        seed(&c);
        let mail = dir.path().join("mail");
        std::fs::create_dir_all(&mail).unwrap();
        std::fs::write(mail.join("rules.json"), body).unwrap();
        watch_on(&c, "vie", "a").unwrap();
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 6, "{body}");
    }
}

#[test]
fn replies_keep_an_enabled_watch_with_no_current_mailbox_grant() {
    let (_dir, c, _, _) = accepted();
    triggers::try_change(&c, |s| {
        let row = &mut s.triggers[0];
        row.by = "person".into();
        row.watch_plan = None;
        row.agent = "unavailable".into();
    }).unwrap();
    seed(&c);
    assert!(!needed(&c).contains_key("a"));
    assert_eq!(mail_scope(&c, "a"), Ok((false, false)));
    watch_on(&c, "vie", "a").unwrap();
    assert_eq!(cursor(&c, "a").unwrap().last_uid, 6);
}

#[test]
fn replies_start_from_newest_only_for_the_idle_inbox() {
    for old_cursor in [false, true] {
        let (dir, c, _, t) = accepted();
        assert!(triggers::remove(&c, &t.id));
        if old_cursor {
            seed(&c);
        }
        let mail = dir.path().join("mail");
        std::fs::create_dir_all(&mail).unwrap();
        std::fs::write(mail.join("rules.json"), r#"{"rules":[{"account":"b","agent":"vie"}]}"#).unwrap();
        let id = watch_on(&c, "vie", "a").unwrap();
        assert_eq!(cursor(&c, "a"), None);
        run(&c, "a");
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 7);
        assert_eq!(watch_on(&c, "vie", "a").unwrap(), id);
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 7);
        assert_eq!(cursor(&c, "b").map(|x| x.last_uid), old_cursor.then_some(3));
    }
}

// B: characterize the existing catch-up policy, including mail received
// after the edit but before the next connection. No claim about its age.
#[test]
fn plan_switch_preserves_both_checkpoints_across_a_round_trip() {
    let (_dir, c, _, t) = accepted();
    let boxes: Vec<Dict> = serde_json::from_value(json!([
        {"id":"a","agents":["vie"]}, {"id":"b","agents":["vie"]}
    ])).unwrap();
    mailbox::of(&c).write(&boxes).unwrap();
    seed(&c);
    let switch = |account: &str| triggers::update(&c, &t.id, &Fields {
        mail: Some(MailFilter { account: account.into(), ..Default::default() }), ..Default::default()
    }).unwrap();
    let first = switch("b");
    let back = switch("a");
    assert_ne!(first.mail_epoch, back.mail_epoch);
    assert_eq!(cursor(&c, "a").unwrap().last_uid, 6);
    assert_eq!(cursor(&c, "b").unwrap().last_uid, 3);
    switch("b");
    run(&c, "b");
    let stored = triggers::get(&c, &t.id).unwrap();
    assert_eq!(stored.events_total, 1);
    assert_eq!(stored.pending[0].mail_ref, "b|INBOX|7");
    assert_eq!(cursor(&c, "b").unwrap().last_uid, 7);
    assert_eq!(cursor(&c, "a").unwrap().last_uid, 6);
}

#[test]
fn replies_keep_the_cursor_while_the_previous_session_is_still_open() {
    let (_dir, c, _, t) = accepted();
    let (port, _news) = tests::serve(false);
    let account = serde_json::from_value(json!({
        "host":"127.0.0.1", "port":port, "starttls":true, "username":"test", "password":"test"
    })).unwrap();
    let shared = crate::config::SharedConfig::new(c.clone());
    let stop = AtomicBool::new(false);
    let (ready, removed, consent, checkpoint) = std::thread::scope(|scope| {
        let worker = scope.spawn(|| session(&shared, "a", &account, &stop));
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while cursor(&c, "a").is_none() && !worker.is_finished() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let ready = cursor(&c, "a").is_some() && !worker.is_finished();
        let removed = triggers::remove(&c, &t.id);
        let consent = watch_on(&c, "vie", "a");
        let checkpoint = cursor(&c, "a");
        stop.store(true, Ordering::Relaxed);
        (ready, removed, consent, checkpoint)
    });
    assert!(ready && removed && consent.is_ok());
    assert_eq!(checkpoint, Some(Cursor { validity: 3, last_uid: 7 }));
}

#[test]
fn failed_replies_publication_keeps_an_idle_cursor() {
    for after_rename in [false, true] {
        let (_dir, c, _, t) = accepted();
        assert!(triggers::remove(&c, &t.id));
        seed(&c);
        if after_rename {
            crate::profile_files::FAIL_FOLDER_SYNC.set(true);
        } else {
            crate::profile_files::FAIL_FILE_SYNC.set(true);
        }
        assert!(watch_on(&c, "vie", "a").is_err());
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 6);
    }
}

#[test]
fn replies_leave_uncertain_cursor_records_intact() {
    let (_dir, c, _, t) = accepted();
    assert!(triggers::remove(&c, &t.id));
    let bytes = br#"{"a":{"validity":3},"b":{"validity":3,"last_uid":5,"extra":1}}"#;
    std::fs::write(cursors_path(&c), bytes).unwrap();
    watch_on(&c, "vie", "a").unwrap();
    assert_eq!(std::fs::read(cursors_path(&c)).unwrap().as_slice(), bytes);
}

#[test]
fn first_registration_cannot_prove_an_existing_uid_abandoned() {
    for old_cursor in [false, true] {
        let (dir, c, _, _) = accepted();
        std::fs::remove_file(dir.path().join("triggers.json")).unwrap();
        if old_cursor {
            seed(&c);
        }
        watch_on(&c, "vie", "a").unwrap();
        assert_eq!(cursor(&c, "a").map(|x| x.last_uid), old_cursor.then_some(6));
    }
}

#[test]
fn filing_rules_continue_and_the_suspended_plan_keeps_only_headers() {
    let (dir, c, _p, t) = accepted();
    seed(&c);
    std::fs::write(dir.path().join("plans.json"), "{").unwrap();
    let rules = json!({"rules":[{"id":"r","agent":"vie","account":"a","folder":"INBOX"}]});
    std::fs::write(dir.path().join("mail/rules.json"), rules.to_string()).unwrap();
    assert_eq!(mail_scope(&c, "a"), Ok((true, false)));
    let (tx, rx) = std::sync::mpsc::channel();
    let (port, _news) = tests::serve_batch(true, Some(tx));
    let shared = crate::config::SharedConfig::new(c.clone());
    session(&shared, "a", &tests::test_account(port), &AtomicBool::new(false));
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["7:8"]);
    assert_eq!(cursor(&c, "a").unwrap().last_uid, 8);
    let waiting = triggers::get(&c, &t.id).unwrap();
    assert!(!waiting.enabled);
    assert_eq!(waiting.pending.len(), 2);
    assert!(waiting.pending.iter().all(|e| e.text.is_empty()));
}
