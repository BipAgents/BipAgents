//! A program may keep editing its own output. The record is outside the
//! sandbox, keyed by agent and inode. Even restoring the old modification
//! time after an external edit does not restore the kernel's change time.
use crate::beneath::{Dir, Kind, Stat};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct Outputs {
    revisions: PathBuf,
    deliveries: PathBuf,
}

impl Outputs {
    pub fn new(data: &Path, agent: &str) -> Self {
        Self {
            revisions: data.join("mounted-outputs").join(hex::encode(agent)),
            deliveries: data.join("sent-files").join(agent),
        }
    }

    fn marker(&self, st: Stat) -> PathBuf {
        self.revisions.join(format!("{}-{}", st.dev, st.ino))
    }

    fn revision(st: Stat) -> String {
        format!("{:?}:{}:{}:{}:{}:{}", st.kind, st.ctime, st.ctime_nsec, st.mtime, st.mtime_nsec, st.size)
    }

    pub fn owns(&self, st: Stat) -> bool {
        (st.kind == Kind::Dir || (st.kind == Kind::File && st.nlink == 1))
            && std::fs::read_to_string(self.marker(st)).is_ok_and(|v| v == Self::revision(st))
    }

    pub fn record(&self, st: Stat) -> io::Result<()> {
        std::fs::create_dir_all(&self.revisions)?;
        // A missing or partial record never authorizes a different revision.
        std::fs::write(self.marker(st), Self::revision(st))
    }

    // The existing .delivered records are the delivery bit of an output.
    // They survive both an atomic replacement (path) and a rename (identity).
    // Never cache this in the view: delivery may happen between two commands.
    pub fn delivered(&self, path: &Path, parent: &Dir, name: &std::ffi::OsStr) -> io::Result<bool> {
        if !path.starts_with(crate::sandbox::OUTBOX) {
            return Ok(false);
        }
        if let Some(copy) = path.to_str().and_then(|p| crate::sent_files::copy_in(&self.deliveries, p)) {
            if crate::sent_files::delivery_marker(&copy).try_exists()? || copy.try_exists()? {
                return Ok(true);
            }
        }
        let meta = parent.open_file(Path::new(name))?.metadata()?;
        crate::sent_files::identity_in(&self.deliveries, &meta).try_exists()
    }

    /// Only the two named, agent-written volumes are eligible. Never enumerate
    /// incoming files, read-only shares or a person's host bind by mount label.
    pub fn adopt(&self, folder: &Path, volume: &str) -> io::Result<()> {
        self.import(folder, volume, false)
    }

    fn import(&self, folder: &Path, volume: &str, after_refill: bool) -> io::Result<()> {
        // A restore can keep the volume name and all bridge data while recreating
        // the files. Bind both the cutoff and completion to the root we will walk.
        let root = Dir::open_exact(folder)?;
        let Stat { dev, ino, .. } = root.stat_self()?;
        let done = self.revisions.join(format!("imported-{}-{dev}-{ino}", hex::encode(volume)));
        // Startup or a first command may have seen this root empty. A completed
        // refill also closes the ordinary import, even if startup missed the root.
        let refilled = done.with_extension("refilled");
        let finished = || -> io::Result<bool> { Ok((!after_refill && done.try_exists()?) || refilled.try_exists()?) };
        if finished()? {
            return Ok(());
        }
        let store = Dir::open_or_make(&self.revisions)?;
        store.lock_exclusive()?;
        if finished()? {
            return Ok(());
        }
        // A retry after an interrupted import must not adopt later deposits.
        let started = done.with_extension(if after_refill { "refilling" } else { "started" });
        let cutoff = std::fs::OpenOptions::new().create(true).append(true)
            .open(&started)?.metadata()?.modified()?
            .duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?;
        visit(&root, dev, 0, &mut |_, _, st| {
            // A stale trace means the file changed after the guard saw it.
            let changed = (st.ctime, st.ctime_nsec);
            if changed <= (cutoff.as_secs() as i64, cutoff.subsec_nanos() as i64) && !self.marker(st).try_exists()? {
                self.record(st)?;
            }
            Ok(())
        })?;
        std::fs::rename(started, if after_refill { refilled } else { done })
    }

    #[cfg(target_os = "linux")]
    pub fn forget(&self, st: Stat) {
        let _ = std::fs::remove_file(self.marker(st));
    }
}

fn overlaps_received(folder: &Path, received: &Path) -> bool {
    folder.starts_with(received) || received.starts_with(folder)
}

/// Only settle's successful restore of a managed share gets a second cutoff.
pub(crate) fn after_share_refill(config: &crate::config::Config, agent: &str, folder: &Path) {
    let Some((received, _)) = crate::sandbox::volumes_of(config, agent) else { return };
    if overlaps_received(folder, &received) {
        return;
    }
    let outputs = Outputs::new(Path::new(&config.data_dir()), agent);
    let volume = crate::shares::volume_name(agent);
    if let Err(error) = outputs.import(folder, &volume, true) {
        tracing::warn!(%volume, %error, "could not import restored drafts");
    }
}

/// Run before the first routine or share mirror. sandbox.json holds the
/// managed volumes, independently of any host paths configured by hand.
pub(crate) fn at_start(config: &crate::config::Config) {
    let shares = crate::shares::volume_folders(config);
    let data = PathBuf::from(config.data_dir());
    for agent in config.agents.values().filter(|a| a.shares != "external") {
        let name = &agent.name;
        let outputs = Outputs::new(&data, name);
        let Some((received, outbox)) = crate::sandbox::volumes_of(config, name) else { continue };
        for (folder, volume) in [
            (Some(&outbox), crate::sandbox::outbox_volume(name)),
            (shares.get(name), crate::shares::volume_name(name)),
        ] {
            let Some(folder) = folder else { continue };
            if overlaps_received(folder, &received) {
                continue;
            }
            if let Err(error) = outputs.adopt(folder, &volume) {
                tracing::warn!(%volume, %error, "could not import earlier drafts");
            }
        }
    }
}

fn visit(
    dir: &Dir, dev: u64, depth: usize,
    each: &mut impl FnMut(&Dir, &std::ffi::OsStr, Stat) -> io::Result<()>,
) -> io::Result<()> {
    for (name, st) in dir.entries()? {
        if st.dev != dev {
            continue;
        }
        match st.kind {
            Kind::File if st.nlink == 1 => each(dir, &name, st)?,
            Kind::Dir if depth < crate::beneath::MAX_DEPTH => {
                let child = match dir.sub_one(&name) {
                    Ok(child) => child,
                    Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound) => continue,
                    Err(e) => return Err(e),
                };
                if child.stat_self()? == st {
                    each(dir, &name, st)?;
                    visit(&child, dev, depth + 1, each)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

// macOS exposes these system folders by both names. Do not follow links
// supplied by a caller or canonicalize a suffix inside the mount.
#[cfg(target_os = "macos")]
pub(crate) fn mac_path(path: &Path) -> PathBuf {
    if path.starts_with("/tmp") || path.starts_with("/var") {
        Path::new("/private").join(path.strip_prefix("/").unwrap())
    } else {
        path.to_owned()
    }
}

/// Seatbelt permits creation only. Pin the folders across the command,
/// exclude existing names and files brought in from elsewhere, and never
/// infer ownership from a failed initial enumeration.
#[cfg(target_os = "macos")]
pub(crate) struct Creations {
    roots: Vec<(Dir, u64)>,
    before: std::collections::HashSet<(u64, u64, std::ffi::OsString)>,
    start: std::time::SystemTime,
}

#[cfg(target_os = "macos")]
impl Creations {
    pub fn snapshot(shares: Vec<(PathBuf, bool)>) -> Self {
        let mut before = std::collections::HashSet::new();
        let mut roots = vec![];
        for (path, ro) in shares {
            if ro { continue; }
            let Ok(root) = Dir::open_exact(&mac_path(&path)) else { continue };
            let Ok(st) = root.stat_self() else { continue };
            if visit(&root, st.dev, 0, &mut |parent, name, _| {
                before.insert((st.dev, parent.stat_self()?.ino, name.to_owned()));
                Ok(())
            }).is_ok() {
                roots.push((root, st.dev));
            }
        }
        Self { roots, before, start: std::time::SystemTime::now() }
    }

    pub fn finish(self, end: std::time::SystemTime, outputs: Outputs) {
        for (root, dev) in self.roots {
            let _ = visit(&root, dev, 0, &mut |dir, name, st| {
                if st.kind != Kind::File || self.before.contains(&(dev, dir.stat_self()?.ino, name.to_owned())) {
                    return Ok(());
                }
                let Ok(file) = dir.open_file(Path::new(name)) else { return Ok(()) };
                let meta = file.metadata()?;
                if meta.created().is_ok_and(|birth| (self.start..=end).contains(&birth))
                    && meta.modified().is_ok_and(|modified| modified <= end)
                    && Stat::file(&file)? == st
                {
                    outputs.record(st)?;
                }
                Ok(())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_recorded_agent_and_revision_can_edit_again() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("draft");
        let alias = tmp.path().join("link");
        let outputs = Outputs::new(tmp.path(), "author");
        fs::write(&file, "draft").unwrap();
        let revision = || Stat::file(&fs::File::open(&file).unwrap()).unwrap();
        let original = revision();
        assert!(!outputs.owns(original));
        outputs.record(original).unwrap();
        assert!(Outputs::new(tmp.path(), "author").owns(revision()));
        assert!(!Outputs::new(tmp.path(), "reader").owns(revision()));
        fs::hard_link(&file, &alias).unwrap();
        assert!(!outputs.owns(revision()));
        fs::remove_file(alias).unwrap();
        // Some temporary filesystems only advance ctime once per clock tick.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&file, "other").unwrap();
        fs::File::open(&file).unwrap().set_modified(original.modified()).unwrap();
        assert!(!outputs.owns(revision()));
        fs::rename(&file, tmp.path().join("archive")).unwrap();
        fs::write(&file, "draft").unwrap();
        assert!(!outputs.owns(revision()));
    }
}
