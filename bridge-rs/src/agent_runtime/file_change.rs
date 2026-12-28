//! A single operation on a configured volume. The sandbox never receives
//! write authority after consent. Keep the parent fd and check the revision
//! again after the answer, including for a deferred approval.
use super::{profile::LoadedProfile, sandbox_exec::ApprovalCallback};
use crate::authored_files::Outputs;
use crate::beneath::{Dir, Kind, Stat};
use crate::Dict;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

pub(super) const GUIDE: &str = "Use file_change for a mounted file. Only deleting or replacing a protected file needs the person's OK.";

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

    /// A folder the person mounted writable is the agent's own, wherever it is: written without a card nor a guard.
    pub fn own(&self) -> bool {
        !self.readonly && !self.target.starts_with(super::skill_files::MOUNT)
            && !crate::sandbox::MANAGED.iter().any(|dir| self.target == Path::new(dir))
    }

    pub fn folder(&self, agent: &str, outputs: &Outputs) -> Result<PathBuf, String> {
        if self.source.starts_with('/') {
            return Ok(self.source.into());
        }
        if !self.source.starts_with('-')
            && self.source.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        {
            if let Some(path) = crate::sent_files::volume_made(self.source) {
                // Also cover a first mount before the server has saved its
                // volume state, and standalone tool runs without AppState.
                if (self.target == Path::new("/envoi") && self.source == crate::sandbox::outbox_volume(agent))
                    || (self.target == Path::new("/partage") && self.source == crate::shares::volume_name(agent))
                {
                    if let Err(error) = outputs.adopt(&path, self.source) {
                        tracing::warn!(volume = self.source, %error, "could not import earlier drafts");
                    }
                }
                return Ok(path);
            }
        }
        Err("local Podman volume unavailable".into())
    }
}

// Seatbelt programs see the host name. Translate it before applying the
// normal nested-mount, read-only and descriptor checks. Never resolve a
// user-supplied suffix through a symlink.
#[cfg(target_os = "macos")]
fn host_to_mount(mounts: &[Volume<'_>], path: &Path) -> Result<Option<PathBuf>, String> {
    use crate::authored_files::mac_path;
    let host = mac_path(path);
    let mut found = None;
    for vol in mounts.iter().filter(|v| v.source.starts_with('/')) {
        let source = mac_path(Path::new(vol.source));
        let Ok(rel) = host.strip_prefix(&source) else { continue };
        if vol.readonly || rel.as_os_str().is_empty() {
            return Err("read-only or mount root".into());
        }
        let mapped = vol.target.join(rel);
        if mounts.iter().any(|v| v.source != vol.source && v.target.starts_with(vol.target) && mapped.starts_with(v.target)) {
            return Err("ambiguous mounted path".into());
        }
        if found.as_ref().is_none_or(|(n, _)| *n < source.as_os_str().len()) {
            found = Some((source.as_os_str().len(), mapped));
        }
    }
    Ok(found.map(|(_, path)| path))
}

struct Target {
    parent: Dir,
    name: OsString,
    revision: Option<Stat>,
    label: String,
}

fn locate(profile: &LoadedProfile, raw: &str) -> Result<Target, String> {
    let path = Path::new(raw);
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err("use an absolute mounted path".into());
    }
    let mounts = profile.terminal.docker_volumes.iter().map(|s| Volume::parse(s)).collect::<Result<Vec<_>, _>>()?;
    #[cfg(target_os = "macos")]
    let mapped = host_to_mount(&mounts, path)?;
    #[cfg(target_os = "macos")]
    let path = mapped.as_deref().unwrap_or(path);
    let vol = Volume::at(profile, path).ok_or("unknown mounted path")?;
    if vol.target.starts_with(super::skill_files::MOUNT)
        || vol.readonly
        || mounts.iter().any(|v| v.target.starts_with(path) || (v.readonly && path.starts_with(v.target)))
    {
        return Err("read-only or mount root".into());
    }
    let rel = path.strip_prefix(vol.target).unwrap();
    let outputs = Outputs::new(&profile.data_dir, &profile.agent_name);
    let folder = vol.folder(&profile.agent_name, &outputs)?;
    #[cfg(target_os = "macos")]
    let folder = crate::authored_files::mac_path(&folder);
    let host = folder.join(rel);
    let under = |parent: &Path| {
        #[cfg(target_os = "macos")]
        let parent = crate::authored_files::mac_path(parent);
        host.starts_with(parent)
    };
    if profile.read_only_paths.iter().any(|p| under(p))
        || mounts.iter().any(|v| v.readonly && Path::new(v.source).is_absolute() && under(Path::new(v.source)))
    {
        return Err("read-only target".into());
    }
    let root = Dir::open_exact(&folder).map_err(|e| e.to_string())?;
    let (parent, name) = root.parent_of(rel).map_err(|e| e.to_string())?;
    if parent.stat_self().map_err(|e| e.to_string())?.dev != root.stat_self().map_err(|e| e.to_string())?.dev {
        return Err("unexpected nested filesystem".into());
    }
    let revision = match parent.stat(&name) {
        Ok(st) if matches!(st.kind, Kind::File | Kind::Dir) => Some(st),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        _ => return Err("invalid mounted target".into()),
    };
    // Delivery keys use the normalized path even after an atomic rewrite.
    let label: PathBuf = path.components().collect();
    Ok(Target { parent, name, revision, label: label.display().to_string() })
}

pub(super) async fn execute(
    profile: &LoadedProfile,
    args: &Dict,
    approve: Option<ApprovalCallback>,
) -> Result<String, String> {
    if profile.coexist_without_sandbox() || profile.is_family_or_project {
        return Err("file_change unavailable".into());
    }
    let path = args.get("path").and_then(Value::as_str).ok_or("missing path")?.to_owned();
    let action = args.get("action").and_then(Value::as_str).ok_or("missing action")?;
    if !matches!(action, "delete" | "replace" | "append" | "create") {
        return Err("invalid action".into());
    }
    let prof = profile.clone();
    let target = tokio::task::spawn_blocking(move || locate(&prof, &path)).await.map_err(|e| e.to_string())??;
    let (content, source) = (args.get("content").and_then(Value::as_str), args.get("source").and_then(Value::as_str));
    if action != "delete" && content.is_some() == source.is_some() {
        return Err("provide content or a workspace source".into());
    }
    if action == "create" && target.revision.is_some() {
        return Err("file already exists".into());
    }
    if action == "delete" && target.revision.is_none() {
        return Err("missing target".into());
    }
    let outputs = Outputs::new(&profile.data_dir, &profile.agent_name);
    let own = target.revision.is_none_or(|st| outputs.owns(st));
    if target.revision.is_some_and(|st| st.kind == Kind::Dir)
        && (action != "delete" || !target.parent.sub_one(&target.name).and_then(|d| d.entries_at_most(1))
            .is_ok_and(|(items, more)| !more && items.is_empty())) {
        return Err("only an empty directory can be deleted".into());
    }
    let delivered = || outputs.delivered(Path::new(&target.label), &target.parent, &target.name).unwrap_or(true);
    let ask = match action {
        "delete" => !own || (target.revision.is_some_and(|st| st.kind == Kind::File) && delivered()),
        "replace" => !own && !Volume::at(profile, Path::new(&target.label)).is_some_and(|v| v.own()),
        _ => false,
    };
    if let Some(st) = target.revision.filter(|_| ask) {
        let request = json!({"tool":"file_change","action":action,"path":target.label,
            "replace":action == "replace","modified":st.mtime,"revision":[st.dev,st.ino,st.mtime_nsec,st.size,st.ctime,st.ctime_nsec]})
        .to_string();
        let Some(cb) = approve else { return Err(GUIDE.into()) };
        if !cb(request, "file_change".into()).await {
            return Err("Permission denied. Nothing changed.".into());
        }
    }
    let action = action.to_owned();
    let mut source = source
        .map(|s| {
            let (dir, rel) = super::builtin_tools::placed(profile, s, false)?;
            dir.open_file(&rel).map_err(|e| e.to_string())
        })
        .transpose()?;
    let content = content.unwrap_or("").to_owned();
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        let Target { parent, name, revision, label } = target;
        let check = || {
            if let Some(st) = revision {
                if parent.stat(&name)? != st {
                    return Err(io::Error::other("target changed"));
                }
            }
            Ok(())
        };
        check()?;
        if action == "delete" {
            let st = revision.unwrap();
            if !ask && st.kind == Kind::File && outputs.delivered(Path::new(&label), &parent, &name)? {
                return Err(io::Error::other("target has been delivered"));
            }
            return if st.kind == Kind::Dir { parent.rmdir(&name) } else { parent.unlink(&name) };
        }
        let mut fill = |out: &mut std::fs::File| -> io::Result<()> {
            if let Some(input) = &mut source {
                let size = input.metadata()?.len();
                io::copy(&mut std::io::Read::take(input, size), out)?;
            } else {
                out.write_all(content.as_bytes())?;
            }
            Ok(())
        };
        if action == "append" && revision.is_some() {
            let mut out = parent.open_append(Path::new(&name))?;
            if Some(Stat::file(&out)?) != revision { return Err(io::Error::other("target changed")); }
            fill(&mut out)?;
            if own { outputs.record(Stat::file(&out)?)?; }
            return Ok(());
        }
        let mode = revision.map_or(0o600, |st| st.mode & 0o777);
        let mut published = None;
        parent.publish_file(&name, mode, None, revision.is_some(), |f| {
            fill(f)?;
            if own { published = Some(f.try_clone()?); }
            check()
        })?;
        if let Some(out) = published { outputs.record(Stat::file(&out)?)?; }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    Ok("Done".into())
}
