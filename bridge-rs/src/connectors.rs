//! Connectors an agent makes on request (owner decision 2026-10-28, internal/next/agent-connectors.md; the apps' API:
//! internal/next/agent-connectors-api.md). « Crée-moi un connecteur Garmin »: the agent builds a small MCP server (or a
//! script) in its own sandbox, asks for the password with `ask_secret` (secrets.rs: a card, the vault), then registers
//! it with `connector_register`. One that uses a secret of the person's (or comes from a template, someone else's code)
//! asks ONE approval card that says what it does, the sites it reaches, the secrets it uses and when it runs; one that
//! uses none is approved at once and its agent says so (owner 10/12, `needs_card`); one that runs on its own (a
//! watcher, or on a clock: `runs_alone`) only when made or changed in its person's own turn (owner 10/12: « Une
//! routine qui vient d'une page doit être validée. Si c'est dans le chat avec la personne, pas de validation. »),
//! anywhere else its card asks, as before. Approved, it
//! appears in the agent's tools in the apps (icon, switch, detail page) and in its Hermes as an MCP entry of its own,
//! `bipconn_<slug>`, served by the bridge, which runs the connector in the agent's sandbox for each call
//! (connectors_run.rs).
//!
//! What holds « l'agent ne voit pas ton mot de passe », all three together:
//! - **the fingerprint**: approval pins a SHA-256 over the connector's folder and runs a copy of exactly those files;
//!   any change (`connector_update`, or files changed in its folder, found before each run) means « à réapprouver »
//!   and no run until the person approves again (one with no secret is pinned again at once);
//! - **the blanking**: whatever the connector sends back has every secret value (raw, URL-encoded, base64, hex)
//!   replaced by « [secret] » before Hermes, the model, the history or a log line sees it;
//! - **the allowed sites**: its container reaches only the hosts on its card, through the egress proxy's strict side.
//!
//! Tools of the agents (MCP entry `bipagents_connectors`, same token as `bipagents`), for agents that may hold
//! credentials and whose sandbox is isolated, and for those of the shared hub, which move into their own space at
//! their first `ask_secret` or `connector_register` (own_space.rs) — never the family's agent nor a project agent: `ask_secret`,
//! `connector_register`, `connector_update`, `connector_remove`, `connector_list`.
//!
//! `<data>/connectors/connectors.json` (0600): per agent, its connectors (and each one's proxy token);
//! `<data>/connectors/<agent>/<id>/code/` the approved copy, `…/icon` its site's icon.
//!
//! No Python counterpart.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get as get_route, post};
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Notify;
use unicode_normalization::UnicodeNormalization;

use crate::agents_admin::Run;
use crate::app::AppState;
use crate::card_pay::{Asker, ToolServer};
use crate::config::{AgentConfig, Config};
use crate::connectors_run as runner;
use crate::secrets;
use crate::tools_knowledge::tool_text;
use crate::web::{self, ApiResult, HttpError};
use crate::{py, Dict};

pub const SERVER_NAME: &str = "bipagents_connectors";
pub const PATH: &str = "/v1/agent-tools/connectors";
/// Each approved connector's own MCP entry (`<base>/v1/agent-tools/connector/<id>`).
pub const CONNECTOR_PATH: &str = "/v1/agent-tools/connector";
pub const ENTRY_PREFIX: &str = "bipconn_";
pub const RUN_PREFIX: &str = "bip-conn-";
pub const ASK_SECRET: &str = "ask_secret";
pub const REGISTER: &str = "connector_register";
pub const UPDATE: &str = "connector_update";
pub const REMOVE: &str = "connector_remove";
pub const LIST: &str = "connector_list";
/// The tools whose call waits for the person's answer on this card (`wait_answer`; turn_status.rs `HOLDING`: the
/// person's wait). Not the list nor a removal: they ask nothing.
pub const HOLDS_THE_CALL: &[&str] = &[REGISTER, UPDATE];
/// Seconds Hermes waits for these tools (the person may take a while to answer a card, then, for « Je le taperai
/// moi-même », to sign in themselves in the agent's browser: secrets.rs `ASK_TIMEOUT` + `HAND_WAIT`).
pub const TOOL_TIMEOUT: u32 = 1000;
/// Seconds Hermes waits for a connector's call.
pub const ENTRY_TIMEOUT: u32 = 180;
/// How long the agent's call waits for the person's approval before saying it still waits.
const ASK_WAIT: Duration = Duration::from_secs(330);
pub const MAX_CONNECTORS: usize = 20;
pub const MAX_SITES: usize = 10;
pub const MAX_SECRETS: usize = 6;

pub const PENDING: &str = "pending";
pub const APPROVED: &str = "approved";
pub const REAPPROVE: &str = "reapprove";

/// The symbols an agent picks from, shared with the apps (`sf` iOS, `material` Android).
pub const ICONS_JSON: &str = include_str!("../assets/connectors/icons.json");

static ICONS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(ICONS_JSON).unwrap_or(json!({"icons": []})));

/// The icon entry of `key` (the default's when unknown).
pub fn icon_of(key: &str) -> Value {
    let icons = ICONS.get("icons").and_then(Value::as_array).cloned().unwrap_or_default();
    let found = icons.iter().find(|i| i.get("key").and_then(Value::as_str) == Some(key));
    let default = ICONS.get("default").and_then(Value::as_str).unwrap_or("plug");
    found.or_else(|| icons.iter().find(|i| i.get("key").and_then(Value::as_str) == Some(default))).cloned().unwrap_or(json!({}))
}

pub fn icon_keys() -> Vec<String> {
    ICONS
        .get("icons")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|i| i.get("key").and_then(Value::as_str).map(str::to_string)).collect())
        .unwrap_or_default()
}

// --- the store -------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Schedule {
    pub when: String,
    pub mechanical: bool,
    pub tool: String,
    pub arguments: Value,
}

/// A watcher (watchers.rs): its program runs every `every` with no model call and wakes the agent only when its state
/// changes (`on_change`) or its condition holds (`on_condition`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Watch {
    /// « 15m », « 1h », « 1d »… (watchers.rs `parse_every`).
    pub every: String,
    /// `on_change` or `on_condition`.
    pub notify: String,
    /// A watcher made for a purchase (« préviens-moi quand les billets sont en vente »): what, where, the price
    /// expected; its detail shows « Prêt à acheter » (urgent_pay.rs `purchase_view`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purchase: Option<Purchase>,
    /// Its end (task_frame.rs): its last moment (Unix seconds); none: until its person stops it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<f64>,
    /// « Préviens-moi quand… »: it stops once it told its person.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    /// `until` set by default (its agent's own idea, no end given): « Garder ? » before it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub default_end: bool,
}

/// What a purchase watcher is for.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Purchase {
    /// The shop's host (« ticketmaster.fr »).
    pub site: String,
    /// What to buy, in a few words.
    pub what: String,
    /// The price expected, in cents (0: not known).
    pub cents: i64,
    pub currency: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CardInfo {
    pub id: String,
    pub at: f64,
    /// `new`, `update` or `changed`.
    pub change: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LastRun {
    pub at: String,
    pub ok: bool,
    pub message: String,
    pub via: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Connector {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub icon: String,
    pub sites: Vec<String>,
    /// Its folder in the agent's sandbox (`/workspace/connecteurs/garmin`).
    pub folder: String,
    pub entry: String,
    /// `mcp` or `script`.
    pub kind: String,
    pub declared_tools: Vec<ToolInfo>,
    /// Its server's `tools/list` (blanked), once approved.
    pub tools: Vec<Value>,
    pub secrets: Vec<String>,
    pub schedule: Option<Schedule>,
    /// A watcher's check (then `kind` is `script` and `schedule` none).
    pub watch: Option<Watch>,
    pub unofficial: bool,
    pub status: String,
    pub enabled: bool,
    /// The approved files' SHA-256.
    pub fingerprint: String,
    /// The files on the card waiting.
    pub pending_fingerprint: String,
    pub card: Option<CardInfo>,
    pub proxy_token: String,
    pub created_at: String,
    pub approved_at: Option<String>,
    pub updated_at: String,
    pub last_run: Option<LastRun>,
    /// When the schedule last ran it (Unix seconds; set at approval so it doesn't run at once).
    pub last_scheduled: f64,
    pub icon_type: Option<String>,
    /// Came from a model (« Partager comme modèle », templates.rs): approved by this person only, never by its creator.
    pub from_template: bool,
    /// The secrets' kind and identifier label a model gave (none of the creator's values): the secret card uses them.
    pub secret_hints: Vec<SecretHint>,
    /// A watcher's frame (task_frame.rs): its card « Réparer / Arrêter » or « Garder ? » waiting.
    #[serde(skip_serializing_if = "crate::task_frame::Frame::is_empty")]
    pub frame: crate::task_frame::Frame,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SecretHint {
    pub name: String,
    pub kind: String,
    pub identifier_label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub agents: BTreeMap<String, Vec<Connector>>,
}

static LOCK: Mutex<()> = Mutex::new(());

fn folder(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("connectors")
}

fn store_path(config: &Config) -> PathBuf {
    folder(config).join("connectors.json")
}

pub fn code_dir(config: &Config, agent: &str, id: &str) -> PathBuf {
    folder(config).join(agent).join(id).join("code")
}

/// The connector's private state (0700, under the bridge's data, which no agent reaches): mounted at `/state` in its
/// runs only. Made when missing.
pub fn state_dir(config: &Config, agent: &str, id: &str) -> PathBuf {
    let path = folder(config).join(agent).join(id).join("state");
    if !path.is_dir() {
        let _ = std::fs::create_dir_all(&path);
    }
    let _ = py::chmod(&path.to_string_lossy(), 0o700);
    path
}

fn icon_path(config: &Config, agent: &str, id: &str) -> PathBuf {
    folder(config).join(agent).join(id).join("icon")
}

pub fn load(config: &Config) -> Store {
    std::fs::read_to_string(store_path(config)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// A change to the store, saved (0600), then the proxy's policy (the connectors' credentials and sites).
pub fn change<T>(config: &Config, f: impl FnOnce(&mut Store) -> T) -> std::io::Result<T> {
    let out = {
        let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut store = load(config);
        let out = f(&mut store);
        let body = serde_json::to_vec_pretty(&store).map_err(std::io::Error::other)?;
        let path = store_path(config);
        std::fs::create_dir_all(folder(config))?;
        py::chmod(&folder(config).to_string_lossy(), 0o700)?;
        let tmp = path.with_extension("part");
        py::write_with_mode(&tmp.to_string_lossy(), &body, 0o600)?;
        std::fs::rename(&tmp, &path)?;
        out
    };
    if let Err(exc) = crate::sandbox_sites::ensure_policy(config) {
        tracing::warn!(target: "bipbridge::connectors", error = %exc, "proxy policy not written");
    }
    Ok(out)
}

pub fn get(config: &Config, agent: &str, id: &str) -> Option<Connector> {
    load(config).agents.get(agent)?.iter().find(|c| c.id == id).cloned()
}

fn find<'a>(store: &'a mut Store, agent: &str, id: &str) -> Option<&'a mut Connector> {
    store.agents.get_mut(agent)?.iter_mut().find(|c| c.id == id)
}

/// A connector of `agent` switched on or off (the app's switch, or a « Oui » on a tool card: tool_asks.rs); on only
/// once approved.
pub fn set_enabled(config: &Config, agent: &str, id: &str, on: bool) -> anyhow::Result<()> {
    let found = change(config, |store| {
        let c = find(store, agent, id)?;
        if on && c.status != APPROVED {
            return Some(false);
        }
        c.updated_at = crate::vault::now();
        if on {
            // a « Oui » to its agent's card « Connecteur « X » » (tool_asks.rs): as any way back on (review 2, B1 bis)
            switched_on(c, py::time_time());
        } else {
            c.enabled = false;
            // switched off: its card « Réparer / Arrêter » has its answer (task_frame.rs)
            drop_fix(config, c);
        }
        Some(true)
    })?;
    match found {
        Some(true) => Ok(()),
        Some(false) => anyhow::bail!("the connector is not approved"),
        None => anyhow::bail!("no such connector"),
    }
}

pub fn of_agent(config: &Config, agent: &str) -> Vec<Connector> {
    load(config).agents.get(agent).cloned().unwrap_or_default()
}

pub fn all(config: &Config) -> Vec<(String, Connector)> {
    load(config).agents.into_iter().flat_map(|(a, list)| list.into_iter().map(move |c| (a.clone(), c))).collect()
}

/// The name a connector gives the proxy.
pub fn proxy_name(id: &str) -> String {
    format!("conn-{id}")
}

/// The proxy's entries for the connectors that may run: their credentials' hash, their hosts, strict.
pub fn proxy_identities(config: &Config) -> Vec<(String, Value)> {
    all(config)
        .into_iter()
        .filter(|(_, c)| c.status == APPROVED && c.enabled && !c.proxy_token.is_empty())
        .map(|(_, c)| {
            (
                proxy_name(&c.id),
                json!({"key": crate::agent_tools::digest(&c.proxy_token), "hosts": c.sites, "connector": true}),
            )
        })
        .collect()
}

/// The connectors that use secret `name` of `agent` (the vault's listing).
pub fn used_by(config: &Config, agent: &str, name: &str) -> Vec<Value> {
    of_agent(config, agent)
        .into_iter()
        .filter(|c| c.secrets.iter().any(|s| s == name))
        .map(|c| json!({"id": c.id, "name": c.name}))
        .collect()
}

pub fn set_last_run(config: &Config, agent: &str, id: &str, ok: bool, message: &str, via: &str) {
    let _ = change(config, |store| {
        if let Some(c) = find(store, agent, id) {
            c.last_run =
                Some(LastRun { at: crate::vault::now(), ok, message: crate::browsers::pyx::head(message, 300).to_string(), via: via.into() });
        }
    });
}

pub(crate) fn claim_schedule(config: &Config, agent: &str, id: &str, expected: f64, at: f64) -> bool {
    change(config, |store| {
        let Some(c) = find(store, agent, id) else { return false };
        if !c.enabled || c.status != APPROVED || c.last_scheduled != expected {
            return false;
        }
        c.last_scheduled = at;
        true
    }).unwrap_or(false)
}

pub fn set_scheduled(config: &Config, agent: &str, id: &str, at: f64) {
    let _ = change(config, |store| {
        if let Some(c) = find(store, agent, id) {
            c.last_scheduled = at;
        }
    });
}

pub fn save_icon(config: &Config, agent: &str, id: &str, data: &[u8]) {
    let path = icon_path(config, agent, id);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if py::write_with_mode(&path.to_string_lossy(), data, 0o600).is_ok() {
        let kind = crate::favicons::image_type(data).to_string();
        let _ = change(config, |store| {
            if let Some(c) = find(store, agent, id) {
                c.icon_type = Some(kind);
            }
        });
    }
}

// --- who gets them ---------------------------------------------------------------------------------------------------

/// Whether `agent` may make connectors: it may hold credentials (own_space.rs `may_hold`: in the hub, the person's
/// agents hold them right there), its sandbox is isolated, and it is neither the family's agent nor a project agent
/// (both closed).
pub fn offered(config: &Config, agent: &AgentConfig) -> bool {
    if crate::family_agent::is_family(config, &agent.name) || crate::project_agent::is_project(config, &agent.name) {
        return false;
    }
    crate::own_space::may_hold(config, agent) && crate::sandbox::isolates(config, agent)
}

fn base_url(config: &Config) -> String {
    let base = crate::agent_tools::url_with(config, "");
    base.split('?').next().unwrap_or("").trim_end_matches(crate::agent_tools::PATH).to_string()
}

pub fn tools_url(config: &Config) -> String {
    format!("{}{PATH}?v={}", base_url(config), crate::agent_tools::version_of(&tools()))
}

/// The tools a connector's entry lists to Hermes: as its program declares them, without their `outputSchema`
/// (FastMCP declares one for every typed tool). With one, Hermes' MCP client refuses any answer without a fitting
/// `structuredContent` (an exception, a strike for its breaker, and the model never reads the answer): the bridge's
/// refusals (the connector off, waiting for approval…) and its plain third failure are text only (review 1, 14/11).
/// The program's own `structuredContent` still reaches the model (Hermes passes it beside the text).
pub fn served_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| match tool {
            Value::Object(map) => Value::Object(map.iter().filter(|(k, _)| *k != "outputSchema").map(|(k, v)| (k.clone(), v.clone())).collect()),
            other => other.clone(),
        })
        .collect()
}

pub fn entry_name(slug: &str) -> String {
    format!("{ENTRY_PREFIX}{slug}")
}

/// The connector's slug in one of its tools' names as Hermes gives them (`mcp__bipconn_garmin__get_activities` →
/// `garmin`); None for any other tool.
pub fn slug_of_tool(tool: &str) -> Option<&str> {
    let (slug, name) = tool.strip_prefix("mcp__")?.strip_prefix(ENTRY_PREFIX)?.split_once("__")?;
    (!slug.is_empty() && !name.is_empty()).then_some(slug)
}

/// A connector's tool → its connector's name as the person reads it (« Météo du Grand-Est »), among `connectors`
/// (the agent's): what the apps and the automatic « Étapes » say instead of the tool's own name (scripts/tool-labels.py:
/// « J'utilise Météo du Grand-Est… », « Utiliser Météo du Grand-Est »). None for any other tool.
pub fn service_in(connectors: &[Connector], tool: &str) -> Option<String> {
    let slug = slug_of_tool(tool)?;
    connectors.iter().find(|c| c.slug == slug).map(|c| c.name.trim().to_string()).filter(|n| !n.is_empty())
}

/// [`service_in`] the connectors of `agent` (read only for a connector's tool).
pub fn service_of(config: &Config, agent: &str, tool: &str) -> Option<String> {
    slug_of_tool(tool)?;
    service_in(&of_agent(config, agent), tool)
}

fn connector_url(config: &Config, conn: &Connector) -> String {
    format!("{}{CONNECTOR_PATH}/{}?v={}", base_url(config), conn.id, &conn.fingerprint[..conn.fingerprint.len().min(12)])
}

/// The connectors' tools kept out of Hermes' tool search (tool_diet.rs): an approved connector is called like any tool.
pub fn direct_entries(config: &Config, agent: &AgentConfig) -> Vec<String> {
    of_agent(config, &agent.name)
        .iter()
        .filter(|c| c.status == APPROVED)
        .flat_map(|c| {
            c.tools
                .iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str))
                .map(|t| format!("!mcp__{}__{t}", entry_name(&c.slug)))
                .collect::<Vec<_>>()
        })
        .take(24)
        .collect()
}

/// The `bipconn_*` entries taken out of the agent's profile when they're not wanted any more.
fn remove_entries(config: &Config, agent: &AgentConfig, keep: &[String]) -> bool {
    use crate::agents_admin::pyyaml;
    let Some(folder) = crate::shares::profile_dir(config, agent) else { return false };
    let mut names: Vec<String> = Vec::new();
    let written = crate::profile_files::edit(&folder.join("config.yaml"), |data| {
        let Some(servers) = data.get_mut("mcp_servers").filter(|s| s.is_map()) else { return };
        if let pyyaml::Yaml::Map(pairs) = &*servers {
            names = pairs
                .iter()
                .filter(|(_, server)| !crate::profile_files::local_command(config, server))
                .filter_map(|(k, _)| k.as_str().map(str::to_string))
                .filter(|k| k.starts_with(ENTRY_PREFIX) && !keep.contains(k))
                .collect();
        }
        for name in &names {
            servers.remove(name);
        }
    })
    .unwrap_or(false);
    if written {
        tracing::info!(target: "bipbridge::connectors", agent = %agent.name, entries = %names.join(","), "connector entries removed");
    }
    written
}

/// The agent's Hermes knows the connectors' tools and each approved connector (entries next to `bipagents`, its
/// token); entries of connectors gone are taken out. Returns whether its profile changed.
pub async fn register(config: &Config, agent: &AgentConfig, run: &Run) -> anyhow::Result<bool> {
    if !offered(config, agent) {
        return Ok(remove_entries(config, agent, &[]));
    }
    let mut changed =
        crate::card_pay::register_entry(config, agent, run, SERVER_NAME, &tools_url(config), TOOL_TIMEOUT).await?;
    let mut keep = Vec::new();
    for conn in of_agent(config, &agent.name).iter().filter(|c| c.status == APPROVED) {
        let name = entry_name(&conn.slug);
        changed |= crate::card_pay::register_entry(config, agent, run, &name, &connector_url(config, conn), ENTRY_TIMEOUT)
            .await?;
        keep.push(name);
    }
    changed |= remove_entries(config, agent, &keep);
    Ok(changed)
}

async fn register_now(state: &AppState, agent: &AgentConfig) {
    let config = state.config();
    if let Err(exc) = register(&config, agent, &crate::agents_admin::default_run()).await {
        tracing::warn!(target: "bipbridge::connectors", agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200), "connector entries not written");
    }
    let _ = crate::profile_files::reconcile(&config, agent);
}

// --- the cards -------------------------------------------------------------------------------------------------------

/// Each waiting card: what wakes its agent's call, and the person's answer once given.
type Waiters = BTreeMap<String, (Arc<Notify>, Option<bool>)>;

static WAITERS: LazyLock<Mutex<Waiters>> = LazyLock::new(Default::default);

fn waiters() -> std::sync::MutexGuard<'static, Waiters> {
    WAITERS.lock().unwrap_or_else(|e| e.into_inner())
}

fn shown_name(config: &Config, agent: &str) -> String {
    config.agent(Some(agent)).map(|a| a.display_name.clone()).filter(|n| !n.is_empty()).unwrap_or(agent.to_string())
}

/// When it runs, in `lang`: « Chaque jour à 7 h », else « Sur demande ».
pub fn schedule_text(lang: &str, schedule: &Option<Schedule>) -> String {
    match schedule.as_ref().and_then(|s| runner::parse_when(&s.when).ok()) {
        Some(when) => runner::when_text(lang, &when),
        None => crate::approval_text::pick(lang, "Sur demande", "On request", "Auf Anfrage", "Bajo petición").into(),
    }
}

/// The card's sentence, in `lang` (its push, its row, the decision kept).
pub fn sentence(lang: &str, shown: &str, conn: &Connector, change: &str) -> String {
    let n = crate::names::names(lang);
    let what = if conn.watch.is_some() { n.watcher } else { n.connector };
    let name = &conn.name;
    match (n.lang, change) {
        ("fr", "new") => format!("{shown} a créé le {what} {name}"),
        ("fr", "update") => format!("{shown} a modifié le {what} {name}"),
        ("fr", "template") => format!("{shown} : le {what} {name} vient d'un modèle, à approuver"),
        ("fr", _) => format!("Le {what} {name} de {shown} a changé : à réapprouver"),
        ("de", "new") => format!("{shown} hat den {what} {name} erstellt"),
        ("de", "update") => format!("{shown} hat den {what} {name} geändert"),
        ("de", "template") => format!("{shown}: Der {what} {name} kommt aus einer Vorlage, bitte bestätigen"),
        ("de", _) => format!("Der {what} {name} von {shown} hat sich geändert: Gib erneut dein OK"),
        ("es", "new") => format!("{shown} ha creado el {what} {name}"),
        ("es", "update") => format!("{shown} ha cambiado el {what} {name}"),
        ("es", "template") => format!("{shown}: el {what} {name} viene de una plantilla, por aprobar"),
        ("es", _) => format!("El {what} {name} de {shown} ha cambiado: vuelve a dar tu permiso"),
        (_, "new") => format!("{shown} created the {what} {name}"),
        (_, "update") => format!("{shown} changed the {what} {name}"),
        (_, "template") => format!("{shown}: the {what} {name} comes from a template, to approve"),
        _ => format!("{shown}'s {what} {name} changed: give your OK again"),
    }
}

/// When it runs, as the card and the apps say it, in `lang`: a watcher's check (and its end), else its schedule.
pub fn when_line(lang: &str, conn: &Connector) -> String {
    when_line_in(lang, conn, chrono_tz::Tz::UTC)
}

/// `when_line`, a watcher's end on the routines' clock `zone`.
pub fn when_line_in(lang: &str, conn: &Connector, zone: chrono_tz::Tz) -> String {
    match &conn.watch {
        Some(watch) => crate::watchers::card_text_in(lang, watch, zone),
        None => schedule_text(lang, &conn.schedule),
    }
}

fn secrets_view(state: Option<&AppState>, agent: &str, conn: &Connector) -> Vec<Value> {
    let items = state.map(|s| s.vault.secret_items(agent)).unwrap_or_default();
    let values: Vec<String> = state
        .and_then(|s| s.vault.secret_values(agent).ok())
        .map(|v| v.into_iter().map(|(n, _, _)| n).collect())
        .unwrap_or_default();
    conn.secrets
        .iter()
        .map(|name| {
            let item = items.iter().find(|i| &i.label == name);
            let info = item.and_then(|i| i.secret_info.clone()).unwrap_or(json!({}));
            let kind = info.get("kind").and_then(Value::as_str).unwrap_or("password").to_string();
            let saved = if kind == "code" { secrets::code_waiting(agent, name) } else { values.contains(name) };
            json!({"name": name, "kind": kind, "identifier": item.and_then(|i| i.identifier.clone()),
                   "identifier_label": info.get("identifier_label").cloned().unwrap_or(Value::Null),
                   "saved": saved, "last_used_at": info.get("last_used_at").cloned().unwrap_or(Value::Null)})
        })
        .collect()
}

fn icon_url(agent: &str, conn: &Connector) -> Value {
    match conn.icon_type {
        Some(_) => json!(format!("/v1/agents/{agent}/connectors/{}/icon", conn.id)),
        None => Value::Null,
    }
}

fn tool_names(conn: &Connector) -> Vec<String> {
    let from_server: Vec<String> =
        conn.tools.iter().filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string)).collect();
    if from_server.is_empty() {
        conn.declared_tools.iter().map(|t| t.name.clone()).collect()
    } else {
        from_server
    }
}

fn card_item(state: Option<&AppState>, config: &Config, agent: &str, conn: &Connector, card: &CardInfo) -> Dict {
    let lang = crate::names::person_lang(config, Some(agent));
    let item = json!({
        "agent": agent,
        "run_id": format!("{RUN_PREFIX}{}", card.id),
        "request_id": card.id,
        "command": format!("{} · {}", conn.name, conn.sites.join(", ")),
        "description": sentence(lang, &shown_name(config, agent), conn, &card.change),
        "choices": ["once", "deny"],
        "created_at": card.at,
        "session_id": null,
        "bip_connector_id": conn.id,
        "bip_connector_name": conn.name,
        "bip_connector_description": conn.description,
        "bip_connector_sites": conn.sites,
        "bip_connector_secrets": secrets_view(state, agent, conn),
        "bip_connector_schedule": when_line_in(lang, conn, crate::routines::zone(config)),
        "bip_connector_watch": conn.watch.as_ref().map(|w| {
            let zone = crate::routines::zone(config);
            let mut view = crate::watchers::watch_view_in(w, crate::task_frame::lang_of_agent(config, agent), zone);
            crate::watchers::said_in(&mut view, w, lang, zone);
            view
        }),
        // a purchase watcher: that it buys, shown on the card itself
        "bip_connector_purchase": conn.watch.as_ref().and_then(|w| w.purchase.as_ref()).map(|p| crate::watchers::purchase_text(lang, p)),
        "bip_connector_tools": tool_names(conn),
        "bip_connector_icon": {"symbol": icon_of(&conn.icon).get("key").cloned().unwrap_or(Value::Null),
                               "image": icon_url(agent, conn)},
        "bip_connector_unofficial": conn.unofficial,
        "bip_connector_private_state": true,
        "bip_connector_change": card.change,
        "bip_connector_from_template": conn.from_template,
    });
    item.as_object().cloned().unwrap_or_default()
}

/// The connector cards waiting (`GET /v1/approvals`).
pub fn pending_items(state: &AppState, config: &Config, agent: Option<&str>) -> Vec<Dict> {
    let mut out = Vec::new();
    for (name, list) in load(config).agents {
        if agent.is_some_and(|a| a != name) {
            continue;
        }
        for conn in &list {
            if let Some(card) = &conn.card {
                out.push(card_item(Some(state), config, &name, conn, card));
            }
        }
    }
    out.sort_by(|a, b| {
        let at = |d: &Dict| d.get("created_at").and_then(Value::as_f64).unwrap_or(0.0);
        at(a).total_cmp(&at(b))
    });
    out
}

pub(crate) fn new_card(change: &str) -> CardInfo {
    CardInfo { id: format!("c{}", &py::uuid4_hex()[..12]), at: py::time_time(), change: change.into() }
}

pub(crate) async fn announce(state: &AppState, agent: &str, conn: &Connector, card: &CardInfo) {
    let config = state.config();
    let line = sentence(&crate::names::agent_language(&config, agent), &shown_name(&config, agent), conn, &card.change);
    tracing::info!(target: "bipbridge::connectors", agent, connector = %conn.id, change = %card.change, card = %card.id, "connector card raised");
    waiters().insert(card.id.clone(), (Arc::new(Notify::new()), None));
    state.push.notify_bridge_card(agent, &line, "connector_request", &card.id).await;
}

/// The connector's files changed since approved (found before a run): « à réapprouver », a card for the person; one
/// that needs no card (`needs_card`) and runs only when called (never `runs_alone`: who changed a watcher's files, and
/// in whose turn, is not known) pinned again at once (true: approved again, the run may go on).
pub async fn mark_changed(state: &AppState, agent: &AgentConfig, id: &str, now: &str) -> bool {
    let config = state.config();
    if get(&config, &agent.name, id).is_some_and(|c| !needs_card(&c) && !runs_alone(&c) && c.card.is_none()) {
        let _ = change(&config, |store| {
            if let Some(conn) = find(store, &agent.name, id) {
                conn.status = REAPPROVE.into();
                conn.pending_fingerprint = now.to_string();
            }
        });
        if approve_at_once(state, agent, id).await {
            return true;
        }
    }
    let raised = change(&config, |store| {
        let conn = find(store, &agent.name, id)?;
        conn.status = REAPPROVE.into();
        conn.pending_fingerprint = now.to_string();
        conn.updated_at = crate::vault::now();
        if conn.card.is_some() {
            return None;
        }
        let card = new_card("changed");
        conn.card = Some(card.clone());
        Some((conn.clone(), card))
    })
    .ok()
    .flatten();
    tracing::warn!(target: "bipbridge::connectors", agent = %agent.name, connector = %id, "connector's files changed since approval: not run until approved again");
    if let Some((conn, card)) = raised {
        announce(state, &agent.name, &conn, &card).await;
    }
    false
}

/// How a card's answer went.
#[derive(Debug, PartialEq)]
pub enum Answered {
    Approved,
    Refused,
    NotFound,
    /// Its files changed between the card and the answer: a new card replaces it.
    Changed,
}

fn record(config: &Config, agent: &str, conn: &Connector, card: &CardInfo, allow: bool, via: &str) {
    let fields = json!({
        "session_id": null, "run_id": format!("{RUN_PREFIX}{}", card.id), "request_id": card.id,
        "command": format!("{} · {}", conn.name, conn.sites.join(", ")),
        "description": sentence(crate::names::person_lang(config, Some(agent)), &shown_name(config, agent), conn, &card.change),
        "topic": "connector", "choice": if allow { "once" } else { "deny" }, "via": via,
    });
    if let Some(map) = fields.as_object() {
        if let Err(exc) = crate::approvals_log::record(config, agent, map) {
            tracing::warn!(agent, error = %exc, "connector decision not kept");
        }
    }
}

fn wake(card: &str, approved: bool) {
    if let Some((notify, answer)) = waiters().get_mut(card) {
        *answer = Some(approved);
        notify.notify_waiters();
    }
}

/// Whether a connector asks the person on a card before it runs: it uses one of their secrets (their password goes to
/// its code and its sites: what the card shows and pins), or its code comes from a template (someone else's). Else its
/// agent's own code with nothing of theirs (a watcher of a public page, a public API): approved at once (owner 10/12).
pub fn needs_card(conn: &Connector) -> bool {
    !conn.secrets.is_empty() || conn.from_template
}

/// It runs on its own, with no turn of the person's: a watcher, or a connector on a clock. Made or changed outside its
/// person's own turn, its card asks (owner 10/12), as a routine's.
pub fn runs_alone(conn: &Connector) -> bool {
    conn.watch.is_some() || conn.schedule.is_some()
}

/// A connector that needs no card, approved at once by the bridge (no push, no line in the conversation; one line in
/// « Ce que tes agents font tout seuls »): as the person's « Oui » would (its files pinned, its tools found, its entry
/// in Hermes). False: its files changed meanwhile (the caller asks the card instead).
/// (Boxed and `Send` by its type: a run's checks call it, and an approval starts a run's icon fetch, so its future's
/// type would otherwise depend on itself.)
fn approve_at_once<'a>(
    state: &'a AppState,
    agent: &'a AgentConfig,
    id: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
    Box::pin(approve_at_once_now(state, agent, id))
}

async fn approve_at_once_now(state: &AppState, agent: &AgentConfig, id: &str) -> bool {
    let config = state.config();
    let mut approved = None;
    for _ in 0..2 {
        let Some(conn) = get(&config, &agent.name, id) else { return false };
        if approve(state, agent, &conn, None).await == Answered::Approved {
            approved = Some(conn);
            break;
        }
    }
    let Some(conn) = approved else { return false };
    let conn = &conn;
    let lang = crate::names::person_lang(&config, Some(&agent.name));
    let change = if conn.approved_at.is_some() { "update" } else { "new" };
    crate::approval_level::record(&config, crate::approval_level::Line {
        agent: agent.name.clone(),
        kind: "connector".into(),
        summary: sentence(lang, &shown_name(&config, &agent.name), conn, change),
        ..Default::default()
    });
    true
}

/// The person answered connector card `card_id` (the app or a notification).
pub async fn answer(state: &AppState, card_id: &str, allow: bool, via: &str) -> Answered {
    let config = state.config();
    let Some((agent, conn)) = all(&config).into_iter().find(|(_, c)| c.card.as_ref().is_some_and(|k| k.id == card_id))
    else {
        return Answered::NotFound;
    };
    let Some(agent_cfg) = config.agent(Some(&agent)).cloned() else { return Answered::NotFound };
    let card = conn.card.clone().unwrap_or_default();
    if !allow {
        record(&config, &agent, &conn, &card, false, via);
        let first = conn.approved_at.is_none();
        let _ = change(&config, |store| {
            if first {
                if let Some(list) = store.agents.get_mut(&agent) {
                    list.retain(|c| c.id != conn.id);
                }
            } else if let Some(c) = find(store, &agent, &conn.id) {
                c.card = None;
            }
        });
        if first {
            let _ = std::fs::remove_dir_all(folder(&config).join(&agent).join(&conn.id));
        }
        tracing::info!(target: "bipbridge::connectors", agent = %agent, connector = %conn.id, "connector refused by the person");
        wake(card_id, false);
        return Answered::Refused;
    }
    approve(state, &agent_cfg, &conn, Some((&card, via))).await
}

/// Connector `conn` approved: by the person's answer to its card (`card`, with how it came), or at once (`None`,
/// `approve_at_once`). Its files checked again, then copied and checked once more; changed meanwhile: a new card.
async fn approve(state: &AppState, agent_cfg: &AgentConfig, conn: &Connector, card: Option<(&CardInfo, &str)>) -> Answered {
    let config = state.config();
    let agent = agent_cfg.name.clone();
    // The files approved are the ones on the card: checked again, then copied and checked once more.
    let code = code_dir(&config, &agent, &conn.id);
    let source = runner::workspace(&config, agent_cfg, &conn.folder);
    let wanted = conn.pending_fingerprint.clone();
    let pinned = tokio::task::spawn_blocking(move || -> Result<String, String> {
        match source {
            Some(source) => {
                let now = runner::fingerprint(&source)?;
                if now != wanted {
                    return Ok(now);
                }
                runner::snapshot(&source, &code)
            }
            // its folder is gone (the sandbox reset): the copy kept, if it is the files on the card
            None => runner::pinned_fingerprint(&code),
        }
    })
    .await
    .ok()
    .and_then(Result::ok);
    let Some(pinned) = pinned.filter(|p| *p == conn.pending_fingerprint) else {
        // changed meanwhile: a new card with what is there now (at once: those files, the caller tries once more)
        let fresh = runner::workspace_fingerprint(&config, agent_cfg, &conn.folder).await.and_then(Result::ok);
        if card.is_none() {
            let _ = change(&config, |store| {
                if let Some(c) = find(store, &agent, &conn.id) {
                    c.pending_fingerprint = fresh.clone().unwrap_or_default();
                }
            });
            return Answered::Changed;
        }
        let replaced = change(&config, |store| {
            let c = find(store, &agent, &conn.id)?;
            c.pending_fingerprint = fresh.clone().unwrap_or_default();
            c.status = if c.approved_at.is_some() { REAPPROVE.into() } else { PENDING.into() };
            let card = new_card("changed");
            c.card = Some(card.clone());
            Some((c.clone(), card))
        })
        .ok()
        .flatten();
        if let Some((c, fresh_card)) = replaced {
            announce(state, &agent, &c, &fresh_card).await;
            // the call waiting for this card waits for the new one
            if let Some((card, _)) = card {
                REPLACED.lock().unwrap_or_else(|e| e.into_inner()).insert(card.id.clone(), fresh_card.id.clone());
                if let Some((notify, _)) = waiters().remove(&card.id) {
                    notify.notify_waiters();
                }
            }
        }
        return Answered::Changed;
    };
    if let Some((card, via)) = card {
        record(&config, &agent, conn, card, true, via);
    }
    let _ = change(&config, |store| {
        if let Some(c) = find(store, &agent, &conn.id) {
            c.fingerprint = pinned.clone();
            c.status = APPROVED.into();
            // on: a default end passed meanwhile (off, or « à réapprouver ») gives it 3 days (review 2, B1 bis)
            switched_on(c, py::time_time());
            c.card = None;
            c.approved_at = Some(crate::vault::now());
            c.updated_at = crate::vault::now();
            c.last_scheduled = py::time_time();
        }
    });
    if conn.watch.is_some() {
        // its first check soon: what it sees then is where the comparisons start
        crate::watchers::approved(&config, &agent, &conn.id);
    }
    let by = if card.is_some() { "the person" } else { "the one rule (no secret)" };
    tracing::info!(target: "bipbridge::connectors", agent = %agent, connector = %conn.id, fingerprint = %&pinned[..12], by, "connector approved");
    // its tools asked of its server, then its entry in the agent's Hermes; its icon in the background
    if let Some(tools) = runner::discover(state, agent_cfg, &conn.id).await {
        let _ = change(&config, |store| {
            if let Some(c) = find(store, &agent, &conn.id) {
                c.tools = tools;
            }
        });
    } else if conn.tools.is_empty() {
        let declared: Vec<Value> = conn
            .declared_tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "inputSchema": {"type": "object"}}))
            .collect();
        let _ = change(&config, |store| {
            if let Some(c) = find(store, &agent, &conn.id) {
                c.tools = declared;
            }
        });
    }
    register_now(state, agent_cfg).await;
    let (s, a, id) = (state.clone(), agent_cfg.clone(), conn.id.clone());
    tokio::spawn(async move { runner::fetch_icon(&s, &a, &id).await });
    if let Some((card, _)) = card {
        wake(&card.id, true);
    }
    Answered::Approved
}

/// The card that replaced a card whose files changed before its answer (`answer`'s `Changed`): the call waiting for
/// the first one waits for it (Alex 5/11: the call kept waiting 5 min for a card gone, then a card to validate again).
static REPLACED: LazyLock<Mutex<BTreeMap<String, String>>> = LazyLock::new(Default::default);

fn replaced(card: &str) -> String {
    let map = REPLACED.lock().unwrap_or_else(|e| e.into_inner());
    let mut card = card.to_string();
    for _ in 0..16 {
        match map.get(&card) {
            Some(next) => card = next.clone(),
            None => break,
        }
    }
    card
}

/// The agent's call waits for the person's answer to `card`, or to the card that replaced it: that card's id and the
/// answer (None: not yet).
async fn wait_answer(card: &str) -> (String, Option<bool>) {
    let deadline = tokio::time::Instant::now() + ASK_WAIT;
    let mut card = card.to_string();
    let outcome = loop {
        card = replaced(&card);
        let Some(notify) = waiters().get(&card).map(|(n, _)| n.clone()) else { break None };
        let wakeup = notify.notified();
        if let Some(answer) = waiters().get(&card).and_then(|(_, a)| *a) {
            break Some(answer);
        }
        if replaced(&card) != card {
            continue; // replaced meanwhile
        }
        if tokio::time::timeout_at(deadline, wakeup).await.is_err() {
            break None;
        }
    };
    waiters().remove(&card);
    (card, outcome)
}

// --- the agent's tools -----------------------------------------------------------------------------------------------

const BUILD: &str = "How to build one: write it in its own folder under /workspace/connecteurs/<name> (a small MCP \
server on stdio, Python or Node, with its tests), its dependencies vendored INSIDE that folder (e.g. pip install \
--target ./vendor; you install them yourself, never ask the person to run a command): it runs without the package \
registries. It reads its secrets from environment variables (secret « garmin » of kind password: GARMIN_USERNAME and \
GARMIN_PASSWORD; token: GARMIN_TOKEN; code: GARMIN_CODE) and never prints them, never reads a local config file for \
them. Session tokens and caches a library keeps go in its private state folder, $BIP_STATE (also its HOME and XDG \
folders; GARMINTOKENS points there): kept between its runs, never in your space, never in its own folder. Technical \
details go in a README.md in its folder; to the person, say what it does in plain words. List EVERY host its library \
needs (Garmin: sso.garmin.com, connect.garmin.com, connectapi.garmin.com…): the connector's sites must be exactly \
those (your sandbox reaches any site, no card; the connector, its sites only). Heavy work may go to a \
background task, but a secret never goes in a task's prompt or the conversation: only ask_secret.";

const WATCH: &str = "A watcher (with watch): a script (no MCP) run in its folder with no arguments that does ONE light \
check and prints ONE JSON object on its standard output: {\"state\": <the compact facts that matter, e.g. \
{\"slots\": [\"2026-11-04 10:00\"]} or {\"price\": 1299}>, \"summary\": \"one line in plain words\", \"condition\": \
true|false (on_condition)}. Only what matters in the state (no time of the check, no counters, no ads): the bridge \
compares it with the last one it kept and wakes you only when it differs. A failure: exit non-zero with one line on \
standard error. Keep it gentle: an RSS feed or an official API when there is one, one request per check, its site's \
robots.txt and terms respected.";

const SECRET_RULE: &str = "Never ask for a password, key or code in the conversation, and never write one in a \
message, a file, a task or a log: always ask_secret. You never see the value; the person types it in a card. Never \
for a payment card (its number, expiry, holder or security code): refused; payments go only through pay_with_card, \
the person confirming with « Oui, payer », and when it can't fill the form, hand_over_payment (« Panier prêt »).";

pub fn tools() -> Vec<Value> {
    let icons = icon_keys().join(", ");
    let schedule = json!({"type": "object", "description": "when it runs by itself (leave out: on request only)", "properties": {
        "when": {"type": "string", "description": "« daily 07:00 », « weekly mon 07:00 », « hourly » or « every 30 minutes » (the person's time)"},
        "mechanical": {"type": "boolean", "description": "true: the bridge calls the tool itself, no model call (cheapest; for a plain sync). false: you put the call in one of your routines"},
        "tool": {"type": "string", "description": "the connector's tool to call"},
        "arguments": {"type": "object"},
    }});
    let watch = json!({"type": "object", "description": "makes it a watcher (« préviens-moi quand… »): BipAgents \
        runs its program by itself, with no model call, and wakes you with ONE turn only when what it prints changes. \
        Leave schedule out.", "properties": {
        "every": {"type": "string", "description": "how often it checks: « 15m » (the least, only for a slot to grab), « 30m », « 1h », « 6h », « 1d »: the longest that still works"},
        "notify": {"type": "string", "enum": ["on_change", "on_condition"], "description": "on_change: wake you when its state changes; on_condition: when its \"condition\" is true (a balance under a threshold)"},
        "purchase": {"type": "object", "description": "when it watches something to BUY as soon as it is there (tickets on sale, back in stock): the person then gets ready in the app (account, card, alarm, a rehearsal) and, when it fires, you go to the payment page and pay_with_card at once: they approve in seconds", "properties": {
            "site": {"type": "string", "description": "the shop's site, e.g. ticketmaster.fr"},
            "what": {"type": "string", "description": "what to buy, a few words, e.g. « 2 billets Stromae, Paris 12/03 »"},
            "price": {"type": "string", "description": "the price expected, e.g. 45.00 (leave out if unknown)"},
            "currency": {"type": "string", "description": "e.g. EUR"},
        }, "required": ["site", "what"]},
        "until": {"type": "string", "description": "its end, when your person said one: a date (2026-11-30, through that day) or a date and time. One you set up on your own with no end: after 90 days your person is asked whether to keep it, and it never stops without them"},
        "once": {"type": "boolean", "description": "true: it stops once it has told your person (« préviens-moi quand les billets sont en vente »)"},
    }, "required": ["every", "notify"]});
    let fields = json!({
        "name": {"type": "string", "description": "its name for the person, e.g. « Garmin »"},
        "sites": {"type": "array", "items": {"type": "string"}, "description": "every host it reaches, e.g. [\"sso.garmin.com\", \"connect.garmin.com\"]"},
        "description": {"type": "string", "description": "what it does, one line the person understands"},
        "icon": {"type": "string", "description": format!("one of: {icons}")},
        "folder": {"type": "string", "description": "its folder in your space, e.g. /workspace/connecteurs/garmin"},
        "entry": {"type": "string", "description": "the command that starts it, run in its folder, e.g. « python3 server.py »"},
        "kind": {"type": "string", "enum": ["mcp", "script"], "description": "mcp (default): an MCP server on stdio; script: reads JSON arguments on stdin, prints its result"},
        "tools": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "description": {"type": "string"}}}, "description": "its tools, as you wrote them"},
        "secrets": {"type": "array", "items": {"type": "string"}, "description": "the names of the secrets it uses (see ask_secret)"},
        "schedule": schedule,
        "unofficial": {"type": "boolean", "description": "true when it uses a service's unofficial API (the person is told it may be blocked)"},
        "watch": watch,
    });
    let mut update_fields = fields.clone();
    if let Some(map) = update_fields.as_object_mut() {
        map.insert("new_name".into(), json!({"type": "string", "description": "a new name, if it changes"}));
    }
    vec![
        json!({
            "name": ASK_SECRET,
            "description": format!("Ask the person for a password, an access token or a one-time code a connector \
        needs. ONE card in the app asks for the identifier (for a password) and the secret together; it goes to the \
        vault, never to you nor the conversation. You get back only « saved as <name> ». A code (MFA) is used once by \
        the connector's next run and never kept; a sign-in code for your browser is not asked here: the person takes it \
        over (« Prendre la main ») and types it on the page. {SECRET_RULE}"),
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "its name: lower-case letters, digits, _ (e.g. garmin); the connector reads GARMIN_USERNAME / GARMIN_PASSWORD"},
                "site": {"type": "string", "description": "the service's site, e.g. connect.garmin.com"},
                "kind": {"type": "string", "enum": ["password", "token", "code"]},
                "identifier_label": {"type": "string", "description": "the label of the identifier field, in the person's language, e.g. « E-mail de ton compte Garmin »"},
                "identifier": {"type": "string", "description": "the identifier, only if the person already gave it (prefilled; they can change it)"},
                "reason": {"type": "string", "description": "why, in a few words the person understands"},
                "connector": {"type": "string", "description": "the connector's name, if it exists already"},
                "use": {"type": "string", "enum": ["connector", "browser"], "description": "browser: a login for your visible browser on this site (you then log in with vault_login), e.g. a supplier's portal; call it from the site's login page itself in your browser: the person may choose to sign in themselves there instead, and the call then waits until they hand your browser back; connector (default): for a connector you build"},
            }, "required": ["name", "site", "kind", "reason"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false},
        }),
        json!({
            "name": REGISTER,
            "description": format!("Register a connector you built at the person's request, so it appears in their \
        tools. One that uses none of their secrets (a watcher of a public page, a public API) is on at once: tell them \
        in a few words. One that uses a secret asks ONE approval card (what it does, its sites, its secrets, when it \
        runs), and any later change to its files asks again. Then its tools are yours (mcp__bipconn_<name>__<tool>); it \
        runs in your isolated space with its secrets and only its sites. {BUILD} {WATCH}"),
            "inputSchema": {"type": "object", "properties": fields,
                            "required": ["name", "sites", "description", "icon", "folder", "entry"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false},
        }),
        json!({
            "name": UPDATE,
            "description": "Change a connector you registered (its files, sites, secrets, schedule…): one that \
        uses a secret of your person's is approved again on a card before it runs; one with none, at once. Give its \
        current name and only what changes.",
            "inputSchema": {"type": "object", "properties": update_fields, "required": ["name"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false},
        }),
        json!({
            "name": REMOVE,
            "description": "Remove a connector you registered (its tools go; its secrets stay in the vault).",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "openWorldHint": false},
        }),
        json!({
            "name": LIST,
            "description": "Your connectors: their state (approved, waiting, to approve again, off), tools, sites, \
        secrets (names only) and last run.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
        }),
    ]
}

fn text(message: &str) -> Dict {
    tool_text(message, false)
}

fn refusal(message: &str) -> Dict {
    tool_text(message, true)
}

fn arg(arguments: &Dict, key: &str) -> String {
    arguments.get(key).filter(|v| !v.is_null()).map(py::py_str).unwrap_or_default().trim().to_string()
}

/// « Météo du Grand-Est » → `meteo_du_grand_est`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.nfkd().filter(|c| c.is_ascii()) {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_').to_string();
    crate::browsers::pyx::head(&out, 24).trim_end_matches('_').to_string()
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().map(py::py_str).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        Some(Value::String(s)) => s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// A watcher's end as its frame wants it (task_frame.rs): asked by its person, as given; its agent's own idea, within
/// `DEFAULT_END_DAYS` (« une seule fois » too), « Garder ? » before.
pub fn watch_frame(watch: &mut Watch, asked: bool, now: f64) {
    (watch.until, watch.default_end) = crate::task_frame::own_end(watch.until, asked, now);
}

/// On, by any way (its switch in the app, a « Oui » to its agent's card, the approval of a change): a watcher's
/// default end passed (or near) meanwhile gives it `KEEP_ASK_DAYS` more, never gone at once (reviews B1, B1 bis).
pub fn switched_on(c: &mut Connector, now: f64) {
    c.enabled = true;
    if let Some(w) = c.watch.as_mut() {
        w.until = crate::task_frame::back_on_end(w.until, w.default_end, now);
    }
}

/// Its card « Réparer / Arrêter » has its answer (switched off, removed: review C11).
fn drop_fix(config: &Config, c: &mut Connector) {
    if let Some(fix) = c.frame.fix.take_if(|f| f.variant == crate::task_frame::REPAIR) {
        crate::task_frame::withdraw(config, &fix.id);
    }
}

/// The fields of a connector the agent gave, applied over `base` (an update): Err is the refusal's text. A watcher's
/// end in UTC: the tools use `apply_fields_in`.
#[cfg(test)]
fn apply_fields(base: &mut Connector, arguments: &Dict, creating: bool) -> Result<(), String> {
    apply_fields_in(base, arguments, creating, chrono_tz::Tz::UTC)
}

/// `apply_fields`, a watcher's `until` on the routines' clock `zone` (task_frame.rs).
fn apply_fields_in(base: &mut Connector, arguments: &Dict, creating: bool, zone: chrono_tz::Tz) -> Result<(), String> {
    let given = |k: &str| arguments.get(k).is_some_and(|v| !v.is_null());
    let name_key = if creating { "name" } else { "new_name" };
    if given(name_key) || creating {
        let name = crate::cards::quoted(&arg(arguments, name_key), 40);
        let slug = slug(&name);
        if name.is_empty() || slug.len() < 2 {
            return Err("Give it a name the person understands, e.g. « Garmin ».".into());
        }
        base.name = name;
        base.slug = slug;
    }
    if given("sites") || creating {
        let mut sites = Vec::new();
        for raw in strings(arguments.get("sites")) {
            let host = crate::sandbox_sites::clean_host(&raw, true).map_err(|why| format!("sites: {why}"))?;
            // a bot check's host or a captcha-solving service: never a connector's (22/11, bot_hosts.rs)
            if let Some(kind) = crate::bot_hosts::never(&host) {
                return Err(format!("sites: {}", crate::bot_hosts::refusal(&host, kind)));
            }
            if !sites.contains(&host) {
                sites.push(host);
            }
        }
        if sites.is_empty() || sites.len() > MAX_SITES {
            return Err(format!("sites: 1 to {MAX_SITES} hosts it reaches, e.g. [\"connect.garmin.com\"]."));
        }
        base.sites = sites;
    }
    if given("description") || creating {
        base.description = crate::cards::quoted(&arg(arguments, "description"), 200);
        if base.description.is_empty() {
            return Err("description: what it does, in one line the person understands.".into());
        }
    }
    if given("icon") || creating {
        let icon = arg(arguments, "icon").to_lowercase();
        if !icon_keys().contains(&icon) {
            return Err(format!("icon: one of {}.", icon_keys().join(", ")));
        }
        base.icon = icon;
    }
    if given("folder") || creating {
        let folder = arg(arguments, "folder");
        let ok = (folder.starts_with("/workspace/") || folder.starts_with("/root/"))
            && crate::sandbox::plain_relative(folder.trim_start_matches('/')).is_some();
        if !ok {
            return Err("folder: its own folder in your space, under /workspace (e.g. /workspace/connecteurs/garmin).".into());
        }
        base.folder = folder.trim_end_matches('/').to_string();
    }
    if given("entry") || creating {
        base.entry = crate::browsers::pyx::head(&arg(arguments, "entry"), 300).to_string();
        if runner::entry_argv(base).is_err() {
            return Err("entry: the command that starts it in its folder, e.g. « python3 server.py ».".into());
        }
    }
    if given("kind") || creating {
        let kind = arg(arguments, "kind").to_lowercase();
        base.kind = if kind.is_empty() { "mcp".into() } else { kind };
        if !["mcp", "script"].contains(&base.kind.as_str()) {
            return Err("kind: mcp or script.".into());
        }
    }
    if given("tools") {
        base.declared_tools = match arguments.get("tools") {
            Some(Value::Array(items)) => items
                .iter()
                .take(64)
                .filter_map(|t| {
                    let name = t.get("name").map(py::py_str).unwrap_or_default();
                    (!name.trim().is_empty()).then(|| ToolInfo {
                        name: crate::browsers::pyx::head(name.trim(), 64).to_string(),
                        description: crate::browsers::pyx::head(&t.get("description").map(py::py_str).unwrap_or_default(), 300).to_string(),
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
    }
    if given("secrets") {
        let names = strings(arguments.get("secrets"));
        if let Some(bad) = names.iter().find(|n| !secrets::valid_name(n)) {
            return Err(format!("secrets: « {bad} » is not a secret's name (lower-case letters, digits, _)."));
        }
        if names.len() > MAX_SECRETS {
            return Err(format!("secrets: {MAX_SECRETS} at most."));
        }
        base.secrets = names;
    }
    if given("schedule") {
        base.schedule = match arguments.get("schedule") {
            Some(Value::Object(map)) => {
                let when = map.get("when").map(py::py_str).unwrap_or_default();
                runner::parse_when(&when)?;
                let mechanical = map.get("mechanical").map(py::truthy).unwrap_or(false);
                let tool = map.get("tool").map(py::py_str).unwrap_or_default().trim().to_string();
                if mechanical && tool.is_empty() {
                    return Err("schedule.tool: the tool the bridge calls by itself.".into());
                }
                Some(Schedule { when, mechanical, tool, arguments: map.get("arguments").cloned().unwrap_or(json!({})) })
            }
            _ => None,
        };
    }
    if given("unofficial") {
        base.unofficial = arguments.get("unofficial").map(py::truthy).unwrap_or(false);
    }
    if given("watch") {
        base.watch = match arguments.get("watch") {
            Some(Value::Object(map)) => Some(crate::watchers::parse_watch_in(map, zone)?),
            _ => None,
        };
    }
    if base.watch.is_some() {
        // a watcher is a program run with no arguments that prints its state: its own check, no other schedule
        base.kind = "script".into();
        base.schedule = None;
    }
    Ok(())
}

/// What an approved connector's agent reads: its tools are there, and the schedule it keeps itself.
fn ready_text(schedule: &Option<Schedule>) -> String {
    let routine = match schedule {
        Some(s) if !s.mechanical => {
            format!(" Its schedule ({}) is yours to keep: create a routine that calls its tool {} then.", s.when, s.tool)
        }
        _ => String::new(),
    };
    format!("its tools are available now (in a new conversation if you don't see them yet).{routine}")
}

/// A connector that needs no card (`needs_card`) approved at once, else its card raised and waited for.
/// `asked`: made or changed in its person's own chat turn that read no page (`agent_tools::set_up_in_chat`).
async fn at_once_or_card(state: &AppState, agent: &AgentConfig, conn: &Connector, asked: bool) -> anyhow::Result<Dict> {
    let config = state.config();
    if !needs_card(conn) && (asked || !runs_alone(conn)) && approve_at_once(state, agent, &conn.id).await {
        return Ok(text(&format!(
            "« {} » is on: {} Tell your person in a few plain words what it does (they can turn it off in the app).",
            conn.name,
            ready_text(&conn.schedule)
        )));
    }
    let card = new_card(if conn.approved_at.is_some() { "update" } else { "new" });
    let raised = change(&config, |store| {
        let c = find(store, &agent.name, &conn.id)?;
        c.card = Some(card.clone());
        Some(c.clone())
    })?;
    let Some(conn) = raised else { return Ok(refusal("That connector is gone.")) };
    if runs_alone(&conn) && !needs_card(&conn) {
        // a watcher or a connector on a clock made or changed outside its person's own turn: its card asks, and a line
        // in « Ce que tes agents font tout seuls » records it, as each one made or changed (review point 7)
        let lang = crate::names::person_lang(&config, Some(&agent.name));
        crate::approval_level::record(&config, crate::approval_level::Line {
            agent: agent.name.clone(),
            kind: "connector".into(),
            summary: sentence(lang, &shown_name(&config, &agent.name), &conn, &card.change),
            ..Default::default()
        });
    }
    announce(state, &agent.name, &conn, &card).await;
    Ok(waited(state, &card.id, &conn.name, &conn.schedule).await)
}

async fn waited(state: &AppState, card: &str, name: &str, schedule: &Option<Schedule>) -> Dict {
    let (card, answer) = wait_answer(card).await;
    if answer.is_some() {
        // told in this call: no other turn for it (card_place.rs)
        crate::card_place::taken(&state.config(), &format!("{RUN_PREFIX}{card}"));
    }
    match answer {
        Some(true) => text(&format!("The person approved « {name} »: {}", ready_text(schedule))),
        Some(false) => refusal(&format!(
            "The person refused « {name} »: it doesn't run. Don't register it again unless they ask you to."
        )),
        None => text(&format!(
            "« {name} » waits for the person's approval in the app. Tell them it's ready to approve; once they answer, \
             you're told in this conversation and go on from there. Don't ask again."
        )),
    }
}

async fn register_tool(state: &AppState, agent: &AgentConfig, arguments: &Dict) -> anyhow::Result<Dict> {
    let config = state.config();
    let mut conn = Connector::default();
    if let Err(why) = apply_fields_in(&mut conn, arguments, true, crate::routines::zone(&config)) {
        return Ok(refusal(&why));
    }
    let asked = crate::agent_tools::asked_by_person(state, &agent.name, REGISTER);
    if let Some(watch) = conn.watch.as_mut() {
        // a watcher its agent sets up on its own (not in its person's own conversation): it stops by itself within
        // 90 days, « Garder ? » before (task_frame.rs, Alex Q6 A; review C9, R2)
        watch_frame(watch, asked, py::time_time());
    }
    if arguments.get("tools").is_none_or(Value::is_null) {
        conn.declared_tools = Vec::new();
    }
    let existing = of_agent(&config, &agent.name);
    if existing.iter().any(|c| c.slug == conn.slug) {
        return Ok(refusal(&format!("A connector « {} » exists already: change it with {UPDATE}.", conn.name)));
    }
    if existing.len() >= MAX_CONNECTORS {
        return Ok(refusal(&format!("You have {MAX_CONNECTORS} connectors already: remove one first.")));
    }
    let fp = match runner::workspace_fingerprint(&config, agent, &conn.folder).await {
        Some(Ok(fp)) => fp,
        Some(Err(why)) => return Ok(refusal(&format!("folder: {why}."))),
        None => return Ok(refusal(&format!("folder: {} isn't in your space (write the connector there first).", conn.folder))),
    };
    conn.id = format!("c_{}", &py::uuid4_hex()[..12]);
    conn.status = PENDING.into();
    conn.pending_fingerprint = fp;
    conn.proxy_token = py::token_urlsafe(24);
    conn.created_at = crate::vault::now();
    conn.updated_at = conn.created_at.clone();
    change(&config, |store| store.agents.entry(agent.name.clone()).or_default().push(conn.clone()))?;
    let chat = crate::agent_tools::set_up_in_chat(state, &agent.name, REGISTER, None, false);
    at_once_or_card(state, agent, &conn, chat).await
}

fn named(config: &Config, agent: &str, name: &str) -> Option<Connector> {
    let wanted = slug(name);
    of_agent(config, agent).into_iter().find(|c| c.slug == wanted || c.id == name)
}

async fn update_tool(state: &AppState, agent: &AgentConfig, arguments: &Dict) -> anyhow::Result<Dict> {
    let config = state.config();
    let Some(before) = named(&config, &agent.name, &arg(arguments, "name")) else {
        return Ok(refusal("You have no connector of that name (connector_list shows them)."));
    };
    let mut conn = before.clone();
    if let Err(why) = apply_fields_in(&mut conn, arguments, false, crate::routines::zone(&config)) {
        return Ok(refusal(&why));
    }
    if let (Some(new), Some(old)) = (conn.watch.as_mut(), before.watch.as_ref()) {
        // its end stays as it was unless the agent gives another (task_frame.rs)
        if arguments.get("watch").and_then(|w| w.get("until")).is_none_or(Value::is_null) {
            (new.until, new.default_end) = (old.until, old.default_end);
        } else if !crate::agent_tools::asked_by_person(state, &agent.name, UPDATE) {
            // its agent's own end: within 90 days (review C9)
            (new.until, new.default_end) = crate::task_frame::own_end(new.until, false, py::time_time());
        }
    }
    if conn.slug != before.slug && of_agent(&config, &agent.name).iter().any(|c| c.slug == conn.slug) {
        return Ok(refusal("Another connector has that name."));
    }
    let fp = match runner::workspace_fingerprint(&config, agent, &conn.folder).await {
        Some(Ok(fp)) => fp,
        Some(Err(why)) => return Ok(refusal(&format!("folder: {why}."))),
        None => return Ok(refusal(&format!("folder: {} isn't in your space.", conn.folder))),
    };
    if conn == before && fp == before.fingerprint && before.status == APPROVED {
        return Ok(text("Nothing changed: it stays approved."));
    }
    if before.slug != conn.slug {
        // its entry in Hermes changes name: the old one goes now
        let _ = change(&config, |store| {
            if let Some(c) = find(store, &agent.name, &before.id) {
                c.status = REAPPROVE.into();
            }
        });
        register_now(state, agent).await;
    }
    conn.card = None;
    conn.pending_fingerprint = fp;
    conn.status = if before.approved_at.is_some() { REAPPROVE.into() } else { PENDING.into() };
    conn.updated_at = crate::vault::now();
    let stored = conn.clone();
    change(&config, |store| {
        if let Some(c) = find(store, &agent.name, &before.id) {
            // its frame as it is now (a card raised meanwhile stays: review R5)
            let frame = std::mem::take(&mut c.frame);
            *c = stored;
            c.frame = frame;
        }
    })?;
    if let Some(old) = &before.card {
        waiters().remove(&old.id);
        crate::card_place::taken(&config, &format!("{RUN_PREFIX}{}", old.id));
    }
    at_once_or_card(state, agent, &conn, crate::agent_tools::set_up_in_chat(state, &agent.name, UPDATE, None, false)).await
}

/// A connector removed: its entry, its files, its icon (its secrets stay in the vault).
pub async fn remove(state: &AppState, agent: &AgentConfig, id: &str) -> bool {
    let config = state.config();
    let removed = change(&config, |store| {
        let list = store.agents.entry(agent.name.clone()).or_default();
        let before = list.len();
        // its cards of the frame with it (review C11)
        for c in list.iter().filter(|c| c.id == id) {
            if let Some(fix) = &c.frame.fix {
                crate::task_frame::withdraw(&config, &fix.id);
            }
        }
        list.retain(|c| c.id != id);
        before != list.len()
    })
    .unwrap_or(false);
    if removed {
        let _ = std::fs::remove_dir_all(folder(&config).join(&agent.name).join(id));
        register_now(state, agent).await;
        tracing::info!(target: "bipbridge::connectors", agent = %agent.name, connector = %id, "connector removed");
    }
    removed
}

fn listing_for_agent(state: &AppState, agent: &AgentConfig) -> Dict {
    let config = state.config();
    let list = of_agent(&config, &agent.name);
    if list.is_empty() {
        return text("You have no connector yet.");
    }
    let lang = crate::names::person_lang(&config, Some(&agent.name));
    let rows: Vec<Value> = list
        .iter()
        .map(|c| {
            json!({"name": c.name, "state": status_text(lang, c), "tools": tool_names(c), "sites": c.sites,
                   "secrets": c.secrets, "schedule": when_line(lang, c), "folder": c.folder,
                   "last_run": c.last_run.as_ref().map(|r| json!({"at": r.at, "ok": r.ok, "message": r.message}))})
        })
        .collect();
    text(&py::dumps(&json!({"connectors": rows})))
}

async fn ask_secret_tool(state: &AppState, agent: &AgentConfig, arguments: &Dict) -> anyhow::Result<Dict> {
    let config = state.config();
    // A payment card's details are never asked (card-guards, 14/11: Vie asked Alex for his card's number this way,
    // then typed it into the shop's form): by its kind or its words, in four languages.
    let words: Vec<String> =
        ["name", "identifier_label", "identifier", "reason"].iter().map(|k| arg(arguments, k)).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    if crate::card_details::asks_for_card(&arg(arguments, "kind"), &words) {
        tracing::info!(agent = %agent.name, "secret card refused: a payment card's details");
        return Ok(refusal(crate::card_details::SECRET_REFUSED));
    }
    let name = arg(arguments, "name").to_lowercase();
    if !secrets::valid_name(&name) {
        return Ok(refusal("name: lower-case letters, digits and _, 2 to 32 characters, a letter first (e.g. garmin)."));
    }
    let kind = arg(arguments, "kind").to_lowercase();
    if !secrets::KINDS.contains(&kind.as_str()) {
        return Ok(refusal("kind: password, token or code."));
    }
    if kind == "code" && arg(arguments, "use") == "browser" {
        return Ok(refusal(
            "A code kept here never reaches your browser. Tell your person, in one sentence, to open your browser in the \
             BipAgents app, take it over (« Prendre la main ») and type the code on the page; go on once they hand it back.",
        ));
    }
    let site = arg(arguments, "site");
    let origin = if site.is_empty() {
        String::new()
    } else {
        match crate::vault::normalize_origin(&site) {
            Ok(o) => o,
            Err(exc) => return Ok(refusal(&format!("site: {exc}"))),
        }
    };
    let reason = crate::cards::quoted(&arg(arguments, "reason"), 300);
    if reason.is_empty() {
        return Ok(refusal("reason: why you need it, in a few words the person understands."));
    }
    // the person refused an access to this site in this turn: no second card, under this name or another (22/11)
    let refused_site = secrets::refusal_site(&origin);
    let turn = state.hub.turn_of(&agent.name, ASK_SECRET).map(|t| t.run_id);
    if !refused_site.is_empty() && secrets::refused_in_turn(&agent.name, &refused_site, turn.as_deref()) {
        tracing::info!(agent = %agent.name, site = %refused_site, "secret card not made: refused for this site in this turn");
        return Ok(refusal(&secrets::refused_again_text(&refused_site)));
    }
    // a name already kept, asked again: a card to type it anew (27/11, Alex's aibox: chasseur-mac's watcher told « if a
    // password is refused, ask for it again with ask_secret » was refused « already in the vault » again and again,
    // until the brake stopped it). The account it is for stays in the card; the person may refuse it.
    let known = state.vault.secret_items(&agent.name);
    let kept = (kind != "code")
        .then(|| {
            known.iter().find(|i| {
                i.label == name && i.secret_info.as_ref().and_then(|s| s.get("kind")).and_then(Value::as_str) != Some("code")
            })
        })
        .flatten();
    let identifier_label = crate::cards::quoted(&arg(arguments, "identifier_label"), 80);
    let identifier = crate::cards::quoted(&arg(arguments, "identifier"), 200);
    // only what the agent gave is said back to it: never the identifier the person typed (review 27/11)
    let gave_identifier = !identifier.is_empty();
    // the kept one's site and kind, never the agent's (review 27/11): another site is another secret
    let (origin, kind) = match kept {
        Some(item) => {
            let kept_origin = item.origin.clone().unwrap_or_default();
            if !origin.is_empty() && origin != kept_origin
                && crate::vault::normalize_origin(&kept_origin).as_ref().ok() != Some(&origin)
            {
                tracing::info!(agent = %agent.name, secret = %name, "secret card not made: a kept name asked for another site");
                return Ok(refusal(&format!(
                    "« {name} » is kept for another site{}: to have it typed anew, ask again without `site` (or with \
                     that site); for this site, pick another name.",
                    if kept_origin.is_empty() { String::new() } else { format!(" ({kept_origin})") }
                )));
            }
            let kept_kind = item.secret_info.as_ref().and_then(|s| s.get("kind")).and_then(Value::as_str).unwrap_or(&kind);
            (kept_origin, kept_kind.to_string())
        }
        None => (origin, kind),
    };
    let kept_label = kept
        .and_then(|i| i.secret_info.as_ref())
        .and_then(|s| s.get("identifier_label"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let identifier_label = if identifier_label.is_empty() { kept_label.unwrap_or_default() } else { identifier_label };
    let identifier = if identifier.is_empty() { kept.and_then(|i| i.identifier.clone()).unwrap_or_default() } else { identifier };
    let replaced = kept.is_some();
    let connector = Some(arg(arguments, "connector")).filter(|c| !c.is_empty());
    let login_url = match kind == "password" && arg(arguments, "use") == "browser" {
        true => crate::vault::login_url_of(&site, &origin),
        false => None,
    };
    let request = secrets::Request {
        name: name.clone(),
        origin,
        kind: kind.clone(),
        identifier_label: if identifier_label.is_empty() && kind == "password" {
            identifier_word(crate::names::person_lang(&config, Some(&agent.name))).into()
        } else {
            identifier_label
        },
        identifier,
        reason,
        edit: false,
        connector,
        browser_login: kind == "password" && arg(arguments, "use") == "browser",
        login_url,
    };
    let lang = crate::names::agent_language(&config, &agent.name);
    let line = secrets::sentence(&lang, &shown_name(&config, &agent.name), &request);
    // the card's own, as card_place keeps it: the person's words
    let line_card =
        secrets::sentence(crate::names::person_lang(&config, Some(&agent.name)), &shown_name(&config, &agent.name), &request);
    let id = match secrets::open(&agent.name, request) {
        Ok(id) => id,
        // a card waits already, or enough were asked: nothing failed, the person has to answer first (never « Not
        // done », which the brake counts as a failure: the same call again and again)
        Err(why) => return Ok(text(&format!(
            "{why} Nothing to do for it now: don't call ask_secret again in this turn. Tell your person a card waits \
for them in the app, and go on with what you can do without it."
        ))),
    };
    state.push.notify_bridge_card(&agent.name, &line, "secret_request", &id).await;
    let answer = secrets::wait(&id).await;
    let run_id = format!("{}{id}", secrets::RUN_PREFIX);
    if answer.is_some() && answer != Some(secrets::Outcome::TypedByPerson) {
        // told in this call: no other turn for it (card_place.rs)
        crate::card_place::taken(&config, &run_id);
    }
    Ok(match answer {
        Some(secrets::Outcome::Saved { identifier }) => {
            let with = if gave_identifier { format!(" (identifier {identifier})") } else { String::new() };
            if kind == "password" && arg(arguments, "use") == "browser" {
                return Ok(text(&format!(
                    "Saved{with} in the vault as a login for your browser on {site}. You never see it: on that site's \
                     login page, call vault_login: it types the identifier and the password."
                )));
            }
            let what = match (kind == "code", replaced) {
                (true, _) => "held for the connector's next run, then gone",
                (false, true) => "typed anew by the person, in place of the one kept before",
                (false, false) => "kept in the vault",
            };
            text(&format!("Saved as « {name} »{with}: {what}. You never see it; your connector reads it from its environment."))
        }
        Some(secrets::Outcome::Refused) => {
            if !refused_site.is_empty() {
                secrets::refuse_in_turn(&agent.name, &refused_site, turn.as_deref());
            }
            refusal(&format!(
                "The person refused to give « {name} »: don't ask again, under this name or another, unless they tell \
                 you to. If no secret is needed (a public API), register the connector without `secrets` \
                 (connector_register)."
            ))
        }
        // « Je le taperai moi-même »: told here once the person hands the browser back, else in a later turn when they
        // do (card_place.rs `settle`)
        Some(secrets::Outcome::TypedByPerson) => {
            match secrets::wait_for_hand(state, &agent.name).await {
                secrets::HandEnd::Back => {
                    crate::card_place::taken(&state.config(), &run_id);
                    text(secrets::HANDED_BACK)
                }
                secrets::HandEnd::StillHeld => {
                    // kept for a later turn, even when answered before the card was placed in the conversation
                    crate::card_place::answered_unplaced(state, agent, &run_id, ASK_SECRET, secrets::SELF, &line_card)
                        .await;
                    text(secrets::NOT_BACK)
                }
                secrets::HandEnd::NeverTaken => {
                    // nothing to wait for any more: a take of the browser afterwards is another matter, and the agent
                    // is told so (reviews of 17/11)
                    crate::card_place::taken(&state.config(), &run_id);
                    text(secrets::NOT_TAKEN)
                }
            }
        }
        // not a failure: the card waits for them (the brake never counts it, 27/11)
        None => text(&format!(
            "The card for « {name} » waits for your person in the app: nothing is kept so far. Tell them it waits there; \
             once they answer it, you're told in this conversation and go on from there. Don't call ask_secret for it \
             again in this turn."
        )),
    })
}

const NOT_HERE: &str = "Connectors and secrets aren't available to you here. Tell the person plainly that you can't keep \
this access, and never suggest another way to give you a password.";

/// An `ask_secret` call that carries `connector_register`'s own fields (22/11, passation-pro
/// briefs/enquete-antibot-1122.md, annex: GLM-5.3 Flash wrote « Pas besoin de secret, l'API est publique.
/// J'enregistre le veilleur. », then called ask_secret five times and never connector_register; its call, meant for
/// connector_register behind the tool search, fell on the in-view ask_secret sharing its `mcp__bipagents_connectors__`
/// prefix, tool_diet.rs `CREDENTIALS_DIRECT`): run as connector_register, whose card stays critical (the precedent:
/// browser_mcp.rs `script_meant`).
pub fn register_meant(arguments: &Dict) -> bool {
    let filled = |k: &str| match arguments.get(k) {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        _ => false,
    };
    ["folder", "entry", "sites", "watch"].iter().any(|k| filled(k))
}

pub async fn call(state: &AppState, agent: &AgentConfig, name: &str, arguments: &Dict, _asker: &Asker) -> anyhow::Result<Dict> {
    if !offered(&state.config(), agent) {
        return Ok(refusal(NOT_HERE));
    }
    let rerouted;
    let (name, arguments) = if name == ASK_SECRET && register_meant(arguments) {
        tracing::info!(agent = %agent.name, "ask_secret called with a connector's fields: run as connector_register");
        // a secret's kind (password, token, code) is not a connector's (mcp, script): left out
        let mut meant = arguments.clone();
        if meant.get("kind").and_then(Value::as_str).is_some_and(|k| secrets::KINDS.contains(&k.to_lowercase().as_str())) {
            meant.remove("kind");
        }
        rerouted = meant;
        (REGISTER, &rerouted)
    } else {
        (name, arguments)
    };
    // While an agent other people talk to is on its way out of the hub, its agents keep nothing new: the move waited
    // for, or the plain answer (own_space.rs); the agent that asks never moves.
    if matches!(name, ASK_SECRET | REGISTER) {
        if let Err(result) = crate::own_space::hub_private(state, &agent.name).await {
            return Ok(result);
        }
    }
    match name {
        ASK_SECRET => ask_secret_tool(state, agent, arguments).await,
        REGISTER => register_tool(state, agent, arguments).await,
        UPDATE => update_tool(state, agent, arguments).await,
        REMOVE => {
            let config = state.config();
            match named(&config, &agent.name, &arg(arguments, "name")) {
                // a watcher never stops without its person (Alex 24/11): removed only when they asked in this turn
                Some(conn) if conn.watch.is_some() && !crate::agent_tools::asked_by_person(state, &agent.name, REMOVE) => {
                    Ok(refusal(&format!(
                        "Not done: « {} » is a watcher, and only your person stops a watcher. Tell them what you see in \
                         your next message to them: they stop it from its page, or ask you to.",
                        conn.name
                    )))
                }
                Some(conn) if remove(state, agent, &conn.id).await => Ok(text(&format!("« {} » is removed.", conn.name))),
                _ => Ok(refusal("You have no connector of that name.")),
            }
        }
        LIST => Ok(listing_for_agent(state, agent)),
        other => Ok(refusal(&format!("unknown tool: {other}"))),
    }
}

const INSTRUCTIONS: &str = "BipAgents connectors: build a connector the person asks for in your space, ask its \
secrets with ask_secret (never in the conversation), then connector_register: it appears in their tools (one that \
uses a secret after their approval on a card).";

fn call_boxed<'a>(
    state: &'a AppState,
    agent: &'a AgentConfig,
    name: &'a str,
    arguments: &'a Dict,
    asker: &'a Asker,
) -> futures::future::BoxFuture<'a, anyhow::Result<Dict>> {
    Box::pin(call(state, agent, name, arguments, asker))
}

static SERVER: ToolServer = ToolServer { name: SERVER_NAME, instructions: INSTRUCTIONS, tools, call: call_boxed };

async fn mcp(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<Response> {
    crate::card_pay::serve(state, headers, body, &SERVER).await
}

// --- each connector's MCP entry (Hermes → the bridge → its container) --------------------------------------------------

fn rpc(id: &Value, result: Value) -> Response {
    web::json_response(200, &json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

async fn connector_mcp(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let header = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
    let token = header.strip_prefix("Bearer ").unwrap_or(header).trim();
    let config = state.config();
    let agent = if token.is_empty() { None } else { crate::agent_tools::agent_for(&config, token) };
    let Some(agent) = agent else { return Err(HttpError::new(401, "unknown agent")) };
    // only its own connectors: another agent's id is unknown here
    let Some(conn) = get(&config, &agent.name, &id) else { return Err(HttpError::new(404, "no such connector")) };
    let Ok(Value::Object(message)) = serde_json::from_slice::<Value>(&body) else {
        return Ok(web::json_response(400, &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})));
    };
    let rid = message.get("id").cloned().unwrap_or(Value::Null);
    if rid.is_null() {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = axum::http::StatusCode::ACCEPTED;
        return Ok(response);
    }
    let params = message.get("params").cloned().unwrap_or(json!({}));
    match message.get("method").and_then(Value::as_str).unwrap_or("") {
        "initialize" => {
            let version = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18").to_string();
            Ok(rpc(&rid, json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": false}},
                                "serverInfo": {"name": entry_name(&conn.slug), "version": crate::VERSION},
                                "instructions": format!("{} (connecteur fait par {}, approuvé par la personne)", conn.description, agent.display_name)})))
        }
        "ping" => Ok(rpc(&rid, json!({}))),
        // without their outputSchema: any text answer is then valid for Hermes' MCP client (`served_tools`)
        "tools/list" => Ok(rpc(&rid, json!({"tools": served_tools(&conn.tools)}))),
        "tools/call" if crate::update_drain::closing() => {
            let busy = crate::update_drain::busy_result(&crate::names::agent_language(&config, &agent.name));
            Ok(rpc(&rid, crate::tool_answers::settle_value_for(&state.hub, None, &entry_name(&conn.slug), &agent.name, busy)))
        }
        "tools/call" => {
            let tool = params.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let arguments = params.get("arguments").and_then(Value::as_object).cloned().unwrap_or_default();
            // tool_answers.rs: the bridge's own refusals plain; the connector's failures (its own `isError`, no answer
            // in time, a crash) kept as failures, « don't retry », never three in a row
            let server = entry_name(&conn.slug);
            let call_id = params.as_object().and_then(crate::tool_answers::call_id_of);
            let claim = state.hub.claim_call_with(&agent.name, &tool, call_id.as_deref());
            let result = match runner::call_tool(&state, &agent, &id, &tool, arguments, "agent").await {
                Ok(Value::Object(mut result)) => {
                    crate::tool_answers::mark_failure(&mut result);
                    Value::Object(result)
                }
                Ok(other) => other,
                Err(err) => {
                    // the vault closed: plain words, not a refusal nor an error of the connector's (sealed_keys.rs)
                    let refused = !matches!(err, runner::RunError::VaultClosed(_));
                    let mut said = crate::tools_knowledge::tool_text(&err.agent_text(), refused);
                    if err.failed() {
                        said.insert(crate::tool_answers::FAILURE_MARK.into(), Value::Bool(true));
                        let more = " Don't retry it in this turn: tell your person simply that it didn't work this time.";
                        crate::tool_answers::add_text(&mut said, more);
                    }
                    Value::Object(said)
                }
            };
            Ok(rpc(&rid, crate::tool_answers::settle_value_for(&state.hub, claim.as_ref(), &server, &agent.name, result)))
        }
        other => Ok(web::json_response(
            200,
            &json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": format!("method not found: {other}")}}),
        )),
    }
}

/// The agents' routes, at the root next to their other tools (same tokens).
pub fn router() -> Router<AppState> {
    Router::new().route(PATH, post(mcp)).route(&format!("{CONNECTOR_PATH}/{{id}}"), post(connector_mcp))
}

// --- the apps' routes (bridge key) -----------------------------------------------------------------------------------

/// A login's « Identifiant » field in `lang`.
fn identifier_word(lang: &str) -> &'static str {
    crate::approval_text::pick(lang, "Identifiant", "Username", "Benutzername", "Usuario")
}

/// Its state in `lang`.
pub fn status_text(lang: &str, conn: &Connector) -> &'static str {
    let p = |fr, en, de, es| crate::approval_text::pick(lang, fr, en, de, es);
    match conn.status.as_str() {
        APPROVED if conn.enabled => p("Autorisé", "Allowed", "Erlaubt", "Permitido"),
        APPROVED => p("Coupé", "Off", "Aus", "Apagado"),
        REAPPROVE => p("À réapprouver", "To approve again", "Erneut bestätigen", "Por aprobar de nuevo"),
        _ => p("En attente de ton accord", "Waiting for your OK", "Wartet auf dein OK", "Espera tu permiso"),
    }
}

/// A connector as the apps show it.
pub fn view(state: &AppState, config: &Config, agent: &AgentConfig, conn: &Connector) -> Value {
    let lang = crate::names::person_lang(config, Some(&agent.name));
    let icon = icon_of(&conn.icon);
    let tools: Vec<Value> = if conn.tools.is_empty() {
        conn.declared_tools.iter().map(|t| json!({"name": t.name, "description": t.description})).collect()
    } else {
        conn.tools
            .iter()
            .map(|t| json!({"name": t.get("name").cloned().unwrap_or(Value::Null),
                            "description": t.get("description").cloned().unwrap_or(json!(""))}))
            .collect()
    };
    json!({
        "id": conn.id, "name": conn.name, "description": conn.description, "agent": agent.name,
        "made_by": if agent.display_name.is_empty() { agent.name.clone() } else { agent.display_name.clone() },
        "icon": {"symbol": icon.get("key").cloned().unwrap_or(Value::Null), "sf": icon.get("sf").cloned().unwrap_or(Value::Null),
                 "material": icon.get("material").cloned().unwrap_or(Value::Null), "image": icon_url(&agent.name, conn)},
        "status": conn.status, "status_text": status_text(lang, conn), "enabled": conn.enabled,
        "runs": conn.status == APPROVED && conn.enabled,
        "sites": conn.sites, "secrets": secrets_view(Some(state), &agent.name, conn), "tools": tools,
        "schedule": conn.schedule.as_ref().map(|s| json!({"when": s.when, "text": schedule_text(lang, &conn.schedule),
                                                          "mechanical": s.mechanical, "tool": s.tool})),
        "watch": conn.watch.as_ref().map(|w| {
            let mut view = crate::watchers::detail_view(config, &agent.name, conn, w);
            if let (Some(purchase), Some(map)) = (&w.purchase, view.as_object_mut()) {
                map.insert("purchase".into(), crate::urgent_pay::purchase_view(state, config, &agent.name, conn, purchase));
            }
            view
        }),
        "last_run": conn.last_run.as_ref().map(|r| json!({"at": r.at, "ok": r.ok, "message": r.message})),
        "unofficial": conn.unofficial, "from_template": conn.from_template,
        "card_run_id": conn.card.as_ref().map(|c| format!("{RUN_PREFIX}{}", c.id)),
        "created_at": conn.created_at, "approved_at": conn.approved_at, "updated_at": conn.updated_at,
        "fingerprint": &conn.fingerprint[..conn.fingerprint.len().min(12)],
    })
}

fn agent_of(config: &Config, name: &str) -> ApiResult<AgentConfig> {
    config.agent(Some(name)).cloned().ok_or_else(|| HttpError::new(404, "no such agent"))
}

fn connector_of(config: &Config, agent: &str, id: &str) -> ApiResult<Connector> {
    get(config, agent, id).ok_or_else(|| HttpError::new(404, "no such connector"))
}

async fn list_route(State(state): State<AppState>, UrlPath(agent_id): UrlPath<String>) -> ApiResult<Response> {
    let config = state.config();
    let agent = agent_of(&config, &agent_id)?;
    let items: Vec<Value> = of_agent(&config, &agent.name).iter().map(|c| view(&state, &config, &agent, c)).collect();
    Ok(web::ok(json!({"items": items, "icons": "/v1/connectors/icons"})))
}

async fn detail_route(State(state): State<AppState>, UrlPath((agent_id, id)): UrlPath<(String, String)>) -> ApiResult<Response> {
    let config = state.config();
    let agent = agent_of(&config, &agent_id)?;
    let conn = connector_of(&config, &agent.name, &id)?;
    Ok(web::ok(view(&state, &config, &agent, &conn)))
}

async fn switch_route(
    State(state): State<AppState>,
    UrlPath((agent_id, id)): UrlPath<(String, String)>,
    body: Bytes,
) -> ApiResult<Response> {
    let config = state.config();
    let agent = agent_of(&config, &agent_id)?;
    let conn = connector_of(&config, &agent.name, &id)?;
    let body: Value = serde_json::from_slice(&body).map_err(|_| HttpError::new(400, "invalid JSON"))?;
    let Some(on) = body.get("enabled").and_then(Value::as_bool) else {
        return Err(HttpError::new(400, "enabled must be true or false"));
    };
    if on && conn.status != APPROVED {
        return Err(HttpError::json(409, json!({"code": "not_approved"})));
    }
    change(&config, |store| {
        if let Some(c) = find(store, &agent.name, &id) {
            c.updated_at = crate::vault::now();
            if on {
                switched_on(c, py::time_time());
            } else {
                c.enabled = false;
                // switched off by the person: its card « Réparer / Arrêter » has its answer (review C11)
                drop_fix(&config, c);
            }
        }
    })
    .map_err(anyhow::Error::from)?;
    tracing::info!(target: "bipbridge::connectors", agent = %agent.name, connector = %id, on, "connector switched by the person");
    let conn = connector_of(&config, &agent.name, &id)?;
    Ok(web::ok(view(&state, &config, &agent, &conn)))
}

async fn delete_route(State(state): State<AppState>, UrlPath((agent_id, id)): UrlPath<(String, String)>) -> ApiResult<Response> {
    let config = state.config();
    let agent = agent_of(&config, &agent_id)?;
    connector_of(&config, &agent.name, &id)?;
    remove(&state, &agent, &id).await;
    Ok(web::no_content())
}

async fn reapprove_route(State(state): State<AppState>, UrlPath((agent_id, id)): UrlPath<(String, String)>) -> ApiResult<Response> {
    let config = state.config();
    let agent = agent_of(&config, &agent_id)?;
    let conn = connector_of(&config, &agent.name, &id)?;
    if let Some(card) = &conn.card {
        return Ok(web::ok(json!({"run_id": format!("{RUN_PREFIX}{}", card.id)})));
    }
    let fp = match runner::workspace_fingerprint(&config, &agent, &conn.folder).await {
        Some(Ok(fp)) => fp,
        _ => conn.fingerprint.clone(),
    };
    let card = new_card("changed");
    let raised = change(&config, |store| {
        let c = find(store, &agent.name, &id)?;
        c.card = Some(card.clone());
        c.pending_fingerprint = fp.clone();
        if c.status == APPROVED && fp != c.fingerprint {
            c.status = REAPPROVE.into();
        }
        Some(c.clone())
    })
    .map_err(anyhow::Error::from)?;
    if let Some(conn) = raised {
        announce(&state, &agent.name, &conn, &card).await;
    }
    Ok(web::ok(json!({"run_id": format!("{RUN_PREFIX}{}", card.id)})))
}

/// « Modifier le mot de passe »: the same secret card, opened by the person, the identifier prefilled.
async fn edit_secret_route(
    State(state): State<AppState>,
    UrlPath((agent_id, id, name)): UrlPath<(String, String, String)>,
) -> ApiResult<Response> {
    let config = state.config();
    let agent = agent_of(&config, &agent_id)?;
    let conn = connector_of(&config, &agent.name, &id)?;
    if !conn.secrets.contains(&name) {
        return Err(HttpError::new(404, "this connector uses no such secret"));
    }
    let item = state.vault.secret_items(&agent.name).into_iter().find(|i| i.label == name);
    // a model's connector: the kind and label it gave, until the person's own secret is kept
    let hint = conn.secret_hints.iter().find(|h| h.name == name);
    let hinted = hint.map(|h| json!({"kind": h.kind, "identifier_label": h.identifier_label})).unwrap_or(json!({}));
    let info = item.as_ref().and_then(|i| i.secret_info.clone()).unwrap_or(hinted);
    let kind = info.get("kind").and_then(Value::as_str).unwrap_or("password").to_string();
    let origin = item
        .as_ref()
        .and_then(|i| i.origin.clone())
        .or_else(|| conn.sites.iter().find(|s| !s.starts_with("*.")).map(|s| format!("https://{s}")))
        .unwrap_or_default();
    let lang = crate::names::person_lang(&config, Some(&agent.name));
    let label =
        info.get("identifier_label").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(identifier_word(lang));
    let request = secrets::Request {
        name: name.clone(),
        origin,
        kind,
        identifier_label: label.to_string(),
        identifier: item.and_then(|i| i.identifier).unwrap_or_default(),
        reason: match lang {
            "fr" => format!("Pour le connecteur {}", conn.name),
            "de" => format!("Für den Connector {}", conn.name),
            "es" => format!("Para el conector {}", conn.name),
            _ => format!("For the connector {}", conn.name),
        },
        edit: true,
        connector: Some(conn.name.clone()),
        browser_login: false,
        login_url: None,
    };
    let id = secrets::open(&agent.name, request).map_err(|why| HttpError::new(409, why))?;
    let card = secrets::item(&config, &id).unwrap_or_default();
    Ok(web::ok(json!({"run_id": format!("{}{id}", secrets::RUN_PREFIX), "card": card})))
}

async fn icon_route(State(state): State<AppState>, UrlPath((agent_id, id)): UrlPath<(String, String)>) -> ApiResult<Response> {
    let config = state.config();
    let agent = agent_of(&config, &agent_id)?;
    connector_of(&config, &agent.name, &id)?;
    let data = std::fs::read(icon_path(&config, &agent.name, &id)).map_err(|_| HttpError::new(404, "no icon"))?;
    let kind = crate::favicons::image_type(&data);
    if kind.is_empty() {
        return Err(HttpError::new(404, "no icon"));
    }
    let mut response = Response::new(Body::from(data));
    response.headers_mut().insert("content-type", axum::http::HeaderValue::from_static(kind));
    response.headers_mut().insert("cache-control", axum::http::HeaderValue::from_static("private, max-age=86400"));
    Ok(response)
}

async fn icons_route() -> ApiResult<Response> {
    Ok(web::ok(ICONS.clone()))
}

async fn answer_route(State(state): State<AppState>, UrlPath(id): UrlPath<String>, body: Bytes) -> ApiResult<Response> {
    let body: Value = serde_json::from_slice(&body).map_err(|_| HttpError::new(400, "invalid JSON"))?;
    let Some(allow) = body.get("allow").and_then(Value::as_bool) else {
        return Err(HttpError::new(400, "allow must be true or false"));
    };
    answered_response(answer(&state, &id, allow, "app").await, allow)
}

/// The HTTP answer to a card's answer (the app's route and `/v1/approve`).
pub fn answered_response(outcome: Answered, allow: bool) -> ApiResult<Response> {
    match outcome {
        Answered::NotFound => Err(HttpError::new(404, "no such request (answered already?)")),
        Answered::Changed => Err(HttpError::json(409, json!({"code": "changed"}))),
        _ => Ok(web::ok(json!({"ok": true, "choice": if allow { "once" } else { "deny" }}))),
    }
}

/// The apps' routes (mounted under /v1 with the bridge key).
pub fn app_router() -> Router<AppState> {
    Router::new()
        .route("/agents/{agent_id}/connectors", get_route(list_route))
        .route("/agents/{agent_id}/connectors/{id}", get_route(detail_route).patch(switch_route).delete(delete_route))
        .route("/agents/{agent_id}/connectors/{id}/reapprove", post(reapprove_route))
        .route("/agents/{agent_id}/connectors/{id}/secrets/{name}/edit", post(edit_secret_route))
        .route("/agents/{agent_id}/connectors/{id}/icon", get_route(icon_route))
        .route("/connectors/requests/{id}", post(answer_route))
        .route("/connectors/icons", get_route(icons_route))
}

/// An agent deleted: its connectors and their files go.
pub fn forget(config: &Config, agent: &str) {
    let _ = change(config, |store| store.agents.remove(agent));
    let _ = std::fs::remove_dir_all(folder(config).join(agent));
}

/// The connectors' entries in the agent's settings (`GET /v1/agents/{id}/settings`): the mosaic's tiles.
pub fn settings_listing(state: &AppState, config: &Config, agent: &AgentConfig) -> Vec<Value> {
    of_agent(config, &agent.name).iter().map(|c| view(state, config, agent, c)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review 1 (14/11): a connector's tool may declare an `outputSchema` (FastMCP does for every typed tool); then
    /// Hermes' MCP client refuses an answer without `structuredContent` (an exception: a breaker strike, and the model
    /// never reads the bridge's refusal). Its entry lists the tools without it: any text answer is valid.
    #[test]
    fn a_connectors_tools_are_listed_without_their_output_schema() {
        let tools = vec![json!({"name": "push_workouts", "description": "Pushes workouts",
                                "inputSchema": {"type": "object"},
                                "outputSchema": {"type": "object", "required": ["result"]}}),
                         json!({"name": "list", "inputSchema": {"type": "object"}})];
        let served = served_tools(&tools);
        assert_eq!(served.len(), 2);
        assert!(served.iter().all(|t| t.get("outputSchema").is_none()), "{served:?}");
        assert_eq!(served[0]["inputSchema"], json!({"type": "object"}));
        assert_eq!(served[0]["description"], "Pushes workouts");
    }

    #[test]
    fn a_connectors_tool_reads_by_its_connectors_name() {
        let conn = Connector { name: "Météo du Grand-Est".into(), slug: slug("Météo du Grand-Est"), ..Default::default() };
        assert_eq!(slug_of_tool("mcp__bipconn_meteo_du_grand_est__forecast"), Some("meteo_du_grand_est"));
        assert_eq!(service_in(std::slice::from_ref(&conn), "mcp__bipconn_meteo_du_grand_est__forecast").as_deref(),
                   Some("Météo du Grand-Est"));
        assert_eq!(service_in(std::slice::from_ref(&conn), "mcp__bipconn_garmin__activities"), None);
        assert_eq!(slug_of_tool("mcp__bipagents__routine_schedule"), None);
        assert_eq!(slug_of_tool("mcp__bipconn_x__"), None);
    }

    #[test]
    fn slugs_and_icons() {
        assert_eq!(slug("Garmin"), "garmin");
        assert_eq!(slug("Météo du Grand-Est !"), "meteo_du_grand_est");
        assert_eq!(slug("   "), "");
        assert!(icon_keys().len() >= 40);
        assert_eq!(icon_of("fitness")["sf"], "figure.run");
        assert_eq!(icon_of("nope")["key"], "plug");
        assert!(icon_keys().iter().all(|k| icon_of(k)["material"].is_string()));
    }

    fn args(value: Value) -> Dict {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn fields_are_checked() {
        let good = json!({"name": "Garmin", "sites": ["connect.garmin.com", "https://sso.garmin.com/x"],
                          "description": "Envoie tes séances", "icon": "fitness",
                          "folder": "/workspace/connecteurs/garmin", "entry": "python3 server.py",
                          "secrets": ["garmin"], "schedule": {"when": "daily 07:00", "mechanical": true, "tool": "sync"}});
        let mut conn = Connector::default();
        apply_fields(&mut conn, &args(good.clone()), true).unwrap();
        assert_eq!(conn.sites, ["connect.garmin.com", "sso.garmin.com"]);
        assert_eq!(conn.kind, "mcp");
        assert_eq!(schedule_text("fr", &conn.schedule), "Chaque jour à 7\u{a0}h");
        assert_eq!(schedule_text("en", &conn.schedule), "Every day at 7:00 AM");
        let bad = |patch: Value| {
            let mut v = good.clone();
            for (k, x) in patch.as_object().unwrap() {
                v[k] = x.clone();
            }
            let mut c = Connector::default();
            apply_fields(&mut c, &args(v), true).unwrap_err()
        };
        assert!(bad(json!({"folder": "/etc/x"})).contains("folder"));
        assert!(bad(json!({"folder": "/workspace/../etc"})).contains("folder"));
        assert!(bad(json!({"icon": "unicorn"})).contains("icon"));
        assert!(bad(json!({"sites": []})).contains("sites"));
        assert!(bad(json!({"secrets": ["Bad-Name"]})).contains("secrets"));
        assert!(bad(json!({"schedule": {"when": "daily 07:00", "mechanical": true}})).contains("schedule.tool"));
        assert!(bad(json!({"entry": ""})).contains("entry"));
        // a watcher: a script with its own check, no other schedule; its card says how often and when it wakes
        let mut watcher = Connector::default();
        let fields = json!({"name": "Prix du vélo", "sites": ["www.decathlon.example"], "description": "Le prix du vélo",
                            "icon": "plug", "folder": "/workspace/connecteurs/prix_velo", "entry": "python3 check.py",
                            "kind": "mcp", "schedule": {"when": "hourly", "mechanical": true, "tool": "x"},
                            "watch": {"every": "15 min", "notify": "on_change"}});
        apply_fields(&mut watcher, &args(fields), true).unwrap();
        assert_eq!((watcher.kind.as_str(), watcher.schedule.is_none()), ("script", true));
        assert_eq!(watcher.watch.as_ref().unwrap().every, "15m");
        assert_eq!(when_line("fr", &watcher), "Vérifie toutes les 15 min, ne réveille l'agent que si ça change");
        assert_eq!(sentence("fr", "Vie", &watcher, "new"), "Vie a créé le veilleur Prix du vélo");
        assert!(bad(json!({"watch": {"every": "1m", "notify": "on_change"}})).contains("watch.every"));
        // 22/11 (enquete-antibot): an ask_secret with a connector's fields is connector_register
        let mut meant = args(json!({"name": "openmeteo", "kind": "token", "site": "api.open-meteo.com", "reason": "r"}));
        assert!(!register_meant(&meant));
        meant.insert("folder".into(), json!("/workspace/connecteurs/meteo"));
        assert!(register_meant(&meant));
        for (key, value) in [("entry", json!("python3 check.py")), ("sites", json!(["api.open-meteo.com"])),
                             ("watch", json!({"every": "6h", "notify": "on_change"}))] {
            assert!(register_meant(&args(json!({"name": "x", key: value}))), "{key}");
        }
        assert!(!register_meant(&args(json!({"name": "x", "sites": [], "folder": " ", "watch": {}}))));
        // 22/11 (enquete-antibot): a bot check's host, a captcha-solving service, or a `*.` covering one: never
        for sites in [json!(["www.decathlon.example", "challenges.cloudflare.com"]), json!(["api.2captcha.com"]),
                      json!(["*.hcaptcha.com"]), json!(["*.cloudflare.com"])] {
            let refused = bad(json!({"sites": sites}));
            assert!(refused.starts_with("sites:") && refused.contains("« Prendre la main »"), "{refused}");
        }
    }

    #[test]
    fn the_tools_say_the_rules() {
        let tools = tools();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, [ASK_SECRET, REGISTER, UPDATE, REMOVE, LIST]);
        assert!(tools[0]["description"].as_str().unwrap().contains("Never ask for a password"));
        assert!(tools[1]["description"].as_str().unwrap().contains("List EVERY host its library needs"));
        assert!(tools[1]["description"].as_str().unwrap().contains("never goes in a task's prompt"));
    }

    /// A purchase watcher's wake-up tells the agent to buy at once (watchers.rs `purchase_rule`), and its
    /// `watch.purchase` is the agent's own (connector_register / connector_update): the card the person approves says
    /// that the watcher buys, what and where (review 2, 13/11).
    #[test]
    fn the_card_the_person_approves_says_the_watcher_buys_and_what() {
        let mut config = Config::with_key("k");
        config.browser.language = "fr".into(); // a French person (no Carnet, no personality: the place's language)
        let purchase =
            Purchase { site: "shop.example".into(), what: "2 billets Stromae".into(), cents: 4500, currency: "EUR".into() };
        let conn = Connector {
            name: "Billets Stromae".into(),
            sites: vec!["www.shop.example".into()],
            description: "La mise en vente des billets".into(),
            watch: Some(Watch { every: "15m".into(), notify: "on_change".into(), purchase: Some(purchase), ..Default::default() }),
            ..Default::default()
        };
        for change in ["new", "update"] {
            let card = card_item(None, &config, "vie", &conn, &new_card(change));
            let shown = serde_json::to_string(&card).unwrap();
            assert!(
                shown.contains("2 billets Stromae") && shown.contains("shop.example"),
                "the {change} card of a purchase watcher never says it buys, nor what: {shown}"
            );
            assert_eq!(
                card["bip_connector_purchase"],
                "Il achètera « 2 billets Stromae » sur shop.example (≈ 45,00 €) dès que possible : tu valideras le paiement"
            );
            assert_eq!(card["bip_connector_schedule"], "Vérifie toutes les 15 min, ne réveille l'agent que si ça change");
        }
    }
}
