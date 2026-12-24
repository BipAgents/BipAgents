use super::*;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

const BEFORE: &str = r#"{"routines":[{"id":"r","agent":"a","name":"clock","prompt":"x",
    "schedule":{"kind":"interval","minutes":60},"last_session":"s","notify":false}],
    "migrated":["a"],"attempts":{"r":{"run":"run","session":"s","thread":"t","generation":7,"scope":"proof"}}}"#;

fn fixture() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::with_key("test");
    config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
    (dir, config)
}

fn add(config: &Config) -> Result<Routine, String> {
    create(config, "b", "second", "every 2h", "x", None, Maker::Person { muted: false })
}

#[test]
fn only_creation_can_start_a_missing_registry() {
    let (_dir, c) = fixture();
    let mut called = false;
    let result = try_change(&c, |_| called = true);
    assert!(result.is_err() && !called && !path(&c).exists());
    assert!(!delete(&c, "missing"));
    assert!(!path(&c).exists());
    let r = add(&c).unwrap();
    assert_eq!(load(&c).routines[0].id, r.id);
    assert_eq!(fs::metadata(path(&c)).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn failed_locked_read_never_enters_compare_or_loses_receipts() {
    let (_dir, c) = fixture();
    fs::write(path(&c), BEFORE).unwrap();
    let attempt = load(&c).attempts.remove("r").unwrap();
    let mut called = false;
    FAIL_READ.set(true);
    let result = try_change(&c, |b| {
        called = true;
        if b.attempts.get("r") != Some(&attempt) {
            return false;
        }
        b.attempts.remove("r");
        true
    });
    assert!(result.is_err() && !called);
    assert_eq!(fs::read_to_string(path(&c)).unwrap(), BEFORE);
    assert_eq!(load(&c).attempts["r"], attempt);
}

#[test]
fn invalid_bytes_invalid_book_and_dangling_link_are_never_first_use() {
    let (dir, c) = fixture();
    for bytes in [b"".as_slice(), b"\xff", b"{", b"{}", b"[]", br#"{"routines":[{}]}"#] {
        fs::write(path(&c), bytes).unwrap();
        assert!(add(&c).is_err(), "{bytes:?}");
        assert_eq!(fs::read(path(&c)).unwrap(), bytes);
    }
    fs::remove_file(path(&c)).unwrap();
    symlink(dir.path().join("missing"), path(&c)).unwrap();
    assert!(add(&c).is_err() && path(&c).is_symlink());
}

#[test]
fn refused_comparison_and_rejected_edit_do_not_replace_the_file() {
    let (_dir, c) = fixture();
    fs::write(path(&c), BEFORE).unwrap();
    let inode = fs::metadata(path(&c)).unwrap().ino();
    assert!(!try_change(&c, |b| b.attempts.contains_key("other")).unwrap());
    assert!(update(&c, "r", |r| {
        r.name = "partial".into();
        Err("refused".into())
    }).is_err());
    assert_eq!(fs::metadata(path(&c)).unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(path(&c)).unwrap(), BEFORE);
}

#[test]
fn encode_failure_has_no_diet_card_or_success_result() {
    let (_dir, c) = fixture();
    fs::write(path(&c), BEFORE).unwrap();
    DIET_CALLS.set(0);
    FAIL_ENCODE.set(true);
    let args = json!({"action":"delete","name":"clock"});
    let called = call_for_household(&c, "a", args.as_object().unwrap(), None, true, false, None, None);
    assert_eq!(called.result.get("isError"), Some(&json!(true)));
    assert!(called.notice.is_none() && called.touched.is_none() && called.card.is_none() && called.run.is_none());
    assert_eq!(DIET_CALLS.get(), 0);
    assert_eq!(fs::read_to_string(path(&c)).unwrap(), BEFORE);
}

#[test]
fn failed_directory_sync_is_uncertain_after_one_visible_rename() {
    let (dir, c) = fixture();
    fs::write(path(&c), BEFORE).unwrap();
    let old = fs::File::open(path(&c)).unwrap();
    let mut calls = 0;
    DIET_CALLS.set(0);
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    let error = try_change(&c, |b| {
        calls += 1;
        b.routines[0].agent = "moved".into();
        b.routines[0].frame.failures += 1;
        b.attempts.remove("r");
    }).unwrap_err();
    assert!(error.to_string().contains("uncertain"), "{error}");
    assert_eq!((calls, DIET_CALLS.get()), (1, 0));
    let new = fs::metadata(path(&c)).unwrap();
    assert_ne!(old.metadata().unwrap().ino(), new.ino());
    assert_eq!(new.permissions().mode() & 0o777, 0o600);
    let b = load(&c);
    assert_eq!(b.routines[0].frame.failures, 1);
    assert!(b.routines[0].muted && b.attempts.is_empty());
    assert_eq!(b.migrated, ["a"]);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn ordinary_profile_writer_still_tolerates_directory_sync_failure() {
    let (dir, _c) = fixture();
    let file = dir.path().join("unrelated");
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    crate::profile_files::write_atomic_with(&file, b"saved", 0o640).unwrap();
    assert!(!crate::profile_files::FAIL_FOLDER_SYNC.get());
    assert_eq!(fs::read(file).unwrap(), b"saved");
}

#[test]
fn change_and_first_creation_both_refuse_a_read_error_without_effects() {
    let (_dir, c) = fixture();
    fs::write(path(&c), BEFORE).unwrap();
    FAIL_READ.set(true);
    let result: io::Result<()> = change(&c, |_| panic!("edit must not run"));
    assert!(result.is_err());
    FAIL_READ.set(true);
    assert!(add(&c).is_err());
    assert_eq!(fs::read_to_string(path(&c)).unwrap(), BEFORE);
    add(&c).unwrap();
    let b = existing(&c).unwrap();
    assert_eq!(b.routines.len(), 2);
    assert!(b.routines[0].muted && b.routines[0].notify);
    assert_eq!(b.attempts["r"].run, "run");
    assert_eq!(b.migrated, ["a"]);
}

#[test]
fn an_uncertain_reminder_is_reported_once_and_remains_visible() {
    let (_dir, c) = fixture();
    let now = py::time_time();
    let r = said(&c, "a", "note", Schedule::Once { at: now + 600.0 }, "x", false, None, None, Some(1), now);
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    assert_eq!(add_said(&c, &r), Err(NotAdded::Uncertain));
    let b = existing(&c).unwrap();
    assert_eq!(b.routines.len(), 1);
    assert_eq!(b.routines[0].id, r.id);
}

#[test]
fn the_tool_never_announces_an_uncertain_creation_or_queues_a_card() {
    let (_dir, c) = fixture();
    let args = json!({"action":"create","name":"Agenda","schedule":"every 2h","prompt":"Check agenda."});
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    let called = call_for_household(&c, "a", args.as_object().unwrap(), None, false, false, None, None);
    assert_eq!(called.result.get("isError"), Some(&json!(true)));
    assert!(serde_json::to_string(&called.result).unwrap().contains("uncertain"));
    assert!(called.card.is_none() && called.notice.is_none() && called.run.is_none() && called.touched.is_none());
    assert_eq!(existing(&c).unwrap().routines.len(), 1);
}

#[test]
fn a_failed_frame_save_does_not_offer_a_retry_or_a_card() {
    let (_dir, c) = fixture();
    let r = add(&c).unwrap();
    let now = py::time_time();
    update(&c, &r.id, |x| {
        x.frame.until = Some(now + 600.0);
        x.frame.default_end = true;
        Ok(())
    }).unwrap();
    let before = fs::read(path(&c)).unwrap();
    FAIL_ENCODE.set(true);
    assert!(failed(&c, &r.id, Ended::Failed, now, true).is_none());
    assert!(!FAIL_ENCODE.get());
    FAIL_ENCODE.set(true);
    assert!(crate::task_frame::due(&c, now).is_empty());
    assert!(!FAIL_ENCODE.get());
    assert_eq!(fs::read(path(&c)).unwrap(), before);
}

#[test]
fn temporary_file_failure_preserves_the_original_without_side_effects() {
    let (dir, c) = fixture();
    fs::write(path(&c), BEFORE).unwrap();
    let old = fs::metadata(path(&c)).unwrap().ino();
    DIET_CALLS.set(0);
    crate::profile_files::FAIL_FILE_SYNC.set(true);
    let error = change(&c, |b| b.routines.clear()).unwrap_err();
    assert!(!unconfirmed_rename(&error));
    assert!(!crate::profile_files::FAIL_FILE_SYNC.get());
    assert_eq!(fs::metadata(path(&c)).unwrap().ino(), old);
    assert_eq!(fs::read_to_string(path(&c)).unwrap(), BEFORE);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(DIET_CALLS.get(), 0);
}

#[test]
fn unconfirmed_receipt_retirement_cannot_be_counted_twice() {
    let (_dir, c) = fixture();
    fs::write(path(&c), BEFORE).unwrap();
    let attempt = existing(&c).unwrap().attempts.remove("r").unwrap();
    let settle = || try_change(&c, |book| {
        if book.attempts.get("r") != Some(&attempt) {
            return false;
        }
        let r = &mut book.routines[0];
        let _ = count_storage_failure(r);
        r.last_status = "failed".into();
        book.attempts.remove("r");
        true
    });
    crate::profile_files::FAIL_FOLDER_SYNC.set(true);
    assert!(unconfirmed_rename(&settle().unwrap_err()));
    let visible = fs::metadata(path(&c)).unwrap().ino();
    assert!(!settle().unwrap());
    assert_eq!(fs::metadata(path(&c)).unwrap().ino(), visible);
    let b = existing(&c).unwrap();
    assert!(b.attempts.is_empty());
    assert_eq!(b.routines[0].last_status, "failed");
    assert_eq!(b.routines[0].frame.failures, 1);
    assert_eq!(b.routines[0].frame.retry_at, None);
}

#[test]
fn routine_clock_fences_failed_and_unconfirmed_claims() {
    for fault in ["read", "file", "folder", "none"] {
        let (_dir, c) = fixture();
        fs::write(path(&c), BEFORE).unwrap();
        let due = py::time_time() - 7500.0;
        let attempt = try_change(&c, |b| {
            let x = &mut b.routines[0];
            x.next_run = Some(due);
            x.frame.retry_at = Some(due - 60.0);
            x.repeat = Some(2);
            b.attempts.remove("r").unwrap()
        }).unwrap();
        let before = existing(&c).unwrap();
        let r = &before.routines[0];
        let claim = |via| claim_clock(&c, r, via, Some(attempt.clone()));
        assert_eq!(claim(Via::Retry).unwrap(), None); // newer schedule won
        assert_eq!(claim(Via::Asked).unwrap(), None);
        match fault {
            "read" => FAIL_READ.set(true),
            "file" => crate::profile_files::FAIL_FILE_SYNC.set(true),
            "folder" => crate::profile_files::FAIL_FOLDER_SYNC.set(true),
            _ => {}
        }
        let release = claim(Via::Schedule);
        assert_eq!(matches!(&release, Ok(Some(_))), fault == "none");
        let visible = existing(&c).unwrap();
        if matches!(fault, "read" | "file") {
            assert!(release.is_err());
            assert_eq!(visible, before);
            assert!(claim(Via::Schedule).unwrap().is_some());
        } else {
            if fault == "folder" {
                assert!(unconfirmed_rename(&release.unwrap_err()));
            }
            assert_eq!(visible.attempts["r"], attempt);
            assert_eq!(visible.routines[0].next_run, Some(due + 10800.0));
            assert_eq!(visible.routines[0].repeat, Some(1));
            assert_eq!(visible.routines[0].frame.retry_at, None);
        }
        assert_eq!(claim(Via::Schedule).unwrap(), None);
        assert_eq!(existing(&c).unwrap().routines[0].repeat, Some(1));
    }
}
