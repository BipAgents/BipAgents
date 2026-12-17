//! The terminal, skill_view and skill_manage share one filtered catalog. Never
//! mount a profile (or relabel a person's ~/.hermes) to give a script its files.
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use super::builtin_tools::is_valid_skill_name;
use super::profile::{load_skills, scan_untrusted_memory_or_skill, LoadedProfile, SkillMeta};
use super::sandbox_exec::SandboxMode;
use crate::beneath::{Dir, Kind, MAX_DEPTH};

pub(super) const MOUNT: &str = "/root/.hermes/skills";
const GUIDE: &str = "SKILL.md";
const SUPPORT: [&str; 4] = ["scripts", "references", "templates", "assets"];
const MAX_TEXT: u64 = 1024 * 1024;
static WRITES: Mutex<()> = Mutex::new(());

fn profile_home(p: &LoadedProfile, home: &Path) -> io::Result<Dir> {
    if let Ok(rel) = home.strip_prefix(&p.hub_dir) {
        Dir::open(&p.hub_dir)?.sub(rel)
    } else {
        Dir::open(home)
    }
}

fn protected(name: &OsStr) -> bool {
    matches!(
        name.to_string_lossy().to_ascii_lowercase().as_str(),
        ".ssh" | ".gnupg" | ".env" | ".password-store" | ".vault" | "vault" | "vaults"
    )
}

fn owned_by_user(home_uid: u32, target_uid: u32) -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    home_uid == uid && target_uid == uid
}

// A person can keep a skill in a separate checkout. The link only selects a
// directory. Open the checked path again beneath HOME, without following any
// link, and use that descriptor for the guide and all attachments.
fn linked_directory(p: &LoadedProfile, target: &Path) -> io::Result<Dir> {
    let deny = || io::Error::new(io::ErrorKind::PermissionDenied, "unsafe skill directory");
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(deny)?).canonicalize()?;
    let relative = target.strip_prefix(&home).map_err(|_| deny())?;
    let under = |path: &Path| target.starts_with(path.canonicalize().as_deref().unwrap_or(path));
    let in_profiles = under(&p.hub_dir.join("profiles")) || under(&home.join(".hermes/profiles"));
    if home.parent().is_none()
        || relative.as_os_str().is_empty()
        || relative.iter().any(protected)
        || [
            ".ssh",
            ".gnupg",
            ".password-store",
            ".config/bipagents",
            ".local/share/bipagents",
            "Library/Application Support/BipAgents",
        ]
        .iter()
        .any(|d| under(&home.join(d)))
        || under(&p.data_dir)
        || (in_profiles && (p.profile_dir == p.hub_dir || !under(&p.profile_dir)))
        || p.other_profiles.iter().any(|d| under(d))
    {
        return Err(deny());
    }
    let base = Dir::open_exact(&home)?;
    let dir = base.sub(relative)?;
    if !owned_by_user(base.stat_self()?.uid, dir.stat_self()?.uid) {
        return Err(deny());
    }
    Ok(dir)
}

pub(super) struct ReadDir<'a> {
    pub(super) dir: Dir,
    profile: &'a LoadedProfile,
    linked: bool,
}

impl<'a> ReadDir<'a> {
    pub(super) fn root(p: &'a LoadedProfile, home: &Path) -> io::Result<Option<Self>> {
        let base = Self { dir: profile_home(p, home)?, profile: p, linked: false };
        let name = OsStr::new("skills");
        match base.dir.stat(name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            stat => base.open(name, stat?.kind, true).map(Some),
        }
    }

    fn open(&self, name: &OsStr, kind: Kind, root: bool) -> io::Result<Self> {
        let linked = self.linked || kind == Kind::Link;
        let dir = if linked {
            let path = self.dir.real_path()?;
            let target =
                if kind == Kind::Link { path.join(self.dir.read_link(name)?).canonicalize()? } else { path.join(name) };
            let checked = linked_directory(self.profile, &target)?;
            // Only the skills root may link to a collection. A child link
            // must end at one skill, never start another recursive walk.
            if !root && kind == Kind::Link {
                regular(&checked, Path::new(GUIDE))?;
            }
            checked
        } else {
            self.dir.sub_one(name)?
        };
        Ok(Self { dir, profile: self.profile, linked })
    }

    pub(super) fn child(&self, name: &OsStr, kind: Kind) -> io::Result<Self> {
        self.open(name, kind, false)
    }
}

fn source(p: &LoadedProfile, skill: &Skill<'_>) -> io::Result<Dir> {
    let mut at = ReadDir::root(p, skill.home)?.ok_or(io::ErrorKind::NotFound)?;
    for name in skill.relative.iter() {
        at = at.child(name, at.dir.stat(name)?.kind)?;
    }
    Ok(at.dir)
}

pub(super) fn skipped(path: &Path, error: &io::Error) {
    tracing::warn!(?path, %error, "skill directory skipped");
}

fn regular(dir: &Dir, path: &Path) -> io::Result<std::fs::File> {
    let file = dir.open_file(path)?;
    if file.metadata()?.nlink() != 1 {
        return Err(io::Error::other("linked skill file"));
    }
    Ok(file)
}

pub(super) fn text(dir: &Dir, path: &Path) -> io::Result<String> {
    let mut content = String::new();
    regular(dir, path)?.take(MAX_TEXT + 1).read_to_string(&mut content)?;
    if content.len() as u64 > MAX_TEXT {
        return Err(io::Error::other("skill file exceeds 1 MiB"));
    }
    Ok(content)
}

struct Skill<'a> {
    home: &'a Path,
    relative: PathBuf,
    meta: SkillMeta,
}

fn catalog(p: &LoadedProfile) -> impl Iterator<Item = Skill<'_>> {
    let mut paths = HashSet::new();
    load_skills(p).into_iter().filter_map(move |meta| {
        let home = if meta.path.starts_with(p.profile_dir.join("skills")) { &p.profile_dir } else { &p.hub_dir };
        let relative = meta.path.parent()?.strip_prefix(home.join("skills")).ok()?.to_owned();
        if relative.as_os_str().is_empty() || !paths.insert(relative.clone()) {
            return None;
        }
        Some(Skill { home, relative, meta })
    })
}

fn find<'a>(p: &'a LoadedProfile, name: &str) -> Option<Skill<'a>> {
    catalog(p).find(|s| s.relative == Path::new(name) || s.meta.name == name)
}

fn field<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("skill: missing `{key}`"))
}

fn identifier(args: &Map<String, Value>) -> Result<&str, String> {
    let name = field(args, "name")?;
    if !name.split('/').all(is_valid_skill_name) || name.split('/').count() > 2 {
        return Err("invalid skill name or category".into());
    }
    Ok(name)
}

fn support_path(path: &str) -> bool {
    let Some((folder, rest)) = path.split_once('/') else { return false };
    SUPPORT.contains(&folder)
        && rest.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !protected(OsStr::new(part))
                && part != "__pycache__"
                && !part.contains(['\\', '\0'])
                && !part.chars().any(char::is_control)
        })
        && rest.split('/').count() < MAX_DEPTH
}

fn target(args: &Map<String, Value>, allow_guide: bool) -> Result<&Path, String> {
    let raw = match args.get("file_path") {
        None | Some(Value::Null) if allow_guide => GUIDE,
        _ => field(args, "file_path")?,
    };
    if !(support_path(raw) || (allow_guide && raw == GUIDE)) {
        return Err("expected a relative skill file under scripts/, references/, templates/ or assets/".into());
    }
    Ok(Path::new(raw))
}

// Only a guide and its attachments belong to the skill. Ignore hidden files,
// other skills, links and special files rather than copying the whole skills tree.
fn files(dir: &Dir, rel: &Path, visit: &mut impl FnMut(&Path, std::fs::File) -> io::Result<()>) -> io::Result<()> {
    let entries = match dir.entries() {
        Ok(entries) => entries,
        Err(e) => {
            skipped(rel, &e);
            return Ok(());
        }
    };
    for (name, stat) in entries {
        if stat.kind == Kind::Link || protected(&name) {
            skipped(&rel.join(name), &io::Error::other("linked or private skill entry"));
            continue;
        }
        let Some(name) = name.to_str() else { continue };
        let path = rel.join(name);
        let Some(raw) = path.to_str() else { continue };
        let allowed = support_path(raw);
        match stat.kind {
            Kind::Dir if allowed || SUPPORT.contains(&raw) => match dir.sub_one(OsStr::new(name)) {
                Ok(child) => files(&child, &path, visit)?,
                Err(e) => skipped(&path, &e),
            },
            Kind::File if allowed || matches!(raw, GUIDE | "defaults.json") => match regular(dir, Path::new(name)) {
                Ok(file) => visit(&path, file)?,
                Err(e) => skipped(&path, &e),
            },
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn view(p: &LoadedProfile, args: &Map<String, Value>, mode: Option<SandboxMode>) -> Result<String, String> {
    let name = identifier(args)?;
    let skill = find(p, name).ok_or_else(|| format!("Skill `{name}` not found"))?;
    let dir = source(p, &skill).map_err(|e| e.to_string())?;
    let file = target(args, true)?;
    let mut content = text(&dir, file).map_err(|e| e.to_string())?;
    let root = match mode {
        Some(SandboxMode::Podman) | None => PathBuf::from(MOUNT),
        Some(SandboxMode::MacSeatbelt) => refresh(p).map_err(|e| e.to_string())?.0,
        Some(SandboxMode::ExpertUnsandboxed) => skill.home.join("skills"),
    };
    let skill_dir = root.join(&skill.relative);
    let mut linked: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    if file == Path::new(GUIDE) {
        content = content
            .replace("${HERMES_SKILL_DIR}", &skill_dir.to_string_lossy())
            .replace(MOUNT, &root.to_string_lossy());
        files(&dir, Path::new(""), &mut |path, _| {
            if let Some((kind, _)) = path.to_string_lossy().split_once('/') {
                linked.entry(kind.to_owned()).or_default().push(path.to_owned());
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(json!({"success": true, "name":skill.meta.name, "skill_dir":skill_dir,
        "path":skill_dir.join(file), "content":content, "linked_files":linked})
    .to_string())
}

/// Only skills created through this profile's tool have proof of ownership.
/// A new directory at the same name must not inherit that proof.
fn provenance(p: &LoadedProfile, relative: &Path, dir: &Dir) -> io::Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let st = dir.stat_self()?;
    let key = format!("{}:{}:{}:{}", p.agent_name, relative.display(), st.dev, st.ino);
    Ok(p.data_dir.join("authored-skills").join(hex::encode(Sha256::digest(key))))
}

pub(super) fn protected_change(config: &crate::config::Config, p: &LoadedProfile, args: &crate::Dict) -> Option<(String, crate::beneath::Stat)> {
    let action = field(args, "action").ok()?;
    if !matches!(action, "delete" | "edit" | "patch" | "write_file") { return None; }
    let skill = find(p, identifier(args).ok()?)?;
    if skill.home != p.profile_dir { return None; }
    let dir = source(p, &skill).ok()?;
    if action == "delete" {
        if provenance(p, &skill.relative, &dir).is_ok_and(|marker| marker.is_file()) { return None; }
    } else {
        // Old local skills predate the author's marker. Only a known incoming
        // library version (including a restore by the person) needs a card.
        let library = crate::skill_library::load(config);
        let entry = library.skills.get(&skill.meta.name)?;
        let holder = entry.holders.get(&p.agent_name)?;
        if holder.gone || Path::new(&holder.folder) != skill.relative { return None; }
        let author = entry.versions.iter().find(|v| v.n == holder.version)
            .map_or(&entry.made_by, |v| &v.agent);
        if author == &p.agent_name { return None; }
    }
    let file = if action == "delete" { Path::new(GUIDE) } else { target(args, true).ok()? };
    let (parent, name) = dir.parent_of(file).ok()?;
    Some((skill.meta.name, parent.stat(&name).ok()?))
}

pub(super) fn manage(p: &LoadedProfile, args: &Map<String, Value>, guest: bool) -> Result<String, String> {
    if guest {
        return Err("Skills cannot be modified during guest turns.".into());
    }
    let action = field(args, "action")?;
    let name = identifier(args)?;
    let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let found = find(p, name);
    if found.as_ref().is_some_and(|s| s.home != p.profile_dir) {
        return Err("Shared hub skills are read-only.".into());
    }
    let relative = match action {
        "create" if found.is_none() && is_valid_skill_name(name) => match args.get("category") {
            None | Some(Value::Null) => PathBuf::from(name),
            Some(Value::String(c)) if is_valid_skill_name(c) => Path::new(c).join(name),
            _ => return Err("invalid skill category".into()),
        },
        "create" => return Err("Skill already exists or invalid name.".into()),
        _ => found.ok_or_else(|| format!("Skill `{name}` not found in this profile"))?.relative,
    };
    // Modification always walks the original names without following links.
    let home = profile_home(p, &p.profile_dir).map_err(|e| e.to_string())?;
    let root =
        if action == "create" { home.make_dirs(Path::new("skills"), None) } else { home.sub(Path::new("skills")) }
            .map_err(|e| e.to_string())?;
    if action == "create" {
        // Do not turn a category into a skill whose deletion could erase its children.
        if root.sub(&relative).is_ok() {
            return Err("Skill directory already exists.".into());
        }
        if let Some(category) = relative.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            if root.sub(category).is_ok_and(|dir| dir.stat(std::ffi::OsStr::new(GUIDE)).is_ok()) {
                return Err("A skill cannot contain another skill.".into());
            }
        }
    }
    if action == "delete" {
        let dir = root.sub(&relative).map_err(|e| e.to_string())?;
        let marker = provenance(p, &relative, &dir);
        let (parent, leaf) = root.parent_of(&relative).map_err(|e| e.to_string())?;
        parent.remove(&leaf).map_err(|e| e.to_string())?;
        if let Ok(marker) = marker { let _ = std::fs::remove_file(marker); }
        return Ok(format!("Deleted skill `{name}`."));
    }
    let file = target(args, action != "write_file")?;
    let content = match action {
        "create" | "edit" if file == Path::new(GUIDE) => field(args, "content")?.to_owned(),
        "write_file" => field(args, "file_content")?.to_owned(),
        "patch" => {
            let old = field(args, "old_string")?;
            let new = field(args, "new_string")?;
            let all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
            let before = text(&root, &relative.join(file)).map_err(|e| e.to_string())?;
            let matches = if old.is_empty() { 0 } else { before.matches(old).count() };
            if matches == 0 || (!all && matches != 1) {
                return Err("patch requires a unique old_string, or replace_all for repeated matches".into());
            }
            // Bound the allocation before expanding a repeated match.
            let kept = before.len() - matches * old.len();
            if new.len() > (MAX_TEXT as usize - kept) / matches {
                return Err("patched skill file exceeds 1 MiB".into());
            }
            before.replace(old, new)
        }
        _ => return Err("Invalid skill action or file_path".into()),
    };
    if content.len() as u64 > MAX_TEXT {
        return Err("skill file exceeds 1 MiB".into());
    }
    scan_untrusted_memory_or_skill(&content)?;
    let dest = relative.join(file);
    let parent = root.make_dirs(dest.parent().unwrap(), None).map_err(|e| e.to_string())?;
    let leaf = dest.file_name().unwrap();
    let mode = match parent.stat(leaf) {
        Ok(st) if st.kind == Kind::File && action != "create" => {
            regular(&parent, Path::new(leaf)).map_err(|e| e.to_string())?;
            st.mode & 0o777
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0o600,
        _ => return Err("Skill file already exists or is not a regular file.".into()),
    };
    parent.write_file(leaf, mode, None, |f| f.write_all(content.as_bytes())).map_err(|e| e.to_string())?;
    if action == "create" {
        if let Ok(marker) = provenance(p, &relative, &parent) {
            let _ = std::fs::create_dir_all(marker.parent().unwrap()).and_then(|_| std::fs::write(marker, []));
        }
    }
    Ok(format!("Saved `{}` in skill `{name}`.", file.display()))
}

// Keep the bind-mounted directory itself stable. New files and atomic edits are
// visible on the next exec without replacing a live container or losing installs.
pub(super) fn refresh(p: &LoadedProfile) -> io::Result<(PathBuf, String)> {
    use sha2::{Digest, Sha256};
    let mut key = Sha256::new();
    key.update(p.agent_name.as_bytes());
    key.update([0]);
    key.update(p.profile_dir.as_os_str().as_encoded_bytes());
    let relative = Path::new("skill-mounts").join(hex::encode(key.finalize())).join("skills");
    let mount = Dir::open_or_make(&p.data_dir)?.make_dirs(&relative, Some(0o700))?;
    let mut keep = HashSet::new();
    for skill in catalog(p) {
        let src = match source(p, &skill) {
            Ok(dir) => dir,
            Err(e) => {
                skipped(&skill.relative, &e);
                continue;
            }
        };
        files(&src, Path::new(""), &mut |path, mut file| {
            let dest = skill.relative.join(path);
            if !keep.insert(dest.clone()) {
                return Ok(());
            }
            let parent = dest.parent().unwrap();
            // The profile can replace a directory by a file or vice versa.
            // Remove stale nodes only inside the private mirror, never in Hermes.
            for path in
                parent.ancestors().take_while(|d| !d.as_os_str().is_empty()).collect::<Vec<_>>().into_iter().rev()
            {
                if keep.insert(path.to_owned()) {
                    let (at, name) = mount.parent_of(path)?;
                    if let Ok(st) = at.stat(&name) {
                        if st.kind == Kind::Dir {
                            continue;
                        }
                        at.remove(&name)?;
                    }
                    at.mkdir(&name, 0o700)?;
                }
            }
            let folder = mount.sub(parent)?;
            let leaf = dest.file_name().unwrap();
            if folder.stat(leaf).is_ok_and(|st| st.kind != Kind::File) {
                folder.remove(leaf)?;
            }
            let stat = file.metadata()?;
            let mode = (stat.mode() & 0o100) | 0o600;
            if folder.stat(leaf).is_ok_and(|s| {
                s.kind == Kind::File
                    && s.size == stat.len()
                    && s.mtime == stat.mtime()
                    && s.mtime_nsec == stat.mtime_nsec()
                    && s.mode == mode
            }) {
                return Ok(());
            }
            folder.write_file(leaf, mode, stat.modified().ok(), |dst| io::copy(&mut file, dst).map(|_| ()))
        })?;
    }
    fn prune(dir: &Dir, rel: &Path, keep: &HashSet<PathBuf>) -> io::Result<()> {
        for (name, stat) in dir.entries()? {
            let child = rel.join(&name);
            if !keep.contains(&child) {
                dir.remove(&name)?;
            } else if stat.kind == Kind::Dir {
                prune(&dir.sub_one(&name)?, &child, keep)?;
            }
        }
        Ok(())
    }
    prune(&mount, Path::new(""), &keep)?;
    let st = mount.stat_self()?;
    Ok((mount.real_path()?, format!("v1-{}-{}", st.dev, st.ino)))
}

#[cfg(test)]
mod tests;
