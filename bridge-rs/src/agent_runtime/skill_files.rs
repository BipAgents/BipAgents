//! The terminal, skill_view and skill_manage share one filtered catalog. Never
//! mount a profile (or relabel a person's ~/.hermes) to give a script its files.
use std::collections::{BTreeMap, HashSet};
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

pub(super) fn open_root(p: &LoadedProfile, home: &Path, create: bool) -> io::Result<Dir> {
    let dir =
        if let Ok(rel) = home.strip_prefix(&p.hub_dir) { Dir::open(&p.hub_dir)?.sub(rel)? } else { Dir::open(home)? };
    if create {
        dir.make_dirs(Path::new("skills"), None)
    } else {
        dir.sub(Path::new("skills"))
    }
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
    for (name, stat) in dir.entries()? {
        let Some(name) = name.to_str() else { continue };
        let path = rel.join(name);
        let Some(raw) = path.to_str() else { continue };
        let allowed = support_path(raw);
        match stat.kind {
            Kind::Dir if allowed || SUPPORT.contains(&raw) => files(&dir.sub(Path::new(name))?, &path, visit)?,
            Kind::File if allowed || matches!(raw, GUIDE | "defaults.json") => {
                if let Ok(file) = regular(dir, Path::new(name)) {
                    visit(&path, file)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn view(p: &LoadedProfile, args: &Map<String, Value>, mode: Option<SandboxMode>) -> Result<String, String> {
    let name = identifier(args)?;
    let skill = find(p, name).ok_or_else(|| format!("Skill `{name}` not found"))?;
    let dir = open_root(p, skill.home, false).and_then(|root| root.sub(&skill.relative)).map_err(|e| e.to_string())?;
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
    let root = open_root(p, &p.profile_dir, action == "create").map_err(|e| e.to_string())?;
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
        let (parent, leaf) = root.parent_of(&relative).map_err(|e| e.to_string())?;
        parent.remove(&leaf).map_err(|e| e.to_string())?;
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
        let src = open_root(p, skill.home, false)?.sub(&skill.relative)?;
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
