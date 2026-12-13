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
    let called = call(&c, "a", args.as_object().unwrap(), None);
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
