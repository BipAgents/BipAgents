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
    // A rename within a named outbox preserves the same identity as well.
    let file = if rel.is_relative() {
        crate::sent_files::workspace_file(cwd, rel).ok()
    } else {
        rel.strip_prefix("/envoi").ok().and_then(|path| {
            let (_, base) = crate::sandbox::volumes_of(config, agent)?;
            crate::beneath::open_file(&base, path).ok()
        })
    };
    if let Some(file) = file {
        let key = crate::sent_files::identity_marker(config, agent, &file.metadata()?);
        if let Some(m) = lookup(&key)? { return Ok(Some(m)); }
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
    check_tree(root, paths, unlink_only, |rel| Ok(handed_over(config, agent, cwd, rel)?.is_some()))
}

fn check_tree(root: &Dir, paths: &[PathBuf], unlink_only: bool,
              delivered: impl Fn(&Path) -> io::Result<bool>) -> io::Result<bool> {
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

/// Keep the two ends of a transfer together until the destination directory
/// has been resolved. A move inside the same private space preserves the file.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Operand {
    pub path: String,
    pub replace: bool,
    pub moved_to: Option<String>,
    transfer_from: Option<String>,
    find_name: Option<String>,
    files_only: bool,
    pub unresolved: bool,
}

impl Operand {
    pub(crate) fn remove(path: String) -> Self {
        Self { path, replace: false, moved_to: None, transfer_from: None, find_name: None, files_only: false, unresolved: false }
    }
    pub(crate) fn write(path: String) -> Self { Self { replace: true, ..Self::remove(path) } }
    fn transfer(from: String, to: String, moving: bool) -> Self {
        if moving {
            Self { moved_to: Some(to), ..Self::remove(from) }
        } else {
            Self { transfer_from: Some(from), ..Self::write(to) }
        }
    }
}

/// Map only bridge-owned locations and declared mounts. Never treat a path
/// supplied by a container as a host path to enumerate.
pub(crate) struct FileSpace<'a> {
    pub config: &'a Config,
    pub agent: &'a str,
    pub cwd: &'a Path,
    pub volumes: &'a [String],
}

impl FileSpace<'_> {
    pub fn own_outbox(&self, path: &Path) -> bool {
        path.starts_with("/envoi") && self.mount(path).is_some_and(|(src, dst)| {
            dst == Path::new("/envoi") && src == crate::sandbox::outbox_volume(self.agent)
        })
    }

    pub fn outbox_delivery(&self, path: &Path) -> bool {
        let delivered = |p: &Path| -> io::Result<bool> { Ok(handed_over(self.config, self.agent, self.cwd, p)?.is_some()) };
        if delivered(path).unwrap_or(true) { return true; }
        let Some((base, rel)) = self.location(path) else { return false };
        if self.kind(path) != Some(Kind::Dir) { return false; }
        !Dir::open(&base).and_then(|dir| {
            let paths = if rel.as_os_str().is_empty() {
                let (entries, more) = dir.entries_at_most(4096)?;
                if more { return Ok(false); }
                entries.into_keys().map(PathBuf::from).collect()
            } else { vec![rel] };
            check_tree(&dir, &paths, true, |child| delivered(&Path::new("/envoi").join(child)))
        }).unwrap_or(false)
    }

    pub fn own_shared_output(&self, path: &Path) -> bool {
        self.mount(path).is_some_and(|(src, dst)| {
            dst == Path::new("/partage") && src == crate::shares::volume_name(self.agent)
                && path.strip_prefix(dst).is_ok_and(|rel| crate::sandbox::own_shared_output(self.config, self.agent, rel))
        })
    }

    fn mount(&self, path: &Path) -> Option<(&str, &Path)> {
        let mut mounts = self.volumes.iter().filter_map(|spec| {
            let mut fields = spec.split(':');
            let (src, dst) = (fields.next()?, Path::new(fields.next()?));
            (path.starts_with(dst) || dst.starts_with(path)).then_some((src, dst))
        });
        let first = mounts.next()?;
        mounts.next().is_none().then_some(first)
    }

    fn location(&self, path: &Path) -> Option<(PathBuf, PathBuf)> {
        if path.components().any(|c| c == Component::ParentDir) { return None; }
        // A relative name may be in a folder mounted in the workspace too.
        let named = Path::new("/workspace").join(path);
        let path = if path.starts_with("$TMPDIR") { path } else { &named };
        if let Some((src, dst)) = self.mount(path).filter(|(_, dst)| path.starts_with(dst)) {
            let rel = path.strip_prefix(dst).ok()?.to_owned();
            let host = if Path::new(src).is_absolute() { PathBuf::from(src) }
                else if self.own_outbox(path) { crate::sandbox::volumes_of(self.config, self.agent)?.1 }
                else if dst == Path::new("/partage") && src == crate::shares::volume_name(self.agent) {
                    crate::shares::share_dir(self.config, self.agent)
                } else { return None };
            return Some((host, rel));
        }
        if self.volumes.iter().any(|s| s.split(':').nth(1).is_some_and(|d| path.starts_with(d))) { return None; }
        for spec in self.volumes {
            let Some((src, _)) = spec.split_once(':') else { continue };
            if Path::new(src).is_absolute() {
                if let Ok(rel) = path.strip_prefix(src) { return Some((src.into(), rel.into())); }
            }
        }
        if let Ok(rel) = path.strip_prefix("/partage") {
            return Some((crate::shares::share_dir(self.config, self.agent), rel.to_owned()));
        }
        if let Ok(rel) = path.strip_prefix("/envoi") {
            return Some((crate::sandbox::volumes_of(self.config, self.agent)?.1, rel.to_owned()));
        }
        let rel = if path == Path::new("/workspace") || path == self.cwd {
            PathBuf::new()
        } else { relative(self.cwd, path.to_str()?)? };
        Some((self.cwd.to_owned(), rel))
    }

    pub fn kind(&self, path: &Path) -> Option<Kind> {
        let (base, rel) = self.location(path)?;
        if rel.as_os_str().is_empty() { return Some(Kind::Dir); }
        let (parent, name) = Dir::open(&base).ok()?.parent_of(&rel).ok()?;
        Some(parent.stat(&name).ok()?.kind)
    }

    pub fn creation(&self, path: &Path) -> bool {
        let Some((base, rel)) = self.location(path) else { return false };
        let Ok(dir) = Dir::open(&base) else { return false };
        dir.parent_of(&rel).and_then(|(d, name)| d.stat(&name)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    }

    /// A bounded, descriptor-relative walk for shell globs and simple find -name.
    /// No following links or running the command to discover its targets.
    fn matches(&self, folder: &Path, pattern: &str, recursive: bool, files_only: bool) -> Option<Vec<String>> {
        let (base, rel) = self.location(folder)?;
        let pattern = glob::Pattern::new(pattern).ok()?;
        let root = Dir::open(&base).ok()?.sub(&rel).ok()?;
        let device = root.stat_self().ok()?.dev;
        let mut stack = vec![(root, folder.to_owned())];
        let mut left = 4096;
        let mut found = Vec::new();
        while let Some((dir, path)) = stack.pop() {
            if path.components().count() > crate::beneath::MAX_DEPTH { return None; }
            let (entries, more) = dir.entries_at_most(left).ok()?;
            if more { return None; }
            left -= entries.len();
            for (name, st) in entries {
                let child = path.join(&name);
                if st.dev != device { return None; }
                if (!files_only || st.kind == Kind::File) && pattern.matches_with(name.to_str()?, glob::MatchOptions {
                    require_literal_leading_dot: !recursive, ..Default::default()
                }) {
                    found.push(child.to_str()?.to_owned());
                }
                if recursive && st.kind == Kind::Dir {
                    stack.push((dir.sub_one(&name).ok()?, child));
                }
            }
        }
        Some(found)
    }

    pub fn resolve(&self, targets: Vec<Operand>) -> Vec<Operand> {
        let mut result = Vec::new();
        for mut op in targets {
            if op.moved_to.is_some() || op.transfer_from.is_some() {
                let src = op.transfer_from.as_deref().unwrap_or(&op.path);
                let dest = op.moved_to.as_deref().unwrap_or(&op.path);
                let mut target = PathBuf::from(dest);
                if dest.ends_with('/') || self.kind(&target) == Some(Kind::Dir) {
                    if let Some(name) = Path::new(src).file_name() { target.push(name); }
                }
                let dest = target.to_string_lossy().into_owned();
                if op.moved_to.is_some() {
                    op.moved_to = Some(dest.clone());
                    result.push(op);
                }
                op = Operand::write(dest);
            }
            let path = Path::new(&op.path);
            let expansion = if let Some(name) = &op.find_name {
                Some(self.matches(path, name, true, op.files_only))
            } else if op.path.contains(['*', '?', '[']) {
                Some(path.parent().zip(path.file_name()).and_then(|(folder, name)| {
                    self.matches(if folder.as_os_str().is_empty() { Path::new(".") } else { folder }, name.to_str()?, false, false)
                }))
            } else { None };
            if let Some(Some(names)) = expansion {
                for path in names {
                    // A find predicate applies separately to every entry. A
                    // matching directory cannot remove non-matching children.
                    if op.find_name.is_some() && self.kind(Path::new(&path)) == Some(Kind::Dir)
                        && self.own_outbox(Path::new(&path)) { continue; }
                    result.push(if op.replace { Operand::write(path) } else { Operand::remove(path) });
                }
            } else {
                op.unresolved |= expansion.is_some() || op.path.contains(['$', '`']);
                result.push(op);
            }
        }
        result.dedup();
        result
    }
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
    collect_operands(cwd, source, false)
}

// Outside a sandbox even an append can modify an upload through a hard
// link. Apply the same private-output check as for other writes. Keep
// appends out of the replacement summary and sandbox command checks.
pub(super) fn collect_operands(cwd: &Path, source: &str, check_appends: bool) -> Vec<Operand> {
    use std::io::Read;
    let mut found = operands(source, check_appends);
    let Some(words) = shlex::split(source) else { return found };
    let Some((runner, args)) = words.split_first() else { return found };
    let interpreter = runner.rsplit('/').next().unwrap_or("");
    if !matches!(interpreter, "python" | "python3" | "node" | "sh" | "bash") { return found; }
    match args {
        [flag, code, ..] if matches!(flag.as_str(), "-c" | "-e" | "--eval") => found.extend(operands(code, check_appends)),
        [script, ..] if !script.starts_with('-') => {
            let Some(rel) = relative(cwd, script) else { return found };
            if crate::sent_files::secret_looking(&rel)
                || !matches!(rel.extension().and_then(|e| e.to_str()), Some("py" | "js" | "mjs" | "sh")) { return found; }
            let Ok(file) = crate::beneath::open_file_exact(cwd, &rel) else { return found };
            let mut body = String::new();
            if file.take(1024 * 1024).read_to_string(&mut body).is_ok() { found.extend(operands(&body, check_appends)); }
        }
        _ => {}
    }
    found.dedup();
    found
}

/// Resolve file operands for the terminal and for the description of its request.
/// A method without a path (e.g. DOM remove or a list operation) is not a file.
/// This is for known operations, not a way to confine an arbitrary program.
fn operands(source: &str, check_appends: bool) -> Vec<Operand> {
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
                    .is_some_and(|mode| mode.contains(['w', '+']) || (check_appends && mode.contains('a'))));
            let method = matches!(call, "Path" | "PurePath").then(|| part[i+1..].split_once(')'))
                .flatten().and_then(|(_, tail)| tail.strip_prefix('.')?.split_once('('));
            let writes = opening || (check_appends && matches!(call, "appendFile" | "appendFileSync"))
                || matches!(call, "writeFile" | "writeFileSync" | "truncate" | "truncateSync" | "createWriteStream")
                || matches!(method, Some(("write_text" | "write_bytes", _)));
            if writes {
                result.extend(resolve(first).map(Operand::write));
            } else if two || matches!(method, Some(("rename" | "replace", _))) {
                let dest = method.map_or(rest, |(_, d)| d.split(')').next().unwrap_or(""));
                match (resolve(first), resolve(dest)) {
                    (Some(src), Some(dst)) => result.push(Operand::transfer(src, dst, true)),
                    (Some(src), None) => result.push(Operand::remove(src)),
                    (None, Some(dst)) => result.push(Operand::write(dst)),
                    _ => {}
                }
            } else if matches!(method, Some(("unlink" | "rmdir", _)))
                || matches!(call, "remove" | "unlink" | "rmdir" | "rmtree" | "removedirs" |
                    "unlinkSync" | "rm" | "rmSync" | "rmdirSync") {
                result.extend(resolve(first).map(Operand::remove));
            }
            if matches!(call, "copy" | "copy2" | "copyFile" | "copyFileSync") {
                if let Some(dst) = resolve(rest) {
                    result.push(match resolve(first) {
                        Some(src) => Operand::transfer(src, dst, false),
                        None => Operand::write(dst),
                    });
                }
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
            tool @ ("mv" | "cp" | "install") => {
                let mut sources = Vec::new();
                let mut dest = None;
                let mut args = args.iter().copied();
                while let Some(arg) = args.next() {
                    match arg {
                        "-t" | "--target-directory" => dest = args.next(),
                        "-m" | "--mode" | "-o" | "--owner" | "-g" | "--group" if tool == "install" => { args.next(); }
                        _ if arg.starts_with("-t") => dest = Some(&arg[2..]),
                        _ if arg.starts_with("--target-directory=") => dest = arg.split_once('=').map(|p| p.1),
                        _ if !arg.starts_with('-') => sources.push(arg),
                        _ => {}
                    }
                }
                if let Some(to) = dest.or_else(|| sources.pop()) {
                    result.extend(sources.into_iter().map(|from| Operand::transfer(from.into(), to.into(), tool == "mv")));
                }
            }
            "truncate" => {
                let mut args = args.iter().copied();
                while let Some(arg) = args.next() {
                    if matches!(arg, "-s" | "--size" | "-r" | "--reference") { args.next(); }
                    else if !arg.starts_with('-') { result.push(Operand::write(arg.into())); }
                }
            }
            "tee" if check_appends || !args.iter().any(|a| matches!(*a, "-a" | "--append")) =>
                result.extend(paths().map(|p| Operand::write(p.into()))),
            "find" if args.contains(&"-delete") || args.iter().any(|x| matches!(*x, "rm" | "unlink" | "rmdir")) => {
                for folder in args.iter().take_while(|x| !x.starts_with('-')) {
                    let mut op = Operand::remove(folder.to_string());
                    match args.as_slice() {
                        [_, "-name", name, "-delete"] => op.find_name = Some(name.to_string()),
                        [_, "-type", "f", "-name", name, "-delete"] | [_, "-name", name, "-type", "f", "-delete"] => {
                            op.find_name = Some(name.to_string());
                            op.files_only = true;
                        }
                        [_, "-type", "f", "-delete"] => {
                            op.find_name = Some("*".into());
                            op.files_only = true;
                        }
                        [_, "-delete"] | [_, "-mindepth", "1", "-delete"] => op.find_name = Some("*".into()),
                        _ => op.unresolved = true,
                    }
                    result.push(op);
                }
            }
            "dd" => result.extend(args.iter().filter_map(|x| x.strip_prefix("of=")).map(|p| Operand::write(p.into()))),
            "sed" | "perl" if args.iter().any(|x| x.starts_with("-i")) =>
                result.extend(paths().skip(1).map(|p| Operand::write(p.into()))),
            _ => {}
        }
        for (i, _) in part.match_indices('>') {
            let redirect = &part[i + 1..];
            if (!check_appends && part[..i].ends_with('>')) || redirect.starts_with('>') { continue; }
            if let Some(mut words) = shlex::split(redirect) {
                if !words.is_empty() && words[0] != "/dev/null" { result.push(Operand::write(words.remove(0))); }
            }
        }
        for operand in &mut result[before..] {
            for target in std::iter::once(&mut operand.path).chain(operand.moved_to.iter_mut()) {
                let Some(var) = target.strip_prefix('$') else { continue };
                let var = var.strip_prefix('{').and_then(|v| v.strip_suffix('}')).unwrap_or(var);
                if let Some(words) = bindings.get(var).and_then(|value| shlex::split(value)) {
                    if words.len() == 1 { *target = words[0].clone(); }
                }
            }
        }
    }
    result.dedup();
    result
}

/// Only an existing target can lose data. A held answer is for that file at that
/// revision, whatever content comes: a model never writes it twice the same.
pub(super) fn replacement(config: &Config, profile: &LoadedProfile, tool: &str, args: &crate::Dict) -> Option<String> {
    let (path, st) = match tool {
        "skill_manage" => super::skill_files::protected_change(config, profile, args)?,
        "write_file" | "patch" => {
            let path = args.get("path")?.as_str()?;
            let rel = super::builtin_tools::workspace_relative(profile, path)?;
            // A folder mounted there is the agent's own, or read-only: the tool itself refuses.
            if super::file_change::Volume::at(profile, &Path::new("/workspace").join(&rel)).is_some() { return None; }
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
    let replace = tool != "skill_manage" || args.get("action")?.as_str()? != "delete";
    Some(serde_json::json!({"tool":tool, "replace":replace, "path":path, "modified":st.mtime,
        "revision":[st.dev,st.ino,st.mtime_nsec,st.size]}).to_string())
}
