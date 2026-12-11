//! Which agents have which tools (1.2, Alex 28/11: « trop compliqué », « un outil choisi sert à tous les agents par
//! défaut »).
//!
//! **Le socle.** Web search, the weather, memory, the Carnet, routines, files and archives are every agent's tools,
//! always there: the apps no longer list them, and the settings never turn one off ([`BASE`], [`refused`]). What the
//! bridge itself keeps off stays off: the family's agent and a project agent never get Hermes' tools that read the
//! place's disk (agents_admin::DISK_TOOLS, « Fichiers » is the files sent to them), an install whose agents are not
//! isolated from the bridge keeps « Fichiers » off until its person turns it on in Hermes, and the Carnet stays off
//! for an agent on an outside model (agent_shared_memory.rs) until the person brings it back.
//!
//! At start, once (`base_done`): the 1.1 switches of the weather and the routines are dropped (on for all), and web
//! search and memory are turned back on in every profile that had them off.
//!
//! **A connected tool is for all** (a mailbox, the phone's calendar, contacts and reminders, Google Calendar, Outlook,
//! Obsidian, a folder of « Documents en ligne », Notion, Finary): every agent that takes « pour tous » gets it, new ones
//! at once, unless the person limited it (« Limiter », then agent by agent). The bridge keeps each tool's own list of
//! agents equal to that set ([`sync`]: at start, every minute, after an agent is made, deleted or shared, and after a
//! change of the rules), so every gate of the connectors stays as it was.
//!
//! **« Pour tous » never reaches** an agent other people talk to (the family's agent, which has only the socle, a
//! project agent, an agent shared with a relative or one another household writes to: vault::others_facing_agents),
//! an isolated agent (« Isoler », agent_shared_memory::isolated_now: by the person, or by default for a model outside
//! or one the bridge cannot tell; an isolated agent is taken out of the « limité » lists too), nor an agent set up by
//! hand ([`takes_all`]). Health is never a tool for all: it stays agent by agent (health.rs).
//!
//! **The migration** (once, `migrated`): a tool whose agents were exactly those that take « pour tous » becomes « pour
//! tous »; any other is « limité » to the very agents it had (« ce qu'une personne a limité ou coupé reste limité »).
//! A tool connected later is « pour tous ».
//!
//!     GET /v1/tools/access          {tools: [{tool, kind, for: "all"|"limited", agents}], for_all: [agent],
//!                                   google_limited_use: [{agent, provider}] (never Google's tools: limited_use.rs),
//!                                    never: [{id, why}]}   (`agents`: who has it now, for « all » too)
//!     PUT /v1/tools/{tool}/access   {for: "all"} | {for: "limited", agents: [...]}   → the same listing
//!     PUT /v1/{calendar,contacts,reminders}/rights/all   {write: bool}  → {write, agents}   (« Peut modifier »,
//!                                    phone_rights.rs `set_all`)
//!
//! `limited` is taken for a tool not connected yet too (a mailbox, Obsidian, being set up: the apps choose its agents
//! before it is there), so it never starts « pour tous ». A list « limitée » never keeps an agent other people talk
//! to (the family's, a project's, a shared one: vault::others_facing_agents), here or another household's.
//!
//! `tool`: `calendar`, `contacts`, `reminders` (the phone's), `mail:<account>`, `google_calendar`,
//! `drive:<drive>:<folder>`, `notion`, `finary`, `outlook:<account>`, `obsidian` (percent-encoded in the path).
//! « all » is the person's own agents that take it ([`for_all`]), the ones made later included. Health, an agent's
//! own e-mail address, Home Assistant and GitHub are not in it: agent by agent, as before.
//!
//!     data_dir/tool-access.json   {"v": 1, "base_done", "migrated", "limited": [key], "seen": [key]}   (0600)
//!
//! No Python counterpart.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;

use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::{get, put};
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agents_admin::Run;
use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::py;
use crate::web::{self, ApiResult, HttpError, JsonObject};

pub const FILE: &str = "tool-access.json";
pub const VERSION: u32 = 1;

/// « Le socle », as the apps' tiles name them: always there, never in the list of tools.
pub const BASE: [&str; 7] = ["web", "weather", "memory", "notebook", "cronjob", "file", "archives"];
/// Hermes' toolsets of the socle: never turned off from the settings.
pub const BASE_TOOLSETS: [&str; 3] = ["web", "memory", "file"];
/// The ones turned back on at start where a profile had them off (« Fichiers » follows the install: `file_kept_off`).
pub const BASE_TURNED_ON: [&str; 2] = ["web", "memory"];

static LOCK: Mutex<()> = Mutex::new(());

/// What `tool-access.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Stored {
    #[serde(default = "version")]
    pub v: u32,
    /// The socle's switches of 1.1 were dropped and its toolsets turned on (once).
    #[serde(default)]
    pub base_done: bool,
    /// The connected tools' lists of 1.1 were read once (« pour tous » or « limité »).
    #[serde(default)]
    pub migrated: bool,
    /// The tools the person limited (« Limiter »): their own lists, as the person set them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub limited: BTreeSet<String>,
    /// Every tool seen connected: one not seen yet is new, « pour tous ».
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub seen: BTreeSet<String>,
}

fn version() -> u32 {
    VERSION
}

pub fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(FILE)
}

pub fn load(config: &Config) -> Stored {
    std::fs::read_to_string(path(config)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(config: &Config, stored: &Stored) -> std::io::Result<()> {
    let file = path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = file.with_extension("tmp");
    let text = serde_json::to_string_pretty(stored).unwrap_or_else(|_| "{}".into());
    py::write_with_mode(&tmp.to_string_lossy(), format!("{text}\n").as_bytes(), 0o600)?;
    std::fs::rename(&tmp, &file)
}

/// The file changed by `edit` under the lock (written when it changed).
pub fn change<T>(config: &Config, edit: impl FnOnce(&mut Stored) -> T) -> std::io::Result<T> {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = load(config);
    let mut after = before.clone();
    let out = edit(&mut after);
    if after != before || !path(config).exists() {
        save(config, &after)?;
    }
    Ok(out)
}

/// Whether the bridge keeps « Fichiers » (Hermes' `file`) off for `agent` itself: the family's agent and a project
/// agent always, and every agent of an install not isolated from the bridge (agents_admin::DISK_TOOLS).
pub fn file_kept_off(config: &Config, agent: &str) -> bool {
    !config.hermes.isolated || crate::family_agent::is_family(config, agent) || crate::project_agent::is_project(config, agent)
}

/// Why the settings refuse a change of the socle (None: not one of them). `toolsets`: Hermes' toolsets asked on or
/// off; `weather`, `notebook`: the 1.1 switches. Turning one on is no change (it is on).
pub fn refused(toolsets: &indexmap::IndexMap<String, bool>, weather: Option<bool>, notebook: Option<bool>) -> Option<&'static str> {
    let off = |name: &str| toolsets.get(name) == Some(&false);
    let base_off = BASE_TOOLSETS.iter().any(|t| off(t)) || off(crate::tool_diet::CRON_TOOLSET);
    (base_off || weather == Some(false) || notebook == Some(false)).then_some(crate::agents_admin::BASE_REFUSED)
}

/// The profile's own list of app toolsets when it is an explicit one (`hermes tools enable/disable` saved it); None:
/// Hermes' platform default (every toolset on), or a composite (`hermes-…`).
fn explicit_toolsets(config: &Config, agent: &AgentConfig) -> Option<Vec<String>> {
    let folder = crate::agents_admin::profile_folder(config, agent);
    let data = crate::shares::profile_config(&folder);
    match data.get("platform_toolsets").and_then(|p| p.get(crate::tool_diet::API_PLATFORM)) {
        Some(Value::Array(items)) => {
            let names: Vec<String> = items.iter().filter_map(Value::as_str).map(str::to_string).collect();
            (!names.iter().any(|n| n.starts_with("hermes-"))).then_some(names)
        }
        _ => None,
    }
}

/// The socle's toolsets `agent`'s profile has off (`BASE_TURNED_ON` only: « Fichiers » follows the install).
pub fn base_missing(config: &Config, agent: &AgentConfig) -> Vec<String> {
    match explicit_toolsets(config, agent) {
        Some(names) => BASE_TURNED_ON.iter().filter(|t| !names.iter().any(|n| n == *t)).map(|t| t.to_string()).collect(),
        None => Vec::new(),
    }
}

/// At start, once: the 1.1 switches of the socle dropped, and web search and memory turned back on in each profile
/// this bridge runs that had them off (the family's and project agents included: neither reads anyone's data). An
/// agent set up by hand, or a profile of a Hermes the person brought, is left as it is. Whether it ran now.
pub async fn at_start(config: &Config, run: &Run) -> bool {
    if load(config).base_done {
        return false;
    }
    let weather = crate::weather::forget_switches(config);
    // the family's agent has only the socle (Alex 28/11): what members' bridges said they allowed it with their
    // calendar (family_calendar.rs, gone) is dropped; the connectors' own lists lose it at the next `sync`
    if let Err(err) = crate::family_agent::forget_calendars(config) {
        tracing::warn!(error = %err, "the family agent's calendars not forgotten");
    }
    let routines = crate::routines::forget_switches(config);
    // the fixed values of 1.2 (Alex 28/11): « fini ou t'attend » always notifies, « Initiative » always smart
    crate::agent_notify::forget_switches(config);
    if crate::agent_proactive::forget_levels(config) {
        // an agent kept « Éteinte » or « Intelligente » before: its personality's block and its tools as « Intelligente »
        for agent in config.agents.values() {
            if let Err(exc) = crate::agents_admin::render_soul(config, agent) {
                tracing::warn!(agent = %agent.name, error = %format!("{exc:#}"), "personality not rendered");
            }
            if let Err(exc) = crate::agent_tools::register(config, agent, run).await {
                tracing::warn!(agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200), "agent tools not registered");
            }
        }
    }
    if let Err(err) = crate::notebook::api::fixed_defaults(config) {
        tracing::warn!(error = %err, "the Carnet's settings not back at their defaults");
    }
    let mut turned = 0;
    for agent in config.agents.values() {
        if crate::agents_admin::managed(config, &agent.name).is_err()
            || agent.host_home.as_deref().is_some_and(|h| !h.is_empty())
            || crate::profile_files::hands_off(&crate::agents_admin::profile_folder(config, agent))
        {
            continue;
        }
        let missing = base_missing(config, agent);
        if missing.is_empty() {
            continue;
        }
        if crate::agent_runtime::is_enabled(Some(config), &agent.name) {
            let folder = crate::agents_admin::profile_folder(config, agent);
            match crate::profile_files::set_toolsets_for(config, &agent.name, &folder, &missing, &[]) {
                Ok(_) => turned += 1,
                Err(exc) => {
                    tracing::warn!(agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200),
                        "the socle's tools not turned back on: again at the next start");
                    return false;
                }
            }
            continue;
        }
        let env = crate::agents_admin::env_of(&[("HERMES_HOME", &crate::agents_admin::home_root(config, agent))]);
        let mut args: Vec<String> = [config.hermes.bin.as_str(), "-p", agent.name.as_str(), "tools", "enable"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        args.extend(missing.iter().cloned());
        args.extend(["--platform".to_string(), "api_server".to_string()]);
        match run(args, env).await {
            Ok(_) => turned += 1,
            Err(exc) => {
                tracing::warn!(agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200),
                    "the socle's tools not turned back on: again at the next start");
                return false;
            }
        }
    }
    if let Err(err) = change(config, |s| s.base_done = true) {
        tracing::warn!(error = %err, "tool-access.json not written: the socle is looked at again at the next start");
        return false;
    }
    tracing::info!(weather, routines, profiles = turned, "the socle: every agent's tools, always there");
    true
}


// -- a connected tool is for all ----------------------------------------------------------------------------------------

/// Why `agent` never takes a tool « pour tous » (None: it does).
pub fn never_why(config: &Config, agent: &AgentConfig) -> Option<&'static str> {
    if crate::family_agent::is_family(config, &agent.name) {
        return Some("family");
    }
    if crate::project_agent::is_project(config, &agent.name) {
        return Some("project");
    }
    if crate::vault::others_facing(config, &agent.name) {
        return Some("others_facing");
    }
    // « Isoler » (Alex 30/11): by the person, or by default for an outside model; nothing then, even « limité »
    if crate::agent_shared_memory::isolated_now(config, agent) {
        return Some("isolated");
    }
    if agent.host_home.as_deref().is_some_and(|h| !h.is_empty())
        || !crate::agent_shared_memory::runs_profile(config, &agent.name)
    {
        return Some("by_hand");
    }
    None
}

/// Whether `agent` is one no connected tool reaches, even « limité »: another household's (`x__household`), the
/// family's, a project's, one shared with a relative or that another household writes to.
pub(crate) fn faces_others(config: &Config, agent: &str) -> bool {
    agent.contains(crate::households::SEPARATOR)
        || config
            .agent(Some(agent))
            .and_then(|a| never_why(config, a))
            .is_some_and(|why| matches!(why, "family" | "project" | "others_facing"))
}

fn is_phone_tool(key: &str) -> bool {
    matches!(key, "calendar" | "contacts" | "reminders")
}

/// A key a tool would have once connected (`connected`), for a `limited` chosen before it is.
fn a_tool_key(key: &str) -> bool {
    let id = |rest: &str| !rest.is_empty() && rest.len() <= 300 && !rest.contains('/');
    matches!(key, "calendar" | "contacts" | "reminders" | "google_calendar" | "obsidian")
        || crate::connections::service(key).is_some()
        || ["mail:", "outlook:", "drive:"].iter().any(|p| key.strip_prefix(p).is_some_and(id))
}

/// Whether `agent` takes the tools « pour tous » (module doc).
pub fn takes_all(config: &Config, agent: &AgentConfig) -> bool {
    never_why(config, agent).is_none()
}

/// The agents that take « pour tous », sorted.
pub fn for_all(config: &Config) -> Vec<String> {
    let mut out: Vec<String> = config.agents.values().filter(|a| takes_all(config, a)).map(|a| a.name.clone()).collect();
    out.sort();
    out
}

/// A connected tool and the agents its own list gives it to now.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    /// `calendar`, `contacts`, `reminders`, `google_calendar`, `obsidian`, `mail:<account>`, `outlook:<account>`,
    /// `drive:<drive>:<folder>`, or a service's id (`notion`, `finary`).
    pub key: String,
    pub kind: &'static str,
    pub agents: Vec<String>,
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort();
    items.dedup();
    items
}

/// Every tool connected on this place, with its agents now.
pub fn connected(config: &Config) -> Vec<Tool> {
    connected_checked(config).0
}

/// [`connected`], plus whether every backing store could be read cleanly (false when a mailbox/connections encrypted
/// store could not be decrypted yet or a configured Obsidian vault is not ready yet: prevents premature `migrated`).
fn connected_checked(config: &Config) -> (Vec<Tool>, bool) {
    let mut out = Vec::new();
    let mut complete = true;
    let mut phone = |key: &str, data: serde_json::Map<String, Value>| {
        let agents = strings(data.get("agents"));
        if !agents.is_empty() {
            out.push(Tool { key: key.into(), kind: "phone", agents: sorted(agents) });
        }
    };
    phone("calendar", crate::calendar::read(config));
    phone("contacts", crate::contacts::read(config));
    phone("reminders", crate::reminders::read(config));
    match crate::mailbox::of(config).read() {
        Ok(accounts) => {
            for account in accounts {
                let id = account.get("id").map(py::py_str).unwrap_or_default();
                if !id.is_empty() {
                    out.push(Tool { key: format!("mail:{id}"), kind: "mail", agents: sorted(strings(account.get("agents"))) });
                }
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "access: mailboxes unreadable, deferring migration completion");
            complete = false;
        }
    }
    match crate::connections::store_of(config).read() {
        Ok(stored) => {
            if let Some(link) = &stored.google_calendar {
                out.push(Tool { key: "google_calendar".into(), kind: "google_calendar", agents: sorted(link.agents.clone()) });
            }
            for (drive, link) in &stored.drives {
                for folder in &link.folders {
                    out.push(Tool { key: format!("drive:{drive}:{}", folder.id), kind: "drive", agents: sorted(folder.agents.clone()) });
                }
            }
            for (service, conn) in &stored.connections {
                if conn.state == "connected" && crate::connections::service(service).is_some() {
                    out.push(Tool { key: service.clone(), kind: "service", agents: sorted(conn.agents.clone()) });
                }
            }
            for account in crate::outlook::all(config) {
                let active: Vec<String> = account
                    .link
                    .agents
                    .iter()
                    .filter(|a| crate::outlook::kept_on_the_place(config, a))
                    .cloned()
                    .collect();
                out.push(Tool { key: format!("outlook:{}", account.id), kind: "outlook", agents: sorted(active) });
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "access: connections store unreadable, deferring migration completion");
            complete = false;
        }
    }
    if config.obsidian.enabled {
        let stored = crate::obsidian::load(config);
        if crate::obsidian::ready(config, &stored) {
            out.push(Tool { key: "obsidian".into(), kind: "obsidian", agents: sorted(stored.agents.clone()) });
        } else if !stored.agents.is_empty() {
            complete = false;
        }
    }
    (out, complete)
}

/// Each of these agents' tools registered again (their Hermes fetches the new list).
async fn tools_changed(config: &Config, names: &[String], run: &Run) {
    for name in names {
        if let Some(agent) = config.agent(Some(name)) {
            if let Err(exc) = crate::agent_tools::register(config, agent, run).await {
                tracing::warn!(agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200), "agent tools not registered");
            }
        }
    }
    crate::mcp_sessions::poke();
}

fn failed(exc: HttpError) -> anyhow::Error {
    anyhow::anyhow!("{}", crate::py::py_str(&exc.detail))
}

/// Tool `key`'s own list set to `agents` (the connector's own setter, its follow-up with it).
pub async fn set_agents(config: &Config, key: &str, agents: &[String], run: &Run) -> anyhow::Result<()> {
    let wanted = sorted(agents.to_vec());
    let before = connected(config).into_iter().find(|t| t.key == key).map(|t| t.agents).unwrap_or_default();
    if before == wanted {
        return Ok(());
    }
    let changed: Vec<String> =
        wanted.iter().filter(|a| !before.contains(a)).chain(before.iter().filter(|a| !wanted.contains(a))).cloned().collect();
    match key {
        "calendar" => crate::calendar::set_agents_locked(config, &wanted)?,
        "contacts" => crate::contacts::set_agents_locked(config, &wanted)?,
        "reminders" => crate::reminders::set_agents_locked(config, &wanted)?,
        "google_calendar" => {
            crate::google_calendar::set_agents(config, &wanted).await.map_err(failed)?;
        }
        "obsidian" => {
            let agents = crate::obsidian::agents_checked(config, &wanted).map_err(failed)?;
            crate::obsidian::change(config, |s| s.agents = agents)?;
            crate::obsidian::agents_changed(config, &changed);
        }
        _ if key.starts_with("mail:") => crate::mailbox::set_account_agents(config, &key["mail:".len()..], &wanted).await?,
        _ if key.starts_with("outlook:") => {
            let id: crate::outlook::AccountId = key["outlook:".len()..].parse()?;
            crate::outlook::set_agents(config, &wanted, None, Some(id)).await.map_err(failed)?;
        }
        _ if key.starts_with("drive:") => {
            let rest = &key["drive:".len()..];
            let (drive, folder) = rest.split_once(':').ok_or_else(|| anyhow::anyhow!("no such folder"))?;
            crate::drives::set_folder_agents(config, drive, folder, &wanted).await.map_err(failed)?;
        }
        service if crate::connections::service(service).is_some() => {
            crate::connections::set_agents_of(config, service, &wanted, run).await.map_err(failed)?;
        }
        _ => anyhow::bail!("no such tool"),
    }
    tools_changed(config, &changed, run).await;
    tracing::info!(tool = %key, agents = wanted.len(), "a connected tool's agents set");
    Ok(())
}

/// One sync at a time.
static SYNC: std::sync::LazyLock<tokio::sync::Mutex<()>> = std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The agents a tool « pour tous » goes to: those that take it, and for a service with keys (Notion…) those that can
/// hold them (vault::holder).
fn all_for(config: &Config, tool: &Tool, every: &[String]) -> Vec<String> {
    let google = crate::limited_use::is_google_key(&tool.key);
    every
        .iter()
        // Google's « Limited Use »: never an agent whose model may train on what it receives (limited_use.rs)
        .filter(|a| !(google && crate::limited_use::kept(config, a)))
        .filter(|a| {
            tool.kind != "service"
                || config.agent(Some(a.as_str())).is_some_and(|agent| {
                    crate::agents_admin::managed(config, &agent.name).is_ok() && crate::vault::holder(config, agent).is_none()
                })
        })
        .cloned()
        .collect()
}

/// The lists as the access wants them: the migration once, a new tool « pour tous », each tool « pour tous » given
/// to every agent that takes it (and taken from the others). What changed.
pub async fn sync(config: &Config, run: &Run) -> Vec<String> {
    let _one = SYNC.lock().await;
    // `agent-rules.json` unreadable: every agent reads as isolated (rules.rs `closed`), the gates refuse at each call;
    // the lists stay as they are, so a « limité » list is not emptied for good by a file being written
    if crate::rules::load(config).closed {
        tracing::warn!("access: agent-rules.json unreadable, the tools' lists left as they are");
        return Vec::new();
    }
    let stored = load(config);
    let every = for_all(config);
    let (tools, complete) = connected_checked(config);
    // the tools an agent had alone before isolation took them (agent_shared_memory `tools_back`, Alex 30/11: « oui il
    // les retrouve »): back in their « limité » lists now that it left isolation
    let back = crate::agent_shared_memory::tools_back(config);
    let back_for = |key: &str| -> Vec<String> {
        back.iter().filter(|(_, keys)| keys.iter().any(|k| k == key)).map(|(a, _)| a.clone()).collect()
    };
    let mut limited = stored.limited.clone();
    let mut seen = stored.seen.clone();
    let mut done = Vec::new();
    for tool in &tools {
        let wanted = all_for(config, tool, &every);
        // its list, but never an agent other people talk to (the family's, which has only the socle, a project's, a
        // shared one), here or another household's, nor an isolated agent (« Isoler », by default on an outside model),
        // nor, for Google's tools, an agent whose model may train on what it receives (limited_use.rs)
        let google = crate::limited_use::is_google_key(&tool.key);
        let kept_from_google = |a: &str| google && crate::limited_use::kept_for_good(config, a);
        for a in tool.agents.iter().filter(|a| kept_from_google(a)) {
            // what it was told of Google's data stays out of its next turns (Hermes replays a conversation's history)
            crate::agent_shared_memory::fresh_later(config, a);
            tracing::info!(tool = %tool.key, agent = %a, "access: Google's data kept from a model that may train on it");
        }
        let restricted = |a: &str| {
            kept_from_google(a)
                || config
                    .agent(Some(a))
                    .is_some_and(|agent| crate::agent_shared_memory::isolated_now(config, agent))
        };
        let mut theirs: Vec<String> = tool
            .agents
            .iter()
            .filter(|a| !faces_others(config, a) && !restricted(a))
            .cloned()
            .collect();
        if limited.contains(&tool.key) {
            // an agent of the person's own taken out because it is isolated: noted, given back when it leaves isolation
            for a in tool.agents.iter().filter(|a| !faces_others(config, a) && restricted(a)) {
                crate::agent_shared_memory::note_taken(config, a, &tool.key);
            }
            for a in back_for(&tool.key) {
                if !theirs.contains(&a) && !faces_others(config, &a) && !restricted(&a) {
                    theirs.push(a);
                }
            }
        }
        if !stored.migrated && !seen.contains(&tool.key) && theirs != wanted {
            // 1.1's list, not every agent that takes it: the person's choice, kept (« limité »)
            limited.insert(tool.key.clone());
            tracing::info!(tool = %tool.key, "access: kept as it was (« limité »)");
        }
        seen.insert(tool.key.clone());
        let wanted = if limited.contains(&tool.key) { theirs } else { wanted };
        if tool.agents == wanted {
            continue;
        }
        match set_agents(config, &tool.key, &wanted, run).await {
            Ok(()) => done.push(tool.key.clone()),
            Err(exc) => tracing::warn!(tool = %tool.key, error = %crate::agents_admin::tail(&exc.to_string(), 200),
                "access: « pour tous » not applied (again at the next look)"),
        }
    }
    // Link Agent Wallet is opt-in per agent (not « pour tous »), yet still strips faces_others / outside-restricted
    // agents on every sync so revoked payment access disappears from disk and from the agent's profile immediately (F2).
    if crate::link_wallet::sync(config, run).await {
        done.push(crate::link_wallet::SERVICE.to_string());
    }
    let link_back = back_for(crate::agent_shared_memory::LINK_TOOL);
    if !link_back.is_empty() && crate::link_wallet::available(config) {
        let mut agents = crate::link_wallet::agents(config);
        let before = agents.len();
        for a in link_back {
            if !agents.contains(&a) {
                agents.push(a);
            }
        }
        if agents.len() != before {
            match crate::link_wallet::set_agents(config, &agents, run).await {
                Ok(_) => done.push(crate::link_wallet::SERVICE.to_string()),
                Err(exc) => tracing::warn!(error = %exc.message, "access: Link not given back (again at the next look)"),
            }
        }
    }
    if !back.is_empty() && complete {
        let given: Vec<String> = back.keys().cloned().collect();
        crate::agent_shared_memory::tools_given_back(config, &given);
    }
    // Keep `limited` entries even if a tool's agent list became empty (e.g. a phone tool cut to `[]`) or a store
    // was temporarily absent, so a limited tool never silently widens to « pour tous ».
    if let Err(err) = change(config, |s| {
        s.migrated = stored.migrated || complete;
        s.limited = limited;
        s.seen = seen;
    }) {
        tracing::warn!(error = %err, "tool-access.json not written");
    }
    done
}

/// Every minute, the lists as the access wants them (an agent made, deleted or shared, a model changed elsewhere).
pub async fn run_forever(state: AppState) {
    loop {
        let config = state.config();
        if config.hermes.enabled() {
            sync(&config, &crate::agents_admin::default_run()).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

/// The apps' listing.
pub fn listing(config: &Config) -> Value {
    let stored = load(config);
    let tools: Vec<Value> = connected(config)
        .into_iter()
        .map(|t| {
            let is_for = if stored.limited.contains(&t.key) { "limited" } else { "all" };
            json!({"tool": t.key, "kind": t.kind, "for": is_for, "agents": t.agents})
        })
        .collect();
    let never: Vec<Value> = config
        .agents
        .values()
        .filter_map(|a| never_why(config, a).map(|why| json!({"id": a.name, "why": why})))
        .collect();
    // the agents Google's tools never reach (limited_use.rs: a model off the allow list), sorted, with the provider's
    // name (the apps show their own line, no provider named: « Ce modèle peut garder ce qu’il reçoit : pas de données
    // Google. »)
    let mut names: Vec<&String> = config.agents.keys().collect();
    names.sort();
    let google: Vec<Value> = names
        .into_iter()
        .filter_map(|a| {
            let found = config.agent(Some(a))?;
            crate::limited_use::trainer(config, found).map(|(_, label)| json!({"agent": a, "provider": label}))
        })
        .collect();
    json!({"tools": tools, "for_all": for_all(config), "never": never, "google_limited_use": google})
}

async fn get_listing(State(state): State<AppState>) -> ApiResult<Response> {
    Ok(web::ok(listing(&state.config())))
}

/// « Pour tous » again, or « Limiter » to these agents (the connector's own checks apply).
async fn put_access(State(state): State<AppState>, UrlPath(key): UrlPath<String>, JsonObject(body): JsonObject) -> ApiResult<Response> {
    let config = state.config();
    let known = connected(&config).iter().any(|t| t.key == key);
    let is_phone = is_phone_tool(&key);
    let is_for = body.get("for").and_then(Value::as_str);
    // a tool not connected yet: only « limité » is kept for it (it is never « pour tous » first, then limited);
    // a limited phone tool whose list was emptied (`[]`) may still be switched back to « all »
    if !known
        && !(is_for == Some("limited") && a_tool_key(&key))
        && !(is_for == Some("all") && is_phone && load(&config).limited.contains(&key))
    {
        return Err(HttpError::new(404, "no such tool connected"));
    }
    let run = crate::agents_admin::default_run();
    match (is_for, body.get("agents")) {
        (Some("all"), _) => {
            if !known && is_phone {
                let _one = SYNC.lock().await;
                let every = for_all(&config);
                set_agents(&config, &key, &every, &run).await.map_err(|e| HttpError::new(400, e.to_string()))?;
                change(&config, |s| {
                    s.limited.remove(&key);
                    s.seen.insert(key.clone());
                })
                .map_err(anyhow::Error::from)?;
            } else {
                change(&config, |s| {
                    s.limited.remove(&key);
                })
                .map_err(anyhow::Error::from)?;
                sync(&config, &run).await;
            }
        }
        (Some("limited"), Some(Value::Array(items))) => {
            let agents: Vec<String> = items.iter().filter_map(Value::as_str).map(|a| a.trim().to_lowercase()).collect();
            if agents.iter().any(|a| config.agent(Some(a)).is_none()) {
                return Err(HttpError::new(400, "unknown agent"));
            }
            // never the family's agent, whatever the person ticks: it has only the socle (Alex 28/11); nor a project
            // agent or a shared one (« Jamais pour les agents qui parlent à d'autres personnes »)
            if agents.iter().any(|a| crate::family_agent::is_family(&config, a)) {
                return Err(HttpError::new(400, "the family's agent has only the socle"));
            }
            if agents.iter().any(|a| faces_others(&config, a)) {
                return Err(HttpError::new(400, "never an agent other people talk to"));
            }
            // Google's « Limited Use » before « isolated »: taking it out of isolation would change nothing
            if crate::limited_use::is_google_key(&key) {
                if let Some(a) = agents.iter().find(|a| crate::limited_use::kept(&config, a)) {
                    return Err(crate::limited_use::refusal_detail(&config, a));
                }
            }
            if let Some(a) = agents.iter().find(|a| {
                config
                    .agent(Some(a))
                    .is_some_and(|agent| crate::agent_shared_memory::isolated_now(&config, agent))
            }) {
                return Err(crate::agent_shared_memory::isolated_refusal_http(&config, a));
            }
            let _one = SYNC.lock().await;
            // Apply to the connector (including phone tools currently at `[]`) BEFORE persisting `limited` so a 400
            // error never leaves `tool-access.json` inconsistent.
            if known || is_phone {
                set_agents(&config, &key, &agents, &run).await.map_err(|e| HttpError::new(400, e.to_string()))?;
            }
            change(&config, |s| {
                s.limited.insert(key.clone());
                if known || is_phone {
                    s.seen.insert(key.clone());
                }
            })
            .map_err(anyhow::Error::from)?;
        }
        _ => return Err(HttpError::new(400, "for: \"all\", or for: \"limited\" with agents: [...]")),
    }
    Ok(web::ok(listing(&config)))
}

/// « Peut modifier » of a share of the phone for every agent (phone_rights.rs `set_all`); the agents whose right
/// changed get their tools again.
async fn rights_all(state: AppState, source: &'static str, body: crate::phone_rights::RightsAll) -> ApiResult<Response> {
    let config = state.config();
    let (c, on) = (config.clone(), body.write);
    let changed = tokio::task::spawn_blocking(move || match source {
        "calendar" => crate::calendar::set_write_all(&c, on),
        "contacts" => crate::contacts::set_write_all(&c, on),
        _ => crate::reminders::set_write_all(&c, on),
    })
    .await
    .map_err(anyhow::Error::from)?
    .map_err(anyhow::Error::from)?;
    let run = crate::agents_admin::default_run();
    tools_changed(&config, &changed, &run).await;
    Ok(web::ok(json!({"write": on, "agents": changed})))
}

async fn calendar_rights_all(State(state): State<AppState>, web::Json(body): web::Json<crate::phone_rights::RightsAll>) -> ApiResult<Response> {
    rights_all(state, "calendar", body).await
}

async fn contacts_rights_all(State(state): State<AppState>, web::Json(body): web::Json<crate::phone_rights::RightsAll>) -> ApiResult<Response> {
    rights_all(state, "contacts", body).await
}

async fn reminders_rights_all(State(state): State<AppState>, web::Json(body): web::Json<crate::phone_rights::RightsAll>) -> ApiResult<Response> {
    rights_all(state, "reminders", body).await
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/tools/access", get(get_listing))
        .route("/tools/{tool}/access", put(put_access))
        .route("/calendar/rights/all", put(calendar_rights_all))
        .route("/contacts/rights/all", put(contacts_rights_all))
        .route("/reminders/rights/all", put(reminders_rights_all))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn config_in(dir: &std::path::Path) -> Config {
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.join("bridge.db").to_string_lossy().into_owned();
        config.hermes.bin = "/opt/hermes".into();
        config.hermes.hub_url = "http://127.0.0.1:9".into();
        config.hermes.home = dir.join("hub").to_string_lossy().into_owned();
        config.hermes.isolated = true;
        // the install's model, the person's own (an agent whose model the bridge cannot tell takes nothing « pour tous »)
        std::fs::create_dir_all(dir.join("hub")).unwrap();
        std::fs::write(dir.join("hub/config.yaml"), "model:\n  provider: lmstudio\n").unwrap();
        for name in ["vie", "budget"] {
            let agent = AgentConfig {
                name: name.into(),
                hermes_url: format!("http://127.0.0.1:9/p/{name}"),
                ..Default::default()
            };
            config.agents.insert(name.into(), agent);
        }
        config
    }

    fn recorder() -> (Run, Arc<Mutex<Vec<Vec<String>>>>) {
        let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let kept = seen.clone();
        let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
            kept.lock().unwrap().push(args);
            Box::pin(async { Ok(String::new()) })
        });
        (run, seen)
    }

    /// 1.2 (red before: the 1.1 switches stayed): the socle's switches of before are dropped once, web search and
    /// memory come back in a profile that had them off, « Fichiers » is left as the install keeps it.
    #[tokio::test]
    async fn the_socle_comes_back_once_for_every_agent() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let weather = PathBuf::from(config.data_dir()).join("weather");
        std::fs::create_dir_all(&weather).unwrap();
        std::fs::write(weather.join("agents.json"), r#"{"agents": ["vie"]}"#).unwrap();
        std::fs::write(PathBuf::from(config.data_dir()).join("routines.json"), r#"{"routines": [], "off": ["budget"]}"#)
            .unwrap();
        let profile = PathBuf::from(&config.hermes.home).join("profiles/budget");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("config.yaml"), "platform_toolsets:\n  api_server: [terminal, vision]\n").unwrap();
        assert!(crate::weather::enabled(&config, "budget") && crate::routines::enabled(&config, "budget"));
        let (run, seen) = recorder();
        assert!(at_start(&config, &run).await);
        assert!(!weather.join("agents.json").exists());
        let routines = std::fs::read_to_string(PathBuf::from(config.data_dir()).join("routines.json")).unwrap();
        assert!(!routines.contains("off"), "{routines}");
        let ran = seen.lock().unwrap().clone();
        assert_eq!(ran, vec![["/opt/hermes", "-p", "budget", "tools", "enable", "web", "memory", "--platform", "api_server"]
            .iter().map(|s| s.to_string()).collect::<Vec<_>>()]);
        assert!(load(&config).base_done);
        // once
        assert!(!at_start(&config, &run).await);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn the_settings_never_turn_the_socle_off() {
        let off = |name: &str| [(name.to_string(), false)].into_iter().collect::<indexmap::IndexMap<String, bool>>();
        for name in ["web", "memory", "file", "cronjob"] {
            assert!(refused(&off(name), None, None).is_some(), "{name}");
        }
        assert!(refused(&off("terminal"), None, None).is_none());
        assert!(refused(&Default::default(), Some(false), None).is_some());
        assert!(refused(&Default::default(), None, Some(false)).is_some());
        assert!(refused(&Default::default(), Some(true), Some(true)).is_none());
    }

    fn agent(config: &mut Config, name: &str) {
        let agent = AgentConfig { name: name.into(), hermes_url: format!("http://127.0.0.1:9/p/{name}"), ..Default::default() };
        config.agents.insert(name.into(), agent);
    }

    fn data(config: &Config, name: &str, text: &str) {
        let dir = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }

    fn agents_of(config: &Config, key: &str) -> Vec<String> {
        connected(config).into_iter().find(|t| t.key == key).map(|t| t.agents).unwrap_or_default()
    }

    /// Obligatory (1.2): a tool « pour tous » never reaches the family's agent, a project agent, an agent shared with
    /// a relative, nor one on an outside model; a new agent of the person's gets it at once, one shared later loses
    /// it. Red before: no « pour tous » at all (the list stayed as the person ticked it).
    #[tokio::test]
    async fn a_tool_for_all_never_reaches_the_agents_other_people_talk_to() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config_in(dir.path());
        for name in ["famille", "projet", "cuisine", "gpt"] {
            agent(&mut config, name);
        }
        data(&config, "family-agent.json", r#"{"agent": "famille"}"#);
        data(&config, "project-agents.json", r#"{"projects": {"projet": {"name": "Lisbonne", "ends": 1.0e10, "archived": null}}}"#);
        data(&config, "households.json", r#"{"households": {"lea": {"name": "Léa"}}}"#);
        data(&config, "agent-shares.json", r#"{"shared": {"cuisine": ["lea"]}}"#);
        let gpt = PathBuf::from(&config.hermes.home).join("profiles/gpt");
        std::fs::create_dir_all(&gpt).unwrap();
        std::fs::write(gpt.join("config.yaml"), "model:\n  provider: openai-codex\n  default: gpt-6.1\n").unwrap();
        // the person's agents only (the others have their reason)
        assert_eq!(for_all(&config), ["budget", "vie"]);
        let never: Vec<(String, String)> = listing(&config)["never"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| (n["id"].as_str().unwrap().to_string(), n["why"].as_str().unwrap().to_string()))
            .collect();
        for (id, why) in [("famille", "family"), ("projet", "project"), ("cuisine", "others_facing"), ("gpt", "isolated")] {
            assert!(never.contains(&(id.to_string(), why.to_string())), "{id}: {never:?}");
        }
        // 1.1's contacts were every one of them: « pour tous »; the calendar only Vie's: kept « limité »
        crate::contacts::set_agents_locked(&config, &["budget".into(), "vie".into()]).unwrap();
        crate::calendar::set_agents_locked(&config, &["vie".into()]).unwrap();
        let (run, _) = recorder();
        sync(&config, &run).await;
        assert!(load(&config).limited.contains("calendar") && !load(&config).limited.contains("contacts"));
        assert_eq!(agents_of(&config, "calendar"), ["vie"], "what the person limited stays limited");
        // a new agent of the person's: « pour tous » reaches it at once; never the others
        agent(&mut config, "jardin");
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "contacts"), ["budget", "jardin", "vie"]);
        assert_eq!(agents_of(&config, "calendar"), ["vie"]);
        // Budget shared with Léa: it loses the tool « pour tous », at the next sync (made at the share itself)
        data(&config, "agent-shares.json", r#"{"shared": {"cuisine": ["lea"], "budget": ["lea"]}}"#);
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "contacts"), ["jardin", "vie"]);
        // a tool connected later: « pour tous »
        crate::reminders::set_agents_locked(&config, &["jardin".into()]).unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "reminders"), ["jardin", "vie"]);
        for key in ["contacts", "reminders"] {
            assert!(!agents_of(&config, key).iter().any(|a| ["famille", "projet", "cuisine", "gpt", "budget"].contains(&a.as_str())));
        }
    }

    /// apps-tools-fix-1-2.md points 2-3: « Limiter » chosen while a tool is being set up (a mailbox, Obsidian) is
    /// kept, and the tool never starts « pour tous » once it is there; a key no tool would have is never kept.
    #[tokio::test]
    async fn a_tool_limited_before_it_is_connected_starts_limited() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let (run, _) = recorder();
        sync(&config, &run).await;
        assert!(a_tool_key("reminders") && a_tool_key("mail:0123") && a_tool_key("drive:google:abc") && a_tool_key("notion"));
        assert!(!a_tool_key("nope") && !a_tool_key("mail:") && !a_tool_key("mail:a/b") && !a_tool_key("health"));
        // what `PUT /v1/tools/reminders/access {for: limited}` keeps for a tool not there yet
        change(&config, |s| {
            s.limited.insert("reminders".into());
        })
        .unwrap();
        sync(&config, &run).await;
        assert!(load(&config).limited.contains("reminders"), "kept until the tool is there");
        crate::reminders::set_agents_locked(&config, &["vie".into()]).unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "reminders"), ["vie"], "never « pour tous » first");
        assert!(load(&config).limited.contains("reminders") && load(&config).seen.contains("reminders"));
    }

    /// Alex 30/11 (« oui il les retrouve »): an agent given a tool alone (a « limité » list) loses it while isolated and
    /// gets it back when taken out, whether the person isolated it or a model changed it.
    #[tokio::test]
    async fn isoler_takes_a_limited_tool_and_taking_out_gives_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config_in(dir.path());
        agent(&mut config, "maison");
        let (run, _) = recorder();
        change(&config, |s| {
            s.limited.insert("reminders".into());
        })
        .unwrap();
        crate::reminders::set_agents_locked(&config, &["vie".into(), "budget".into()]).unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "reminders"), ["budget", "vie"]);
        let vie = config.agent(Some("vie")).unwrap().clone();
        // isolated by the person: out of the list
        crate::agent_shared_memory::apply_isolation(&config, &vie, true, 1.0).unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "reminders"), ["budget"], "isolated, it keeps a tool given to it alone");
        // taken out: back in the list, and only there (« pour tous » or other lists untouched)
        crate::agent_shared_memory::apply_isolation(&config, &vie, false, 2.0).unwrap();
        sync(&config, &run).await;
        let mut back = agents_of(&config, "reminders");
        back.sort();
        assert_eq!(back, ["budget", "vie"], "taken out of isolation, it doesn't get its tool back");
        assert!(crate::agent_shared_memory::read(&config).tools_back.is_empty(), "given back once");
        // its model goes outside by SSH: the sync takes it out before the guard ever sees it, the person's yes gives
        // it back (« Oui »)
        let profile = PathBuf::from(&config.hermes.home).join("profiles/vie");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("config.yaml"), "model:\n  provider: openai-codex\n  default: gpt-6.1\n").unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "reminders"), ["budget"]);
        crate::agent_shared_memory::guard_full_at(&config, &vie, 3.0);
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "reminders"), ["budget"]);
        crate::agent_shared_memory::apply_isolation(&config, &vie, false, 4.0).unwrap();
        sync(&config, &run).await;
        let mut back = agents_of(&config, "reminders");
        back.sort();
        assert_eq!(back, ["budget", "vie"], "the yes gives back what it had");
    }

    /// The yes never gives what was not given before (Alex 30/11): an agent on an outside model from its start, never
    /// in a « limité » list, taken out of isolation, is in no list it was not in.
    #[tokio::test]
    async fn the_yes_gives_back_nothing_that_was_not_given_before() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config_in(dir.path());
        agent(&mut config, "gpt");
        let gpt_profile = PathBuf::from(&config.hermes.home).join("profiles/gpt");
        std::fs::create_dir_all(&gpt_profile).unwrap();
        std::fs::write(gpt_profile.join("config.yaml"), "model:\n  provider: openai-codex\n  default: gpt-6.1\n").unwrap();
        let (run, _) = recorder();
        change(&config, |s| {
            s.limited.insert("reminders".into());
        })
        .unwrap();
        crate::reminders::set_agents_locked(&config, &["vie".into()]).unwrap();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::agent_shared_memory::guard_full_at(&config, &gpt, 1.0);
        sync(&config, &run).await;
        crate::agent_shared_memory::apply_isolation(&config, &gpt, false, 2.0).unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "reminders"), ["vie"], "the yes gave a tool that was never given");
        assert!(crate::agent_shared_memory::read(&config).tools_back.is_empty());
        // a tool « pour tous » it takes now, as any agent out of isolation
        assert!(for_all(&config).contains(&"gpt".to_string()));
    }

    /// Obligatory (1.2, coordinator 29/11): the family's agent has only the socle (Alex 28/11). A member's calendar,
    /// contacts or reminders it was given before (a list the person limited, another household's family agent
    /// `<agent>__<household>` too) are taken from it at the migration, and what members' bridges said they allowed it
    /// with their calendars (family_calendar.rs, gone) is forgotten. Red on 131f4cb12 (red_1_2.rs): those stayed.
    #[tokio::test]
    async fn a_limited_list_never_keeps_the_familys_agent() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config_in(dir.path());
        agent(&mut config, "famille");
        agent(&mut config, "projet");
        data(&config, "family-agent.json", r#"{"agent": "famille", "calendars": {"famille": {"lea": {"read": true, "write": true}}}}"#);
        data(&config, "project-agents.json", r#"{"projects": {"projet": {"name": "Lisbonne", "ends": 1.0e10, "archived": null}}}"#);
        // (a project agent too: never an agent other people talk to, apps-tools-fix-1-2.md point 5)
        crate::calendar::set_agents_locked(&config, &["famille".into(), "projet".into(), "vie".into(), "maison__lea".into()]).unwrap();
        crate::contacts::set_agents_locked(&config, &["famille".into(), "budget".into()]).unwrap();
        crate::reminders::set_agents_locked(&config, &["famille".into(), "budget".into(), "vie".into()]).unwrap();
        let (run, _) = recorder();
        assert!(at_start(&config, &run).await);
        let state = std::fs::read_to_string(PathBuf::from(config.data_dir()).join("family-agent.json")).unwrap();
        assert!(!state.contains("calendars") && state.contains("famille"), "{state}");
        sync(&config, &run).await;
        assert!(load(&config).limited.contains("calendar") && load(&config).limited.contains("contacts"));
        assert_eq!(agents_of(&config, "calendar"), ["vie"]);
        assert_eq!(agents_of(&config, "contacts"), ["budget"]);
        assert_eq!(agents_of(&config, "reminders"), ["budget", "vie"], "every agent of the person's: « pour tous »");
        assert!(!load(&config).limited.contains("reminders"));
        assert!(!for_all(&config).contains(&"famille".to_string()));
        // written back in by anything else: the next look takes it away again
        crate::calendar::set_agents_locked(&config, &["famille".into(), "vie".into()]).unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "calendar"), ["vie"]);
    }

    #[tokio::test]
    async fn red_review_c_a_limited_phone_tool_cut_to_nobody_never_becomes_for_all() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let (run, _) = recorder();
        crate::calendar::set_agents_locked(&config, &["vie".into()]).unwrap();
        sync(&config, &run).await;
        assert!(load(&config).limited.contains("calendar"), "1.1's list kept « limité »");
        crate::calendar::set_agents_locked(&config, &[]).unwrap();
        sync(&config, &run).await;
        crate::calendar::set_agents_locked(&config, &["vie".into()]).unwrap();
        sync(&config, &run).await;
        assert_eq!(agents_of(&config, "calendar"), ["vie"], "the person's « limité » forgotten: given to every agent");
    }

    #[tokio::test]
    async fn red_review_c_unreadable_store_at_first_sync_does_not_widen_tools() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let (run, _) = recorder();
        // Corrupted / still-sealed connections store present at first sync: must NOT mark migrated=true yet
        let conn_dir = PathBuf::from(config.data_dir()).join("connections");
        std::fs::create_dir_all(&conn_dir).unwrap();
        std::fs::write(conn_dir.join("connections.json.enc"), "not-decryptable-yet").unwrap();
        sync(&config, &run).await;
        assert!(!load(&config).migrated, "migrated set true even though connections store could not be read");
    }
}
