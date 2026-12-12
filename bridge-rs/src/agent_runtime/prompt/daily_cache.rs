//! Hermes 0023 trusts today's file without checking either store. Filter before
//! use, and retire a revoked copy even when we cannot publish its replacement.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use super::{DailyPromptSnapshot as Snapshot, LoadedProfile};
use crate::beneath::{Dir, Kind, Stat};
use crate::shared_memory::PROMPT_DAY;

#[cfg(test)]
mod tests;

fn directory(profile: &LoadedProfile) -> io::Result<Dir> {
    let dir = if profile.coexist_hermes {
        let path = Path::new("prompt-cache").join(hex::encode(&profile.agent_name)).join("memories");
        Dir::open_or_make(&profile.data_dir)?.make_dirs(&path, None)?
    } else {
        // Anchor at the configured home for managed profiles. Refuse links in
        // profiles/<agent>/memories, including on first creation.
        let (root, relative) = match profile.profile_dir.strip_prefix(&profile.hub_dir) {
            Ok(relative) => (&profile.hub_dir, relative),
            Err(_) => (&profile.profile_dir, Path::new("")),
        };
        Dir::open_or_make(root)?.make_dirs(&relative.join("memories"), None)?
    };
    // Lock the stable directory, not the inode being replaced. Take the live
    // snapshot *after* waiting for other bridge processes, never before.
    dir.lock_exclusive()?;
    Ok(dir)
}

pub(super) fn load(profile: &LoadedProfile) -> (Snapshot, Snapshot) {
    let dir = directory(profile);
    let live = Snapshot::read(profile, false);
    let (snap, result) = match &dir {
        Ok(dir) => refresh(dir, &live, publish),
        Err(_) => (live.clone(), Err(("create", "unavailable"))),
    };
    report(&profile.profile_dir, result);
    (live, snap)
}

// Both fields are fixed codes. Never log the error, path or snapshot.
type Status = Result<(), (&'static str, &'static str)>;

fn report(profile: &Path, result: Status) {
    // One warning per outage, except when an unresolved removal needs escalation.
    static FAILED: LazyLock<Mutex<HashMap<PathBuf, bool>>> = LazyLock::new(Default::default);
    let mut failed = FAILED.lock().unwrap_or_else(|e| e.into_inner());
    if let Err((stage, neutralization)) = result {
        let unresolved = matches!(neutralization, "failed" | "changed" | "unavailable");
        if !failed.contains_key(profile) || (unresolved && failed.get(profile) == Some(&false)) {
            failed.insert(profile.to_owned(), unresolved);
            tracing::warn!(stage, neutralization, "could not save daily memory cache");
        }
    } else {
        failed.remove(profile);
    }
}

fn current(dir: &Dir) -> io::Result<Option<Stat>> {
    match dir.stat(OsStr::new(PROMPT_DAY)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

fn same_file(file: &File, stat: Stat) -> bool {
    file.metadata().is_ok_and(|m| m.dev() == stat.dev && m.ino() == stat.ino)
}

/// Keep the descriptor open so the inode cannot be recycled during a failed save.
/// Hermes does not take our lock. Check the name again at publication and recovery.
struct Previous {
    stat: Option<Stat>,
    file: Option<File>,
    bytes: Vec<u8>,
}

impl Previous {
    fn read(dir: &Dir) -> Result<Self, &'static str> {
        let stat = current(dir).map_err(|_| "read")?;
        let mut bytes = Vec::new();
        let file = match stat {
            None | Some(Stat { kind: Kind::Link, .. }) => None, // replace the cache name only
            Some(st) if st.kind == Kind::File => {
                let mut file = dir.open_file(Path::new(PROMPT_DAY)).map_err(|_| "read")?;
                if !same_file(&file, st) {
                    return Err("changed");
                }
                file.read_to_end(&mut bytes).map_err(|_| "read")?;
                Some(file)
            }
            Some(_) => return Err("rename"), // directory, FIFO, device, ...
        };
        Ok(Self { stat, file, bytes })
    }

    fn unchanged(&self, dir: &Dir) -> bool {
        // Also compare the contents on filesystems with coarse timestamps.
        if let Some(file) = &self.file {
            let mut bytes = vec![0; self.bytes.len()];
            if file.read_exact_at(&mut bytes, 0).is_err() || bytes != self.bytes {
                return false;
            }
        }
        current(dir).is_ok_and(|now| now == self.stat)
    }

    fn retire(&self, dir: &Dir) -> &'static str {
        let name = OsStr::new(PROMPT_DAY);
        if !self.unchanged(dir) {
            return "changed";
        }
        // Unlink only this name. Even a hard link to an original cannot damage it.
        if dir.unlink(name).is_ok() {
            return "removed";
        }
        // A non-writable directory can still contain a writable cache. An empty
        // file is a cache miss for both engines. Never truncate a shared inode,
        // a link target, or a new file now occupying the same name.
        let Some(st) = self.stat.filter(|st| st.nlink == 1 && self.file.is_some()) else {
            return "failed";
        };
        let Ok(file) = dir.open_for_update(Path::new(PROMPT_DAY)) else {
            return "failed";
        };
        if !same_file(&file, st) || !self.unchanged(dir) {
            return "changed";
        }
        if file.set_len(0).is_ok() {
            "emptied"
        } else {
            "failed"
        }
    }
}

fn refresh(
    dir: &Dir,
    live: &Snapshot,
    save: impl FnOnce(&Dir, &Previous, &Snapshot) -> Result<(), &'static str>,
) -> (Snapshot, Status) {
    let old = match Previous::read(dir) {
        Ok(old) => old,
        Err(stage) => return (live.clone(), Err((stage, "unavailable"))),
    };
    let cached = serde_json::from_slice::<Snapshot>(&old.bytes).ok();
    if cached.is_none() && !old.bytes.is_empty() {
        // Do not overwrite an unidentified file with user data in it.
        return (live.clone(), Err(("read", "unavailable")));
    }
    let revoked =
        cached.as_ref().is_some_and(|s| s.lost_entries(live)) || old.stat.is_some_and(|s| s.kind == Kind::Link);
    let fresh = if let Some(mut snap) = cached.filter(|s| s.day == live.day) {
        if !revoked {
            return (snap, Ok(()));
        }
        // Keep surviving entries in their original order. Additions stay in notes.
        snap.memory.retain(|e| live.memory.contains(e));
        snap.user.retain(|e| live.user.contains(e));
        snap
    } else {
        live.clone()
    };
    let result = save(dir, &old, &fresh).map_err(|stage| {
        let outcome = if revoked { old.retire(dir) } else { "not_needed" };
        (stage, outcome)
    });
    (fresh, result)
}

fn publish(dir: &Dir, old: &Previous, snap: &Snapshot) -> Result<(), &'static str> {
    let bytes = serde_json::to_vec_pretty(snap).map_err(|_| "encode")?;
    let (tmp, file) = dir.create_temp().map_err(|_| "write")?;
    let ours = || dir.stat(&tmp).is_ok_and(|st| st.nlink == 1 && same_file(&file, st));
    let name = OsStr::new(PROMPT_DAY);
    let result = (|| {
        (&file).write_all(&bytes).and_then(|_| file.sync_all()).map_err(|_| "write")?;
        if !ours() || !old.unchanged(dir) {
            return Err("changed");
        }
        if old.stat.is_some() { dir.rename(&tmp, dir, name) } else { dir.rename_new(&tmp, name) }.map_err(|_| "rename")
    })();
    if result.is_err() && ours() {
        let _ = dir.unlink(&tmp);
    }
    result
}
