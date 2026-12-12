use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::mpsc::sync_channel;

use super::*;

fn snapshot(memory: &[&str], user: &[&str]) -> Snapshot {
    Snapshot {
        day: "2026-12-12".into(),
        memory: memory.iter().map(|s| s.to_string()).collect(),
        user: user.iter().map(|s| s.to_string()).collect(),
    }
}

fn saved(path: &Path) -> Snapshot {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn same_day_keeps_useful_entries_and_never_promotes_additions() {
    let root = tempfile::tempdir().unwrap();
    let dir = Dir::open(root.path()).unwrap();
    let path = root.path().join(PROMPT_DAY);
    let initial = snapshot(&["old", "stay"], &["profile", "gone"]);
    refresh(&dir, &initial, publish).1.unwrap();
    let original = fs::metadata(&path).unwrap();
    assert_eq!(original.permissions().mode() & 0o777, 0o600);
    let more = snapshot(&["old", "stay", "later"], &["profile", "gone", "new"]);
    let (unchanged, result) = refresh(&dir, &more, |_, _, _| panic!("addition wrote the cache"));
    result.unwrap();
    assert_eq!(unchanged.memory, initial.memory);
    assert_eq!(unchanged.user, initial.user);
    assert_eq!(original.ino(), fs::metadata(&path).unwrap().ino());

    let live = snapshot(&["later", "stay"], &["new", "profile"]);
    refresh(&dir, &live, publish).1.unwrap();
    let kept = saved(&path);
    assert_eq!(kept.memory, ["stay"]);
    assert_eq!(kept.user, ["profile"]);
    let tomorrow = Snapshot { day: "2026-12-13".into(), ..live };
    refresh(&dir, &tomorrow, publish).1.unwrap();
    assert_eq!(saved(&path).memory, tomorrow.memory);
    assert_eq!(saved(&path).user, tomorrow.user);
}

#[test]
fn failed_save_retires_only_a_revoked_copy_then_recovers() {
    for stage in ["encode", "write", "rename"] {
        let root = tempfile::tempdir().unwrap();
        let dir = Dir::open(root.path()).unwrap();
        let path = root.path().join(PROMPT_DAY);
        let initial = snapshot(&["gone", "keep"], &["old"]);
        refresh(&dir, &initial, publish).1.unwrap();
        let tomorrow = Snapshot { day: "2026-12-13".into(), ..initial.clone() };
        assert_eq!(refresh(&dir, &tomorrow, |_, _, _| Err(stage)).1, Err((stage, "not_needed")));
        assert_eq!(saved(&path).day, initial.day);

        let live = snapshot(&["keep", "added"], &["new"]);
        let (filtered, outcome) = refresh(&dir, &live, |_, _, _| Err(stage));
        assert_eq!(outcome, Err((stage, "removed")));
        assert_eq!(filtered.memory, ["keep"]);
        assert!(filtered.user.is_empty());
        assert!(!path.exists());
        refresh(&dir, &live, publish).1.unwrap();
        assert_eq!(saved(&path).memory, live.memory);
        assert_eq!(saved(&path).user, live.user);
    }
}

#[test]
fn concurrent_replacement_survives_both_publication_and_failure_cleanup() {
    for mode in ["rename", "fail", "in_place", "link", "first"] {
        let root = tempfile::tempdir().unwrap();
        let dir = Dir::open(root.path()).unwrap();
        let path = root.path().join(PROMPT_DAY);
        let other = root.path().join("USER.md");
        let winner = serde_json::to_vec(&snapshot(&["other"], &["winner"])).unwrap();
        fs::write(&other, &winner).unwrap();
        if mode != "first" {
            refresh(&dir, &snapshot(&["stale"], &["retire"]), publish).1.unwrap();
        }
        let live = snapshot(&[], &[]);
        let (filtered, result) = refresh(&dir, &live, |dir, previous, fresh| {
            // Deterministic interleaving: the writer does not take the bridge lock.
            match mode {
                "in_place" => fs::write(&path, &winner).unwrap(),
                "link" => {
                    fs::remove_file(&path).unwrap();
                    symlink(&other, &path).unwrap();
                }
                _ => {
                    let tmp = root.path().join("another-writer");
                    fs::write(&tmp, &winner).unwrap();
                    fs::rename(tmp, &path).unwrap();
                }
            }
            if mode == "fail" {
                Err("write")
            } else {
                publish(dir, previous, fresh)
            }
        });
        assert!(filtered.user.is_empty() && filtered.memory.is_empty());
        assert_eq!(result.unwrap_err().0, if mode == "fail" { "write" } else { "changed" });
        assert_eq!(fs::read(&path).unwrap(), winner);
        assert_eq!(fs::read(&other).unwrap(), winner);
        assert_eq!(path.is_symlink(), mode == "link");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }
}

#[test]
fn cache_aliases_never_modify_originals_or_follow_links() {
    for name in ["MEMORY.md", "USER.md"] {
        let root = tempfile::tempdir().unwrap();
        let dir = Dir::open(root.path()).unwrap();
        let original = root.path().join(name);
        let path = root.path().join(PROMPT_DAY);
        let bytes = serde_json::to_vec(&snapshot(&["stale"], &[])).unwrap();
        fs::write(&original, &bytes).unwrap();
        let live = snapshot(&["stale", "fresh"], &[]);
        symlink(&original, &path).unwrap();
        refresh(&dir, &live, publish).1.unwrap();
        assert!(!path.is_symlink());
        assert_eq!(saved(&path).memory, live.memory); // a followed link would have frozen "stale"
        assert_eq!(fs::read(&original).unwrap(), bytes);
        fs::remove_file(&path).unwrap();
        fs::hard_link(&original, &path).unwrap();
        let (_, status) = refresh(&dir, &snapshot(&[], &[]), |_, _, _| Err("write"));
        assert_eq!(status, Err(("write", "removed")));
        assert!(!path.exists());
        assert_eq!(fs::read(&original).unwrap(), bytes);
        fs::write(&path, b"private document").unwrap();
        assert_eq!(refresh(&dir, &live, publish).1, Err(("read", "unavailable")));
        assert_eq!(fs::read(&path).unwrap(), b"private document");
    }
}

#[test]
fn concurrent_reader_only_sees_whole_snapshots() {
    let root = tempfile::tempdir().unwrap();
    let dir = Dir::open(root.path()).unwrap();
    let path = root.path().join(PROMPT_DAY);
    let first = snapshot(&["one"], &["first"]);
    let second = Snapshot { day: "2026-12-13".into(), ..snapshot(&["two"], &["second"]) };
    refresh(&dir, &first, publish).1.unwrap();
    std::thread::scope(|scope| {
        let (ready, wait_reader) = sync_channel(0);
        let (done, wait_writer) = sync_channel(0);
        let (path, first, second) = (&path, &first, &second);
        let reader = scope.spawn(move || {
            for i in 0..64 {
                let held = File::open(path).unwrap();
                ready.send(()).unwrap();
                let concurrent = saved(path);
                wait_writer.recv().unwrap();
                let prior: Snapshot = serde_json::from_reader(held).unwrap();
                let before = if i % 2 == 0 { first } else { second };
                assert_eq!(prior.day, before.day);
                assert_eq!(prior.memory, before.memory);
                assert_eq!(prior.user, before.user);
                let expected = if concurrent.day == first.day { first } else { second };
                assert_eq!(concurrent.day, expected.day);
                assert_eq!(concurrent.memory, expected.memory);
                assert_eq!(concurrent.user, expected.user);
            }
        });
        for i in 0..64 {
            wait_reader.recv().unwrap();
            refresh(&dir, if i % 2 == 0 { second } else { first }, publish).1.unwrap();
            done.send(()).unwrap();
        }
        reader.join().unwrap();
    });
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn no_clobber_publication_and_no_updates_through_a_link() {
    let root = tempfile::tempdir().unwrap();
    let dir = Dir::open(root.path()).unwrap();
    let path = root.path().join(PROMPT_DAY);
    let name = OsStr::new(PROMPT_DAY);
    let (tmp, mut file) = dir.create_temp().unwrap();
    file.write_all(b"mine").unwrap();
    fs::write(&path, "other writer").unwrap();
    assert_eq!(dir.rename_new(&tmp, name).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path).unwrap(), b"other writer");
    let link = root.path().join("memories");
    symlink(root.path(), link).unwrap();
    assert!(dir.make_dirs(Path::new("memories"), None).is_err());
    assert!(dir.open_for_update(&Path::new("memories").join(PROMPT_DAY)).is_err());
    symlink(&path, root.path().join("alias")).unwrap();
    assert!(dir.open_for_update(Path::new("alias")).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"other writer");
}
