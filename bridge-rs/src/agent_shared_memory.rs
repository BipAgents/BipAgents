//! « Mémoire partagée », per agent, at the bottom of its page in the apps, and the defaults for an agent on an outside
//! model (Alex 2026-11-23: « on construit et on met un pop-up explicatif quand c'est un modèle externe : la mémoire
//! partagée et le Carnet sont désactivés par défaut pour un modèle connecté »; passation-pro
//! briefs/status-shared-memory.md).
//!
//! - **who has it**: an agent of the person's own that this bridge runs (agents_admin::managed, no `host_home`, not a
//!   profile of a Hermes the person brought: profile_files::hands_off), that no one else talks to (vault::
//!   others_facing). The others have no such setting (the key is absent from their settings) and are never in the
//!   circle anyway (shared_memory.rs);
//! - **on** (the default): the agent is in shared_memory.rs' circle while its Carnet is on;
//! - **off**: out of the circle, so what it had received from the common list leaves its `USER.md` and the day's copy
//!   of its prompt (`memories/.prompt-day.json`) goes (shared_memory.rs, `clean_left`); Hermes stops showing it
//!   `USER.md` at all (`memory.user_profile_enabled: false`, [`with_user_profile`], written by profile_files::
//!   reconcile); no « Nouvelles du Carnet » (notebook/news.rs), no handover into its memory (guide::hand_over), no
//!   imported facts in its `USER.md` (assistant_import.rs); its conversations take a new prompt at their next turn
//!   ([`after_change`]: agents_admin::refresh_prompts);
//! - **an outside model** (outside_model.rs): its shared memory and its Carnet are turned off by default, once per
//!   provider ([`guard`]): when it is created (agent_tools::register runs the guard before giving its tools), when
//!   its model changes (the model routes; the shared memory's look every 15 s for a change made elsewhere, by SSH or
//!   Hermes' own command line) and at the bridge's start (the agents made before this version). What the bridge
//!   turned off is noted (`outside.<agent>.off`); the person may turn it back on, knowingly (the apps ask), and any
//!   change they make of it clears the note. Back on a model that is not outside: what the bridge had turned off and
//!   the person never touched is turned on again. Until the guard ran (a model changed by SSH a few seconds ago), the
//!   agent is already kept out of the circle ([`enabled`]). Its in-conversation asks for the Carnet and Health are not
//!   offered (tool_asks.rs `askable`);
//! - **« Isoler », one switch** (Alex 30/11, replacing « Outils privés » of 29/11): an isolated agent has none of the
//!   person's private tools (mails, the phone's and Google's calendars, contacts, reminders, Drive, Notion, Finary,
//!   Link, Outlook, Obsidian, Health: every gate asks [`isolated_now`]), nothing of what the other agents know of the
//!   person (shared memory, Carnet), and no exchange with the other agents either way (rules.rs `isolated`). An agent
//!   on an outside model, or one the bridge cannot tell, is isolated by default on a self-hosted place (an agent set
//!   up by hand, unmanaged or from the person's own Hermes included: [`can_isolate`]); the person takes it out of
//!   isolation knowingly (the apps ask Oui / Non: `PUT /v1/agent-rules/isolated {on: false}` is that yes), for that
//!   provider only ([`apply_isolation`]): another outside provider isolates it again, at once ([`outside_restricted`],
//!   read from where its model runs at every call). Any other agent is not isolated by default (Alex 05/12: nor the
//!   health agent nor one shared with a relative; the apps ask « Isoler cet agent ? » when « Santé » is turned on or
//!   the agent is shared); isolating it takes its private tools and Carnet too, but its « Santé » only on an outside
//!   model (Alex 05/12: one isolates a health agent so that what it knows of their health stays with it), and taking it
//!   out gives back what isolation had turned off.
//!
//!     data_dir/agent_shared_memory.json   {"off": [agent], "outside": {agent: {"provider", "label", "at", "off": [what]}},
//!                                          "private_tools": {agent: provider}, "kept": {agent: {"off": [what]}}}  (0600)
//!
//! `GET /v1/agents/{agent_id}/settings` gives `isolation: {on, outside: {provider, label, since} | null}`
//! (agents_admin.rs), absent for an agent other people talk to (contracts/shared-memory/cases.json).
//!
//! The log says « shared memory on → off · agent X », nothing else. No Python counterpart.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agents_admin::pyyaml::Yaml;
use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::py;
use crate::web::HttpError;

/// What a 409 says: an agent other people talk to has no shared memory.
pub const OTHERS_FACING: &str = "others_facing";
/// What a 409 says: the agent is isolated (« Isoler »), so a private tool is refused until the person takes it out.
pub const ISOLATED: &str = "isolated";
/// What a 409 says: on the offer, an agent on an outside model can't leave isolation.
pub const OUTSIDE_MODEL: &str = "outside_model";
/// What the bridge turns off for an outside model (`Guarded::off`).
pub const SHARED: &str = "shared_memory";
pub const NOTEBOOK: &str = "notebook";
pub const HEALTH: &str = "health";
/// Its links with the other agents: « à l'écart » (rules.rs `aside`: it writes to no one, no one writes to it).
pub const LINKS: &str = "links";

static LOCK: Mutex<()> = Mutex::new(());

struct PendingOutside {
    count: usize,
    provider: String,
    label: String,
}

type PendingMap = HashMap<(String, String), PendingOutside>;

/// Agents currently mid-transition into an outside model (`guard_before_and_follow`, before `config.yaml` is written).
/// Keyed by `(data_dir, agent_name)` so concurrent test bridges never collide; refcounted so nested transitions clean
/// up reliably on `Drop`.
static PENDING_OUTSIDE: LazyLock<Mutex<PendingMap>> = LazyLock::new(Default::default);

/// Keeps an in-flight outside-model transition visible to `guard_full`, `outside_now`, and `tool_access::sync` until
/// `config.yaml` has been written, so `follow()` (`agent_tools::register` -> `guard_full`) or the background loop
/// cannot undo `guard_before` against the still-old local/EU `config.yaml` (F1).
#[must_use]
pub struct PendingSwitch {
    data_dir: String,
    agent: String,
}

impl Drop for PendingSwitch {
    fn drop(&mut self) {
        let mut map = PENDING_OUTSIDE.lock().unwrap_or_else(|e| e.into_inner());
        let key = (self.data_dir.clone(), self.agent.clone());
        if let Some(entry) = map.get_mut(&key) {
            if entry.count <= 1 {
                map.remove(&key);
            } else {
                entry.count -= 1;
            }
        }
    }
}

fn begin_pending(config: &Config, agent: &str, provider: &str, label: &str) -> PendingSwitch {
    let data_dir = config.data_dir();
    let mut map = PENDING_OUTSIDE.lock().unwrap_or_else(|e| e.into_inner());
    let key = (data_dir.clone(), agent.to_string());
    match map.get_mut(&key) {
        Some(entry) => {
            entry.count += 1;
            entry.provider = provider.to_string();
            entry.label = label.to_string();
        }
        None => {
            map.insert(
                key,
                PendingOutside { count: 1, provider: provider.to_string(), label: label.to_string() },
            );
        }
    }
    PendingSwitch { data_dir, agent: agent.to_string() }
}

fn pending_outside(config: &Config, agent: &str) -> Option<(String, String)> {
    PENDING_OUTSIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(config.data_dir(), agent.to_string()))
        .map(|entry| (entry.provider.clone(), entry.label.clone()))
}

fn effective_place(config: &Config, agent: &AgentConfig) -> crate::outside_model::Place {
    if let Some((provider, label)) = pending_outside(config, &agent.name) {
        return crate::outside_model::Place::Outside { provider, label };
    }
    crate::outside_model::place(config, agent)
}

/// The defaults applied for an outside model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Guarded {
    pub provider: String,
    pub label: String,
    #[serde(default)]
    pub at: f64,
    /// what the bridge turned off then, and the person has not changed since ([`SHARED`], [`NOTEBOOK`], [`HEALTH`],
    /// [`LINKS`])
    #[serde(default)]
    pub off: Vec<String>,
    /// the Health categories it read when the bridge turned Health off, given back on the return (review 2, C9)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub health: Vec<String>,
    /// the tools given to it alone when isolation took them (« limité » lists: a mailbox, a calendar… and Link, as
    /// tool_access.rs keys and [`LINK_TOOL`]): given back when it leaves isolation (Alex 30/11: « oui il les retrouve »)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

/// Link Agent Wallet among the tools isolation took ([`Guarded::tools`]).
pub const LINK_TOOL: &str = "link";

/// The tools given to `agent` alone now ([`Guarded::tools`]): the « limité » lists it is in, and Link when chosen.
fn own_tools(config: &Config, agent: &str) -> Vec<String> {
    let limited = crate::tool_access::load(config).limited;
    let mut out: Vec<String> = crate::tool_access::connected(config)
        .into_iter()
        .filter(|t| limited.contains(&t.key) && t.agents.iter().any(|a| a == agent))
        .map(|t| t.key)
        .collect();
    if crate::link_wallet::chosen(config, agent) {
        out.push(LINK_TOOL.into());
    }
    out
}

fn merged(mut a: Vec<String>, b: impl IntoIterator<Item = String>) -> Vec<String> {
    for x in b {
        if !a.contains(&x) {
            a.push(x);
        }
    }
    a
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Stored {
    /// the agents whose shared memory is off
    #[serde(default)]
    pub off: Vec<String>,
    #[serde(default)]
    pub outside: BTreeMap<String, Guarded>,
    /// the agents whose conversations go on in a new Hermes session (review B2): since when (an ISO time, as
    /// thread_segments' `added_at`); taken by [`fresh_sessions`]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fresh: BTreeMap<String, String>,
    /// When Google's data was first seen on this place (Google Calendar or a Google Drive connection;
    /// limited_use::google_on): from then on « Isoler » stays locked for a model off Google's allow list, even once
    /// Google is disconnected (facts drawn from it may remain in the Carnet and the shared memory). Never cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google_seen: Option<String>,
    /// the profiles whose `memory.user_profile_enabled: false` the bridge wrote (review R7: one the person wrote
    /// stays)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profile_off: Vec<String>,
    /// the agents on an outside model whose Outlook the person turned back on, knowingly: for which provider (choice
    /// B, Alex 24/11; [`outlook_allowed`])
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outlook_ok: BTreeMap<String, String>,
    /// Self-hosted only (`!config.cloud`): agents on an outside (or unknown) model the person took out of isolation,
    /// knowingly (Oui / Non in the apps), keyed by agent → provider id (the key's name is the « Outils privés » switch
    /// of 29/11 that « Isoler » replaced). Another outside provider or a return to Own/Europe clears it, so a new
    /// outside provider starts isolated.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub private_tools: BTreeMap<String, String>,
    /// The one-time migration to « Outils privés » (29/11) ran: its state is what [`migrate_isolation`] reads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private_tools_migrated: bool,
    /// What isolation turned off for an agent the person isolated while its model is not outside ([`SHARED`],
    /// [`NOTEBOOK`], [`HEALTH`], [`LINKS`], Health's categories): given back when they take it out (an outside model's
    /// own notes stay in `outside`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kept: BTreeMap<String, Guarded>,
    /// The one-time migration to the single « Isoler » switch (Alex 30/11) ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolation_migrated: bool,
    /// The agents « Isoler cet agent ? » is still to be asked of, once, after the update of 05/12 (they had « Santé » or
    /// a share before it: [`ask_after_update`]); an answer takes them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask_isolate: Vec<String>,
    /// [`ask_after_update`] ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ask_isolate_made: bool,
    /// The tools to give back to an agent that left isolation ([`Guarded::tools`]): tool_access::sync puts it back in
    /// those lists, then forgets them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tools_back: BTreeMap<String, Vec<String>>,
    /// The « limité » lists tool_access::sync took an isolated agent out of (whenever that happened, a model changed
    /// by SSH before the guard saw it included): given back with the rest when it leaves isolation.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub taken: BTreeMap<String, Vec<String>>,
}

/// tool_access::sync took isolated `agent` out of the « limité » list `key`: noted to give back ([`Stored::taken`]).
pub fn note_taken(config: &Config, agent: &str, key: &str) {
    if let Err(err) = update(config, |s| {
        let keys = s.taken.entry(agent.to_string()).or_default();
        if !keys.iter().any(|k| k == key) {
            keys.push(key.to_string());
        }
    }) {
        tracing::warn!(agent = %agent, error = %err, "a tool taken by isolation not noted");
    }
}

/// The tools to give back now (tool_access::sync): agent → keys, for the agents no longer isolated.
pub fn tools_back(config: &Config) -> BTreeMap<String, Vec<String>> {
    read(config)
        .tools_back
        .into_iter()
        .filter(|(agent, _)| config.agent(Some(agent)).is_some_and(|found| !isolated_now(config, found)))
        .collect()
}

/// tool_access::sync gave these agents their tools back: forgotten.
pub fn tools_given_back(config: &Config, agents: &[String]) {
    if let Err(err) = update(config, |s| s.tools_back.retain(|a, _| !agents.contains(a))) {
        tracing::warn!(error = %err, "tools given back not noted");
    }
}

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("agent_shared_memory.json")
}

/// Reads `agent_shared_memory.json`, distinguishing a missing file (`Ok(Stored::default())`) from I/O or JSON
/// corruption (`Err`) so writers and migrations never overwrite a corrupted file with defaults.
fn read_checked(config: &Config) -> std::io::Result<Stored> {
    match std::fs::read_to_string(path(config)) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Stored::default()),
        Err(err) => Err(err),
    }
}

pub fn read(config: &Config) -> Stored {
    read_checked(config).unwrap_or_default()
}

fn write(config: &Config, stored: &Stored) -> std::io::Result<()> {
    let file = path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = file.with_extension("tmp");
    let text = serde_json::to_string(stored).unwrap_or_else(|_| "{}".into());
    py::write_with_mode(&temporary.to_string_lossy(), text.as_bytes(), 0o600)?;
    std::fs::rename(&temporary, &file)
}

/// `stored` changed by `change` under the lock, written when it changed; what `change` returned.
/// Fails without writing when `agent_shared_memory.json` exists but cannot be read/parsed.
fn update<T>(config: &Config, change: impl FnOnce(&mut Stored) -> T) -> std::io::Result<T> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = read_checked(config)?;
    let mut stored = before.clone();
    let out = change(&mut stored);
    if stored != before {
        write(config, &stored)?;
    }
    Ok(out)
}

/// Whether the bridge runs `agent`'s profile itself: managed, no `host_home`, not a profile of a Hermes the person
/// brought. The outside model's protection applies to every such agent, those other people talk to included (review
/// C5: an agent shared with a relative still has its person's Carnet in their turns).
pub fn runs_profile(config: &Config, agent: &str) -> bool {
    let Ok(found) = crate::agents_admin::managed(config, agent) else { return false };
    found.host_home.as_deref().is_none_or(str::is_empty)
        && !crate::profile_files::hands_off(&crate::agents_admin::profile_folder(config, &found))
}

/// Whether `agent` has the setting (module doc): its profile is the bridge's and no one else talks to it.
pub fn has_setting(config: &Config, agent: &str) -> bool {
    runs_profile(config, agent) && !crate::vault::others_facing(config, agent)
}

/// Whether `agent` has « Isoler » (Alex 30/11): an agent of this place's person that no one else talks to as their
/// own, one set up by hand, unmanaged or from the person's own Hermes included, and one shared with a relative (Alex
/// 05/12: asked at the share, like any of the person's agents). The family's agent, a project agent and one another
/// household writes to are apart already (vault::others_facing).
pub fn can_isolate(config: &Config, agent: &str) -> bool {
    config.agent(Some(agent)).is_some()
        && !agent.contains(crate::households::SEPARATOR)
        && (!crate::vault::others_facing(config, agent) || shared_only(config, agent))
}

/// Whether `agent` may hold the person's yes out of isolation for an outside provider (`private_tools`): an agent with
/// « Isoler » that no one else talks to. One shared with a relative has « Isoler » since Alex 05/12 but never that
/// yes (review P1: a relative's turns would reach that provider too); it stays isolated on an outside model.
pub fn takes_outside_yes(config: &Config, agent: &str) -> bool {
    can_isolate(config, agent) && !crate::vault::others_facing(config, agent)
}

/// Whether the only reason people other than the person talk to `agent` is a share with a relative (not the family's
/// agent, a project agent, nor one another household's agents write to).
fn shared_only(config: &Config, agent: &str) -> bool {
    !crate::agent_shares::shared_with(config, agent).is_empty()
        && !crate::family_agent::is_family(config, agent)
        && !crate::project_agent::is_project(config, agent)
        && !is_household_receiver(config, agent)
}

/// Whether the outside model's protection looks after `agent`: the bridge runs its profile, or it has « Isoler ».
fn guarded(config: &Config, agent: &str) -> bool {
    runs_profile(config, agent) || can_isolate(config, agent)
}

/// Where `agent`'s model runs as the protection sees it: `Some((provider, label))` outside, a model it cannot tell
/// included (« in doubt, it protects »: review C1); None on our providers or the person's own.
pub fn outside_now(config: &Config, agent: &AgentConfig) -> Option<(String, String)> {
    match effective_place(config, agent) {
        crate::outside_model::Place::Outside { provider, label } => Some((provider, label)),
        crate::outside_model::Place::Unknown => {
            Some((crate::outside_model::UNKNOWN.into(), crate::outside_model::unknown_label(config)))
        }
        _ => None,
    }
}

/// Whether the person took `agent` out of isolation for this outside (or unknown) provider, on a self-hosted place
/// (`!config.cloud`). Never on the offer, nor for an agent other people talk to.
fn private_tools_on_for(config: &Config, agent: &AgentConfig, provider: &str, stored: &Stored) -> bool {
    !config.cloud
        && takes_outside_yes(config, &agent.name)
        && stored.private_tools.get(&agent.name).map(String::as_str) == Some(provider)
}

fn private_tools_on_in(config: &Config, agent: &AgentConfig, stored: &Stored) -> bool {
    let Some((provider, _)) = outside_now(config, agent) else {
        return false;
    };
    private_tools_on_for(config, agent, &provider, stored)
}

/// Whether `agent` is currently restricted by an outside (or unknown) model: on an outside/unknown model the person
/// never took it out of isolation for (or on the offer, or an agent other people talk to).
pub fn outside_restricted(config: &Config, agent: &AgentConfig) -> Option<(String, String)> {
    let outside = outside_now(config, agent)?;
    if private_tools_on_for(config, agent, &outside.0, &read(config)) {
        return None;
    }
    Some(outside)
}

/// Whether `agent` is isolated now (« Isoler », Alex 30/11): the person's switch (rules.rs `isolated`, every agent
/// when `agent-rules.json` can't be read), or an outside (or unknown) model the person never took it out of isolation
/// for ([`outside_restricted`]: a model changed by SSH a moment ago counts at once). Every gate of a private tool asks
/// it (mails, calendars, contacts, reminders, Drive, Notion, Finary, Link, Outlook, Obsidian, Health, the Carnet), and
/// tool_access.rs takes an isolated agent out of the tools' lists.
pub fn isolated_now(config: &Config, agent: &AgentConfig) -> bool {
    crate::rules::isolated(config, &agent.name) || outside_restricted(config, agent).is_some() || locked(config, agent)
}

/// What a 409 says: one of the agent's models may train on what it receives, so it never leaves isolation.
pub const MAY_TRAIN: &str = "may_train";

/// Whether `agent` never leaves isolation (Alex 30/11, Google's « Limited Use »): it has « Isoler », one of its
/// models is not on Google's allow list (limited_use::kept_for_good, read now: a model changed by SSH counts
/// at once), and Google's data is on the place (limited_use::google_on, Alex 09/12: without any Google connection
/// there is nothing to protect; once connected, it stays so). Its `PUT /v1/agent-rules/isolated {on: false}` is refused (409 [`MAY_TRAIN`]); taken out
/// before, the guard isolates it again (at the start, every 15 s, at each model change).
pub fn locked(config: &Config, agent: &AgentConfig) -> bool {
    can_isolate(config, &agent.name)
        && crate::limited_use::kept_for_good(config, &agent.name)
        && crate::limited_use::google_on(config)
}

/// What a refusal says when [`isolated_now`] keeps a private tool from `agent`.
pub fn isolated_refusal_message(config: &Config, agent: &str) -> String {
    let outside = config.agent(Some(agent)).and_then(|found| outside_now(config, found)).is_some();
    if config.cloud && outside {
        format!("{agent} runs on an outside model and cannot use private tools on this place")
    } else {
        format!("{agent} is isolated: take it out of « Isoler » on its page first")
    }
}

/// `409 isolated` for a private tool's route.
pub fn isolated_refusal_http(config: &Config, agent: &str) -> HttpError {
    HttpError::json(409, json!({"code": ISOLATED, "detail": isolated_refusal_message(config, agent)}))
}

/// Whether `agent` may be in the circle as far as this setting goes: it has the setting, the person did not turn it
/// off, and it is not on an outside model the guard has not seen yet (the seconds between a model changed elsewhere
/// and the next look: kept out already).
pub fn enabled(config: &Config, agent: &str) -> bool {
    match config.agent(Some(agent)) {
        Some(found) => has_setting(config, agent) && switched_on(config, found, &read(config)),
        None => false,
    }
}

/// [`enabled`] without the question of who has the setting (shared_memory::circle asks it its own way), the switches
/// read once (`stored`). A model it cannot tell keeps out an agent the guard has never seen, and leaves an agent it
/// has as it is (review C1).
pub fn switched_on(config: &Config, agent: &AgentConfig, stored: &Stored) -> bool {
    // « Isoler » (rules.rs) keeps it out too, whatever its switch says (1.2: one choice for both)
    if stored.off.contains(&agent.name) || crate::rules::isolated(config, &agent.name) {
        return false;
    }
    match effective_place(config, agent) {
        crate::outside_model::Place::Outside { .. } | crate::outside_model::Place::Unknown => {
            private_tools_on_in(config, agent, stored)
        }
        crate::outside_model::Place::Own | crate::outside_model::Place::Europe => true,
    }
}

/// Whether `agent` has the setting and it is off now ([`enabled`] false): no handover, no news, no `USER.md` in its
/// prompt.
pub fn turned_off(config: &Config, agent: &str) -> bool {
    has_setting(config, agent) && !enabled(config, agent)
}

/// Whether what the person's other agents hold stays away from `agent` (an agent whose profile the bridge runs): its
/// shared memory off, or a model outside or that it cannot tell (unless the person took it out of isolation for it). No handover into
/// its memory, no imported facts, no Carnet or Health offered on a card (tool_asks.rs).
pub fn protected(config: &Config, agent: &AgentConfig) -> bool {
    runs_profile(config, &agent.name) && (turned_off(config, &agent.name) || outside_restricted(config, agent).is_some())
}

/// Whether the Carnet and Health are kept off `agent`'s cards (tool_asks.rs: its own asks, « Aussi pour… », an answer
/// to a card waiting from before; review C3): it is isolated ([`isolated_now`]). They come back with « Isoler » only.
pub fn kept_from_cards(config: &Config, agent: &AgentConfig) -> bool {
    isolated_now(config, agent)
}

/// Whether `agent` may use the person's Outlook as far as isolation goes (outlook.rs `kept_on_the_place`): not
/// isolated ([`isolated_now`]). A legacy `outlook_ok` never opens it.
pub fn outlook_allowed(config: &Config, agent: &AgentConfig) -> bool {
    !isolated_now(config, agent)
}

/// The person took `agent` out of Outlook: clear any legacy `outlook_ok` note.
pub fn outlook_turned_off(config: &Config, agent: &str) {
    if let Err(err) = update(config, |s| {
        s.outlook_ok.remove(agent);
    }) {
        tracing::warn!(agent = %agent, error = %err, "outlook note not written");
    }
}

/// [`turned_off`] for a caller that has already left out the agents other people talk to (notebook/news.rs
/// `concerned`), the switches read once (`stored`).
pub fn off_for(config: &Config, agent: &AgentConfig, stored: &Stored) -> bool {
    runs_profile(config, &agent.name) && !switched_on(config, agent, stored)
}

/// The time thread_segments use (`added_at`).
fn iso_now() -> String {
    crate::store::iso(crate::store::utcnow())
}

/// Notes the first time Google's data is seen on this place ([`Stored::google_seen`]); once.
pub fn note_google_seen(config: &Config) {
    if read(config).google_seen.is_some() {
        return;
    }
    if let Err(err) = update(config, |s| {
        s.google_seen.get_or_insert_with(iso_now);
    }) {
        tracing::warn!(error = %err, "Google's data on the place not noted (next look)");
    }
}

/// `agent`'s conversations go on in a new session each from their next turn ([`fresh_sessions`]): what they were
/// given must not go with every new turn (limited_use.rs: Google's data, the model now one that may train). Once.
pub fn fresh_later(config: &Config, agent: &str) {
    if let Err(err) = update(config, |s| {
        s.fresh.entry(agent.to_string()).or_insert_with(iso_now);
    }) {
        tracing::warn!(error = %err, agent = %agent, "conversations not marked for a new session");
    }
}

/// The person's switch; whether it changed. Clears the bridge's note that it had turned it off. Off: its conversations
/// go on in a new session (review B2, [`fresh_sessions`]).
pub fn set(config: &Config, agent: &str, on: bool) -> std::io::Result<bool> {
    let changed = update(config, |s| {
        let was_on = !s.off.iter().any(|a| a == agent);
        s.off.retain(|a| a != agent);
        if !on {
            s.off.push(agent.to_string());
            if was_on {
                s.fresh.insert(agent.to_string(), iso_now());
            }
        }
        if let Some(g) = s.outside.get_mut(agent) {
            g.off.retain(|w| w != SHARED); // the person decided
        }
        was_on != on
    })?;
    if changed {
        tracing::info!(target: "bipbridge::agents", "shared memory {} → {} · agent {agent}",
            if on { "off" } else { "on" }, if on { "on" } else { "off" });
    }
    Ok(changed)
}

/// Review 2, C8: an agent « à l'écart » (rules.rs `aside`: the outside-model protection puts it there, the person may
/// too) is out of the discussions between agents as well, until the person turns its links back on: no turn there
/// (rooms.rs `candidates`), its hidden room conversation made anew ([`crate::rooms::drop_sessions`]), no room note
/// joined to its own conversation and no `room_history` (rooms_memory.rs), no room mate's folder.
pub fn out_of_rooms(config: &Config, agent: &str) -> bool {
    // isolated by the person, or by an outside model the guard has not seen yet (review R4: at once)
    config.agent(Some(agent)).is_some_and(|found| crate::rules::isolated(config, agent) || outside_restricted(config, found).is_some())
}

/// Hermes' tool that reads the agent's earlier conversations.
pub const SESSION_SEARCH: &str = "session_search";

/// Review 2, B2-b: whether `agent`'s turns close Hermes' [`SESSION_SEARCH`] ([`protected`]: its shared memory off, a
/// model outside or that the bridge cannot tell). The tool reads the agent's earlier conversations word for word (the
/// « Nouvelles du Carnet » joined to the person's words, its answers that said what the others know): a conversation
/// that « starts afresh » would otherwise read them back. Closed per turn (hermes.rs `start_run_body`, a Live call's
/// turns, patch 0024 `closed_tools`), as during a relative's turn; open again once the shared memory is back on.
/// Review 3: read from the disk as each turn starts, never from a list kept in memory (empty after a restart, until a
/// guard had run).
pub fn search_closed(config: &Config, agent: &AgentConfig) -> bool {
    protected(config, agent)
}

/// The person changed one of `agent`'s switches the protection had turned off ([`NOTEBOOK`], [`HEALTH`], [`LINKS`]):
/// the bridge's note goes, so a return to a model that is not outside leaves it as they set it. Never called for the
/// bridge's own writes (templates.rs `import`, review C4).
pub fn person_set(config: &Config, agent: &str, what: &str) {
    let done = update(config, |s| {
        if let Some(g) = s.outside.get_mut(agent) {
            g.off.retain(|w| w != what);
        }
    });
    if let Err(err) = done {
        tracing::warn!(agent = %agent, error = %err, "shared memory note not updated");
    }
}

/// The person changed `agent`'s Carnet switch themselves (agents_admin.rs `write_settings`).
pub fn person_set_notebook(config: &Config, agent: &str) {
    person_set(config, agent, NOTEBOOK);
}

/// What [`guard`] changed of the shared memory and the Carnet.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Changed {
    pub shared: bool,
    pub notebook: bool,
}

impl Changed {
    pub fn any(&self) -> bool {
        self.shared || self.notebook
    }
}

/// Everything [`guard_full_at`] changed: also Health and the links (`links`: whether each agent wrote to another
/// before, rules_live::agents_changed gives the tools again from it).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Guard {
    pub changed: Changed,
    pub health: bool,
    pub links: Option<Vec<(String, bool)>>,
    /// it is chosen in Outlook, which it loses or gets back with the model (outlook.rs `kept_on_the_place`): its
    /// tools are given again
    pub outlook: bool,
    /// it is chosen in Link Agent Wallet, which it loses when restricted (link_wallet.rs `offered`): its tools are
    /// registered again (F2)
    pub link: bool,
}

impl Guard {
    pub fn any(&self) -> bool {
        self.changed.any() || self.health || self.links.is_some() || self.outlook || self.link
    }

    /// Its tools change (its Carnet, Health, Outlook, or Link): given again.
    pub fn tools(&self) -> bool {
        self.changed.notebook || self.health || self.outlook || self.link
    }
}

/// The defaults of an outside model for `agent`, once per provider (module doc); a model that is no longer outside
/// gets back what the bridge had turned off and the person never touched. What changed.
pub fn guard(config: &Config, agent: &AgentConfig) -> Changed {
    guard_full(config, agent).changed
}

pub fn guard_full(config: &Config, agent: &AgentConfig) -> Guard {
    guard_full_at(config, agent, py::time_time())
}

pub fn guard_at(config: &Config, agent: &AgentConfig, now: f64) -> Changed {
    guard_full_at(config, agent, now).changed
}

/// The defaults for where `agent`'s model runs now (outside_model::place), and what changed.
pub fn guard_full_at(config: &Config, agent: &AgentConfig, now: f64) -> Guard {
    guard_place(config, agent, effective_place(config, agent), now)
}

/// [`guard_full_at`] for a provider the agent is about to use (review R2: the protection is in place before the model
/// is written). Nothing for a provider that is not outside: the return is seen once the model is written.
pub fn guard_before(config: &Config, agent: &AgentConfig, provider: &str, label: &str) -> Guard {
    let place = crate::outside_model::Place::Outside { provider: provider.into(), label: label.into() };
    guard_place(config, agent, place, py::time_time())
}

fn is_household_receiver(config: &Config, agent: &str) -> bool {
    if !crate::rules::RECEIVERS_FACE_OTHERS {
        return false;
    }
    let rules = crate::rules::load(config);
    if rules.closed {
        return false;
    }
    let world = crate::rules::World::of(config, false);
    crate::rules::household_receivers(&world, &rules).contains(agent)
}

/// Actively strips a stale `private_tools` entry and re-engages outside-model protections when an agent may no longer
/// hold that yes (`!takes_outside_yes`: shared with a relative, opened to a household, family/project).
fn enforce_ineligible_place(
    config: &Config,
    agent: &AgentConfig,
    place: crate::outside_model::Place,
    now: f64,
) -> Guard {
    use crate::outside_model::Place;
    let name = agent.name.as_str();
    let stored = read(config);
    if !guarded(config, name) {
        if stored.private_tools.contains_key(name) || stored.outlook_ok.contains_key(name) {
            let _ = update(config, |s| {
                s.private_tools.remove(name);
                s.outlook_ok.remove(name);
            });
        }
        return Guard::default();
    }
    let Some((provider, label)) = (match place {
        Place::Outside { provider, label } => Some((provider, label)),
        Place::Unknown => Some((crate::outside_model::UNKNOWN.to_string(), crate::outside_model::unknown_label(config))),
        Place::Own | Place::Europe => None,
    }) else {
        if stored.private_tools.contains_key(name) || stored.outlook_ok.contains_key(name) {
            let _ = update(config, |s| {
                s.private_tools.remove(name);
                s.outlook_ok.remove(name);
            });
        }
        return Guard::default();
    };
    let mut out = Guard::default();
    let result: anyhow::Result<()> = (|| {
        let before = stored.outside.get(name).cloned();
        let before_categories = before.as_ref().map(|g| g.health.clone()).unwrap_or_default();
        let mut off: Vec<String> = before.as_ref().map(|g| g.off.clone()).unwrap_or_default();
        let mut note = |what: &str| {
            if !off.iter().any(|w| w == what) {
                off.push(what.into());
            }
        };
        let was_private_on = stored.private_tools.contains_key(name);
        let shared_was_on = !stored.off.iter().any(|a| a == name);
        if shared_was_on {
            note(SHARED);
        }
        if crate::notebook::enabled(config, name) && crate::notebook::set_enabled(config, name, false)? {
            out.changed.notebook = true;
            note(NOTEBOOK);
        }
        let mut categories: Vec<String> = before_categories;
        if let Some(read_cats) = crate::health::set_off_keeping_days(config, name)? {
            categories = read_cats.iter().map(|c| c.to_string()).collect();
            out.health = true;
            note(HEALTH);
        }
        // A household receiver is already excluded from `rules::in_circle`; adding it to `rules.isolated` would break
        // `rules::opens_to`. Keep `LINKS` noted so it gets isolated if it later leaves `household_receivers`.
        let receiver = is_household_receiver(config, name);
        if receiver {
            note(LINKS);
            crate::rooms::drop_sessions(config, name);
        } else {
            let rules_now = crate::rules::load(config);
            if !rules_now.closed && !rules_now.is_isolated(name) {
                let before_links = crate::rules_live::offered_now(config);
                crate::rules::change(config, |r| {
                    r.isolated.retain(|a| a != name);
                    r.isolated.push(name.to_string());
                    for h in r.households.values_mut() {
                        h.changed = now;
                    }
                })?;
                out.links = Some(before_links);
                note(LINKS);
                crate::rooms::drop_sessions(config, name);
            }
        }
        update(config, |s| {
            if shared_was_on {
                s.off.retain(|a| a != name);
                s.off.push(name.to_string());
            }
            s.fresh.insert(name.to_string(), iso_now());
            s.private_tools.remove(name);
            s.outlook_ok.remove(name);
            let at = s.outside.get(name).filter(|g| g.provider == provider).map(|g| g.at).unwrap_or(now);
            s.outside.insert(
                name.to_string(),
                Guarded { provider: provider.clone(), label, at, off, health: categories, tools: Vec::new() },
            );
        })?;
        out.changed.shared = shared_was_on || was_private_on;
        out.outlook = crate::outlook::chosen(config, name);
        out.link = crate::link_wallet::chosen(config, name);
        tracing::info!(
            target: "bipbridge::agents",
            agent = %name,
            provider = %provider,
            "outside model: agent no longer has « Isoler », protections re-engaged"
        );
        Ok(())
    })();
    if let Err(err) = result {
        tracing::warn!(agent = %name, error = %format!("{err:#}"), "outside model ineligible enforcement failed");
    }
    out
}

/// Re-isolates an outside-restricted managed agent that is no longer a `household_receiver` yet is missing from
/// `rules.isolated` (R1: e.g. after `DELETE /v1/family/{household}`, share removal, or household rule change).
/// Returns the `offered_now` snapshot before the change when isolation was re-applied.
fn reisolate_outside(config: &Config, name: &str, now: f64) -> Option<Vec<(String, bool)>> {
    if is_household_receiver(config, name) {
        return None;
    }
    let rules_now = crate::rules::load(config);
    if rules_now.closed || rules_now.is_isolated(name) {
        return None;
    }
    let before_links = crate::rules_live::offered_now(config);
    let target = name.to_string();
    crate::rules::change(config, |r| {
        r.isolated.retain(|a| a != &target);
        r.isolated.push(target);
        for h in r.households.values_mut() {
            h.changed = now;
        }
    })
    .ok()?;
    crate::rooms::drop_sessions(config, name);
    let _ = update(config, |s| {
        if let Some(g) = s.outside.get_mut(name) {
            if !g.off.iter().any(|w| w == LINKS) {
                g.off.push(LINKS.into());
            }
        }
    });
    Some(before_links)
}

/// Immediately strips `private_tools` and re-engages outside-model protections when `agent` became ineligible
/// (e.g. just shared with a relative or opened to another household).
pub async fn enforce_ineligible(state: &AppState, agent: &AgentConfig) {
    let config = state.config();
    if takes_outside_yes(&config, &agent.name) {
        return;
    }
    let stored = read(&config);
    let escaped_isolation = guarded(&config, &agent.name)
        && outside_restricted(&config, agent).is_some()
        && !is_household_receiver(&config, &agent.name)
        && {
            let r = crate::rules::load(&config);
            !r.closed && !r.is_isolated(&agent.name)
        };
    let needs_tighten = stored.private_tools.contains_key(&agent.name)
        || stored.outlook_ok.contains_key(&agent.name)
        || escaped_isolation
        || (guarded(&config, &agent.name)
            && outside_restricted(&config, agent).is_some()
            && (crate::notebook::enabled(&config, &agent.name) || crate::health::enabled(&config, &agent.name)));
    if !needs_tighten {
        return;
    }
    let place = effective_place(&config, agent);
    let guard = enforce_ineligible_place(&config, agent, place, py::time_time());
    if guard.any() {
        follow(config, &agent.name, true, guard.links).await;
        fresh_sessions(state).await;
    }
}

/// Checks every agent after a rules or share change (household exposure added or removed):
/// - agents that became `others_facing` lose `private_tools` and re-engage outside-model protections at once;
/// - outside-restricted agents that stopped being household receivers regain `rules.isolated`.
pub async fn enforce_ineligible_all(state: &AppState) {
    let config = state.config();
    let agents: Vec<AgentConfig> = config.agents.values().cloned().collect();
    for agent in &agents {
        if !takes_outside_yes(&config, &agent.name) {
            enforce_ineligible(state, agent).await;
        } else if outside_restricted(&config, agent).is_some() {
            let _ = reisolate_outside(&config, &agent.name, py::time_time());
        }
    }
}

fn guard_place(config: &Config, agent: &AgentConfig, place: crate::outside_model::Place, now: f64) -> Guard {
    use crate::outside_model::Place;
    let name = agent.name.as_str();
    let stored = read(config);
    // An agent that may no longer hold that yes (`others_facing`) while `private_tools` was stored must lose it
    // immediately instead of hitting the same-provider fast path.
    if !takes_outside_yes(config, name) && stored.private_tools.contains_key(name) {
        if matches!(place, Place::Outside { .. } | Place::Unknown) {
            return enforce_ineligible_place(config, agent, place, now);
        }
        let _ = update(config, |s| {
            s.private_tools.remove(name);
            s.outlook_ok.remove(name);
        });
    }
    // A model that may train never leaves isolation (Alex 30/11, [`locked`]): taken out before (or on a model of ours
    // then switched by SSH), it is isolated again now, as the person's « Isoler » would
    if locked(config, agent)
        && (stored.private_tools.contains_key(name)
            || (!crate::rules::isolated(config, name) && outside_restricted(config, agent).is_none()))
    {
        match isolation_noted(config, agent, true, now, false) {
            Ok(out) => {
                tracing::info!(agent = name, "« Isoler »: back on, its model may train on what it receives");
                return out;
            }
            Err(err) => tracing::warn!(agent = name, error = %err, "« Isoler » not applied again (next look)"),
        }
    }
    let record = stored.outside.get(name).cloned();
    // Defense in depth (R1): never take the same-provider fast path when an outside-restricted managed agent is no
    // longer a household_receiver yet still escaped `rules.isolated` (e.g. after household unlink or share removal).
    let same_outside = matches!(
        (&place, &record),
        (Place::Outside { provider, .. }, Some(g)) if g.provider == *provider
    ) || matches!((&place, &record), (Place::Unknown, Some(_)));
    if same_outside {
        if guarded(config, name) && outside_restricted(config, agent).is_some() {
            if let Some(before_links) = reisolate_outside(config, name, now) {
                return Guard { links: Some(before_links), ..Guard::default() };
            }
        }
        return Guard::default();
    }
    // nothing moved since the last look (the usual case, every 15 s): nothing more to ask
    let target = match (&place, &record) {
        (Place::Own | Place::Europe, None) => return Guard::default(),
        (Place::Outside { provider, label }, _) => Some((provider.clone(), label.clone())),
        (Place::Unknown, None) => Some((crate::outside_model::UNKNOWN.to_string(), crate::outside_model::unknown_label(config))),
        (Place::Own | Place::Europe, Some(_)) => None,
        _ => unreachable!(),
    };
    // an agent set up by hand, unmanaged or from the person's own Hermes is isolated by default too (Alex 30/11: no
    // more R0 exception); one other people talk to is apart already
    if !guarded(config, name) {
        return Guard::default();
    }
    let mut out = Guard::default();
    let result: anyhow::Result<()> = (|| {
        match (target, record) {
            (Some((provider, label)), before) => {
                // what was turned off for an earlier provider stays noted (a return gives it back)
                let before_categories = before.as_ref().map(|g| g.health.clone()).unwrap_or_default();
                let before_tools = before.as_ref().map(|g| g.tools.clone()).unwrap_or_default();
                let mut off: Vec<String> = before.map(|g| g.off).unwrap_or_default();
                let mut note = |what: &str| {
                    if !off.iter().any(|w| w == what) {
                        off.push(what.into());
                    }
                };
                let shared_on = has_setting(config, name) && !stored.off.iter().any(|a| a == name);
                if shared_on {
                    note(SHARED);
                }
                // what was given to it alone, taken by the tools' sync now that it is isolated: noted to give back
                let tools = merged(
                    before_tools.clone(),
                    own_tools(config, name).into_iter().chain(stored.tools_back.get(name).cloned().unwrap_or_default()),
                );
                if crate::notebook::enabled(config, name) && crate::notebook::set_enabled(config, name, false)? {
                    out.changed.notebook = true;
                    note(NOTEBOOK);
                }
                // the days kept stay, its categories are noted to give back as they were (review 2, C9)
                let mut categories: Vec<String> = before_categories;
                if let Some(read) = crate::health::set_off_keeping_days(config, name)? {
                    categories = read.iter().map(|c| c.to_string()).collect();
                    out.health = true;
                    note(HEALTH);
                }
                if is_household_receiver(config, name) {
                    note(LINKS);
                    crate::rooms::drop_sessions(config, name);
                } else if !crate::rules::load(config).is_isolated(name) {
                    let before_links = crate::rules_live::offered_now(config);
                    crate::rules::change(config, |r| {
                        r.isolated.retain(|a| a != name);
                        r.isolated.push(name.to_string());
                        for h in r.households.values_mut() {
                            h.changed = now; // what the linked households are told changes (rules.rs `Wire`)
                        }
                    })?;
                    out.links = Some(before_links);
                    note(LINKS);
                    crate::rooms::drop_sessions(config, name); // its room conversations made anew (review 2, C8)
                }
                update(config, |s| {
                    if shared_on {
                        s.off.retain(|a| a != name);
                        s.off.push(name.to_string());
                    }
                    // its conversations go on in a new session, without what was said there (review B2)
                    s.fresh.insert(name.to_string(), iso_now());
                    // out of isolation for another provider: isolated again on this new one
                    s.outlook_ok.retain(|a, p| a != name || *p == provider);
                    s.private_tools.retain(|a, p| a != name || *p == provider);
                    s.tools_back.remove(name);
                    s.outside.insert(name.to_string(), Guarded { provider: provider.clone(), label, at: now, off, health: categories, tools });
                })?;
                out.changed.shared = shared_on;
                out.outlook = crate::outlook::chosen(config, name);
                out.link = crate::link_wallet::chosen(config, name);
                tracing::info!(target: "bipbridge::agents", agent = %name, provider = %provider,
                    "outside model: isolated by default (private tools, shared memory, Carnet, Health, links)");
            }
            (None, Some(g)) => {
                // back on our providers or the person's own model (read as such: never « in doubt »)
                let had = |what: &str| g.off.iter().any(|w| w == what);
                if had(NOTEBOOK) && crate::notebook::set_enabled(config, name, true)? {
                    out.changed.notebook = true;
                }
                if had(HEALTH) && crate::health::set_enabled_with_categories(config, name, &g.health)? {
                    out.health = true; // restored with its saved categories before prune_days (review 2 C9, R4)
                }
                if had(LINKS) && crate::rules::load(config).is_isolated(name) {
                    let before_links = crate::rules_live::offered_now(config);
                    crate::rules::change(config, |r| {
                        r.isolated.retain(|a| a != name);
                        for h in r.households.values_mut() {
                            h.changed = now;
                        }
                    })?;
                    out.links = Some(before_links);
                }
                update(config, |s| {
                    if had(SHARED) && s.off.iter().any(|a| a == name) {
                        s.off.retain(|a| a != name);
                        out.changed.shared = true;
                    }
                    s.outside.remove(name);
                    let given = merged(g.tools.clone(), s.taken.remove(name).unwrap_or_default());
                    if !given.is_empty() {
                        let back = merged(s.tools_back.remove(name).unwrap_or_default(), given);
                        s.tools_back.insert(name.to_string(), back);
                    }
                    s.outlook_ok.remove(name); // a next outside model asks again (choice B)
                    s.private_tools.remove(name); // a next outside model starts isolated
                })?;
                out.outlook = crate::outlook::chosen(config, name); // back, as the person had it
                out.link = crate::link_wallet::chosen(config, name);
                tracing::info!(target: "bipbridge::agents", agent = %name, "no longer on an outside model");
            }
            (None, None) => {}
        }
        Ok(())
    })();
    if let Err(err) = result {
        tracing::warn!(agent = %name, error = %format!("{err:#}"), "outside model defaults not applied");
    }
    out
}

/// `isolation` in the agent's settings (agents_admin.rs `read_settings`; « Isoler », the one switch of Alex 30/11):
/// `on` whether it is isolated now ([`isolated_now`]: by the person, or by default for an outside model), `outside`
/// where its model runs when that is outside or unknown (`since`: when the protection applied; the apps say it once,
/// and ask Oui / Non before taking it out of isolation). None for an agent other people talk to (apart already).
pub fn view(config: &Config, agent: &AgentConfig) -> Option<Value> {
    if !can_isolate(config, &agent.name) {
        return None;
    }
    let stored = read(config);
    let outside = outside_now(config, agent).map(|(provider, label)| {
        let since = stored.outside.get(&agent.name).filter(|g| g.provider == provider).map(|g| g.at);
        json!({"provider": provider, "label": label, "since": since})
    });
    let on = isolated_now(config, agent);
    let is_locked = locked(config, agent);
    let mut view = json!({"on": on, "outside": outside, "locked": is_locked});
    // why it can't be turned off (Alex 09/12), ready to show under the switch
    if is_locked {
        view["locked_line"] = json!(crate::limited_use::locked_line(config));
    }
    // « Isoler cet agent ? » still to ask, once (`ask_after_update`)
    if !on && stored.ask_isolate.contains(&agent.name) {
        view["ask"] = json!(true);
    }
    Some(view)
}

/// Turns `what` off for `agent` and notes it in `off` when it was on (an isolation's own write).
fn isolate_parts(
    config: &Config,
    agent: &AgentConfig,
    stored: &Stored,
    off: &mut Vec<String>,
    categories: &mut Vec<String>,
    out: &mut Guard,
    now: f64,
) -> anyhow::Result<bool> {
    let name = agent.name.as_str();
    let mut note = |what: &str| {
        if !off.iter().any(|w| w == what) {
            off.push(what.into());
        }
    };
    let shared_on = has_setting(config, name) && !stored.off.iter().any(|a| a == name);
    if shared_on {
        note(SHARED);
    }
    if crate::notebook::enabled(config, name) && crate::notebook::set_enabled(config, name, false)? {
        out.changed.notebook = true;
        note(NOTEBOOK);
    }
    // never its « Santé » on a model of ours or the person's (Alex 05/12: one isolates a health agent so that what it
    // knows of their health stays with it); on an outside (or unknown) model the protection takes it, as `guard_place`
    if outside_now(config, agent).is_some() {
        if let Some(read_cats) = crate::health::set_off_keeping_days(config, name)? {
            *categories = read_cats.iter().map(|c| c.to_string()).collect();
            out.health = true;
            note(HEALTH);
        }
    }
    if is_household_receiver(config, name) {
        note(LINKS);
        crate::rooms::drop_sessions(config, name);
    } else if !crate::rules::load(config).is_isolated(name) {
        let before_links = crate::rules_live::offered_now(config);
        crate::rules::change(config, |r| {
            r.isolated.retain(|a| a != name);
            r.isolated.push(name.to_string());
            for h in r.households.values_mut() {
                h.changed = now;
            }
        })?;
        out.links = Some(before_links);
        note(LINKS);
        crate::rooms::drop_sessions(config, name);
    }
    Ok(shared_on)
}

/// « Isoler » for `agent` (Alex 30/11), the person's switch or a migration's write:
/// - `isolated`: its private tools close (every gate asks [`isolated_now`]; tool_access::sync takes it out of the
///   tools' lists), its shared memory and Carnet go off (its « Santé » only on an outside model, Alex 05/12), it
///   leaves the other agents (rules.rs `isolated`), and
///   its conversations go on in new sessions; what was turned off is noted (in `outside` on an outside model, else in
///   `kept`) to give back;
/// - not `isolated`: what isolation had turned off comes back, it joins the other agents and the shared memory again,
///   and on an outside (or unknown) model the person's yes is kept for that provider (self-hosted only: refused on the
///   offer).
///
/// Errors: an agent other people talk to, an outside model on the offer, an unreadable `agent-rules.json` or
/// `agent_shared_memory.json` (nothing changed then).
pub fn apply_isolation(config: &Config, agent: &AgentConfig, isolated: bool, now: f64) -> anyhow::Result<Guard> {
    isolation_noted(config, agent, isolated, now, true)
}

/// [`apply_isolation`]; `by_person`: the person's own « Isoler » (the route, a migrated « à l'écart »), noted in `kept`
/// whatever the model, so that only their own « Ne plus isoler » undoes it, never a return to a model that is not
/// outside (review R3); else an outside model's default (the migration), noted in its `outside` record as the guard
/// does.
fn isolation_noted(config: &Config, agent: &AgentConfig, isolated: bool, now: f64, by_person: bool) -> anyhow::Result<Guard> {
    let name = agent.name.as_str();
    if !can_isolate(config, name) {
        anyhow::bail!("{name} is an agent other people talk to: it is apart already");
    }
    let outside = outside_now(config, agent);
    if !isolated && outside.is_some() && (config.cloud || !takes_outside_yes(config, name)) {
        anyhow::bail!("{name} runs on an outside model: it stays isolated on this place");
    }
    if !isolated && locked(config, agent) {
        anyhow::bail!("{name} uses a model that may train on what it receives: it stays isolated");
    }
    let stored = read_checked(config)?;
    if crate::rules::load(config).closed {
        anyhow::bail!("agent-rules.json can't be read: fix or remove it first");
    }
    let mut out = Guard::default();
    // the notes of this isolation: an outside model's record (its provider), else the person's own (`kept`)
    let record = outside.as_ref().and_then(|(provider, _)| stored.outside.get(name).filter(|g| g.provider == *provider));
    if isolated {
        let kept = stored.kept.get(name);
        let mut off: Vec<String> = merged(
            record.map(|g| g.off.clone()).unwrap_or_default(),
            kept.map(|g| g.off.clone()).unwrap_or_default(),
        );
        let mut categories: Vec<String> = record
            .map(|g| g.health.clone())
            .filter(|c| !c.is_empty())
            .or_else(|| kept.map(|g| g.health.clone()))
            .unwrap_or_default();
        // what was given to it alone (« limité » lists, Link), taken by the tools' sync once it is isolated: noted to
        // give back when it leaves isolation (Alex 30/11)
        let tools = merged(
            merged(record.map(|g| g.tools.clone()).unwrap_or_default(), kept.map(|g| g.tools.clone()).unwrap_or_default()),
            own_tools(config, name).into_iter().chain(stored.tools_back.get(name).cloned().unwrap_or_default()),
        );
        let shared_on = isolate_parts(config, agent, &stored, &mut off, &mut categories, &mut out, now)?;
        let consent = stored.private_tools.contains_key(name);
        let fresh = shared_on || out.changed.notebook || out.health || out.links.is_some() || consent;
        update(config, |s| {
            if shared_on {
                s.off.retain(|a| a != name);
                s.off.push(name.to_string());
            }
            if fresh {
                s.fresh.insert(name.to_string(), iso_now());
            }
            s.private_tools.remove(name);
            s.outlook_ok.remove(name);
            s.tools_back.remove(name);
            match &outside {
                Some((provider, label)) if !by_person => {
                    let at = s.outside.get(name).filter(|g| g.provider == *provider).map(|g| g.at).unwrap_or(now);
                    s.outside.insert(
                        name.to_string(),
                        Guarded { provider: provider.clone(), label: label.clone(), at, off, health: categories, tools },
                    );
                }
                _ => {
                    // the person's: in `kept` only (an outside record keeps no note a return to the person's own
                    // model would give back)
                    if let Some((provider, label)) = &outside {
                        let at = s.outside.get(name).filter(|g| g.provider == *provider).map(|g| g.at).unwrap_or(now);
                        s.outside.insert(
                            name.to_string(),
                            Guarded { provider: provider.clone(), label: label.clone(), at, ..Guarded::default() },
                        );
                    }
                    s.kept.insert(name.to_string(), Guarded { off, health: categories, at: now, tools, ..Guarded::default() });
                }
            }
        })?;
        out.changed.shared = shared_on || consent;
        tracing::info!(target: "bipbridge::agents", agent = %name, "« Isoler »: isolated");
    } else {
        let mut off: Vec<String> = record.map(|g| g.off.clone()).unwrap_or_default();
        let mut categories: Vec<String> = record.map(|g| g.health.clone()).unwrap_or_default();
        let mut tools: Vec<String> = merged(
            record.map(|g| g.tools.clone()).unwrap_or_default(),
            stored.taken.get(name).cloned().unwrap_or_default(),
        );
        if let Some(k) = stored.kept.get(name) {
            off.extend(k.off.iter().cloned());
            tools = merged(tools, k.tools.iter().cloned());
            if categories.is_empty() {
                categories = k.health.clone();
            }
        }
        let had = |what: &str| off.iter().any(|w| w == what);
        let mut isolated_removed = false;
        let mut notebook_enabled_now = false;
        let mut health_enabled_now = false;
        let res: anyhow::Result<()> = (|| {
            if crate::rules::load(config).is_isolated(name) {
                let before_links = crate::rules_live::offered_now(config);
                crate::rules::change(config, |r| {
                    r.isolated.retain(|a| a != name);
                    for h in r.households.values_mut() {
                        h.changed = now;
                    }
                })?;
                isolated_removed = true;
                out.links = Some(before_links);
            }
            if had(NOTEBOOK) && !crate::notebook::enabled(config, name) && crate::notebook::set_enabled(config, name, true)? {
                notebook_enabled_now = true;
                out.changed.notebook = true;
            }
            if had(HEALTH) && crate::health::set_enabled_with_categories(config, name, &categories)? {
                health_enabled_now = true;
                out.health = true;
            }
            update(config, |s| {
                let was_off = s.off.iter().any(|a| a == name);
                s.off.retain(|a| a != name);
                out.changed.shared = was_off;
                s.outlook_ok.remove(name);
                s.kept.remove(name);
                s.taken.remove(name);
                // the tools given to it alone come back at the tools' next sync (follow, right after)
                if !tools.is_empty() {
                    let back = merged(s.tools_back.remove(name).unwrap_or_default(), tools.iter().cloned());
                    s.tools_back.insert(name.to_string(), back);
                }
                if let Some((provider, label)) = &outside {
                    s.private_tools.insert(name.to_string(), provider.clone());
                    let at = s.outside.get(name).filter(|g| g.provider == *provider).map(|g| g.at).unwrap_or(now);
                    s.outside.insert(
                        name.to_string(),
                        Guarded { provider: provider.clone(), label: label.clone(), at, ..Guarded::default() },
                    );
                }
            })?;
            Ok(())
        })();
        if let Err(err) = res {
            // nothing left open on disk by a take-out that failed half-way
            if health_enabled_now {
                let _ = crate::health::set_off_keeping_days(config, name);
            }
            if notebook_enabled_now {
                let _ = crate::notebook::set_enabled(config, name, false);
            }
            if isolated_removed {
                let _ = crate::rules::change(config, |r| {
                    if !r.isolated.iter().any(|a| a == name) {
                        r.isolated.push(name.to_string());
                    }
                });
            }
            return Err(err);
        }
        tracing::info!(target: "bipbridge::agents", agent = %name, outside = outside.is_some(), "« Isoler »: taken out");
    }
    out.outlook = crate::outlook::chosen(config, name);
    out.link = crate::link_wallet::chosen(config, name);
    Ok(out)
}

/// Whether everything an outside model's protection turns off had been turned back on for `agent`'s provider, the way
/// 1.1 let the person do it switch by switch (read once, by [`migrate_isolation`], on a place that never ran the
/// « Outils privés » migration of 29/11).
fn all_back_on_1_1(config: &Config, stored: &Stored, rules: &crate::rules::Rules, name: &str, provider: &str, outlook_chosen: bool) -> bool {
    stored.outside.get(name).is_some_and(|g| {
        g.provider == provider
            && !stored.off.iter().any(|a| a == name)
            && !rules.is_isolated(name)
            && crate::notebook::enabled(config, name)
            && !g.off.iter().any(|w| matches!(w.as_str(), SHARED | NOTEBOOK | HEALTH | LINKS))
            && (!outlook_chosen || stored.outlook_ok.get(name).map(String::as_str) == Some(provider))
    })
}

/// One-time migration at start to the single « Isoler » switch (Alex 30/11), from the state as it is:
/// - an agent that had everything (not isolated, and on an outside model the person's yes for its provider:
///   « Outils privés » on, or everything turned back on in 1.1) stays out of isolation;
/// - any other agent with « Isoler » on an outside or unknown model (« Outils privés » off, an agent set up by hand
///   the R0 exception let through included), or isolated, becomes isolated in the new sense: no private tools, no
///   shared memory, Carnet or Health, no links ([`apply_isolation`]).
///
/// Fails closed: an unreadable `agent_shared_memory.json`, `agent-rules.json` or (Outlook on) connections store
/// defers it to the next start, nothing written. The names of the agents changed (their tools, memory and sessions
/// follow in the background: [`follow_migrated`]).
pub fn migrate_isolation(config: &Config) -> Vec<String> {
    let stored = match read_checked(config) {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(error = %err, "isolation migration deferred: agent_shared_memory.json unreadable");
            return Vec::new();
        }
    };
    if stored.isolation_migrated {
        return Vec::new();
    }
    let rules = crate::rules::load(config);
    if rules.closed {
        tracing::warn!("isolation migration deferred: agent-rules.json unreadable");
        return Vec::new();
    }
    let outlook_accounts = if config.outlook.enabled {
        match crate::outlook::all_checked(config) {
            Ok(accounts) => accounts,
            Err(err) => {
                tracing::warn!(error = %err, "isolation migration deferred: connections store unreadable");
                return Vec::new();
            }
        }
    } else {
        Vec::new()
    };
    let now = py::time_time();
    let mut to_follow = Vec::new();
    let mut all_ok = true;
    // Review R2: the version 2 rules made from 1.1's (rules.rs `migrate_v1`) isolated, besides « à l'écart » (the
    // person's choice), every agent with no pair and every agent whose shared memory was off: « no links » then, never
    // « no private tool ». Those come out of `isolated` here, keeping their Health, Carnet and tools; the shared memory
    // the migration turned off comes back for an agent that had it on.
    let notes = migration_notes(&rules);
    let noted = |name: &str, what: &str| noted_in(&notes, name, what);
    let aside = |name: &str| noted(name, "« à l'écart » before");
    let links_only: Vec<(String, bool)> = config
        .agents
        .values()
        .map(|a| a.name.clone())
        .filter(|name| can_isolate(config, name) && rules.is_isolated(name) && !aside(name))
        .filter_map(|name| {
            let memory_off = noted(&name, "its shared memory was off");
            // one shared with a relative had « Isoler » only since 05/12: out only when 1.1 linked it (review of
            // health-isolated-default, point 1: no link then, none now, while a relative talks to it)
            let no_link = !shared_only(config, &name) && noted(&name, "no link with another");
            (memory_off || no_link).then_some((name, memory_off))
        })
        .collect();
    if !links_only.is_empty() {
        let names: Vec<String> = links_only.iter().map(|(n, _)| n.clone()).collect();
        if let Err(err) = crate::rules::change(config, |r| r.isolated.retain(|a| !names.contains(a))) {
            tracing::warn!(error = %format!("{err:#}"), "isolation migration deferred: agent-rules.json not written");
            return Vec::new();
        }
        let back_on: Vec<String> = links_only.iter().filter(|(_, off)| !off).map(|(n, _)| n.clone()).collect();
        if let Err(err) = update(config, |s| s.off.retain(|a| !back_on.contains(a))) {
            tracing::warn!(error = %err, "isolation migration: shared memory not turned back on");
        }
        for (name, _) in &links_only {
            tracing::info!(target: "bipbridge::agents", agent = %name,
                "isolation migration: isolated by 1.1's rules for its links only, not isolated (its tools kept)");
            to_follow.push(name.clone());
        }
    }
    let rules = crate::rules::load(config);
    let stored = read(config);
    let mut names: Vec<&AgentConfig> = config.agents.values().collect();
    names.sort_by(|a, b| a.name.cmp(&b.name));
    for agent in names {
        let name = agent.name.as_str();
        if !can_isolate(config, name) {
            continue;
        }
        let outside = outside_now(config, agent);
        let had_all = !rules.is_isolated(name)
            && match &outside {
                None => true,
                Some((provider, _)) => {
                    let outlook_chosen = outlook_accounts.iter().any(|a| a.link.agents.iter().any(|x| x == name));
                    !config.cloud
                        && takes_outside_yes(config, name)
                        && (stored.private_tools.get(name) == Some(provider)
                            || (!stored.private_tools_migrated
                                && all_back_on_1_1(config, &stored, &rules, name, provider, outlook_chosen)))
                }
            };
        if had_all {
            if let Some((provider, _)) = &outside {
                if stored.private_tools.get(name) != Some(provider) {
                    if let Err(err) = update(config, |s| {
                        s.private_tools.insert(name.to_string(), provider.clone());
                        s.outlook_ok.remove(name);
                    }) {
                        all_ok = false;
                        tracing::warn!(agent = %name, error = %err, "isolation migration not written");
                    }
                }
            }
            continue;
        }
        // « à l'écart » in 1.1, or isolated by the person in 1.2: theirs; else an outside model's default
        let by_person = rules.is_isolated(name) && (aside(name) || outside.is_none() || !stored.outside.contains_key(name));
        match isolation_noted(config, agent, true, now, by_person) {
            Ok(guard) => {
                if guard.any() || stored.private_tools.contains_key(name) || stored.outlook_ok.contains_key(name) {
                    to_follow.push(name.to_string());
                }
                tracing::info!(target: "bipbridge::agents", agent = %name, outside = outside.is_some(),
                    "isolation migration: isolated (private tools, shared memory, Carnet, Health, links)");
            }
            Err(err) => {
                all_ok = false;
                tracing::warn!(agent = %name, error = %format!("{err:#}"), "isolation migration not applied");
            }
        }
    }
    if all_ok {
        if let Err(err) = update(config, |s| {
            s.isolation_migrated = true;
            s.private_tools_migrated = true;
        }) {
            tracing::warn!(error = %err, "isolation migration flag not written");
        }
    }
    to_follow
}

/// What the version 2 rules' migration did (rules.rs `migrate_v1`), one note per line (« vie: … »).
fn migration_notes(rules: &crate::rules::Rules) -> Vec<String> {
    rules
        .migrated
        .as_ref()
        .and_then(|m| m.get("notes"))
        .and_then(Value::as_array)
        .map(|n| n.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// Whether the migration's notes say `what` of agent `name`.
fn noted_in(notes: &[String], name: &str, what: &str) -> bool {
    notes.iter().any(|n| n.starts_with(&format!("{name}: ")) && n.contains(what))
}

/// Once, at the start of this version (coordinator 05/12, the review of health-isolated-default, question 1 b): the
/// agents that already had « Santé » or were already shared with a relative, have « Isoler » and are not isolated, are
/// asked « Isoler cet agent ? » by the apps, once (`isolation.ask`, [`view`]): nothing isolates them by itself, and the
/// person decides for those of before as for a new one. Fails closed: an unreadable file defers it, nothing written.
pub fn ask_after_update(config: &Config) {
    let stored = match read_checked(config) {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(error = %err, "« Isoler cet agent ? » deferred: agent_shared_memory.json unreadable");
            return;
        }
    };
    if stored.ask_isolate_made {
        return;
    }
    if crate::rules::load(config).closed {
        tracing::warn!("« Isoler cet agent ? » deferred: agent-rules.json unreadable");
        return;
    }
    let asked: Vec<String> = config
        .agents
        .values()
        .filter(|a| crate::health::enabled(config, &a.name) || !crate::agent_shares::shared_with(config, &a.name).is_empty())
        .filter(|a| can_isolate(config, &a.name) && !isolated_now(config, a))
        .map(|a| a.name.clone())
        .collect();
    let made = asked.clone();
    if let Err(err) = update(config, |s| {
        s.ask_isolate = made;
        s.ask_isolate_made = true;
    }) {
        tracing::warn!(error = %err, "« Isoler cet agent ? » not noted");
        return;
    }
    tracing::info!(agents = ?asked, "« Isoler cet agent ? » to ask once (Santé or a share before 05/12)");
}

/// The person answered « Isoler cet agent ? » for `agent` (« Oui »: isolated; « Non »: `PUT /v1/agent-rules/asked`):
/// never asked again, on any phone.
pub fn answered(config: &Config, agent: &str) -> std::io::Result<()> {
    update(config, |s| s.ask_isolate.retain(|a| a != agent))
}

/// Background follow-up for the agents [`migrate_isolation`] changed.
pub async fn follow_migrated(state: AppState, agents: Vec<String>) {
    for name in agents {
        follow(state.config(), &name, true, None).await;
    }
    fresh_sessions(&state).await;
}

/// Hermes' `memory.user_profile_enabled` in a profile's config: false while the setting is off (Hermes then shows the
/// agent no `USER.md`, and its memory tool keeps to its own notes), the key taken out otherwise (Hermes' default, on).
/// None when nothing changes.
pub fn with_user_profile(data: &Yaml, off: bool) -> Option<Yaml> {
    let now = data.get("memory").and_then(|m| m.get("user_profile_enabled")).cloned();
    match (off, now) {
        (true, Some(Yaml::Bool(false))) | (false, None) => None,
        (true, _) => {
            let mut out = data.clone();
            crate::profile_files::set_key(&mut out, "memory.user_profile_enabled", Yaml::Bool(false));
            Some(out)
        }
        (false, Some(_)) => {
            let mut out = data.clone();
            if let Some(memory) = out.section("memory") {
                memory.remove("user_profile_enabled");
            }
            Some(out)
        }
    }
}

/// What profile_files::reconcile writes of `memory.user_profile_enabled` for `agent`: Some(true) to turn it off, Some
/// (false) to take the bridge's own `false` out, None to leave the file as it is (no setting, or a `false` the person
/// wrote themselves: review R7). The bridge's own writes are noted.
pub fn user_profile_change(config: &Config, agent: &str) -> Option<bool> {
    if !has_setting(config, agent) {
        return None;
    }
    let off = turned_off(config, agent);
    let ours = read(config).profile_off.iter().any(|a| a == agent);
    let _ = update(config, |s| {
        s.profile_off.retain(|a| a != agent);
        if off {
            s.profile_off.push(agent.to_string());
        }
    });
    match (off, ours) {
        (true, _) => Some(true),
        (false, true) => Some(false),
        (false, false) => None,
    }
}

/// A deleted agent: its switch and its note go.
pub fn forget(config: &Config, agent: &str) {
    let done = update(config, |s| {
        s.off.retain(|a| a != agent);
        s.outside.remove(agent);
        s.fresh.remove(agent);
        s.profile_off.retain(|a| a != agent);
        s.outlook_ok.remove(agent);
        s.private_tools.remove(agent);
        s.kept.remove(agent);
        s.tools_back.remove(agent);
        s.taken.remove(agent);
    });
    if let Err(err) = done {
        tracing::warn!(agent = %agent, error = %err, "shared memory switch not removed");
    }
}

/// The setting changed (the person, or the guard): it leaves or joins the circle at once (what it had received taken
/// out: shared_memory::sync), its personality and profile follow (profile_files::reconcile: the shared memory block,
/// `memory.user_profile_enabled`), and its conversations take a new prompt from their next turn. `tools`: its Carnet
/// or Health changed too, its tools are given again; `links`: whether each agent wrote to another before its links
/// changed (rules_live::agents_changed).
pub async fn after_change(config: std::sync::Arc<Config>, agent: &str, tools: bool) {
    follow(config, agent, tools, None).await;
}

async fn follow(config: std::sync::Arc<Config>, agent: &str, tools: bool, links: Option<Vec<(String, bool)>>) {
    let Some(agent) = config.agent(Some(agent)).cloned() else { return };
    let c = config.clone();
    let _ = tokio::task::spawn_blocking(move || crate::shared_memory::sync(&c, py::time_time(), None)).await;
    let run = crate::agents_admin::default_run();
    if let Some(before) = links {
        crate::rules_live::agents_changed(&config, &run, &before).await;
    }
    if tools {
        if let Err(exc) = crate::agent_tools::register(&config, &agent, &run).await {
            tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %exc, "agent tools not registered");
        }
    } else if let Err(exc) = crate::profile_files::reconcile(&config, &agent) {
        tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %format!("{exc:#}"), "profile settings not brought up to date");
    }
    crate::shared_memory::take_refresh(&agent.name);
    crate::agents_admin::refresh_prompts(&config, &agent, &run).await;
    // on an outside model now: no tool « pour tous »; back on ours: they come back (tool_access.rs)
    crate::tool_access::sync(&config, &run).await;
}

/// Links changed by a guard that ran where their follow-up can't (agent_tools::register): (whether each agent wrote to
/// another before), taken by the shared memory's look ([`links_follow`]).
static LINKS_LATER: Mutex<Option<Vec<(String, bool)>>> = Mutex::new(None);

pub fn links_changed_later(before: Vec<(String, bool)>) {
    let mut later = LINKS_LATER.lock().unwrap_or_else(|e| e.into_inner());
    if later.is_none() {
        *later = Some(before); // the earliest « before » is the one to compare with
    }
}

/// The others' tools and contacts after links changed by a guard ([`links_changed_later`]).
pub async fn links_follow(config: &Config) {
    let before = LINKS_LATER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(before) = before {
        crate::rules_live::agents_changed(config, &crate::agents_admin::default_run(), &before).await;
    }
}

/// [`guard`], then what follows when it changed something ([`after_change`]); whether it did. After a model change
/// (the routes) and at each look of the shared memory (run_forever).
pub async fn guard_and_follow(config: std::sync::Arc<Config>, agent: &AgentConfig) -> bool {
    let before = read(&config).outside.get(&agent.name).map(|g| g.provider.clone());
    let guard = guard_full(&config, agent);
    let after = read(&config).outside.get(&agent.name).map(|g| g.provider.clone());
    let any = guard.any();
    if any {
        follow(config, &agent.name, guard.tools(), guard.links).await;
    } else if before != after {
        crate::tool_access::sync(&config, &crate::agents_admin::default_run()).await;
    }
    any
}

/// [`guard_before`] for a provider an agent's model is about to go to, then what follows (review R2, F1).
/// Keeps an in-flight [`PendingSwitch`] override active so `follow()` (`agent_tools::register` -> `guard_full`) and
/// background loops never undo `guard_before` against the still-old local/EU `config.yaml`, and so `tool_access::sync`
/// and `link_wallet::register` already observe the target outside provider. Drop the returned guard after writing
/// `config.yaml` and before calling [`guard_after_model_change`].
pub async fn guard_before_and_follow(
    config: std::sync::Arc<Config>,
    agent: &AgentConfig,
    provider: &str,
    label: &str,
) -> PendingSwitch {
    let pending = begin_pending(&config, &agent.name, provider, label);
    let before = read(&config).outside.get(&agent.name).map(|g| g.provider.clone());
    let guard = guard_before(&config, agent, provider, label);
    let after = read(&config).outside.get(&agent.name).map(|g| g.provider.clone());
    if guard.any() {
        follow(config, &agent.name, guard.tools(), guard.links).await;
    } else if before != after {
        let run = crate::agents_admin::default_run();
        if crate::link_wallet::available(&config) {
            if let Err(exc) = crate::link_wallet::register(&config, agent, &run).await {
                tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %exc, "Link tools not registered");
            }
        }
        crate::tool_access::sync(&config, &run).await;
    }
    pending
}

/// After a model-change route (`put_model`, `put_choice`) has written `config.yaml` and dropped any [`PendingSwitch`]:
/// runs `guard_full` against the newly written `config.yaml` and ALWAYS synchronizes connected tools
/// (`tool_access::sync`) and Link (`link_wallet::register`), even when `guard_before_and_follow` already populated
/// `outside[agent]` so `before == after` (F1).
pub async fn guard_after_model_change(config: std::sync::Arc<Config>, agent: &AgentConfig) -> bool {
    let before = read(&config).outside.get(&agent.name).map(|g| g.provider.clone());
    let guard = guard_full(&config, agent);
    let after = read(&config).outside.get(&agent.name).map(|g| g.provider.clone());
    let any = guard.any();
    if any {
        follow(config, &agent.name, guard.tools(), guard.links).await;
    } else {
        let run = crate::agents_admin::default_run();
        if crate::link_wallet::available(&config) {
            if let Err(exc) = crate::link_wallet::register(&config, agent, &run).await {
                tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %exc, "Link tools not registered");
            }
        }
        crate::tool_access::sync(&config, &run).await;
    }
    any || before != after
}

/// Review B2: the conversations of an agent whose shared memory went off (the person, or an outside model) go on in a
/// new Hermes session each: Hermes replays a conversation's history at every turn (its turn notes of the memory, patch
/// 0023, the « Nouvelles du Carnet » joined to the person's words), so what it was given before would otherwise go
/// with every new turn. The thread stays the same (a `moved` segment, threads::Threads::link): the apps keep showing
/// what was said. Made where a turn starts (the send, `fresh_tip`; the queue, msg_queue.rs) and by the round, the net
/// (a conversation whose turn is going on is taken at the next look). Each agent's mark goes once all its
/// conversations begun before it have a new session.
pub async fn fresh_sessions(state: &AppState) {
    let config = state.config();
    let pending = read(&config).fresh;
    if pending.is_empty() {
        return;
    }
    let threads = crate::threads::threads_of(state);
    for (name, since) in pending {
        let Some(agent) = config.agent(Some(&name)).cloned() else {
            let _ = update(&config, |s| s.fresh.remove(&name));
            continue;
        };
        let _one = FRESH.lock().await;
        let begun = match threads.begun_before(&name, &since).await {
            Ok(begun) => begun,
            Err(exc) => {
                tracing::warn!(agent = %name, error = %format!("{exc:#}"), "conversations not read for a new session");
                continue;
            }
        };
        let mut done = true;
        for thread in begun.iter().filter(|t| !t.hidden) {
            let Ok(segments) = threads.segments(&thread.id).await else { done = false; continue };
            let Some(tip) = segments.last() else { continue };
            if state.hub.session_run(&name, &tip.session_id).is_some() {
                done = false; // a turn going on: at the next look
                continue;
            }
            if make_fresh(&state.hermes, &threads, &agent, thread, &since).await.is_none() {
                done = false;
            }
        }
        if done {
            let _ = update(&config, |s| {
                if s.fresh.get(&name) == Some(&since) {
                    s.fresh.remove(&name);
                }
            });
            tracing::info!(target: "bipbridge::agents", agent = %name, conversations = begun.len(),
                "its conversations go on in a new session, without what was said before");
        }
    }
}

/// One new session at a time (the send, the queue, the round): a conversation is moved once.
static FRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Review 2, B2-a: the session a turn of `thread` goes on in. When the agent was marked (`fresh`) after the
/// conversation's last session was linked, a new one is made and linked first, and returned; None: the conversation's
/// session as it is (no mark, a hidden conversation, or made already).
pub async fn fresh_tip(
    config: &Config,
    hermes: &crate::hermes::HermesClient,
    threads: &crate::threads::Threads,
    agent: &AgentConfig,
    thread: &crate::threads::Thread,
) -> Option<String> {
    let since = read(config).fresh.get(&agent.name).cloned()?;
    if thread.hidden {
        return None;
    }
    let _one = FRESH.lock().await;
    // seen again under the lock: moved already by another send, the queue or the round
    let begun = threads.begun_before(&agent.name, &since).await.ok()?;
    let thread = begun.iter().find(|t| t.id == thread.id)?;
    make_fresh(hermes, threads, agent, thread, &since).await
}

/// A person's next message, sent directly or queued. After two exhausted turns start fresh in this
/// conversation alone. Keep the old mark so a concurrent sender holding the old tip also re-reads it.
pub async fn chat_tip(
    config: &Config,
    hub: &crate::runs::RunHub,
    threads: &crate::threads::Threads,
    agent: &AgentConfig,
    thread: &crate::threads::Thread,
    session: &str,
) -> anyhow::Result<String> {
    if let Some(new) = fresh_tip(config, &hub.hermes, threads, agent, thread).await {
        return Ok(new);
    }
    if thread.hidden || !hub.needs_new_session(&agent.name, session) {
        return Ok(session.to_owned());
    }
    let _one = FRESH.lock().await;
    let segments = threads.segments(&thread.id).await?;
    let tip = segments.last().ok_or_else(|| anyhow::anyhow!("conversation has no session"))?;
    if tip.session_id != session || hub.session_run(&agent.name, session).is_some()
        || !hub.needs_new_session(&agent.name, session)
    {
        return Ok(tip.session_id.clone());
    }
    make_fresh(&hub.hermes, threads, agent, thread, &iso_now()).await
        .ok_or_else(|| anyhow::anyhow!("could not start a new session"))
}

/// Review 3, B2-a: whether `session` is the session of a conversation its agent's shared memory went off after (the
/// agent marked `fresh`, the conversation not moved yet, as [`fresh_tip`] reads it): a turn the bridge goes on with
/// there (runs.rs: a restart for new words, the brake's rescue, a promise's continuation) would replay what it was
/// given before. A hidden conversation is never moved.
pub async fn left_behind(config: &Config, threads: &crate::threads::Threads, agent: &AgentConfig, session: &str) -> bool {
    let Some(since) = read(config).fresh.get(&agent.name).cloned() else { return false };
    let Some(thread) = threads.thread_of(agent, session).await.filter(|t| !t.hidden) else { return false };
    threads.begun_before(&agent.name, &since).await.is_ok_and(|begun| begun.iter().any(|t| t.id == thread.id))
}

/// A new Hermes session for `thread`, linked as its tip (titled with the conversation's title and when).
async fn make_fresh(
    hermes: &crate::hermes::HermesClient,
    threads: &crate::threads::Threads,
    agent: &AgentConfig,
    thread: &crate::threads::Thread,
    since: &str,
) -> Option<String> {
    let base = thread.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "Conversation".into());
    let base: String = base.chars().take(50).collect();
    let named = |n: u32| {
        format!("{base} · {}", if n == 1 { since.chars().take(16).collect::<String>() } else { format!("{since} ({n})") })
    };
    match hermes.create_numbered_session(agent, &format!("{base} · {since}"), named).await {
        Ok(session) => {
            if let Err(exc) = threads.link(agent, thread, &session).await {
                tracing::warn!(agent = %agent.name, error = %format!("{exc:#}"), "a new session not linked");
                return None;
            }
            tracing::info!(target: "bipbridge::agents", agent = %agent.name, thread = %thread.id,
                "a conversation goes on in a new session, without what was said before");
            Some(session)
        }
        Err(exc) => {
            tracing::warn!(agent = %agent.name, error = %exc, "a new session not made for a conversation");
            None
        }
    }
}

/// Review 2, B2-a: before a turn of the agent starts (the send path): an outside model it went to without the bridge
/// seeing it yet (changed by SSH, the bridge just started or updated) is protected now, not at the next round, so its
/// conversation goes on in a new session at once.
pub async fn guard_on_send(config: std::sync::Arc<Config>, agent: &AgentConfig) {
    if !guarded(&config, &agent.name) {
        return;
    }
    let _ = guard_and_follow(config, agent).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// « Oui »: the person takes `agent` out of isolation (`true`), or isolates it (`false`) (Alex 30/11).
    fn take_out(config: &Config, agent: &AgentConfig, out: bool, now: f64) -> anyhow::Result<Guard> {
        apply_isolation(config, agent, !out, now)
    }

    fn out_of_isolation(config: &Config, agent: &AgentConfig) -> bool {
        !isolated_now(config, agent)
    }

    pub(crate) fn place() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(40));
        config.outbox.db_path = dir.path().join("data/outbox.db").to_string_lossy().into_owned();
        config.hermes.bin = "hermes".into();
        config.hermes.hub_url = "http://127.0.0.1:9".into();
        config.hermes.home = dir.path().join("hub").to_string_lossy().into_owned();
        for name in ["budget", "gpt"] {
            let space = dir.path().join(format!("spaces/{name}"));
            std::fs::create_dir_all(space.join(format!("profiles/{name}/memories"))).unwrap();
            // the person's own model (no install's model: a profile without one is a model the bridge cannot tell)
            std::fs::write(space.join(format!("profiles/{name}/config.yaml")), SPARK).unwrap();
            config.agents.insert(
                name.into(),
                AgentConfig { name: name.into(), space: Some(space.to_string_lossy().into_owned()), ..Default::default() },
            );
        }
        (dir, config)
    }

    fn set_model(config: &Config, agent: &str, model: &str) {
        let a = config.agent(Some(agent)).unwrap();
        let folder = crate::agents_admin::profile_folder(config, a);
        std::fs::write(folder.join("config.yaml"), model).unwrap();
    }

    const CODEX: &str = "model:\n  provider: openai-codex\n  default: gpt-6.1\n";
    const ANTHROPIC: &str = "model:\n  provider: anthropic\n  default: claude-sonnet-5-5\n";
    const EUROUTER: &str = "model:\n  provider: custom\n  base_url: https://api.eurouter.ai/api/v1\n  default: glm-5.3\n";
    const SPARK: &str = "model:\n  provider: custom\n  base_url: http://192.168.1.123:8888/v1\n  default: qwen\n";

    #[test]
    fn an_outside_model_turns_shared_memory_and_the_carnet_off_once() {
        let (_dir, config) = place();
        set_model(&config, "budget", EUROUTER);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        let budget = config.agent(Some("budget")).unwrap().clone();
        // before the guard ran: already out
        assert!(!enabled(&config, "gpt") && enabled(&config, "budget"));
        assert!(crate::notebook::enabled(&config, "gpt"));
        assert_eq!(guard_at(&config, &gpt, 1.0), Changed { shared: true, notebook: true });
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"));
        assert_eq!(guard_at(&config, &budget, 1.0), Changed::default(), "ours: untouched");
        assert!(enabled(&config, "budget") && crate::notebook::enabled(&config, "budget"));
        // 1.2: « Isoler » shows it (rules.rs: the guard isolated it, out of the shared memory with it)
        assert_eq!(
            view(&config, &gpt),
            Some(json!({"on": true, "outside": {"provider": "openai-codex", "label": "OpenAI", "since": 1.0}, "locked": false}))
        );
        assert_eq!(view(&config, &budget), Some(json!({"on": false, "outside": null, "locked": false})));
        // once: the person takes it out of isolation knowingly (1.2); the next start leaves them on
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert_eq!(guard_at(&config, &gpt, 2.0), Changed::default());
        assert!(enabled(&config, "gpt") && crate::notebook::enabled(&config, "gpt"));
        // another outside provider: the defaults again
        set_model(&config, "gpt", ANTHROPIC);
        assert!(!enabled(&config, "gpt"), "out until the guard sees the new provider");
        assert_eq!(guard_at(&config, &gpt, 3.0), Changed { shared: true, notebook: true });
        assert_eq!(read(&config).outside["gpt"].label, "Anthropic");
        // back on the person's own model: what the bridge turned off comes back on
        set_model(&config, "gpt", SPARK);
        assert_eq!(guard_at(&config, &gpt, 4.0), Changed { shared: true, notebook: true });
        assert!(enabled(&config, "gpt") && crate::notebook::enabled(&config, "gpt"));
        assert!(read(&config).outside.is_empty());
        assert_eq!(guard_at(&config, &gpt, 5.0), Changed::default());
    }

    #[test]
    fn the_person_s_own_off_stays_off_after_a_return_from_outside() {
        let (_dir, config) = place();
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        guard_at(&config, &gpt, 1.0);
        // the person sets the Carnet themselves (off again, after trying it on): theirs from now on
        crate::notebook::set_enabled(&config, "gpt", true).unwrap();
        crate::notebook::set_enabled(&config, "gpt", false).unwrap();
        person_set_notebook(&config, "gpt");
        set(&config, "gpt", false).unwrap();
        set_model(&config, "gpt", EUROUTER);
        assert_eq!(guard_at(&config, &gpt, 2.0), Changed::default());
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"), "the person's choice kept");
        // and an agent turned off by the person, never outside: no note, nothing comes back
        set(&config, "budget", false).unwrap();
        let budget = config.agent(Some("budget")).unwrap().clone();
        assert_eq!(guard_at(&config, &budget, 3.0), Changed::default());
        assert!(turned_off(&config, "budget"));
    }

    #[test]
    fn an_agent_others_talk_to_has_no_setting() {
        let (dir, mut config) = place();
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("family-agent.json"), r#"{"agent": "budget", "created": 1.0, "lang": "fr"}"#).unwrap();
        set_model(&config, "budget", CODEX);
        let budget = config.agent(Some("budget")).unwrap().clone();
        assert_eq!(view(&config, &budget), None);
        assert!(!turned_off(&config, "budget"), "no setting: never « off »");
        // but the outside model's protection all the same (review C5): its Carnet off
        assert_eq!(guard_at(&config, &budget, 1.0), Changed { shared: false, notebook: true });
        assert!(!crate::notebook::enabled(&config, "budget") && protected(&config, &budget));
        // set up by hand: « Isoler » all the same (Alex 30/11, no more R0 exception)
        config.agents.get_mut("gpt").unwrap().host_home = Some(dir.path().to_string_lossy().into_owned());
        assert!(view(&config, config.agent(Some("gpt")).unwrap()).is_some(), "set up by hand");
    }

    /// Off: no handover of what another agent knew into its memory; « Ce que tes agents savent de toi » shows it,
    /// whatever its Carnet, with what its prompt really carries (2026-11-23).
    #[test]
    fn off_means_no_handover_and_the_page_says_what_it_really_knows() {
        let (_dir, config) = place();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        let budget = config.agent(Some("budget")).unwrap().clone();
        let memory = |a: &AgentConfig| {
            std::fs::read_to_string(crate::agents_admin::profile_folder(&config, a).join("memories/MEMORY.md")).unwrap_or_default()
        };
        let user = |a: &AgentConfig| crate::agents_admin::profile_folder(&config, a).join("memories/USER.md");
        std::fs::write(user(&gpt), "Alex aime le jazz.").unwrap();
        std::fs::write(user(&budget), "Alex habite Lyon.").unwrap();
        set(&config, "gpt", false).unwrap();
        crate::notebook::set_enabled(&config, "gpt", false).unwrap();
        crate::guide::hand_over(&config, &gpt, "Bip", "Alex a deux enfants, Tiago et Maëlle.", "fr").unwrap();
        assert!(!memory(&gpt).contains("Tiago"), "{}", memory(&gpt));
        crate::guide::hand_over(&config, &budget, "Bip", "Alex a deux enfants, Tiago et Maëlle.", "fr").unwrap();
        assert!(memory(&budget).contains("Tiago"));
        let now = py::time_time();
        let page = crate::notebook::known::view(&config, "gpt", "fr", now);
        let ids: Vec<&str> = page["agents"].as_array().unwrap().iter().filter_map(|a| a["id"].as_str()).collect();
        assert!(ids.contains(&"gpt") && ids.contains(&"budget"), "every agent, its Carnet on or not: {ids:?}");
        assert_eq!(page["always"]["lines"], json!([]), "Hermes shows it no USER.md");
        assert_eq!(page["always"]["note"], crate::notebook::known::texts("fr").shared_off);
        let page = crate::notebook::known::view(&config, "budget", "fr", now);
        assert_eq!(page["always"]["lines"][0]["text"], "Alex habite Lyon.");
        assert!(page["always"].get("note").is_none(), "the page as before");
        // on again (its Carnet still off): what it wrote itself
        set(&config, "gpt", true).unwrap();
        let page = crate::notebook::known::view(&config, "gpt", "fr", now);
        assert_eq!(page["always"]["lines"][0]["text"], "Alex aime le jazz.");
    }

    /// Review 23/11 (red): what Bip handed over before (« ↪ Passé par Bip … » in MEMORY.md, in every prompt: Hermes'
    /// memory block stays on with `user_profile_enabled: false`) is something it received from another agent. Gone to
    /// an outside model, it gives it back like the rest; today it stays and goes to OpenAI with every turn.
    #[test]
    fn review_an_outside_model_gives_back_the_handovers_it_had() {
        let (_dir, config) = place();
        set_model(&config, "budget", EUROUTER);
        set_model(&config, "gpt", EUROUTER);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        let memory = || {
            std::fs::read_to_string(crate::agents_admin::profile_folder(&config, &gpt).join("memories/MEMORY.md"))
                .unwrap_or_default()
        };
        crate::shared_memory::sync(&config, 1.0, None);
        crate::guide::hand_over(&config, &gpt, "Bip", "Alex a deux enfants, Tiago et Maëlle.", "fr").unwrap();
        assert!(memory().contains("Tiago"), "the handover of before: {}", memory());
        set_model(&config, "gpt", CODEX);
        assert_eq!(guard_at(&config, &gpt, 2.0), Changed { shared: true, notebook: true });
        crate::shared_memory::sync(&config, 2.0, None);
        assert!(!memory().contains("Tiago"), "still in its MEMORY.md, sent with every prompt: {}", memory());
    }

    /// Review 23/11 (red): « in doubt » is not « back on our providers ». A model the bridge cannot tell any more (its
    /// config.yaml empty for a moment while it is rewritten, or `provider: custom` without its address — Hermes v0.23.1
    /// then goes to CUSTOM_BASE_URL, else OpenRouter's address with an OpenRouter key: runtime_provider_backends.py
    /// `_resolve_openrouter_runtime`) must not turn the shared memory and the Carnet back on.
    #[test]
    fn review_a_model_it_cannot_tell_gives_nothing_back() {
        let (_dir, config) = place();
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        guard_at(&config, &gpt, 1.0);
        for unknown in ["", "model:\n  provider: custom\n  default: gpt-6.1\n"] {
            set_model(&config, "gpt", unknown);
            assert_eq!(guard_at(&config, &gpt, 2.0), Changed::default(), "turned back on for {unknown:?}");
            assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"), "{unknown:?}");
        }
    }

    /// The protection puts Health and the links with the other agents away too (coordinator 23/11, C8, C9), notes it,
    /// and gives them back on a return to the person's own model; the conversations are marked to go on in a new
    /// session (B2).
    #[test]
    fn health_and_links_go_away_with_the_rest_and_come_back() {
        let (_dir, config) = place();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        assert!(!crate::rules::load(&config).is_isolated("gpt"));
        set_model(&config, "gpt", CODEX);
        let guard = guard_full_at(&config, &gpt, 1.0);
        assert!(guard.health && guard.links.is_some() && guard.changed == Changed { shared: true, notebook: true }, "{guard:?}");
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::load(&config).is_isolated("gpt"));
        let stored = read(&config);
        let mut off = stored.outside["gpt"].off.clone();
        off.sort();
        assert_eq!(off, [HEALTH, LINKS, NOTEBOOK, SHARED]);
        assert!(stored.fresh.contains_key("gpt"), "its conversations go on in a new session");
        set_model(&config, "gpt", SPARK);
        let back = guard_full_at(&config, &gpt, 2.0);
        assert!(back.health && back.links.is_some(), "{back:?}");
        assert!(crate::health::enabled(&config, "gpt") && !crate::rules::load(&config).is_isolated("gpt"));
        assert!(enabled(&config, "gpt") && crate::notebook::enabled(&config, "gpt"));
    }

    /// Review 2 (red), C9: Health comes back as the person had it. The protection turns it off with
    /// health::set_enabled(false), which forgets the agent's categories, and the return turns it on with
    /// health::set_enabled(true), which gives the defaults (activity, sleep, heart): an agent that read only the
    /// person's activity reads their sleep and heart rate too after a return from outside (and one that read the cycle
    /// loses it).
    #[test]
    fn review2_health_comes_back_with_the_categories_the_person_chose() {
        let (_dir, config) = place();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_categories(&config, "gpt", &["activity"]).unwrap();
        assert_eq!(crate::health::categories(&config, "gpt"), ["activity"]);
        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 1.0);
        assert!(!crate::health::enabled(&config, "gpt"));
        set_model(&config, "gpt", SPARK);
        guard_full_at(&config, &gpt, 2.0);
        assert!(crate::health::enabled(&config, "gpt"));
        assert_eq!(crate::health::categories(&config, "gpt"), ["activity"], "not what the person had chosen");
    }

    /// The person's own changes of Health and of « à l'écart » are theirs: a return doesn't undo them.
    #[test]
    fn the_person_s_health_and_links_stay_as_they_set_them() {
        let (_dir, config) = place();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 1.0);
        person_set(&config, "gpt", HEALTH);
        person_set(&config, "gpt", LINKS);
        set_model(&config, "gpt", SPARK);
        let back = guard_full_at(&config, &gpt, 2.0);
        assert!(!back.health && back.links.is_none(), "{back:?}");
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::load(&config).is_isolated("gpt"));
    }

    /// In doubt, it protects (review C1): a model the bridge cannot tell, for an agent it has never protected, is
    /// treated as outside (named so for the apps); once protected, a moment of doubt changes nothing.
    #[test]
    fn in_doubt_it_protects() {
        let (_dir, config) = place();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        set_model(&config, "gpt", "");
        assert!(!enabled(&config, "gpt"), "out of the circle before the guard");
        assert_eq!(guard_at(&config, &gpt, 1.0), Changed { shared: true, notebook: true });
        let record = read(&config).outside["gpt"].clone();
        assert_eq!(record.provider, crate::outside_model::UNKNOWN);
        assert!(kept_from_cards(&config, &gpt) && protected(&config, &gpt));
        let shown = view(&config, &gpt).unwrap();
        assert_eq!(shown["outside"]["provider"], "unknown");
        assert!(shown["outside"]["label"].as_str().is_some_and(|l| !l.is_empty()));
        // the person takes it out of isolation knowingly (1.2): still doubt, it stays on
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert_eq!(guard_at(&config, &gpt, 2.0), Changed::default());
        assert!(enabled(&config, "gpt") && crate::notebook::enabled(&config, "gpt"));
        // its model readable again, the person's own: outside note and private_tools cleared
        set_model(&config, "gpt", SPARK);
        assert_eq!(guard_at(&config, &gpt, 3.0), Changed::default());
        assert!(read(&config).outside.is_empty() && read(&config).private_tools.is_empty());
    }

    /// Off by the person: its conversations go on in a new session too (B2); `memory.user_profile_enabled: false` is
    /// the bridge's to take out again, never one the person wrote (R7).
    #[test]
    fn off_marks_new_sessions_and_the_profile_key_is_the_bridge_s_own() {
        let (_dir, config) = place();
        assert_eq!(user_profile_change(&config, "budget"), None, "on, nothing written by the bridge: left as it is");
        set(&config, "budget", false).unwrap();
        assert!(read(&config).fresh.contains_key("budget"));
        assert_eq!(user_profile_change(&config, "budget"), Some(true));
        set(&config, "budget", true).unwrap();
        assert_eq!(user_profile_change(&config, "budget"), Some(false), "the bridge's own false taken out");
        assert_eq!(user_profile_change(&config, "budget"), None, "once");
    }

    /// A model route puts the protection in place for where the model goes before it writes it (R2).
    #[test]
    fn where_a_model_goes_is_known_before_it_is_written() {
        let (_dir, config) = place();
        let budget = config.agent(Some("budget")).unwrap().clone();
        let to_anthropic = crate::outside_model::outside_after(&config, &budget, |m| {
            m.insert("provider".into(), json!("anthropic"));
            m.insert("base_url".into(), json!(""));
        });
        assert_eq!(to_anthropic.map(|o| o.1), Some("Anthropic".into()));
        let cloud = crate::outside_model::outside_after(&config, &budget, |m| {
            m.insert("provider".into(), json!("ollama"));
            m.insert("base_url".into(), json!(""));
            m.insert("default".into(), json!("gpt-oss:120b-cloud"));
        });
        assert!(cloud.is_some(), "an Ollama cloud model");
        assert_eq!(crate::outside_model::outside_after(&config, &budget, |m| { m.insert("default".into(), json!("qwen3")); }), None);
        let guard = guard_before(&config, &budget, "anthropic", "Anthropic");
        assert!(guard.changed.shared && !enabled(&config, "budget"), "{guard:?}");
    }

    #[test]
    fn hermes_shows_no_user_md_while_it_is_off() {
        let data = crate::agents_admin::pyyaml::load("model:\n  default: x\nmemory:\n  user_char_limit: 1375\n").unwrap();
        let off = with_user_profile(&data, true).unwrap();
        assert_eq!(off.get("memory").and_then(|m| m.get("user_profile_enabled")), Some(&Yaml::Bool(false)));
        assert_eq!(off.get("memory").and_then(|m| m.get("user_char_limit")), data.get("memory").and_then(|m| m.get("user_char_limit")));
        assert_eq!(with_user_profile(&off, true), None, "once");
        let on = with_user_profile(&off, false).unwrap();
        assert_eq!(on.get("memory").and_then(|m| m.get("user_profile_enabled")), None, "Hermes' default again");
        assert_eq!(with_user_profile(&on, false), None);
        let bare = crate::agents_admin::pyyaml::load("model:\n  default: x\n").unwrap();
        let off = with_user_profile(&bare, true).unwrap();
        assert_eq!(off.get("memory").and_then(|m| m.get("user_profile_enabled")), Some(&Yaml::Bool(false)));
    }

    /// Review 2, C9: the protection never deletes the Health days kept on the bridge (it only stops giving them), even
    /// when the agent was the only one with Health; the person's own « off » still does.
    #[test]
    fn the_health_days_kept_stay_through_the_protection() {
        let (_dir, config) = place();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        for name in config.agents.keys() {
            crate::health::set_enabled(&config, name, false).unwrap();
        }
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        let days = crate::health::days_dir(&config);
        std::fs::create_dir_all(&days).unwrap();
        std::fs::write(days.join("2026-11-20.json"), "{}").unwrap();
        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 1.0);
        assert!(!crate::health::enabled(&config, "gpt"));
        assert!(days.join("2026-11-20.json").exists(), "the days kept were deleted by the protection");
    }

    /// Review 2, B2-b: Hermes' `session_search` is closed in every turn of an agent the protection covers (outside, or
    /// its shared memory off), open again once it is back; the other options of a turn stay as they are.
    #[test]
    fn session_search_is_closed_while_the_protection_holds() {
        let (dir, mut config) = place();
        let space = dir.path().join("spaces/searcher");
        std::fs::create_dir_all(space.join("profiles/searcher/memories")).unwrap();
        std::fs::write(space.join("profiles/searcher/config.yaml"), SPARK).unwrap();
        config.agents.insert(
            "searcher".into(),
            AgentConfig { name: "searcher".into(), space: Some(space.to_string_lossy().into_owned()), ..Default::default() },
        );
        let gpt = config.agent(Some("searcher")).unwrap().clone();
        set_model(&config, "searcher", CODEX);
        guard_full_at(&config, &gpt, 1.0);
        assert!(search_closed(&config, &gpt));
        let options = crate::hermes::with_closed_search(&config, &gpt, Some(json!({"closed_tools": ["browser_*"], "reasoning": {"effort": "low"}})));
        assert_eq!(options, Some(json!({"closed_tools": ["browser_*", "session_search"], "reasoning": {"effort": "low"}})));
        assert_eq!(crate::hermes::with_closed_search(&config, &gpt, None), Some(json!({"closed_tools": ["session_search"]})));
        set_model(&config, "searcher", SPARK);
        guard_full_at(&config, &gpt, 2.0);
        assert!(!search_closed(&config, &gpt), "back on the Spark, shared memory given back: open again");
        set(&config, "searcher", false).unwrap();
        assert!(search_closed(&config, &gpt), "the person turned it off: closed");
        set(&config, "searcher", true).unwrap();
        assert!(!search_closed(&config, &gpt));
        assert_eq!(crate::hermes::with_closed_search(&config, &gpt, None), None);
    }

    /// Review 3, B2-b: `session_search` was closed from a list kept in memory only, filled by a guard (the send, the
    /// routes, the round: the first one 20 s after the start). After a restart (every update), an agent protected on
    /// the disk got it open in the turns the bridge starts before then: a card answered across the restart
    /// (card_place.rs resumes it at once), a queued message, a room, a routine, a report handed back. Now read from
    /// the disk as each turn starts.
    #[test]
    fn review3_session_search_is_closed_after_a_restart_too() {
        let (dir, mut config) = place();
        let space = dir.path().join("spaces/restarted");
        std::fs::create_dir_all(space.join("profiles/restarted/memories")).unwrap();
        std::fs::write(space.join("profiles/restarted/config.yaml"), SPARK).unwrap();
        config.agents.insert(
            "restarted".into(),
            AgentConfig { name: "restarted".into(), space: Some(space.to_string_lossy().into_owned()), ..Default::default() },
        );
        let gpt = config.agent(Some("restarted")).unwrap().clone();
        set_model(&config, "restarted", CODEX);
        guard_full_at(&config, &gpt, 1.0);
        assert!(protected(&config, &gpt));
        // the bridge restarts: nothing of the guard kept in memory, what is on the disk stays
        assert!(protected(&config, &gpt), "still protected after the restart");
        assert_eq!(
            crate::hermes::with_closed_search(&config, &gpt, None),
            Some(json!({"closed_tools": ["session_search"]})),
            "a turn started before the first guard reads the old conversations"
        );
        // the bridge's own client (app.rs, agent_pairs.rs) reads the place as each turn starts
        let client = crate::hermes::HermesClient::of_place(reqwest::Client::new(), crate::config::SharedConfig::new(config.clone()));
        assert_eq!(client.turn_options(&gpt, None), Some(json!({"closed_tools": ["session_search"]})));
    }

    /// Review 2, C10: an agent on the person's own model whose fallback goes outside is named « (OpenRouter, en
    /// secours) »: it is not « on OpenRouter ».
    #[test]
    fn an_outside_fallback_is_named_so() {
        let (_dir, config) = place();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        set_model(&config, "gpt", &format!("{SPARK}fallback_providers:\n  - provider: openrouter\n    model: x\n"));
        let (provider, label) = outside_now(&config, &gpt).unwrap();
        // (in the install's language: « en secours » in French)
        assert_eq!(provider, "openrouter");
        assert!(["OpenRouter, en secours", "OpenRouter, as a fallback"].contains(&label.as_str()), "{label}");
        set_model(&config, "gpt", "model:\n  provider: openrouter\n  default: x\n");
        assert_eq!(outside_now(&config, &gpt).unwrap().1, "OpenRouter");
    }

    /// The person's Outlook with `agents` chosen, all of it (outlook.rs).
    fn outlook_for(config: &mut Config, agents: &[&str]) {
        config.outlook = crate::outlook::Settings { enabled: true };
        let link = crate::drives::Link {
            state: "connected".into(),
            agents: agents.iter().map(|a| a.to_string()).collect(),
            tokens: crate::connections::Tokens { scope: Some(crate::outlook::SCOPES.into()), ..Default::default() },
            ..Default::default()
        };
        let stored = crate::connections::Stored {
            outlook: Some(crate::outlook::Account { link, parts: Default::default(), id: 1 }),
            ..Default::default()
        };
        crate::connections::store_of(config).write(&stored).unwrap();
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    /// Choice B (Alex 24/11): an agent on openai-codex has no Outlook (`mail_for`), at once, before any guard; the
    /// person may turn it back on (« Rallumer Outlook ? »), for that provider only; a return to the person's own model
    /// gives it back as they had it.
    #[tokio::test]
    async fn choice_b_an_agent_on_openai_codex_has_no_outlook_until_the_person_says_so() {
        use crate::outlook;
        let (_dir, mut config) = place();
        outlook_for(&mut config, &["gpt", "budget"]);
        set_model(&config, "budget", EUROUTER);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        // before the guard ran (a model changed by SSH): already off
        assert!(!outlook::mail_for(&config, "gpt") && !outlook::calendar_for(&config, "gpt"));
        assert!(!outlook::contacts_for(&config, "gpt") && !outlook::kept_on_the_place(&config, "gpt"));
        assert!(outlook::mail_for(&config, "budget"), "ours: untouched");
        let guarded = guard_full_at(&config, &gpt, 1.0);
        assert!(guarded.outlook && guarded.tools(), "its tools given again without Outlook");
        assert!(!outlook::mail_for(&config, "gpt") && outlook::held(&config, "gpt") && !outlook::held(&config, "budget"));
        // its page says it is isolated (« Isoler », Alex 30/11: no « Rallumer Outlook ? » any more); the Outlook
        // screen leaves it out of the agents that use it
        assert_eq!(view(&config, &gpt).unwrap()["on"], json!(true));
        let shown = outlook::view(&config, &outlook::all(&config));
        assert_eq!((&shown["agents"], shown.get("outside")), (&json!(["budget"]), None));
        // the app changes what they use (gpt shown off, so left out): gpt stays chosen, still off
        let mail_only = crate::outlook::PartsBody { mail: Some(true), calendar: Some(false), contacts: Some(false), contacts_write: None };
        let (shown, _) = outlook::set_agents(&config, &names(&["budget"]), Some(mail_only), None).await.unwrap();
        assert_eq!(shown["agents"], json!(["budget"]));
        assert!(outlook::chosen(&config, "gpt") && !outlook::mail_for(&config, "gpt"));
        // 1.2: legacy per-item Outlook reopen is refused while it is isolated
        let refused = outlook::set_agents(&config, &names(&["budget", "gpt"]), None, None).await.unwrap_err();
        assert_eq!(refused.status.as_u16(), 409);
        assert!(!outlook::mail_for(&config, "gpt"));
        // Taking it out of isolation unlocks Outlook for OpenAI
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert!(outlook::mail_for(&config, "gpt"));
        let shown = outlook::view(&config, &outlook::all(&config));
        assert_eq!((&shown["agents"], shown.get("outside")), (&json!(["budget", "gpt"]), None));
        assert!(view(&config, &gpt).unwrap()["outside"].get("outlook").is_none());
        assert_eq!(guard_full_at(&config, &gpt, 2.0), Guard::default(), "the same provider: as the person set it");
        assert!(outlook::mail_for(&config, "gpt"));
        // another outside provider: off again, private_tools cleared
        set_model(&config, "gpt", ANTHROPIC);
        assert!(!outlook::mail_for(&config, "gpt"), "off before the guard sees Anthropic");
        assert!(guard_full_at(&config, &gpt, 3.0).outlook);
        assert!(!outlook::mail_for(&config, "gpt") && read(&config).private_tools.is_empty());
        // back on the person's own model: Outlook again, as they had it, once the guard took it out of the isolation
        // it had put it in (« Isoler », Alex 30/11: within 15 s, closed meanwhile)
        set_model(&config, "gpt", SPARK);
        assert!(guard_full_at(&config, &gpt, 4.0).outlook);
        assert!(outlook::mail_for(&config, "gpt") && read(&config).private_tools.is_empty());
        // taken out of isolation, then taken out by the person while outside: not given back on the return
        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 5.0);
        take_out(&config, &gpt, true, 5.5).unwrap();
        outlook::set_agents(&config, &names(&["budget", "gpt"]), None, None).await.unwrap();
        outlook::set_agents(&config, &names(&["budget"]), None, None).await.unwrap();
        assert!(!outlook::chosen(&config, "gpt") && read(&config).outlook_ok.is_empty());
        set_model(&config, "gpt", SPARK);
        guard_full_at(&config, &gpt, 6.0);
        assert!(!outlook::mail_for(&config, "gpt"), "the person's choice stays");
    }

    /// Choice B, « in doubt »: a model the bridge cannot tell has no Outlook, even before any guard saw it.
    #[test]
    fn choice_b_a_model_it_cannot_tell_has_no_outlook() {
        let (_dir, mut config) = place();
        outlook_for(&mut config, &["gpt"]);
        set_model(&config, "gpt", "model: {}\n");
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        assert_eq!(crate::outside_model::place(&config, &gpt), crate::outside_model::Place::Unknown);
        assert!(read(&config).outside.is_empty(), "never seen by the guard");
        assert!(!crate::outlook::mail_for(&config, "gpt") && crate::outlook::held(&config, "gpt"));
    }

    /// Review of shared-memory-1.1 (24/11), blocker: « Rallumer Outlook ? » answered for gpt on OpenAI, then the person
    /// disconnects Outlook (every agent taken out at once). Connecting it again — maybe another Microsoft account — must
    /// ask again: gpt is listed under `outside` (its line, « Rallumer Outlook ? », never chosen for the person when it is
    /// the only agent). Today `outlook_ok` survives the disconnection: gpt is shown as a normal agent, chosen d'office
    /// when alone, and gets the new account's mail, calendar and contacts on OpenAI without the question.
    #[tokio::test]
    async fn review_sm11_a_disconnection_forgets_rallumer_outlook() {
        use crate::outlook;
        let (_dir, mut config) = place();
        outlook_for(&mut config, &["budget"]);
        set_model(&config, "budget", EUROUTER);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        guard_full_at(&config, &gpt, 1.0);
        // 1.2: legacy Outlook reopen is refused while it is isolated, and stale outlook_ok never opens it
        assert_eq!(outlook::set_agents(&config, &names(&["budget", "gpt"]), None, None).await.unwrap_err().status.as_u16(), 409);
        update(&config, |s| {
            s.outlook_ok.insert("gpt".into(), "openai-codex".into());
        })
        .unwrap();
        assert!(!outlook::mail_for(&config, "gpt"), "legacy outlook_ok must not bypass private_tools");
        // Disconnecting Outlook clears any stale outlook_ok and reconnecting keeps gpt off while private_tools is OFF
        outlook_for(&mut config, &["budget", "gpt"]);
        outlook::disconnect(&config, None).await.unwrap();
        let shown = outlook::view(&config, &outlook::all(&config));
        assert!(shown.get("outside").is_none(), "no `outside` listing any more: {shown}");
        assert!(read(&config).outlook_ok.is_empty(), "stale outlook_ok kept after disconnection: {:?}", read(&config).outlook_ok);
        outlook_for(&mut config, &["gpt"]);
        assert!(!outlook::mail_for(&config, "gpt"), "gpt reads the reconnected mailbox on OpenAI while private_tools is OFF");
    }

    /// Alex 30/11: one switch, « Isoler », on self-hosted (`!config.cloud`) outside models: isolated by default; taken
    /// out (« Oui ») lifts shared memory, Carnet, Health (with its saved categories), Outlook, inter-agent links,
    /// `kept_from_cards`, `session_search` and « pour tous » tools together; isolated again re-engages them all;
    /// changing to a different outside provider or returning to a local model isolates it again; on cloud an outside
    /// model never leaves isolation.
    #[test]
    fn isoler_one_switch_and_provider_reset() {
        let (_dir, mut config) = place();
        config.cloud = false;
        outlook_for(&mut config, &["gpt", "budget"]);
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_categories(&config, "gpt", &["activity"]).unwrap();
        set_model(&config, "budget", EUROUTER);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        let budget = config.agent(Some("budget")).unwrap().clone();
        guard_full_at(&config, &gpt, 1.0);
        // Isolated by default on an outside model; not on a local/EU model
        assert_eq!(view(&config, &gpt).unwrap()["on"], json!(true));
        assert_eq!(view(&config, &gpt).unwrap()["outside"]["provider"], json!("openai-codex"));
        assert_eq!(view(&config, &budget), Some(json!({"on": false, "outside": null, "locked": false})));
        assert!(!out_of_isolation(&config, &gpt));
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"));
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"));
        assert!(!crate::outlook::mail_for(&config, "gpt") && kept_from_cards(&config, &gpt) && protected(&config, &gpt));
        assert!(!crate::tool_access::takes_all(&config, &gpt));

        // Flip ON: everything lifted together, Health categories restored, treated like a normal own agent
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert!(out_of_isolation(&config, &gpt));
        assert_eq!(view(&config, &gpt).unwrap()["on"], json!(false));
        assert!(enabled(&config, "gpt") && crate::notebook::enabled(&config, "gpt"));
        assert!(crate::health::enabled(&config, "gpt") && crate::health::categories(&config, "gpt") == ["activity"]);
        assert!(!crate::rules::isolated(&config, "gpt"));
        assert!(crate::outlook::mail_for(&config, "gpt") && !kept_from_cards(&config, &gpt) && !protected(&config, &gpt));
        assert!(crate::tool_access::takes_all(&config, &gpt));

        // Switching to a DIFFERENT outside provider (Anthropic): resets OFF immediately, guard re-engages everything
        set_model(&config, "gpt", ANTHROPIC);
        assert!(!out_of_isolation(&config, &gpt), "bound to OpenAI, immediately false on Anthropic");
        assert!(!crate::outlook::mail_for(&config, "gpt") && !crate::tool_access::takes_all(&config, &gpt));
        guard_full_at(&config, &gpt, 3.0);
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"));
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"));
        assert!(read(&config).private_tools.is_empty());

        // Turn ON for Anthropic, then flip back OFF: all protections restored and fresh session marked
        take_out(&config, &gpt, true, 4.0).unwrap();
        assert!(out_of_isolation(&config, &gpt) && crate::health::categories(&config, "gpt") == ["activity"]);
        take_out(&config, &gpt, false, 5.0).unwrap();
        assert!(!out_of_isolation(&config, &gpt));
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"));
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"));
        assert!(!crate::outlook::mail_for(&config, "gpt") && !crate::tool_access::takes_all(&config, &gpt));
        assert!(read(&config).fresh.contains_key("gpt"));

        // Turn ON for Anthropic, return to Spark, then back to Anthropic: must start OFF again
        take_out(&config, &gpt, true, 6.0).unwrap();
        set_model(&config, "gpt", SPARK);
        guard_full_at(&config, &gpt, 7.0);
        assert!(read(&config).private_tools.is_empty());
        set_model(&config, "gpt", ANTHROPIC);
        assert!(!out_of_isolation(&config, &gpt));

        // On cloud (`config.cloud = true`): an outside model never leaves isolation, and outside_restricted stays
        // fail-closed
        take_out(&config, &gpt, true, 8.0).unwrap();
        let mut cloud = config.clone();
        cloud.cloud = true;
        assert!(!out_of_isolation(&cloud, &gpt));
        assert_eq!(view(&cloud, &gpt).unwrap()["on"], json!(true));
        assert!(outside_restricted(&cloud, &gpt).is_some());
        assert!(take_out(&cloud, &gpt, true, 9.0).is_err());
    }

    /// The migration to « Isoler » (Alex 30/11) from a 1.1 place (no « Outils privés » migration yet): out of
    /// isolation only when everything was explicitly turned back on.
    #[test]
    fn isolation_migration_out_only_when_everything_was_explicitly_re_enabled() {
        let (_dir, mut config) = place();
        config.cloud = false;
        outlook_for(&mut config, &["gpt", "budget"]);
        set_model(&config, "gpt", CODEX);
        set_model(&config, "budget", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        let budget = config.agent(Some("budget")).unwrap().clone();

        // Case 1: gpt has everything back on EXCEPT Outlook is still held -> must migrate OFF
        // Case 2: budget has EVERYTHING back on (including Outlook) -> must migrate ON
        update(&config, |s| {
            s.outside.insert("gpt".into(), Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![], tools: vec![] });
            s.outside.insert("budget".into(), Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![], tools: vec![] });
            s.outlook_ok.insert("budget".into(), "openai-codex".into());
        })
        .unwrap();
        let tightened = migrate_isolation(&config);
        assert!(tightened.contains(&"gpt".to_string()) && !tightened.contains(&"budget".to_string()), "{tightened:?}");
        assert!(out_of_isolation(&config, &budget), "everything was back on -> ON");
        assert!(!out_of_isolation(&config, &gpt), "Outlook was still held -> OFF");
        assert!(!crate::notebook::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"), "partial state cleanly closed");
        assert!(crate::notebook::enabled(&config, "budget") && !crate::rules::isolated(&config, "budget"));
        assert!(read(&config).private_tools_migrated && read(&config).isolation_migrated);
        // Idempotent second run
        assert!(migrate_isolation(&config).is_empty());
    }

    #[test]
    fn red_confirm_p1_private_tools_on_must_not_stay_active_when_agent_becomes_others_facing() {
        let (_dir, mut config) = place();
        config.cloud = false;
        outlook_for(&mut config, &["gpt"]);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        guard_full_at(&config, &gpt, 1.0);
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert!(out_of_isolation(&config, &gpt));

        // Now gpt is shared with a relative (becomes others_facing): « Isoler » stays on its page (Alex 05/12), yet the
        // stored yes must not stay active: isolated on its outside model.
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"gpt": ["lea"]}}"#).unwrap();
        assert!(crate::vault::others_facing(&config, "gpt"));
        assert_eq!(view(&config, &gpt).unwrap()["on"], json!(true));
        assert!(!takes_outside_yes(&config, "gpt") && take_out(&config, &gpt, true, 3.0).is_err(), "never that yes");

        let on = out_of_isolation(&config, &gpt);
        let restricted = outside_restricted(&config, &gpt).is_some();
        let is_protected = protected(&config, &gpt);
        let cards_guarded = kept_from_cards(&config, &gpt);
        let outlook_ok = outlook_allowed(&config, &gpt);
        assert!(
            !on && restricted && is_protected && cards_guarded && !outlook_ok,
            "others_facing outside-model agent kept private_tools active: private_tools_on={on}, outside_restricted={restricted}, protected={is_protected}, kept_from_cards={cards_guarded}, outlook_allowed={outlook_ok}"
        );
    }

    /// Alex 05/12: the person isolates an agent with « Santé » so that what it knows of their health stays with it: on
    /// a model of ours or theirs, isolating takes its Carnet, shared memory and private tools as for any agent, never
    /// its « Santé »; taken out, it gets back what isolation took. Red before: isolating turned « Santé » off.
    #[test]
    fn isolating_a_health_agent_keeps_its_health() {
        let (_dir, config) = place();
        set_model(&config, "gpt", EUROUTER);
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_categories(&config, "gpt", &["activity", "sleep"]).unwrap();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        assert!(!crate::rules::isolated(&config, "gpt"), "never isolated by itself (Alex 05/12)");
        take_out(&config, &gpt, false, 1.0).unwrap();
        assert!(crate::rules::isolated(&config, "gpt") && isolated_now(&config, &gpt));
        assert!(!crate::notebook::enabled(&config, "gpt") && !enabled(&config, "gpt"), "its Carnet and memory go");
        assert!(crate::health::enabled(&config, "gpt"), "its « Santé » stays");
        assert_eq!(crate::health::categories(&config, "gpt"), ["activity", "sleep"]);
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert!(!crate::rules::isolated(&config, "gpt") && crate::notebook::enabled(&config, "gpt"));
        assert!(crate::health::enabled(&config, "gpt") && crate::health::categories(&config, "gpt") == ["activity", "sleep"]);
    }

    /// Alex 05/12: an agent shared with a relative has « Isoler » (the apps ask at the share); a project agent never.
    /// Red before: no « Isoler » for an agent shared with a relative.
    #[test]
    fn an_agent_shared_with_a_relative_has_isoler() {
        let (_dir, config) = place();
        set_model(&config, "gpt", EUROUTER);
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"gpt": ["lea"]}}"#).unwrap();
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        assert!(can_isolate(&config, "gpt") && !takes_outside_yes(&config, "gpt"));
        assert_eq!(view(&config, &gpt), Some(json!({"on": false, "outside": null, "locked": false})));
        take_out(&config, &gpt, false, 1.0).unwrap();
        assert!(crate::rules::isolated(&config, "gpt") && view(&config, &gpt).unwrap()["on"] == json!(true));
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert!(!crate::rules::isolated(&config, "gpt"));
        std::fs::write(data.join("project-agents.json"), r#"{"projects": {"budget": {"created": 1.0, "ends": 4102444800.0}}}"#)
            .unwrap();
        assert!(!can_isolate(&config, "budget") && view(&config, config.agent(Some("budget")).unwrap()).is_none());
    }

    /// Review of health-isolated-default, point 1 (the reviewer's probe): at the update from 1.1, an agent shared with
    /// a relative that had no link then stays isolated (it would write to the person's agents and read their folders,
    /// the health agent's too, while a relative talks to it); it comes out only when its shared memory alone was off
    /// (it had its links). Red before: « no link with another » took it out like any agent.
    #[test]
    fn the_update_never_opens_a_shared_agent_that_had_no_link() {
        let (_dir, config) = place();
        set_model(&config, "gpt", EUROUTER);
        set_model(&config, "budget", EUROUTER);
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"gpt": ["lea"], "budget": ["lea"]}}"#).unwrap();
        std::fs::write(
            data.join(crate::rules::FILE),
            serde_json::to_string(&json!({"version": 2, "isolated": ["budget", "gpt"], "migrated": {"notes": [
                "gpt: no link with another of the person's agents, isolated",
                "budget: its shared memory was off, isolated",
            ]}}))
            .unwrap(),
        )
        .unwrap();
        migrate_isolation(&config);
        let rules = crate::rules::load(&config);
        assert!(rules.is_isolated("gpt"), "no link in 1.1, none now: {:?}", rules.isolated);
        assert!(!rules.is_isolated("budget"), "its links of 1.1 kept");
        assert!(!crate::rules::allows(&config, "gpt", "budget") && !crate::rules::allows(&config, "budget", "gpt"));
        // a later start never undoes it (no other pass reads the notes again)
        ask_after_update(&config);
        migrate_isolation(&config);
        assert!(crate::rules::load(&config).is_isolated("gpt"));
    }

    /// Coordinator 05/12 (the review's question 1 b): once after the update, the apps ask « Isoler cet agent ? » for
    /// each agent that already had « Santé » or a share and is not isolated (`isolation.ask`); either answer ends it;
    /// a later start asks nothing more, and an agent given « Santé » after it is asked on the spot by the apps.
    #[test]
    fn isoler_cet_agent_is_asked_once_after_the_update() {
        let (_dir, mut config) = place();
        set_model(&config, "gpt", EUROUTER);
        set_model(&config, "budget", EUROUTER);
        let space = config.agents["budget"].space.clone().unwrap().replace("budget", "vie");
        std::fs::create_dir_all(std::path::Path::new(&space).join("profiles/vie/memories")).unwrap();
        std::fs::write(std::path::Path::new(&space).join("profiles/vie/config.yaml"), EUROUTER).unwrap();
        config.agents.insert("vie".into(), AgentConfig { name: "vie".into(), space: Some(space), ..Default::default() });
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"budget": ["lea"]}}"#).unwrap();
        ask_after_update(&config);
        assert_eq!(read(&config).ask_isolate, ["budget", "gpt"]);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        let vie = config.agent(Some("vie")).unwrap().clone();
        assert_eq!(view(&config, &gpt).unwrap()["ask"], json!(true));
        assert!(view(&config, &vie).unwrap().get("ask").is_none(), "neither « Santé » nor a share");
        // « Non »
        answered(&config, "gpt").unwrap();
        assert!(view(&config, &gpt).unwrap().get("ask").is_none());
        // « Oui »: isolated (rules_live.rs answers it too); never asked while isolated anyway
        let budget = config.agent(Some("budget")).unwrap().clone();
        take_out(&config, &budget, false, 1.0).unwrap();
        assert!(view(&config, &budget).unwrap().get("ask").is_none());
        // once: a later start adds nothing (« Santé » given later is asked by the apps on the spot)
        crate::health::set_enabled(&config, "vie", true).unwrap();
        ask_after_update(&config);
        assert!(view(&config, &vie).unwrap().get("ask").is_none());
    }

    #[test]
    fn p1_ineligible_transitions_tighten_and_strip_private_tools() {
        let (dir, mut config) = place();
        config.cloud = false;
        outlook_for(&mut config, &["gpt"]);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        guard_full_at(&config, &gpt, 1.0);
        take_out(&config, &gpt, true, 2.0).unwrap();
        assert!(out_of_isolation(&config, &gpt));

        // 1. Becoming by_hand (`host_home` set): it keeps « Isoler » (Alex 30/11: no more R0 exception) and the
        //    person's yes for this provider, never in for_all (`why: "by_hand"`); on cloud it fails closed.
        let mut by_hand_cfg = config.clone();
        by_hand_cfg.agents.get_mut("gpt").unwrap().host_home = Some(dir.path().to_string_lossy().into_owned());
        let gpt_hand = by_hand_cfg.agent(Some("gpt")).unwrap().clone();
        assert!(view(&by_hand_cfg, &gpt_hand).is_some());
        assert!(out_of_isolation(&by_hand_cfg, &gpt_hand));
        assert!(outlook_allowed(&by_hand_cfg, &gpt_hand));
        assert_eq!(crate::tool_access::never_why(&by_hand_cfg, &gpt_hand), Some("by_hand"));
        let mut cloud_hand = by_hand_cfg.clone();
        cloud_hand.cloud = true;
        assert!(isolated_now(&cloud_hand, &gpt_hand));
        assert!(!outlook_allowed(&cloud_hand, &gpt_hand));

        // 2. Becoming shared with a relative: guard actively clears private_tools, disables Carnet & isolates;
        //    later un-sharing must keep private_tools OFF.
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"gpt": ["lea"]}}"#).unwrap();
        let tightened = guard_full_at(&config, &gpt, 3.0);
        assert!(tightened.changed.notebook && !crate::notebook::enabled(&config, "gpt"));
        assert!(crate::rules::isolated(&config, "gpt"));
        assert!(!read(&config).private_tools.contains_key("gpt"));
        std::fs::write(data.join("agent-shares.json"), r#"{"shared": {}}"#).unwrap();
        assert!(!out_of_isolation(&config, &gpt), "un-sharing must not silently restore private_tools");

        // 3. Re-enable private_tools, then become a household receiver (Way::In): readers treat private_tools
        //    as OFF immediately, and guard strips Carnet & private_tools without breaking rules::opens_to.
        take_out(&config, &gpt, true, 4.0).unwrap();
        assert!(out_of_isolation(&config, &gpt) && crate::notebook::enabled(&config, "gpt"));
        crate::rules::change(&config, |r| {
            let h = r.households.entry("lea".into()).or_default();
            h.incoming = crate::rules::Rule::only(["gpt"]);
            h.theirs = Some(crate::rules::Theirs {
                incoming: crate::rules::Rule::only(["gpt"]),
                ..Default::default()
            });
        })
        .unwrap();
        assert!(crate::vault::others_facing(&config, "gpt"));
        assert!(!out_of_isolation(&config, &gpt));
        assert!(outside_restricted(&config, &gpt).is_some());
        assert!(protected(&config, &gpt) && kept_from_cards(&config, &gpt) && !outlook_allowed(&config, &gpt));
        let _ = guard_full_at(&config, &gpt, 5.0);
        assert!(!crate::notebook::enabled(&config, "gpt"));
        assert!(!read(&config).private_tools.contains_key("gpt"));
        let world = crate::rules::World::of(&config, false);
        assert!(
            crate::rules::opens_to(&world, &crate::rules::load(&config), "lea", "gpt"),
            "household receiver must stay open to the linked household while private tools are stripped"
        );
    }

    #[test]
    fn red_confirm_p2_migrate_private_tools_unreadable_connections_never_enables_private_tools() {
        let (_dir, mut config) = place();
        config.cloud = false;
        config.outlook = crate::outlook::Settings { enabled: true };
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        // Pre-1.2: shared memory, Carnet, links all back on, EXCEPT Outlook was NEVER re-enabled (not in outlook_ok),
        // and connections.json.enc is sealed/unreadable at startup.
        update(&config, |s| {
            s.outside.insert(
                "gpt".into(),
                Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![], tools: vec![] },
            );
        })
        .unwrap();
        let conn_dir = PathBuf::from(config.data_dir()).join("connections");
        std::fs::create_dir_all(&conn_dir).unwrap();
        std::fs::write(conn_dir.join("connections.json.enc"), "not-decryptable-yet").unwrap();

        let _ = migrate_isolation(&config);
        assert!(
            !out_of_isolation(&config, &gpt) && !read(&config).private_tools_migrated,
            "unreadable connections.json.enc caused Outlook::held=false and silently enabled private_tools={}, migrated={}",
            out_of_isolation(&config, &gpt),
            read(&config).private_tools_migrated
        );
    }

    #[test]
    fn red_confirm_p3a_migrate_private_tools_never_overwrites_corrupted_shared_memory_file() {
        let (_dir, mut config) = place();
        config.cloud = false;
        let file = path(&config);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let broken = "{corrupted-shared-memory-json";
        std::fs::write(&file, broken).unwrap();

        let _ = migrate_isolation(&config);
        let after = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            after, broken,
            "migrate_private_tools overwrote corrupted agent_shared_memory.json with: {after}"
        );
    }

    #[test]
    fn red_confirm_p3b_migrate_private_tools_defers_when_agent_rules_unreadable() {
        let (_dir, mut config) = place();
        config.cloud = false;
        set_model(&config, "gpt", CODEX);
        update(&config, |s| {
            s.outside.insert(
                "gpt".into(),
                Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![], tools: vec![] },
            );
        })
        .unwrap();
        let rules_file = PathBuf::from(config.data_dir()).join(crate::rules::FILE);
        std::fs::create_dir_all(rules_file.parent().unwrap()).unwrap();
        std::fs::write(&rules_file, "{corrupted-rules").unwrap();
        assert!(crate::rules::load(&config).closed);

        let _ = migrate_isolation(&config);
        assert!(
            !read(&config).private_tools_migrated && crate::notebook::enabled(&config, "gpt"),
            "migrate_private_tools finalized migration and disabled Carnet on unreadable agent-rules.json: migrated={}, notebook={}",
            read(&config).private_tools_migrated,
            crate::notebook::enabled(&config, "gpt")
        );
    }

    #[test]
    fn p2_and_p3b_migration_retries_and_succeeds_once_files_are_readable() {
        let (_dir, mut config) = place();
        config.cloud = false;
        config.outlook = crate::outlook::Settings { enabled: true };
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        update(&config, |s| {
            s.outside.insert(
                "gpt".into(),
                Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![], tools: vec![] },
            );
        })
        .unwrap();
        let conn_dir = PathBuf::from(config.data_dir()).join("connections");
        std::fs::create_dir_all(&conn_dir).unwrap();
        std::fs::write(conn_dir.join("connections.json.enc"), "not-decryptable-yet").unwrap();
        // Unreadable connections: held() fails closed (true), migration defers.
        assert!(crate::outlook::held(&config, "gpt"));
        assert!(migrate_isolation(&config).is_empty());
        assert!(!read(&config).private_tools_migrated);

        // Next start: connections.json.enc is readable and lists gpt (without outlook_ok) -> migrates OFF cleanly.
        outlook_for(&mut config, &["gpt"]);
        let tightened = migrate_isolation(&config);
        assert!(tightened.contains(&"gpt".to_string()));
        assert!(!out_of_isolation(&config, &gpt));
        assert!(read(&config).private_tools_migrated);
    }

    #[test]
    fn red_confirm_p4_apply_private_tools_on_is_atomic_when_rules_unreadable() {
        let (_dir, mut config) = place();
        config.cloud = false;
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_categories(&config, "gpt", &["activity"]).unwrap();
        guard_full_at(&config, &gpt, 1.0);
        assert!(!crate::notebook::enabled(&config, "gpt") && !crate::health::enabled(&config, "gpt"));

        let rules_file = PathBuf::from(config.data_dir()).join(crate::rules::FILE);
        std::fs::write(&rules_file, "{corrupted-rules").unwrap();
        let res = take_out(&config, &gpt, true, 2.0);
        assert!(res.is_err(), "expected Err when agent-rules.json is unreadable");
        assert!(
            !crate::notebook::enabled(&config, "gpt") && !crate::health::enabled(&config, "gpt"),
            "failed take_out(on=true) leaked Carnet={} and Health={} ON while private_tools_on={}",
            crate::notebook::enabled(&config, "gpt"),
            crate::health::enabled(&config, "gpt"),
            out_of_isolation(&config, &gpt)
        );
    }

    #[test]
    fn p4_apply_private_tools_on_rolls_back_when_later_step_fails() {
        let (_dir, mut config) = place();
        config.cloud = false;
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_categories(&config, "gpt", &["activity"]).unwrap();
        guard_full_at(&config, &gpt, 1.0);
        assert!(crate::rules::isolated(&config, "gpt"));
        assert!(!crate::notebook::enabled(&config, "gpt") && !crate::health::enabled(&config, "gpt"));

        // Make Health's agents.json unwritable (replace file with a directory) so rules & Carnet succeed first,
        // then health::set_enabled fails -> rules.isolated and Carnet must both be rolled back!
        let health_file = PathBuf::from(config.data_dir()).join("health/agents.json");
        let _ = std::fs::remove_file(&health_file);
        std::fs::create_dir_all(&health_file).unwrap();
        let res = take_out(&config, &gpt, true, 2.0);
        assert!(res.is_err(), "expected Err when health/agents.json cannot be written");
        assert!(
            crate::rules::isolated(&config, "gpt")
                && !crate::notebook::enabled(&config, "gpt")
                && !out_of_isolation(&config, &gpt),
            "rollback failed: isolated={}, notebook={}, private_tools_on={}",
            crate::rules::isolated(&config, "gpt"),
            crate::notebook::enabled(&config, "gpt"),
            out_of_isolation(&config, &gpt)
        );
    }

    #[test]
    fn red_review2_r4_apply_private_tools_on_preserves_non_default_health_categories_in_days() {
        let (_dir, mut config) = place();
        config.cloud = false;
        set_model(&config, "gpt", SPARK);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_categories(&config, "gpt", &["activity", "body"]).unwrap();
        let days = PathBuf::from(config.data_dir()).join("health/days");
        std::fs::create_dir_all(&days).unwrap();
        let day_path = days.join("2026-11-28.json");
        std::fs::write(&day_path, r#"{"date":"2026-11-28","steps":8400,"weight_kg":72.5}"#).unwrap();

        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 1.0);
        let kept_while_off: Value = serde_json::from_str(&std::fs::read_to_string(&day_path).unwrap()).unwrap();
        assert_eq!(kept_while_off["weight_kg"], json!(72.5), "set_off_keeping_days kept weight_kg");

        take_out(&config, &gpt, true, 2.0).unwrap();
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&day_path).unwrap()).unwrap();
        assert_eq!(
            after.get("weight_kg"),
            Some(&json!(72.5)),
            "take_out(on=true) wiped non-default Health category `body` from kept day file: {after}"
        );
    }

    #[test]
    fn r4_guard_place_return_and_rollback_preserve_non_default_health_categories() {
        let (_dir, mut config) = place();
        config.cloud = false;
        set_model(&config, "gpt", SPARK);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_categories(&config, "gpt", &["activity", "body"]).unwrap();
        let days = PathBuf::from(config.data_dir()).join("health/days");
        std::fs::create_dir_all(&days).unwrap();
        let day_path = days.join("2026-11-28.json");
        std::fs::write(&day_path, r#"{"date":"2026-11-28","steps":8400,"weight_kg":72.5}"#).unwrap();

        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 1.0);
        // 1. Return to local model preserves weight_kg in day file
        set_model(&config, "gpt", SPARK);
        guard_full_at(&config, &gpt, 2.0);
        let after_return: Value = serde_json::from_str(&std::fs::read_to_string(&day_path).unwrap()).unwrap();
        assert_eq!(after_return.get("weight_kg"), Some(&json!(72.5)), "{after_return}");

        // 2. Back to CODEX, then fail take_out(on=true) at `update` (make shared_memory file unreadable/corrupt
        //    after pre-read? Better: make agent_shared_memory.json directory? Instead make data_dir/agent_shared_memory.tmp a dir so rename fails!)
        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 3.0);
        let tmp_blocker = path(&config).with_extension("tmp");
        std::fs::create_dir_all(&tmp_blocker).unwrap();
        assert!(take_out(&config, &gpt, true, 4.0).is_err());
        let _ = std::fs::remove_dir_all(&tmp_blocker);
        assert!(!crate::health::enabled(&config, "gpt"));
        let after_rollback: Value = serde_json::from_str(&std::fs::read_to_string(&day_path).unwrap()).unwrap();
        assert_eq!(
            after_rollback.get("weight_kg"),
            Some(&json!(72.5)),
            "rollback wiped non-default Health category `body` from kept day file: {after_rollback}"
        );
    }

    #[tokio::test]
    async fn red_review3_f1_guard_before_and_follow_must_not_be_undone_before_config_write() {
        let (_dir, mut config) = place();
        config.cloud = false;
        set_model(&config, "budget", SPARK);
        set_model(&config, "gpt", SPARK);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        // Normal agent with Carnet ON, Health ON, limited calendar, for-all contacts, and NOT isolated.
        crate::notebook::set_enabled(&config, "gpt", true).unwrap();
        crate::health::set_enabled(&config, "gpt", true).unwrap();
        crate::calendar::set_agents_locked(&config, &["budget".into(), "gpt".into()]).unwrap();
        crate::contacts::set_agents_locked(&config, &["budget".into(), "gpt".into()]).unwrap();
        crate::tool_access::change(&config, |s| {
            s.migrated = true;
            s.limited.insert("calendar".into());
            s.seen.insert("calendar".into());
            s.seen.insert("contacts".into());
        })
        .unwrap();

        // Call `guard_before_and_follow` while config.yaml STILL holds local SPARK (before model write).
        // `follow()` calling `agent_tools::register` -> `guard_full` must NOT undo `guard_before`!
        let _pending = guard_before_and_follow(std::sync::Arc::new(config.clone()), &gpt, "anthropic", "Anthropic").await;

        let nb_on = crate::notebook::enabled(&config, "gpt");
        let health_on = crate::health::enabled(&config, "gpt");
        let isolated = crate::rules::isolated(&config, "gpt");
        let cal_on = crate::calendar::enabled(&config, "gpt");
        let con_on = crate::contacts::enabled(&config, "gpt");
        assert!(
            !nb_on && !health_on && isolated && !cal_on && !con_on,
            "guard_before_and_follow was undone or failed to sync before config.yaml write: notebook={nb_on}, health={health_on}, isolated={isolated}, calendar={cal_on}, contacts={con_on}"
        );
    }
}
