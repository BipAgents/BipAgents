//! The one writer of an agent's Hermes profile files (docs/agent-settings.md): `config.yaml`, `SOUL.md`, the
//! bridge's settings record, and Hermes' own commands that write the profile.
//!
//! Every write holds the profile's lock (`flock` on [`LOCK_FILE`], from the read to the rename: other processes and
//! this bridge's threads alike), changes the whole document, writes nothing when it comes out equal (the bytes on
//! disk, Hermes' formatting and comments included, stay as they are), and goes to a temporary file renamed over the
//! old one with its mode (a gateway never reads half a file).
//!
//! [`reconcile`] is the single pass that renders what the bridge decides in the profile: `SOUL.md` from the record
//! (agents_admin::render_soul), and in `config.yaml` the thinking level, router order, tool diet, browser proxy
//! path, Nous' hosted services and Hermes' own sign-in skills off (no_nous.rs, skills_off.rs): at start for every
//! agent, whenever an agent gets its tools, after a vault change. Idempotent: a second pass writes nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agents_admin::pyyaml::{self, Yaml};
use crate::agents_admin::Run;
use crate::config::{AgentConfig, Config};

/// The lock file in each profile folder.
pub const LOCK_FILE: &str = ".bipagents-profile.lock";
/// The bridge's record of the agent's settings, in its profile folder (moves, exports and backups carry it).
pub const SETTINGS_FILE: &str = "bipagents-settings.json";
/// The record's version this bridge writes.
pub const SETTINGS_VERSION: u32 = 2;
/// How long a writer waits for another's lock (a write takes milliseconds, a Hermes command about a second).
const LOCK_WAIT: Duration = Duration::from_secs(30);

// -- the lock -------------------------------------------------------------------------------------------------------

/// A profile's lock, released when dropped (none for a folder not made yet: nothing else writes there).
pub struct ProfileLock(#[allow(dead_code)] Option<std::fs::File>);

/// The lock of the profile in `folder`, waiting up to [`LOCK_WAIT`].
pub fn lock(folder: &Path) -> std::io::Result<ProfileLock> {
    if !folder.is_dir() {
        return Ok(ProfileLock(None));
    }
    let file = if COEXIST_HOMES.read().unwrap_or_else(|e| e.into_inner()).iter().any(|home| folder.starts_with(home)) {
        // Keep the lock between bridge writers without adding a file to a
        // profile that belongs to the person's own Hermes.
        std::fs::File::open(folder)?
    } else {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(folder.join(LOCK_FILE))?
    };
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(ProfileLock(Some(file))),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("{}: another writer kept the profile locked", folder.display()),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

// -- hands off: an existing Hermes the person brought -------------------------------------------------------------

/// The Hermes home of an existing Hermes the person brought (installer/bipinstall/existing.py, Alex 12/11: « mains
/// propres »): in its profiles this bridge writes only the entry of its own tools (`mcp_servers.bipagents`), never
/// their personality (SOUL.md), thinking level, tool diet, routing, skills, settings record or Hermes' commands.
/// Every other write asked of a file under it is dropped here, the one writer of the profile files, so no caller
/// needs to know (set at start by app::create_app).
static HANDS_OFF: std::sync::RwLock<Vec<PathBuf>> = std::sync::RwLock::new(Vec::new());
/// Homes running in 1.3 cohabitation mode (`coexist_hermes = true`): Rust synthesizes BipAgents' own internal MCP
/// servers (`bipagents`, `bipagents_*`, `stealth`) directly from bridge runtime state rather than reading or writing
/// `~/.hermes/config.yaml`, so the bridge NEVER writes even a single `mcp_servers.*` entry into the person's existing
/// `~/.hermes/config.yaml`.
static COEXIST_HOMES: std::sync::RwLock<Vec<PathBuf>> = std::sync::RwLock::new(Vec::new());

/// The MCP servers the bridge may write in a hands-off profile: the one that gives it its tools.
const HANDS_OFF_SERVERS: &[&str] = &[crate::agent_tools::SERVER_NAME];

/// The profiles of a hands-off Hermes where « Navigateur rapide » is on and the browser's entry
/// (`mcp_servers.stealth`) is the bridge's own (fast_browser.rs added it): there the bridge may write that entry too
/// (its program after an update, `browsers::with_proxy`; on and off from Bureau, `browsers::mark`), nothing else.
static OWN_BROWSER: std::sync::RwLock<Vec<PathBuf>> = std::sync::RwLock::new(Vec::new());

/// The browser's entry in the hands-off profile `folder` is the bridge's own (`own`), or no more.
pub fn own_browser(folder: &Path, own: bool) {
    let mut folders = OWN_BROWSER.write().unwrap_or_else(|e| e.into_inner());
    folders.retain(|f| f != folder);
    if own {
        folders.push(folder.to_path_buf());
    }
}

/// Whether the browser's entry of the hands-off profile `folder` is the bridge's own.
pub fn owns_browser(folder: &Path) -> bool {
    OWN_BROWSER.read().unwrap_or_else(|e| e.into_inner()).iter().any(|f| f == folder)
}

/// The keys (`<section>.<name>`) the bridge may write in the hands-off config file at `path`: its tools' entry, and
/// with « Navigateur rapide » the browser's entry and `browser.vault_only` (fast_browser.rs).
pub fn hands_off_servers(path: &Path) -> Vec<String> {
    if COEXIST_HOMES.read().unwrap_or_else(|e| e.into_inner()).iter().any(|home| path.starts_with(home)) {
        return Vec::new();
    }
    let mut keys: Vec<String> = HANDS_OFF_SERVERS.iter().map(|n| format!("mcp_servers.{n}")).collect();
    if owns_browser(&folder_of(path)) {
        keys.push(format!("mcp_servers.{}", crate::tool_diet::BROWSER_SERVER));
        keys.push(VAULT_ONLY.into());
    }
    keys
}

/// Hermes' own browser tools but the vault's off (hermes/patches 0007), as the offer's agents have it: with
/// « Navigateur rapide » the agent browses with the bridge's browser, not Hermes' (fast_browser.rs).
pub const VAULT_ONLY: &str = "browser.vault_only";

/// Hands off the profiles under `home` (None: nothing to add). Never taken back while the bridge runs: the record
/// that says so doesn't change then (and tests in one process each have a home of their own).
pub fn set_hands_off(home: Option<PathBuf>) {
    if let Some(home) = home {
        let mut homes = HANDS_OFF.write().unwrap_or_else(|e| e.into_inner());
        if !homes.contains(&home) {
            homes.push(home);
        }
    }
}

/// Registers a Hermes home in strict 1.3 cohabitation mode (`coexist_hermes = true`):
/// also marks it hands-off AND forbids writing ANY key into its `config.yaml` (not even `mcp_servers.bipagents`).
pub fn set_coexist_hermes(home: Option<PathBuf>) {
    if let Some(home) = home {
        set_hands_off(Some(home.clone()));
        let mut homes = COEXIST_HOMES.write().unwrap_or_else(|e| e.into_inner());
        if !homes.contains(&home) {
            homes.push(home);
        }
    }
}

/// The hands-off home for this config: its Hermes home when the person brought their Hermes.
pub fn hands_off_home(config: &Config) -> Option<PathBuf> {
    if !config.hermes.coexist_hermes && !crate::agent_restart::existing_hermes(config) {
        return None;
    }
    let home = if config.hermes.home.is_empty() {
        crate::py::join(&crate::py::expanduser("~"), ".hermes")
    } else {
        config.hermes.home.clone()
    };
    Some(PathBuf::from(home))
}

/// Whether `path` is a file (or folder) of a hands-off Hermes.
pub fn hands_off(path: &Path) -> bool {
    HANDS_OFF.read().unwrap_or_else(|e| e.into_inner()).iter().any(|home| path.starts_with(home))
}

/// What may change in a hands-off config file: `before`, with only the keys of `keys` (`<section>.<name>`: the
/// bridge's own tools' entry, [`hands_off_servers`]) taken from `after`.
pub fn hands_off_change(before: &Yaml, after: &Yaml, keys: &[String]) -> Yaml {
    let mut kept = if before.is_map() { before.clone() } else { Yaml::map() };
    for key in keys {
        let Some((section, name)) = key.split_once('.') else { continue };
        let old = before.get(section).and_then(|s| s.get(name)).cloned();
        let new = after.get(section).and_then(|s| s.get(name)).cloned();
        if old == new {
            continue;
        }
        match new {
            Some(entry) => {
                if !kept.get(section).is_some_and(Yaml::is_map) {
                    kept.insert(section, Yaml::map());
                }
                if let Some(entries) = kept.get_mut(section) {
                    entries.insert(name, entry);
                }
            }
            None => {
                if let Some(entries) = kept.get_mut(section) {
                    entries.remove(name);
                }
            }
        }
    }
    kept
}

/// The text of a hands-off config file with only the bridge's tools' entry changed to what `data` has (test of 1/12,
/// G8: written whole, a profile's config.yaml went from 131 kB with Hermes' 2,144 comment lines to 3 kB). Every other
/// line stays as it is, comments included: the entry's lines under `mcp_servers:` are replaced, added at the end of
/// that block, or with the block at the end of the file. None when the file's shape is not one this edits line by
/// line, or when the result wouldn't read back as `data`: the caller then writes the document whole, as before.
pub fn hands_off_text(text: &str, data: &Yaml, keys: &[String]) -> Option<String> {
    let mut text = text.to_string();
    let now = pyyaml::load(&text).ok()?;
    for key in keys {
        let (section, name) = key.split_once('.')?;
        let entry = data.get(section).and_then(|s| s.get(name));
        if now.get(section).and_then(|s| s.get(name)) == entry {
            continue; // unchanged: its lines as they are (an entry in flow style stays so)
        }
        text = server_lines(&text, section, name, entry)?;
    }
    (pyyaml::load(&text).ok()? == *data).then_some(text)
}

/// `text` with the lines of `<section>.<name>` set to `entry` (None: taken out).
fn server_lines(text: &str, section: &str, name: &str, entry: Option<&Yaml>) -> Option<String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let bare = |line: &str| line.trim_end_matches(['\n', '\r']).to_string();
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let blank = |line: &str| line.trim().is_empty();
    let comment = |line: &str| line.trim_start().starts_with('#');
    let block = |spaces: usize| -> String {
        let one = Yaml::Map(vec![(Yaml::str(name), entry.cloned().unwrap_or(Yaml::Null))]);
        pyyaml::dump(&one).split_inclusive('\n').map(|l| format!("{}{l}", " ".repeat(spaces))).collect()
    };
    let top = lines
        .iter()
        .position(|l| bare(l).strip_prefix(section).is_some_and(|rest| rest.trim_start().starts_with(':')));
    let Some(top) = top else {
        if entry.is_none() {
            return Some(text.to_string());
        }
        if let Some(last) = lines.last_mut().filter(|l| !l.ends_with('\n')) {
            last.push('\n');
        }
        lines.push(format!("{section}:\n"));
        lines.push(block(2));
        return Some(lines.concat());
    };
    let after_colon = bare(&lines[top]).split_once(':').map(|(_, rest)| rest.to_string()).unwrap_or_default();
    let value = after_colon.split(" #").next().unwrap_or_default().trim().to_string();
    if !value.is_empty() {
        // `<section>: {}` (or null) becomes a block with the entry; any other inline value is left to a whole write
        if !matches!(value.as_str(), "{}" | "null" | "~") {
            return None;
        }
        if entry.is_none() {
            return Some(text.to_string());
        }
        lines[top] = format!("{section}:\n");
        lines.insert(top + 1, block(2));
        return Some(lines.concat());
    }
    // the block: the lines after it up to the next one at the left edge, without the blank lines that end it
    let mut end =
        lines[top + 1..].iter().position(|l| !blank(l) && indent(l) == 0).map_or(lines.len(), |i| top + 1 + i);
    while end > top + 1 && blank(&lines[end - 1]) {
        end -= 1;
    }
    let spaces = lines[top + 1..end].iter().find(|l| !blank(l) && !comment(l)).map_or(2, |l| indent(l));
    let own = lines[top + 1..end].iter().position(|l| {
        indent(l) == spaces
            && bare(l)[spaces..].strip_prefix(name).is_some_and(|rest| rest.trim_start().starts_with(':'))
    });
    match own.map(|i| top + 1 + i) {
        Some(start) => {
            let mut stop = lines[start + 1..end]
                .iter()
                .position(|l| !blank(l) && indent(l) <= spaces)
                .map_or(end, |i| start + 1 + i);
            while stop > start + 1 && blank(&lines[stop - 1]) {
                stop -= 1;
            }
            let new = if entry.is_some() { vec![block(spaces)] } else { Vec::new() };
            lines.splice(start..stop, new);
            let left =
                lines[top + 1..].iter().take_while(|l| blank(l) || indent(l) > 0).any(|l| !blank(l) && !comment(l));
            if entry.is_none() && !left {
                lines[top] = format!("{section}: {{}}\n"); // as the whole document writes an empty one
            }
        }
        None => {
            if entry.is_none() {
                return Some(text.to_string());
            }
            if !lines[end - 1].ends_with('\n') {
                lines[end - 1].push('\n');
            }
            lines.insert(end, block(spaces));
        }
    }
    Some(lines.concat())
}

/// The exact text of the lines of `mcp_servers.<name>` in `text` (its `name:` line to the last line of its value), None
/// when the file has no such block entry (fast_browser.rs: an entry taken over is put back as these very lines).
pub fn server_text(text: &str, name: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (start, stop) = server_span(&lines, name)?;
    Some(lines[start..stop].concat())
}

/// `text` with the lines of `mcp_servers.<name>` replaced by `entry_text` (exact lines, as [`server_text`] gave them).
pub fn with_server_text(text: &str, name: &str, entry_text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (start, stop) = server_span(&lines, name)?;
    Some(format!("{}{}{}", lines[..start].concat(), entry_text, lines[stop..].concat()))
}

/// The lines (start, end) of `mcp_servers.<name>` in a block `mcp_servers:`, trailing blank lines left out.
fn server_span(lines: &[&str], name: &str) -> Option<(usize, usize)> {
    let bare = |line: &str| line.trim_end_matches(['\n', '\r']).to_string();
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let blank = |line: &str| line.trim().is_empty();
    let comment = |line: &str| line.trim_start().starts_with('#');
    let top = lines.iter().position(|l| bare(l) == "mcp_servers:" || bare(l).starts_with("mcp_servers: #"))?;
    let end = lines[top + 1..].iter().position(|l| !blank(l) && indent(l) == 0).map_or(lines.len(), |i| top + 1 + i);
    let spaces = lines[top + 1..end].iter().find(|l| !blank(l) && !comment(l)).map(|l| indent(l))?;
    let start = top
        + 1
        + lines[top + 1..end].iter().position(|l| {
            indent(l) == spaces
                && bare(l)[spaces..].strip_prefix(name).is_some_and(|rest| rest.trim_start().starts_with(':'))
        })?;
    let mut stop =
        lines[start + 1..end].iter().position(|l| !blank(l) && indent(l) <= spaces).map_or(end, |i| start + 1 + i);
    while stop > start + 1 && blank(lines[stop - 1]) {
        stop -= 1;
    }
    Some((start, stop))
}

fn folder_of(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

// -- writes ---------------------------------------------------------------------------------------------------------

/// `bytes` in `path` through a temporary file beside it, with the old file's mode (0600 for a new one).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o600);
    write_atomic_with(path, bytes, mode)
}

/// `bytes` in `path` with `mode`, through a temporary file beside it synced to disk before the rename, the folder
/// after it: a reader, or a power cut, finds the old file or the new one, never half of one.
pub fn write_atomic_with(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    write_atomic_then(path, bytes, mode, |_| Ok(()))
}

/// [`write_atomic`] that keeps the old file's owner and group as well as its mode (a gateway's `.env`: its Hermes may
/// read it as another user, peers.rs `drop_env_line`). The temporary file gets them before the rename; when it can't
/// (the bridge isn't allowed to give a file to that owner or group), nothing is written and the old file stays as it
/// was. The file must exist.
pub fn write_atomic_keeping_owner(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_keeping_owner(path, bytes, |file, uid, gid| std::os::unix::fs::chown(file, Some(uid), Some(gid)))
}

/// [`write_atomic_keeping_owner`] with its `chown` (tests: one that refuses).
fn write_keeping_owner(
    path: &Path,
    bytes: &[u8],
    chown: impl FnOnce(&Path, u32, u32) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let old = std::fs::metadata(path)?;
    let (mode, uid, gid) = (old.permissions().mode() & 0o7777, old.uid(), old.gid());
    // made 0600 (the bridge's own group never reads it, review 3 R8), given its owner and group, then its mode
    write_atomic_then(path, bytes, 0o600, |temporary| {
        chown(temporary, uid, gid)?;
        std::fs::set_permissions(temporary, std::fs::Permissions::from_mode(mode))
    })
}

/// Reconfirm a visible registry under the writer lock. The file was synced
/// before rename, but its directory entry may not yet be durable.
pub(crate) fn confirm_registry(path: &Path) -> std::io::Result<()> {
    sync_folder(&folder_of(path)).map_err(|e| std::io::Error::other(UnconfirmedRename(e)))
}

/// Registry writes require a confirmed rename. Other writers keep best-effort directory sync.
pub(crate) fn write_registry(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_impl(path, bytes, 0o600, |_| Ok(()), true)
}

#[derive(Debug)]
pub(crate) struct UnconfirmedRename(std::io::Error);

impl std::fmt::Display for UnconfirmedRename {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "registry renamed, durability uncertain (directory sync failed: {})", self.0)
    }
}

impl std::error::Error for UnconfirmedRename {}

/// [`write_atomic_with`], `before_rename` run on the temporary file once written and synced (an error: nothing
/// renamed, the temporary file removed).
fn write_atomic_then(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    before_rename: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    write_atomic_impl(path, bytes, mode, before_rename, false)
}

fn write_atomic_impl(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    before_rename: impl FnOnce(&Path) -> std::io::Result<()>,
    strict: bool,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let folder = folder_of(path);
    std::fs::create_dir_all(&folder)?;
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".bipagents-tmp");
    // Never truncate an old temporary link to the live registry, or unlink a file we didn't create.
    if strict {
        name.push(crate::py::uuid4_hex());
    }
    let temporary = path.with_file_name(name);
    let mut created = false;
    let written = (|| {
        let mut fh = std::fs::OpenOptions::new()
            .write(true).create(true).create_new(strict).truncate(true).mode(mode).open(&temporary)?;
        created = true;
        fh.set_permissions(std::fs::Permissions::from_mode(mode))?; // whatever the umask
        fh.write_all(bytes)?;
        #[cfg(test)]
        if strict && FAIL_FILE_SYNC.replace(false) {
            return Err(std::io::Error::other("injected registry file sync failure"));
        }
        fh.sync_all()?;
        drop(fh);
        before_rename(&temporary)?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() && (!strict || created) {
        let _ = std::fs::remove_file(&temporary);
    }
    written?;
    let synced = sync_folder(&folder);
    if strict {
        // Already visible. Never undo, unlink or repeat this write after an unconfirmed rename.
        synced.map_err(|e| std::io::Error::other(UnconfirmedRename(e)))?;
    }
    Ok(())
}

fn sync_folder(folder: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_FOLDER_SYNC.replace(false) {
        return Err(std::io::Error::other("injected directory sync failure"));
    }
    std::fs::File::open(folder)?.sync_all()
}

#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_FILE_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static FAIL_FOLDER_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `yaml.safe_load(text) or {}` of a config file (missing: empty); Err for a file that doesn't load (never
/// overwritten: what Hermes or the person wrote stays).
pub fn load(path: &Path) -> anyhow::Result<Yaml> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Yaml::map()),
        Err(e) => return Err(e.into()),
    };
    let data = pyyaml::load(&text)?;
    Ok(if data.truthy() { data } else { Yaml::map() })
}

/// A YAML config file (`config.yaml`, `profile.yaml`) changed by `change` under the profile's lock; whether it was
/// written. A file that isn't a mapping is changed as an empty one.
pub fn edit(path: &Path, change: impl FnOnce(&mut Yaml)) -> anyhow::Result<bool> {
    try_edit(path, |data| {
        change(data);
        Ok(())
    })
}

/// [`edit`] whose change may refuse (nothing written then).
pub fn try_edit(path: &Path, change: impl FnOnce(&mut Yaml) -> anyhow::Result<()>) -> anyhow::Result<bool> {
    let _lock = lock(&folder_of(path))?;
    edit_held(path, change)
}

/// [`edit`] of a file that exists: one gone by the time the lock is held (a spare taken away meanwhile) is not made
/// again, nor its folder (no_nous.rs: a folder holding only a config.yaml otherwise). Whether it was written.
pub fn edit_existing(path: &Path, change: impl FnOnce(&mut Yaml)) -> anyhow::Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let _lock = lock(&folder_of(path))?;
    if !path.is_file() {
        return Ok(false);
    }
    edit_held(path, |data| {
        change(data);
        Ok(())
    })
}

/// [`try_edit`], the profile's lock already held by the caller.
fn edit_held(path: &Path, change: impl FnOnce(&mut Yaml) -> anyhow::Result<()>) -> anyhow::Result<bool> {
    let before = load(path)?;
    let mut data = if before.is_map() { before.clone() } else { Yaml::map() };
    change(&mut data)?;
    let servers = hands_off(path).then(|| hands_off_servers(path));
    if let Some(servers) = &servers {
        data = hands_off_change(&before, &data, servers);
    }
    if data == before {
        return Ok(false);
    }
    // the person's own file as it is but for that entry (G8, test of 1/12); anything else written whole
    let text = match &servers {
        Some(servers) => {
            let theirs = std::fs::read_to_string(path).ok();
            match theirs.and_then(|theirs| hands_off_text(&theirs, &data, servers)) {
                Some(text) => text,
                // the browser's entry (« Navigateur rapide ») is never worth their file written flat
                None if browser_entry(&before) != browser_entry(&data) || vault_only_of(&before) != vault_only_of(&data) => {
                    anyhow::bail!("{}: not a shape edited line by line, left as it is", path.display())
                }
                None => pyyaml::dump(&data),
            }
        }
        None => pyyaml::dump(&data),
    };
    write_atomic(path, text.as_bytes())?;
    Ok(true)
}

/// `browser.vault_only` of a config document, if any.
fn vault_only_of(data: &Yaml) -> Option<&Yaml> {
    data.get("browser").and_then(|b| b.get("vault_only"))
}

/// The browser's entry of a config document (`mcp_servers.stealth`), if any.
fn browser_entry(data: &Yaml) -> Option<&Yaml> {
    data.get("mcp_servers").and_then(|s| s.get(crate::tool_diet::BROWSER_SERVER))
}

/// [`try_edit`] of a hands-off config file whose result must keep the person's file as it is but for the lines of
/// the entries the bridge may write there ([`hands_off_servers`]): Err, and nothing written, when it can't (never their
/// file written flat). Whether it was written. fast_browser.rs, under the profile's lock.
pub fn edit_in_place(path: &Path, change: impl FnOnce(&mut Yaml) -> anyhow::Result<()>) -> anyhow::Result<bool> {
    edit_in_place_with(path, &[], change)
}

/// [`edit_in_place`] that may also write the keys of `extra` (`<section>.<name>`): keys only the caller writes, never
/// a reconcile (fast_browser.rs: `tools.tool_search`, which the offer's tool diet would otherwise fill whole).
pub fn edit_in_place_with(
    path: &Path,
    extra: &[&str],
    change: impl FnOnce(&mut Yaml) -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    let _lock = lock(&folder_of(path))?;
    let text = std::fs::read_to_string(path)?;
    let before = load(path)?;
    let mut data = if before.is_map() { before.clone() } else { Yaml::map() };
    change(&mut data)?;
    let mut servers = hands_off_servers(path);
    servers.extend(extra.iter().map(|k| k.to_string()));
    let data = hands_off_change(&before, &data, &servers);
    if data == before {
        return Ok(false);
    }
    let Some(after) = hands_off_text(&text, &data, &servers) else {
        anyhow::bail!("{}: not a shape edited line by line, left as it is", path.display());
    };
    write_atomic(path, after.as_bytes())?;
    Ok(true)
}

/// A text file of the profile (`SOUL.md`…) changed by `change` (given None for a missing file; returning None leaves
/// the file as it is); whether it was written.
pub fn edit_text(path: &Path, change: impl FnOnce(Option<&str>) -> Option<String>) -> anyhow::Result<bool> {
    if hands_off(path) {
        return Ok(false); // the person's own SOUL.md and other texts, as they wrote them
    }
    let _lock = lock(&folder_of(path))?;
    let before = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let Some(after) = change(before.as_deref()) else { return Ok(false) };
    if before.as_deref() == Some(after.as_str()) {
        return Ok(false);
    }
    write_atomic(path, after.as_bytes())?;
    Ok(true)
}

/// Hermes' own command on the profile in `folder` (`config set` of a key with side effects: `terminal.*` mirrored
/// in `.env`, a credential written there; `tools enable/disable`), run under the profile's lock so no edit of this
/// bridge reads the file meanwhile. The lock is never held across an `.await`: the bridge runs on one thread, where a
/// sync edit waiting for it would stop the task holding it. So the command runs to its end on a blocking thread
/// (`blocking`), the lock taken there.
pub async fn hermes(
    folder: &Path,
    blocking: fn(&[String], &BTreeMap<String, String>) -> anyhow::Result<String>,
    args: Vec<String>,
    env: BTreeMap<String, String>,
) -> anyhow::Result<String> {
    if hands_off(folder) {
        // Hermes' own `config set` / `tools` on the person's own Hermes: not run (terminal.docker_volumes, a backend…)
        tracing::info!(target: "bipbridge::agents", folder = %folder.display(), command = ?args.get(1..4),
            "left as it is: the person's own Hermes");
        return Ok(String::new());
    }
    let folder = folder.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let _held = lock(&folder)?;
        blocking(&args, &env)
    })
    .await?
}

/// The profile folder a Hermes command writes, for the commands that write one: `[bin, (-p <profile>)?, config
/// set|unset …]`, `[…, tools enable|disable …]`. Its home: `HERMES_HOME` given, else this process', else `~/.hermes`.
pub fn written_by(args: &[String], env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let (profile, rest) = match args.get(1).map(String::as_str) {
        Some("-p") => (Some(args.get(2)?), args.get(3..)?),
        _ => (None, args.get(1..)?),
    };
    let writes = matches!(
        (rest.first().map(String::as_str), rest.get(1).map(String::as_str)),
        (Some("config"), Some("set" | "unset")) | (Some("tools"), Some("enable" | "disable"))
    );
    if !writes {
        return None;
    }
    let home = env
        .get("HERMES_HOME")
        .cloned()
        .or_else(|| std::env::var("HERMES_HOME").ok())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| crate::py::join(&crate::py::expanduser("~"), ".hermes"));
    let home = PathBuf::from(home);
    Some(match profile {
        Some(name) => home.join("profiles").join(name),
        None => home,
    })
}

/// `inner` with every Hermes command that writes a profile run by `blocking` under that profile's lock
/// ([`hermes`]): Hermes' own `config set` (keys with side effects: `terminal.*` mirrored in `.env`, credentials) and
/// `tools enable/disable` never interleave with this bridge's edits. The bridge's [`Run`] (agents_admin::default_run).
pub fn locked(inner: Run, blocking: fn(&[String], &BTreeMap<String, String>) -> anyhow::Result<String>) -> Run {
    std::sync::Arc::new(move |args: Vec<String>, env: BTreeMap<String, String>| {
        let inner = inner.clone();
        Box::pin(async move {
            match written_by(&args, &env) {
                Some(folder) => hermes(&folder, blocking, args, env).await,
                None => inner(args, env).await,
            }
        })
    })
}

/// `key` (dotted) set to `value`, as `hermes config set <key> <value>` writes a key with no side effect: the sections
/// on the way made (a scalar in the way becomes one), every other key kept.
pub fn set_key(data: &mut Yaml, key: &str, value: Yaml) {
    let (path, last) = key.rsplit_once('.').unwrap_or(("", key));
    let mut node = data;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        match node.section(part) {
            Some(next) => node = next,
            None => return,
        }
    }
    node.insert(last, value);
}

// -- Hermes' terminal settings, written here ------------------------------------------------------------------------

/// The `terminal.*` keys Hermes mirrors in the profile's `.env` as `TERMINAL_<KEY>` (hermes_cli/config.py
/// `TERMINAL_CONFIG_ENV_MAP`, 0.23.5; `backend` is `TERMINAL_ENV`): terminal_tool reads the variables.
const TERMINAL_MIRRORED: &[&str] = &[
    "modal_mode", "degraded_mode", "temp_dir", "timeout", "lifetime_seconds", "docker_image", "docker_forward_env",
    "modal_image", "daytona_image", "vercel_runtime", "vercel_image", "ssh_host", "ssh_user", "ssh_port", "ssh_key",
    "container_cpu", "container_memory", "container_disk", "container_persistent", "docker_volumes", "docker_env",
    "docker_mount_cwd_to_workspace", "docker_network", "docker_extra_args", "docker_shm_size", "docker_run_as_host_user",
    "docker_snap_compat", "docker_persist_across_processes", "docker_shared_container_key", "docker_orphan_reaper",
    "sandbox_dir", "persistent_shell", "home_mode",
];

/// The `.env` variable of `terminal.<key>` (None: Hermes writes none; `cwd` never gets one from `config set`).
fn terminal_variable(key: &str) -> Option<String> {
    match key {
        "backend" => Some("TERMINAL_ENV".into()),
        k if TERMINAL_MIRRORED.contains(&k) => Some(format!("TERMINAL_{}", k.to_uppercase())),
        _ => None,
    }
}

/// The variable's value as Hermes writes it (`_terminal_env_value`, then `_quote_env_value`): JSON for a list or a
/// mapping, Python's `str` otherwise, in double quotes when it holds a space, `#` or a quote.
pub(crate) fn terminal_variable_value(value: &Value) -> String {
    let text = match value {
        Value::Array(_) | Value::Object(_) => crate::py::dumps(value),
        other => crate::py::py_str(other),
    }
    .replace(['\n', '\r'], "");
    if !text.chars().any(|c| c == '#' || c == '"' || c == '\'' || c.is_whitespace()) {
        return text;
    }
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Hermes' own lock of a `.env` (hermes_cli/config.py `_env_write_lock`: `flock` on `<.env>.lock`), held while this
/// bridge rewrites it, as Hermes holds it for its own read-modify-write: a gateway writing the same file meanwhile
/// never loses a line.
fn env_lock(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    let file = options.open(path.with_file_name(name))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{}: kept locked", path.display())));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// `KEY=value` in the `.env` at `path`, as Hermes' `save_env_value` writes it: the line that sets the key replaced
/// where it is (`export KEY=` and `KEY = ` too), else added at the end; the other lines kept; Hermes' lock of the
/// file held. Whether it changed.
fn set_env_held(path: &Path, key: &str, value: &str) -> std::io::Result<bool> {
    let _hermes = env_lock(path)?;
    let before = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let sets = |line: &str| {
        let line = line.trim();
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        line.split_once('=').is_some_and(|(name, _)| name.trim() == key)
    };
    let mut lines: Vec<String> = before.split_inclusive('\n').map(str::to_string).collect();
    let wanted = format!("{key}={value}\n");
    match lines.iter().position(|line| sets(line)) {
        Some(i) => lines[i] = wanted,
        None => {
            if lines.last().is_some_and(|l| !l.ends_with('\n')) {
                lines.last_mut().unwrap().push('\n');
            }
            lines.push(wanted);
        }
    }
    let after = lines.concat();
    if after == before {
        return Ok(false);
    }
    write_atomic(path, after.as_bytes())?;
    Ok(true)
}

/// Hermes' `config set terminal.<key> <value>` done here (hermes_cli/config.py `set_config_value`): `terminal.<key>`
/// in the profile's config.yaml and the `.env` variable Hermes mirrors it in, under the profile's lock, each written
/// only when it changes. No `hermes` command: one takes 2,2 s in Hermes 0.23.5 (0,19 s for `--version`), and a new
/// agent cost one per agent whose mounts changed (shares.rs: 7,6 s of a creation on the 1/12 lab) and four per
/// sandbox set up (sandbox.rs). The person's own Hermes is left as it is, as [`hermes`] leaves it. Whether a file
/// changed.
pub fn set_terminal(folder: &Path, key: &str, value: &Value) -> anyhow::Result<bool> {
    if hands_off(folder) {
        tracing::info!(target: "bipbridge::agents", folder = %folder.display(), key, "left as it is: the person's own Hermes");
        return Ok(false);
    }
    if !folder.is_dir() {
        // a profile removed meanwhile (its agent deleted): never made again here (Hermes refused: « does not exist »)
        anyhow::bail!("{}: no such profile", folder.display());
    }
    let _lock = lock(folder)?;
    let written = edit_held(&folder.join("config.yaml"), |data| {
        set_key(data, &format!("terminal.{key}"), pyyaml::from_json(value));
        Ok(())
    })?;
    let mirrored = match terminal_variable(key) {
        Some(variable) => set_env_held(&folder.join(".env"), &variable, &terminal_variable_value(value))?,
        None => false,
    };
    Ok(written || mirrored)
}

/// [`set_terminal`] from async code: on a blocking thread, where the profile's lock may be waited for.
pub async fn set_terminal_soon(folder: &Path, key: &str, value: Value) -> anyhow::Result<bool> {
    let (folder, key) = (folder.to_path_buf(), key.to_string());
    tokio::task::spawn_blocking(move || set_terminal(&folder, &key, &value)).await?
}

/// [`set_key`] for each of `keys` in the config file at `path`, in one locked [`edit`]; whether it was written.
pub fn set(path: &Path, keys: &[(&str, Yaml)]) -> anyhow::Result<bool> {
    edit(path, |data| keys.iter().for_each(|(key, value)| set_key(data, key, value.clone())))
}

/// Several files of a profile changed together or not at all: when `change` fails (a full disk, a write refused), each
/// is put back. The copies are made first, so a full disk stops there, and going back is only renames.
pub(crate) fn all_or_none(folder: &Path, names: &[&str], change: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
    let mut kept = Vec::new();
    let copied = names.iter().try_for_each(|name| {
        let path = folder.join(name);
        let path = path.canonicalize().unwrap_or(path);
        let copy = path.with_file_name(format!("{name}.bip-before"));
        let there = match std::fs::copy(&path, &copy) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                let _ = std::fs::remove_file(&copy);
                return Err(e);
            }
        };
        kept.push((path, there.then_some(copy)));
        Ok(())
    });
    let changed = copied.map_err(anyhow::Error::from).and_then(|()| change());
    let _lock = changed.is_err().then(|| lock(folder));
    for (path, copy) in kept {
        let done = match (&changed, copy) {
            (Ok(()), Some(copy)) => std::fs::remove_file(copy),
            (Ok(()), None) => Ok(()),
            (Err(_), Some(copy)) => std::fs::rename(copy, &path),
            (Err(_), None) => std::fs::remove_file(&path).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
        };
        if let Err(e) = done {
            tracing::warn!(file = %path.display(), error = %e, "profile change not tidied");
        }
    }
    changed
}

/// A managed HTTP entry never takes ownership of a local command on a linked computer.
pub(crate) fn local_command(config: &Config, server: &Yaml) -> bool {
    server.get("command").and_then(Yaml::as_str).is_some()
        && crate::home_link::requires_sandbox(Path::new(&config.data_dir()))
}

pub(crate) fn set_web_server(config: &Config, data: &mut Yaml, name: &str, entry: Option<&[(&str, Yaml)]>) {
    if data.get("mcp_servers").and_then(|m| m.get(name)).is_some_and(|s| local_command(config, s)) {
        return;
    }
    set_server(data, name, entry);
}

/// `mcp_servers.<name>` set to `entry`'s keys (kept: the entry's other keys, e.g. `enabled`), as `hermes config set
/// mcp_servers.<name>.<key> <value>` writes each; `entry` None removes the server (`config unset`).
pub fn set_server(data: &mut Yaml, name: &str, entry: Option<&[(&str, Yaml)]>) {
    match entry {
        Some(entry) => entry.iter().for_each(|(key, value)| set_key(data, &format!("mcp_servers.{name}.{key}"), value.clone())),
        None => {
            if let Some(servers) = data.get_mut("mcp_servers").filter(|s| s.is_map()) {
                servers.remove(name);
            }
        }
    }
}

/// Default `platform_toolsets.api_server` list expanded when editing toolsets natively in Rust mode
/// without spawning the `hermes` CLI (matching Hermes' `api_server` built-in toolsets).
pub const DEFAULT_API_TOOLSETS: &[&str] = &[
    "web",
    "memory",
    "session_search",
    "clarify",
    "todo",
    "terminal",
    "file",
    "code_execution",
    "browser",
    "skills",
    "vision",
    "image_gen",
    "delegation",
];

/// Bridge-side Rust toolset overrides (`<data_dir>/rust-toolsets/<agent>.json`), used when `~/.hermes`
/// is `hands_off` (cohabitation with the person's own Hermes) so toggling tools from the app or stripping
/// disk tools on newly created BipAgents agents takes full effect WITHOUT ever writing `~/.hermes/config.yaml`.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RustToolsetOverrides {
    #[serde(default)]
    pub enable: Vec<String>,
    #[serde(default)]
    pub disable: Vec<String>,
}

pub fn rust_toolset_overrides_path(data_dir: &Path, agent_name: &str) -> PathBuf {
    data_dir.join("rust-toolsets").join(format!("{agent_name}.json"))
}

pub fn load_rust_toolset_overrides(data_dir: &Path, agent_name: &str) -> RustToolsetOverrides {
    let path = rust_toolset_overrides_path(data_dir, agent_name);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<RustToolsetOverrides>(&raw).ok())
        .unwrap_or_default()
}

/// Native Rust equivalent of `hermes -p <agent> tools enable|disable ... --platform api_server`.
/// When `folder` is `hands_off` (cohabitation with the person's own Hermes), stores overrides in
/// `<config.data_dir()>/rust-toolsets/<agent_name>.json` so app changes take real effect while keeping
/// `~/.hermes/config.yaml` strictly untouched.
pub fn set_toolsets_for(
    config: &crate::config::Config,
    agent_name: &str,
    folder: &Path,
    enable: &[String],
    disable: &[String],
) -> anyhow::Result<bool> {
    if enable.is_empty() && disable.is_empty() {
        return Ok(false);
    }
    if hands_off(folder) {
        let data_dir = PathBuf::from(config.data_dir());
        let path = rust_toolset_overrides_path(&data_dir, agent_name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut cur = load_rust_toolset_overrides(&data_dir, agent_name);
        let before = (cur.enable.clone(), cur.disable.clone());
        for d in disable {
            cur.enable.retain(|x| x != d);
            if !cur.disable.iter().any(|x| x == d) {
                cur.disable.push(d.clone());
            }
        }
        for e in enable {
            cur.disable.retain(|x| x != e);
            if !cur.enable.iter().any(|x| x == e) {
                cur.enable.push(e.clone());
            }
        }
        cur.enable.sort();
        cur.disable.sort();
        if (cur.enable.clone(), cur.disable.clone()) == before {
            return Ok(false);
        }
        let bytes = serde_json::to_vec_pretty(&cur)?;
        let tmp = path.with_extension("json.bip-tmp");
        crate::py::write_with_mode(&tmp.to_string_lossy(), &bytes, 0o600)?;
        std::fs::rename(&tmp, &path)?;
        return Ok(true);
    }
    set_toolsets(folder, enable, disable)
}

/// Native Rust equivalent of `hermes -p <agent> tools enable|disable ... --platform api_server`.
/// Updates `platform_toolsets.api_server` atomically under the profile's lock without spawning `hermes`.
pub fn set_toolsets(folder: &Path, enable: &[String], disable: &[String]) -> anyhow::Result<bool> {
    if hands_off(folder) || (enable.is_empty() && disable.is_empty()) {
        return Ok(false);
    }
    let path = folder.join("config.yaml");
    edit(&path, |data| {
        let existing: Option<Vec<String>> = match data
            .get("platform_toolsets")
            .and_then(|p| p.get(crate::tool_diet::API_PLATFORM))
        {
            Some(Yaml::Seq(items)) => {
                let names: Vec<String> = items
                    .iter()
                    .filter_map(|v| match v {
                        Yaml::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect();
                if names.len() == items.len() && !names.iter().any(|n| n.starts_with("hermes-")) {
                    Some(names)
                } else {
                    None
                }
            }
            _ => None,
        };
        let mut list: Vec<String> = existing.unwrap_or_else(|| {
            DEFAULT_API_TOOLSETS.iter().map(|s| s.to_string()).collect()
        });
        list.retain(|item| !disable.iter().any(|d| d == item));
        for name in enable {
            if !list.iter().any(|existing| existing == name) {
                list.push(name.clone());
            }
        }
        // Keep `clarify` unless explicitly disabled (mirrors `tool_diet::with_clarify`).
        if !disable.iter().any(|d| d == "clarify") && !list.iter().any(|n| n == "clarify") {
            list.push("clarify".to_string());
        }
        set_key(
            data,
            &format!("platform_toolsets.{}", crate::tool_diet::API_PLATFORM),
            Yaml::Seq(list.into_iter().map(Yaml::Str).collect()),
        );
    })
}

/// Safe top-level sections cloned from `<hub>/config.yaml` when creating a new Rust-native profile
/// without spawning `hermes profile create --clone-from default` (never clones hub `mcp_servers`).
const CLONED_PROFILE_KEYS: &[&str] = &[
    "model",
    "providers",
    "gateway",
    "approvals",
    "agent",
    "clarify",
    "tools",
    "nous",
    "model_catalog",
    "web",
    "terminal",
    "compression",
    "timezone",
    "platform_toolsets",
];

/// Native Rust equivalent of `hermes profile create <profile> --clone-from default --no-alias --description=...`.
/// Creates `<hub>/profiles/<profile>/` with `config.yaml`, `profile.yaml` (D-c), `.env` (model keys inherited,
/// `API_SERVER_KEY` omitted), `uploads/`, and `memories/`, without spawning `hermes`.
pub fn create_profile_native(hub_home: &Path, profile: &str, description: &str) -> anyhow::Result<PathBuf> {
    create_profile_native_for(hub_home, profile, description, false)
}

/// Same as [`create_profile_native`], with `strip_disk_tools` removing `agents_admin::DISK_TOOLS`
/// (`terminal`, `file`, `code_execution`, `browser`) from the newly created profile's `platform_toolsets.api_server`
/// BEFORE writing `config.yaml` (Point 6: prevents newly created BipAgents agents in cohabitation from
/// inheriting unsandboxed host terminal/file tools from the person's `~/.hermes/config.yaml`).
pub fn create_profile_native_for(
    hub_home: &Path,
    profile: &str,
    description: &str,
    strip_disk_tools: bool,
) -> anyhow::Result<PathBuf> {
    if profile.is_empty()
        || profile == "default"
        || profile.contains('/')
        || profile.contains('\\')
        || profile.contains("..")
    {
        anyhow::bail!("invalid profile name: {profile}");
    }
    let profiles_root = hub_home.join("profiles");
    let tombstone = profiles_root.join(".deleted").join(profile);
    let folder = profiles_root.join(profile);
    if hands_off(&folder) {
        // In a personal Hermes, reserve this exact name exclusively. A profile
        // created since planning and the person's deleted profiles stay theirs.
        std::fs::create_dir_all(&profiles_root)?;
        std::fs::create_dir(&folder)?;
    } else if tombstone.exists() {
        let _ = std::fs::remove_dir_all(&tombstone);
        let _ = std::fs::remove_file(&tombstone);
    }
    std::fs::create_dir_all(folder.join("uploads"))?;
    std::fs::create_dir_all(folder.join("memories"))?;

    let mut doc = Yaml::map();
    let hub_cfg = hub_home.join("config.yaml");
    if hub_cfg.is_file() {
        if let Ok(hub_doc) = load(&hub_cfg) {
            for &key in CLONED_PROFILE_KEYS {
                if let Some(val) = hub_doc.get(key) {
                    doc.insert(key, val.clone());
                }
            }
        }
    }
    if strip_disk_tools {
        let base_list: Vec<String> = match doc
            .get("platform_toolsets")
            .and_then(|p| p.get(crate::tool_diet::API_PLATFORM))
        {
            Some(Yaml::Seq(items)) => {
                let names: Vec<String> = items
                    .iter()
                    .filter_map(|v| match v {
                        Yaml::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect();
                if names.len() == items.len() && !names.iter().any(|n| n.starts_with("hermes-")) {
                    names
                } else {
                    DEFAULT_API_TOOLSETS.iter().map(|s| s.to_string()).collect()
                }
            }
            _ => DEFAULT_API_TOOLSETS.iter().map(|s| s.to_string()).collect(),
        };
        let filtered: Vec<Yaml> = base_list
            .into_iter()
            .filter(|name| !crate::agents_admin::DISK_TOOLS.contains(&name.as_str()))
            .map(Yaml::Str)
            .collect();
        set_key(&mut doc, &format!("platform_toolsets.{}", crate::tool_diet::API_PLATFORM), Yaml::Seq(filtered));
    }
    if !description.is_empty() {
        doc.insert("description", Yaml::str(description));
    }
    let cfg_path = folder.join("config.yaml");
    write_atomic(&cfg_path, pyyaml::dump(&doc).as_bytes())?;

    // D-c: write `profile.yaml` (what `hermes profile create --description` writes and `guide.rs` reads).
    let mut prof_meta = Yaml::map();
    prof_meta.insert("name", Yaml::str(profile));
    if !description.is_empty() {
        prof_meta.insert("description", Yaml::str(description));
    }
    write_atomic(&folder.join("profile.yaml"), pyyaml::dump(&prof_meta).as_bytes())?;

    // Inherit model/sandbox env vars from hub `.env` (excluding `API_SERVER_KEY`, which each agent gets fresh).
    let hub_env = hub_home.join(".env");
    if hub_env.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&hub_env) {
            let kept: Vec<&str> = raw
                .lines()
                .filter(|line| {
                    let t = line.trim();
                    !t.starts_with("API_SERVER_KEY=") && !t.starts_with("export API_SERVER_KEY=")
                })
                .collect();
            if !kept.is_empty() {
                let dst = folder.join(".env");
                let text = format!("{}\n", kept.join("\n"));
                let tmp = dst.with_extension("bip-tmp");
                crate::py::write_with_mode(&tmp.to_string_lossy(), text.as_bytes(), 0o600)?;
                std::fs::rename(&tmp, &dst)?;
            }
        }
    }
    Ok(folder)
}

/// Native Rust equivalent of `hermes profile delete <profile> --yes`: deletes `<hub>/profiles/<profile>` safely
/// without spawning `hermes`.
pub fn delete_profile_native(hub_home: &Path, profile: &str) -> anyhow::Result<()> {
    if profile.is_empty()
        || profile == "default"
        || profile.contains('/')
        || profile.contains('\\')
        || profile.contains("..")
    {
        anyhow::bail!("invalid profile name: {profile}");
    }
    let folder = hub_home.join("profiles").join(profile);
    if folder.exists() {
        std::fs::remove_dir_all(&folder)?;
    }
    Ok(())
}

// -- the settings record --------------------------------------------------------------------------------------------

/// The bridge's record of one agent's settings that the profile alone used to hold (docs/agent-settings.md).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentSettings {
    #[serde(default)]
    pub version: u32,
    /// The thinking level the person chose (none … xhigh), None when they never did: Hermes' template level isn't
    /// theirs (GLM gets its « low » then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// v2: the personality the person wrote (SOUL.md without the bridge's blocks; agents_admin::render_soul renders
    /// it). None: Hermes' own personality, never written by the bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personality: Option<String>,
    /// v2: the language the agent writes first in (its SOUL.md's language block).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Keys of a later bridge, kept as they are.
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}

/// Bridges before the record kept the level the person chose in a mark file (one word), and « none » under GLM's
/// floor in another: [`migrate`] moves them into the record once, at the start of the bridge that brings it.
const OLD_THINKING_CHOSEN: &str = ".bipagents-thinking-chosen";
const OLD_THINKING_OFF: &str = ".bipagents-thinking-off";

fn valid_level(level: &str) -> Option<String> {
    let level = level.trim().to_lowercase();
    crate::agents_admin::THINKING_LEVELS.contains(&level.as_str()).then_some(level)
}

/// The record of the profile in `folder` (empty when none was written).
pub fn settings(folder: &Path) -> AgentSettings {
    let text = std::fs::read_to_string(folder.join(SETTINGS_FILE)).unwrap_or_default();
    let mut record = serde_json::from_str::<AgentSettings>(&text).unwrap_or_default();
    record.thinking = record.thinking.as_deref().and_then(valid_level);
    record
}

/// The record changed by `change` under the profile's lock; whether it was written. A record of a later version is
/// left alone (Err).
pub fn update_settings(folder: &Path, change: impl FnOnce(&mut AgentSettings)) -> anyhow::Result<bool> {
    if hands_off(folder) {
        return Ok(false); // no settings record in a profile of the person's own Hermes
    }
    let _lock = lock(folder)?;
    let before = settings(folder);
    if before.version > SETTINGS_VERSION {
        anyhow::bail!("{}: settings record of a later bridge (version {})", folder.display(), before.version);
    }
    let mut record = before.clone();
    change(&mut record);
    record.version = SETTINGS_VERSION;
    if record == before {
        return Ok(false);
    }
    let mut text = serde_json::to_string_pretty(&record)?;
    text.push('\n');
    write_atomic(&folder.join(SETTINGS_FILE), text.as_bytes())?;
    Ok(true)
}

/// A new agent's SOUL.md (its kind's template, with the bridge's blocks) written, its personality and language put in
/// the record: agents_admin::render_soul renders it from there afterwards.
pub fn new_soul(folder: &Path, soul: &str) -> anyhow::Result<()> {
    let (personality, language) = crate::agents_admin::personality_of(soul);
    update_settings(folder, |s| {
        s.personality = Some(personality);
        s.language = language;
    })?;
    edit_text(&folder.join("SOUL.md"), |_| Some(soul.to_string()))?;
    Ok(())
}

/// The mark files of earlier bridges moved into the record, then removed; whether there were any.
pub fn migrate(folder: &Path) -> anyhow::Result<bool> {
    let (chosen, off) = (folder.join(OLD_THINKING_CHOSEN), folder.join(OLD_THINKING_OFF));
    if !chosen.exists() && !off.exists() {
        return Ok(false);
    }
    let level = std::fs::read_to_string(&chosen).ok().and_then(|t| valid_level(&t));
    let level = level.or_else(|| off.exists().then(|| "none".to_string()));
    update_settings(folder, |s| s.thinking = s.thinking.take().or(level))?;
    for mark in [chosen, off] {
        let _ = std::fs::remove_file(mark);
    }
    Ok(true)
}

// -- reconcile ------------------------------------------------------------------------------------------------------

/// What the bridge decides in the agent's `config.yaml`, written in one edit: the thinking level (the person's,
/// else GLM's floor) with the router's order, the tool diet, the browser proxy's program. Whether it changed
/// (Hermes reads the file again from the next conversation). An agent whose profile isn't on this machine: false.
pub fn reconcile(config: &Config, agent: &AgentConfig) -> anyhow::Result<bool> {
    // a profile this bridge serves, or the one of an agent set up by hand (its thinking level is the bridge's)
    let served = crate::shares::profile_dir(config, agent);
    // Nous' hosted services: only in a profile this bridge serves, never one set up by hand (its administrator's)
    let managed = served.is_some();
    let folder = served.unwrap_or_else(|| crate::agents_admin::profile_folder(config, agent));
    // SOUL.md rendered from the record first: the tool diet reads it (agents_admin::render_soul)
    if let Err(exc) = crate::agents_admin::render_soul(config, agent) {
        tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %format!("{exc:#}"), "personality not rendered");
    }
    let path = folder.join("config.yaml");
    if !path.is_file() {
        return Ok(false);
    }
    migrate(&folder)?;
    let chosen = settings(&folder).thinking;
    let thinking = crate::agents_admin::editable(config, &agent.name).is_ok();
    let diet = crate::tool_diet::current(config, agent); // reads SOUL.md and state.db: before the lock
    // closed (sealed keys): its diet left as it is, but Hermes' vault tool behind the search (tool_diet.rs)
    let vault_closed = diet.is_none() && crate::sealed_keys::closed(config);
    let proxy = crate::browsers::proxy_binary();
    let proxy = Path::new(&proxy).exists().then_some(proxy);
    let order = &config.model_provider_order;
    // « Mémoire partagée » off: Hermes shows it no USER.md (agent_shared_memory.rs); an agent without the setting, or a
    // `false` the person wrote themselves, is left as it is
    let shared_off = crate::agent_shared_memory::user_profile_change(config, &agent.name);
    let mut floored = false;
    let changed = edit(&path, |data| {
        if thinking {
            floored = crate::agents_admin::heal_thinking_in(data, chosen.as_deref(), order);
        }
        if let Some(routed) = crate::model_route::with_routing(data, order, chosen.as_deref()) {
            *data = routed;
        }
        if let Some(diet) = &diet {
            if let Some(dieted) = crate::tool_diet::with_diet(data, diet) {
                *data = dieted;
            }
        }
        if vault_closed {
            crate::tool_diet::vault_out_of_view(data);
        }
        if let Some(proxy) = &proxy {
            crate::browsers::with_proxy(data, proxy);
        }
        if let Some(off) = shared_off {
            if let Some(changed) = crate::agent_shared_memory::with_user_profile(data, off) {
                *data = changed;
            }
        }
        // Nous' hosted connectors and guest identity off, whatever its diet (no_nous.rs), and Hermes' skills that sign
        // in to Google or Microsoft their own way (skills_off.rs)
        if managed {
            crate::no_nous::with_managed_off(data, config);
        }
    })?;
    if managed {
        crate::no_nous::sync_local_search_env(&folder, config);
    }
    if floored {
        crate::agents_admin::record_floored_none(&folder)?; // the person's « none » of an earlier bridge, kept
    }
    if changed {
        tracing::info!(target: "bipbridge::agents", agent = %agent.name, "profile settings brought up to date");
    }
    Ok(changed)
}

/// [`reconcile`] for every agent (at start, after a vault change), after the hub's and the spaces' own config (every
/// new agent and spare is cloned from the hub's: no_nous.rs).
pub fn reconcile_all(config: &Config) {
    crate::no_nous::homes_off(config);
    for agent in config.agents.values() {
        if let Err(exc) = reconcile(config, agent) {
            tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %format!("{exc:#}"), "profile settings not brought up to date");
        }
    }
    crate::browsers::spares_follow(config); // the spare agents' browser proxy: this bridge's too
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file gone by the time its lock is held (a spare taken away meanwhile, no_nous.rs) is not made again, nor its
    /// folder; an existing one is edited (review of 8/12).
    #[test]
    fn edit_existing_never_brings_a_file_back() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("profiles/agent_0123abcd/config.yaml");
        assert!(!edit_existing(&gone, |d| d.insert("x", Yaml::Bool(true))).unwrap());
        assert!(!gone.parent().unwrap().exists());
        let here = dir.path().join("config.yaml");
        std::fs::write(&here, "model:\n  default: glm\n").unwrap();
        assert!(edit_existing(&here, |d| d.insert("x", Yaml::Bool(true))).unwrap());
        assert_eq!(std::fs::read_to_string(&here).unwrap(), "model:\n  default: glm\nx: true\n");
    }

    /// The terminal settings written here as Hermes' `hermes -p vie config set terminal.<key> <value>` writes them
    /// (the `.env` below is what 0.23.5 and 0.23.1 wrote on 2/12, byte for byte, from the same file and the same five
    /// commands as the bridge sends them; config.yaml the same document, PyYAML's layout); no `hermes` command.
    #[test]
    fn terminal_settings_are_written_as_hermes_config_set_writes_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("profiles/vie");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("config.yaml"), "model:\n  provider: custom\nterminal:\n  backend: docker\n").unwrap();
        std::fs::write(folder.join(".env"), "API_SERVER_KEY=abc\nexport TERMINAL_DOCKER_IMAGE=old\n").unwrap();
        std::fs::set_permissions(folder.join(".env"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let volumes = serde_json::json!(["bipagents-files-vie:/fichiers:ro", "bipagents-share-wellness:/lecture/wellness:ro"]);
        let env = serde_json::json!({"HTTPS_PROXY": "http://10.233.80.2:3128", "LANG": "fr_FR.UTF-8", "no_proxy": "localhost,127.0.0.1"});
        let args = serde_json::json!(["--network=bipagents-sandbox", "--dns=127.0.0.1", "--cpus=1.5"]);
        for (key, value) in [
            ("docker_volumes", volumes.clone()),
            ("docker_env", env.clone()),
            ("docker_network", Value::Bool(false)),
            ("docker_image", serde_json::json!("localhost/bipagents-sandbox:latest")),
            ("docker_extra_args", args.clone()),
        ] {
            assert!(set_terminal(&folder, key, &value).unwrap(), "{key}");
        }
        assert_eq!(
            std::fs::read_to_string(folder.join(".env")).unwrap(),
            concat!(
                "API_SERVER_KEY=abc\n",
                "TERMINAL_DOCKER_IMAGE=localhost/bipagents-sandbox:latest\n",
                "TERMINAL_DOCKER_VOLUMES=\"[\\\"bipagents-files-vie:/fichiers:ro\\\", \\\"bipagents-share-wellness:/lecture/wellness:ro\\\"]\"\n",
                "TERMINAL_DOCKER_ENV=\"{\\\"HTTPS_PROXY\\\": \\\"http://10.233.80.2:3128\\\", \\\"LANG\\\": \\\"fr_FR.UTF-8\\\", \\\"no_proxy\\\": \\\"localhost,127.0.0.1\\\"}\"\n",
                "TERMINAL_DOCKER_NETWORK=False\n",
                "TERMINAL_DOCKER_EXTRA_ARGS=\"[\\\"--network=bipagents-sandbox\\\", \\\"--dns=127.0.0.1\\\", \\\"--cpus=1.5\\\"]\"\n",
            )
        );
        assert_eq!(std::fs::metadata(folder.join(".env")).unwrap().permissions().mode() & 0o777, 0o644);
        let terminal = pyyaml::to_json(load(&folder.join("config.yaml")).unwrap().get("terminal").unwrap());
        assert_eq!(
            terminal,
            serde_json::json!({"backend": "docker", "docker_volumes": volumes, "docker_env": env, "docker_network": false,
                               "docker_image": "localhost/bipagents-sandbox:latest", "docker_extra_args": args})
        );
        assert_eq!(load(&folder.join("config.yaml")).unwrap().get("model").and_then(|m| m.get("provider")).and_then(Yaml::as_str), Some("custom"));
        // the same again: nothing written (the bytes on disk stay as they are)
        let before = std::fs::read(folder.join("config.yaml")).unwrap();
        assert!(!set_terminal(&folder, "docker_volumes", &volumes).unwrap());
        assert_eq!(std::fs::read(folder.join("config.yaml")).unwrap(), before);
        // a key Hermes mirrors in no variable (`cwd`): config.yaml only
        assert!(set_terminal(&folder, "cwd", &serde_json::json!("/workspace")).unwrap());
        assert!(!std::fs::read_to_string(folder.join(".env")).unwrap().contains("TERMINAL_CWD"));
        // the person's own Hermes: left as it is
        let (yaml, dotenv) = (std::fs::read(folder.join("config.yaml")).unwrap(), std::fs::read(folder.join(".env")).unwrap());
        set_hands_off(Some(dir.path().join("profiles")));
        assert!(!set_terminal(&folder, "docker_volumes", &serde_json::json!([])).unwrap());
        assert_eq!(std::fs::read(folder.join("config.yaml")).unwrap(), yaml);
        assert_eq!(std::fs::read(folder.join(".env")).unwrap(), dotenv);
        // a profile removed meanwhile is never made again
        let gone = dir.path().join("elsewhere/profiles/gone");
        assert!(set_terminal(&gone, "docker_volumes", &serde_json::json!([])).is_err());
        assert!(!gone.exists());
    }

    /// A gateway's `.env` rewritten (peers.rs `drop_env_line`) keeps its owner and group as well as its mode; when the
    /// bridge may not give them to the new file, the old one stays as it was (coordinator 21/11).
    #[test]
    fn a_file_written_again_keeps_its_owner_and_group() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        std::fs::write(&env, "A=1\nB=2\n").unwrap();
        std::fs::set_permissions(&env, std::fs::Permissions::from_mode(0o640)).unwrap();
        // a group of this user other than the file's (the test's own machine may have none: then only the rest)
        let mine = std::fs::metadata(&env).unwrap().gid();
        let mut groups = vec![0 as libc::gid_t; 64];
        let n = unsafe { libc::getgroups(groups.len() as i32, groups.as_mut_ptr()) };
        let other = groups[..n.max(0) as usize].iter().copied().find(|g| *g != mine);
        if let Some(gid) = other {
            std::os::unix::fs::chown(&env, None, Some(gid)).unwrap();
        }
        let before = std::fs::metadata(&env).unwrap();
        write_atomic_keeping_owner(&env, b"A=1\n").unwrap();
        let after = std::fs::metadata(&env).unwrap();
        assert_eq!(std::fs::read_to_string(&env).unwrap(), "A=1\n");
        assert_eq!((after.uid(), after.gid(), after.mode() & 0o7777), (before.uid(), before.gid(), 0o640), "{other:?}");
        // the owner asked for is the old file's, given to the temporary file before the rename
        let asked = std::sync::Mutex::new(None);
        write_keeping_owner(&env, b"A=2\n", |file, uid, gid| {
            *asked.lock().unwrap() = Some((file.file_name().unwrap().to_string_lossy().into_owned(), uid, gid));
            // until it has its owner and group, only the bridge's user reads it (review 3, R8)
            assert_eq!(std::fs::metadata(file).unwrap().mode() & 0o7777, 0o600);
            std::os::unix::fs::chown(file, Some(uid), Some(gid))
        })
        .unwrap();
        assert_eq!(std::fs::metadata(&env).unwrap().mode() & 0o7777, 0o640);
        assert_eq!(asked.into_inner().unwrap(), Some(("..env.bipagents-tmp".to_string(), before.uid(), before.gid())));
        // not allowed (another owner, the bridge not root): nothing written, nothing left beside it
        let refused = write_keeping_owner(&env, b"", |_, _, _| Err(std::io::Error::from_raw_os_error(libc::EPERM)));
        assert!(refused.is_err());
        assert_eq!(std::fs::read_to_string(&env).unwrap(), "A=2\n");
        let names: Vec<String> =
            std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, [".env"]);
        // no file: an error, none made
        assert!(write_atomic_keeping_owner(&dir.path().join("missing"), b"x").is_err());
        assert!(!dir.path().join("missing").exists());
    }

    #[test]
    fn a_hands_off_profile_gets_only_the_bridge_tools_entry() {
        // the person's own Hermes (Alex 12/11, « mains propres »): their file byte for byte but for that entry
        let home = folder();
        let profile = home.join("profiles").join("jardin");
        std::fs::create_dir_all(&profile).unwrap();
        let config = profile.join("config.yaml");
        let theirs = "# my own comment\nagent:\n  reasoning_effort: medium\nmcp_servers:\n  jardin:\n    command: python3\n";
        std::fs::write(&config, theirs).unwrap();
        std::fs::write(profile.join("SOUL.md"), "Tu es Persil.\n").unwrap();
        set_hands_off(Some(home.clone()));
        assert!(hands_off(&config) && !hands_off(&folder().join("config.yaml")));
        // anything but the tools' entry: nothing written at all
        let wrote = edit(&config, |data| {
            set_key(data, "agent.reasoning_effort", Yaml::str("low"));
            set_key(data, "agent.disabled_toolsets", Yaml::str("cronjob"));
        })
        .unwrap();
        assert!(!wrote);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), theirs);
        // the tools' entry with other changes: only the entry
        edit(&config, |data| {
            set_key(data, "agent.reasoning_effort", Yaml::str("low"));
            set_server(data, crate::agent_tools::SERVER_NAME, Some(&[("url", Yaml::str("http://127.0.0.1:9203/v1/t"))]));
            set_server(data, "bipagents_checkout", Some(&[("url", Yaml::str("http://127.0.0.1:9203/v1/c"))]));
        })
        .unwrap();
        let now = load(&config).unwrap();
        assert_eq!(now.get("agent").and_then(|a| a.get("reasoning_effort")).and_then(Yaml::as_str), Some("medium"));
        let servers = now.get("mcp_servers").unwrap();
        assert!(servers.get("jardin").is_some() && servers.get("bipagents").is_some());
        assert!(servers.get("bipagents_checkout").is_none());
        // the personality and the settings record: never
        assert!(!edit_text(&profile.join("SOUL.md"), |_| Some("Tu es Persil.\n\n<!-- bipagents:language -->\n".into())).unwrap());
        assert_eq!(std::fs::read_to_string(profile.join("SOUL.md")).unwrap(), "Tu es Persil.\n");
        assert!(!update_settings(&profile, |s| s.thinking = Some("low".into())).unwrap());
        assert!(!profile.join(SETTINGS_FILE).exists());
    }

    #[test]
    fn a_hands_off_config_keeps_every_line_but_the_entry() {
        // test of 1/12, G8: Hermes' config.yaml of a cloned profile (131 kB, 2,144 comment lines) came out of the
        // bridge as 3 kB without a comment; only the entry's lines may change
        let home = folder();
        let profile = home.join("profiles").join("cuisine");
        std::fs::create_dir_all(&profile).unwrap();
        let config = profile.join("config.yaml");
        let theirs =
            "# Hermes Agent configuration\nmodel:\n  default: glm-5.3-flash   # the model\n  provider: custom\n\n\
            # ── MCP servers ──\n# mcp_servers:\n#   time:\n#     command: uvx\n\nagent:\n  max_turns: 90\n\n\
            # the end\n";
        std::fs::write(&config, theirs).unwrap();
        set_hands_off(Some(home.clone()));
        let url = |u: &str| [("url", Yaml::str(u)), ("timeout", Yaml::Int(1800))];
        let tools = crate::agent_tools::SERVER_NAME;
        assert!(edit(&config, |data| set_server(data, tools, Some(&url("http://127.0.0.1:9203/v1/t")))).unwrap());
        let added = std::fs::read_to_string(&config).unwrap();
        assert_eq!(
            added,
            format!("{theirs}mcp_servers:\n  {tools}:\n    url: http://127.0.0.1:9203/v1/t\n    timeout: 1800\n")
        );
        // changed: those lines only
        assert!(edit(&config, |data| set_server(data, tools, Some(&url("http://127.0.0.1:9303/v1/t")))).unwrap());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), added.replace(":9203/", ":9303/"));
        // a block of their own servers: the entry goes at its end, theirs and the comments around stay
        let own = "mcp_servers:\n    # my servers\n    recettes:\n        command: python3\n        args: [\"-m\", \"r\"]\n\n\
            # after\nagent:\n  max_turns: 90\n";
        std::fs::write(&config, own).unwrap();
        assert!(edit(&config, |data| set_server(data, tools, Some(&url("http://x/t")))).unwrap());
        let with = std::fs::read_to_string(&config).unwrap();
        assert_eq!(
            with,
            own.replace("\"r\"]\n", &format!("\"r\"]\n    {tools}:\n      url: http://x/t\n      timeout: 1800\n"))
        );
        // taken out again: their file as it was
        assert!(edit(&config, |data| set_server(data, tools, None)).unwrap());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), own);
        // `mcp_servers: {}` of their own: a block with the entry, the rest as it was
        std::fs::write(&config, "mcp_servers: {}\nagent:\n  max_turns: 90 # mine\n").unwrap();
        assert!(edit(&config, |data| set_server(data, tools, Some(&url("http://x/t")))).unwrap());
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            format!(
                "mcp_servers:\n  {tools}:\n    url: http://x/t\n    timeout: 1800\nagent:\n  max_turns: 90 # mine\n"
            )
        );
        // a shape it doesn't edit line by line (a flow mapping): written whole, as before, never wrong
        std::fs::write(&config, "mcp_servers: {recettes: {command: python3}}\n").unwrap();
        assert!(edit(&config, |data| set_server(data, tools, Some(&url("http://x/t")))).unwrap());
        let whole = load(&config).unwrap();
        assert!(whole.get("mcp_servers").and_then(|s| s.get("recettes")).is_some());
        assert!(whole.get("mcp_servers").and_then(|s| s.get(tools)).is_some());
    }

    #[tokio::test]
    async fn hermes_commands_are_not_run_on_a_hands_off_profile() {
        let home = folder();
        set_hands_off(Some(home.clone()));
        fn fails(_: &[String], _: &BTreeMap<String, String>) -> anyhow::Result<String> {
            anyhow::bail!("ran")
        }
        let args: Vec<String> = ["hermes", "-p", "dev", "config", "set", "terminal.docker_volumes", "[]"].map(String::from).into();
        let got = hermes(&home.join("profiles").join("dev"), fails, args.clone(), BTreeMap::new()).await.unwrap();
        assert_eq!(got, "");
        assert!(hermes(&folder(), fails, args, BTreeMap::new()).await.is_err()); // elsewhere: run
    }

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("profile-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_edit_that_changes_nothing_writes_nothing() {
        let dir = folder();
        let path = dir.join("config.yaml");
        // Hermes' own formatting and comments: kept byte for byte when nothing changes
        let text = "# Hermes\nmodel:   {default: glm}\ntools:\n  x: 1\n";
        std::fs::write(&path, text).unwrap();
        assert!(!edit(&path, |d| d.insert("tools", d.get("tools").cloned().unwrap())).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(edit(&path, |d| d.insert("timezone", Yaml::str("Europe/Paris"))).unwrap());
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!edit(&path, |d| d.insert("timezone", Yaml::str("Europe/Paris"))).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    }

    #[test]
    fn a_file_that_does_not_load_is_never_overwritten() {
        let dir = folder();
        let path = dir.join("config.yaml");
        std::fs::write(&path, "a: [unclosed\n").unwrap();
        assert!(edit(&path, |d| d.insert("b", Yaml::Int(1))).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a: [unclosed\n");
    }

    #[test]
    fn the_mode_is_kept_and_no_temporary_file_stays() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder();
        let path = dir.join("config.yaml");
        std::fs::write(&path, "a: 1\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(edit(&path, |d| d.insert("a", Yaml::Int(2))).unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
        let names: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".bipagents-tmp")), "{names:?}");
    }

    #[test]
    fn a_new_file_gets_its_mode_whatever_the_umask() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder();
        write_atomic(&dir.join("a.json"), b"{}").unwrap();
        assert_eq!(std::fs::metadata(dir.join("a.json")).unwrap().permissions().mode() & 0o777, 0o600);
        write_atomic_with(&dir.join("sub/cert.pem"), b"pem", 0o644).unwrap();
        assert_eq!(std::fs::metadata(dir.join("sub/cert.pem")).unwrap().permissions().mode() & 0o777, 0o644);
        write_atomic_with(&dir.join("sub/cert.pem"), b"pem2", 0o600).unwrap();
        assert_eq!(std::fs::read(dir.join("sub/cert.pem")).unwrap(), b"pem2");
        assert_eq!(std::fs::metadata(dir.join("sub/cert.pem")).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn writers_at_once_lose_nothing() {
        let dir = folder();
        let path = dir.join("config.yaml");
        std::fs::write(&path, "{}\n").unwrap();
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for j in 0..10 {
                        edit(&path, |d| d.insert(&format!("k{i}_{j}"), Yaml::Int(j))).unwrap();
                    }
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        let data = load(&path).unwrap();
        for i in 0..8 {
            for j in 0..10 {
                assert_eq!(data.get(&format!("k{i}_{j}")), Some(&Yaml::Int(j as i128)));
            }
        }
    }

    #[test]
    fn text_files_too() {
        let dir = folder();
        let path = dir.join("SOUL.md");
        assert!(!edit_text(&path, |t| t.map(str::to_string)).unwrap());
        assert!(!path.exists());
        assert!(edit_text(&path, |t| Some(format!("{}Bonjour\n", t.unwrap_or("")))).unwrap());
        assert!(!edit_text(&path, |t| t.map(str::to_string)).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Bonjour\n");
    }

    #[test]
    fn servers_set_and_removed_as_config_set_and_unset_do() {
        let mut data = pyyaml::load("mcp_servers:\n  stealth:\n    enabled: false\n").unwrap();
        let entry = [("url", Yaml::str("http://u")), ("headers.Authorization", Yaml::str("Bearer t")), ("timeout", Yaml::Int(60))];
        set_server(&mut data, "stealth", Some(&entry));
        assert_eq!(
            pyyaml::dump(&data),
            "mcp_servers:\n  stealth:\n    enabled: false\n    url: http://u\n    headers:\n      Authorization: Bearer t\n    timeout: 60\n"
        );
        set_server(&mut data, "stealth", None);
        set_server(&mut data, "absent", None);
        assert_eq!(pyyaml::dump(&data), "mcp_servers: {}\n");
    }

    #[test]
    fn hermes_commands_that_write_a_profile_are_known() {
        let args = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        let env: BTreeMap<String, String> = [("HERMES_HOME".to_string(), "/h".to_string())].into_iter().collect();
        let profile = Some(PathBuf::from("/h/profiles/maison"));
        assert_eq!(written_by(&args("hermes -p maison config set terminal.docker_volumes []"), &env), profile);
        assert_eq!(written_by(&args("hermes -p maison config unset mcp_servers.notion"), &env), profile);
        assert_eq!(written_by(&args("hermes -p maison tools disable terminal --platform api_server"), &env), profile);
        assert_eq!(written_by(&args("hermes config set bot_peers.bip.url u"), &env), Some(PathBuf::from("/h")));
        assert_eq!(written_by(&args("hermes -p maison gateway restart"), &env), None);
        assert_eq!(written_by(&args("hermes profile create maison"), &env), None);
        assert_eq!(written_by(&args("hermes -p"), &env), None);
    }

    static RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    #[tokio::test]
    async fn a_hermes_command_waits_for_an_edit_and_never_holds_the_lock_across_an_await() {
        let dir = folder();
        let held = lock(&dir).unwrap();
        fn blocking(_: &[String], _: &BTreeMap<String, String>) -> anyhow::Result<String> {
            RAN.store(true, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
            Ok("done".into())
        }
        let task = tokio::spawn({
            let dir = dir.clone();
            async move { hermes(&dir, blocking, vec![], BTreeMap::new()).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!RAN.load(std::sync::atomic::Ordering::SeqCst));
        drop(held);
        tokio::time::sleep(Duration::from_millis(20)).await;
        // a sync edit on this (only) thread meanwhile: it waits for the command, which goes on without this thread
        assert!(edit(&dir.join("config.yaml"), |d| d.insert("a", Yaml::Int(1))).unwrap());
        assert_eq!(task.await.unwrap().unwrap(), "done");
        assert!(RAN.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn the_marks_of_earlier_bridges_become_the_record() {
        let dir = folder();
        assert_eq!(settings(&dir), AgentSettings::default());
        assert!(!migrate(&dir).unwrap());
        std::fs::write(dir.join(OLD_THINKING_OFF), "").unwrap();
        assert!(migrate(&dir).unwrap());
        assert_eq!(settings(&dir).thinking.as_deref(), Some("none"));
        std::fs::remove_file(dir.join(SETTINGS_FILE)).unwrap();
        std::fs::write(dir.join(OLD_THINKING_OFF), "").unwrap();
        std::fs::write(dir.join(OLD_THINKING_CHOSEN), "High\n").unwrap();
        assert!(migrate(&dir).unwrap()); // the chosen level wins over the old « none » mark
        assert!(!dir.join(OLD_THINKING_CHOSEN).exists() && !dir.join(OLD_THINKING_OFF).exists());
        assert_eq!(settings(&dir), AgentSettings { version: 2, thinking: Some("high".into()), ..Default::default() });
        assert!(!migrate(&dir).unwrap());
    }

    #[test]
    fn every_setting_round_trips_and_a_later_record_is_kept() {
        let dir = folder();
        for level in crate::agents_admin::THINKING_LEVELS {
            update_settings(&dir, |s| s.thinking = Some(level.to_string())).unwrap();
            assert_eq!(settings(&dir).thinking.as_deref(), Some(level));
            assert!(!update_settings(&dir, |s| s.thinking = Some(level.to_string())).unwrap());
        }
        update_settings(&dir, |s| s.thinking = None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap(), "{\n  \"version\": 2\n}\n");
        // a later bridge's keys stay, and its record is never rewritten by this one
        std::fs::write(dir.join(SETTINGS_FILE), r#"{"version": 1, "thinking": "low", "skills_off": ["x"]}"#).unwrap();
        update_settings(&dir, |s| s.thinking = Some("high".into())).unwrap();
        assert_eq!(settings(&dir).other.get("skills_off"), Some(&serde_json::json!(["x"])));
        std::fs::write(dir.join(SETTINGS_FILE), r#"{"version": 9, "thinking": "low"}"#).unwrap();
        assert!(update_settings(&dir, |s| s.thinking = None).is_err());
        assert_eq!(settings(&dir).thinking.as_deref(), Some("low"));
    }
}

#[cfg(test)]
mod tool_search_kept {
    use super::*;

    /// Wellness's file after the 7/12 fix (outils/wellness-recherche-off.sh, PyYAML's safe_dump): `enabled: 'off'` for
    /// a strict local server, beside the defer list a bridge wrote.
    const THEIRS: &str = "model:\n  provider: custom\n  default: dgx-spark\ntools:\n  tool_search:\n    defer:\n    - '!bipagents'\n    - computer_use\n    enabled: 'off'\n    threshold_pct: 3\n  order_first:\n  - terminal\nmcp_servers:\n  bipagents:\n    url: http://127.0.0.1:9210/mcp\n";

    fn search(path: &Path) -> Yaml {
        load(path).unwrap().get("tools").and_then(|t| t.get("tool_search")).cloned().unwrap()
    }

    #[test]
    fn the_tool_diet_writes_its_defer_and_keeps_the_persons_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, THEIRS).unwrap();
        let diet = crate::tool_diet::diet("wellness", &[], false, false, false);
        assert!(edit(&path, |data| {
            if let Some(dieted) = crate::tool_diet::with_diet(data, &diet) {
                *data = dieted;
            }
        })
        .unwrap());
        let s = search(&path);
        assert_eq!(s.get("enabled"), Some(&Yaml::str("off")));
        assert_eq!(s.get("threshold_pct"), Some(&Yaml::Int(3)));
        assert!(matches!(s.get("defer"), Some(Yaml::Seq(items)) if items.len() == diet.defer.len()));
    }

    #[test]
    fn a_hands_off_profile_keeps_its_tool_search_byte_for_byte() {
        // the person's own Hermes: the diet's rewrite of `tools` is never written there, only the bridge tools' entry
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("profiles").join("wellness");
        std::fs::create_dir_all(&profile).unwrap();
        let path = profile.join("config.yaml");
        let text = THEIRS.replace("    enabled: 'off'\n", "    enabled: 'off'  # strict local server\n");
        std::fs::write(&path, &text).unwrap();
        set_hands_off(Some(home.path().to_path_buf()));
        let diet = crate::tool_diet::diet("wellness", &[], false, false, false);
        assert!(!edit(&path, |data| {
            if let Some(dieted) = crate::tool_diet::with_diet(data, &diet) {
                *data = dieted;
            }
        })
        .unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        // with the bridge tools' entry changed too: only its lines
        edit(&path, |data| {
            if let Some(dieted) = crate::tool_diet::with_diet(data, &diet) {
                *data = dieted;
            }
            set_server(data, crate::agent_tools::SERVER_NAME, Some(&[("url", Yaml::str("http://127.0.0.1:9211/mcp"))]));
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text.replace(":9210/", ":9211/"));
    }
}
