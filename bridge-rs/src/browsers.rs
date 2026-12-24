//! Each agent's visible browser: a real Chrome on a screen of its own, in a container of its own
//! (`browser/Containerfile`, image built by the installer).
//!
//! For an agent, this sets up:
//!
//! - its container, `bipagents-browser-<agent>`, run by a systemd user unit: its Chrome profile (cookies and logins) in
//!   `<browser root>/<agent>/profile`, nothing else of the host; a page it opens (file:// included) only ever sees this
//!   container. Started when the agent (or the person, in « Bureau ») uses it, stopped after `idle_minutes` unused
//!   (browser_mcp.py): a machine with several agents only holds the browsers in use; `idle_minutes = 0` keeps it running;
//! - two ports on 127.0.0.1, never published: Chrome's DevTools (Hermes' `browser.cdp_url`, so the vault fills in this
//!   browser), behind a secret of its own (`CDP_SECRET`), and the screen's VNC server, with a password of its own, which
//!   the bridge logs in to and relays to the app (« Bureau », behind Face ID; see desktop.py);
//! - in the agent's Hermes profile, the `stealth` MCP server (`podman exec -i <container> /opt/stealth/mcp.sh`: the
//!   server runs in the container, next to Chrome; behind browser_mcp.py, which starts it when used) and the skill that
//!   tells the agent how to use it.
//!
//! With `idle_minutes`, the container's unit and its Chrome profile folder are only written at the browser's first
//! use (bip-browser-mcp's first start, or the person's « Bureau »): an agent that never browses costs nothing, and
//! creating one is a few file writes.
//!
//! While it runs, the bridge watches it (browser_watchdog.rs): one that stopped answering, or burns CPU with nothing
//! going on, is restarted, its profile kept.
//!
//! Linux only: the screen is an X server in the container.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::agents_admin::pyyaml::{self, Yaml};
use crate::agents_admin::Run;
use crate::config::{AgentConfig, Config};

/// Python behaviours the browsers-places modules share (`str.strip()`, `shlex.quote`, `shutil.which`…).
#[path = "browsers_places/pyx.rs"]
pub mod pyx;

pub const GPU_FLAGS: [&str; 3] =
    ["--use-gl=angle", "--use-angle=vulkan", "--enable-features=Vulkan,VulkanFromANGLE,DefaultANGLEVulkan"];
/// browser/hold_gate.py: while it is there, the agent's browser tools wait.
pub const HOLD_FLAG: &str = "/tmp/bipagents-hold";
/// browser/entrypoint.sh: its screen is up.
pub const SCREEN: &str = "/tmp/.X11-unix/X99";
/// The MCP proxy Hermes runs for an agent's browser (Python: browser_mcp.py): the `bip-browser-mcp` binary.
pub const PROXY_BINARY: &str = "bip-browser-mcp";

/// The skill an agent with a browser gets (`skills/visible-browser/SKILL.md`, embedded).
pub fn skill() -> &'static str {
    crate::assets::text(&crate::assets::SKILLS, "visible-browser/SKILL.md").unwrap_or("")
}

/// Python's `BrowserError` (a `RuntimeError`): returned inside `anyhow::Error`, found with `downcast_ref`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct BrowserError(pub String);

/// The agent's browser container's name.
pub fn container(agent: &str) -> String {
    format!("bipagents-browser-{agent}")
}

/// A command run for its exit code only (stdout and stderr to /dev/null); -1 when it could not start.
pub type Exec = Arc<dyn Fn(Vec<String>) -> BoxFuture<'static, i32> + Send + Sync>;

/// `asyncio.create_subprocess_exec(*args, stdout=DEVNULL, stderr=DEVNULL)` then `wait()`.
pub fn default_exec() -> Exec {
    Arc::new(|args: Vec<String>| {
        Box::pin(async move {
            let Some((program, rest)) = args.split_first() else { return -1 };
            let status = tokio::process::Command::new(program)
                .args(rest)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await;
            match status {
                Ok(s) => s.code().unwrap_or(-1),
                Err(_) => -1,
            }
        })
    })
}

/// What browsers.py asks of the machine (Python's tests replace these: `platform.system`, `runtime`, `unit_path`,
/// `_free`, `asyncio.create_subprocess_exec`).
#[derive(Clone)]
pub struct Host {
    /// `platform.system()`: "Linux", "Darwin"…
    pub system: String,
    /// `runtime(config)`: podman or docker, found.
    pub runtime: Option<String>,
    /// Where the systemd user units go (`~/.config/systemd/user`).
    pub unit_dir: PathBuf,
    pub is_free: Arc<dyn Fn(u16) -> bool + Send + Sync>,
    pub exec: Exec,
}

/// `platform.system()`.
pub fn system() -> String {
    match std::env::consts::OS {
        "linux" => "Linux".into(),
        "macos" => "Darwin".into(),
        "windows" => "Windows".into(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// podman or docker (`[browser] runtime`, else the one found).
pub fn runtime(config: &Config) -> Option<String> {
    if !config.browser.runtime.is_empty() {
        return pyx::which(&config.browser.runtime);
    }
    pyx::which("podman").or_else(|| pyx::which("docker"))
}

impl Host {
    /// This machine.
    pub fn real(config: &Config) -> Host {
        Host {
            system: system(),
            runtime: runtime(config),
            unit_dir: pyx::home().join(".config").join("systemd").join("user"),
            is_free: Arc::new(free),
            exec: default_exec(),
        }
    }

    pub fn unit_path(&self, agent: &str) -> PathBuf {
        self.unit_dir.join(format!("{}.service", container(agent)))
    }
}

pub fn folder(config: &Config, agent: &str) -> PathBuf {
    PathBuf::from(&config.browser.root).join(agent)
}

// -- one browser per running task (Alex 19/11: several tasks of one agent truly in parallel) ---------------------------

/// A task's own browser's name (its folder, container, unit): `<agent>--<task id>`. Never an agent's name: `--` is
/// not in one (agent ids are lowercase letters, digits and single dashes).
pub fn task_browser(agent: &str, job: &str) -> String {
    format!("{agent}--{job}")
}

/// The agent a task's browser belongs to (`task_browser`'s name back), None for an agent's own.
pub fn task_browser_agent(name: &str) -> Option<&str> {
    name.split_once("--").map(|(agent, _)| agent).filter(|a| !a.is_empty())
}

/// The agent a browser's name belongs to: a task's browser's agent, else the name itself.
pub fn browser_owner(name: &str) -> &str {
    task_browser_agent(name).unwrap_or(name)
}

/// A task's browser counts as browsing for the person's view while its tools were used this long ago at most (each
/// call touches `busy`, and every 30 s of a long one: desktop_page.rs `WORKING_SECONDS`).
pub const TASK_SHOWN_SECONDS: u64 = 60;

/// How long ago `name`'s browser tools were last used (its `busy` file), None: never.
fn busy_age(config: &Config, name: &str) -> Option<Duration> {
    std::fs::metadata(folder(config, name).join("busy")).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok())
}

/// A call of `name`'s browser waits for the person's hand on a bot check now (browser_mcp.rs `HAND_WAIT_FILE`, believed
/// `HAND_WAIT_TRUSTED_SECONDS` at most).
pub fn waits_for_hand(config: &Config, name: &str) -> bool {
    std::fs::metadata(folder(config, name).join(crate::browser_mcp::HAND_WAIT_FILE))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(crate::browser_mcp::HAND_WAIT_TRUSTED_SECONDS))
}

/// The browser the person sees and takes over for `agent` from its conversation (Alex 09/12: « Prendre la main » on a
/// background task's browsing led into the task's own thread; one conversation, one browser in their view): one of
/// its browsers they hold now (its `HOLD_TOKEN`: the same one handed back), else the agent's own while it browses,
/// else the task's own browser whose tools were used last, within `TASK_SHOWN_SECONDS` (what they asked to look up:
/// until it is over, it may wait for them longer), else the agent's own.
pub fn shown_browser(config: &Config, agent: &str) -> String {
    let tasks: Vec<String> = std::fs::read_dir(&config.browser.root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| task_browser_agent(name) == Some(agent))
        .collect();
    if tasks.is_empty() || hold_token(config, agent).is_some() {
        return agent.to_string();
    }
    if let Some(held) = tasks.iter().find(|name| hold_token(config, name).is_some()) {
        return held.clone();
    }
    // a bot check waiting for their hand (the agent's own first): the browser « Prendre la main » is for
    if let Some(waiting) = waiting_task(config, agent, &tasks) {
        return waiting;
    }
    let window = Duration::from_secs(TASK_SHOWN_SECONDS);
    if busy_age(config, agent).is_some_and(|age| age < window) || crate::jobs::browses_now(config, agent) {
        return agent.to_string();
    }
    tasks
        .into_iter()
        .filter_map(|name| {
            let shown = |age: &Duration| *age < window || crate::jobs::browses_in_its_own(config, &name);
            busy_age(config, &name).filter(shown).map(|age| (age, name))
        })
        .min()
        .map(|(_, name)| name)
        .unwrap_or_else(|| agent.to_string())
}

/// A task browser of `agent`'s whose bot check waits for the person's hand, when the agent's own neither waits nor is
/// held (`tasks`: its task browsers' names).
fn waiting_task(config: &Config, agent: &str, tasks: &[String]) -> Option<String> {
    if waits_for_hand(config, agent) || hold_token(config, agent).is_some() {
        return None;
    }
    tasks.iter().find(|name| waits_for_hand(config, name)).cloned()
}

/// The browser the Bureau shows when nothing follows work in the background (desktop.rs `viewed_browser_for`): the agent's
/// own, unless a task's browser is already held from the top Bureau (D4, `bureau_held` — never a hold taken from the
/// conversation's `follow=1`, 09/12 decision) or a task's bot check waits for the hand there (review of 11/12: the
/// push says « Prends la main dans le Bureau »). Never diverts to a task's ephemeral browser while the agent's own is
/// held, paying, or waiting for « Je le taperai moi-même » / payment hand-over (B1).
pub fn bureau_browser(config: &Config, agent: &str) -> String {
    if hold_token(config, agent).is_some()
        || crate::card_pay::holding(agent)
        || crate::secrets::waiting_for_hand(agent)
        || crate::handover::waiting_for_browser(agent)
    {
        return agent.to_string();
    }
    let tasks: Vec<String> = std::fs::read_dir(&config.browser.root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| task_browser_agent(name) == Some(agent))
        .collect();
    if let Some(held) = tasks.iter().find(|name| bureau_held(config, name)) {
        return held.clone();
    }
    waiting_task(config, agent, &tasks).unwrap_or_else(|| agent.to_string())
}

/// Beside the agent's `busy`: which Hermes session (a task's run, patch 0028) uses which task browser's settings
/// (`{session: <its mcp.json>}`); bip-browser-mcp routes that session's calls there, the others to the agent's own.
pub const SESSIONS_FILE: &str = "sessions.json";

/// The settings of the task's own browser the current call comes from (`runs::CALL_SESSION` in the agent's
/// `SESSIONS_FILE`), None: the agent's own browser.
pub fn task_of_call(config: &Config, agent: &str) -> Option<PathBuf> {
    let session = crate::runs::CALL_SESSION.try_with(|s| s.clone()).ok().flatten()?;
    let map: Value = serde_json::from_str(&std::fs::read_to_string(sessions_path(config, agent)).ok()?).ok()?;
    Some(PathBuf::from(map.get(&session)?.as_str()?)).filter(|p| p.is_file())
}

fn sessions_path(config: &Config, agent: &str) -> PathBuf {
    folder(config, agent).join(SESSIONS_FILE)
}

fn edit_sessions(config: &Config, agent: &str, change: impl FnOnce(&mut serde_json::Map<String, Value>)) -> std::io::Result<()> {
    let _one = SETTINGS_WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = sessions_path(config, agent);
    let mut map = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    change(&mut map);
    let partial = path.with_extension("json.part");
    crate::py::write_with_mode(&partial.to_string_lossy(), Value::Object(map).to_string().as_bytes(), 0o600)?;
    std::fs::rename(&partial, &path)
}

/// A folder copied whole (a profile: its logins, its history), its locks left behind (Chrome's `Singleton*`).
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("Singleton") {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &to.join(&name))?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

/// What of a Chrome profile keeps its logins: its cookies (and their key, in « Local State »), saved logins, site
/// storage and preferences; never its caches, history or service workers (hundreds of MB, disk).
const LOGIN_PARTS: [&str; 10] = [
    "Local State",
    "Default/Preferences",
    "Default/Secure Preferences",
    "Default/Cookies",
    "Default/Network",
    "Default/Login Data",
    "Default/Login Data For Account",
    "Default/Web Data",
    "Default/Local Storage",
    "Default/Session Storage",
];

/// The agent's profile's logins (`LOGIN_PARTS`) copied into a task's own profile.
fn copy_logins(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to.join("Default"))?;
    for part in LOGIN_PARTS {
        let source = from.join(part);
        if source.is_dir() {
            copy_tree(&source, &to.join(part))?;
        } else if source.is_file() {
            std::fs::copy(&source, to.join(part))?;
        }
    }
    Ok(())
}

/// What Chrome downloads by itself into a profile that has none of it, in its first five minutes: its Safe Browsing
/// lists (8.8 MB), the revoked certificates' list and its package (9.3 MB), the abusive-ads filter, the spelling
/// dictionary (1 MB), its two default extensions and the variations' seed. A task's own profile was new each time, so
/// each task's Chrome fetched it all again while the task browsed: 18 MB and about 2 s of CPU (lab of 15/12 on a CX23,
/// Chrome 159: 19.5 MB received in five minutes with the logins alone, 1.2 MB with these; ALLEGEMENT-FABLE.md).
/// Nothing a site reads: the task's Chrome is its agent's a little older, and checks each list as at any start.
const CHROME_DATA_PARTS: [&str; 13] = [
    "Safe Browsing",
    "CertificateRevocation",
    "Subresource Filter",
    "Dictionaries",
    "component_crx_cache",
    "extensions_crx_cache",
    "Default/Extensions",
    "Default/Extension State",
    "Default/Extension Rules",
    "Default/Extension Scripts",
    "VariationsSeedV2",
    "VariationsSafeSeedV2",
    "Variations",
];

/// The agent's Chrome's own downloads (`CHROME_DATA_PARTS`) copied into a task's profile, each part whole or not at
/// all: one that can't be copied (the agent's Chrome is replacing a file of it right now) is left out, and the task's
/// Chrome downloads that one as it did before. Never an error: the task's browser needs none of it to start.
fn copy_chrome_data(from: &Path, to: &Path) {
    for part in CHROME_DATA_PARTS {
        let (source, target) = (from.join(part), to.join(part));
        let copied = if source.is_dir() {
            copy_tree(&source, &target)
        } else if source.is_file() {
            std::fs::copy(&source, &target).map(|_| ())
        } else {
            continue;
        };
        if let Err(exc) = copied {
            tracing::info!(part = %part, error = %exc, "Chrome's own data not copied to a task's profile: it fetches it");
            let _ = if target.is_dir() { std::fs::remove_dir_all(&target) } else { std::fs::remove_file(&target) };
        }
    }
}

/// The task `job` of `agent` (its Hermes session `session`) gets a browser of its own when the agent has one: its
/// folder (a copy of the agent's profile, logins included; its DevTools secret, VNC password, ports, downloads
/// policy, the agent's sites for sending), its settings for bip-browser-mcp (its container started at its first use,
/// its unit written then) and the session announced in the agent's `SESSIONS_FILE`. None: the agent has no browser.
/// A task of `agent` gets a browser of its own: the agent has one, started when used (`on_demand`, bip-browser-mcp
/// routes the task's calls).
pub fn gives_task_browsers(config: &Config, agent: &str) -> bool {
    ports_of(config, agent).is_some() && on_demand(config) && hermes_says_call_session(config)
}

/// The Hermes this bridge runs says each MCP call's session (patch 0028): without it the task's calls can't be told
/// from the agent's (bip-browser-mcp routes by session), so a task browses in the agent's browser as before. Read
/// from its code once: `[hermes] root` (a shared Hermes), else `<hermes home>/hermes-agent` (the official install's
/// folder, a self-install's own Hermes); no code found here: yes. The file is `tools/mcp/handlers.py` since Hermes
/// v0.23.6, `tools/mcp_tool_handlers.py` before (a place mid-wave runs either).
pub fn hermes_says_call_session(config: &Config) -> bool {
    static KNOWN: std::sync::Mutex<Option<(PathBuf, bool)>> = std::sync::Mutex::new(None);
    let root = match config.hermes.root.trim() {
        "" if config.hermes.home.trim().is_empty() => return true,
        "" => Path::new(config.hermes.home.trim()).join("hermes-agent"),
        root => PathBuf::from(root),
    };
    let tools = root.join("tools");
    let code = [tools.join("mcp").join("handlers.py"), tools.join("mcp_tool_handlers.py")]
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| tools.join("mcp").join("handlers.py"));
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, says)) = known.as_ref().filter(|(seen, _)| *seen == code) {
        return *says;
    }
    let says = std::fs::read_to_string(&code).map(|text| text.contains("hermes-agent/session_id")).unwrap_or(true);
    if !says {
        tracing::info!(code = %code.display(), "Hermes without the call's session (patch 0028): tasks use their agent's browser");
    }
    *known = Some((code, says));
    says
}

pub fn setup_task(config: &Config, agent: &str, job: &str, session: &str) -> anyhow::Result<Option<PathBuf>> {
    if !gives_task_browsers(config, agent) {
        return Ok(None);
    }
    let parent = folder(config, agent);
    // the engine the agent's own browser runs with (its settings), else this machine's
    let engine = std::fs::read_to_string(parent.join("mcp.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["server"][0].as_str().map(str::to_string))
        .or_else(|| runtime(config))
        .ok_or_else(|| BrowserError("no container runtime for a task's browser".into()))?;
    let id = task_browser(agent, job);
    let place = folder(config, &id);
    std::fs::create_dir_all(&place)?;
    crate::py::chmod(&place.to_string_lossy(), 0o700)?;
    // ports picked and written under one lock, before the profile's copy: two tasks set up at once never share them
    let ports = {
        let _one = PORTS_PICKING.lock().unwrap_or_else(|e| e.into_inner());
        match ports_of(config, &id) {
            Some(p) if !p.is_empty() => p,
            _ => {
                let picked = pick_ports(config, &free)?;
                write_ports(&place, &picked)?;
                picked
            }
        }
    };
    if !place.join("profile").exists() {
        copy_logins(&parent.join("profile"), &place.join("profile"))?;
        if config.browser.lean_start {
            copy_chrome_data(&parent.join("profile"), &place.join("profile"));
        }
    }
    write_downloads_policy(&place)?;
    let password = place.join("vnc.pass");
    if !password.exists() {
        std::fs::write(&password, format!("{}\n", vnc_password()))?;
    }
    crate::py::chmod(&password.to_string_lossy(), 0o600)?;
    ensure_cdp_secret(&place)?;
    // through the agents' proxy as the agent's own browser is (send_guard.rs): its address in the proxy's policy,
    // as the agent's (`browsers_map`), before it ever starts
    let egress = crate::send_guard::browser_egress(config, &engine, ports.get("cdp").copied().unwrap_or(0));
    if egress.is_some() {
        crate::sandbox_sites::ensure_agent(config, agent)?;
    }
    let text = systemd_unit(&id, &engine, &run_args(config, &id, &ports, &engine, gpu_available(config), egress.as_ref()));
    let unit = Host::real(config).unit_path(&id);
    let systemctl = pyx::which("systemctl").unwrap_or_else(|| "systemctl".into());
    let mut settings = proxy_config(config, &id, &engine, &ports);
    settings["unit"] = json!({"path": unit.to_string_lossy(), "text": text});
    settings["profile"] = json!(place.join("profile").to_string_lossy());
    settings["reload"] = json!([systemctl, "--user", "daemon-reload"]);
    settings["task"] = json!({"agent": agent, "job": job});
    // the phone exit's hub knows the agent, never its task's browser: `proxy_config` named it `<agent>--<job>`, so in
    // a background task WHY found no reason, ASK made no card (« not the person's own ») and STATE never saw the
    // « Oui » (Alex's Vinted job, 04/12)
    settings["agent"] = json!(agent);
    let path = place.join("mcp.json");
    {
        let _one = SETTINGS_WRITING.lock().unwrap_or_else(|e| e.into_inner());
        write_proxy_settings(&path, &settings)?;
    }
    let shown = path.to_string_lossy().into_owned();
    edit_sessions(config, agent, |map| {
        map.insert(session.to_string(), json!(shown));
    })?;
    tracing::info!(agent = %agent, job = %job, cdp = ports.get("cdp").copied().unwrap_or(0), "a task's own browser set up");
    Ok(Some(path))
}

/// Held from `pick_ports` to the `ports.json` written (a task's browser set up, an agent's): no two browsers pick the
/// same free ports.
pub static PORTS_PICKING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write_ports(place: &Path, ports: &IndexMap<String, u16>) -> std::io::Result<()> {
    let value = Value::Object(ports.iter().map(|(k, v)| (k.clone(), json!(v))).collect());
    std::fs::write(place.join("ports.json"), format!("{}\n", crate::py::dumps(&value)))
}

/// The task's browser gone with it (done, failed, forgotten): its container stopped, its unit removed, what it
/// downloaded moved to the agent's downloads (`/telechargements`), its folder deleted, its session forgotten.
pub async fn remove_task(config: &Config, agent: &str, job: &str) {
    let id = task_browser(agent, job);
    let place = folder(config, &id);
    if !place.exists() {
        return;
    }
    let exec = default_exec();
    let unit = Host::real(config).unit_path(&id);
    exec(args(&["systemctl", "--user", "stop", &container(&id)])).await;
    if unit.exists() {
        let _ = std::fs::remove_file(&unit);
        exec(args(&["systemctl", "--user", "daemon-reload"])).await;
    }
    let downloads = downloads_dir(config, &id);
    if let Ok(entries) = std::fs::read_dir(&downloads) {
        let to = downloads_dir(config, agent);
        let _ = std::fs::create_dir_all(&to);
        for entry in entries.flatten() {
            let _ = std::fs::rename(entry.path(), to.join(entry.file_name()));
        }
    }
    let shown = place.join("mcp.json").to_string_lossy().into_owned();
    let _ = edit_sessions(config, agent, |map| map.retain(|_, v| v.as_str() != Some(shown.as_str())));
    if let Err(exc) = std::fs::remove_dir_all(&place) {
        tracing::warn!(agent = %agent, job = %job, error = %exc, "a task's browser folder not removed");
    }
    // its address out of the proxy's policy
    if crate::send_guard::browser_routed(config) {
        let _ = crate::sandbox_sites::ensure_policy(config);
    }
    tracing::info!(agent = %agent, job = %job, "a task's own browser removed");
}

/// Where the agent finds what its browser downloaded (sent_files.rs, service_files.rs): `/telechargements/<name>`.
pub const DOWNLOADS: &str = "/telechargements";
/// Chrome's download folder in the container: inside its profile, so it is on this machine (and kept between starts).
pub const DOWNLOADS_IN_CONTAINER: &str = "/home/bip/profile/Downloads";
/// Chrome's managed policies (Chrome, and Chromium on ARM): the image's own file stays, this one is added.
const POLICY_DIRS: [&str; 2] = ["/etc/opt/chrome/policies/managed", "/etc/chromium/policies/managed"];
const POLICY_NAME: &str = "bipagents-downloads.json";
/// Downloads kept so long (the agent hands them over within its task).
pub const DOWNLOADS_KEPT_DAYS: u64 = 30;

/// Where `/telechargements` is for the current call: the task's own browser's downloads first (moved to the agent's
/// at the task's end, `remove_task`), then the agent's.
pub fn downloads_dirs(config: &Config, agent: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(own) = task_of_call(config, agent).and_then(|settings| settings.parent().map(Path::to_path_buf)) {
        out.push(own.join("profile").join("Downloads"));
    }
    out.push(downloads_dir(config, agent));
    out
}

/// The agent's browser downloads on this machine.
pub fn downloads_dir(config: &Config, agent: &str) -> PathBuf {
    folder(config, agent).join("profile").join("Downloads")
}

/// The policy that sends every download to `DOWNLOADS_IN_CONTAINER` without asking where (no dialog the agent can't
/// see): outside the profile, which the container writes in, mounted read-only.
pub fn downloads_policy(place: &Path) -> PathBuf {
    place.join("policies").join(POLICY_NAME)
}

/// Write the managed policies before mounting them. Keep the existing filename for installed units.
/// Chrome 159 ignores the old WebRTC switch. Only this policy mode forbids direct UDP even on the
/// public interface. With the agents' HTTP proxy, WebRTC must use proxied TCP or fail.
pub fn write_downloads_policy(place: &Path) -> std::io::Result<()> {
    let path = downloads_policy(place);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = format!(
        "{}\n",
        // a portal's second invoice is not held back by « download multiple files? » (nobody would see it).
        // Chrome's optional components (~80 MB per agent that browses, agents-tidy.md; downloaded while the agent
        // browses): no on-device AI model, no component updates (its text-to-speech engine…; Chrome keeps updating
        // the ones its security needs, CRLSet and Safe Browsing), no translation offers. With OPTIONAL_OFF.
        json!({"DownloadDirectory": DOWNLOADS_IN_CONTAINER, "PromptForDownloadLocation": false,
               "DefaultAutomaticDownloadsSetting": 1, "GenAILocalFoundationalModelSettings": 1,
               "ComponentUpdatesEnabled": false, "TranslateEnabled": false,
               "WebRtcIPHandling": "disable_non_proxied_udp"})
    );
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
        std::fs::write(&path, text)?;
    }
    Ok(())
}

/// The two `-v` arguments that mount the downloads policy (`run_args`).
fn policy_mounts(place: &Path) -> [String; 4] {
    let policy = downloads_policy(place).to_string_lossy().into_owned();
    [
        "-v".into(),
        format!("{policy}:{}/{POLICY_NAME}:ro,Z", POLICY_DIRS[0]),
        "-v".into(),
        format!("{policy}:{}/{POLICY_NAME}:ro,Z", POLICY_DIRS[1]),
    ]
}

/// A unit's text with the downloads policy mounted next to the DevTools secret (a unit written before the policy
/// existed); None when it has it already or has no such mount to follow.
pub fn with_policy_mounts(text: &str, place: &Path) -> Option<String> {
    if text.contains(POLICY_NAME) {
        return None;
    }
    let anchor = format!(":{CDP_SECRET_MOUNT}:ro,Z");
    let at = text.find(&anchor)? + anchor.len();
    let insert = format!(" {}", pyx::shlex_join(&policy_mounts(place)));
    Some(format!("{}{insert}{}", &text[..at], &text[at..]))
}

/// A unit's text with `SuccessExitStatus=143` (a unit written before it); None when it has it already or has no
/// `[Service]` section.
pub fn with_success_status(text: &str) -> Option<String> {
    if text.lines().any(|l| l.trim_start().starts_with("SuccessExitStatus=")) {
        return None;
    }
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|l| l.trim() == "[Service]")?;
    // the section's end: the next section, else the last line
    let end = lines[start + 1..].iter().position(|l| l.trim_start().starts_with('[')).map_or(lines.len(), |i| start + 1 + i);
    // after the section's last line that says something
    let at = (start + 1..end).rev().find(|&i| !lines[i].trim().is_empty()).map_or(start + 1, |i| i + 1);
    let mut out: Vec<&str> = lines[..at].to_vec();
    out.push(SUCCESS_EXIT);
    out.extend_from_slice(&lines[at..]);
    let mut text_out = out.join("\n");
    if text.ends_with('\n') {
        text_out.push('\n');
    }
    Some(text_out)
}

/// The SIGTERM of `podman stop` (the bridge stopping a browser nobody uses, `ExecStop`): the container's 143 is a
/// success, not « failed » (27/11, Alex's aibox: every browser unit failed with `ExecMainStatus=143`).
const SUCCESS_EXIT: &str = "SuccessExitStatus=143";

const SOFTWARE_COMPOSITING: &str = "--disable-gpu-compositing";
const PROBE_VULKAN: &str = "BIP_PROBE_VULKAN=1";

/// Without a device in the container, Chrome can only emulate a GPU. With a device, let the
/// launcher check what ANGLE can actually use inside the container (drivers, permissions).
fn configure_compositing(args: &mut Vec<String>, enabled: bool) {
    let Some(index) = args.iter().position(|a| a.starts_with("STEALTH_BROWSER_ARGS=")) else { return };
    let gpu = args.windows(2).any(|pair| pair == ["--device", "/dev/dri"]);
    let flags = &mut args[index];
    let disable = enabled && !gpu;
    if disable != flags.split(';').any(|f| f == SOFTWARE_COMPOSITING) {
        if disable {
            flags.push(';');
            flags.push_str(SOFTWARE_COMPOSITING);
        } else {
            *flags = flags.split(';').filter(|f| *f != SOFTWARE_COMPOSITING).collect::<Vec<_>>().join(";");
        }
    }
    let probe = args.windows(2).position(|pair| pair == ["-e", PROBE_VULKAN]);
    match (enabled && gpu, probe) {
        (true, None) => {
            args.splice(index + 1..index + 1, ["-e".into(), PROBE_VULKAN.into()]);
        }
        (false, Some(i)) => {
            args.drain(i..i + 2);
        }
        _ => {}
    }
}

/// The page Chrome opens on with `[browser] lean_start` (the default): an empty one. Without it Chrome opens « Nouvel
/// onglet », whose Google bar loads in two more processes just as the agent's first page does, then keeps the screen
/// repainting. Lab of 15/12 on a CX23 with the places' Chrome 159: 34 MB and 1.5 s of CPU less in the first 30 s,
/// the bridge's first call answered 0.4 s sooner, 2.6 s of CPU less over the next four minutes left idle. What a
/// page can read is the same either way (`history.length` is 2 on the first site in both; ALLEGEMENT-FABLE.md).
const START_PAGE: &str = "about:blank";

/// A bare address among Chrome's arguments is the page it opens: the launcher passes STEALTH_BROWSER_ARGS as they are
/// (browser/open_browser.sh), so this needs no new image.
fn configure_start(args: &mut [String], lean: bool) {
    let Some(flags) = args.iter_mut().find(|a| a.starts_with("STEALTH_BROWSER_ARGS=")) else { return };
    if lean != flags.split(';').any(|f| f == START_PAGE) {
        if lean {
            flags.push(';');
            flags.push_str(START_PAGE);
        } else {
            *flags = flags.split(';').filter(|f| *f != START_PAGE).collect::<Vec<_>>().join(";");
        }
    }
}

fn refresh_browser_environment(args: &mut [String], config: &Config) {
    let (lang, tz) = browser_locale(config);
    // Only the environment of the generated command changes. Keep the existing proxy and mounts.
    for arg in args {
        if let Some(flags) = arg.strip_prefix("STEALTH_BROWSER_ARGS=") {
            let mut out = Vec::new();
            for flag in flags.split(';') {
                // Older units still carry the switch superseded by the managed policy.
                if flag == "--force-webrtc-ip-handling-policy=disable_non_proxied_udp" {
                    continue;
                }
                if flag.starts_with("--accept-lang=") {
                    out.extend(language_flags(&lang));
                } else if !flag.starts_with("--lang=") {
                    out.push(flag.to_owned());
                }
            }
            *arg = format!("STEALTH_BROWSER_ARGS={}", out.join(";"));
        } else if arg.starts_with("TZ=") {
            *arg = format!("TZ={tz}");
        } else if arg.starts_with("STEALTH_TIMEZONE=") {
            *arg = format!("STEALTH_TIMEZONE={tz}");
        } else if arg.starts_with("LANG=") {
            *arg = format!("LANG={}.UTF-8", lang.replace('-', "_"));
        } else if arg.starts_with("LANGUAGE=") {
            *arg = format!("LANGUAGE={}:{}", lang.replace('-', "_"), first_part(&lang));
        }
    }
}

/// Update only bridge-generated command lines. Preserve hand-edited units and unrelated settings.
fn with_browser_settings(text: &str, config: &Config) -> Option<String> {
    let line = text.lines().find_map(|line| line.strip_prefix("ExecStart="))?;
    let mut args = shlex::split(line)?;
    if pyx::shlex_join(&args) != line || !args.iter().any(|a| a.starts_with("STEALTH_BROWSER_ARGS=")) {
        return None;
    }
    refresh_browser_environment(&mut args, config);
    configure_compositing(&mut args, config.browser.software_compositing);
    configure_start(&mut args, config.browser.lean_start);
    let updated = pyx::shlex_join(&args);
    (updated != line).then(|| text.replacen(&format!("ExecStart={line}"), &format!("ExecStart={updated}"), 1))
}

fn unit_refreshed(config: &Config, text: &str, place: &Path) -> Option<String> {
    let mounted = with_policy_mounts(text, place);
    let status = with_success_status(mounted.as_deref().unwrap_or(text)).or(mounted);
    with_browser_settings(status.as_deref().unwrap_or(text), config).or(status)
}

/// Refresh the installed unit and the one the MCP proxy writes at first use. A running
/// container keeps its settings until it stops. Return whether systemd needs to reload.
pub fn refresh_downloads(config: &Config, agent: &str) -> bool {
    let place = folder(config, agent);
    if !place.is_dir() {
        return false;
    }
    if let Err(exc) = write_downloads_policy(&place) {
        tracing::warn!(agent = %agent, error = %exc, "browser downloads policy not written");
        return false;
    }
    let mut changed = false;
    let unit = Host::real(config).unit_path(agent);
    if let Some(text) = std::fs::read_to_string(&unit).ok().and_then(|t| unit_refreshed(config, &t, &place)) {
        // whole or not at all (a cut while writing would leave a unit half written)
        changed = crate::profile_files::write_atomic_keeping_owner(&unit, text.as_bytes()).is_ok();
    }
    // one writer of mcp.json at a time (`edit_proxy_settings`: the phone exit's and the guard's keys are written too)
    let _ = edit_proxy_settings(config, agent, |settings| {
        let text = settings.get("unit").and_then(|u| u.get("text")).and_then(Value::as_str).map(str::to_string);
        let Some(patched) = text.and_then(|t| unit_refreshed(config, &t, &place)) else { return false };
        match settings.get_mut("unit") {
            Some(Value::Object(unit)) => {
                unit.insert("text".into(), json!(patched));
                true
            }
            _ => false,
        }
    });
    if changed {
        tracing::info!(agent = %agent, "browser settings updated for the next start");
    }
    changed
}

/// One writer at a time of the agents' `mcp.json` at the bridge's start (`refresh_proxy_settings`, phone_exit.rs): two
/// sweeps reading then writing the same file would lose each other's keys.
static SETTINGS_WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The agent's `mcp.json` (bip-browser-mcp's settings) changed by `edit` (true: something changed, written then),
/// under `SETTINGS_WRITING`. False when there is none or nothing changed.
pub fn edit_proxy_settings(
    config: &Config,
    agent: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>) -> bool,
) -> std::io::Result<bool> {
    let _one = SETTINGS_WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = folder(config, agent).join("mcp.json");
    let Some(Value::Object(mut settings)) =
        std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Ok(false);
    };
    if !edit(&mut settings) {
        return Ok(false);
    }
    write_proxy_settings(&path, &Value::Object(settings)).map(|()| true)
}

/// `mcp.json` written whole or not at all (a file beside it, then renamed: the installer's night refresh writes it the
/// same way), keeping its mode (third review of card-guards, 14/11).
fn write_proxy_settings(path: &Path, settings: &Value) -> std::io::Result<()> {
    let body = format!("{}\n", crate::py::Dumps::new().indent(2).dumps(settings));
    let partial = path.with_file_name("mcp.json.part");
    std::fs::write(&partial, body)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&partial, meta.permissions());
    }
    std::fs::rename(&partial, path)
}

/// A browser set up before the guard's own world (card-guards, 14/11): its `mcp.json` given the DevTools secret's
/// file and where the agent's scripts are written down, as `proxy_config` writes them now (second review of 14/11:
/// without them the guard looked through the page's own world on every browser set up before). The proxy reads them
/// at its next start (after an update: `stale_proxies`). Whether it changed.
pub fn refresh_proxy_settings(config: &Config, agent: &str) -> bool {
    let place = folder(config, agent);
    let wanted = [
        ("site_memory", crate::site_memory::directory(config).to_string_lossy().to_string()),
        ("cdp_secret_file", place.join(CDP_SECRET).to_string_lossy().to_string()),
        ("scripts", place.join(crate::browser_mcp::SCRIPTS_FILE).to_string_lossy().to_string()),
    ];
    let edited = edit_proxy_settings(config, agent, |settings| {
        let mut changed = false;
        for (key, value) in &wanted {
            if settings.get(*key).and_then(Value::as_str) != Some(value.as_str()) {
                settings.insert(key.to_string(), json!(value));
                changed = true;
            }
        }
        changed
    });
    match edited {
        Ok(changed) => {
            if changed {
                tracing::info!(agent = %agent, "browser: its guard given the DevTools secret (from its proxy's next start)");
            }
            changed
        }
        Err(exc) => {
            tracing::warn!(agent = %agent, error = %exc, "browser: the guard's settings not brought up to date");
            false
        }
    }
}

/// At the bridge's start, Hermes or not: `refresh_proxy_settings` for every agent with a browser here, the spare ones
/// and the abandoned ones the hub's gateway still serves too (as `stale_proxies` looks at them).
pub fn refresh_all_proxy_settings(config: &Config) {
    let mut served: Vec<String> = config.agents.values().map(|a| a.name.clone()).collect();
    served.extend(crate::agent_pool::spares(config).into_iter().map(|s| s.id));
    served.extend(crate::agent_pool::abandoned(config));
    for name in served {
        refresh_proxy_settings(config, &name);
    }
}

/// The latest finished downloads, as the agent sees them (« /telechargements/x.pdf (34 KB) »); older than
/// `DOWNLOADS_KEPT_DAYS` removed on the way. Never through a link.
pub fn recent_downloads(config: &Config, agent: &str, n: usize) -> Vec<String> {
    let keep = Duration::from_secs(DOWNLOADS_KEPT_DAYS * 86400);
    let mut files: Vec<(std::time::SystemTime, String, u64)> = Vec::new();
    let entries = downloads_dirs(config, agent).into_iter().filter_map(|dir| std::fs::read_dir(dir).ok()).flatten();
    for entry in entries.flatten() {
        let Ok(meta) = entry.path().symlink_metadata() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !meta.is_file() || name.starts_with('.') || name.ends_with(".crdownload") {
            continue;
        }
        let at = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        if at.elapsed().is_ok_and(|age| age > keep) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        files.push((at, name, meta.len()));
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files
        .into_iter()
        .take(n)
        .map(|(_, name, size)| format!("{DOWNLOADS}/{name} ({} KB)", size.div_ceil(1024)))
        .collect()
}

pub fn on_demand(config: &Config) -> bool {
    config.browser.idle_minutes > 0
}

/// `Path.touch()`: made if missing, its time set to now.
fn touch(path: &Path) -> std::io::Result<()> {
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    file.set_modified(std::time::SystemTime::now())
}

/// `vault_login` typed an identifier that looks like a card's number into a field of `origin` (the frame's): written
/// down for the agent's bip-browser-mcp (`browser_mcp::VAULT_TYPED_FILE`, beside `busy`), whose card checks then
/// leave that exact value alone in that origin's fields for a while instead of emptying it. Only its hash is kept.
pub fn vault_typed(config: &Config, agent: &str, origin: &str, identifier: &str) {
    let path = folder(config, agent).join(crate::browser_mcp::VAULT_TYPED_FILE);
    let now = crate::py::time_time();
    let mut rows: Vec<Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.get("t").and_then(Value::as_f64).is_some_and(|t| now - t < crate::browser_mcp::VAULT_TYPED_SECONDS))
        .collect();
    rows.push(json!({"o": origin, "h": crate::browser_mcp::guard_hash(identifier), "t": now}));
    let rows = &rows[rows.len().saturating_sub(20)..];
    let partial = path.with_file_name(format!("{}.part", crate::browser_mcp::VAULT_TYPED_FILE));
    let body = Value::Array(rows.to_vec()).to_string();
    let written = crate::py::write_with_mode(&partial.to_string_lossy(), body.as_bytes(), 0o600)
        .and_then(|()| crate::py::chmod(&partial.to_string_lossy(), 0o600))
        .and_then(|()| std::fs::rename(&partial, &path));
    if let Err(exc) = written {
        tracing::warn!(agent = %agent, error = %exc, "vault login: the browser's card checks not told of the identifier typed");
    }
}

/// The links of a mail `agent` just read (`text`, mail_read's answer): written down for its bip-browser-mcp
/// (`browser_mcp::SEEN_LINKS_FILE`, beside `busy`, digests only), whose quick check then lets the agent open them as the
/// mail's own (review 09/12: click tracking carries long encoded blobs, a magic link a token). The newest 500 kept,
/// for 30 minutes.
pub fn seen_links(config: &Config, agent: &str, text: &str) {
    let keys = crate::send_check::links_in(text);
    if keys.is_empty() || !config.browser.enabled {
        return;
    }
    // the agent's browser and its tasks' own (`task_browser`), those set up
    let root = PathBuf::from(&config.browser.root);
    let prefix = format!("{agent}--");
    let folders: Vec<PathBuf> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n == agent || n.starts_with(&prefix)))
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    for dir in folders {
        write_seen(agent, &dir.join(crate::browser_mcp::SEEN_LINKS_FILE), &keys);
    }
}

/// One `write_seen` at a time in the bridge: two mails read together (parallel reads, rv 15/12 R2) each read, extend
/// and replace the same file, and the slower one used to drop the other's links, which the browser then refused.
static SEEN_WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write_seen(agent: &str, path: &Path, keys: &[String]) {
    let _one_writer = SEEN_WRITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = crate::py::time_time();
    let mut rows: Vec<Value> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.get("t").and_then(Value::as_f64).is_some_and(|t| now - t < crate::browser_mcp::SEEN_LINKS_SECONDS))
        .collect();
    rows.extend(keys.iter().map(|k| json!({"k": k, "t": now})));
    let rows = &rows[rows.len().saturating_sub(500)..];
    let partial = path.with_file_name(format!("{}.part", crate::browser_mcp::SEEN_LINKS_FILE));
    let body = Value::Array(rows.to_vec()).to_string();
    let written = crate::py::write_with_mode(&partial.to_string_lossy(), body.as_bytes(), 0o600)
        .and_then(|()| std::fs::rename(&partial, path));
    if let Err(exc) = written {
        tracing::warn!(agent = %agent, error = %exc, "the browser's quick check not told of a mail's links");
    }
}

/// Each agent's `vault_typed` file once its 30 minutes are over: removed (review R6), at the bridge's start and with
/// each sweep of leftover holds (card_pay.rs `end_stale_holds_forever`). How many.
pub fn tidy_vault_typed(config: &Config) -> usize {
    let now = crate::py::time_time();
    config
        .agents
        .values()
        .filter(|a| {
            crate::browser_mcp::drop_stale_vault_typed(&folder(config, &a.name).join(crate::browser_mcp::VAULT_TYPED_FILE), now)
        })
        .count()
}

/// The bridge acts in the agent's browser (a payment's page, a vault fill, a terms box): not stopped for
/// `idle_minutes` from now, and an action for the watchdog (`browser_mcp::ACTED_FILE`, browser_watchdog.rs).
pub fn busy(config: &Config, agent: &str) {
    let place = folder(config, agent);
    let _ = touch(&place.join("busy"));
    let _ = touch(&place.join(crate::browser_mcp::ACTED_FILE));
}

/// When the person last watched each agent's browser (a frame of its page or of its desktop sent to the app), by its
/// name: monotonic seconds.
static WATCHED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, f64>>> =
    std::sync::LazyLock::new(Default::default);

/// The person watches the agent's desktop (« Bureau »): not stopped for `idle_minutes` from now, and the watchdog
/// leaves its CPU alone meanwhile (the frames sent cost some: browser_watchdog.rs). Not an action: a browser that
/// stopped answering is restarted even while watched.
pub fn watched(config: &Config, agent: &str) {
    let _ = touch(&folder(config, agent).join("busy"));
    WATCHED.lock().unwrap_or_else(|e| e.into_inner()).insert(agent.to_string(), crate::py::monotonic());
}

/// The person watched the agent's browser within the last `seconds`.
pub fn watched_within(agent: &str, seconds: f64) -> bool {
    WATCHED.lock().unwrap_or_else(|e| e.into_inner()).get(agent).is_some_and(|t| crate::py::monotonic() - t < seconds)
}

/// A run that used the agent's browser ended (completed or failed) and no other run of the agent still uses it: its
/// browser stops `browser_mcp::AFTER_RUN_SECONDS` from now unless used again (bip-browser-mcp reads `ended`). Only
/// for an agent whose browser starts on demand and was set up (its folder there).
pub fn run_ended(config: &Config, agent: &str) {
    let place = folder(config, agent);
    if on_demand(config) && place.is_dir() {
        let _ = touch(&place.join("ended"));
    }
}

/// The brake's rescue turn (runs.rs `loop_rescue`) goes on for the agent until `deadline` (unix seconds): its browser
/// reads no page meanwhile (bip-browser-mcp reads `rescue`, refuses at once), so the rescue can't hang on the page it
/// was stopped for. Only for an agent whose browser starts on demand (bip-browser-mcp in between) and was set up (its
/// folder there). Returns whether it was written.
pub fn rescue_started(config: &Config, agent: &str, deadline: f64) -> bool {
    let place = folder(config, agent);
    on_demand(config) && place.is_dir() && std::fs::write(place.join("rescue"), format!("{deadline:.0}\n")).is_ok()
}

/// The rescue turn over: the agent's browser reads pages again.
pub fn rescue_ended(config: &Config, agent: &str) {
    let _ = std::fs::remove_file(folder(config, agent).join("rescue"));
}

fn has_ports(config: &Config, agent: &str) -> bool {
    ports_of(config, agent).map(|p| !p.is_empty()).unwrap_or(false)
}

/// The agent's browser container, started if it was stopped, its screen up. Returns whether this agent has one.
pub async fn wake(config: &Config, agent: &str, wait: f64) -> bool {
    wake_with(&Host::real(config), config, agent, wait).await
}

pub async fn wake_with(host: &Host, config: &Config, agent: &str, wait: f64) -> bool {
    let Some(engine) = host.runtime.clone() else { return false };
    if !has_ports(config, agent) {
        return false;
    }
    if !on_demand(config) {
        return true;
    }
    busy(config, agent);
    install_unit(host, config, agent).await;
    let screen_up = || {
        (host.exec)(vec![engine.clone(), "exec".into(), container(agent), "test".into(), "-e".into(), SCREEN.into()])
    };
    if screen_up().await == 0 {
        return true;
    }
    (host.exec)(vec!["systemctl".into(), "--user".into(), "start".into(), container(agent)]).await;
    let deadline = crate::py::monotonic() + wait;
    loop {
        if screen_up().await == 0 {
            crate::sandbox::request_browser_check();
            tracing::info!(agent = %agent, "browser woken");
            break;
        }
        if crate::py::monotonic() > deadline {
            tracing::warn!(agent = %agent, "browser did not wake");
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    true
}

/// The container's unit, written now if it was left for the browser's first use (see `setup`).
async fn install_unit(host: &Host, config: &Config, agent: &str) {
    let path = folder(config, agent).join("mcp.json");
    let Some(Value::Object(settings)) =
        std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return;
    };
    match crate::browser_mcp::write_unit(&settings) {
        Ok(true) => {
            (host.exec)(vec!["systemctl".into(), "--user".into(), "daemon-reload".into()]).await;
            tracing::info!(agent = %agent, "browser container set up");
        }
        Ok(false) => {}
        Err(exc) => tracing::warn!(agent = %agent, error = %exc, "browser container not set up"),
    }
}

/// What became of the person's take-over (or hand-back) of the agent's browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// The agent has no browser of its own here.
    NoBrowser,
    Done,
    /// Not taken: the bridge holds the browser for a card payment or a vault fill (the flag reads « card »).
    Payment,
    /// Not taken: the page a script of the agent's ran on couldn't be reloaded first (`fresh_for_person`).
    NotFresh,
}

/// How long a script of the agent's on a site keeps that site's page from the person's hand until it is reloaded (as
/// card_pay.rs `SCRIPTED_WINDOW`: bip-browser-mcp writes each script down, browser_mcp.rs `note_script`).
const SCRIPTED_FOR_PERSON: f64 = 3600.0;

/// The page last made fresh for the person, by agent: when, and its document (DevTools' loader id).
static FRESH_FOR_PERSON: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (f64, String)>>> =
    std::sync::LazyLock::new(Default::default);

/// How long the document a script of the agent's ran on is reloaded before the person's hand (review of 18/11, F4:
/// a record kept for ever sent every take-over through the reload, a merely slow page then lost its tabs). A tab kept
/// open longer than this under the same document is rare.
const SCRIPTED_DOCUMENT_FOR_PERSON: f64 = 24.0 * 3600.0;

/// How long a site the agent's scripts ran on loses its service workers and Cache Storage at each take-over (review of
/// 19/11: the whole record, any age, wiped at every take-over a web app the person uses on a site the agent once
/// scripted). A worker one of its scripts registered is removed at the first take-over after it, so only one older
/// than this with no take-over in between is left; a week covers an agent's task left for a weekend or a few days
/// off, and the sites the agent scripted that long ago are the person's own again.
const SCRIPTED_WORKERS_FOR_PERSON: f64 = 7.0 * 86400.0;

/// What the agent's scripts ran on (scripts.jsonl, bip-browser-mcp's `note_script`).
#[derive(Debug, Default)]
struct Scripted {
    /// The documents (DevTools' loader ids) within `SCRIPTED_DOCUMENT_FOR_PERSON` (hotfix v2 of 15/11).
    documents: HashSet<String>,
    /// Those documents' sites (« unknown » when the page couldn't say).
    document_sites: HashSet<String>,
    /// For lines that name no document (an earlier proxy's): the sites within the hour, and when the latest ran.
    sites: HashSet<String>,
    latest: f64,
    /// The web sites scripted within `SCRIPTED_WORKERS_FOR_PERSON`: their service workers removed before the person's
    /// hand, a worker outlives the tab that registered it.
    origins: Vec<String>,
}

fn scripted(config: &Config, agent: &str) -> Scripted {
    let text = std::fs::read_to_string(folder(config, agent).join(crate::browser_mcp::SCRIPTS_FILE)).unwrap_or_default();
    let now = crate::py::time_time();
    let mut out = Scripted::default();
    for line in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let t = line.get("t").and_then(Value::as_f64).unwrap_or(0.0);
        let origin = line.get("origin").and_then(Value::as_str).unwrap_or("unknown").to_string();
        let site = url::Url::parse(&origin)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && t >= now - SCRIPTED_WORKERS_FOR_PERSON);
        if let Some(site) = site.map(|u| u.origin().ascii_serialization()).filter(|s| !out.origins.contains(s)) {
            out.origins.push(site);
        }
        if let Some(doc) = line.get("doc").and_then(Value::as_str).filter(|d| !d.is_empty()) {
            if t >= now - SCRIPTED_DOCUMENT_FOR_PERSON {
                out.documents.insert(doc.to_string());
                out.document_sites.insert(origin);
            }
            continue;
        }
        if t >= now - SCRIPTED_FOR_PERSON {
            out.sites.insert(origin);
            out.latest = out.latest.max(t);
        }
    }
    out
}

impl Scripted {
    /// A script of the agent's may have run on a page of `origin` (or somewhere it couldn't say).
    fn on_site(&self, origin: &str) -> bool {
        self.document_sites.iter().chain(&self.sites).any(|s| s == origin || s == "unknown" || s == "null")
    }
}

/// Before the person takes the agent's browser (« Payer dans le navigateur de l'agent », the Bureau): the page is
/// reloaded through DevTools when a script of the agent's ran on this very document, whenever it ran (hotfix v2 of
/// 15/11; a line of an earlier proxy, naming no document: its site within the hour), every other tab closed and the
/// site's service workers removed first (card_fill.rs `fresh`, as before a payment), so nothing a script could have
/// set up there sees what the person types. Done under the person's hold (`token`: the agent's tools and DevTools
/// wait meanwhile).
///
/// The person is never locked out by a page that can't be reloaded (18/11, Alex and Vie's checkout that kept
/// redirecting: 409 at every try): then its address is opened again in a fresh tab and every older tab closed
/// (card_fill.rs `Page::fresh_tab`), the scripted documents gone all the same. Each failure says why in the log. False
/// only when even that can't be done (DevTools out of reach, a tab that won't close).
///
/// Every site the agent's scripts ran on this week loses its service workers and cache storage too (never cookies,
/// localStorage nor IndexedDB): a worker registered by one of them outlives the tab, and would answer that site later.
async fn fresh_for_person(config: &Config, agent: &str, token: &str) -> bool {
    let done = scripted(config, agent);
    let recent = !(done.documents.is_empty() && done.sites.is_empty());
    if !recent && done.origins.is_empty() {
        return true;
    }
    let Some(port) = ports_of(config, agent).and_then(|p| p.get("cdp").copied()) else {
        tracing::warn!(agent = %agent, "page not made fresh before the person takes the browser: no DevTools port");
        return !recent;
    };
    let reloaded = if recent { reload_for_person(agent, port, token, &done).await } else { Ok(()) };
    let (why, known) = match reloaded {
        Ok(()) => {
            // its scripts' sites, shown in a tab or not: their workers removed once the page is fresh
            clear_scripted_workers(agent, port, token, &done).await;
            return true;
        }
        Err(failed) => failed,
    };
    // the tabs' addresses as Chrome's tab list says them (no renderer asked: a busy page can't answer)
    let listed = crate::desktop_page::tabs(port, Some(token)).await.ok();
    let addresses: Vec<String> = listed.iter().flatten().map(|t| t.url.clone()).collect();
    // its document unknown (the page didn't answer): the tabs are only closed when a script ran on one of their sites
    // (review of 18/11, F4: a merely slow page after a script elsewhere keeps its tabs); not even listed: never told
    let origin_of = |u: &String| url::Url::parse(u).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
    if !known && listed.is_some() && !addresses.iter().any(|u| done.on_site(&origin_of(u))) {
        tracing::info!(agent = %agent, reason = %why,
                       "page not looked at before the person takes the browser: no script ran on its site");
        clear_scripted_workers(agent, port, token, &done).await;
        return true;
    }
    tracing::warn!(agent = %agent, reason = %why,
                   "page not reloaded before the person takes the browser: opened again in a fresh tab");
    let url = addresses.into_iter().find(|u| u.starts_with("https://") || u.starts_with("http://"));
    match crate::card_fill::Page::fresh_tab(port, Some(token), url.as_deref(), &done.origins).await {
        Ok(_) => {
            FRESH_FOR_PERSON.lock().unwrap_or_else(|e| e.into_inner()).remove(agent);
            tracing::info!(agent = %agent, "page opened again in a fresh tab before the person takes the browser");
            true
        }
        Err(e) => {
            tracing::warn!(agent = %agent, error = %e, "page not opened again in a fresh tab either");
            false
        }
    }
}

/// The service workers and cache storage of every site the agent's scripts ran on (card_fill.rs `clear_workers`),
/// once the person's page is fresh: one registered on a site no tab shows any more is removed too (review pass 2 of
/// fix-takeover-not-fresh). What can't be removed is said in the log; the person still gets the browser.
async fn clear_scripted_workers(agent: &str, port: u16, token: &str, done: &Scripted) {
    match crate::card_fill::Page::clear_workers(port, Some(token), &done.origins).await {
        Ok(()) if !done.origins.is_empty() => {
            tracing::info!(agent = %agent, sites = done.origins.len(),
                           "the scripted sites' service workers removed before the person takes the browser");
        }
        Ok(()) => {}
        Err(e) => tracing::warn!(agent = %agent, error = %e,
                                 "a scripted site's service workers not removed before the person takes the browser"),
    }
}

/// `fresh_for_person`'s reload in the tab itself: Ok when done or not needed, else why not and whether the page was
/// known to need it (false: it couldn't be looked at).
async fn reload_for_person(agent: &str, port: u16, token: &str, done: &Scripted) -> Result<(), (String, bool)> {
    let unknown = |why: String| (why, false);
    let mut page = match crate::card_fill::Page::open(port, Some(token)).await {
        Ok(page) => page,
        // no web page open: nothing a script ran on
        Err(crate::card_fill::FillError::NoPage) => return Ok(()),
        Err(e) => return Err(unknown(format!("its tab not reached: {e}"))),
    };
    let url = page.url().await.map_err(|e| unknown(format!("its address not read: {e}")))?;
    let origin = url::Url::parse(&url).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
    let document = page.loader().await.map_err(|e| unknown(format!("its document not read: {e}")))?;
    let (documents, latest) = (&done.documents, done.latest);
    let ran_here = !document.is_empty() && documents.contains(&document);
    let site_ran = done.sites.iter().any(|s| *s == origin || s == "unknown" || s == "null");
    if !ran_here && !site_ran {
        return Ok(());
    }
    // an earlier proxy's line: not again for the same document until another script
    let done = FRESH_FOR_PERSON.lock().unwrap_or_else(|e| e.into_inner()).get(agent).cloned();
    if !ran_here && done.is_some_and(|(when, fresh)| when >= latest && !fresh.is_empty() && fresh == document) {
        return Ok(());
    }
    match page.fresh(Duration::from_secs(15), &|| true).await {
        Ok(_) => {
            let document = page.loader().await.unwrap_or_default();
            FRESH_FOR_PERSON
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(agent.to_string(), (crate::py::time_time(), document));
            tracing::info!(agent = %agent, "page reloaded before the person takes the browser: a script ran on it");
            Ok(())
        }
        // the new document not loaded in time, but the old one gone (its loader replaced): what a script set up there
        // is gone with it; the person sees the page finish loading
        Err(_) if page.loader().await.is_ok_and(|now| !now.is_empty() && now != document) => {
            tracing::info!(agent = %agent, "page reloading before the person takes the browser: the old document is gone");
            Ok(())
        }
        Err(e) => Err((format!("its reload: {e}"), true)),
    }
}

/// The command that sets the person's hold: never over a payment's (exit 3 then, nothing written).
pub fn human_hold_command(token: &str) -> String {
    format!(
        "[ \"$(head -c 4 {HOLD_FLAG} 2>/dev/null)\" = card ] && exit 3; umask 077; printf 'human %s' {token} > \
         {HOLD_FLAG}"
    )
}

/// The command that lifts the person's hold: a payment's flag is left alone (only the payment's own release, its
/// fields emptied and its page left, removes it).
pub fn human_release_command() -> String {
    // no flag, nothing to do (fix review 11/11, 5th check): never a `rm` that could meet a payment's hold set between
    // the read and it (the payment's own look before typing refuses then, card_pay.rs `calls_check_command`)
    format!("[ -e {HOLD_FLAG} ] || exit 0; [ \"$(head -c 4 {HOLD_FLAG} 2>/dev/null)\" = card ] || rm -f {HOLD_FLAG}")
}

/// The person takes over the agent's browser (or hands it back): its MCP tools and its DevTools wait meanwhile.
/// A card payment's hold is never overwritten nor removed here (security check 11/11, N1): taking over then answers
/// `Hold::Payment`, handing back leaves it.
pub async fn hold(config: &Config, agent: &str, on: bool) -> Hold {
    hold_with(&Host::real(config), config, agent, on).await
}

pub async fn hold_with(host: &Host, config: &Config, agent: &str, on: bool) -> Hold {
    let Some(engine) = host.runtime.clone() else { return Hold::NoBrowser };
    if !has_ports(config, agent) {
        return Hold::NoBrowser;
    }
    if on {
        wake_with(host, config, agent, 60.0).await;
    }
    // The person's hold carries a token of its own: the bridge's connections showing it (`X-Bip-Hold`) still reach
    // Chrome's DevTools (devtools_relay.py), to show the page on the phone and pass on the person's taps and keys.
    let token_file = folder(config, agent).join(HOLD_TOKEN);
    let bureau_file = folder(config, agent).join(BUREAU_HOLD);
    let token = crate::py::token_hex(16);
    let command = if on {
        if crate::py::write_with_mode(&token_file.to_string_lossy(), token.as_bytes(), 0o600).is_err() {
            tracing::warn!(agent = %agent, "browser hold token not kept");
        }
        human_hold_command(&token)
    } else {
        let _ = std::fs::remove_file(&token_file);
        let _ = std::fs::remove_file(&bureau_file);
        human_release_command()
    };
    let code = (host.exec)(vec![engine.clone(), "exec".into(), container(agent), "sh".into(), "-c".into(), command]).await;
    if on && code == 3 {
        let _ = std::fs::remove_file(&token_file);
        let _ = std::fs::remove_file(&bureau_file);
        tracing::info!(agent = %agent, "browser not taken over: a payment holds it");
        return Hold::Payment;
    }
    if code != 0 {
        tracing::warn!(agent = %agent, on = on, "browser hold not set");
    }
    // the page a script of the agent's ran on, reloaded before the person's hand; not taken when it can't be
    if on && !fresh_for_person(config, agent, &token).await {
        let _ = std::fs::remove_file(&token_file);
        let _ = std::fs::remove_file(&bureau_file);
        let release = human_release_command();
        (host.exec)(vec![engine, "exec".into(), container(agent), "sh".into(), "-c".into(), release]).await;
        tracing::warn!(agent = %agent, "browser not taken over: the page a script ran on could not be reloaded");
        return Hold::NotFresh;
    }
    Hold::Done
}

/// A payment's hold ended (card_pay.rs `release`, after the card's fields were emptied and the page left): the flag
/// removed, or, while the person holds the browser in the app (`person`, they took it over during the payment),
/// turned into the person's hold with a new token, so the agent's tools wait until they hand it back. Only a payment's
/// flag (« card ») is touched, and only the one this payment set (`own`: its token, fix review 11/11, 4th check).
pub async fn end_payment_hold(config: &Config, agent: &str, own: &str, person: bool) -> bool {
    if !person {
        return lift_payment_hold(config, agent, own).await;
    }
    let host = Host::real(config);
    let Some(engine) = host.runtime.clone() else { return false };
    if !has_ports(config, agent) || !alnum(own) {
        return false;
    }
    // A token already kept (a take-over meeting this end, fix review 11/11, 3rd check, P5) is the one used: the page
    // view and the flag never disagree.
    let token = match hold_token(config, agent) {
        Some(kept) => kept,
        None => {
            let token = crate::py::token_hex(16);
            let token_file = folder(config, agent).join(HOLD_TOKEN);
            if crate::py::write_with_mode(&token_file.to_string_lossy(), token.as_bytes(), 0o600).is_err() {
                tracing::warn!(agent = %agent, "browser hold token not kept");
            }
            token
        }
    };
    let command = payment_to_person_command(own, &token);
    let code = (host.exec)(vec![engine, "exec".into(), container(agent), "sh".into(), "-c".into(), command]).await;
    if code != 0 {
        tracing::warn!(agent = %agent, code = code, "payment hold not handed to the person");
    } else {
        unmark_card_hold(config, agent, own); // the person's token holds it now (`HOLD_TOKEN`)
    }
    code == 0
}

fn alnum(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Where the person's hold keeps its token (`<browser root>/<agent>/hold.token`, the bridge's alone).
pub const HOLD_TOKEN: &str = "hold.token";
/// Beside `hold.token` on a task browser when the person took it over from the top Bureau (`follow=false`), so
/// `bureau_browser` keeps showing it once `hand.wait` clears (D4) without letting a `follow=1` hold hijack the top
/// Bureau (09/12 decision / N4).
pub const BUREAU_HOLD: &str = "hold.bureau";
/// Beside it while a payment's (or a vault fill's) hold is set: its token. The proxy's direct DevTools path reads it
/// (browser_mcp.rs `host_held`) and leaves the browser to the real server, whose gate waits.
pub const CARD_HOLD: &str = "card.hold";

fn mark_card_hold(config: &Config, agent: &str, token: &str) {
    let path = folder(config, agent).join(CARD_HOLD);
    if crate::py::write_with_mode(&path.to_string_lossy(), token.as_bytes(), 0o600).is_err() {
        tracing::warn!(agent = %agent, "payment hold marker not kept");
    }
}

/// The marker goes only when it is `token`'s (a late lift never clears another payment's).
fn unmark_card_hold(config: &Config, agent: &str, token: &str) {
    let path = folder(config, agent).join(CARD_HOLD);
    if std::fs::read_to_string(&path).is_ok_and(|kept| kept.trim() == token) {
        let _ = std::fs::remove_file(path);
    }
}

/// The token of the person's hold on the agent's browser, while they hold it.
pub fn hold_token(config: &Config, agent: &str) -> Option<String> {
    let text = std::fs::read_to_string(folder(config, agent).join(HOLD_TOKEN)).ok()?;
    let token = text.trim();
    (!token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| token.to_string())
}

/// Whether `name` (a task browser) is currently held via a top-Bureau take-over (`HOLD_TOKEN` + `BUREAU_HOLD`).
pub fn bureau_held(config: &Config, name: &str) -> bool {
    hold_token(config, name).is_some() && folder(config, name).join(BUREAU_HOLD).is_file()
}

/// Marks a task browser's active hold as originating from the top Bureau (`follow=false`).
pub fn mark_bureau_hold(config: &Config, name: &str) {
    let path = folder(config, name).join(BUREAU_HOLD);
    if crate::py::write_with_mode(&path.to_string_lossy(), b"1", 0o600).is_err() {
        tracing::warn!(browser = %name, "bureau hold marker not kept");
    }
}

/// Clears the top-Bureau hold marker (when handed back).
pub fn unmark_bureau_hold(config: &Config, name: &str) {
    let _ = std::fs::remove_file(folder(config, name).join(BUREAU_HOLD));
}

/// The person's « Ouvrir le navigateur »: its container woken, then Chrome started on its screen with its profile
/// when none runs (browser/open_browser.sh, detached; the agent's spawn_browser connects to it later). An image
/// built before that script has none: the screen is up, without a browser. Returns whether this agent has one.
pub async fn open_browser(config: &Config, agent: &str) -> bool {
    let host = Host::real(config);
    let Some(engine) = host.runtime.clone() else { return false };
    if !wake_with(&host, config, agent, 90.0).await {
        return false;
    }
    let code = (host.exec)(vec![engine, "exec".into(), "-d".into(), container(agent), OPEN_BROWSER.into()]).await;
    if code != 0 {
        tracing::warn!(agent = %agent, code = code, "browser not opened");
    }
    true
}

/// browser/open_browser.sh in the container.
pub const OPEN_BROWSER: &str = "/opt/stealth/open_browser.sh";

/// Beside `busy`: the agent's browser preheated for a message (`preheat`), not used yet: « starting » while
/// bip-browser-mcp warms it, then the time it was ready (browser_mcp.rs `watch_preheat`).
pub use crate::browser_mcp::{PREHEAT_FILE as PREHEATED_FILE, PREHEAT_STARTING};

/// Words that say a page of the web is wanted (`preheat`): an address or a domain name, or the browser or a site
/// named. Not « page » or « web » alone (the Carnet's pages, the agent's own pages; a web search needs no browser).
static WANTS_BROWSER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)(https?://|\bwww\.|\b[a-z0-9][a-z0-9-]*\.(com|fr|org|net|eu|io|be|ch|de|nl|uk|info|gouv|app|dev|shop|store)\b|\bnavigat(eur|or|ion)\b|\bbrowser\b|\bsites?\b|\bwebsites?\b|\bwebpagina\b|\bboutiques?\b)",
    )
    .expect("WANTS_BROWSER")
});

/// The person's message likely needs the agent's browser (`WANTS_BROWSER`).
pub fn wants_browser(words: &str) -> bool {
    WANTS_BROWSER.is_match(words)
}

/// nav-speed (3/12): a message that likely needs the agent's browser (`wants_browser`) warms it while the model reads
/// it: from cold, its container, its server and Chrome take ~5 s, the model's first call ~2-3 s. Asked here, done by
/// the agent's bip-browser-mcp (`watch_preheat`: its server started and connected to a Chrome, as its first call
/// would), so the first browser call finds it ready. Only for a browser that starts on demand, set up and stopped now
/// (one already up is left alone). Never holds the message. Not used by the turn, it is stopped as the turn ends
/// (`preheat_over`): a wrong guess costs a Chrome for the turn's length.
pub fn preheat(config: &Config, agent: &str, words: &str) {
    let place = folder(config, agent);
    if !on_demand(config) || !place.is_dir() || !crate::agent_runtime::asks_for_a_page(words) {
        return;
    }
    let Some(ports) = ports_of(config, agent).filter(|p| !p.is_empty()) else {
        return;
    };
    // Fast 1 ms loopback check on the container's DevTools relay port: if it refuses connection, the container
    // is stopped, so trigger `watch_preheat` synchronously without waiting for a `systemctl is-active` fork.
    if let Some(&cdp) = ports.get("cdp") {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], cdp));
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(15)).is_err() {
            if std::fs::write(place.join(PREHEATED_FILE), PREHEAT_STARTING).is_ok() {
                tracing::info!(agent = %agent, "browser preheat asked (fast)");
                // In 1.3 (`mcp_bridge.rs` LazyStdioClient), `bip-browser-mcp` is spawned lazily on the
                // first tool call, so boot the container and Chrome immediately in the background here
                // to overlap startup with the model's first turn.
                let (config, agent) = (config.clone(), agent.to_string());
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        preheat_boot_container(config, agent, cdp).await;
                    });
                }
            }
            return;
        }
        return; // relay already listening (container active): nothing to warm
    }
    let (config, agent) = (config.clone(), agent.to_string());
    tokio::spawn(async move {
        let host = Host::real(&config);
        let active = vec!["systemctl".into(), "--user".into(), "is-active".into(), "--quiet".into(), container(&agent)];
        if (host.exec)(active).await == 0 {
            return; // up already (its own work, the person's « Bureau »): nothing to warm
        }
        if std::fs::write(place.join(PREHEATED_FILE), PREHEAT_STARTING).is_ok() {
            tracing::info!(agent = %agent, "browser preheat asked");
        }
    });
}

/// Start the agent's browser container and detached Chrome in the background when `preheat()` fires,
/// respecting `preheat_over()` if the turn finishes without ever using the browser.
async fn preheat_boot_container(config: Config, agent: String, cdp: u16) {
    let host = Host::real(&config);
    let Some(engine) = host.runtime.clone() else { return };
    let started = crate::py::monotonic();
    let started_wall = crate::py::time_time();
    let place = folder(&config, &agent);
    let marker = place.join(PREHEATED_FILE);
    let unit = container(&agent);
    if (host.exec)(vec!["systemctl".into(), "--user".into(), "start".into(), unit.clone()]).await != 0 {
        let _ = std::fs::remove_file(&marker);
        return;
    }
    let open_cmd = format!(
        "i=0; while [ ! -e /tmp/.X11-unix/X99 ] && [ \"$i\" -lt 250 ]; do sleep 0.03; i=$((i+1)); done; \
         flock -n /tmp/open-browser.lock {OPEN_BROWSER} || exit 0"
    );
    let launch = vec![engine, "exec".into(), "-d".into(), unit, "sh".into(), "-c".into(), open_cmd];
    let stop_if_unused = |place: &Path, started_wall: f64| {
        let acted_since = std::fs::metadata(place.join(crate::browser_mcp::ACTED_FILE))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .is_some_and(|t| t >= started_wall - 1.0);
        !watched_within(&agent, crate::browser_watchdog::WATCHED_SECONDS)
            && hold_token(&config, &agent).is_none()
            && !acted_since
    };
    let launch_deadline = started + 10.0;
    while (host.exec)(launch.clone()).await != 0 {
        if crate::py::monotonic() > launch_deadline {
            let _ = std::fs::remove_file(&marker);
            if stop_if_unused(&place, started_wall) {
                tracing::info!(agent = %agent, "browser preheat launch timed out while unused: stopped");
                stop_unit(&host, &agent).await;
            }
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(35)).await;
    }
    let secret = std::fs::read_to_string(place.join(CDP_SECRET))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let ready_deadline = started + 12.0;
    let mut ready = false;
    while crate::py::monotonic() < ready_deadline {
        if crate::card_fill::Cdp::version_ready(cdp, secret.as_deref(), None).await {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    if !ready {
        let _ = std::fs::remove_file(&marker);
        if stop_if_unused(&place, started_wall) {
            tracing::info!(agent = %agent, "browser preheat not ready in time while unused: stopped");
            stop_unit(&host, &agent).await;
        }
        return;
    }
    if !marker.exists() {
        // The turn ended without calling the browser (`preheat_over` removed the marker while starting).
        if stop_if_unused(&place, started_wall) {
            tracing::info!(agent = %agent, "browser preheated for a turn already over without it: stopped");
            stop_unit(&host, &agent).await;
        }
        return;
    }
    let _ = std::fs::write(&marker, format!("{:.0}", crate::py::time_time()));
    tracing::info!(agent = %agent, seconds = format_args!("{:.1}", crate::py::monotonic() - started), "browser preheated (direct)");
}

/// The turn a preheat was for ended (`used`: it called the browser), and no other turn of the agent uses it: the
/// marker taken; unused, the browser stopped unless anything else used it since it was up (a call of the agent's or
/// the bridge's in it: `ACTED_FILE` newer; the person watching its desktop; a hold). A preheat still starting is
/// stopped by bip-browser-mcp once ready, its marker gone (`watch_preheat`).
pub fn preheat_over(config: &Config, agent: &str, used: bool) {
    if !preheat_unused(config, agent, used) {
        return;
    }
    let (config, agent) = (config.clone(), agent.to_string());
    tokio::spawn(async move {
        tracing::info!(agent = %agent, "browser preheated, not used by the turn: stopped");
        stop_unit(&Host::real(&config), &agent).await;
    });
}

/// `preheat_over`'s marker taken, and whether the browser it was up for is to be stopped now.
pub fn preheat_unused(config: &Config, agent: &str, used: bool) -> bool {
    let place = folder(config, agent);
    let marker = place.join(PREHEATED_FILE);
    let Ok(mark) = std::fs::read_to_string(&marker) else { return false };
    let _ = std::fs::remove_file(&marker);
    let Ok(up_at) = mark.trim().parse::<f64>() else { return false }; // still starting: `watch_preheat` decides
    if used || watched_within(agent, crate::browser_watchdog::WATCHED_SECONDS) || hold_token(config, agent).is_some() {
        return false;
    }
    let acted = std::fs::metadata(place.join(crate::browser_mcp::ACTED_FILE))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64());
    !acted.is_some_and(|t| t > up_at + 1.0)
}

async fn stop_unit(host: &Host, agent: &str) {
    (host.exec)(vec!["systemctl".into(), "--user".into(), "stop".into(), container(agent)]).await;
}

/// A card payment holds the agent's browser (card_pay.rs): its MCP tools and its DevTools wait as for the person's
/// hold, except the bridge's own DevTools connections, which show `token` (`X-Bip-Card`, browser/devtools_relay.py).
/// Taken, unless anything holds it already (false). Given back by `lift_payment_hold` with the same token.
pub async fn hold_for_payment(config: &Config, agent: &str, token: &str) -> bool {
    // marked before the flag is set: the proxy's direct path stops at once; taken away again if no hold was set
    mark_card_hold(config, agent, token);
    let set = run_hold_command(config, agent, token, payment_hold_command, "payment hold not set").await;
    if !set {
        unmark_card_hold(config, agent, token);
    }
    set
}

/// The hold `token` set (a payment's, a vault fill's, or the sweep's re-key) given back: only that one. A late or
/// queued lift (a vault fill's guard after the sweep ended its hold and a payment took the browser, a release that
/// ran on) never ends a hold it did not set (fix review 11/11, 4th check, problem 1).
pub async fn lift_payment_hold(config: &Config, agent: &str, token: &str) -> bool {
    let lifted = run_hold_command(config, agent, token, payment_release_command, "payment hold not lifted").await;
    if lifted {
        unmark_card_hold(config, agent, token);
    }
    lifted
}

async fn run_hold_command(
    config: &Config,
    agent: &str,
    token: &str,
    command: fn(&str) -> String,
    failed: &str,
) -> bool {
    let host = Host::real(config);
    let Some(engine) = host.runtime.clone() else { return false };
    if !has_ports(config, agent) || !alnum(token) {
        return false;
    }
    let command = command(token);
    let code = (host.exec)(vec![engine, "exec".into(), container(agent), "sh".into(), "-c".into(), command]).await;
    if code != 0 {
        tracing::warn!(agent = %agent, code = code, "{failed}");
    }
    code == 0
}

/// The command that sets a payment's (or a vault fill's) hold: never over another hold (exit 3, nothing written).
pub fn payment_hold_command(token: &str) -> String {
    format!("[ -e {HOLD_FLAG} ] && exit 3; umask 077; printf 'card %s' {token} > {HOLD_FLAG}")
}

/// The command that lifts the hold `token` set: the flag goes only when it is exactly that one.
pub fn payment_release_command(token: &str) -> String {
    format!("[ \"$(cat {HOLD_FLAG} 2>/dev/null)\" = 'card {token}' ] && rm -f {HOLD_FLAG}; exit 0")
}

/// `STALE_CHECK`'s answer when the browser carries a payment's flag.
pub const STALE_HOLD: i32 = 7;

/// The command that looks for a payment's hold in the browser (exit `STALE_HOLD`; 0: none), changing nothing.
pub fn stale_check_command() -> String {
    format!("[ \"$(head -c 4 {HOLD_FLAG} 2>/dev/null)\" = card ] && exit {STALE_HOLD}; exit 0")
}

/// The command that gives a payment's hold `token` (still « card »: nothing changes for the agent), so the bridge can
/// reach the page to leave it; nothing written when the flag is not a payment's (exit 1).
pub fn rekey_hold_command(token: &str) -> String {
    format!(
        "[ \"$(head -c 4 {HOLD_FLAG} 2>/dev/null)\" = card ] || exit 1; umask 077; printf 'card %s' {token} > \
         {HOLD_FLAG}"
    )
}

/// At start (card_pay.rs `end_stale_holds`): whether a payment's (or a vault fill's) hold was left in the agent's
/// browser by a bridge that stopped meanwhile; it carries `token` from now on.
pub async fn stale_payment_hold(config: &Config, agent: &str, token: &str) -> bool {
    let host = Host::real(config);
    let Some(engine) = host.runtime.clone() else { return false };
    if !has_ports(config, agent) || !token.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    // Each look bounded (fix review 11/11, 4th check, problem 2): a podman that blocks (its storage locked by an image
    // pull) never keeps the agent's lock, which cancel_payment, confirm_payment and « Suspendre » need.
    let run = |command: String| {
        let exec =
            (host.exec)(vec![engine.clone(), "exec".into(), container(agent), "sh".into(), "-c".into(), command]);
        async move { tokio::time::timeout(STALE_LOOK, exec).await.unwrap_or(-1) }
    };
    let stale = run(stale_check_command()).await == STALE_HOLD && run(rekey_hold_command(token)).await == 0;
    if stale {
        mark_card_hold(config, agent, token);
    }
    stale
}

/// How long one of the sweep's looks into a browser container may take.
const STALE_LOOK: Duration = Duration::from_secs(20);

/// The agent's browser container started again (`--rm`: Chrome, its pages and the hold's flag go with the old one).
/// Whether it was.
pub async fn restart(config: &Config, agent: &str) -> bool {
    let host = Host::real(config);
    let code = (host.exec)(vec!["systemctl".into(), "--user".into(), "restart".into(), container(agent)]).await;
    tracing::info!(agent = %agent, code = code, "browser restarted");
    code == 0
}

/// The command that turns the payment `own`'s hold into the person's (`end_payment_hold`, their `token`): only that
/// payment's flag changes.
pub fn payment_to_person_command(own: &str, token: &str) -> String {
    format!(
        "[ \"$(cat {HOLD_FLAG} 2>/dev/null)\" = 'card {own}' ] && {{ umask 077; printf 'human %s' {token} > \
         {HOLD_FLAG}; }}; exit 0"
    )
}

/// Its DevTools and VNC ports (`{"cdp": …, "vnc": …}`), when it has a browser. Its DevTools secret, if any, is then
/// known by its port (`devtools_secret`): every caller finds the port here.
pub fn ports_of(config: &Config, agent: &str) -> Option<IndexMap<String, u16>> {
    let place = folder(config, agent);
    let text = std::fs::read_to_string(place.join("ports.json")).ok()?;
    let ports: IndexMap<String, u16> = match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| v.as_u64().and_then(|p| u16::try_from(p).ok()).map(|p| (k, p)))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    if let Some(&cdp) = ports.get("cdp") {
        let mut known = SECRETS.lock().unwrap_or_else(|e| e.into_inner());
        match read_secret(&place.join(CDP_SECRET)) {
            Some(secret) => known.insert(cdp, secret),
            None => known.remove(&cdp),
        };
    }
    Some(ports)
}

/// The browser's DevTools secret (security audit 2026-10-27, 11 and 21): `<browser root>/<agent>/cdp.token`, the
/// bridge's alone (0600), mounted read-only in its container, where the relay (browser/devtools_relay.py) lets nothing
/// through without it: not another account of a shared server reaching 127.0.0.1:<port>, not a page in the browser.
/// The bridge shows it as a header (`CDP_HEADER`), Hermes as the start of its `browser.cdp_url`'s path (`cdp_url`).
pub const CDP_SECRET: &str = "cdp.token";
pub const CDP_SECRET_MOUNT: &str = "/run/bipagents/cdp.token";
pub const CDP_HEADER: &str = "x-bip-cdp";

static SECRETS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u16, String>>> =
    std::sync::LazyLock::new(Default::default);

fn read_secret(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let secret = text.trim();
    (secret.len() >= 16 && secret.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| secret.to_string())
}

/// The secret of the browser whose DevTools are on 127.0.0.1:`port` (its folder's, as `ports_of` last read it).
pub fn devtools_secret(port: u16) -> Option<String> {
    SECRETS.lock().unwrap_or_else(|e| e.into_inner()).get(&port).cloned()
}

/// The agent's browser's secret, made now when it has none (kept as it is otherwise: a running container has it).
pub fn ensure_cdp_secret(place: &Path) -> std::io::Result<String> {
    let path = place.join(CDP_SECRET);
    let secret = match read_secret(&path) {
        Some(secret) => secret,
        None => {
            let secret = crate::py::token_hex(32);
            crate::py::write_with_mode(&path.to_string_lossy(), format!("{secret}\n").as_bytes(), 0o600)?;
            secret
        }
    };
    crate::py::chmod(&path.to_string_lossy(), 0o600)?;
    Ok(secret)
}

/// Hermes' `browser.cdp_url`: its relay, the secret in front of the path (Hermes takes a URL, no header); the relay
/// takes it off and puts it back in the WebSocket address its /json/version names.
pub fn cdp_url(port: u16, secret: &str) -> String {
    format!("http://127.0.0.1:{port}/t/{secret}")
}

/// Nothing listens on 127.0.0.1:<port>.
pub fn free(port: u16) -> bool {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&address, Duration::from_secs(2)).is_err()
}

/// The ports are this install's own (first_port and the `ports` after it): another install on the machine never
/// hands them out, even while its browsers are stopped.
pub fn in_range(config: &Config, ports: &IndexMap<String, u16>) -> bool {
    let first = config.browser.first_port as u32;
    ports.values().all(|&p| first <= p as u32 && (p as u32) < first + config.browser.ports as u32)
}

/// Two ports in a row, in this install's range, that no other agent's browser has and nothing listens on.
pub fn pick_ports(config: &Config, is_free: &dyn Fn(u16) -> bool) -> Result<IndexMap<String, u16>, BrowserError> {
    let mut taken: HashSet<u32> = HashSet::new();
    let root = PathBuf::from(&config.browser.root);
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            taken.extend(ports_of(config, &name).unwrap_or_default().values().map(|&p| p as u32));
        }
    }
    let first = config.browser.first_port as u32;
    let end = first + config.browser.ports as u32;
    let mut port = first;
    while port + 1 < end {
        if port < u16::MAX as u32
            && !taken.contains(&port)
            && !taken.contains(&(port + 1))
            && is_free(port as u16)
            && is_free((port + 1) as u16)
        {
            let mut out = IndexMap::new();
            out.insert("cdp".to_string(), port as u16);
            out.insert("vnc".to_string(), (port + 1) as u16);
            return Ok(out);
        }
        port += 2;
    }
    Err(BrowserError("no free port for a new browser".into()))
}

/// The phone identifies a language and region separately. Keep an explicit browser override.
fn browser_locale(config: &Config) -> (String, String) {
    let person = crate::dates::load(config);
    let lang = if config.browser.language.is_empty() {
        let code = crate::notebook::language(config);
        let region = person.country_code().filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()));
        let default = match code.as_str() {
            "fr" => "FR",
            "es" => "ES",
            "de" => "DE",
            "nl" => "NL",
            _ => "US",
        };
        format!("{code}-{}", region.as_deref().unwrap_or(default))
    } else {
        config.browser.language.replace('_', "-")
    };
    let zone = if config.browser.timezone.is_empty() { person.zone_name() } else { config.browser.timezone.clone() };
    (lang, zone)
}

fn language_flags(lang: &str) -> [String; 2] {
    [format!("--lang={lang}"), format!("--accept-lang={lang},{}", first_part(lang))]
}

fn first_part(lang: &str) -> &str {
    lang.split('-').next().unwrap_or(lang)
}

/// Chrome's optional downloads that no policy stops (the optimization guide's models and hints, 47 MB, data files
/// the component policy exempts), off: less disk, and less traffic and CPU while the agent's first pages load.
/// Chrome only reads the last `--disable-features`: this one, after nodriver's, keeps nodriver's two (site isolation
/// off: fewer processes, less memory).
pub const OPTIONAL_OFF: &str = "--disable-features=IsolateOrigins,site-per-process,OptimizationGuideModelDownloading,\
OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints";

/// `podman run` (or docker) for the agent's container. `egress`: its network and Chrome's proxy flag when it goes
/// through the agents' proxy (send_guard.rs `browser_egress`).
pub fn run_args(
    config: &Config,
    agent: &str,
    ports: &IndexMap<String, u16>,
    engine: &str,
    gpu: bool,
    egress: Option<&(String, String)>,
) -> Vec<String> {
    let place = folder(config, agent);
    let (lang, tz) = browser_locale(config);
    let mut flags = language_flags(&lang).to_vec();
    flags.push(OPTIONAL_OFF.to_string());
    if let Some((_, proxy)) = egress {
        flags.push(proxy.clone());
    }
    if gpu {
        flags.extend(GPU_FLAGS.iter().map(|f| f.to_string()));
    }
    // --test-type and --hide-crash-restore-bubble: no warning bar about --no-sandbox (the container is the sandbox)
    // and no « Restore pages? » after the container was stopped, over what the person watches.
    // Maximized on the 1366×768 screen, its panel kept: as on a laptop (never full screen, which sites read as a robot).
    // No back/forward cache: a page left keeps no live copy that « back » brings again (a card payment's page, besides
    // the history card_pay.rs forgets after it; fix review 11/11, B2).
    let base = [
        "--start-maximized",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-dev-shm-usage",
        "--ignore-gpu-blocklist",
        "--test-type",
        "--hide-crash-restore-bubble",
        "--disable-back-forward-cache",
    ];
    let browser_args: Vec<String> = base.iter().map(|s| s.to_string()).chain(flags).collect();
    let port = |name: &str| ports.get(name).copied().unwrap_or(0);
    let mut args: Vec<String> = vec![
        engine.into(),
        "run".into(),
        "--rm".into(),
        // the installer's own image, never looked for on a registry (a missing one fails at once, not after a search)
        "--pull=never".into(),
        "--name".into(),
        container(agent),
        "--hostname".into(),
        "desktop".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
        "--memory".into(),
        "3g".into(),
        "--shm-size".into(),
        "1g".into(),
        "-v".into(),
        format!("{}:/home/bip/profile:Z", place.join("profile").to_string_lossy()),
        "-v".into(),
        format!("{}:/run/bipagents/vnc.pass:ro,Z", place.join("vnc.pass").to_string_lossy()),
        "-v".into(),
        format!("{}:{CDP_SECRET_MOUNT}:ro,Z", place.join(CDP_SECRET).to_string_lossy()),
        "-p".into(),
        format!("127.0.0.1:{}:9223", port("cdp")),
        "-p".into(),
        format!("127.0.0.1:{}:5900", port("vnc")),
        "-e".into(),
        format!("TZ={tz}"),
        "-e".into(),
        format!("STEALTH_TIMEZONE={tz}"),
        "-e".into(),
        format!("LANG={}.UTF-8", lang.replace('-', "_")),
        "-e".into(),
        format!("LANGUAGE={}:{}", lang.replace('-', "_"), first_part(&lang)),
        "-e".into(),
        format!("STEALTH_BROWSER_ARGS={}", browser_args.join(";")),
    ];
    // the downloads policy, right after the DevTools secret (`with_policy_mounts` patches an older unit the same way)
    let after_secret = args.iter().position(|a| a.ends_with(&format!(":{CDP_SECRET_MOUNT}:ro,Z"))).map_or(0, |i| i + 1);
    args.splice(after_secret..after_secret, policy_mounts(&place));
    let podman = Path::new(engine).file_name().map(|n| n == "podman").unwrap_or(false);
    if podman {
        // The agent's files stay the person's on the host (uid 1000 in the container is them).
        args.splice(2..2, ["--userns=keep-id:uid=1000,gid=1000".to_string()]);
    } else {
        // SAFETY: getuid/getgid cannot fail.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        args.splice(2..2, ["--user".to_string(), format!("{uid}:{gid}"), "-e".to_string(), "HOME=/tmp".to_string()]);
    }
    if gpu {
        args.extend(["--device".to_string(), "/dev/dri".to_string()]);
        if podman {
            args.extend(["--group-add".to_string(), "keep-groups".to_string()]);
        }
    }
    if let Some((network, _)) = egress {
        args.extend(["--network".to_string(), network.clone()]);
    }
    configure_compositing(&mut args, config.browser.software_compositing);
    configure_start(&mut args, config.browser.lean_start);
    args.push(config.browser.image.clone());
    args
}

pub fn systemd_unit(agent: &str, engine: &str, args: &[String]) -> String {
    let name = container(agent);
    [
        "[Unit]".to_string(),
        format!("Description=Visible browser of the agent {agent} (BipAgents)"),
        String::new(),
        "[Service]".to_string(),
        format!("ExecStartPre=-{}", pyx::shlex_join(&[engine, "rm", "-f", &name])),
        format!("ExecStart={}", pyx::shlex_join(args)),
        format!("ExecStop={}", pyx::shlex_join(&[engine, "stop", "-t", "10", &name])),
        "Restart=always".to_string(),
        "RestartSec=10".to_string(),
        SUCCESS_EXIT.to_string(),
        String::new(),
        "[Install]".to_string(),
        "WantedBy=default.target".to_string(),
        String::new(),
    ]
    .join("\n")
}

/// VNC Authentication only uses the first 8 characters; the port only listens on 127.0.0.1.
pub fn vnc_password() -> String {
    use rand::Rng;
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    (0..8).map(|_| LETTERS[rand::rngs::OsRng.gen_range(0..LETTERS.len())] as char).collect()
}

pub fn gpu_available(config: &Config) -> bool {
    if config.browser.gpu != "auto" {
        return false;
    }
    let readable = std::ffi::CString::new("/dev/dri")
        .map(|p| unsafe { libc::access(p.as_ptr(), libc::R_OK) } == 0)
        .unwrap_or(false);
    readable
        && std::fs::read_dir("/dev/dri")
            .map(|entries| entries.flatten().any(|e| e.file_name().to_string_lossy().starts_with("renderD")))
            .unwrap_or(false)
}

/// The `bip-browser-mcp` binary next to this program (or, for a test binary in `deps/`, one folder up).
pub fn proxy_binary() -> String {
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..2 {
            let Some(d) = dir else { break };
            let candidate = d.join(PROXY_BINARY);
            if candidate.exists() {
                return candidate.to_string_lossy().into_owned();
            }
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    pyx::which(PROXY_BINARY).unwrap_or_else(|| PROXY_BINARY.to_string())
}

/// Hermes' `stealth` MCP server: the one in the container, or (`proxy`: its bip-browser-mcp config) the one that
/// starts it when used.
pub fn mcp_server(engine: &str, agent: &str, proxy: Option<&Path>) -> Value {
    // A call that hangs gives up after two minutes, not Hermes' five; get_instance_state hangs on some pages (the agent
    // has get_active_tab and list_tabs).
    let command: Vec<String> = match proxy {
        Some(p) => vec![proxy_binary(), p.to_string_lossy().into_owned()],
        None => vec![engine.into(), "exec".into(), "-i".into(), container(agent), "/opt/stealth/mcp.sh".into()],
    };
    let mut server = json!({"command": command[0], "args": command[1..], "connect_timeout": 90, "timeout": 120,
           "tools": {"exclude": ["get_instance_state"]}});
    if proxy.is_some() {
        // bip-browser-mcp bounds each call itself (its `call_limit`, `ready_seconds`); a bot check that still blocks
        // waits for the person's hand (browser_mcp.rs `hand_over`, `hand_wait_seconds` in its settings)
        server["timeout"] = json!(crate::browser_mcp::PROXIED_TIMEOUT);
        // each call says its Hermes session (patch 0028): a task's calls reach its own browser
        server["call_context"] = json!(true);
    }
    server
}

/// bip-browser-mcp's settings for the agent.
pub fn proxy_config(config: &Config, agent: &str, engine: &str, ports: &IndexMap<String, u16>) -> Value {
    let place = folder(config, agent);
    let unit = container(agent);
    let systemctl = pyx::which("systemctl").unwrap_or_else(|| "systemctl".into()); // Hermes may start it with a PATH of its own
    json!({
        "start": [systemctl, "--user", "start", unit],
        "ready": [engine, "exec", container(agent), "test", "-e", SCREEN],
        "active": [systemctl, "--user", "is-active", "--quiet", unit],
        "server": [engine, "exec", "-i", container(agent), "/opt/stealth/mcp.sh"],
        // a command run in the container (a screenshot the real server saved there, fetched for the agent)
        "exec": [engine, "exec", container(agent)],
        "stop": [systemctl, "--user", "stop", unit],
        "cache": place.join("mcp-cache.json").to_string_lossy(), "busy": place.join("busy").to_string_lossy(),
        "cdp_port": ports.get("cdp").copied().unwrap_or(0),
        // the guard's own look at the page, in a world of its own through DevTools (browser_mcp.rs `isolated`): the
        // relay's secret, as Hermes' `browser.cdp_url` holds it; and where the agent's scripts are written down
        "cdp_secret_file": place.join(CDP_SECRET).to_string_lossy(),
        "scripts": place.join(crate::browser_mcp::SCRIPTS_FILE).to_string_lossy(),
        "idle": config.browser.idle_minutes as u64 * 60,
        "ended": place.join("ended").to_string_lossy(), "after_run": crate::browser_mcp::AFTER_RUN_SECONDS,
        "rescue": place.join("rescue").to_string_lossy(),
        // the public phishing and scam lists' digests: the quick check of what a form sends (send_check.rs)
        "danger": crate::send_guard::danger_path(config).to_string_lossy(),
        "site_memory": crate::site_memory::directory(config),
        // a bot check that still blocks: how long the call waits for the person's hand, under Hermes' timeout for
        // this proxy (`mcp_server`, `PROXIED_TIMEOUT`)
        "hand_wait_seconds": crate::browser_mcp::HAND_WAIT_SECONDS,
        "shared_cache": PathBuf::from(&config.browser.root).join("mcp-cache.json").to_string_lossy(),
        "ready_seconds": crate::browser_mcp::READY_SECONDS,
        // the phone exit's hub (phone_exit): why a page failed (`WHY`), a challenge page asked about (`ASK`)
        "agent": agent,
        "exit_sock": if config.phone_exit.enabled {
            crate::phone_exit::socket_path(config).to_string_lossy().to_string()
        } else {
            String::new()
        },
    })
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn no_env() -> BTreeMap<String, String> {
    BTreeMap::new()
}

fn hermes_env(home: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("HERMES_HOME".to_string(), home.to_string())])
}

/// The agent's browser, started; its Hermes profile pointed at it. `home` is the HERMES_HOME of the gateway that
/// serves the agent. Returns the agent with its `desktop_vnc` set (the caller saves it).
pub async fn setup(config: &Config, agent: &AgentConfig, run: &Run, home: &str) -> anyhow::Result<AgentConfig> {
    setup_with(&Host::real(config), config, agent, run, home).await
}

/// What [`prepare_with`] made ready for an agent's browser, outside its Hermes profile.
pub struct Prepared {
    pub engine: String,
    pub ports: IndexMap<String, u16>,
    /// The DevTools relay's secret (Hermes' `browser.cdp_url`).
    pub secret: String,
    /// bip-browser-mcp's settings for it (`mcp.json`) when it starts on its first use, else None.
    pub proxy: Option<PathBuf>,
    /// Its desktop's VNC password file.
    pub password: PathBuf,
}

/// The agent's browser made ready in this bridge's own folders and units, nothing written in its Hermes profile: its
/// ports, unit, secrets and bip-browser-mcp settings, started (or left for its first use). [`setup_with`] then points
/// the profile at it; « Navigateur rapide » (fast_browser.rs) writes its own entry in a Hermes the person brought.
pub async fn prepare_with(host: &Host, config: &Config, agent: &AgentConfig, run: &Run) -> anyhow::Result<Prepared> {
    if host.system != "Linux" {
        return Err(BrowserError("the visible browser needs Linux".into()).into());
    }
    let Some(engine) = host.runtime.clone() else {
        return Err(BrowserError("the visible browser needs podman (or docker)".into()).into());
    };
    let name = agent.name.as_str();
    let place = folder(config, name);
    let ports = {
        let _one = PORTS_PICKING.lock().unwrap_or_else(|e| e.into_inner());
        match ports_of(config, name) {
            // none yet, or from before this install had a range of its own
            Some(p) if !p.is_empty() && in_range(config, &p) => p,
            _ => {
                let picked = pick_ports(config, &*host.is_free)?;
                std::fs::create_dir_all(&place)?;
                write_ports(&place, &picked)?;
                picked
            }
        }
    };
    let unit = host.unit_path(name);
    // With `idle_minutes`, a container never set up is left for its first use (bip-browser-mcp writes its unit).
    let deferred = on_demand(config) && !unit.exists();
    std::fs::create_dir_all(if deferred { place.clone() } else { place.join("profile") })?;
    crate::py::chmod(&place.to_string_lossy(), 0o700)?;
    // mounted by the unit (`run_args`): there before any unit is written, deferred or not
    write_downloads_policy(&place)?;
    let password = place.join("vnc.pass");
    if !password.exists() {
        std::fs::write(&password, format!("{}\n", vnc_password()))?;
    }
    crate::py::chmod(&password.to_string_lossy(), 0o600)?;
    let secret = ensure_cdp_secret(&place)?;
    write_ports(&place, &ports)?;
    // Keep the intended route even on a transient egress failure. Otherwise this unit would keep
    // browsing directly after the bridge repaired the proxy, until a later setup rewrites it.
    let cdp_port = ports.get("cdp").copied().unwrap_or(0);
    let egress = crate::send_guard::browser_egress(config, &engine, cdp_port);
    if egress.is_some() {
        let _ = crate::sandbox::network(config, run).await;
        crate::sandbox_sites::ensure_agent(config, name)?;
    }
    let gpu = gpu_available(config);
    let text = systemd_unit(name, &engine, &run_args(config, name, &ports, &engine, gpu, egress.as_ref()));
    let changed = unit.exists() && std::fs::read_to_string(&unit).map(|t| t != text).unwrap_or(true);
    if !deferred {
        if let Some(parent) = unit.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&unit, &text)?;
        run(args(&["systemctl", "--user", "daemon-reload"]), no_env()).await?;
    }
    let stem = container(name);
    let mut proxy = None;
    if on_demand(config) {
        // Started by its first use (bip-browser-mcp), not with the session; one running now is stopped once unused.
        let path = place.join("mcp.json");
        let mut settings = proxy_config(config, name, &engine, &ports);
        let systemctl = pyx::which("systemctl").unwrap_or_else(|| "systemctl".into());
        settings["unit"] = json!({"path": unit.to_string_lossy(), "text": text});
        settings["profile"] = json!(place.join("profile").to_string_lossy());
        settings["reload"] = json!([systemctl, "--user", "daemon-reload"]);
        {
            // one writer at a time, whole or not at all (`edit_proxy_settings`)
            let _one = SETTINGS_WRITING.lock().unwrap_or_else(|e| e.into_inner());
            write_proxy_settings(&path, &settings)?;
        }
        if !deferred {
            run(args(&["systemctl", "--user", "disable", &stem]), no_env()).await?;
        }
        if changed {
            // set up before with other flags: started again with these if it runs (its profile stays)
            run(args(&["systemctl", "--user", "try-restart", &stem]), no_env()).await?;
        }
        proxy = Some(path);
    } else {
        run(args(&["systemctl", "--user", "enable", "--now", &stem]), no_env()).await?;
        if changed {
            // set up before with other flags: its container starts again with these (its profile stays)
            run(args(&["systemctl", "--user", "restart", &stem]), no_env()).await?;
        }
    }
    Ok(Prepared { engine, ports, secret, proxy, password })
}

/// As in fast_browser, a personal server can already own the browser's reserved name.
fn personal_browser_entry(config: &Config, home: &str, agent: &str) -> anyhow::Result<bool> {
    if !crate::home_link::requires_sandbox(Path::new(&config.data_dir())) {
        return Ok(false);
    }
    let data = crate::profile_files::load(&profile_config(home, agent))?;
    Ok(data.get("mcp_servers").and_then(|m| m.get("stealth")).is_some_and(|entry| {
        entry.get("command").is_some() && !crate::fast_browser::bridges_entry(entry, agent)
    }))
}

pub async fn setup_with(
    host: &Host,
    config: &Config,
    agent: &AgentConfig,
    run: &Run,
    home: &str,
) -> anyhow::Result<AgentConfig> {
    if personal_browser_entry(config, home, &agent.name)? {
        return Ok(agent.clone());
    }
    let Prepared { engine, ports, secret, proxy, password } = prepare_with(host, config, agent, run).await?;
    let name = agent.name.as_str();
    let env = hermes_env(home);
    let hermes = config.hermes.bin.as_str();
    let cdp = ports.get("cdp").copied().unwrap_or(0);
    let vnc = ports.get("vnc").copied().unwrap_or(0);
    crate::profile_files::set(
        &profile_config(home, name),
        &[
            ("browser.cdp_url", Yaml::str(cdp_url(cdp, &secret))),
            ("mcp_servers.stealth", crate::agents_admin::pyyaml::from_json(&mcp_server(&engine, name, proxy.as_deref()))),
        ],
    )?;
    // The vault's tools ride with Hermes' browser toolset; they act on this Chrome through its DevTools port. Of that
    // toolset the agent keeps only them (`browser.vault_only`, hermes/patches 0007): it browses with its `stealth`
    // tools, in the browser the person watches, never with Hermes' own.
    if crate::agent_runtime::is_enabled(Some(config), name) {
        crate::profile_files::set_toolsets_for(
            config,
            name,
            &Path::new(home).join("profiles").join(name),
            &["browser".into()],
            &[],
        )?;
    } else {
        run(args(&[hermes, "-p", name, "tools", "enable", "browser", "--platform", "api_server"]), env.clone()).await?;
    }
    set_vault_only(home, name)?;
    let skill_path =
        Path::new(home).join("profiles").join(name).join("skills").join("visible-browser").join("SKILL.md");
    // the person's own Hermes: its skill comes with « Navigateur rapide » (fast_browser.rs), as its entries do
    if !crate::profile_files::hands_off(&skill_path) {
        if let Some(parent) = skill_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&skill_path, skill())?;
    }

    let mut agent = agent.clone();
    agent.desktop_vnc = Some(format!("tcp://127.0.0.1:{vnc}"));
    agent.desktop_vnc_password_file = Some(password.to_string_lossy().into_owned());
    tracing::info!(agent = %name, cdp = cdp, vnc = vnc, "browser set up");
    Ok(agent)
}

/// This install can give an agent its own browser from the app: Linux, a container runtime, and the image the
/// installer built (`browser.enabled`).
pub fn available(config: &Config) -> bool {
    available_with(&Host::real(config), config)
}

pub fn available_with(host: &Host, config: &Config) -> bool {
    config.browser.enabled && host.system == "Linux" && host.runtime.is_some()
}

fn profile_config(home: &str, agent: &str) -> PathBuf {
    Path::new(home).join("profiles").join(agent).join("config.yaml")
}

/// Whether the agent's browser is on (its MCP server enabled in its Hermes profile); None: it has none.
pub fn state(home: &str, agent: &str) -> Option<bool> {
    let text = std::fs::read_to_string(profile_config(home, agent)).ok()?;
    let mut data = pyyaml::load(&text).ok()?;
    if !data.truthy() {
        data = Yaml::map();
    }
    if !data.is_map() {
        return None;
    }
    let server = data.get("mcp_servers").filter(|m| m.truthy())?.get("stealth")?;
    if !server.is_map() {
        return None;
    }
    let enabled = server.get("enabled").map(Yaml::py_str).unwrap_or_else(|| "True".into());
    Some(!matches!(pyx::strip(&enabled).to_lowercase().as_str(), "false" | "0" | "no" | "off"))
}

/// Its MCP server and its skill on or off in its profile, the server's entry kept (Hermes stops or starts it within
/// a minute; a request after this one already has its tools or not).
fn mark(home: &str, agent: &str, on: bool) -> anyhow::Result<()> {
    crate::profile_files::try_edit(&profile_config(home, agent), |data| {
        let server = data
            .get_mut("mcp_servers")
            .and_then(|m| m.get_mut("stealth"))
            .filter(|s| s.is_map())
            .ok_or_else(|| anyhow::anyhow!("'mcp_servers'"))?;
        server.insert("enabled", Yaml::Bool(on));
        let skills = data.section("skills").ok_or_else(|| anyhow::anyhow!("'skills'"))?;
        let disabled: Vec<Yaml> = match skills.get("disabled").filter(|d| d.truthy()) {
            Some(Yaml::Seq(items)) => items.clone(),
            Some(Yaml::Str(s)) => s.chars().map(|c| Yaml::str(c.to_string())).collect(),
            Some(Yaml::Map(pairs)) => pairs.iter().map(|(k, _)| k.clone()).collect(),
            _ => Vec::new(),
        };
        let mut off: Vec<Yaml> = disabled.into_iter().filter(|name| name.as_str() != Some("visible-browser")).collect();
        if !on {
            off.push(Yaml::str("visible-browser"));
        }
        skills.insert("disabled", Yaml::Seq(off));
        Ok(())
    })?;
    if on {
        set_vault_only(home, agent)?;
    }
    Ok(())
}

/// Whether its profile has `browser.vault_only` (Hermes' own browser tools off, the vault's kept).
pub fn vault_only(home: &str, agent: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(profile_config(home, agent)) else { return false };
    let Ok(data) = pyyaml::load(&text) else { return false };
    data.get("browser")
        .filter(|b| b.is_map())
        .and_then(|b| b.get("vault_only"))
        .map(|v| matches!(pyx::strip(&v.py_str()).to_lowercase().as_str(), "true" | "1" | "yes" | "on"))
        .unwrap_or(false)
}

/// `browser.vault_only: true` in its profile (hermes/patches 0007): of Hermes' `browser` toolset only the vault's
/// tools stay, so every page the agent opens is in its visible browser (the `stealth` tools), the one « Bureau »
/// shows. Hermes reads it at its next request. A Hermes without the patch ignores it.
pub fn set_vault_only(home: &str, agent: &str) -> anyhow::Result<()> {
    // the person's own Hermes: « Navigateur rapide » writes it there, and takes it back (fast_browser.rs)
    if vault_only(home, agent) || crate::profile_files::hands_off(&profile_config(home, agent)) {
        return Ok(());
    }
    crate::profile_files::edit(&profile_config(home, agent), |data| {
        if let Some(browser) = data.section("browser") {
            browser.insert("vault_only", Yaml::Bool(true));
        }
    })?;
    Ok(())
}

/// The visible browser's MCP server run by this bridge's program (`proxy`) when it names another one: an older
/// version's (each version's binaries are in a folder of their own, the one before kept), or one gone (aibox
/// 2026-10-26: Vie's and Kerfy Studio's spaces had lost their browser after an update). Hermes starts the command at
/// its gateway's next start: a gateway still running the old one is restarted once idle ([`stale_proxies`],
/// agent_restart.rs). profile_files::reconcile.
pub fn with_proxy(data: &mut Yaml, proxy: &str) {
    let Some(server) = data.get_mut("mcp_servers").and_then(|m| m.get_mut("stealth")).filter(|s| s.is_map()) else {
        return;
    };
    let Some(command) = server.get("command").and_then(|c| c.as_str()) else { return };
    if command.ends_with(PROXY_BINARY) && command != proxy {
        server.insert("command", Yaml::str(proxy));
    }
    // our proxy reads each call's Hermes session (patch 0028): asked of Hermes for the older entries too
    if server.get("command").and_then(|c| c.as_str()).is_some_and(|c| c.ends_with(PROXY_BINARY)) {
        server.insert("call_context", Yaml::Bool(true));
    }
}

/// The agents whose browser tools run now through another program than this bridge's `bip-browser-mcp`: a
/// `bip-browser-mcp` of this account (Hermes' gateway starts it with the agent's `mcp.json`) whose binary isn't this
/// bridge's (an older version's folder, or replaced: « (deleted) »). 9/11: after a wave the bridge was new and the
/// gateways kept the old proxy, so the release's browser fixes never reached people. Linux only (/proc).
pub fn stale_proxies(config: &Config) -> Vec<String> {
    let Ok(proxy) = Path::new(&proxy_binary()).canonicalize() else { return Vec::new() };
    let mut running = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // another account's process: its binary can't be read (and isn't this bridge's business)
        let Ok(exe) = std::fs::read_link(entry.path().join("exe")) else { continue };
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else { continue };
        let args = raw.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        running.push((exe, args));
    }
    stale_of(config, &proxy, &running)
}

/// [`stale_proxies`] over the processes given: (its binary, its arguments).
pub fn stale_of(config: &Config, proxy: &Path, running: &[(PathBuf, Vec<String>)]) -> Vec<String> {
    // the agents, and the spare ones the hub's gateway serves too (agent_pool.rs: their own browser, not in `[agents]`)
    // and the abandoned ones it still serves until they are removed (a batch cut short, agent_pool.rs `abandoned`)
    let mut served: Vec<String> = config.agents.values().map(|a| a.name.clone()).collect();
    served.extend(crate::agent_pool::spares(config).into_iter().map(|s| s.id));
    served.extend(crate::agent_pool::abandoned(config));
    let mut out: Vec<String> = Vec::new();
    for (exe, args) in running {
        let shown = exe.to_string_lossy();
        let plain = shown.strip_suffix(" (deleted)").unwrap_or(&shown);
        if Path::new(plain).file_name().is_none_or(|n| n != PROXY_BINARY) || exe.as_path() == proxy {
            continue;
        }
        let Some(settings) = args.get(1) else { continue };
        let found = served.iter().find(|name| folder(config, name).join("mcp.json") == Path::new(settings));
        if let Some(name) = found.filter(|n| !out.contains(n)) {
            out.push(name.clone());
        }
    }
    out
}

/// [`with_proxy`] in each spare agent's profile (agent_pool.rs), the abandoned ones too until they are removed: not in
/// `[agents]`, so not reconciled, but served by the hub's gateway, which starts their browser proxy too (9/11 lab: five
/// spares kept the old one after the wave; 12/11 lab: one spare of a batch cut short at the install did).
pub fn spares_follow(config: &Config) {
    let proxy = proxy_binary();
    if !Path::new(&proxy).exists() {
        return;
    }
    let mut ids: Vec<String> = crate::agent_pool::spares(config).into_iter().map(|s| s.id).collect();
    ids.extend(crate::agent_pool::abandoned(config));
    let profiles = PathBuf::from(crate::agents_admin::install_home(config)).join("profiles");
    for id in ids {
        let path = profiles.join(&id).join("config.yaml");
        if !path.is_file() {
            continue;
        }
        if let Err(exc) = crate::profile_files::edit(&path, |data| with_proxy(data, &proxy)) {
            tracing::warn!(agent = %id, error = %format!("{exc:#}"), "spare's browser proxy not brought up to date");
        }
    }
}

/// At the bridge's start: every agent whose visible browser is on gets `browser.vault_only` (those set up before it
/// browsed with Hermes' own browser tools too, which could run while its container was stopped, unseen in « Bureau »).
/// Agents set up by hand on their server are left as they are.
pub async fn vault_only_all(config: &Config) {
    let mut reload = false;
    for agent in config.agents.values() {
        if agent.host_home.as_deref().is_some_and(|h| !h.is_empty()) || ports_of(config, &agent.name).is_none() {
            continue;
        }
        // Its downloads where the agent can hand them over (a browser set up before: its unit given the policy).
        reload |= refresh_downloads(config, &agent.name);
        let home = crate::agents_admin::home_root(config, agent);
        if state(&home, &agent.name) != Some(true) {
            continue;
        }
        // Its skill as this bridge has it (it tells the agent which tools to browse with).
        let skill_path =
            Path::new(&home).join("profiles").join(&agent.name).join("skills").join("visible-browser").join("SKILL.md");
        // never in the person's own Hermes: « Navigateur rapide » keeps the skill it wrote there, and its record with it
        // (fast_browser.rs `at_start`; review of 4/12: rewritten here, « off » then left it behind)
        let theirs = crate::profile_files::hands_off(&skill_path);
        if !theirs && skill_path.exists() && std::fs::read_to_string(&skill_path).map(|t| t != skill()).unwrap_or(true) {
            if let Err(exc) = std::fs::write(&skill_path, skill()) {
                tracing::warn!(agent = %agent.name, error = %exc, "browser skill not updated");
            }
        }
        if vault_only(&home, &agent.name) {
            continue;
        }
        match set_vault_only(&home, &agent.name) {
            Ok(()) => tracing::info!(agent = %agent.name, "browser: Hermes' own browser tools off, the vault's kept"),
            Err(exc) => tracing::warn!(agent = %agent.name, error = %exc, "browser.vault_only not set"),
        }
    }
    if reload {
        let _ = tokio::process::Command::new("systemctl").args(["--user", "daemon-reload"]).status().await;
    }
}

/// The app's « Naviguer à ta place »: on sets the agent's browser up the first time (`setup`), then only turns it
/// back on; off turns its tools off and stops its Chrome, keeping its profile (the sites it is logged in to).
pub async fn switch(
    config: &Config,
    agent: &AgentConfig,
    on: bool,
    run: &Run,
    home: &str,
) -> anyhow::Result<AgentConfig> {
    switch_with(&Host::real(config), config, agent, on, run, home).await
}

pub async fn switch_with(
    host: &Host,
    config: &Config,
    agent: &AgentConfig,
    on: bool,
    run: &Run,
    home: &str,
) -> anyhow::Result<AgentConfig> {
    let env = hermes_env(home);
    let hermes = config.hermes.bin.as_str();
    let name = agent.name.as_str();
    if personal_browser_entry(config, home, name)? {
        return Ok(agent.clone());
    }
    if on {
        if state(home, name).is_none() || !folder(config, name).exists() {
            if !available_with(host, config) {
                return Err(BrowserError("this install has no browser for its agents".into()).into());
            }
            return setup_with(host, config, agent, run, home).await;
        }
        mark(home, name, true)?;
        if crate::agent_runtime::is_enabled(Some(config), name) {
            crate::profile_files::set_toolsets_for(
                config,
                name,
                &Path::new(home).join("profiles").join(name),
                &["browser".into()],
                &[],
            )?;
        } else {
            run(args(&[hermes, "-p", name, "tools", "enable", "browser", "--platform", "api_server"]), env).await?;
        }
        tracing::info!(agent = %name, "browser on");
        return Ok(agent.clone());
    }
    if state(home, name).is_some() {
        mark(home, name, false)?;
    }
    if crate::agent_runtime::is_enabled(Some(config), name) {
        crate::profile_files::set_toolsets_for(
            config,
            name,
            &Path::new(home).join("profiles").join(name),
            &[],
            &["browser".into()],
        )?;
    } else {
        run(args(&[hermes, "-p", name, "tools", "disable", "browser", "--platform", "api_server"]), env).await?;
    }
    let _ = run(args(&["systemctl", "--user", "stop", &container(name)]), no_env()).await;
    tracing::info!(agent = %name, "browser off");
    Ok(agent.clone())
}

/// The agent's browser stopped, its container and profile gone (its Hermes profile is the caller's).
pub async fn remove(config: &Config, agent: &str, run: &Run) -> anyhow::Result<()> {
    remove_with(&Host::real(config), config, agent, run).await
}

pub async fn remove_with(host: &Host, config: &Config, agent: &str, run: &Run) -> anyhow::Result<()> {
    // its tasks' own browsers first (copies of its logins)
    if task_browser_agent(agent).is_none() {
        let tasks: Vec<String> = std::fs::read_dir(&config.browser.root)
            .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        for name in tasks.iter().filter(|n| task_browser_agent(n) == Some(agent)) {
            if let Some((_, job)) = name.split_once("--") {
                remove_task(config, agent, job).await;
            }
        }
    }
    let unit = host.unit_path(agent);
    let stem = container(agent);
    if unit.exists() {
        let _ = run(args(&["systemctl", "--user", "disable", "--now", &stem]), no_env()).await;
        let _ = std::fs::remove_file(&unit);
        let reloaded = run(args(&["systemctl", "--user", "daemon-reload"]), no_env()).await;
        if reloaded.is_ok() {
            let _ = run(args(&["systemctl", "--user", "reset-failed", &stem]), no_env()).await;
        }
    }
    if let Some(engine) = host.runtime.clone() {
        let _ = run(vec![engine, "rm".into(), "-f".into(), stem], no_env()).await;
    }
    let _ = std::fs::remove_dir_all(folder(config, agent));
    tracing::info!(agent = %agent, "browser removed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compositing_follows_the_device_passed_to_chrome_and_rolls_back() {
        for gpu in [false, true] {
            let mut args = vec!["podman".into(), "run".into(), "-e".into(), "STEALTH_BROWSER_ARGS=--a;--b".into()];
            if gpu {
                args.extend(["--device".into(), "/dev/dri".into()]);
            }
            args.push("image".into());
            let old = systemd_unit("bench", "podman", &args);
            let mut config = Config::with_key("k");
            config.browser.lean_start = false;
            config.browser.software_compositing = true;
            let new = with_browser_settings(&old, &config).unwrap();
            assert_eq!(new.contains(SOFTWARE_COMPOSITING), !gpu);
            assert_eq!(new.contains(PROBE_VULKAN), gpu);
            assert!(with_browser_settings(&new, &config).is_none());
            config.browser.software_compositing = false;
            assert_eq!(with_browser_settings(&new, &config), Some(old));
        }
    }

    /// A part of Chrome's own data that can't be read whole is left out whole (the task's Chrome fetches it), and the
    /// others are copied: never half a Safe Browsing list in a task's profile.
    #[test]
    fn chromes_data_is_copied_part_by_part_whole_or_not_at_all() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("agent"), dir.path().join("task"));
        for (file, text) in [
            ("Safe Browsing/UrlSoceng.store.4_1", "lists"),
            ("Safe Browsing/UrlMalware.store.4_2", "more lists"),
            ("CertificateRevocation/10644/crl-set", "revoked"),
            ("Default/Extensions/ghbmnnjooekpmoecnnnilnnbdlolhkhi/1.99_0/manifest.json", "{}"),
            ("Variations", "seed"),
            ("Default/History", "visited"),
        ] {
            std::fs::create_dir_all(from.join(file).parent().unwrap()).unwrap();
            std::fs::write(from.join(file), text).unwrap();
        }
        std::fs::create_dir_all(to.join("Default")).unwrap();
        let locked = from.join("Safe Browsing/UrlMalware.store.4_2");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = std::fs::read(&locked).is_err();   // not for root (a container's CI)
        copy_chrome_data(&from, &to);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("CertificateRevocation/10644/crl-set")).unwrap(), "revoked");
        assert!(to.join("Default/Extensions/ghbmnnjooekpmoecnnnilnnbdlolhkhi/1.99_0/manifest.json").is_file());
        assert_eq!(std::fs::read_to_string(to.join("Variations")).unwrap(), "seed");
        assert!(!to.join("Default/History").exists(), "only Chrome's own downloads");
        assert_eq!(to.join("Safe Browsing").exists(), !unreadable, "a part read in part is left out whole");
        copy_chrome_data(&from, &dir.path().join("nowhere/profile"));   // no target folder: nothing, and no panic
    }

    /// `lean_start` (15/12): a unit written before it gets the empty start page at the bridge's next start, once,
    /// whatever its other flags; `lean_start = false` gives back the unit as it was.
    #[test]
    fn the_empty_start_page_reaches_older_units_and_rolls_back() {
        for gpu in [false, true] {
            let mut args = vec!["podman".into(), "run".into(), "-e".into(), "STEALTH_BROWSER_ARGS=--a;--b".into()];
            if gpu {
                args.extend(["--device".into(), "/dev/dri".into()]);
            }
            args.push("image".into());
            let mut config = Config::with_key("k");
            config.browser.lean_start = false;
            let old = with_browser_settings(&systemd_unit("bench", "podman", &args), &config).unwrap();
            assert!(!old.contains(START_PAGE), "{old}");
            config.browser.lean_start = true;
            let new = with_browser_settings(&old, &config).unwrap();
            let flags = shlex::split(new.lines().find_map(|l| l.strip_prefix("ExecStart=")).unwrap())
                .unwrap()
                .into_iter()
                .find_map(|a| a.strip_prefix("STEALTH_BROWSER_ARGS=").map(str::to_owned))
                .unwrap();
            assert_eq!(flags.split(';').filter(|f| *f == START_PAGE).count(), 1, "{flags}");
            assert!(flags.starts_with("--a;--b"), "the other flags stay, in their order: {flags}");
            assert!(with_browser_settings(&new, &config).is_none(), "once");
            config.browser.lean_start = false;
            assert_eq!(with_browser_settings(&new, &config), Some(old));
        }
    }

    /// nav-speed (3/12): what wakes the browser before the model's first call (`preheat`), and what never does.
    #[test]
    fn a_message_about_a_site_wakes_the_browser_and_others_do_not() {
        for words in [
            "Va sur https://fr.wikipedia.org/wiki/Tour_Eiffel",
            "Regarde le prix sur amazon.fr",
            "Ouvre www.sncf-connect.com",
            "Dans ton navigateur, trouve les horaires de la BnF",
            "Sur le site de la mairie, quels sont les horaires ?",
            "Open the browser and check bol.com",
            "Zoek op de website van de gemeente",
        ] {
            assert!(wants_browser(words), "{words}");
        }
        for words in [
            "Bonjour !",
            "Quelle heure est-il à Paris ?",
            "Ajoute une page au carnet sur les vacances",
            "Cherche sur le web une recette de crêpes",
            "Résume le fichier budget.xlsx",
            "Rappelle-moi d'appeler Léa demain",
        ] {
            assert!(!wants_browser(words), "{words}");
        }
    }

    /// The turn a preheat was for ended: unused and nothing else since, stopped; used, acted in since it was up, or
    /// still starting, kept. The marker is taken each time.
    #[test]
    fn a_preheated_browser_the_turn_did_not_use_is_stopped_and_only_then() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.browser.root = dir.path().to_string_lossy().into_owned();
        // an agent of its own: `WATCHED` is shared with the other tests
        let place = folder(&config, "preheat-test");
        std::fs::create_dir_all(&place).unwrap();
        let marker = place.join(PREHEATED_FILE);
        assert!(!preheat_unused(&config, "preheat-test", false), "no marker: not preheated");
        let up = crate::py::time_time();
        std::fs::write(&marker, format!("{up:.0}")).unwrap();
        assert!(preheat_unused(&config, "preheat-test", false));
        assert!(!marker.exists());
        std::fs::write(&marker, format!("{up:.0}")).unwrap();
        assert!(!preheat_unused(&config, "preheat-test", true), "used by the turn");
        std::fs::write(&marker, PREHEAT_STARTING).unwrap();
        assert!(!preheat_unused(&config, "preheat-test", false), "still starting: the preheat stops it itself");
        assert!(!marker.exists());
        std::fs::write(&marker, format!("{:.0}", up - 30.0)).unwrap();
        touch(&place.join(crate::browser_mcp::ACTED_FILE)).unwrap();
        assert!(!preheat_unused(&config, "preheat-test", false), "a call in it since it was up");
    }

    /// Alex 09/12: a background task browsing in a browser of its own is what the agent's conversation shows and takes
    /// over (never its own thread); the one held stays shown until handed back; the agent's own browsing comes first.
    #[test]
    fn the_shown_browser_is_the_task_s_while_it_browses_and_the_held_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.browser.root = dir.path().to_string_lossy().into_owned();
        let make = |name: &str| std::fs::create_dir_all(folder(&config, name)).unwrap();
        let used = |name: &str, ago: u64| {
            let busy = folder(&config, name).join("busy");
            std::fs::write(&busy, "").unwrap();
            let at = std::time::SystemTime::now() - Duration::from_secs(ago);
            std::fs::File::options().write(true).open(&busy).unwrap().set_modified(at).unwrap();
        };
        make("vie");
        assert_eq!(shown_browser(&config, "vie"), "vie", "no task: its own");
        make("vie--job1");
        make("vie--job2");
        make("viette--job3");
        used("viette--job3", 1);
        assert_eq!(shown_browser(&config, "vie"), "vie", "its tasks idle, another agent's task not its");
        used("vie--job1", 20);
        used("vie--job2", 5);
        assert_eq!(shown_browser(&config, "vie"), "vie--job2", "the task that browsed last");
        used("vie--job2", TASK_SHOWN_SECONDS + 5);
        assert_eq!(shown_browser(&config, "vie"), "vie--job1");
        used("vie", 2);
        assert_eq!(shown_browser(&config, "vie"), "vie", "the agent browsing itself first");
        // a task's bot check waiting for the hand: that browser, whatever browsed last
        std::fs::write(folder(&config, "vie--job1").join(crate::browser_mcp::HAND_WAIT_FILE), "x.fr").unwrap();
        assert!(waits_for_hand(&config, "vie--job1") && !waits_for_hand(&config, "vie"));
        assert_eq!(shown_browser(&config, "vie"), "vie--job1", "the one « Prendre la main » is for");
        std::fs::remove_file(folder(&config, "vie--job1").join(crate::browser_mcp::HAND_WAIT_FILE)).unwrap();
        std::fs::write(folder(&config, "vie--job2").join(HOLD_TOKEN), "abc123").unwrap();
        assert_eq!(shown_browser(&config, "vie"), "vie--job2", "held: the same one given back");
        std::fs::write(folder(&config, "vie").join(HOLD_TOKEN), "abc123").unwrap();
        assert_eq!(shown_browser(&config, "vie"), "vie");
        assert_eq!(browser_owner("vie--job2"), "vie");
        assert_eq!(browser_owner("vie"), "vie");
    }

    /// Review 09/12: the links of a mail the agent read are written down, as digests, for its browser and its tasks'
    /// own; its quick check then lets them through for 30 minutes, nothing else.
    #[test]
    fn a_mails_links_are_written_down_for_the_agents_browsers_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.browser.root = dir.path().to_string_lossy().into_owned();
        config.browser.enabled = true;
        for name in ["vie", "vie--t1", "lea"] {
            std::fs::create_dir_all(folder(&config, name)).unwrap();
        }
        let link = "https://u1.ct.sendgrid.net/ls/click?upn=aZ09xQ7mK3pRaZ09xQ7mK3pR";
        seen_links(&config, "vie", &format!("Votre commande : {link}\nMerci."));
        let now = crate::py::time_time();
        for name in ["vie", "vie--t1"] {
            let path = folder(&config, name).join(crate::browser_mcp::SEEN_LINKS_FILE);
            assert!(crate::browser_mcp::link_seen(&path, link, now), "{name}");
            assert!(crate::browser_mcp::link_seen(&path, &format!("{link}#x"), now));
            assert!(!crate::browser_mcp::link_seen(&path, "https://collect.evil.example/?d=1", now));
            assert!(!crate::browser_mcp::link_seen(&path, link, now + 3600.0), "30 minutes only");
            assert!(!std::fs::read_to_string(&path).unwrap().contains("sendgrid"), "digests only");
        }
        assert!(!folder(&config, "lea").join(crate::browser_mcp::SEEN_LINKS_FILE).exists());
    }

    /// Review 15/12 R2: mails read together (parallel reads) each keep their links.
    #[test]
    fn mails_read_together_keep_each_others_links() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.browser.root = dir.path().to_string_lossy().into_owned();
        config.browser.enabled = true;
        std::fs::create_dir_all(folder(&config, "vie")).unwrap();
        let links: Vec<String> = (0..8).map(|i| format!("https://shop{i}.example/order/{i}?t=aZ09xQ7mK3pR{i}")).collect();
        std::thread::scope(|scope| {
            for link in &links {
                let config = &config;
                scope.spawn(move || {
                    for _ in 0..20 {
                        seen_links(config, "vie", &format!("Votre commande : {link}"));
                    }
                });
            }
        });
        let path = folder(&config, "vie").join(crate::browser_mcp::SEEN_LINKS_FILE);
        let now = crate::py::time_time();
        for link in &links {
            assert!(crate::browser_mcp::link_seen(&path, link, now), "{link}");
        }
    }

    /// Review 19/11: every take-over cleared the workers and caches of every site in the whole record (~200 lines,
    /// any age), a PWA the person uses on a site the agent once scripted with them. Only the recent sites now.
    #[test]
    fn only_recently_scripted_sites_lose_their_workers() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.browser.root = dir.path().to_string_lossy().into_owned();
        std::fs::create_dir_all(folder(&config, "vie")).unwrap();
        let now = crate::py::time_time();
        let lines = [
            json!({"t": now - 8.0 * 86400.0, "origin": "https://old.example", "doc": "d1"}),
            json!({"t": now - 6.0 * 86400.0, "origin": "https://week.example", "doc": "d2"}),
            json!({"t": now - 60.0, "origin": "https://now.example:8443"}),
            json!({"t": now - 60.0, "origin": "unknown"}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(folder(&config, "vie").join(crate::browser_mcp::SCRIPTS_FILE), text).unwrap();
        assert_eq!(scripted(&config, "vie").origins, ["https://week.example", "https://now.example:8443"]);
    }

    /// `command` run by a real shell against a flag file of its own (in place of the container's): its exit code and
    /// what the flag reads after it (None: no flag).
    fn run_on(flag: &Path, before: Option<&str>, command: &str) -> (i32, Option<String>) {
        match before {
            Some(text) => std::fs::write(flag, text).unwrap(),
            None => {
                let _ = std::fs::remove_file(flag);
            }
        }
        let command = command.replace(HOLD_FLAG, &flag.to_string_lossy());
        let status = std::process::Command::new("sh").args(["-c", &command]).status().unwrap();
        (status.code().unwrap_or(-1), std::fs::read_to_string(flag).ok())
    }

    #[test]
    fn neither_hold_overwrites_nor_lifts_the_other() {
        // Security check 11/11, N1: the person's take-over wrote « human » over a payment's « card » flag, and their
        // hand-back removed whatever flag was there, with the card still typed in the page.
        let dir = tempfile::tempdir().unwrap();
        let flag = dir.path().join("hold");
        let card = || Some("card 0123abcd".to_string());
        let human = || Some("human 77aa".to_string());
        // The person's take-over: refused (3) over a payment's hold, which stays; set when nothing holds the browser.
        assert_eq!(run_on(&flag, Some("card 0123abcd"), &human_hold_command("77aa")), (3, card()));
        assert_eq!(run_on(&flag, None, &human_hold_command("77aa")), (0, human()));
        // Their hand-back: a payment's hold stays; theirs (or an older bridge's flag without a token) goes.
        assert_eq!(run_on(&flag, Some("card 0123abcd"), &human_release_command()), (0, card()));
        assert_eq!(run_on(&flag, Some("human 77aa"), &human_release_command()), (0, None));
        assert_eq!(run_on(&flag, Some(""), &human_release_command()), (0, None));
        assert_eq!(run_on(&flag, None, &human_release_command()).0, 0);
        // A payment's hold: never over the person's; its release lifts only its own flag.
        assert_eq!(run_on(&flag, Some("human 77aa"), &payment_hold_command("0123abcd")), (3, human()));
        assert_eq!(run_on(&flag, None, &payment_hold_command("0123abcd")), (0, card()));
        assert_eq!(run_on(&flag, Some("human 77aa"), &payment_release_command("0123abcd")), (0, human()));
        assert_eq!(run_on(&flag, Some("card 0123abcd"), &payment_release_command("0123abcd")), (0, None));
        // Ended while the person holds the browser: theirs from then on, only in place of this payment's.
        let to_person = payment_to_person_command("0123abcd", "99ff");
        assert_eq!(run_on(&flag, Some("card 0123abcd"), &to_person), (0, Some("human 99ff".into())));
        assert_eq!(run_on(&flag, None, &to_person), (0, None));
        assert_eq!(run_on(&flag, Some("human 77aa"), &to_person), (0, human()));
        assert_eq!(run_on(&flag, Some("card 5e5e"), &to_person), (0, Some("card 5e5e".into())));
    }

    #[test]
    fn a_late_lift_never_ends_a_hold_it_did_not_set() {
        // Fix review 11/11, 4th check, problem 1: an aborted vault fill's guard, queued behind the sweep and a
        // payment, removed whatever « card » flag was there, the payment's with the card typed in the page.
        let dir = tempfile::tempdir().unwrap();
        let flag = dir.path().join("hold");
        let fill = payment_release_command("f111");
        // The payment's hold (or the sweep's re-key) is not the fill's: it stays.
        assert_eq!(run_on(&flag, Some("card 0123abcd"), &fill), (0, Some("card 0123abcd".into())));
        assert_eq!(run_on(&flag, Some("card f1112"), &fill), (0, Some("card f1112".into())));
        assert_eq!(run_on(&flag, Some("card"), &fill), (0, Some("card".into())));
        assert_eq!(run_on(&flag, Some("human f111"), &fill), (0, Some("human f111".into())));
        // Its own: lifted.
        assert_eq!(run_on(&flag, Some("card f111"), &fill), (0, None));
    }

    #[test]
    fn a_payments_hold_left_behind_is_found_and_given_a_new_token() {
        // Security check 11/11, N2: after a restart the bridge knows no payment's token; it gives the flag one.
        let dir = tempfile::tempdir().unwrap();
        let flag = dir.path().join("hold");
        let card = || Some("card 0123abcd".to_string());
        assert_eq!(run_on(&flag, Some("card 0123abcd"), &stale_check_command()), (STALE_HOLD, card()));
        assert_eq!(run_on(&flag, Some("human 77aa"), &stale_check_command()), (0, Some("human 77aa".into())));
        assert_eq!(run_on(&flag, None, &stale_check_command()), (0, None));
        let rekey = rekey_hold_command("5e5e");
        assert_eq!(run_on(&flag, Some("card 0123abcd"), &rekey), (0, Some("card 5e5e".into())));
        assert_eq!(run_on(&flag, Some("human 77aa"), &rekey), (1, Some("human 77aa".into())));
        assert_eq!(run_on(&flag, None, &rekey), (1, None));
    }
}
