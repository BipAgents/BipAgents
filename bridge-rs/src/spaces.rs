//! An agent's own space: its own Hermes, apart from the shared hub, so it may hold credentials.
//!
//! In the hub, every agent runs in one gateway under one account: an agent with a terminal could read another's
//! files, vault included. Moving an agent gives it:
//!
//! - its own HERMES_HOME (`<spaces root>/<agent>`) and gateway, on a local port of its own; the app reaches it
//!   through the bridge's routes, so no new port is published on the tailnet;
//! - with podman, its terminal, files, code and browser in a sandbox container (Hermes' `docker` terminal backend,
//!   which runs podman), and attachments limited to its own files (`gateway.strict`);
//! - its conversations, memory, routines, personality and settings, copied from the hub (the database through
//!   SQLite's backup, consistent while the hub keeps running), then the hub forgets it.
//!
//! The service that runs the space's gateway is a systemd user unit (Linux) or a launchd agent (macOS), or the
//! administrator's own commands (`[spaces] start` / `stop`), e.g. a container per space on a server where Hermes
//! itself runs in containers.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::agents_admin::pyyaml::Yaml;
use crate::agents_admin::Run;
use crate::browsers::pyx::shlex_quote;
use crate::config::{AgentConfig, Config, SharedConfig};

/// Runtime files of a running gateway or sandbox: never copied (the space starts its own).
pub const SKIP: [&str; 9] = [
    "sandboxes",
    "bot-desktop",
    "gateway.pid",
    "gateway.lock",
    "gateway.sock",
    "gateway_state.json",
    "state.db",
    "state.db-wal",
    "state.db-shm",
];

/// Python's `SpaceError` (a `RuntimeError`, safe to show): returned inside `anyhow::Error`, found with `downcast_ref`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct SpaceError(pub String);

/// How many times the hub's copy of a moved agent is deleted again after a failure (`Spaces::forget_later`).
const FORGET_TRIES: usize = 4;

pub fn unit_name(agent: &str) -> String {
    format!("bipagents-space-{agent}")
}

/// The name of the route [`route_own_profile`] writes in a space's `config.yaml`.
pub const OWN_ROUTE: &str = "bip-own-space";

/// A space's gateway told that its API listener is its one agent's (`profile_routes`, Hermes v0.23.1
/// gateway/profile_routing.py: `{name, platform: api_server, profile: <agent>}`), so what Hermes delivers between two
/// turns reaches that agent's conversation: the report of a sub-agent it sent off in the background (`delegate_task`).
///
/// Lab of 03/12 (Alex's « Pour les queens », a project agent: the only agents in a space of their own): Hermes keeps a
/// conversation's receiving bot as the space's primary profile (`transport_profile: default`, the listener the app's
/// calls come in by, `/p/<agent>/`), and for an agent other than the primary it trusts that record only when a
/// default-bot route sends the chat to it (gateway/authz_mixin.py `_restored_transport_trusted`). With none, every
/// background result was held « until it reconnects » (gateway/run_notifications.py `_completion_delivery_ready`),
/// i.e. forever: the sub-agent finished, its report never reached the conversation, cronwatch.rs had nothing to hand
/// back, and the agent told its person « son résultat ne m'est pas encore parvenu ». The hub serves several agents
/// on one listener, so no such route there (Hermes patch 0032 trusts the shared listener there instead, for a session
/// in the delegating agent's own store); a space serves one. A route the person wrote is kept; ours, for another
/// agent (a copied hub config, a renamed agent), replaced. Whether the file changed.
pub fn route_own_profile(root: &Path, agent: &str) -> anyhow::Result<bool> {
    let ours = Yaml::Map(vec![
        (Yaml::str("name"), Yaml::str(OWN_ROUTE)),
        (Yaml::str("platform"), Yaml::str("api_server")),
        (Yaml::str("profile"), Yaml::str(agent)),
    ]);
    crate::profile_files::edit(&root.join("config.yaml"), |data| {
        let kept: Vec<Yaml> = match data.get("profile_routes") {
            Some(Yaml::Seq(routes)) => routes
                .iter()
                .filter(|r| r.get("name").and_then(Yaml::as_str) != Some(OWN_ROUTE))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let routes: Vec<Yaml> = std::iter::once(ours).chain(kept).collect();
        data.insert("profile_routes", Yaml::Seq(routes));
    })
}

/// [`route_own_profile`] for every agent in a space of its own (at the bridge's start: the spaces made before
/// 03/12): the agents whose space's `config.yaml` changed, whose gateway reads it again only once restarted.
pub fn route_all(config: &Config) -> Vec<String> {
    let mut changed = Vec::new();
    for agent in config.agents.values() {
        let Some(space) = agent.space.as_deref().filter(|s| !s.is_empty()) else { continue };
        let root = Path::new(space);
        if !root.join("config.yaml").is_file() {
            continue;
        }
        match route_own_profile(root, &agent.name) {
            Ok(true) => changed.push(agent.name.clone()),
            Ok(false) => {}
            Err(exc) => tracing::warn!(agent = %agent.name, error = %format!("{exc:#}"),
                "its space's route not written: what it sends off in the background may not come back"),
        }
    }
    changed.sort();
    changed
}

fn home_dir() -> String {
    crate::py::expanduser("~")
}

/// Python's `template.format(**values)` for an administrator's command (`{agent}`, `{home}`; `{{`/`}}` braces).
pub fn format_keys(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.replace("{{", "\u{0}").replace("}}", "\u{1}");
    for (key, value) in values {
        out = out.replace(&format!("{{{key}}}"), value);
    }
    out.replace('\u{0}', "{").replace('\u{1}', "}")
}

pub fn systemd_unit(agent: &str, hermes: &str, home: &str) -> String {
    let env = [
        ("HERMES_HOME", home.to_string()),
        ("PYTHONUNBUFFERED", "1".to_string()),
        ("PATH", format!("{}/.local/bin:/usr/local/bin:/usr/bin:/bin", home_dir())),
    ];
    let exec = [hermes, "gateway", "run"].iter().map(|a| shlex_quote(a)).collect::<Vec<_>>().join(" ");
    let mut lines = vec![
        "[Unit]".to_string(),
        format!("Description=BipAgents space of {agent} (Hermes gateway)"),
        String::new(),
        "[Service]".to_string(),
        format!("ExecStart={exec}"),
        format!("WorkingDirectory={home}"),
        "Restart=on-failure".to_string(),
        "RestartSec=5".to_string(),
    ];
    lines.extend(env.iter().map(|(k, v)| format!("Environment={k}={v}")));
    lines.extend(["".to_string(), "[Install]".to_string(), "WantedBy=default.target".to_string(), String::new()]);
    lines.join("\n")
}

pub fn launchd_plist(agent: &str, hermes: &str, home: &str, log_path: &str) -> String {
    let env = [
        ("HERMES_HOME", home.to_string()),
        ("PYTHONUNBUFFERED", "1".to_string()),
        ("PATH", format!("{}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin", home_dir())),
    ];
    let args: String = [hermes, "gateway", "run"].iter().map(|a| format!("<string>{a}</string>")).collect();
    let envs: String = env.iter().map(|(k, v)| format!("<key>{k}</key><string>{v}</string>")).collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\
         <key>Label</key><string>io.github.bipagents.space.{agent}</string>\
         <key>ProgramArguments</key><array>{args}</array>\
         <key>EnvironmentVariables</key><dict>{envs}</dict>\
         <key>WorkingDirectory</key><string>{home}</string>\
         <key>RunAtLoad</key><true/><key>KeepAlive</key><true/>\
         <key>StandardOutPath</key><string>{log_path}</string><key>StandardErrorPath</key><string>{log_path}</string>\
         </dict></plist>\n"
    )
}

/// A local port no agent uses and nothing listens on, from `[spaces] first_port`.
pub fn free_port(config: &Config) -> Result<u16, SpaceError> {
    let taken: HashSet<u16> =
        config.agents.values().filter_map(|a| url::Url::parse(&a.hermes_url).ok().and_then(|u| u.port())).collect();
    let first = config.spaces.first_port as u32;
    let mut port = first;
    while port < first + 200 {
        if port <= u16::MAX as u32 && !taken.contains(&(port as u16)) {
            let address = std::net::SocketAddr::from(([127, 0, 0, 1], port as u16));
            if std::net::TcpStream::connect_timeout(&address, Duration::from_secs(2)).is_err() {
                return Ok(port as u16);
            }
        }
        port += 1;
    }
    Err(SpaceError("no free port for a new space".into()))
}

/// KEY=value lines of a .env: the given ones replaced or added, the others kept.
pub fn set_env(path: &Path, values: &[(&str, String)]) -> std::io::Result<()> {
    let text = if path.exists() { std::fs::read_to_string(path)? } else { String::new() };
    let mut lines: Vec<String> = crate::ssh_keys::splitlines(&text)
        .into_iter()
        .filter(|line| {
            let key = line.split('=').next().unwrap_or("").trim();
            !values.iter().any(|(k, _)| *k == key)
        })
        .map(str::to_string)
        .collect();
    lines.extend(values.iter().map(|(k, v)| format!("{k}={v}")));
    std::fs::write(path, format!("{}\n", lines.join("\n")))?;
    crate::py::chmod(&path.to_string_lossy(), 0o600)
}

/// `shutil.copystat`: the mode and the times of `source` on `target` (links themselves: their times only).
fn copy_stat(source: &Path, target: &Path, link: bool) -> std::io::Result<()> {
    let meta = if link { std::fs::symlink_metadata(source)? } else { std::fs::metadata(source)? };
    if !link {
        std::fs::set_permissions(target, meta.permissions())?;
        if let (Ok(accessed), Ok(modified)) = (meta.accessed(), meta.modified()) {
            let times = std::fs::FileTimes::new().set_accessed(accessed).set_modified(modified);
            if let Ok(file) = std::fs::File::open(target) {
                let _ = file.set_times(times);
            }
        }
    }
    Ok(())
}

/// `shutil.copytree(source, target, symlinks=True, ignore=…)`: links stay links (even dangling ones), files are
/// copied with their mode and times. `except`: names left out at the top only (`name*`: every name starting so).
fn copy_tree(source: &Path, target: &Path, except: &[&str]) -> std::io::Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let excepted = except.iter().any(|e| e.strip_suffix('*').map_or(*e == name, |p| name.starts_with(p)));
        if SKIP.contains(&name.as_str()) || name.ends_with(".sock") || excepted {
            continue;
        }
        let (from, to) = (entry.path(), target.join(&name));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&from)?, &to)?;
        } else if kind.is_dir() {
            copy_tree(&from, &to, &[])?;
        } else {
            std::fs::copy(&from, &to)?;
            copy_stat(&from, &to, false)?;
        }
    }
    copy_stat(source, target, false)
}

/// The agent's folder, its database included (SQLite backup: consistent while the hub gateway writes).
pub fn copy_profile(source: &Path, target: &Path) -> anyhow::Result<()> {
    copy_profile_except(source, target, &[])
}

/// Hermes' live state of the gateway serving a profile (`runtime/`: its open chats' leases, active_sessions.json,
/// held by that gateway's pid; its Bot Chat deliveries, pinned to that profile home): never copied. Lab of 24/11: an
/// agent moved at its first secret took the hub's lease on the conversation it was moving from, and its space
/// answered every message there « This chat is open in another Hermes window/terminal » while the hub's gateway lived.
const PROFILE_RUNTIME: &str = "runtime";

/// [`copy_profile`] without the profile's own `except` (its Hermes vault on a place whose copies are in memory,
/// hermes_copies.rs: never copied, the bridge rebuilds it for the new home) nor its gateway's live state
/// ([`PROFILE_RUNTIME`]).
pub fn copy_profile_except(source: &Path, target: &Path, except: &[&str]) -> anyhow::Result<()> {
    let except: Vec<&str> = except.iter().copied().chain([PROFILE_RUNTIME]).collect();
    copy_tree(source, target, &except)?;
    let database = source.join("state.db");
    if database.exists() {
        let src = rusqlite::Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        backup_into(&src, &mut rusqlite::Connection::open(target.join("state.db"))?)?;
    }
    Ok(())
}

/// The hub's copy of the conversations again into the space (SQLite backup), after a turn that went on in the hub
/// while the agent moved: its end is kept too. Its API conversations are then the space's (`rebind_api_sessions`).
/// The way back (agents_admin.rs `move_back_to_hub`, own_space_back.rs `finish`) copies the space's into the hub the
/// same way.
///
/// The target's database is served by a running Hermes (the space's gateway, or the hub's once it adopted the copy):
/// its runtime epoch (`runtime_epoch`, Hermes `begin_runtime_epoch`: the next epoch at each start) stays the target's.
/// With the source's, that Hermes refused every turn (`POST /v1/runs` → 409 `stale_epoch`) until its gateway restarted
/// (investigation of 24/11: agents mute after their move at their first secret). Only that row: the rest of Hermes'
/// runtime ledger (`session_admissions`, `worker_executions`, `worker_receipts`) is the source's, as a restart finds
/// it after a restore (hermes_cli/backup_restore.py `_restore_epoch_source`: the whole ledger, an epoch floor). It is
/// consistent with the source's conversations (`sessions.runtime_generation`), its rows are owned by the source's
/// epoch, below the target's (the target's Hermes began its own on a copy of the source's database), and it holds
/// the end of the source's turn (`terminal`), where the target's has it `unknown` (its start recovered it as a turn
/// lost: `recover_session_inputs`), which blocks that conversation (`claim_session_input`: `unknown_execution`).
/// The row is written into a staged copy before it is published, so the target's Hermes never reads the source's.
pub fn resync_database(source: &Path, target: &Path, profile_id: &str) -> anyhow::Result<()> {
    let database = source.join("state.db");
    if !database.exists() {
        return Ok(());
    }
    let src = rusqlite::Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let kept = served_epoch(&target.join("state.db"))?;
    let staged = target.join(".state.db.bip-resync");
    let result = (|| -> anyhow::Result<()> {
        let from = match &kept {
            None => src,
            Some((epoch, instance)) => {
                remove_database(&staged);
                let mut stage = rusqlite::Connection::open(&staged)?;
                backup_into(&src, &mut stage)?;
                drop(src);
                stage.execute_batch(RUNTIME_EPOCH_TABLE)?;
                stage.execute(
                    "INSERT INTO runtime_epoch(singleton, epoch, instance_id) VALUES(1, ?1, ?2) ON CONFLICT(singleton) \
                     DO UPDATE SET epoch = excluded.epoch, instance_id = excluded.instance_id",
                    rusqlite::params![epoch, instance],
                )?;
                stage
            }
        };
        let mut dst = rusqlite::Connection::open(target.join("state.db"))?;
        backup_into(&from, &mut dst)?;
        Ok(())
    })();
    remove_database(&staged);
    result?;
    rebind_api_sessions(target, profile_id)?;
    Ok(())
}

/// Hermes' `runtime_epoch` table (hermes_state_common.py, v0.23.1).
const RUNTIME_EPOCH_TABLE: &str = "CREATE TABLE IF NOT EXISTS runtime_epoch (singleton INTEGER PRIMARY KEY CHECK \
(singleton = 1), epoch INTEGER NOT NULL CHECK (epoch > 0), instance_id TEXT NOT NULL);";

/// The runtime epoch of the Hermes serving `database` (epoch, instance id): None without a database, a table or a row.
fn served_epoch(database: &Path) -> rusqlite::Result<Option<(i64, String)>> {
    if !database.exists() {
        return Ok(None);
    }
    let conn = rusqlite::Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let has_table: bool = conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name='runtime_epoch'", [], |_| Ok(true))
        .or_else(|e| if e == rusqlite::Error::QueryReturnedNoRows { Ok(false) } else { Err(e) })?;
    if !has_table {
        return Ok(None);
    }
    conn.query_row("SELECT epoch, instance_id FROM runtime_epoch WHERE singleton = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(Some)
        .or_else(|e| if e == rusqlite::Error::QueryReturnedNoRows { Ok(None) } else { Err(e) })
}

/// Every page of `src` into `dst` (Python's `src.backup(dst)`: one step, 250 ms between tries when busy or locked).
fn backup_into(src: &rusqlite::Connection, dst: &mut rusqlite::Connection) -> rusqlite::Result<()> {
    let backup = rusqlite::backup::Backup::new(src, dst)?;
    loop {
        match backup.step(-1)? {
            rusqlite::backup::StepResult::Done => return Ok(()),
            rusqlite::backup::StepResult::More => {}
            _ => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

/// A database file and its journals, gone.
fn remove_database(path: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Hermes' record of an API conversation's owner (`state_meta`, gateway/session_api.py `_BINDING_PREFIX`, v0.22.5):
/// `{"profile_id": <the serving profile's home, resolved>, "session_id", "route", "entry"}`.
pub const API_BINDING_PREFIX: &str = "gateway.api.binding.v1.";

/// The profile's home as the space's Hermes names it (its `profile_id`, gateway/run_runtime.py: the resolved home):
/// inside its container when the space runs in one (`[spaces] container_home`).
pub fn hermes_profile_id(config: &Config, root: &Path, agent: &str) -> String {
    if !config.spaces.container_home.is_empty() {
        return format!("{}/profiles/{agent}", config.spaces.container_home);
    }
    let home = root.join("profiles").join(agent);
    std::fs::canonicalize(&home).unwrap_or(home).to_string_lossy().into_owned()
}

/// The API conversations of a profile's database (copied from the hub) made the space's: Hermes refuses a run in a
/// conversation another profile home owns (`restore_api_session`: HTTP 409 `profile_mismatch`), and every
/// conversation made in the hub names the hub's home. Seen on the token lab (2026-11-07): after its move, an agent
/// answered no message of its pair conversation with another agent (agent_pairs.rs), « Coach didn't answer ».
/// Returns how many were rewritten. A database without Hermes' table is left alone.
pub fn rebind_api_sessions(profile: &Path, profile_id: &str) -> rusqlite::Result<usize> {
    let database = profile.join("state.db");
    if !database.exists() {
        return Ok(0);
    }
    let conn = rusqlite::Connection::open(&database)?;
    let has_table: bool = conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name='state_meta'", [], |_| Ok(true))
        .or_else(|e| if e == rusqlite::Error::QueryReturnedNoRows { Ok(false) } else { Err(e) })?;
    if !has_table {
        return Ok(0);
    }
    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT key, value FROM state_meta WHERE substr(key, 1, ?1) = ?2")?;
        let found = stmt.query_map(rusqlite::params![API_BINDING_PREFIX.len() as i64, API_BINDING_PREFIX], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        found.collect::<rusqlite::Result<_>>()?
    };
    let mut changed = 0;
    for (key, value) in rows {
        let Ok(serde_json::Value::Object(mut receipt)) = serde_json::from_str::<serde_json::Value>(&value) else {
            continue;
        };
        if receipt.get("profile_id").and_then(serde_json::Value::as_str) == Some(profile_id) {
            continue;
        }
        receipt.insert("profile_id".into(), serde_json::Value::String(profile_id.to_string()));
        let text = serde_json::to_string(&receipt).unwrap_or(value);
        changed += conn.execute("UPDATE state_meta SET value = ?1 WHERE key = ?2", rusqlite::params![text, key])?;
    }
    Ok(changed)
}

/// The hub's folder of an agent's profile.
pub fn hub_profile(config: &Config, agent: &str) -> PathBuf {
    let hub = PathBuf::from(if config.hermes.home.is_empty() {
        crate::py::join(&home_dir(), ".hermes")
    } else {
        config.hermes.home.clone()
    });
    hub.join("profiles").join(agent)
}

/// The profile's home as the hub's Hermes names it (`hermes_profile_id` for the hub: inside its container when it runs
/// in one, `[hermes] container_home`).
pub fn hub_profile_id(config: &Config, agent: &str) -> String {
    if !config.hermes.container_home.is_empty() {
        return format!("{}/profiles/{agent}", config.hermes.container_home);
    }
    let profiles = hub_profile(config, agent).parent().map(Path::to_path_buf).unwrap_or_default();
    std::fs::canonicalize(&profiles).unwrap_or(profiles).join(agent).to_string_lossy().into_owned()
}

/// Hermes' mark of a deleted profile (`profiles/.deleted/<name>`, hermes_constants.py `profile_tombstone_path`): while
/// it is there, Hermes never serves that name.
fn tombstone(config: &Config, agent: &str) -> PathBuf {
    let profiles = hub_profile(config, agent).parent().map(Path::to_path_buf).unwrap_or_default();
    profiles.join(".deleted").join(agent)
}

/// What `Spaces::forget_unless_served` did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Forgot {
    /// The hub's copy deleted.
    Deleted,
    /// None there.
    Gone,
    /// The bridge serves the agent from the hub: its profile there kept.
    Served,
}

/// What a profile gets for its space only (`move_out`: attachments only from its own files; Hermes' built-in browser
/// tools, « Browser Use » putting a socket under the agent's folder, too long a path there): section, key.
pub const SPACE_ONLY: [(&str, &str); 2] = [("gateway", "strict"), ("browser", "backend")];

/// The profile copied back into the hub (`copy_back`) given the hub's settings of an agent that never left: each of
/// [`SPACE_ONLY`] as the hub's own profile has it (`hub_config`, its `config.yaml`: every hub agent is cloned from it,
/// agents_admin.rs `hermes profile create --clone-from default`), taken out when the hub has none (a section left
/// empty goes too). Coordinator 21/11: an agent back must not keep its space's browser setting (Vie would lose its
/// browser). Whether it changed.
pub fn hub_settings_again(profile: &Path, hub_config: &Path) -> anyhow::Result<bool> {
    let hub = crate::profile_files::load(hub_config).unwrap_or_else(|_| Yaml::map());
    crate::profile_files::edit(&profile.join("config.yaml"), |data| {
        for (section, key) in SPACE_ONLY {
            match hub.get(section).filter(|s| s.is_map()).and_then(|s| s.get(key)) {
                Some(value) => crate::profile_files::set_key(data, &format!("{section}.{key}"), value.clone()),
                None => {
                    let empty = match data.get_mut(section).filter(|s| s.is_map()) {
                        Some(s) => {
                            s.remove(key);
                            !s.truthy()
                        }
                        None => false,
                    };
                    if empty {
                        data.remove(section);
                    }
                }
            }
        }
    })
}

/// `agent`'s configuration once the shared hub serves it again: its section as the app's own agents have it
/// (agents_admin.rs `claim_profile`), its key, name, voice and the rest kept.
pub fn in_hub_again(config: &Config, agent: &AgentConfig) -> AgentConfig {
    let folder = hub_profile(config, &agent.name);
    let uploads = folder.join("uploads").to_string_lossy().into_owned();
    let mut back = agent.clone();
    back.hermes_url = format!("{}/p/{}", config.hermes.hub_url, agent.name);
    back.public_url = crate::agents_admin::public_agent_url(config, &agent.name);
    back.isolated = false;
    back.sandboxed = false;
    back.space = None;
    back.python = Vec::new();
    back.hermes_root = None;
    back.hermes_home = None;
    back.upload_dir_container = Some(if config.hermes.container_home.is_empty() {
        uploads.clone()
    } else {
        format!("{}/profiles/{}/uploads", config.hermes.container_home, agent.name)
    });
    back.upload_dir_host = Some(uploads);
    back
}

/// `shutil.which(name)`: an executable of that name on the PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(name)).find(|candidate| {
        candidate.is_file()
            && std::fs::metadata(candidate).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    })
}

pub fn sandbox_available(config: &Config) -> bool {
    if config.spaces.sandbox == "none" {
        return false;
    }
    which("podman").is_some() || which("docker").is_some()
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

pub struct Spaces {
    /// `run(args, env)` → stdout; a failure is Python's `RuntimeError`.
    pub run: Run,
}

impl Spaces {
    pub fn new(run: Run) -> Self {
        Spaces { run }
    }

    async fn run(&self, items: &[&str], env: BTreeMap<String, String>) -> anyhow::Result<String> {
        (self.run)(args(items), env).await
    }

    async fn service(&self, config: &Config, agent: &str, home: &str, start: bool) -> anyhow::Result<()> {
        if crate::agent_runtime::is_enabled(Some(config), agent) {
            if start {
                // Native Rust runtime serves isolated spaces directly from their folder without a Hermes gateway.
                return Ok(());
            }
            // Stopping a space in Rust mode: only clean up if a legacy Hermes space unit/plist actually exists.
            let legacy_exists = if cfg!(target_os = "macos") {
                PathBuf::from(home_dir())
                    .join("Library")
                    .join("LaunchAgents")
                    .join(format!("io.github.bipagents.space.{agent}.plist"))
                    .exists()
            } else {
                PathBuf::from(home_dir())
                    .join(".config")
                    .join("systemd")
                    .join("user")
                    .join(format!("{}.service", unit_name(agent)))
                    .exists()
            };
            if !legacy_exists {
                return Ok(());
            }
        }
        let spaces = &config.spaces;
        let quoted = shlex_quote(home);
        if let Some(command) = spaces.start.as_deref().filter(|c| !c.is_empty() && start) {
            self.run(&["sh", "-c", &format_keys(command, &[("agent", agent), ("home", &quoted)])], BTreeMap::new())
                .await?;
            return Ok(());
        }
        if let Some(command) = spaces.stop.as_deref().filter(|c| !c.is_empty() && !start) {
            self.run(&["sh", "-c", &format_keys(command, &[("agent", agent), ("home", &quoted)])], BTreeMap::new())
                .await?;
            return Ok(());
        }
        if cfg!(target_os = "macos") {
            let path = PathBuf::from(home_dir())
                .join("Library")
                .join("LaunchAgents")
                .join(format!("io.github.bipagents.space.{agent}.plist"));
            // SAFETY: getuid has no preconditions.
            let domain = format!("gui/{}", unsafe { libc::getuid() });
            if start {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let log =
                    PathBuf::from(home_dir()).join("Library").join("Logs").join(format!("bipagents-space-{agent}.log"));
                std::fs::write(&path, launchd_plist(agent, &config.hermes.bin, home, &log.to_string_lossy()))?;
                self.run(&["launchctl", "bootstrap", &domain, &path.to_string_lossy()], BTreeMap::new()).await?;
            } else {
                self.run(
                    &["launchctl", "bootout", &format!("{domain}/io.github.bipagents.space.{agent}")],
                    BTreeMap::new(),
                )
                .await?;
                let _ = std::fs::remove_file(&path);
            }
            return Ok(());
        }
        let unit = unit_name(agent);
        let path =
            PathBuf::from(home_dir()).join(".config").join("systemd").join("user").join(format!("{unit}.service"));
        if start {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, systemd_unit(agent, &config.hermes.bin, home))?;
            self.run(&["systemctl", "--user", "daemon-reload"], BTreeMap::new()).await?;
            self.run(&["systemctl", "--user", "enable", "--now", &unit], BTreeMap::new()).await?;
        } else {
            self.run(&["systemctl", "--user", "disable", "--now", &unit], BTreeMap::new()).await?;
            let _ = std::fs::remove_file(&path);
            self.run(&["systemctl", "--user", "daemon-reload"], BTreeMap::new()).await?;
            // A stopped gateway may exit non-zero: no « failed » line left in the user's units.
            if let Err(exc) = self.run(&["systemctl", "--user", "reset-failed", &unit], BTreeMap::new()).await {
                if crate::agents_admin::is_os_error(&exc) {
                    return Err(exc);
                }
            }
        }
        Ok(())
    }

    /// The service of an agent that already has its space (after `bipagents import`, on another machine).
    pub async fn start(&self, config: &Config, agent: &AgentConfig) -> anyhow::Result<()> {
        let Some(space) = agent.space.as_deref().filter(|s| !s.is_empty()) else {
            return Err(SpaceError(format!("{} has no space of its own", agent.name)).into());
        };
        self.service(config, &agent.name, space, true).await
    }

    /// `move`: the agent, from the hub into its own space. Returns its new configuration (the caller saves it). `live`:
    /// the bridge's configuration, which a delete of the hub's copy that waits reads again (`forget_later`).
    pub async fn move_agent(
        &self,
        live: &SharedConfig,
        agent: &AgentConfig,
        http: &reqwest::Client,
    ) -> anyhow::Result<AgentConfig> {
        let current = live.get();
        let config = &*current;
        let moved = self.move_agent_keeping_hub(config, agent, http).await?;
        // Its space serves it now: the move stands. Until 2026-11-07 a failed delete here failed the whole move with
        // the space left running and the bridge still pointing at the hub (whose copy Hermes had already marked
        // deleted), and each try again then met « a space with this name already exists » (token lab).
        if let Err(exc) = self.forget_in_hub(config, &agent.name).await {
            tracing::warn!(agent = %agent.name, error = %exc, "the hub's copy of the moved agent not deleted yet: tried again later");
            self.forget_later(live, &agent.name);
        }
        Ok(moved)
    }

    /// The hub's copy of a moved agent deleted later, a few times (`[spaces] forget_again`, then 4 times longer each
    /// time): what kept it (« a running gateway still owns this profile ») settles. Done once it is gone, or once the
    /// bridge serves the agent from the hub again (`forget_unless_served`: never the profile a way back put there).
    pub fn forget_later(&self, live: &SharedConfig, agent: &str) {
        let (spaces, live, agent) = (Spaces::new(self.run.clone()), live.clone(), agent.to_string());
        tokio::spawn(async move {
            let mut wait = live.get().spaces.forget_again;
            for _ in 0..FORGET_TRIES {
                tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                match spaces.forget_unless_served(&live, &agent).await {
                    Ok(Forgot::Deleted) => {
                        tracing::info!(agent = %agent, "the hub forgot the moved agent");
                        return;
                    }
                    Ok(_) => return,
                    Err(exc) => {
                        tracing::warn!(agent = %agent, error = %exc, "the hub's copy of the moved agent still not deleted")
                    }
                }
                wait *= 4.0;
            }
            tracing::warn!(agent = %agent, "the hub keeps a copy of the moved agent: `hermes profile delete <agent> --yes` removes it");
        });
    }

    /// The hub's copy of `agent` deleted now, unless the bridge serves the agent from the hub (review 3 of 21/11, B1: a
    /// delete that waited — after a move, `forget_later`; the way out's `finish`, own_space.rs — deleted the profile a
    /// way back had put there meanwhile: its conversations, memory, files and Hermes vault, its name tombstoned). Taken
    /// under the agent's lock (own_space.rs `lock_of`, which the way back holds from its copy to its switch), the
    /// bridge's live configuration read again then. Never call it while holding that lock.
    pub async fn forget_unless_served(&self, live: &SharedConfig, agent: &str) -> anyhow::Result<Forgot> {
        let lock = crate::own_space::lock_of(agent);
        let _one_at_a_time = lock.lock().await;
        let config = live.get();
        if config.agent(Some(agent)).is_some_and(|a| crate::vault::in_hub(&config, a)) {
            tracing::info!(agent = %agent, "served from the shared hub again: its profile there kept");
            return Ok(Forgot::Served);
        }
        if !hub_profile(&config, agent).is_dir() {
            return Ok(Forgot::Gone);
        }
        self.forget_in_hub(&config, agent).await?;
        Ok(Forgot::Deleted)
    }

    /// The move without its last step: the hub still serves the profile, so a turn going on there ends there (the
    /// move an agent's own call starts, own_space.rs); `forget_in_hub` once it has.
    pub async fn move_agent_keeping_hub(
        &self,
        config: &Config,
        agent: &AgentConfig,
        http: &reqwest::Client,
    ) -> anyhow::Result<AgentConfig> {
        let hub = PathBuf::from(if config.hermes.home.is_empty() {
            crate::py::join(&home_dir(), ".hermes")
        } else {
            config.hermes.home.clone()
        });
        let source = hub.join("profiles").join(&agent.name);
        if agent.isolated || !source.is_dir() {
            return Err(SpaceError("this agent is not in the shared hub".into()).into());
        }
        let root = PathBuf::from(&config.spaces.root).join(&agent.name);
        if root.exists() {
            // Not its space (the bridge serves it from the hub): what a move that didn't finish left, a copy never
            // used. Its gateway stopped and the folder removed, the move made again from the hub.
            if agent.space.as_deref().is_some_and(|s| Path::new(s) == root) {
                return Err(SpaceError("a space with this name already exists".into()).into());
            }
            tracing::warn!(agent = %agent.name, space = %root.display(), "a space left by a move that didn't finish: removed, the move made again");
            if let Err(stop) = self.service(config, &agent.name, &root.to_string_lossy(), false).await {
                tracing::debug!(error = %stop, "the left space's service not stopped");
            }
            std::fs::remove_dir_all(&root)?;
        }
        let port = free_port(config)?;
        let space_key = crate::py::token_urlsafe(32);
        if let Some(parent) = root.parent() {
            std::fs::create_dir_all(parent)?;
        }
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&root)?;
        }
        let result: anyhow::Result<(AgentConfig, bool)> = async {
            // The hub's settings (model, providers), its own listener.
            for name in ["config.yaml", ".env"] {
                if hub.join(name).exists() {
                    std::fs::copy(hub.join(name), root.join(name))?;
                    copy_stat(&hub.join(name), &root.join(name), false)?;
                }
            }
            set_env(
                &root.join(".env"),
                &[
                    ("API_SERVER_ENABLED", "true".to_string()),
                    ("API_SERVER_HOST", "127.0.0.1".to_string()),
                    ("API_SERVER_PORT", port.to_string()),
                    ("API_SERVER_KEY", space_key.clone()),
                ],
            )?;
            // its listener its own (what a sub-agent sent off in the background reports comes back: route_own_profile)
            route_own_profile(&root, &agent.name)?;
            let profile = root.join("profiles").join(&agent.name);
            // its Hermes vault in memory (a place enrolled for sealed keys): never copied, rebuilt for its space; what a
            // cut-off swap set aside, never on any place
            let not_copied = &crate::hermes_copies::NOT_COPIED;
            let except: &[&str] = if crate::hermes_copies::in_memory(config) { not_copied } else { &not_copied[1..] };
            copy_profile_except(&source, &profile, except)?;
            let rebound = rebind_api_sessions(&profile, &hermes_profile_id(config, &root, &agent.name))?;
            if rebound > 0 {
                tracing::info!(agent = %agent.name, conversations = rebound, "its API conversations made its space's");
            }
            let env = BTreeMap::from([("HERMES_HOME".to_string(), root.to_string_lossy().into_owned())]);
            let has_start = config.spaces.start.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
            let sandboxed = has_start || sandbox_available(config);
            let bin = config.hermes.bin.as_str();
            // Attachments only from its own files (a routed profile reads this from its own config). Hermes' own
            // browser tools: « Browser Use » puts a socket under the agent's folder, too long a path here. (0.22.5
            // still reads it, « off » = the built-in tools; 0.23.0 drops `browser.backend` with the built-in browser
            // tools, config v52: there, turn the `browser` toolset off for this profile instead.)
            crate::profile_files::set(
                &root.join("profiles").join(&agent.name).join("config.yaml"),
                &[("gateway.strict", Yaml::Bool(true)), ("browser.backend", Yaml::str("off"))], // SPACE_ONLY
            )?;
            if !has_start && sandbox_available(config) {
                // Terminal, files, code and the browser's desktop in a container; nothing of the host mounted.
                if crate::agent_runtime::is_enabled(Some(config), &agent.name) {
                    crate::profile_files::set_terminal_soon(
                        &root.join("profiles").join(&agent.name),
                        "backend",
                        serde_json::json!("docker"),
                    )
                    .await?;
                } else {
                    self.run(&[bin, "-p", &agent.name, "config", "set", "terminal.backend", "docker"], env.clone()).await?;
                }
            }
            let root_text = root.to_string_lossy().into_owned();
            self.service(config, &agent.name, &root_text, true).await?;
            let mut moved = agent.clone();
            moved.hermes_url = format!("http://127.0.0.1:{port}/p/{}", agent.name);
            moved.public_url =
                config.public_url.as_deref().filter(|u| !u.is_empty()).map(|u| format!("{u}/hermes/{}", agent.name));
            moved.isolated = true;
            moved.sandboxed = sandboxed;
            moved.space = Some(root_text.clone());
            moved.python = config.hermes.python.clone();
            moved.hermes_root = Some(config.hermes.root.clone()).filter(|r| !r.is_empty());
            let profile = root.join("profiles").join(&agent.name);
            moved.hermes_home = Some(profile.to_string_lossy().into_owned());
            moved.upload_dir_host = Some(profile.join("uploads").to_string_lossy().into_owned());
            // Where the agent finds them: inside its container, its HERMES_HOME may sit elsewhere.
            let seen = if config.spaces.container_home.is_empty() {
                root_text.clone()
            } else {
                config.spaces.container_home.clone()
            };
            moved.upload_dir_container = Some(format!("{seen}/profiles/{}/uploads", agent.name));
            if crate::agent_runtime::is_enabled(Some(config), &agent.name) {
                crate::agents_admin::ensure_rust_served(config, &moved, false)?;
            } else {
                let mut started = false;
                for _ in 0..120 {
                    let answer = http
                        .get(format!("{}/v1/capabilities", moved.hermes_url))
                        .bearer_auth(&agent.hermes_key)
                        .timeout(Duration::from_secs(3))
                        .send()
                        .await;
                    if matches!(&answer, Ok(resp) if resp.status().as_u16() == 200) {
                        started = true;
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                if !started {
                    return Err(SpaceError("the new space did not start".into()).into());
                }
            }
            Ok((moved, sandboxed))
        }
        .await;
        let (moved, _) = match result {
            Ok(done) => done,
            Err(exc) => {
                if let Err(stop) = self.service(config, &agent.name, &root.to_string_lossy(), false).await {
                    tracing::debug!(error = %stop, "space service not stopped after a failed move");
                }
                let _ = std::fs::remove_dir_all(&root);
                return Err(exc);
            }
        };
        tracing::info!(agent = %agent.name, port = port, sandbox = sandbox_available(config), "agent moved into its own space");
        Ok(moved)
    }

    /// Served by its own gateway now: the hub forgets it.
    pub async fn forget_in_hub(&self, config: &Config, agent: &str) -> anyhow::Result<()> {
        if crate::agent_runtime::is_enabled(Some(config), agent) {
            let hub = crate::agents_admin::install_home(config);
            crate::profile_files::delete_profile_native(Path::new(&hub), agent)?;
            return Ok(());
        }
        let hub_env = if config.hermes.home.is_empty() {
            BTreeMap::new()
        } else {
            BTreeMap::from([("HERMES_HOME".to_string(), config.hermes.home.clone())])
        };
        self.run(&[&config.hermes.bin, "profile", "delete", agent, "--yes"], hub_env).await?;
        Ok(())
    }

    /// The way back (own_space_back.rs): an agent of its own space served by the shared hub again, the space still
    /// running. Its profile copied into the hub as the move copied it out (its database through SQLite's backup,
    /// consistent while the space keeps serving; runtime files and, on a place whose Hermes copies are in memory, its
    /// vault left out), its API conversations made the hub's (`rebind_api_sessions`), Hermes' tombstone of it taken
    /// away and the copy published with one rename (Hermes builds a profile the same way: a running hub never adopts
    /// half a copy). A copy the hub still has (its delete after the move never done, a way back cut off) is deleted
    /// first (`clear_hub_copy`). Returns its configuration in the hub once the hub serves it (not saved: the caller
    /// switches the bridge, then removes the space with `remove`); the hub's copy deleted again when the hub won't
    /// serve it.
    pub async fn copy_back(
        &self,
        config: &Config,
        agent: &AgentConfig,
        http: &reqwest::Client,
    ) -> anyhow::Result<AgentConfig> {
        let Some(root) = agent.space.as_deref().filter(|s| !s.is_empty()).map(PathBuf::from) else {
            return Err(SpaceError(format!("{} has no space of its own", agent.name)).into());
        };
        let source = root.join("profiles").join(&agent.name);
        if !source.is_dir() {
            return Err(SpaceError("its space has no profile".into()).into());
        }
        let target = hub_profile(config, &agent.name);
        self.clear_hub_copy(config, &agent.name).await?;
        let profiles = target.parent().map(Path::to_path_buf).unwrap_or_default();
        std::fs::create_dir_all(&profiles)?;
        let staging = profiles.join(format!(".{}.bip-back", agent.name)); // a dot first: no profile id, never served
        if staging.exists() {
            std::fs::remove_dir_all(&staging)?;
        }
        let not_copied = &crate::hermes_copies::NOT_COPIED;
        let except: Vec<&'static str> =
            if crate::hermes_copies::in_memory(config) { not_copied.to_vec() } else { not_copied[1..].to_vec() };
        let profile_id = hub_profile_id(config, &agent.name);
        let hub_config = profiles.parent().map(|hub| hub.join("config.yaml")).unwrap_or_default();
        let (from, to) = (source.clone(), staging.clone());
        let copied = tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
            copy_profile_except(&from, &to, &except)?;
            hub_settings_again(&to, &hub_config)?; // its space's own settings out (SPACE_ONLY)
            Ok(rebind_api_sessions(&to, &profile_id)?)
        })
        .await?;
        let rebound = match copied {
            Ok(rebound) => rebound,
            Err(exc) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(exc);
            }
        };
        if rebound > 0 {
            tracing::info!(agent = %agent.name, conversations = rebound, "its API conversations made the hub's again");
        }
        let _ = std::fs::remove_file(tombstone(config, &agent.name));
        std::fs::rename(&staging, &target)?;
        let back = in_hub_again(config, agent);
        let served = if crate::agent_runtime::is_enabled(Some(config), &agent.name) {
            crate::agents_admin::ensure_rust_served(config, &back, false)
        } else {
            crate::agents_admin::wait_served_within(http, &back, false, config.spaces.served_within).await
        };
        if let Err(exc) = served {
            tracing::warn!(agent = %agent.name, error = %exc, "the hub did not serve the agent back: its copy deleted, it stays in its space");
            // Never a delete that waits (`forget_later`): the next try deletes it under the agent's lock
            // (`clear_hub_copy`), or the bridge's next start (own_space_back.rs `settle_journal`), the journal keeping
            // the agent while the copy is there (review 3 of 21/11, B1).
            if let Err(forget) = self.forget_in_hub(config, &agent.name).await {
                tracing::warn!(agent = %agent.name, error = %forget, "the hub's copy not deleted: at the next try");
            }
            return Err(SpaceError("the hub did not serve it".into()).into());
        }
        tracing::info!(agent = %agent.name, "agent copied back into the shared hub");
        Ok(back)
    }

    /// A copy of `agent` the hub has: deleted through Hermes (it stops serving it first), or removed when Hermes had
    /// already marked it deleted. Err when it is still there.
    pub async fn clear_hub_copy(&self, config: &Config, agent: &str) -> anyhow::Result<()> {
        let target = hub_profile(config, agent);
        if !target.exists() {
            return Ok(());
        }
        if tombstone(config, agent).exists() {
            std::fs::remove_dir_all(&target)?;
        } else if let Err(exc) = self.forget_in_hub(config, agent).await {
            tracing::warn!(agent = %agent, error = %exc, "the hub's copy of the agent not deleted");
        }
        if target.exists() {
            return Err(SpaceError("the hub still has a copy of this agent".into()).into());
        }
        Ok(())
    }

    /// A deleted agent's space: its gateway stopped, its folder gone.
    pub async fn remove(&self, config: &Config, agent: &AgentConfig) -> anyhow::Result<()> {
        let Some(space) = agent.space.as_deref().filter(|s| !s.is_empty()) else { return Ok(()) };
        if self.service(config, &agent.name, space, false).await.is_err() {
            tracing::warn!(agent = %agent.name, "space service not stopped");
        }
        let _ = std::fs::remove_dir_all(space);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lab of 03/12: a space's background results were held for good without a route of its listener to its agent.
    /// Written once, the person's own routes kept, ours for another agent replaced, nothing rewritten the second time.
    #[test]
    fn a_space_s_listener_is_routed_to_its_one_agent() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.yaml");
        std::fs::write(&file, "model:\n  default: glm\nprofile_routes:\n- name: bip-own-space\n  platform: api_server\n  profile: old\n- name: theirs\n  platform: telegram\n  profile: x\n  chat_id: '42'\n").unwrap();
        assert!(route_own_profile(dir.path(), "pour-les-queens").unwrap());
        let data = crate::profile_files::load(&file).unwrap();
        let Some(Yaml::Seq(routes)) = data.get("profile_routes") else { panic!("no routes: {data:?}") };
        let named = |n: &str| routes.iter().filter(|r| r.get("name").and_then(Yaml::as_str) == Some(n)).collect::<Vec<_>>();
        let [ours] = named(OWN_ROUTE)[..] else { panic!("one route of ours: {routes:?}") };
        assert_eq!(ours.get("platform").and_then(Yaml::as_str), Some("api_server"));
        assert_eq!(ours.get("profile").and_then(Yaml::as_str), Some("pour-les-queens"));
        assert_eq!(named("theirs").len(), 1, "the person's route kept");
        assert_eq!(data.get("model").and_then(|m| m.get("default")).and_then(Yaml::as_str), Some("glm"));
        assert!(!route_own_profile(dir.path(), "pour-les-queens").unwrap(), "nothing to write the second time");
        // a config without routes gets ours alone; an agent of the hub (no space) is never touched by route_all
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("config.yaml"), "gateway:\n  multiplex_profiles: true\n").unwrap();
        assert!(route_own_profile(other.path(), "vie").unwrap());
        let data = crate::profile_files::load(&other.path().join("config.yaml")).unwrap();
        assert!(matches!(data.get("profile_routes"), Some(Yaml::Seq(r)) if r.len() == 1));
    }

    /// Coordinator 21/11: an agent back in the hub has the hub's settings of an agent that never left, not its space's
    /// (`browser.backend: off` would cost Vie its browser where the hub's agents have Hermes' default).
    #[test]
    fn an_agent_back_in_the_hub_gets_the_hubs_settings_not_its_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, profile) = (dir.path().join("config.yaml"), dir.path().join("profiles/vie"));
        std::fs::create_dir_all(&profile).unwrap();
        let read = || crate::profile_files::load(&profile.join("config.yaml")).unwrap();
        let space = "terminal:\n  backend: docker\ngateway:\n  strict: true\nbrowser:\n  backend: 'off'\n  vault_only: true\n";
        // the hub's profile without them: taken out, the rest of their sections kept, an empty section gone
        std::fs::write(&hub, "model:\n  default: glm\n").unwrap();
        std::fs::write(profile.join("config.yaml"), space).unwrap();
        assert!(hub_settings_again(&profile, &hub).unwrap());
        let back = read();
        assert!(back.get("gateway").is_none(), "{back:?}");
        assert_eq!(back.get("browser").and_then(|b| b.get("backend")), None);
        assert_eq!(back.get("browser").and_then(|b| b.get("vault_only")), Some(&Yaml::Bool(true)));
        assert_eq!(back.get("terminal").and_then(|t| t.get("backend")).and_then(Yaml::as_str), Some("docker"));
        assert!(!hub_settings_again(&profile, &hub).unwrap()); // once
        // the hub's profile with them (the installer's « off » for a visible desktop): as the hub has them
        std::fs::write(&hub, "browser:\n  backend: camofox\ngateway:\n  strict: false\n").unwrap();
        std::fs::write(profile.join("config.yaml"), space).unwrap();
        hub_settings_again(&profile, &hub).unwrap();
        let back = read();
        assert_eq!(back.get("browser").and_then(|b| b.get("backend")).and_then(Yaml::as_str), Some("camofox"));
        assert_eq!(back.get("gateway").and_then(|g| g.get("strict")), Some(&Yaml::Bool(false)));
        // no hub profile file: as without them
        std::fs::write(profile.join("config.yaml"), space).unwrap();
        hub_settings_again(&profile, &dir.path().join("none.yaml")).unwrap();
        assert!(read().get("gateway").is_none());
    }

    #[test]
    fn the_hubs_api_conversations_become_the_spaces() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(rebind_api_sessions(dir.path(), "/space/profiles/coach").unwrap(), 0); // no database
        let conn = rusqlite::Connection::open(dir.path().join("state.db")).unwrap();
        conn.execute_batch("CREATE TABLE sessions (id TEXT)").unwrap();
        drop(conn);
        assert_eq!(rebind_api_sessions(dir.path(), "/space/profiles/coach").unwrap(), 0); // no Hermes table
        let conn = rusqlite::Connection::open(dir.path().join("state.db")).unwrap();
        conn.execute_batch("CREATE TABLE state_meta (key TEXT PRIMARY KEY, value TEXT)").unwrap();
        let receipt = |id: &str, home: &str| {
            serde_json::json!({"profile_id": home, "session_id": id, "route": "agent:main:api:dm",
                               "entry": {"session_id": id, "origin": {"profile": "coach"}}})
            .to_string()
        };
        let put = |key: String, value: String| {
            conn.execute("INSERT INTO state_meta VALUES (?1, ?2)", rusqlite::params![key, value]).unwrap();
        };
        put(format!("{API_BINDING_PREFIX}api_1"), receipt("api_1", "/hub/profiles/coach"));
        put(format!("{API_BINDING_PREFIX}api_2"), receipt("api_2", "/space/profiles/coach"));
        put("gateway.local_policy.v1:local-1".into(), receipt("local-1", "/hub/profiles/coach"));
        put(format!("{API_BINDING_PREFIX}api_3"), "not json".into());
        drop(conn);
        assert_eq!(rebind_api_sessions(dir.path(), "/space/profiles/coach").unwrap(), 1);
        let conn = rusqlite::Connection::open(dir.path().join("state.db")).unwrap();
        let value = |key: &str| -> serde_json::Value {
            let text: String =
                conn.query_row("SELECT value FROM state_meta WHERE key = ?1", [key], |r| r.get(0)).unwrap();
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
        };
        let moved = value(&format!("{API_BINDING_PREFIX}api_1"));
        assert_eq!(moved["profile_id"], "/space/profiles/coach");
        assert_eq!(moved["entry"]["origin"]["profile"], "coach"); // the rest as it was
        assert_eq!(value("gateway.local_policy.v1:local-1")["profile_id"], "/hub/profiles/coach"); // not an API one
        assert_eq!(rebind_api_sessions(dir.path(), "/space/profiles/coach").unwrap(), 0); // once
    }

    /// Investigation of 24/11 (bench 1.1, problem 10: Lumi and Iris mute after their move, 502 at every message, a
    /// bridge restart changes nothing). An agent that moved at its first secret (own_space.rs before 24/11; a project agent's move now) does so in the
    /// middle of a hub turn; its space's gateway starts and takes the next runtime epoch in the profile's database
    /// (Hermes `begin_runtime_epoch`: hub's + 1); once the hub turn ends, `finish` copies the hub's database over the
    /// space's (`resync_database`) and puts the hub's epoch back. From then on the space's Hermes refuses every turn
    /// (`POST /v1/runs` → 409 `stale_epoch`, hermes_state_runtime.py `_epoch`) until its gateway restarts. Reproduced on
    /// a lab of origin/main d37d74e5f and bench-1-1 7d80f6557 (aibox, Hermes 0.23.1). The copy must keep the runtime
    /// tables of the Hermes serving the target.
    #[test]
    fn red_a_resync_keeps_the_runtime_epoch_of_the_hermes_serving_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, space) = (dir.path().join("hub/profiles/lumi"), dir.path().join("space/profiles/lumi"));
        std::fs::create_dir_all(&hub).unwrap();
        std::fs::create_dir_all(&space).unwrap();
        // Hermes' tables, as 0.23.1 makes them (the columns the check reads)
        let make = |at: &Path, epoch: i64, instance: &str, said: &str| {
            let conn = rusqlite::Connection::open(at.join("state.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE runtime_epoch (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), epoch INTEGER NOT NULL, \
                 instance_id TEXT NOT NULL);
                 CREATE TABLE messages (session_id TEXT, content TEXT);",
            )
            .unwrap();
            conn.execute("INSERT INTO runtime_epoch VALUES (1, ?1, ?2)", rusqlite::params![epoch, instance]).unwrap();
            conn.execute("INSERT INTO messages VALUES ('api_1', ?1)", [said]).unwrap();
        };
        // the hub's gateway serves the profile at epoch 1; the space's, started on the move's first copy, at epoch 2
        make(&hub, 1, "hub-gateway", "the hub turn's end");
        make(&space, 2, "space-gateway", "before the hub turn ended");
        resync_database(&hub, &space, "/space/profiles/lumi").unwrap();
        let conn = rusqlite::Connection::open(space.join("state.db")).unwrap();
        let said: String = conn.query_row("SELECT content FROM messages", [], |r| r.get(0)).unwrap();
        assert_eq!(said, "the hub turn's end", "the hub turn's end copied into the space");
        let (epoch, instance): (i64, String) = conn
            .query_row("SELECT epoch, instance_id FROM runtime_epoch WHERE singleton = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(
            (epoch, instance.as_str()),
            (2, "space-gateway"),
            "the space's Hermes keeps its own epoch: with the hub's, it answers every turn 409 stale_epoch"
        );
    }

    /// Hermes' runtime tables as 0.23.1 makes them (the columns the checks read), one conversation, one turn's
    /// admission in `status`, the gateway at `epoch`.
    fn hermes_db(at: &Path, epoch: Option<(i64, &str)>, said: &str, status: &str) {
        std::fs::create_dir_all(at).unwrap();
        let conn = rusqlite::Connection::open(at.join("state.db")).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA journal_mode=WAL; {RUNTIME_EPOCH_TABLE}
             CREATE TABLE messages (session_id TEXT, content TEXT);
             CREATE TABLE session_admissions (admission_id TEXT, status TEXT, owner_epoch INTEGER);"
        ))
        .unwrap();
        if let Some((epoch, instance)) = epoch {
            conn.execute("INSERT INTO runtime_epoch VALUES (1, ?1, ?2)", rusqlite::params![epoch, instance]).unwrap();
        }
        conn.execute("INSERT INTO messages VALUES ('api_1', ?1)", [said]).unwrap();
        conn.execute("INSERT INTO session_admissions VALUES ('a1', ?1, 1)", [status]).unwrap();
    }

    fn read_db(at: &Path) -> (String, Option<(i64, String)>, String) {
        let conn = rusqlite::Connection::open(at.join("state.db")).unwrap();
        let said = conn.query_row("SELECT content FROM messages", [], |r| r.get(0)).unwrap();
        let status = conn.query_row("SELECT status FROM session_admissions", [], |r| r.get(0)).unwrap();
        (said, served_epoch(&at.join("state.db")).unwrap(), status)
    }

    /// The way back (agents_admin.rs `move_back_to_hub`, own_space_back.rs `finish`): the space's conversations copied
    /// into the hub once the hub's gateway adopted the agent's copy (its epoch then the next one): the hub keeps its own.
    /// The rest of the ledger is the source's: its turn's end (`terminal`), not the `unknown` the target's start made of
    /// it (which blocks that conversation).
    #[test]
    fn the_way_back_keeps_the_hub_s_runtime_epoch_and_takes_the_space_s_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let (space, hub) = (dir.path().join("space/profiles/lumi"), dir.path().join("hub/profiles/lumi"));
        hermes_db(&space, Some((7, "space-gateway")), "the space turn's end", "terminal");
        hermes_db(&hub, Some((8, "hub-gateway")), "before the space turn ended", "unknown");
        resync_database(&space, &hub, "/hub/profiles/lumi").unwrap();
        assert_eq!(
            read_db(&hub),
            ("the space turn's end".into(), Some((8, "hub-gateway".into())), "terminal".into())
        );
        let left: Vec<String> = std::fs::read_dir(&hub).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        assert!(!left.iter().any(|n| n.contains("bip-resync")), "{left:?}");
    }

    /// A target without a database, or whose database has no epoch: copied as before (the source's, whole).
    #[test]
    fn a_target_without_an_epoch_gets_the_source_s_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, space) = (dir.path().join("hub"), dir.path().join("space"));
        hermes_db(&hub, Some((3, "hub-gateway")), "said in the hub", "terminal");
        std::fs::create_dir_all(&space).unwrap();
        resync_database(&hub, &space, "/space").unwrap();
        assert_eq!(read_db(&space), ("said in the hub".into(), Some((3, "hub-gateway".into())), "terminal".into()));
        let other = dir.path().join("other");
        hermes_db(&other, None, "no gateway yet", "queued");
        resync_database(&hub, &other, "/other").unwrap();
        assert_eq!(read_db(&other), ("said in the hub".into(), Some((3, "hub-gateway".into())), "terminal".into()));
    }

    /// Lab of 24/11: the hub's lease on the conversation the agent moved from (`runtime/active_sessions.json`, held
    /// by the hub's gateway pid) went with it, and its space refused every turn there. A folder named so deeper in the
    /// profile (a skill's) is copied.
    #[test]
    fn a_profile_s_copy_leaves_its_gateway_s_live_state_out() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("hub/profiles/vie"), dir.path().join("space/profiles/vie"));
        std::fs::create_dir_all(from.join("runtime/bot_live_delivery")).unwrap();
        std::fs::write(from.join("runtime/active_sessions.json"), r#"{"entries": [{"pid": 1}]}"#).unwrap();
        std::fs::create_dir_all(from.join("skills/x/runtime")).unwrap();
        std::fs::write(from.join("skills/x/runtime/tool.py"), "print(1)").unwrap();
        std::fs::write(from.join("SOUL.md"), "Tu es Vie.").unwrap();
        copy_profile(&from, &to).unwrap();
        assert!(!to.join("runtime").exists());
        assert_eq!(std::fs::read_to_string(to.join("SOUL.md")).unwrap(), "Tu es Vie.");
        assert!(to.join("skills/x/runtime/tool.py").exists());
    }

    #[test]
    fn quoting_and_commands() {
        assert_eq!(shlex_quote("/opt/hermes"), "/opt/hermes");
        assert_eq!(shlex_quote("a b"), "'a b'");
        assert_eq!(shlex_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(shlex_quote(""), "''");
        assert_eq!(
            format_keys("start {agent} {home} {{x}}", &[("agent", "vie"), ("home", "'/a b'")]),
            "start vie '/a b' {x}"
        );
        let unit = systemd_unit("vie", "/opt/hermes", "/s/vie");
        assert!(unit.starts_with("[Unit]\nDescription=BipAgents space of vie (Hermes gateway)\n\n[Service]\nExecStart=/opt/hermes gateway run\n"));
        assert!(unit.ends_with("[Install]\nWantedBy=default.target\n"));
    }
}
