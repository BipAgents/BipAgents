//! Read-only data between agents: « Vie peut lire ce que Wellness partage ».
//!
//! Each agent whose tools run in a sandbox (Hermes' `docker` terminal backend) can have a folder it shares, seen in
//! its sandbox as `/partage` (it writes there what others may read). A link reader ← source mounts the source's folder
//! in the reader's sandbox, read-only, as `/lecture/<source>`. Nothing else of either agent is visible to the other:
//! not its memory, conversations, keys or other files.
//!
//! The mounts are Hermes' own `terminal.docker_volumes` of each profile (entries the person added by hand are kept);
//! on an install that keeps the folders in volumes, what an agent reads is mounted from its holder container instead
//! (`--volumes-from`, below: a new agent changes no other agent's profile).
//! Who reads whom is the rules' (rules.rs: « lisent les dossiers partagés » none | some | all, « à l'écart »; `load`
//! is what they allow); `<data>/shares.json`, the links of before them, is never read again. A change of the rules
//! mounts again once (`sync`), for the agents concerned only: the sandboxes pick the new mounts up when they start
//! again (they are recreated when their mounts change).
//!
//! Where the folders live:
//!
//! - **an install that keeps them in volumes** (Linux with podman, `[sandbox] isolate`, sandbox.rs): a podman volume
//!   per source, `bipagents-share-<agent>`. A named volume, so Hermes still counts an isolated sandbox as isolated
//!   (sandbox.rs header); mounted read-write at `/partage` in the source's sandbox and read-only at `/lecture/<agent>`
//!   in its readers'. A routine writes there at night with nobody to approve anything (owner's report 2026-10-23:
//!   the isolation of 2026-10-22 mounted no shared folder at all, so a nightly export stopped and the morning routine
//!   reading it found nothing). `<data>/shares/<agent>/` stays, kept in step with the volume (`mirror_all`: every
//!   minute, and after each write of the file tools; what a program of this machine still writes there is carried
//!   into the volume first, `follow`): backups and `bipagents export` take it, agents set up by hand
//!   mount it, and it is what the sandboxes mount again when isolation is turned off (`revert_volumes`). The first
//!   time (an update from the host folders, or a fresh volume after a move or a restore: `settle`), that folder's
//!   content is copied into the volume and the folder itself is kept as a backup, renamed `<agent>.before-volume`
//!   (its files may belong to the sandbox's users, which this account can't rewrite); the log says so.
//! - **elsewhere** (macOS, docker, `isolate = "off"`, no podman): `<data>/shares/<agent>/`, mounted as it is.
//! - **an agent set up by hand** (`shares = "external"`, its own container): its administrator mounts what `mounts()`
//!   lists (`bipbridge shares-mounts`), host folders: what it reads is the folder kept in step with the source's
//!   volume; what it shares is its folder, copied into its volume for the readers the bridge sandboxes.
//!
//! The `shared_files_*` tools (sandbox.rs) and the files an agent hands out (sent_files.rs, agent_files.rs) reach the
//! same folders through `share_dir`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::agents_admin::pyyaml;
use crate::agents_admin::Run;
use crate::beneath;
use crate::config::{AgentConfig, Config, SharedConfig};
use crate::Dict;

/// Shared folders are open to the sandboxes' own users: in a rootless sandbox this account is « root », the agent
/// another user, which a 700 folder or a 644 file shuts out (its own agent couldn't change what the bridge copied).
/// Nothing else reaches them: the person's home is closed to other accounts, and only these sandboxes mount them.
const DIR_MODE: u32 = 0o777;
const FILE_MODE: u32 = 0o666;
/// How often the volumes and their folders are put in step.
const MIRROR_EVERY: Duration = Duration::from_secs(60);
/// The suffix of the folder kept as a backup when its content moved into a volume.
pub const BACKUP_SUFFIX: &str = ".before-volume";

/// The skill an agent gets when it shares or reads (`skills/shared-data/SKILL.md`, embedded).
pub fn skill() -> &'static str {
    crate::assets::text(&crate::assets::SKILLS, "shared-data/SKILL.md").unwrap_or("")
}

pub fn shares_root(config: &Config) -> PathBuf {
    PathBuf::from(crate::py::join(&config.data_dir(), "shares"))
}

/// The podman volume holding what `agent` shares.
pub fn volume_name(agent: &str) -> String {
    format!("bipagents-share-{agent}")
}

/// Whether this install keeps the shared folders in podman volumes (it isolates its sandboxes: sandbox.rs `engine`).
pub fn in_volumes(config: &Config) -> bool {
    crate::sandbox::engine(config).is_some()
}

fn external(config: &Config, agent: &str) -> bool {
    config.agent(Some(agent)).is_some_and(|a| a.shares == "external")
}

/// The volumes' folders on this machine, by source, as `settle` last found them (`<data>/sandbox.json`, `shares`).
pub fn volume_folders(config: &Config) -> BTreeMap<String, PathBuf> {
    let state = crate::sandbox::load_state(config);
    let Some(Value::Object(shares)) = state.get("shares") else { return BTreeMap::new() };
    shares
        .iter()
        .filter_map(|(name, entry)| {
            let folder = entry.get("folder")?.as_str().filter(|f| f.starts_with('/'))?;
            Some((name.clone(), PathBuf::from(folder)))
        })
        .collect()
}

/// Where the bridge reads and writes what `agent` shares: its volume's folder once settled (an agent the bridge sets
/// up, on an install that keeps them in volumes), else `<data>/shares/<agent>`.
pub fn share_dir(config: &Config, agent: &str) -> PathBuf {
    if !external(config, agent) && in_volumes(config) {
        if let Some(folder) = volume_folders(config).remove(agent).filter(|f| f.is_dir()) {
            return folder;
        }
    }
    shares_root(config).join(agent)
}

/// The read links the rules allow: (reader, shared agent) (rules.rs `reads_of`).
pub fn load(config: &Config) -> Vec<(String, String)> {
    crate::rules::reads_of(config)
}

/// The agent's Hermes profile, when this install manages it (its hub, or its own space).
pub fn profile_dir(config: &Config, agent: &AgentConfig) -> Option<PathBuf> {
    let space = agent.space.as_deref().filter(|s| !s.is_empty());
    let hub = &config.hermes.hub_url;
    if !config.hermes.enabled() || !(space.is_some() || agent.hermes_url.starts_with(&format!("{hub}/p/"))) {
        return None;
    }
    let home = match space {
        Some(s) => s.to_string(),
        None if !config.hermes.home.is_empty() => config.hermes.home.clone(),
        None => crate::py::join(&crate::py::expanduser("~"), ".hermes"),
    };
    Some(PathBuf::from(home).join("profiles").join(&agent.name))
}

/// The profile's config.yaml as a dict (empty when missing, unreadable or not a dict).
pub fn profile_config(folder: &Path) -> Dict {
    let Ok(text) = std::fs::read_to_string(folder.join("config.yaml")) else { return Dict::new() };
    match pyyaml::load(&text).map(|d| pyyaml::to_json(&d)) {
        Ok(Value::Object(map)) => map,
        _ => Dict::new(),
    }
}

/// None when the agent can share and read; otherwise why not: `not_managed` (set up by hand: its administrator
/// mounts folders), `no_sandbox` (its tools run on this machine, where a read-only mount means nothing). An agent set
/// up by hand with `shares = "external"` takes part: its administrator mounts what `mounts()` lists when it starts.
pub fn why_not(config: &Config, agent: &AgentConfig) -> Option<String> {
    if agent.shares == "external" {
        return None;
    }
    let Some(folder) = profile_dir(config, agent) else { return Some("not_managed".into()) };
    if terminal_backend(&folder).as_deref() != Some("docker") {
        return Some("no_sandbox".into());
    }
    None
}

fn env_value(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in crate::ssh_keys::splitlines(&text) {
        let line = line.trim();
        if let Some((name, value)) = line.split_once('=') {
            if name.trim() == key {
                let value = value.trim().trim_matches(['\'', '"']);
                return if value.is_empty() { None } else { Some(value.to_string()) };
            }
        }
    }
    None
}

/// Where the agent's tools are meant to run: the profile's own setting (`own_terminal_backend`), else the hub's, the
/// gateway's home, which every agent of the install is cloned from (installer `setup_hub`, `hermes profile create
/// --clone-from default`). Hermes itself never takes the hub's: in a gateway serving several profiles, each turn's
/// terminal is the profile's own files over Hermes' defaults (`local`: tools/terminal_scope.py, since 2026-08-31), so
/// a profile that sets none (moved in by hand, made without --clone) ran its tools on this machine while the bridge
/// sent it to the sandbox's /workspace (Wellness, 11/11). `agents_admin::mount_uploads` writes the hub's into such a
/// profile at start.
pub fn terminal_backend(folder: &Path) -> Option<String> {
    let home = folder.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    own_terminal_backend(folder).or_else(|| own_terminal_backend(&home))
}

/// The backend a profile sets itself, as Hermes reads it for that profile alone: its config.yaml's `terminal.backend`,
/// else its .env's `TERMINAL_ENV`; None: Hermes' default (`local`, this machine).
pub fn own_terminal_backend(folder: &Path) -> Option<String> {
    if let Some(Value::Object(terminal)) = profile_config(folder).get("terminal") {
        if let Some(backend) = terminal.get("backend").filter(|b| crate::py::truthy(b)) {
            return Some(crate::py::py_str(backend));
        }
    }
    env_value(&folder.join(".env"), "TERMINAL_ENV")
}

/// The profile's `terminal.docker_volumes`, as strings (none when it is not a list).
pub fn docker_volumes(folder: &Path) -> Vec<String> {
    let data = profile_config(folder);
    let current = match data.get("terminal") {
        Some(Value::Object(terminal)) => terminal.get("docker_volumes").cloned(),
        _ => None,
    };
    match current {
        Some(Value::Array(items)) => items.iter().map(crate::py::py_str).collect(),
        _ => Vec::new(),
    }
}

/// A `docker_volumes` entry of a shared folder, as this bridge sets them (today's volumes or the host folders).
pub fn share_entry(config: &Config, entry: &str) -> bool {
    let root = shares_root(config).to_string_lossy().into_owned();
    let target = entry.split(':').nth(1).unwrap_or("");
    entry.starts_with(&format!("{root}/"))
        || entry.starts_with("bipagents-share-")
        || target == "/partage"
        || target.starts_with("/lecture/")
}

/// An isolated sandbox's own shared folder, always mounted (a reader coming or going never changes its profile); what
/// it reads is in its holder (`hold`).
pub fn own_share(agent: &str) -> String {
    format!("{}:/partage", volume_name(agent))
}

/// The shared folders' mounts of `agent`: its own at /partage when another agent reads it, and what it may read at
/// /lecture/<source>, read-only. `named`: the podman volumes, else the folders of this machine.
pub fn share_mounts(config: &Config, agent: &str, reads: &[(String, String)], named: bool) -> Vec<String> {
    let root = shares_root(config).to_string_lossy().into_owned();
    let mut volumes = Vec::new();
    if reads.iter().any(|(_, source)| source == agent) {
        // `z`: a label every container may read (SELinux, as on Fedora: without it the sandbox can't open the files);
        // a named volume is labelled by podman itself.
        volumes.push(if named {
            format!("{}:/partage", volume_name(agent))
        } else {
            format!("{root}/{agent}:/partage:z")
        });
    }
    let mut sorted: Vec<&(String, String)> = reads.iter().collect();
    sorted.sort();
    sorted.dedup();
    for (reader, source) in sorted {
        if reader == agent {
            volumes.push(if named {
                format!("{}:/lecture/{source}:ro", volume_name(source))
            } else {
                format!("{root}/{source}:/lecture/{source}:ro,z")
            });
        }
    }
    volumes
}

/// The agent's docker_volumes (an agent the bridge sets up, whose sandbox it doesn't isolate): the person's own
/// entries, then its shared folder (when another agent reads it) and what it may read.
pub fn volumes_for(config: &Config, agent: &str, reads: &[(String, String)], current: &[String]) -> Vec<String> {
    let mut volumes: Vec<String> = current.iter().filter(|v| !share_entry(config, v)).cloned().collect();
    volumes.extend(share_mounts(config, agent, reads, in_volumes(config) && !external(config, agent)));
    volumes
}

/// Python's `template.format(agent=name)` for an administrator's command.
pub fn format_agent(template: &str, agent: &str) -> String {
    template
        .replace("{{", "\u{0}")
        .replace("}}", "\u{1}")
        .replace("{agent}", agent)
        .replace('\u{0}', "{")
        .replace('\u{1}', "}")
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// `terminal.docker_volumes` of the profile set to `volumes`, written as Hermes' `config set` writes it, without
/// running Hermes (profile_files::set_terminal: a new agent changes every reader's mounts, one command each before).
async fn set_volumes(folder: &Path, volumes: &[String]) -> anyhow::Result<()> {
    crate::profile_files::set_terminal_soon(folder, "docker_volumes", json!(volumes)).await?;
    Ok(())
}

fn write_skill(folder: &Path, linked: bool, text: &str) -> std::io::Result<()> {
    if crate::profile_files::hands_off(folder) {
        return Ok(()); // the person's own Hermes (profile_files::hands_off)
    }
    let skill_dir = folder.join("skills").join("shared-data");
    if linked {
        std::fs::create_dir_all(&skill_dir)?;
        std::fs::write(skill_dir.join("SKILL.md"), text)?;
    } else {
        let _ = std::fs::remove_dir_all(&skill_dir);
    }
    Ok(())
}

/// One `sync` at a time.
static SYNC: std::sync::LazyLock<tokio::sync::Mutex<()>> = std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The mounts as the rules want them now (`load`), set up once for the agents concerned when they differ from what
/// they were last mounted for (rules.rs `applied_reads`). Returns the reads.
pub async fn sync(config: &Config, run: &Run) -> anyhow::Result<Vec<(String, String)>> {
    let _one = SYNC.lock().await;
    sync_held(config, run).await
}

/// [`sync`] with the configuration as it is once the lock is taken (agent_prepare.rs, after a burst of creations): a
/// sync begun earlier from an older snapshot never runs after it and drops the newest agents' mounts.
pub async fn sync_shared(shared: &SharedConfig, run: &Run) -> anyhow::Result<Vec<(String, String)>> {
    let _one = SYNC.lock().await;
    sync_held(&shared.get(), run).await
}

async fn sync_held(config: &Config, run: &Run) -> anyhow::Result<Vec<(String, String)>> {
    let wanted = load(config);
    let before = crate::rules::load(config).applied_reads.unwrap_or_else(|| wanted.clone());
    if before != wanted {
        mount(config, &before, &wanted, run).await?;
    }
    if crate::rules::load(config).applied_reads.as_ref() != Some(&wanted) {
        let applied = wanted.clone();
        crate::rules::change(config, |rules| rules.applied_reads = Some(applied))?;
    }
    Ok(wanted)
}

/// The mounts of every agent concerned (now or before) for the reads `wanted` (`before`: what they were mounted for).
async fn mount(config: &Config, before: &[(String, String)], wanted: &[(String, String)], run: &Run) -> anyhow::Result<()> {
    // every agent of this place, not only those of the reads before and after (1.2: the reads follow the rules, and
    // a sandbox set up at start, sandbox.rs, may carry the mounts of reads changed since): each set when it differs
    let concerned: BTreeSet<String> = config
        .agents
        .keys()
        .cloned()
        .chain(before.iter().chain(wanted.iter()).flat_map(|(a, b)| [a.clone(), b.clone()]))
        .collect();
    let sources: BTreeSet<&String> = wanted.iter().map(|(_, s)| s).collect();
    for source in sources {
        let share = shares_root(config).join(source);
        std::fs::create_dir_all(&share)?;
        crate::py::chmod(&share.to_string_lossy(), DIR_MODE)?;
    }
    // The volumes first: the sandboxes mount them by name.
    ensure_volumes(config, run, wanted).await;
    let mut changed_external: Vec<AgentConfig> = Vec::new();
    for name in &concerned {
        let agent = config.agent(Some(name));
        if let Some(agent) = agent.filter(|a| a.shares == "external") {
            if mounts(config, name, Some(before)) != mounts(config, name, Some(wanted)) {
                changed_external.push(agent.clone());
            }
            continue;
        }
        let Some(agent) = agent else { continue };
        let Some(folder) = profile_dir(config, agent).filter(|f| f.is_dir()) else { continue };
        let linked = wanted.iter().any(|(a, b)| a == name || b == name);
        // holders for the isolated sandboxes; a sandbox the bridge doesn't isolate (its desktop inside) as before
        let held = holders(config) && crate::sandbox::isolates(config, agent);
        if held && hold(config, name, &folder, wanted, run).await {
            refresh_soon(config, name);
        }
        if crate::sandbox::isolates(config, agent) {
            // Its volumes, beside the ones of its isolated sandbox; the file tools' skill. What it may no longer read
            // goes from the copies the tools made.
            let current = docker_volumes(&folder);
            let volumes = crate::sandbox::wanted_volumes(config, name, &current, wanted);
            if volumes != current {
                set_volumes(&folder, &volumes).await?;
            }
            write_skill(&folder, linked, crate::sandbox::skill())?;
            crate::sandbox::drop_stale_copies(config, name, wanted);
            continue;
        }
        let current = docker_volumes(&folder);
        let volumes = volumes_for(config, name, wanted, &current);
        let paired = before.iter().chain(wanted.iter()).any(|(a, b)| a == name || b == name);
        if (paired && !held) || volumes != current {
            set_volumes(&folder, &volumes).await?;
        }
        write_skill(&folder, linked, skill())?;
    }
    for agent in changed_external {
        // Its administrator's command (e.g. restart its container when it is idle): what it mounts changed.
        if let Some(command) = agent.shares_apply.as_deref().filter(|c| !c.is_empty()) {
            if let Err(exc) = run(args(&["sh", "-c", &format_agent(command, &agent.name)]), BTreeMap::new()).await {
                if !crate::agents_admin::is_os_error(&exc) {
                    tracing::warn!(agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200), "shares not applied");
                } else {
                    return Err(exc);
                }
            }
        }
    }
    tracing::info!(reads = wanted.len(), "agent shares set");
    Ok(())
}

/// At start: the shared folders' mounts of every managed agent the bridge sets up without isolating them (an install
/// that stepped back from isolation, a sandbox holding its desktop), where they differ from what the links want
/// (including agents that no longer read or share anything, so stale `/lecture/<source>` mounts are dropped).
pub async fn heal_mounts(config: &Config, run: &Run) {
    heal_mounts_with(config, run, true).await;
}

/// [`heal_mounts`], told whether the isolated sandboxes (`sandbox::isolate` via `agents_admin::mount_all_uploads`) all
/// succeeded; `applied_reads` is updated only when every agent's mounts were reconciled without error.
pub async fn heal_mounts_with(config: &Config, run: &Run, isolated_ok: bool) {
    let reads = load(config);
    let mut all_ok = isolated_ok;
    // the folders it mounts are there before any sandbox starts on them (`mount` makes them too)
    for source in reads.iter().map(|(_, s)| s).collect::<BTreeSet<_>>() {
        let share = shares_root(config).join(source);
        if std::fs::create_dir_all(&share).and_then(|_| crate::py::chmod(&share.to_string_lossy(), DIR_MODE)).is_err() {
            tracing::warn!(target: "bipbridge::sandbox", agent = %source, "shared folder not made");
            all_ok = false;
        }
    }
    for agent in config.agents.values() {
        let name = &agent.name;
        if agent.shares == "external" || crate::sandbox::isolates(config, agent) {
            continue;
        }
        let Some(folder) = profile_dir(config, agent).filter(|f| f.is_dir()) else { continue };
        if terminal_backend(&folder).as_deref() != Some("docker") {
            continue;
        }
        let linked = reads.iter().any(|(a, b)| a == name || b == name);
        // a sandbox the bridge doesn't isolate (isolation off, its desktop inside): what it reads is listed in its
        // profile, never a holder
        let _ = set_holder_arg(config, name, &folder, false);
        let current = docker_volumes(&folder);
        let volumes = volumes_for(config, name, &reads, &current);
        if volumes != current {
            match set_volumes(&folder, &volumes).await {
                Ok(()) => {
                    tracing::info!(target: "bipbridge::sandbox", agent = %name, mounts = %volumes.join(" "), "shared folders mounted again")
                }
                Err(exc) => {
                    all_ok = false;
                    tracing::warn!(target: "bipbridge::sandbox", agent = %name, error = %crate::agents_admin::tail(&exc.to_string(), 200), "shared folders not mounted")
                }
            }
        }
        if let Err(exc) = write_skill(&folder, linked, skill()) {
            tracing::warn!(agent = %name, error = %exc, "shared-data skill not written");
        }
    }
    // what the start mounts is for the reads now (here, and the isolated sandboxes from the same reads, sandbox.rs
    // `isolate_all`): `sync` compares with them from now on (1.2: an agent isolated a moment after the start, before
    // any sync, lost its mounts only then). An agent set up by hand is told first when what it mounts changed.
    let applied = crate::rules::load(config).applied_reads;
    if let Some(before) = applied.as_ref().filter(|before| **before != reads) {
        for agent in config.agents.values().filter(|a| a.shares == "external") {
            if mounts(config, &agent.name, Some(before)) == mounts(config, &agent.name, Some(&reads)) {
                continue;
            }
            if let Some(command) = agent.shares_apply.as_deref().filter(|c| !c.is_empty()) {
                if let Err(exc) = run(args(&["sh", "-c", &format_agent(command, &agent.name)]), BTreeMap::new()).await {
                    all_ok = false;
                    tracing::warn!(agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200), "shares not applied");
                }
            }
        }
    }
    if all_ok && applied.as_ref() != Some(&reads) {
        if let Err(exc) = crate::rules::change(config, |rules| rules.applied_reads = Some(reads.clone())) {
            tracing::warn!(error = %crate::agents_admin::tail(&exc.to_string(), 200), "the mounted reads not kept");
        }
    }
}

/// What an agent set up by hand mounts (`podman run -v …`): its shared folder when another agent reads it, and what
/// it may read, read-only (folders of this machine: the ones kept in step with the volumes, where there are);
/// `bipbridge shares-mounts --agent <name>` prints them.
pub fn mounts(config: &Config, agent: &str, reads: Option<&[(String, String)]>) -> Vec<String> {
    let mut volumes = match reads {
        Some(reads) => share_mounts(config, agent, reads, false),
        None => share_mounts(config, agent, &load(config), false),
    };
    // Its outbox: what it puts there, send_files_to_agent gives to another agent (agent_files.rs).
    if config.agent(Some(agent)).is_some_and(|a| a.shares == "external") {
        volumes.push(format!(
            "{}:{}:z",
            crate::agent_files::external_outbox(config, agent).display(),
            crate::sandbox::OUTBOX
        ));
    }
    volumes
}

/// At start: each agent's `shared-data` skill, where it has one, as this bridge writes it (an agent set up by hand
/// too, when the bridge was given its HERMES_HOME): its words may have changed with an update.
pub fn heal_skills(config: &Config) {
    for name in config.agents.keys() {
        let Ok(agent) = crate::agents_admin::editable(config, name) else { continue };
        let path =
            crate::agents_admin::profile_folder(config, &agent).join("skills").join("shared-data").join("SKILL.md");
        let Ok(current) = std::fs::read_to_string(&path) else { continue };
        let wanted = if crate::sandbox::isolates(config, &agent) { crate::sandbox::skill() } else { skill() };
        if current != wanted && std::fs::write(&path, wanted).is_err() {
            tracing::warn!(agent = %agent.name, "shared-data skill not updated");
        }
    }
}

/// A deleted agent (already out of the config): the others stop reading it, and its shared folder goes (its volume,
/// the folder kept in step with it, the backup of before the volume).
pub async fn forget(config: &Config, agent: &str, run: &Run) -> anyhow::Result<()> {
    // out of the rules' lists, and the others' mounts without it
    crate::rules::change(config, |rules| rules.forget_agent(agent))?;
    sync(config, run).await?;
    forget_holder(config, agent, run).await;
    if volume_folders(config).contains_key(agent) {
        if let Some(podman) = crate::sandbox::engine(config) {
            if let Err(exc) = run(args(&[&podman, "volume", "rm", "-f", &volume_name(agent)]), BTreeMap::new()).await {
                tracing::warn!(target: "bipbridge::sandbox", agent, error = %crate::agents_admin::tail(&exc.to_string(), 200), "shared folder's volume not removed");
            }
        }
        forget_volume(config, agent);
    }
    let root = shares_root(config);
    let _ = std::fs::remove_dir_all(root.join(agent));
    let _ = std::fs::remove_dir_all(PathBuf::from(config.data_dir()).join("authored-shares").join(hex::encode(agent)));
    if let Ok(entries) = std::fs::read_dir(&root) {
        let backup = format!("{agent}{BACKUP_SUFFIX}");
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&backup) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    Ok(())
}

// --- what an agent reads: its holder ------------------------------------------------------------------------------
//
// On an install that keeps the shared folders in volumes (podman), what an agent reads is not listed in its profile:
// a container per agent, never started, holds those volumes read-only (`bipagents-lecture-<place>-<agent>`), and the
// agent's sandbox mounts them with `--volumes-from` (a fixed argument of its profile, beside its own `/partage`). A
// new agent or a changed rule makes holders again (`podman create --replace`, ~0.1 s each), never another agent's
// profile (2/12 lab: every agent read every other through its own `docker_volumes`, so each creation rewrote every
// profile's config.yaml and .env, and Hermes rebuilt each of them, ~2 s each, one at a time: the new agents were
// served only after all of them). Who reads whom stays the rules' (`load`): a Health agent's folder is never in any
// holder. Hermes keeps one running container per profile and takes it again while its mounts don't change, so a
// holder made again also has its agent's sandbox container removed once the agent does nothing (`refresh_soon`):
// its next command starts a new one with the new mounts. A holder that can't be made never stops its agent: its
// profile goes without the argument (its own `/partage` only), said in the log, until it can be made.

/// The label of every holder of this place, and of the holders of one agent.
const HOLDER_ROLE: &str = "bipagents.role=lecture";
/// How long a holder seen there is taken as there (`holder_ready`, before each turn).
const HOLDER_FRESH: Duration = Duration::from_secs(30);
/// How often the holders are looked at (made again when missing, sandboxes waiting for a calm agent).
const HOLDERS_EVERY: Duration = Duration::from_secs(60);

/// This place's mark in its holders' names: two places of one account never share a holder.
fn place_tag(config: &Config) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(config.data_dir().as_bytes()))[..8].to_string()
}

/// The holder of what `agent` reads.
pub fn holder_name(config: &Config, agent: &str) -> String {
    format!("bipagents-lecture-{}-{agent}", place_tag(config))
}

/// The argument of `agent`'s sandbox that mounts its holder.
pub fn holder_arg(config: &Config, agent: &str) -> String {
    format!("--volumes-from={}", holder_name(config, agent))
}

/// A holder's argument, as this bridge writes them (any place's: an agent moved from another keeps none of its own).
pub fn is_holder_arg(arg: &str) -> bool {
    arg.starts_with("--volumes-from=bipagents-lecture-")
}

/// Whether this install mounts what its agents read from holders (it keeps the shared folders in podman volumes).
pub fn holders(config: &Config) -> bool {
    in_volumes(config)
}

/// What `agent` reads, as its holder mounts it (read-only), for the reads `reads`.
pub fn holder_mounts(agent: &str, reads: &[(String, String)]) -> Vec<String> {
    let sources: BTreeSet<&String> = reads.iter().filter(|(r, s)| r == agent && s != agent).map(|(_, s)| s).collect();
    sources.into_iter().map(|s| format!("{}:/lecture/{s}:ro", volume_name(s))).collect()
}

/// The mounts each holder was last made with (`<data>/sandbox.json`, `holders`).
pub fn holders_made(config: &Config) -> BTreeMap<String, Vec<String>> {
    let state = crate::sandbox::load_state(config);
    let Some(Value::Object(made)) = state.get("holders") else { return BTreeMap::new() };
    made.iter()
        .map(|(agent, mounts)| {
            let mounts = mounts.as_array().map(|m| m.iter().map(crate::py::py_str).collect()).unwrap_or_default();
            (agent.clone(), mounts)
        })
        .collect()
}

/// Holders seen there lately, with when.
static SEEN: std::sync::LazyLock<Mutex<std::collections::HashMap<String, std::time::Instant>>> =
    std::sync::LazyLock::new(Default::default);
/// Agents whose holder was made again, their sandbox container still to remove once they do nothing (kept in
/// `<data>/sandbox.json`, `holders_stale`, for a stop meanwhile).
static STALE: std::sync::LazyLock<Mutex<BTreeSet<String>>> = std::sync::LazyLock::new(Default::default);

fn keep_stale(config: &Config) {
    let stale: Vec<String> = STALE.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
    let _ = crate::sandbox::save_state(config, |state| {
        state.insert("holders_stale".into(), json!(stale));
    });
}

fn seen_now(name: &str) {
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), std::time::Instant::now());
}

/// `agent`'s holder made with `mounts` (made again when it was there: `--replace`), and kept in the state.
async fn make_holder(config: &Config, agent: &str, mounts: &[String], run: &Run) -> anyhow::Result<()> {
    let podman = crate::sandbox::engine(config).ok_or_else(|| anyhow::anyhow!("no podman here"))?;
    let name = holder_name(config, agent);
    let mut command = vec![podman, "create".into(), "--replace".into(), "--name".into(), name.clone()];
    for label in [HOLDER_ROLE.to_string(), format!("bipagents.place={}", place_tag(config)), format!("bipagents.agent={agent}")] {
        command.extend(["--label".to_string(), label]);
    }
    for mount in mounts {
        command.extend(["-v".to_string(), mount.clone()]);
    }
    // no image (one may not be there yet, a pull may be refused): an empty folder of the bridge's as its root, never
    // started
    let root = PathBuf::from(config.data_dir()).join("holder-root");
    std::fs::create_dir_all(&root)?;
    command.extend(["--rootfs".to_string(), root.to_string_lossy().into_owned(), "true".to_string()]);
    run(command, BTreeMap::new()).await?;
    seen_now(&name);
    let kept = json!(mounts);
    crate::sandbox::save_state(config, |state| {
        let made = state.entry("holders").or_insert_with(|| json!({}));
        if !made.is_object() {
            *made = json!({});
        }
        made[agent] = kept;
    })?;
    tracing::info!(target: "bipbridge::sandbox", agent, holder = %name, reads = mounts.len(), "what the agent reads: its holder made");
    Ok(())
}

/// Whether `agent`'s holder is there (seen within `HOLDER_FRESH`, else asked).
async fn present(config: &Config, agent: &str, run: &Run) -> bool {
    let name = holder_name(config, agent);
    let fresh = SEEN.lock().unwrap_or_else(|e| e.into_inner()).get(&name).is_some_and(|at| at.elapsed() < HOLDER_FRESH);
    if fresh {
        return true;
    }
    let Some(podman) = crate::sandbox::engine(config) else { return false };
    let there = run(args(&[&podman, "container", "exists", &name]), BTreeMap::new()).await.is_ok();
    if there {
        seen_now(&name);
    }
    there
}

/// `agent`'s holder as `reads` want it: made when missing or when its mounts differ. Whether what it holds changed
/// (its sandbox container then goes once the agent does nothing: `refresh_soon`).
pub async fn set_holder(config: &Config, agent: &str, reads: &[(String, String)], run: &Run) -> anyhow::Result<bool> {
    let wanted = holder_mounts(agent, reads);
    let made = holders_made(config).remove(agent);
    if made.as_ref() == Some(&wanted) && present(config, agent, run).await {
        return Ok(false);
    }
    let changed = made.as_ref().is_some_and(|m| *m != wanted);
    if changed {
        // its old sandbox marked to go first: a holder that can't be made, or a stop before it is, never leaves it
        // reading what was revoked (Hermes takes the same container again: review of shares-holder R1)
        refresh_soon(config, agent);
    }
    make_holder(config, agent, &wanted, run).await?;
    Ok(changed)
}

/// `agent`'s profile with its holder's argument (`on`) or without it, the person's own arguments kept. Whether it was
/// written.
pub fn set_holder_arg(config: &Config, agent: &str, folder: &Path, on: bool) -> anyhow::Result<bool> {
    let data = profile_config(folder);
    let current: Vec<String> = match data.get("terminal").and_then(|t| t.get("docker_extra_args")) {
        Some(Value::Array(items)) => items.iter().map(crate::py::py_str).collect(),
        _ => Vec::new(),
    };
    let mut wanted: Vec<String> = current.iter().filter(|a| !is_holder_arg(a)).cloned().collect();
    if on {
        wanted.push(holder_arg(config, agent));
    }
    if wanted == current {
        return Ok(false);
    }
    crate::profile_files::set_terminal(folder, "docker_extra_args", &json!(wanted))
}

/// `agent`'s holder made, then named in its profile; one that can't be made leaves the profile without it (its own
/// `/partage` only, never a sandbox that can't start). Whether what it reads changed.
pub async fn hold(config: &Config, agent: &str, folder: &Path, reads: &[(String, String)], run: &Run) -> bool {
    match set_holder(config, agent, reads, run).await {
        Ok(changed) => {
            if let Err(exc) = set_holder_arg(config, agent, folder, true) {
                tracing::warn!(target: "bipbridge::sandbox", agent, error = %exc, "holder not named in the profile");
            }
            changed
        }
        Err(exc) => {
            tracing::warn!(target: "bipbridge::sandbox", agent, error = %crate::agents_admin::tail(&format!("{exc:#}"), 200),
                "holder not made: the agent reads no other agent's folder for now, its own /partage only");
            let _ = set_holder_arg(config, agent, folder, false);
            // its sandbox may still mount the old holder's reads: it goes once the agent does nothing (review R1);
            // the minute's round makes the holder again (`heal_holders`)
            refresh_soon(config, agent);
            false
        }
    }
}

/// Before a turn of `agent`: its holder there when its profile names it (made again as the rules want it now, never
/// from what was kept: a podman reset, a move), and its old sandbox gone when a change of what it reads waits for a
/// calm moment (review R1: a revoked read never stays until the minute's round). Never fails the turn: a holder that
/// can't be made leaves the profile without it, logged.
pub async fn holder_ready(config: &Config, agent: &AgentConfig) {
    if !holders(config) || agent.shares == "external" {
        return;
    }
    let run = crate::agents_admin::default_run();
    if let Some(folder) = profile_dir(config, agent).filter(|f| f.is_dir()) {
        let named = match profile_config(&folder).get("terminal").and_then(|t| t.get("docker_extra_args")) {
            Some(Value::Array(items)) => items.iter().any(|a| a.as_str().is_some_and(is_holder_arg)),
            _ => false,
        };
        if named && !present(config, &agent.name, &run).await {
            hold(config, &agent.name, &folder, &load(config), &run).await;
        }
    }
    if STALE.lock().unwrap_or_else(|e| e.into_inner()).contains(&agent.name) {
        refresh_one(config, agent, &run).await;
    }
}

/// `agent`'s sandbox container to remove once it does nothing (its holder was made again).
pub fn refresh_soon(config: &Config, agent: &str) {
    STALE.lock().unwrap_or_else(|e| e.into_inner()).insert(agent.to_string());
    keep_stale(config);
}

/// The sandbox containers of the agents whose holder changed, removed when each does nothing (never during a turn:
/// agent_restart.rs `agent_calm`); the others stay for the next round. Hermes starts a new one at the next command.
async fn refresh_calm(config: &Config, run: &Run) {
    let waiting: Vec<String> = STALE.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
    for name in waiting {
        match config.agent(Some(&name)).cloned() {
            Some(agent) => {
                refresh_one(config, &agent, run).await;
            }
            None => {
                STALE.lock().unwrap_or_else(|e| e.into_inner()).remove(&name);
                keep_stale(config);
            }
        }
    }
}

/// `agent`'s sandbox containers removed if it does nothing now (never during a turn); whether they went.
async fn refresh_one(config: &Config, agent: &AgentConfig, run: &Run) -> bool {
    let Some(podman) = crate::sandbox::engine(config) else { return false };
    let name = agent.name.clone();
    {
        if crate::agent_restart::agent_calm(config, agent).await != Some(true) {
            return false;
        }
        let listed = run(
            args(&[&podman, "ps", "-a", "-q", "--filter", "label=hermes-agent=1", "--filter", &format!("label=hermes-profile={name}")]),
            BTreeMap::new(),
        )
        .await;
        // podman not answering (a stale lock): never read as « no container », the mark stays for the next try
        // (review of shares-holder R4)
        let Ok(listed) = listed else { return false };
        let ids: Vec<&str> = listed.split_whitespace().collect();
        if !ids.is_empty() {
            let mut command = args(&[&podman, "rm", "-f"]);
            command.extend(ids.iter().map(|s| s.to_string()));
            if let Err(exc) = run(command, BTreeMap::new()).await {
                tracing::warn!(target: "bipbridge::sandbox", agent = %name, error = %crate::agents_admin::tail(&exc.to_string(), 200), "sandbox not made again for its new reads");
                return false;
            }
            tracing::info!(target: "bipbridge::sandbox", agent = %name, containers = ids.len(), "sandbox made again at its next command: what it reads changed");
        }
        STALE.lock().unwrap_or_else(|e| e.into_inner()).remove(&name);
        keep_stale(config);
    }
    true
}

/// Every minute: the holders this place's profiles name made again when missing (a podman reset), and the sandboxes
/// waiting for a calm agent (`refresh_calm`).
pub async fn holders_forever(shared: SharedConfig, run: Run) {
    // the sandboxes still waiting when the bridge stopped
    if let Some(Value::Array(kept)) = crate::sandbox::load_state(&shared.get()).get("holders_stale") {
        STALE.lock().unwrap_or_else(|e| e.into_inner()).extend(kept.iter().filter_map(Value::as_str).map(str::to_string));
    }
    loop {
        tokio::time::sleep(HOLDERS_EVERY).await;
        let config = shared.get();
        if !holders(&config) {
            continue;
        }
        heal_holders(&config, &run).await;
        refresh_calm(&config, &run).await;
    }
}

/// Each isolated sandbox's holder as the rules want it (one `podman ps` for all): made again when missing (a podman
/// reset) or different, and named again in a profile a failure had left without it (review R1: compared with the
/// rules, never with what was kept); the holders of agents gone removed.
pub async fn heal_holders(config: &Config, run: &Run) {
    let Some(podman) = crate::sandbox::engine(config) else { return };
    let label = format!("label=bipagents.place={}", place_tag(config));
    let Ok(listed) = run(args(&[&podman, "ps", "-a", "--filter", &label, "--format", "{{.Names}}"]), BTreeMap::new()).await
    else {
        return;
    };
    let there: BTreeSet<&str> = listed.split_whitespace().collect();
    // the holders of agents gone (a spare thrown away, an agent deleted while podman was away), removed
    let prefix = holder_name(config, "");
    let pooled = crate::agent_pool::pooled(config);
    for name in &there {
        let Some(agent) = name.strip_prefix(prefix.as_str()) else { continue };
        if !config.agents.contains_key(agent) && !pooled.contains(agent) && !crate::agent_pool::is_held(agent) {
            forget_holder(config, agent, run).await;
        }
    }
    for name in &there {
        seen_now(name);
    }
    let reads = load(config);
    for agent in config.agents.values().filter(|a| a.shares != "external" && crate::sandbox::isolates(config, a)) {
        let Some(folder) = profile_dir(config, agent).filter(|f| f.is_dir()) else { continue };
        if !there.contains(holder_name(config, &agent.name).as_str()) {
            // gone: never taken as there from an earlier look
            SEEN.lock().unwrap_or_else(|e| e.into_inner()).remove(&holder_name(config, &agent.name));
        }
        hold(config, &agent.name, &folder, &reads, run).await;
    }
}

/// A deleted agent's holder removed, and its record.
pub async fn forget_holder(config: &Config, agent: &str, run: &Run) {
    if let Some(podman) = crate::sandbox::engine(config) {
        let name = holder_name(config, agent);
        let _ = run(args(&[&podman, "rm", "-f", &name]), BTreeMap::new()).await;
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).remove(&name);
    }
    STALE.lock().unwrap_or_else(|e| e.into_inner()).remove(agent);
    keep_stale(config);
    let _ = crate::sandbox::save_state(config, |state| {
        if let Some(Value::Object(made)) = state.get_mut("holders") {
            made.remove(agent);
        }
    });
}

// --- the volumes ---------------------------------------------------------------------------------------------------

fn remember_volume(config: &Config, agent: &str, folder: &Path) -> std::io::Result<()> {
    crate::sandbox::save_state(config, |state| {
        let shares = state.entry("shares").or_insert_with(|| json!({}));
        if !shares.is_object() {
            *shares = json!({});
        }
        let folder = folder.to_string_lossy();
        // the last round's time stays with the same folder (a volume made again starts afresh)
        let kept = shares.get(agent).filter(|e| e.get("folder").and_then(Value::as_str) == Some(&*folder));
        let mirrored = kept.and_then(|e| e.get("mirrored")).cloned();
        shares[agent] = json!({"folder": folder});
        if let Some(at) = mirrored {
            shares[agent]["mirrored"] = at;
        }
    })
}

/// When `agent`'s volume and folder were last put in step (`follow`'s `since`), kept in `<data>/sandbox.json`; the
/// time this bridge kept in memory when it is later (`sandbox.json` could not be written: a round's time lost lets
/// the next one carry that round's own copies back over the agent's newer edits, review 08/12).
fn mirrored_at(config: &Config, agent: &str, folder: &Path) -> Option<i64> {
    let state = crate::sandbox::load_state(config);
    let saved = state.get("shares").and_then(|s| s.get(agent)?.get("mirrored")?.as_i64());
    let key = (config.data_dir(), folder.to_path_buf());
    let held = ROUNDS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|r| r.get(&key).copied());
    saved.max(held)
}

/// The last round's time of each kept folder, (data dir, volume folder) → time, as `sandbox.json` should hold it.
static ROUNDS: Mutex<Option<HashMap<(String, PathBuf), i64>>> = Mutex::new(None);

/// `follow` for a source of this place, its time kept for the next round: also when the copy into the folder failed
/// after the carry was done (review 08/12).
fn follow_source(
    config: &Config,
    source: &str,
    folder: &Path,
    host: &Path,
    podman: Option<&str>,
) -> std::io::Result<()> {
    let (at, done) = follow(folder, host, mirrored_at(config, source, folder), podman);
    if let Some(at) = at {
        let mut rounds = ROUNDS.lock().unwrap_or_else(|e| e.into_inner());
        rounds.get_or_insert_with(HashMap::new).insert((config.data_dir(), folder.to_path_buf()), at);
        drop(rounds);
        crate::sandbox::save_state(config, |state| {
            if let Some(entry) = state.get_mut("shares").and_then(|s| s.get_mut(source)).filter(|e| e.is_object()) {
                entry["mirrored"] = json!(at);
            }
        })?;
    }
    done
}

fn forget_volume(config: &Config, agent: &str) {
    let _ = crate::sandbox::save_state(config, |state| {
        if let Some(Value::Object(shares)) = state.get_mut("shares") {
            shares.remove(agent);
        }
    });
}

/// The volume of each source of `reads`, made and settled (`settle`). Returns what was done, for the command line.
pub async fn ensure_volumes(config: &Config, run: &Run, reads: &[(String, String)]) -> Vec<String> {
    let Some(podman) = crate::sandbox::engine(config) else { return Vec::new() };
    let sources: BTreeSet<String> =
        reads.iter().map(|(_, s)| s.clone()).filter(|s| config.agent(Some(s)).is_some()).collect();
    let mut said = Vec::new();
    for source in sources {
        let volume = volume_name(&source);
        let folder = match crate::sandbox::mountpoint(run, &podman, &volume).await {
            Ok(folder) => folder,
            Err(exc) => {
                let why = crate::agents_admin::tail(&exc.to_string(), 200);
                tracing::warn!(target: "bipbridge::sandbox", agent = %source, volume = %volume, error = %why, "shared folder's volume not made");
                said.push(format!("{source}'s shared folder: no volume ({why})"));
                continue;
            }
        };
        let (c, s, p) = (config.clone(), source.clone(), podman.clone());
        match tokio::task::spawn_blocking(move || settle(&c, &s, &folder, Some(&p))).await {
            Ok(Ok(line)) => said.push(line),
            Ok(Err(exc)) => {
                tracing::warn!(target: "bipbridge::sandbox", agent = %source, volume = %volume, error = %exc, "shared folder's volume not filled");
                said.push(format!("{source}'s shared folder: {volume} not filled ({exc})"));
            }
            Err(exc) => said.push(format!("{source}'s shared folder: {exc}")),
        }
    }
    said
}

fn is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut d| d.next().is_none()).unwrap_or(true)
}

/// `<root>/<agent>.before-volume`, or with the time after it when one is already there.
fn backup_path(root: &Path, agent: &str) -> PathBuf {
    let plain = root.join(format!("{agent}{BACKUP_SUFFIX}"));
    if plain.symlink_metadata().is_err() {
        return plain;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    root.join(format!("{agent}{BACKUP_SUFFIX}-{now}"))
}

/// The source's volume (at `folder`) put in step with its folder of this machine, and remembered. Which one holds
/// the truth: the folder for an agent set up by hand (it writes there); the volume once remembered at this place,
/// unless it is empty while the folder is not (a volume made again: a move, a restore, `podman volume rm`); else the
/// folder, the first time: its content is copied into the volume and the folder kept as a backup.
pub fn settle(config: &Config, source: &str, folder: &Path, podman: Option<&str>) -> std::io::Result<String> {
    let root = shares_root(config);
    let host = root.join(source);
    let volume = volume_name(source);
    // Best effort: podman gives a volume to the sandbox's user the first time a sandbox mounts it.
    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(DIR_MODE));
    let known = volume_folders(config).remove(source);
    let said = if external(config, source) {
        let (copied, removed) = mirror(&host, folder, podman)?;
        format!("{source}'s shared folder: {} copied into {volume} ({copied} new, {removed} gone)", host.display())
    } else if known.as_deref() == Some(folder) && !(is_empty(folder) && !is_empty(&host)) {
        follow_source(config, source, folder, &host, podman)?;
        format!("{source}'s shared folder: in {volume}, kept in step with {}", host.display())
    } else if known.is_some() && !is_empty(&host) {
        // The folder is the one this bridge kept in step: the volume was made again.
        let (copied, _) = mirror(&host, folder, podman)?;
        crate::authored_files::after_share_refill(config, source, folder);
        tracing::info!(target: "bipbridge::sandbox", agent = %source, volume = %volume, files = copied, "shared folder's volume made again: filled from the folder kept in step with it");
        format!("{source}'s shared folder: {volume} made again, {copied} file(s) copied back into it")
    } else if !is_empty(&host) {
        let (copied, _) = mirror(&host, folder, podman)?;
        let backup = backup_path(&root, source);
        let kept = match std::fs::rename(&host, &backup) {
            Ok(()) => backup,
            Err(exc) => {
                tracing::warn!(target: "bipbridge::sandbox", agent = %source, error = %exc, "the shared folder could not be renamed: it stays where it is");
                host.clone()
            }
        };
        mirror(folder, &host, podman)?;
        tracing::info!(
            target: "bipbridge::sandbox",
            agent = %source,
            volume = %volume,
            files = copied,
            backup = %kept.display(),
            "shared folder moved into its podman volume, mounted at /partage and /lecture/<agent> again; the old folder is kept as a backup"
        );
        format!(
            "{source}'s shared folder: {copied} file(s) copied into {volume}; the old folder kept as a backup at {}",
            kept.display()
        )
    } else {
        mirror(folder, &host, podman)?;
        format!("{source}'s shared folder: in {volume}")
    };
    remember_volume(config, source, folder)?;
    Ok(said)
}

/// Every volume and its folder put in step (blocking): the folder follows the volume, or the volume the folder of an
/// agent set up by hand. Where the install no longer keeps them in volumes, nothing.
pub fn mirror_all(config: &Config) {
    static WARNED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    if !in_volumes(config) {
        return;
    }
    let podman = crate::sandbox::engine(config);
    for (source, folder) in volume_folders(config) {
        if config.agent(Some(&source)).is_none() || !folder.is_dir() {
            continue;
        }
        let host = shares_root(config).join(&source);
        let result = if external(config, &source) {
            mirror(&host, &folder, podman.as_deref()).map(|_| ())
        } else {
            follow_source(config, &source, &folder, &host, podman.as_deref())
        };
        let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
        let warned = warned.get_or_insert_with(HashSet::new);
        match result {
            Ok(_) => {
                warned.remove(&source);
            }
            Err(exc) => {
                if warned.insert(source.clone()) {
                    tracing::warn!(target: "bipbridge::sandbox", agent = %source, error = %exc, "shared folder and its volume not in step (backups miss the latest changes)");
                }
            }
        }
    }
}

/// The folder of this machine made the same as the volume (`host` follows `volume`), after the files a program of
/// this machine wrote there since the last round (`since`, kept by the caller) were carried into the volume: a nightly
/// export set up before the volumes (2026-10-23) still writes there, and each minute's mirror put the volume's older
/// files back over it, in silence (Alex 07/12: Vie read Wellness's data of 23/10). Whether a file came from outside is
/// told by its ctime, which only the system sets: the mirror's own copies are all older than the round that made
/// them. `since` None (the first round known): nothing carried. When the carry fails, the folder is left as it is
/// (Err): never a write of this machine thrown away. Returns the round's time, the next `since`, once the carry is
/// done, even when the copy into the folder then fails half-way: the copies it made are the volume's, never to be
/// carried back over a newer edit of the agent (review 08/12); None when the carry failed (it is done again from the
/// same `since`); and how the round went.
pub fn follow(
    volume: &Path,
    host: &Path,
    since: Option<i64>,
    podman: Option<&str>,
) -> (Option<i64>, std::io::Result<()>) {
    let _held = MIRRORING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(since) = since {
        let carried = match (carry_tree(host, volume, since), podman) {
            (Err(exc), Some(podman)) if exc.kind() == std::io::ErrorKind::PermissionDenied => {
                carry_as_root(podman, host, volume, since)
            }
            (other, _) => other,
        };
        let carried = match carried {
            Ok(carried) => carried,
            Err(exc) => return (None, Err(exc)),
        };
        if carried > 0 {
            tracing::info!(target: "bipbridge::sandbox", folder = %host.display(), files = carried, "files written on this machine into a shared folder: carried into its volume");
        }
    }
    let done = match (sync_tree(volume, host), podman) {
        (Err(exc), Some(podman)) if exc.kind() == std::io::ErrorKind::PermissionDenied => {
            mirror_as_root(podman, volume, host).map(|_| ())
        }
        (other, _) => other.map(|_| ()),
    };
    // after the copy: what it wrote is older than the round
    (Some(now_secs()), done)
}

/// `carry_tree` run as the sandboxes' « root » (files of a sandbox's user in the volume).
fn carry_as_root(podman: &str, host: &Path, volume: &Path, since: i64) -> std::io::Result<usize> {
    let since = since.to_string();
    let args = [OsStr::new("carry"), host.as_os_str(), volume.as_os_str(), OsStr::new(&since)];
    let out = beneath::as_root(podman, &args)?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0));
    }
    Err(std::io::Error::other(crate::agents_admin::tail(String::from_utf8_lossy(&out.stderr).trim(), 200)))
}

/// The files of `host` whose ctime is after `since` copied into `volume` where they differ (size or time), with the
/// folders on the way that are new as well; nothing removed, links never followed (as `sync_tree`). A name the
/// volume holds as another kind stays the volume's. Returns how many files were copied.
pub fn carry_tree(host: &Path, volume: &Path, since: i64) -> std::io::Result<usize> {
    let from = match beneath::Dir::open(host) {
        Ok(from) => from,
        Err(exc) if exc.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(exc) => return Err(exc),
    };
    let to = beneath::Dir::open_or_make(volume)?;
    let mut copied = 0;
    carry_dir(&from, &to, since, &mut copied, 0)?;
    Ok(copied)
}

fn carry_dir(
    src: &beneath::Dir,
    dst: &beneath::Dir,
    since: i64,
    copied: &mut usize,
    depth: usize,
) -> std::io::Result<()> {
    use beneath::Kind;
    if depth > 32 {
        return Ok(());
    }
    for (name, meta) in src.entries()? {
        if temporary(&name) {
            continue;
        }
        let there = dst.stat(&name).ok();
        match meta.kind {
            Kind::Dir => {
                let to = match there.map(|t| t.kind) {
                    Some(Kind::Dir) => unless_swapped(dst.sub_one(&name))?,
                    // new on this machine (a folder the agent removed is older than the round: it stays removed)
                    None if meta.ctime > since => {
                        dst.mkdir(&name, DIR_MODE)?;
                        unless_swapped(dst.sub_one(&name))?
                    }
                    _ => None,
                };
                let (Some(to), Some(from)) = (to, unless_swapped(src.sub_one(&name))?) else { continue };
                carry_dir(&from, &to, since, copied, depth + 1)?;
            }
            Kind::File if meta.ctime > since => {
                let same = there.is_some_and(|t| {
                    let same_time = (t.mtime, t.mtime_nsec) == (meta.mtime, meta.mtime_nsec);
                    t.kind != Kind::File || (t.size == meta.size && same_time)
                });
                if same {
                    continue;
                }
                let Some(mut input) = unless_swapped(src.open_file(Path::new(&name)))? else { continue };
                dst.write_file(&name, FILE_MODE, Some(meta.modified()), |out| {
                    std::io::copy(&mut input, out).map(|_| ())
                })?;
                *copied += 1;
            }
            _ => {}
        }
    }
    Ok(())
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// One source's volume and folder put in step now (after a write of the file tools).
pub fn mirror_one(config: &Config, source: &str) {
    if !in_volumes(config) {
        return;
    }
    let Some(folder) = volume_folders(config).remove(source).filter(|f| f.is_dir()) else { return };
    let host = shares_root(config).join(source);
    let podman = crate::sandbox::engine(config);
    let result = if external(config, source) {
        mirror(&host, &folder, podman.as_deref()).map(|_| ())
    } else {
        follow_source(config, source, &folder, &host, podman.as_deref())
    };
    if let Err(exc) = result {
        tracing::warn!(target: "bipbridge::sandbox", agent = %source, error = %exc, "shared folder and its volume not in step");
    }
}

/// Every minute, the volumes and their folders put in step (`mirror_all`).
pub async fn mirror_forever(config: SharedConfig) {
    loop {
        tokio::time::sleep(MIRROR_EVERY).await;
        let current = config.get();
        let _ = tokio::task::spawn_blocking(move || mirror_all(&current)).await;
    }
}

/// Isolation turned off (`[sandbox] isolate = "off"`, or no podman any more): each volume's content back in its
/// folder of this machine (when its folder is still there), which the sandboxes mount again (`heal_mounts`); the
/// volumes stay. Blocking.
pub fn revert_volumes(config: &Config) {
    if in_volumes(config) {
        return;
    }
    let folders = volume_folders(config);
    for (source, folder) in folders {
        if folder.is_dir() && !external(config, &source) {
            let host = shares_root(config).join(&source);
            let podman = crate::browsers::pyx::which("podman");
            match mirror(&folder, &host, podman.as_deref()) {
                Ok(_) => {
                    tracing::info!(target: "bipbridge::sandbox", agent = %source, folder = %host.display(), "sandboxes not isolated any more: the shared folder is back on this machine's folder (its volume kept)")
                }
                Err(exc) => {
                    tracing::warn!(target: "bipbridge::sandbox", agent = %source, error = %exc, "the shared folder's volume could not be copied back")
                }
            }
        }
        forget_volume(config, &source);
    }
}

// --- copying a folder ----------------------------------------------------------------------------------------------

fn temporary(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with(".bip-") && name.ends_with(".part")
}

static MIRRORING: Mutex<()> = Mutex::new(());

/// `dst` made the same as `src` (`sync_tree`); when this account may not change some of it (files a sandbox's user
/// made), the same done as the sandboxes' « root » (`podman unshare`, by this binary: beneath.rs `as_root`).
pub fn mirror(src: &Path, dst: &Path, podman: Option<&str>) -> std::io::Result<(usize, usize)> {
    let _held = MIRRORING.lock().unwrap_or_else(|e| e.into_inner());
    match (sync_tree(src, dst), podman) {
        (Err(exc), Some(podman)) if exc.kind() == std::io::ErrorKind::PermissionDenied => {
            tracing::debug!(target: "bipbridge::sandbox", from = %src.display(), to = %dst.display(), "shared folder copied as the sandboxes' root (files of a sandbox's user)");
            mirror_as_root(podman, src, dst)
        }
        (other, _) => other,
    }
}

/// `sync_tree` run as the sandboxes' « root »: the same walk through folder descriptors, never a shell on paths (a
/// `cp -R`/`chmod -R` there would follow a folder the sandbox swaps for a link meanwhile).
fn mirror_as_root(podman: &str, src: &Path, dst: &Path) -> std::io::Result<(usize, usize)> {
    let out = beneath::as_root(podman, &[OsStr::new("mirror"), src.as_os_str(), dst.as_os_str()])?;
    if out.status.success() {
        let text = String::from_utf8_lossy(&out.stdout);
        let mut counts = text.split_whitespace().map(|n| n.parse::<usize>().unwrap_or(0));
        return Ok((counts.next().unwrap_or(0), counts.next().unwrap_or(0)));
    }
    let error = String::from_utf8_lossy(&out.stderr);
    Err(std::io::Error::other(crate::agents_admin::tail(error.trim(), 200)))
}

/// `dst` made the same as `src` (a missing `src` is an empty one): its folders and regular files copied where their
/// size or time differ, what is not in `src` removed; links, pipes and devices never copied. Folders open to all
/// (DIR_MODE), files readable and writable by all (FILE_MODE): see DIR_MODE. Returns (copied, removed).
///
/// Either side may be a volume a sandbox writes in (the source's /partage): both are walked through folder
/// descriptors (beneath.rs), one name at a time, never through a link, the copies written under a temporary name and
/// renamed in their folder's descriptor (security audit 2026-10-27, H1). A name the sandbox swaps or removes meanwhile
/// is skipped.
pub fn sync_tree(src: &Path, dst: &Path) -> std::io::Result<(usize, usize)> {
    let to = beneath::Dir::open_or_make(dst)?;
    open_dir(&to);
    let from = match beneath::Dir::open(src) {
        Ok(from) => Some(from),
        Err(exc) if exc.kind() == std::io::ErrorKind::NotFound => None,
        Err(exc) => return Err(exc),
    };
    let mut counts = (0, 0);
    sync_dir(from.as_ref(), &to, &mut counts, 0)?;
    Ok(counts)
}

/// A folder open to all (one this account may not change, a sandbox's user's, stays as it is: writing in it then
/// fails, and `mirror` does it as the sandboxes' « root »).
fn open_dir(dir: &beneath::Dir) {
    if dir.stat_self().is_ok_and(|st| st.mode != DIR_MODE) {
        let _ = dir.chmod(DIR_MODE);
    }
}

/// A name swapped for a link, or gone, since its folder was read: None (skipped); any other error stays.
fn unless_swapped<T>(result: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(exc) if exc.kind() == std::io::ErrorKind::NotFound || beneath::refused(&exc) => Ok(None),
        Err(exc) => Err(exc),
    }
}

fn sync_dir(
    src: Option<&beneath::Dir>,
    dst: &beneath::Dir,
    counts: &mut (usize, usize),
    depth: usize,
) -> std::io::Result<()> {
    use beneath::Kind;
    let mut kept: HashSet<OsString> = HashSet::new();
    if let Some(src) = src.filter(|_| depth <= 32) {
        for (name, meta) in src.entries()? {
            if temporary(&name) {
                continue;
            }
            let there = dst.stat(&name).ok();
            match meta.kind {
                Kind::Dir => {
                    let Some(from) = unless_swapped(src.sub_one(&name))? else { continue };
                    if there.is_some_and(|t| t.kind != Kind::Dir) {
                        dst.remove(&name)?;
                    }
                    let to = match dst.sub_one(&name) {
                        Err(exc) if exc.kind() == std::io::ErrorKind::NotFound => {
                            dst.mkdir(&name, DIR_MODE)?;
                            dst.sub_one(&name)?
                        }
                        other => other?,
                    };
                    open_dir(&to);
                    sync_dir(Some(&from), &to, counts, depth + 1)?;
                }
                Kind::File => {
                    let same = there.is_some_and(|t| {
                        t.kind == Kind::File
                            && t.size == meta.size
                            && (t.mtime, t.mtime_nsec) == (meta.mtime, meta.mtime_nsec)
                    });
                    if !same {
                        let Some(mut input) = unless_swapped(src.open_file(Path::new(&name)))? else { continue };
                        if there.is_some_and(|t| t.kind == Kind::Dir) {
                            dst.remove(&name)?;
                        }
                        dst.write_file(&name, FILE_MODE, Some(meta.modified()), |out| {
                            std::io::copy(&mut input, out).map(|_| ())
                        })?;
                        counts.0 += 1;
                    }
                }
                _ => continue,
            }
            kept.insert(name);
        }
    }
    for name in dst.entries()?.into_keys() {
        if kept.contains(&name) || temporary(&name) {
            continue;
        }
        dst.remove(&name)?;
        counts.1 += 1;
    }
    Ok(())
}

/// The modes a file the tools write in a shared folder gets (see DIR_MODE).
pub fn open_modes() -> (u32, u32) {
    (DIR_MODE, FILE_MODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_folder_follows_another() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("volume"), dir.path().join("host"));
        std::fs::create_dir_all(src.join("resume")).unwrap();
        std::fs::write(src.join("resume/semaine.md"), "7 h").unwrap();
        std::fs::write(src.join("graphe.png"), "PNG").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", src.join("hosts")).unwrap();
        std::fs::write(src.join(".bip-x.part"), "half").unwrap();
        std::fs::create_dir_all(dst.join("old")).unwrap();
        std::fs::write(dst.join("old/gone.md"), "x").unwrap();
        std::fs::write(dst.join("graphe.png"), "older and longer").unwrap();
        assert_eq!(sync_tree(&src, &dst).unwrap(), (2, 1));
        assert_eq!(std::fs::read_to_string(dst.join("resume/semaine.md")).unwrap(), "7 h");
        assert_eq!(std::fs::read_to_string(dst.join("graphe.png")).unwrap(), "PNG");
        assert!(!dst.join("hosts").exists() && dst.join("hosts").symlink_metadata().is_err());
        assert!(!dst.join("old").exists() && !dst.join(".bip-x.part").exists());
        assert_eq!((mode(&dst), mode(&dst.join("resume")), mode(&dst.join("graphe.png"))), (0o777, 0o777, 0o666));
        // Nothing changed: nothing copied.
        assert_eq!(sync_tree(&src, &dst).unwrap(), (0, 0));
        // A missing source is an empty one.
        assert_eq!(sync_tree(&dir.path().join("none"), &dst).unwrap(), (0, 2));
        assert!(is_empty(&dst));
    }

    /// The volume (the sandbox writes in it) mirrored while a thread swaps one of its folders for a link to « home »
    /// and back, in one step each, and with a link planted where the copy goes: nothing of home is copied into the
    /// folder kept in step, nothing written, chmodded or removed in home (security audit 2026-10-27, H1).
    #[test]
    fn a_mirror_never_follows_a_swapped_folder() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let (volume, host, home) = (dir.path().join("volume"), dir.path().join("host"), dir.path().join("home"));
        std::fs::create_dir_all(volume.join("d")).unwrap();
        std::fs::write(volume.join("d/notes.md"), "share").unwrap();
        std::fs::create_dir_all(home.join("keep")).unwrap();
        std::fs::write(home.join("notes.md"), "home secret").unwrap();
        std::fs::set_permissions(home.join("notes.md"), std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&home, volume.join("d.link")).unwrap();
        let untouched = |home: &Path| {
            let mut names: Vec<_> = std::fs::read_dir(home).unwrap().flatten().map(|e| e.file_name()).collect();
            names.sort();
            assert_eq!(names, [OsString::from("keep"), "notes.md".into()]);
            assert_eq!(std::fs::read_to_string(home.join("notes.md")).unwrap(), "home secret");
            assert_eq!((mode(home), mode(&home.join("notes.md")), mode(&home.join("keep"))), (0o700, 0o600, 0o755));
        };
        std::fs::set_permissions(home.join("keep"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let swapper = {
            let (volume, stop) = (volume.clone(), stop.clone());
            std::thread::spawn(move || {
                for n in 0u32.. {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    beneath::exchange(&volume.join("d"), &volume.join("d.link")).unwrap();
                    std::thread::yield_now();
                    beneath::exchange(&volume.join("d"), &volume.join("d.link")).unwrap();
                    if n % 16 == 0 {
                        // left alone at times: on a quick disk no copy ever got through (22/12)
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
            })
        };
        let mut copied = 0;
        for _ in 0..400 {
            let _ = std::fs::remove_dir_all(&host);
            if sync_tree(&volume, &host).is_ok() && host.join("d/notes.md").exists() {
                copied += 1;
                assert_eq!(std::fs::read_to_string(host.join("d/notes.md")).unwrap(), "share");
            }
        }
        stop.store(true, Ordering::Relaxed);
        swapper.join().unwrap();
        assert!(copied > 0, "the mirror never got through");
        untouched(&home);
        // a link planted in the folder kept in step (where the copy is written)
        std::fs::remove_dir_all(&host).unwrap();
        std::fs::create_dir_all(&host).unwrap();
        std::os::unix::fs::symlink(&home, host.join("d")).unwrap();
        std::fs::remove_file(volume.join("d.link")).unwrap();
        sync_tree(&volume, &host).unwrap();
        assert!(host.join("d").symlink_metadata().unwrap().is_dir(), "the link replaced by a folder");
        untouched(&home);
    }

    /// A program of this machine still writing the folder kept in step (Wellness's nightly export, made before the
    /// volumes of 2026-10-23): its files go into the volume, never replaced by the volume's older ones each minute
    /// (Alex 07/12: Vie's copy of Wellness's data stuck at 23/10). What the agent removed from its volume stays gone.
    #[test]
    fn a_write_of_this_machine_into_the_kept_folder_reaches_the_volume() {
        let dir = tempfile::tempdir().unwrap();
        let (volume, host) = (dir.path().join("volume"), dir.path().join("host"));
        std::fs::create_dir_all(volume.join("export")).unwrap();
        std::fs::write(volume.join("export/sommeil.db"), "23/10").unwrap();
        std::fs::write(volume.join("note.md"), "agent").unwrap();
        // the first round: nothing known of earlier ones, the folder follows the volume
        let (since, done) = follow(&volume, &host, None, None);
        let since = done.and(since.ok_or(std::io::Error::other("no round"))).unwrap();
        assert_eq!(std::fs::read_to_string(host.join("export/sommeil.db")).unwrap(), "23/10");
        // the system's clock moves on (ctime has whole seconds)
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // the export of this machine writes the folder: a newer file, a new one in a new folder
        std::fs::write(host.join("export/sommeil.db"), "07/12 data").unwrap();
        std::fs::create_dir_all(host.join("garmin")).unwrap();
        std::fs::write(host.join("garmin/pas.db"), "07/12").unwrap();
        // the agent removed a file from its volume meanwhile
        std::fs::remove_file(volume.join("note.md")).unwrap();
        let (next, done) = follow(&volume, &host, Some(since), None);
        let next = done.and(next.ok_or(std::io::Error::other("no round"))).unwrap();
        assert!(next >= since);
        for root in [&volume, &host] {
            assert_eq!(std::fs::read_to_string(root.join("export/sommeil.db")).unwrap(), "07/12 data");
            assert_eq!(std::fs::read_to_string(root.join("garmin/pas.db")).unwrap(), "07/12");
            assert!(!root.join("note.md").exists(), "a file the agent removed comes back");
        }
        // nothing new: nothing carried, nothing changed
        let (again, done) = follow(&volume, &host, Some(next), None);
        let again = done.and(again.ok_or(std::io::Error::other("no round"))).unwrap();
        assert!(again >= next);
        assert_eq!(std::fs::read_to_string(volume.join("export/sommeil.db")).unwrap(), "07/12 data");
    }

    /// Review 08/12: a round whose copy into the folder fails half-way still keeps its time. Else the next round
    /// carries from the old time, takes the half-done copies of that round for writes of this machine, and puts them
    /// back over the agent's newer edit in its volume.
    #[test]
    fn a_failed_copy_keeps_its_round_so_the_agents_later_edit_stays() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            // root reads a file of mode 000: no copy fails
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        let (volume, host) = (dir.path().join("volume"), dir.path().join("host"));
        std::fs::create_dir_all(&volume).unwrap();
        std::fs::write(volume.join("a.md"), "first").unwrap();
        std::fs::write(volume.join("z.bin"), "kept").unwrap();
        remember_volume(&config, "vie", &volume).unwrap();
        follow_source(&config, "vie", &volume, &host, None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // the agent writes; one of its files cannot be read: the copy stops after a.md (names in order)
        std::fs::write(volume.join("a.md"), "agent, first edit").unwrap();
        std::fs::write(volume.join("z.bin"), "changed").unwrap();
        std::fs::set_permissions(volume.join("z.bin"), std::fs::Permissions::from_mode(0o000)).unwrap();
        assert!(follow_source(&config, "vie", &volume, &host, None).is_err());
        assert_eq!(std::fs::read_to_string(host.join("a.md")).unwrap(), "agent, first edit");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // the agent edits again, the file is readable again
        std::fs::write(volume.join("a.md"), "agent, second edit, newer").unwrap();
        std::fs::set_permissions(volume.join("z.bin"), std::fs::Permissions::from_mode(0o644)).unwrap();
        follow_source(&config, "vie", &volume, &host, None).unwrap();
        for root in [&volume, &host] {
            assert_eq!(
                std::fs::read_to_string(root.join("a.md")).unwrap(),
                "agent, second edit, newer",
                "the half-done copy of the failed round went back over the agent's edit ({})",
                root.display()
            );
            assert_eq!(std::fs::read_to_string(root.join("z.bin")).unwrap(), "changed");
        }
    }

    #[test]
    fn the_mounts_name_the_volumes_or_the_folders() {
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = "/data/bridge.db".into();
        let reads = vec![("vie".to_string(), "wellness".to_string())];
        assert_eq!(share_mounts(&config, "wellness", &reads, true), ["bipagents-share-wellness:/partage"]);
        assert_eq!(share_mounts(&config, "vie", &reads, true), ["bipagents-share-wellness:/lecture/wellness:ro"]);
        // an isolated sandbox: its own folder always, what it reads in its holder (never in its profile: 2/12)
        assert_eq!(own_share("vie"), "bipagents-share-vie:/partage");
        assert_eq!(holder_mounts("vie", &reads), ["bipagents-share-wellness:/lecture/wellness:ro"]);
        assert!(holder_mounts("wellness", &reads).is_empty());
        let root = shares_root(&config).to_string_lossy().into_owned();
        assert_eq!(share_mounts(&config, "vie", &reads, false), [format!("{root}/wellness:/lecture/wellness:ro,z")]);
        assert!(share_entry(&config, "bipagents-share-wellness:/lecture/wellness:ro"));
        assert!(share_entry(&config, &format!("{root}/wellness:/partage:z")));
        assert!(!share_entry(&config, "bipagents-files-vie:/fichiers:ro") && !share_entry(&config, "/x:/photos:ro"));
    }

    #[test]
    fn the_first_time_the_folder_goes_into_the_volume_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.isolate = "off".into();
        let host = shares_root(&config).join("wellness");
        std::fs::create_dir_all(&host).unwrap();
        std::fs::write(host.join("sommeil.csv"), "nuit;7h").unwrap();
        let volume = dir.path().join("volume");
        std::fs::create_dir_all(&volume).unwrap();
        let said = settle(&config, "wellness", &volume, None).unwrap();
        assert!(said.contains("1 file(s) copied into bipagents-share-wellness"), "{said}");
        assert_eq!(std::fs::read_to_string(volume.join("sommeil.csv")).unwrap(), "nuit;7h");
        let backup = shares_root(&config).join("wellness.before-volume");
        assert_eq!(std::fs::read_to_string(backup.join("sommeil.csv")).unwrap(), "nuit;7h");
        assert_eq!(std::fs::read_to_string(host.join("sommeil.csv")).unwrap(), "nuit;7h"); // kept in step
        assert_eq!(mode(&volume), 0o777);
        assert_eq!(volume_folders(&config).get("wellness"), Some(&volume));
        // Then the volume holds the truth: the agent's changes reach the folder, never the other way.
        std::fs::write(volume.join("semaine.md"), "ok").unwrap();
        std::fs::remove_file(volume.join("sommeil.csv")).unwrap();
        settle(&config, "wellness", &volume, None).unwrap();
        assert!(host.join("semaine.md").exists() && !host.join("sommeil.csv").exists());
        assert!(backup.join("sommeil.csv").exists());
        // A volume made again (a move, a restore): filled from the folder, no new backup of the same content.
        let fresh = dir.path().join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        assert!(settle(&config, "wellness", &fresh, None).unwrap().contains("made again"));
        assert_eq!(std::fs::read_to_string(fresh.join("semaine.md")).unwrap(), "ok");
        assert!(host.join("semaine.md").exists());
        assert_eq!(std::fs::read_dir(shares_root(&config)).unwrap().count(), 2);
        // Isolation turned off: nothing to bring back here (no podman in tests), the volume forgotten.
        revert_volumes(&config);
        assert!(volume_folders(&config).is_empty() && host.join("semaine.md").exists());
    }

    #[tokio::test]
    async fn red_review_b_heal_mounts_drops_stale_mounts_of_isolated_agent() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(40));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.hermes.bin = "/opt/hermes".into();
        config.hermes.hub_url = "http://127.0.0.1:9".into();
        config.hermes.home = dir.path().join("hub").to_string_lossy().into_owned();
        config.sandbox.isolate = "off".into();
        for name in ["vie", "budget"] {
            let agent = AgentConfig {
                name: name.into(),
                hermes_url: format!("http://127.0.0.1:9/p/{name}"),
                ..Default::default()
            };
            config.agents.insert(name.into(), agent);
        }
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        let root = shares_root(&config).to_string_lossy().into_owned();
        let vie_dir = dir.path().join("hub/profiles/vie");
        let budget_dir = dir.path().join("hub/profiles/budget");
        std::fs::create_dir_all(&vie_dir).unwrap();
        std::fs::create_dir_all(&budget_dir).unwrap();
        std::fs::write(
            vie_dir.join("config.yaml"),
            format!("terminal:\n  backend: docker\n  docker_volumes:\n    - \"{root}/vie:/partage:z\"\n"),
        )
        .unwrap();
        std::fs::write(
            budget_dir.join("config.yaml"),
            format!("terminal:\n  backend: docker\n  docker_volumes:\n    - \"{root}/vie:/lecture/vie:ro,z\"\n"),
        )
        .unwrap();
        std::fs::write(
            data.join("agent-rules.json"),
            r#"{"version": 2, "isolated": ["budget"], "applied_reads": [["budget", "vie"], ["vie", "budget"]]}"#,
        )
        .unwrap();
        let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let kept = seen.clone();
        let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
            kept.lock().unwrap().push(args);
            Box::pin(async { Ok(String::new()) })
        });
        heal_mounts(&config, &run).await;
        sync(&config, &run).await.unwrap();
        let cmds = seen.lock().unwrap().clone();
        // written into its config.yaml and .env as Hermes' `config set` writes them, no `hermes` command
        let budget = docker_volumes(&budget_dir);
        assert!(
            !budget.iter().any(|v| v.contains("/lecture/vie")),
            "isolated agent 'budget' kept stale /lecture/vie mount and applied_reads was overwritten to {:?}; volumes={budget:?}",
            crate::rules::load(&config).applied_reads
        );
        let env = std::fs::read_to_string(budget_dir.join(".env")).unwrap();
        assert_eq!(env, format!("TERMINAL_DOCKER_VOLUMES={}\n", crate::profile_files::terminal_variable_value(&json!(budget))));
        assert!(!cmds.iter().any(|c| c.iter().any(|a| a == "config")), "{cmds:?}");
        // When isolated sandboxes failed (`isolated_ok = false`), `applied_reads` must NOT be overwritten
        std::fs::write(
            data.join("agent-rules.json"),
            r#"{"version": 2, "isolated": ["budget"], "applied_reads": [["budget", "vie"]]}"#,
        )
        .unwrap();
        heal_mounts_with(&config, &run, false).await;
        assert_eq!(
            crate::rules::load(&config).applied_reads,
            Some(vec![("budget".to_string(), "vie".to_string())]),
            "applied_reads overwritten despite failed isolated sandbox mount"
        );
    }
}
