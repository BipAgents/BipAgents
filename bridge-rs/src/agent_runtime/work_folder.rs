//! An agent's working folder on a computer linked to an account. The person may have put a link in its place, to a
//! folder of theirs (`~/Documents/project`): it is followed and keeps its rights. Never into a private folder, and
//! never by a link an agent could have made: the folder is opened once, checked through that descriptor, and the
//! same one serves the file tools, Seatbelt and the container.

use std::io;
use std::path::{Path, PathBuf};

use super::profile::LoadedProfile;
use super::sandbox_exec::{mounts_of, sensitive_dirs};
use crate::beneath::Dir;

/// Where a path really is, the names that don't exist kept as they are.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => real(parent).join(name),
        _ => path.to_owned(),
    })
}

fn is_own(profile: &LoadedProfile, at: &Path) -> bool {
    at == real(&profile.profile_dir).join("workspace")
}

/// `at` is a folder of BipAgents, of Hermes or of the person's keys, is inside one, or holds one (home, `/`).
fn private(profile: &LoadedProfile, at: &Path) -> bool {
    let home = PathBuf::from(crate::py::expanduser("~"));
    let mut dirs = sensitive_dirs(&home);
    // passwords, the programs and what starts them
    dirs.extend([".password-store", "BipAgents", ".local/bin", ".config/systemd", "Library/LaunchAgents",
                 "Library/Application Support/BipAgents"].map(|d| home.join(d)));
    dirs.extend(std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_owned)));
    dirs.extend([&profile.hub_dir, &profile.profile_dir, &profile.data_dir].map(Clone::clone));
    dirs.extend(profile.other_profiles.iter().cloned());
    dirs.iter().filter(|dir| dir.is_absolute()).map(|dir| real(dir)).any(|dir| at.starts_with(&dir) || dir.starts_with(at))
}

/// An agent can write in `holder`, its own shared folders or another agent's: a link found there is not the person's.
fn agents_write_in(profile: &LoadedProfile, holder: &Path) -> bool {
    if real(&profile.profile_dir).starts_with(holder) {
        return false; // the profile's folder itself or one above it
    }
    let shared = |volumes: &[String]| {
        mounts_of(volumes).iter().any(|(dir, read_only)| !read_only && holder.starts_with(real(dir)))
    };
    shared(&profile.terminal.docker_volumes)
        || profile.other_profiles.iter().chain([&profile.hub_dir]).any(|dir| {
            holder.starts_with(real(&dir.join("workspace"))) || shared(&crate::shares::docker_volumes(dir))
        })
}

fn check(profile: &LoadedProfile, dir: &Dir) -> io::Result<PathBuf> {
    let at = dir.real_path()?;
    if !is_own(profile, &at) && private(profile, &at) {
        return Err(io::Error::other(format!(
            "the working folder {} leads to {}, which is private. Make it lead to another folder, for example one in Documents",
            profile.terminal.cwd.display(), at.display()
        )));
    }
    Ok(at)
}

/// A folder of the person's by its path: their links are followed, never one an agent could have made. That refusal alone
/// has no system error code.
pub(super) fn follow(profile: &LoadedProfile, path: &Path) -> io::Result<Dir> {
    Dir::open_following(path, |holder| {
        if agents_write_in(profile, holder) {
            return Err(io::Error::other(format!(
                "the folder {} goes through a link or a closed folder in {}, where an agent can write. Make it lead straight to the folder you want",
                path.display(), holder.display()
            )));
        }
        Ok(())
    })
}

/// Mounted from a place only a link of an agent's may lead to: left aside. Any other error is the engine's to say, which may
/// see what this account can't (a closed folder, a share that answers badly).
pub(super) fn left_aside(profile: &LoadedProfile, source: &str) -> bool {
    source.starts_with('/') && follow(profile, Path::new(source)).is_err_and(|e| e.raw_os_error().is_none())
}

/// What a sandbox opens: the agent's settings without those mounts. The rest works as before, the workspace included.
pub(super) fn safe_mounts(profile: &LoadedProfile) -> LoadedProfile {
    let mut safe = profile.clone();
    safe.terminal.docker_volumes.retain(|spec| {
        let aside = left_aside(profile, spec.split(':').next().unwrap_or(""));
        if aside {
            tracing::warn!(agent = %profile.agent_name, mount = %spec, "goes through a link where an agent can write: left out of its sandbox");
        }
        !aside
    });
    safe
}

pub(super) fn open(profile: &LoadedProfile) -> io::Result<Dir> {
    let cwd = &profile.terminal.cwd;
    let follow = || follow(profile, cwd);
    let absent = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    let dir = match follow() {
        // first use: made for this account only
        Err(e) if absent(&e) && cwd.starts_with(&profile.profile_dir) && cwd.symlink_metadata().is_err_and(|e| absent(&e)) => {
            let relative = cwd.strip_prefix(&profile.profile_dir).map_err(io::Error::other)?;
            Dir::open_or_make(&profile.profile_dir)?.make_dirs(relative, Some(0o700))?;
            follow()
        }
        other => other,
    }
    .map_err(|e| if absent(&e) {
        io::Error::other(format!("the working folder {} leads to a folder that doesn't exist. Create it, or choose another one", cwd.display()))
    } else { e })?;
    check(profile, &dir)?;
    Ok(dir)
}

/// The person's folder to mount for the container, with its identity: None for the profile's own workspace, mounted
/// by its path as before.
pub(super) fn elsewhere(profile: &LoadedProfile, root: &Dir) -> io::Result<Option<(PathBuf, String)>> {
    if profile.coexist_hermes || !crate::home_link::requires_sandbox(&profile.data_dir) {
        return Ok(None);
    }
    let at = check(profile, root)?;
    if is_own(profile, &at) {
        return Ok(None);
    }
    let st = root.stat_self()?;
    Ok(Some((at, format!("{}-{}", st.dev, st.ino))))
}
