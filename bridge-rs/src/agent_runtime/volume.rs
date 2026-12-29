//! A folder mounted in an agent's sandbox, as its configuration names it (`source:/target:options`).
use std::path::{Component, Path, PathBuf};

use super::profile::LoadedProfile;

pub(super) struct Volume<'a> {
    pub source: &'a str,
    pub target: &'a Path,
    pub readonly: bool,
}

impl<'a> Volume<'a> {
    pub fn parse(spec: &'a str) -> Result<Self, String> {
        let mut parts = spec.split(':');
        let source = parts.next().unwrap();
        let target = Path::new(parts.next().ok_or("missing volume target")?);
        let options = parts.next().unwrap_or("");
        if parts.next().is_some()
            || !target.is_absolute()
            || target == Path::new("/")
            || target.components().any(|c| c == Component::ParentDir)
            || source.is_empty()
        {
            return Err("unsupported sandbox volume".into());
        }
        let readonly =
            options.split(',').any(|s| s == "ro") || target.starts_with("/lecture") || target.starts_with("/fichiers");
        if readonly && options.split(',').any(|s| s == "rw") {
            return Err("conflicting read-only volume".into());
        }
        Ok(Self { source, target, readonly })
    }

    /// The most specific mount that holds `path`, its name in the sandbox: the one the agent's programs see there.
    pub fn at(profile: &'a LoadedProfile, path: &Path) -> Option<Self> {
        profile.terminal.docker_volumes.iter().filter_map(|s| Self::parse(s).ok())
            .filter(|v| path.starts_with(v.target)).max_by_key(|v| v.target.components().count())
    }

    /// A folder the person mounted writable is the agent's own, wherever it is: its file tools write there too.
    pub fn own(&self) -> bool {
        !self.readonly && !self.target.starts_with(super::skill_files::MOUNT)
            && !crate::sandbox::MANAGED.iter().any(|dir| self.target == Path::new(dir))
    }

    pub fn folder(&self) -> Result<PathBuf, String> {
        if self.source.starts_with('/') {
            return Ok(self.source.into());
        }
        if !self.source.starts_with('-')
            && self.source.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        {
            if let Some(path) = crate::sent_files::volume_made(self.source) {
                return Ok(path);
            }
        }
        Err("local Podman volume unavailable".into())
    }
}
