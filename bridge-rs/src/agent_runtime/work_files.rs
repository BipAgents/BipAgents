//! A literal cleanup in the agent's private workspace. Never approve a shell string on
//! the strength of a path. On a local machine /workspace is a file-tool alias, not a
//! host path: use the same directory descriptors as write_file, without starting sh.

use std::io;
use std::path::{Component, Path, PathBuf};

use super::profile::LoadedProfile;
use crate::beneath::{Dir, Kind};
use crate::config::Config;

pub(crate) struct Removal {
    pub targets: Vec<String>,
    pub(crate) recursive: bool,
    force: bool,
    directory: bool,
}

impl Removal {
    pub(crate) fn parse(command: &str) -> Option<Self> {
        if command.contains(['\n', '\r', '\\', ';', '|', '&', '>', '<', '`', '(', ')', '#', '*', '?', '[', '{']) {
            return None;
        }
        if command.contains("$TMPDIR") && command.contains('\'') {
            return None;
        }
        let args = shlex::split(command)?;
        let (tool, args) = args.split_first()?;
        if !matches!(tool.as_str(), "rm" | "rmdir" | "unlink") {
            return None;
        }
        let mut op = Self { targets: vec![], recursive: false, force: false, directory: tool == "rmdir" };
        let mut options = true;
        for arg in args {
            if options && arg == "--" {
                options = false;
            } else if options && arg.starts_with('-') {
                if tool != "rm" || arg == "-" || !op.targets.is_empty() {
                    return None;
                }
                match arg.as_str() {
                    "--recursive" => op.recursive = true,
                    "--force" => op.force = true,
                    _ => {
                        for c in arg[1..].chars() {
                            match c {
                                'r' | 'R' => op.recursive = true,
                                'f' => op.force = true,
                                _ => return None,
                            }
                        }
                    }
                }
            } else {
                if arg.is_empty() || arg.starts_with('~') || arg.strip_prefix("$TMPDIR/").unwrap_or(arg).contains('$') {
                    return None;
                }
                op.targets.push(arg.clone());
            }
        }
        (!op.targets.is_empty() && (tool != "unlink" || op.targets.len() == 1)).then_some(op)
    }

    pub(super) fn local(&self, profile: &LoadedProfile) -> Option<Vec<PathBuf>> {
        self.targets.iter().map(|t| relative(&profile.terminal.cwd, t)).collect()
    }

    pub(super) fn execute(&self, root: &Dir, paths: &[PathBuf]) -> io::Result<()> {
        for (rel, raw) in paths.iter().zip(&self.targets) {
            let remove = || {
                let parent = root.sub(rel.parent().unwrap())?;
                let name = rel.file_name().unwrap();
                if raw.ends_with('/') && parent.stat(name)?.kind != Kind::Dir {
                    return Err(io::Error::from(io::ErrorKind::NotADirectory));
                }
                if self.directory {
                    parent.rmdir(name)
                } else if self.recursive {
                    parent.remove(name).map(|_| ())
                } else {
                    parent.unlink(name)
                }
            };
            match remove() {
                Err(e) if self.force && e.kind() == io::ErrorKind::NotFound => (),
                other => other?,
            }
        }
        Ok(())
    }
}

pub(crate) fn relative(cwd: &Path, target: &str) -> Option<PathBuf> {
    let path = Path::new(target);
    let rel = if let Some(t) = target.strip_prefix("$TMPDIR/") {
        Path::new(".tmp").join(t)
    } else if path.is_absolute() {
        path.strip_prefix("/workspace").or_else(|_| path.strip_prefix(cwd)).ok()?.to_owned()
    } else {
        path.to_owned()
    };
    if rel.file_name().is_none()
        || target.trim_end_matches('/').ends_with("/.")
        || rel.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(rel.components().filter(|c| matches!(c, Component::Normal(_))).collect())
}

/// A sent file may be named by any of the paths accepted by give_file and MEDIA.
/// The copy lives outside the workspace. A draft renamed to match a delivery errs on the safe side.
pub(crate) fn handed_over(
    config: &Config,
    agent: &str,
    cwd: &Path,
    rel: &Path,
) -> io::Result<Option<std::fs::Metadata>> {
    for path in [rel.into(), Path::new("/workspace").join(rel), cwd.join(rel), Path::new("/envoi").join(rel)] {
        let path = path.to_str().ok_or_else(|| io::Error::other("invalid workspace path"))?;
        let Some(copy) = crate::sent_files::copy_path(config, agent, path) else { continue };
        for candidate in [&copy, &crate::sent_files::delivery_marker(&copy)] {
            match candidate.symlink_metadata() {
                Ok(metadata) => return Ok(Some(metadata)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
    }
    Ok(None)
}

/// Check the entire request before removing anything, including deliveries inside a folder.
/// An unreadable, linked or unreasonably large tree isn't evidence of private drafts.
pub(super) fn private(config: &Config, profile: &LoadedProfile, root: &Dir, paths: &[PathBuf]) -> io::Result<bool> {
    fn check(config: &Config, profile: &LoadedProfile, parent: &Dir, rel: &Path, left: &mut usize) -> io::Result<bool> {
        if *left == 0 || rel.components().count() > crate::beneath::MAX_DEPTH {
            return Ok(false);
        }
        *left -= 1;
        if handed_over(config, &profile.agent_name, &profile.terminal.cwd, rel)?.is_some() {
            return Ok(false);
        }
        let name = rel.file_name().unwrap();
        let st = parent.stat(name)?;
        if st.dev != parent.stat_self()?.dev {
            return Ok(false);
        }
        match st.kind {
            Kind::File => Ok(st.nlink == 1),
            Kind::Dir => {
                let sub = parent.sub_one(name)?;
                let (entries, more) = sub.entries_at_most(*left)?;
                if more {
                    return Ok(false);
                }
                for child in entries.keys() {
                    if !check(config, profile, &sub, &rel.join(child), left)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    let mut left = 4096;
    for rel in paths {
        let parent = match root.sub(rel.parent().unwrap()) {
            Ok(parent) => parent,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if parent.stat_self()?.dev != root.stat_self()?.dev {
            return Ok(false);
        }
        if parent.stat(rel.file_name().unwrap()).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            continue;
        }
        if !check(config, profile, &parent, rel, &mut left)? {
            return Ok(false);
        }
    }
    Ok(true)
}
