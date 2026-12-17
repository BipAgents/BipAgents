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
        let fallback = cwd.join(".tmp").symlink_metadata().is_ok_and(|m| !m.is_dir());
        Path::new(if fallback { ".tmp-private" } else { ".tmp" }).join(t)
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
    let lookup = |p: &Path| match p.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(Some(m)),
        Ok(_) => Err(io::Error::other("invalid delivery marker")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    if rel.is_relative() {
        // Never follow a link outside the workspace to inspect a file.
        if let Ok(file) = crate::sent_files::workspace_file(cwd, rel) {
            let key = crate::sent_files::identity_marker(config, agent, &file.metadata()?);
            if let Some(m) = lookup(&key)? { return Ok(Some(m)); }
        }
    }
    // Older copies did not have an inode marker. Keep their exact spelling
    // readable even after an engine switch or a retention pass.
    let mut keys = vec![rel.to_owned()];
    if rel.is_relative() {
        for base in ["/workspace", "/envoi", cwd.to_str().ok_or_else(|| io::Error::other("invalid workspace path"))?] {
            keys.push(Path::new(base).join(rel));
            keys.push(PathBuf::from(format!("{base}/./{}", rel.display())));
            keys.push(PathBuf::from(format!("{base}//{}", rel.display())));
        }
        keys.push(Path::new(".").join(rel));
    }
    for path in keys {
        let path = path.to_str().ok_or_else(|| io::Error::other("invalid workspace path"))?;
        let Some(copy) = crate::sent_files::raw_copy_path(config, agent, path) else { continue };
        for candidate in [&crate::sent_files::delivery_marker(&copy), &copy] {
            if let Some(m) = lookup(candidate)? { return Ok(Some(m)); }
        }
    }
    Ok(None)
}

/// Check the entire request before removing anything, including deliveries inside a folder.
/// An unreadable, linked or unreasonably large tree isn't evidence of private drafts.
pub(crate) fn private(config: &Config, profile: &LoadedProfile, root: &Dir, paths: &[PathBuf]) -> io::Result<bool> {
    if paths.iter().any(|rel| rel.file_name().is_none()) || !super::sandbox_exec::private_targets(profile, root, paths) {
        return Ok(false);
    }
    undelivered_tree(config, &profile.agent_name, &profile.terminal.cwd, root, paths, false)
}

/// The legacy housekeeping pass may remove a link itself, never its target.
/// It must still keep the whole draft if any descendant has been delivered.
pub(crate) fn undelivered_tree(config: &Config, agent: &str, cwd: &Path, root: &Dir, paths: &[PathBuf],
                              unlink_only: bool) -> io::Result<bool> {
    fn check(parent: &Dir, rel: &Path, left: &mut usize, allow_link: bool,
             delivered: &impl Fn(&Path) -> io::Result<bool>) -> io::Result<bool> {
        if *left == 0 || rel.components().count() > crate::beneath::MAX_DEPTH {
            return Ok(false);
        }
        *left -= 1;
        if delivered(rel)? {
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
                    if !check(&sub, &rel.join(child), left, allow_link, delivered)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Kind::Link => Ok(allow_link),
            _ => Ok(false),
        }
    }
    let delivered = |rel: &Path| Ok(handed_over(config, agent, cwd, rel)?.is_some());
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
        if !check(&parent, rel, &mut left, unlink_only, &delivered)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Moving a file removes its source, but can also replace a different destination.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Operand {
    pub path: String,
    pub replace: bool,
}

impl Operand {
    pub(crate) fn remove(path: String) -> Self { Self { path, replace: false } }
    fn write(path: String) -> Self { Self { path, replace: true } }
}

/// A delivery does not transfer ownership of the working original. Only
/// deletion needs the delivery history. Keep links and mounts protected.
pub(super) fn private_output(profile: &LoadedProfile, root: &Dir, rel: &Path) -> bool {
    if !super::sandbox_exec::private_targets(profile, root, &[rel.to_owned()]) { return false; }
    match root.parent_of(rel).and_then(|(dir, name)| dir.stat(&name)) {
        Ok(st) => st.kind == Kind::File && st.nlink == 1 && root.stat_self().is_ok_and(|r| r.dev == st.dev),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

/// A short script passed by name uses the same workspace as inline code.
/// Inspect only plain agent scripts. Never print their body or follow a link.
pub(crate) fn file_operands(cwd: &Path, source: &str) -> Vec<Operand> {
    use std::io::Read;
    let mut found = operands(source);
    let Some(words) = shlex::split(source) else { return found };
    let Some((runner, args)) = words.split_first() else { return found };
    let interpreter = runner.rsplit('/').next().unwrap_or("");
    if !matches!(interpreter, "python" | "python3" | "node" | "sh" | "bash") { return found; }
    match args {
        [flag, code, ..] if matches!(flag.as_str(), "-c" | "-e" | "--eval") => found.extend(operands(code)),
        [script, ..] if !script.starts_with('-') => {
            let Some(rel) = relative(cwd, script) else { return found };
            if crate::sent_files::secret_looking(&rel)
                || !matches!(rel.extension().and_then(|e| e.to_str()), Some("py" | "js" | "mjs" | "sh")) { return found; }
            let Ok(file) = crate::beneath::open_file_exact(cwd, &rel) else { return found };
            let mut body = String::new();
            if file.take(1024 * 1024).read_to_string(&mut body).is_ok() { found.extend(operands(&body)); }
        }
        _ => {}
    }
    found.dedup();
    found
}

/// Resolve file operands for the terminal and for the description of its request.
/// A method without a path (e.g. DOM remove or a list operation) is not a file.
/// This is for known operations, not a way to confine an arbitrary program.
fn operands(source: &str) -> Vec<Operand> {
    let mut result = Vec::new();
    let mut bindings = std::collections::HashMap::<&str, &str>::new();
    let literal = |s: &str| -> Option<String> {
        let q = s.trim().chars().next()?;
        if !matches!(q, '\'' | '"') { return None; }
        let rest = &s.trim()[1..];
        let (path, _) = rest.split_once(q)?;
        (!path.is_empty() && !path.contains('\\')).then(|| path.to_owned())
    };
    for part in source.split([';', '\n', '|', '&']) {
        let part = part.trim();
        if let Some((var, value)) = part.split_once('=') {
            let var = var.split_whitespace().next_back().unwrap_or("");
            if var.chars().all(|c| c.is_alphanumeric() || c == '_') {
                bindings.insert(var, value.trim());
            }
        }
        let resolve = |s: &str| {
            let s = s.trim();
            literal(bindings.get(s).copied().unwrap_or(s))
        };
        // Read only arguments of file APIs, and only the write modes of open.
        for (i, _) in part.match_indices('(') {
            let call = part[..i].rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
            let receiver = part[..i].strip_suffix(call).and_then(|p| p.strip_suffix('.'))
                .and_then(|p| p.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next());
            if matches!(call, "remove" | "replace") && receiver.is_some_and(|r| !matches!(r, "os" | "shutil" | "fs")) {
                continue;
            }
            let args = part[i+1..].split(')').next().unwrap_or("");
            let (first, rest) = args.split_once(',').unwrap_or((args, ""));
            let two = matches!(call, "rename" | "renameSync" | "move" | "replace");
            let opening = matches!(call, "open" | "openSync") && (rest.contains("O_TRUNC")
                || literal(rest.trim().trim_start_matches("mode").trim_start_matches([' ', '=']).trim())
                    .is_some_and(|mode| mode.contains(['w', '+'])));
            let method = matches!(call, "Path" | "PurePath").then(|| part[i+1..].split_once(')'))
                .flatten().and_then(|(_, tail)| tail.strip_prefix('.')?.split_once('('));
            let writes = opening || matches!(call, "writeFile" | "writeFileSync" | "truncate" | "truncateSync" | "createWriteStream")
                || matches!(method, Some(("write_text" | "write_bytes", _)));
            if writes {
                result.extend(resolve(first).map(Operand::write));
            } else if two || matches!(method, Some(("unlink" | "rename" | "replace" | "rmdir", _)))
                || matches!(call, "remove" | "unlink" | "rmdir" | "rmtree" | "removedirs" |
                    "unlinkSync" | "rm" | "rmSync" | "rmdirSync") {
                result.extend(resolve(first).map(Operand::remove));
            }
            if two || matches!(call, "copy" | "copy2" | "copyFile" | "copyFileSync") {
                result.extend(resolve(rest).map(Operand::write));
            }
            if let Some(("rename" | "replace", dest)) = method {
                result.extend(resolve(dest.split(')').next().unwrap_or("")).map(Operand::write));
            }
        }
        let Some(words) = shlex::split(part) else { continue };
        let mut words = words.iter().map(String::as_str).skip_while(|w| {
            matches!(*w, "exec" | "command" | "env" | "then" | "do" | "sudo") || w.contains('=')
        });
        let Some(command) = words.next() else { continue };
        let args: Vec<_> = words.collect();
        let before = result.len();
        let paths = || args.iter().copied().filter(|x| !x.starts_with('-') && !x.is_empty());
        match command.rsplit('/').next().unwrap_or("") {
            "rm" | "rmdir" | "unlink" | "shred" => result.extend(paths().map(|p| Operand::remove(p.into()))),
            "mv" => {
                let mut operands = paths();
                // With -t the last operand is still a source. Do not lose
                // its deletion check by treating it as a destination.
                let explicit = args.iter().any(|a| a.starts_with("-t") || a.starts_with("--target-directory"));
                let dest = if explicit { None } else { operands.next_back() };
                result.extend(operands.map(|p| Operand::remove(p.into())));
                result.extend(dest.map(|p| Operand::write(p.into())));
            }
            "truncate" | "tee" => result.extend(paths().map(|p| Operand::write(p.into()))),
            "find" if args.contains(&"-delete") || args.iter().any(|x| matches!(*x, "rm" | "unlink" | "rmdir")) => {
                result.extend(args.iter().take_while(|x| !x.starts_with('-')).map(|x| Operand::remove(x.to_string())));
            }
            "cp" | "install" => result.extend(paths().next_back().map(|p| Operand::write(p.into()))),
            "dd" => result.extend(args.iter().filter_map(|x| x.strip_prefix("of=")).map(|p| Operand::write(p.into()))),
            "sed" | "perl" if args.iter().any(|x| x.starts_with("-i")) =>
                result.extend(paths().skip(1).map(|p| Operand::write(p.into()))),
            _ => {}
        }
        for redirect in part.split('>').skip(1) {
            if let Some(mut words) = shlex::split(redirect) {
                if !words.is_empty() && words[0] != "/dev/null" { result.push(Operand::write(words.remove(0))); }
            }
        }
        for operand in &mut result[before..] {
            let target = &mut operand.path;
            if let Some(var) = target.strip_prefix('$') {
                let var = var.strip_prefix('{').and_then(|v| v.strip_suffix('}')).unwrap_or(var);
                if let Some(value) = bindings.get(var) {
                    if let Some(words) = shlex::split(value) {
                        if words.len() == 1 { *target = words[0].clone(); }
                    }
                }
            }
        }
    }
    result.dedup();
    result
}

/// Only an existing target can lose data. Bind a held answer to the
/// specific revision and arguments without putting the file body in the card.
pub(super) fn replacement(config: &Config, profile: &LoadedProfile, tool: &str, args: &crate::Dict) -> Option<String> {
    use sha2::{Digest, Sha256};
    let (path, st) = match tool {
        "skill_manage" => super::skill_files::protected_change(config, profile, args)?,
        "write_file" | "patch" => {
            let path = args.get("path")?.as_str()?;
            let rel = super::builtin_tools::workspace_relative(profile, path)?;
            let root = profile.workspace().ok()?;
            let (parent, leaf) = root.parent_of(&rel).ok()?;
            let st = parent.stat(&leaf).ok()?;
            if st.kind != Kind::File || private_output(profile, &root, &rel) {
                return None;
            }
            (format!("/workspace/{}", rel.display()), st)
        }
        _ => return None,
    };
    let digest = hex::encode(Sha256::digest(serde_json::to_vec(args).ok()?));
    let replace = tool != "skill_manage" || args.get("action")?.as_str()? != "delete";
    Some(serde_json::json!({"tool":tool, "replace":replace, "path":path, "digest":digest, "modified":st.mtime,
        "revision":[st.dev,st.ino,st.mtime_nsec,st.size]}).to_string())
}
