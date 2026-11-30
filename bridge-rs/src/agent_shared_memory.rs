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
//! - **Outlook** (1.2 unified « Outils privés », Alex 29/11 13:12): an agent on an outside model, or one the bridge
//!   cannot tell, doesn't get the person's Outlook (outlook.rs `kept_on_the_place`, read from where its model runs at
//!   every call: a model changed by SSH counts at once), until the person switches « Outils privés » ON on a
//!   self-hosted place (`PUT /v1/agents/{id}/private-tools`, kept for that provider only). It stays chosen meanwhile,
//!   so a return to a model that is not outside gives it back as the person had it; a new outside provider starts OFF.
//!
//!     data_dir/agent_shared_memory.json   {"off": [agent], "outside": {agent: {"provider", "label", "at", "off": [what]}},
//!                                          "outlook_ok": {agent: provider}}  (0600)
//!     PUT /v1/agents/{agent_id}/shared-memory {on} → {id, on}   404 unknown agent, 409 others_facing, 400 by_hand
//!
//! `GET /v1/agents/{agent_id}/settings` gives `shared_memory: {on, outside: {provider, label, since, outlook?} | null}`
//! (agents_admin.rs; `outlook: true` while it is chosen in Outlook and off for this model),
//! absent for an agent without the setting: its presence tells the apps this bridge has it
//! (contracts/shared-memory/cases.json). An app 1.0 doesn't show it: the bridge applies the defaults and the cleaning
//! all the same.
//!
//! The log says « shared memory on → off · agent X », nothing else. No Python counterpart.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::put;
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agents_admin::pyyaml::Yaml;
use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::py;
use crate::web::{self, ApiResult, HttpError, JsonObject};

/// What a 409 says: an agent other people talk to has no shared memory.
pub const OTHERS_FACING: &str = "others_facing";
/// What a 400 says: an agent set up by hand keeps its own memory.
pub const BY_HAND: &str = "by_hand";
/// What a 400 says: « Outils privés » only applies to an agent on an outside (or unknown) model.
pub const NOT_OUTSIDE: &str = "not_outside";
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
    /// the profiles whose `memory.user_profile_enabled: false` the bridge wrote (review R7: one the person wrote
    /// stays)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profile_off: Vec<String>,
    /// the agents on an outside model whose Outlook the person turned back on, knowingly: for which provider (choice
    /// B, Alex 24/11; [`outlook_allowed`])
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outlook_ok: BTreeMap<String, String>,
    /// Self-hosted only (`!config.cloud`, Alex 29/11 13:12): agents on an outside (or unknown) model for which the
    /// person explicitly switched « Outils privés » ON, keyed by agent → provider id. Switching to another outside
    /// provider or returning to Own/Europe clears it so a new outside provider starts OFF by default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub private_tools: BTreeMap<String, String>,
    /// One-time migration to the unified « Outils privés » switch (Alex 29/11 13:12) completed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private_tools_migrated: bool,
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

/// Whether « Outils privés » is explicitly turned ON for `agent` on a self-hosted place (`!config.cloud`) for its
/// current outside (or unknown) provider (Alex 29/11 13:12). Never true on cloud (`config.cloud == true`) or when the
/// agent is no longer eligible (`!has_setting`: others-facing or by-hand).
pub fn private_tools_on(config: &Config, agent: &AgentConfig) -> bool {
    private_tools_on_in(config, agent, &read(config))
}

fn private_tools_on_for(config: &Config, agent: &AgentConfig, provider: &str, stored: &Stored) -> bool {
    !config.cloud
        && has_setting(config, &agent.name)
        && stored.private_tools.get(&agent.name).map(String::as_str) == Some(provider)
}

fn private_tools_on_in(config: &Config, agent: &AgentConfig, stored: &Stored) -> bool {
    let Some((provider, _)) = outside_now(config, agent) else {
        return false;
    };
    private_tools_on_for(config, agent, &provider, stored)
}

/// Whether `agent` is currently restricted by an outside (or unknown) model: on an outside/unknown model AND
/// « Outils privés » is NOT turned on (or on cloud / ineligible agent, where the switch cannot be active).
pub fn outside_restricted(config: &Config, agent: &AgentConfig) -> Option<(String, String)> {
    let outside = outside_now(config, agent)?;
    if private_tools_on_for(config, agent, &outside.0, &read(config)) {
        return None;
    }
    Some(outside)
}

/// Whether an outside/unknown model blocks explicit private-tool assignment or runtime access (Outlook, phone
/// calendar/contacts/reminders, Google Calendar, mailboxes, Obsidian, Drives, Connections, `limited` tools).
///
/// On a self-hosted place (`!config.cloud`), an agent set up by hand (`!runs_profile`: unmanaged Hermes without
/// `[hermes]` hub, `host_home`, or `hands_off`) that does not face other people (`!vault::others_facing`) has no
/// « Outils privés » switch (`private_tools_view == None`, `PUT /v1/agents/{id}/private-tools` -> `400 by_hand`)
/// and is already excluded from automatic `"for": "all"` tools (`tool_access::never_why` == `"by_hand"`). Returning
/// `None` here avoids dead-end `409 outside_model` refusals for self-hosted by-hand installs (R0), while cloud
/// (`config.cloud == true`), managed profiles (`runs_profile`), and `others_facing` agents always fail closed.
pub fn private_tool_outside_blocked(config: &Config, agent: &AgentConfig) -> Option<(String, String)> {
    if !config.cloud
        && !runs_profile(config, &agent.name)
        && !crate::vault::others_facing(config, &agent.name)
    {
        return None;
    }
    outside_restricted(config, agent)
}

/// Human-readable refusal message when `outside_restricted` blocks a private tool for `agent`.
/// Only tells the person to turn on « Outils privés » when that switch actually exists for `agent`
/// (`!config.cloud && has_setting`).
pub fn outside_refusal_message(config: &Config, agent: &str) -> String {
    if !config.cloud && has_setting(config, agent) {
        format!("{agent} runs on an outside model: turn on « Outils privés » on its page first")
    } else {
        format!("{agent} runs on an outside model and cannot use private tools on this place")
    }
}

/// Standard HTTP `409 outside_model` error for legacy/direct private-tool routes.
pub fn outside_refusal_http(config: &Config, agent: &str) -> HttpError {
    HttpError::json(
        409,
        json!({
            "code": "outside_model",
            "detail": outside_refusal_message(config, agent),
        }),
    )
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
/// shared memory off, or a model outside or that it cannot tell (unless « Outils privés » is ON). No handover into
/// its memory, no imported facts, no Carnet or Health offered on a card (tool_asks.rs).
pub fn protected(config: &Config, agent: &AgentConfig) -> bool {
    runs_profile(config, &agent.name) && (turned_off(config, &agent.name) || outside_restricted(config, agent).is_some())
}

/// Whether the Carnet and Health are kept off `agent`'s cards (tool_asks.rs: its own asks, « Aussi pour… », an answer
/// to a card waiting from before; review C3): a model outside, or one the bridge cannot tell once the protection
/// applied, unless « Outils privés » is ON. They come back on only from the app, with its explanation.
pub fn kept_from_cards(config: &Config, agent: &AgentConfig) -> bool {
    if private_tools_on(config, agent) {
        return false;
    }
    match effective_place(config, agent) {
        crate::outside_model::Place::Outside { .. } => true,
        crate::outside_model::Place::Unknown => read(config).outside.contains_key(&agent.name),
        _ => false,
    }
}

/// Whether `agent` may use the person's Outlook as far as the protection goes (outlook.rs `kept_on_the_place`;
/// unified « Outils privés », Alex 29/11 13:12): its model is ours or the person's own, OR on a self-hosted place
/// (`!config.cloud`) it is an eligible own agent with « Outils privés » switched ON for this provider.
/// Never true on cloud for an outside/unknown model; legacy `outlook_ok` never bypasses this at runtime.
pub fn outlook_allowed(config: &Config, agent: &AgentConfig) -> bool {
    private_tool_outside_blocked(config, agent).is_none()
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
    config.agent(Some(agent)).is_some() && crate::rules::load(config).is_isolated(agent)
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

/// Actively strips a stale `private_tools` entry and re-engages outside-model protections when an agent is no longer
/// eligible (`!has_setting`: shared with a relative, opened to a household, family/project, or set up by hand).
fn enforce_ineligible_place(
    config: &Config,
    agent: &AgentConfig,
    place: crate::outside_model::Place,
    now: f64,
) -> Guard {
    use crate::outside_model::Place;
    let name = agent.name.as_str();
    let stored = read(config);
    if !runs_profile(config, name) {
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
                Guarded { provider: provider.clone(), label, at, off, health: categories },
            );
        })?;
        out.changed.shared = shared_was_on || was_private_on;
        out.outlook = crate::outlook::chosen(config, name);
        out.link = crate::link_wallet::chosen(config, name);
        tracing::info!(
            target: "bipbridge::agents",
            agent = %name,
            provider = %provider,
            "outside model: agent no longer eligible for « Outils privés », protections re-engaged"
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
    if has_setting(&config, &agent.name) {
        return;
    }
    let stored = read(&config);
    let escaped_isolation = runs_profile(&config, &agent.name)
        && outside_restricted(&config, agent).is_some()
        && !is_household_receiver(&config, &agent.name)
        && {
            let r = crate::rules::load(&config);
            !r.closed && !r.is_isolated(&agent.name)
        };
    let needs_tighten = stored.private_tools.contains_key(&agent.name)
        || stored.outlook_ok.contains_key(&agent.name)
        || escaped_isolation
        || (runs_profile(&config, &agent.name)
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
        if !has_setting(&config, &agent.name) {
            enforce_ineligible(state, agent).await;
        } else if runs_profile(&config, &agent.name) && outside_restricted(&config, agent).is_some() {
            let _ = reisolate_outside(&config, &agent.name, py::time_time());
        }
    }
}

fn guard_place(config: &Config, agent: &AgentConfig, place: crate::outside_model::Place, now: f64) -> Guard {
    use crate::outside_model::Place;
    let name = agent.name.as_str();
    let stored = read(config);
    // An agent that became ineligible (`others_facing` or `by_hand`) while `private_tools` was stored must lose it
    // immediately instead of hitting the same-provider fast path.
    if !has_setting(config, name) && stored.private_tools.contains_key(name) {
        if matches!(place, Place::Outside { .. } | Place::Unknown) {
            return enforce_ineligible_place(config, agent, place, now);
        }
        let _ = update(config, |s| {
            s.private_tools.remove(name);
            s.outlook_ok.remove(name);
        });
    }
    let record = stored.outside.get(name).cloned();
    // Defense in depth (R1): never take the same-provider fast path when an outside-restricted managed agent is no
    // longer a household_receiver yet still escaped `rules.isolated` (e.g. after household unlink or share removal).
    let same_outside = matches!(
        (&place, &record),
        (Place::Outside { provider, .. }, Some(g)) if g.provider == *provider
    ) || matches!((&place, &record), (Place::Unknown, Some(_)));
    if same_outside {
        if runs_profile(config, name) && outside_restricted(config, agent).is_some() {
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
    if !runs_profile(config, name) {
        return Guard::default();
    }
    let mut out = Guard::default();
    let result: anyhow::Result<()> = (|| {
        match (target, record) {
            (Some((provider, label)), before) => {
                // what was turned off for an earlier provider stays noted (a return gives it back)
                let before_categories = before.as_ref().map(|g| g.health.clone()).unwrap_or_default();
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
                    // Outlook & « Outils privés » allowed on another provider: reset on this new provider
                    s.outlook_ok.retain(|a, p| a != name || *p == provider);
                    s.private_tools.retain(|a, p| a != name || *p == provider);
                    s.outside.insert(name.to_string(), Guarded { provider: provider.clone(), label, at: now, off, health: categories });
                })?;
                out.changed.shared = shared_on;
                out.outlook = crate::outlook::chosen(config, name);
                out.link = crate::link_wallet::chosen(config, name);
                tracing::info!(target: "bipbridge::agents", agent = %name, provider = %provider,
                    "outside model: shared memory, Carnet, Health, Outlook and links off by default");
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
                    s.outlook_ok.remove(name); // a next outside model asks again (choice B)
                    s.private_tools.remove(name); // a next outside model starts with « Outils privés » OFF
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

/// `isolation` in the agent's settings (agents_admin.rs `read_settings`, 1.2: « Isoler » took the place of « Mémoire
/// partagée »): `on` (rules.rs: no links, out of the shared memory), `outside.since`: when the protection of an outside
/// model applied (the apps say it, and ask before « Ne plus isoler »). None for an agent other people talk to (it is
/// apart already: no « Isoler »), or one set up by hand (its links still follow the rules' screen).
pub fn view(config: &Config, agent: &AgentConfig) -> Option<Value> {
    if !has_setting(config, &agent.name) {
        return None;
    }
    let stored = read(config);
    let outside = outside_now(config, agent).map(|(provider, label)| {
        let since = stored.outside.get(&agent.name).filter(|g| g.provider == provider).map(|g| g.at);
        let mut shown = json!({"provider": provider, "label": label, "since": since});
        if crate::outlook::held(config, &agent.name) {
            shown["outlook"] = json!(true); // chosen in Outlook, off for it (« Rallumer Outlook ? », choice B)
        }
        shown
    });
    Some(json!({"on": crate::rules::isolated(config, &agent.name), "outside": outside}))
}

/// `private_tools` in the agent's settings (agents_admin.rs `read_settings`; Alex 29/11 13:12):
/// ONLY for self-hosted (`!config.cloud`) own agents (`has_setting`) running on an outside or unknown model.
/// Absent on cloud (« Tout compris »), on local/European models, on others-facing agents, and on by-hand agents.
pub fn private_tools_view(config: &Config, agent: &AgentConfig) -> Option<Value> {
    if config.cloud || !has_setting(config, &agent.name) {
        return None;
    }
    let (provider, label) = outside_now(config, agent)?;
    let on = read(config).private_tools.get(&agent.name) == Some(&provider);
    Some(json!({"on": on, "provider": provider, "label": label}))
}

/// Turns « Outils privés » ON or OFF for `agent` (self-hosted outside/unknown model, Alex 29/11 13:12):
/// - ON: lifts shared memory, Carnet, previously-guarded Health (restoring categories), inter-agent links, Outlook,
///   and « pour tous » tools together so the agent is treated like any normal own agent;
/// - OFF: re-engages all those protections together and marks conversations for fresh sessions.
pub fn apply_private_tools(config: &Config, agent: &AgentConfig, on: bool, now: f64) -> anyhow::Result<Guard> {
    if config.cloud {
        anyhow::bail!("not available on cloud");
    }
    if on && !has_setting(config, &agent.name) {
        anyhow::bail!("this agent cannot enable private tools");
    }
    let Some((provider, label)) = outside_now(config, agent) else {
        anyhow::bail!("this agent is not on an outside model");
    };
    let name = agent.name.as_str();
    let stored = read_checked(config)?;
    let mut out = Guard::default();
    if on {
        let rules_now = crate::rules::load(config);
        if rules_now.closed {
            anyhow::bail!("agent-rules.json can't be read: fix or remove it first");
        }
        let before = stored.outside.get(name).cloned();
        let had = |what: &str| before.as_ref().is_some_and(|g| g.off.iter().any(|w| w == what));
        let mut isolated_removed = false;
        let mut notebook_enabled_now = false;
        let mut health_enabled_now = false;
        let res: anyhow::Result<()> = (|| {
            if rules_now.is_isolated(name) {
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
            if !crate::notebook::enabled(config, name) && crate::notebook::set_enabled(config, name, true)? {
                notebook_enabled_now = true;
                out.changed.notebook = true;
            }
            if had(HEALTH) {
                let cats: &[String] = before.as_ref().map(|g| g.health.as_slice()).unwrap_or(&[]);
                if crate::health::set_enabled_with_categories(config, name, cats)? {
                    health_enabled_now = true;
                    out.health = true;
                }
            }
            update(config, |s| {
                let was_off = s.off.iter().any(|a| a == name);
                s.off.retain(|a| a != name);
                out.changed.shared = was_off;
                s.private_tools.insert(name.to_string(), provider.clone());
                s.outlook_ok.remove(name);
                let at = s.outside.get(name).filter(|g| g.provider == provider).map(|g| g.at).unwrap_or(now);
                s.outside.insert(
                    name.to_string(),
                    Guarded { provider: provider.clone(), label: label.clone(), at, off: Vec::new(), health: Vec::new() },
                );
            })?;
            Ok(())
        })();
        if let Err(err) = res {
            // Roll back every partial mutation so a failed ON never leaves Carnet, Health, or links open on disk.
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
        out.outlook = crate::outlook::chosen(config, name);
        out.link = crate::link_wallet::chosen(config, name);
        tracing::info!(target: "bipbridge::agents", agent = %name, provider = %provider, "outside model: « Outils privés » turned ON");
    } else {
        let before = stored.outside.get(name).cloned();
        let before_categories = before.as_ref().map(|g| g.health.clone()).unwrap_or_default();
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
        if !crate::rules::load(config).is_isolated(name) {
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
        update(config, |s| {
            if shared_on {
                s.off.retain(|a| a != name);
                s.off.push(name.to_string());
            }
            s.fresh.insert(name.to_string(), iso_now());
            s.private_tools.remove(name);
            s.outlook_ok.remove(name);
            let at = s.outside.get(name).filter(|g| g.provider == provider).map(|g| g.at).unwrap_or(now);
            s.outside.insert(
                name.to_string(),
                Guarded { provider: provider.clone(), label: label.clone(), at, off, health: categories },
            );
        })?;
        out.changed.shared = shared_on;
        out.outlook = crate::outlook::chosen(config, name);
        out.link = crate::link_wallet::chosen(config, name);
        tracing::info!(target: "bipbridge::agents", agent = %name, provider = %provider, "outside model: « Outils privés » turned OFF");
    }
    Ok(out)
}

/// One-time migration at start to the unified « Outils privés » switch (validated by Alex 29/11 13:12):
/// - Self-hosted (`!config.cloud`) only.
/// - For each own agent on an outside/unknown model: ON iff EVERYTHING was already explicitly turned back on for its
///   current provider (shared memory, inter-agent links, Carnet, Health if guarded, Outlook if chosen); otherwise OFF
///   (fail-closed, re-engaging unified protection for partially re-opened agents).
///
/// Returns the names of agents whose state was tightened so background startup can sync their memory/tools/sessions.
pub fn migrate_private_tools(config: &Config) -> Vec<String> {
    if config.cloud {
        return Vec::new();
    }
    // P3a: never overwrite a corrupted/unreadable agent_shared_memory.json with defaults.
    let stored = match read_checked(config) {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(error = %err, "private_tools migration deferred: agent_shared_memory.json unreadable");
            return Vec::new();
        }
    };
    if stored.private_tools_migrated {
        return Vec::new();
    }
    // P3b: never finalize migration or disable tools when agent-rules.json is unreadable (`Rules::closed()`).
    let rules = crate::rules::load(config);
    if rules.closed {
        tracing::warn!("private_tools migration deferred: agent-rules.json unreadable");
        return Vec::new();
    }
    // P2: when Outlook is enabled, never treat an unreadable/sealed connections.json.enc as "not held".
    let outlook_accounts = if config.outlook.enabled {
        match crate::outlook::all_checked(config) {
            Ok(accounts) => accounts,
            Err(err) => {
                tracing::warn!(error = %err, "private_tools migration deferred: connections store unreadable");
                return Vec::new();
            }
        }
    } else {
        Vec::new()
    };
    let now = py::time_time();
    let mut to_follow = Vec::new();
    let mut all_ok = true;
    for agent in config.agents.values() {
        if !has_setting(config, &agent.name) {
            continue;
        }
        let Some((provider, _)) = outside_now(config, agent) else {
            continue;
        };
        let name = agent.name.as_str();
        let outlook_chosen = outlook_accounts.iter().any(|a| a.link.agents.iter().any(|x| x == name));
        let outlook_was_held = outlook_chosen
            && stored.private_tools.get(name) != Some(&provider)
            && stored.outlook_ok.get(name) != Some(&provider);
        let all_back_on = stored.outside.get(name).is_some_and(|g| {
            g.provider == provider
                && !stored.off.iter().any(|a| a == name)
                && !rules.is_isolated(name)
                && crate::notebook::enabled(config, name)
                && !g.off.iter().any(|w| matches!(w.as_str(), SHARED | NOTEBOOK | HEALTH | LINKS))
                && !outlook_was_held
        });
        if all_back_on {
            if let Err(err) = update(config, |s| {
                s.private_tools.insert(name.to_string(), provider.clone());
                s.outlook_ok.remove(name);
            }) {
                all_ok = false;
                tracing::warn!(agent = %name, error = %err, "private_tools migration not written");
            } else {
                tracing::info!(target: "bipbridge::agents", agent = %name, provider = %provider,
                    "outside model migration: all protections already lifted, « Outils privés » ON");
            }
        } else if stored.outside.contains_key(name) {
            let had_outlook_ok = stored.outlook_ok.contains_key(name);
            match apply_private_tools(config, agent, false, now) {
                Ok(guard) => {
                    if guard.any() || had_outlook_ok {
                        to_follow.push(name.to_string());
                    }
                    tracing::info!(target: "bipbridge::agents", agent = %name, provider = %provider,
                        "outside model migration: partial or protected state, « Outils privés » OFF");
                }
                Err(err) => {
                    all_ok = false;
                    tracing::warn!(agent = %name, error = %format!("{err:#}"), "private_tools migration OFF failed");
                }
            }
        } else if stored.outlook_ok.contains_key(name) {
            if let Err(err) = update(config, |s| {
                s.outlook_ok.remove(name);
            }) {
                all_ok = false;
                tracing::warn!(agent = %name, error = %err, "private_tools migration outlook_ok cleanup failed");
            }
        }
    }
    if all_ok {
        if let Err(err) = update(config, |s| {
            s.private_tools_migrated = true;
        }) {
            tracing::warn!(error = %err, "private_tools migration flag not written");
        }
    }
    to_follow
}

/// Background follow-up for agents tightened during `migrate_private_tools`.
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
    for attempt in 1..=9 {
        let title = format!("{base} · {}", if attempt == 1 { since.chars().take(16).collect::<String>() } else { format!("{since} ({attempt})") });
        match hermes.create_session(agent, &title).await {
            Ok(session) => {
                if let Err(exc) = threads.link(agent, thread, &session).await {
                    tracing::warn!(agent = %agent.name, error = %format!("{exc:#}"), "a new session not linked");
                    return None;
                }
                tracing::info!(target: "bipbridge::agents", agent = %agent.name, thread = %thread.id,
                    "a conversation goes on in a new session, without what was said before");
                return Some(session);
            }
            Err(crate::hermes::HermesError::Http { status: 400 | 409, .. }) => continue,
            Err(exc) => {
                tracing::warn!(agent = %agent.name, error = %exc, "a new session not made for a conversation");
                return None;
            }
        }
    }
    None
}

/// Review 2, B2-a: before a turn of the agent starts (the send path): an outside model it went to without the bridge
/// seeing it yet (changed by SSH, the bridge just started or updated) is protected now, not at the next round, so its
/// conversation goes on in a new session at once.
pub async fn guard_on_send(config: std::sync::Arc<Config>, agent: &AgentConfig) {
    if !runs_profile(&config, &agent.name) {
        return;
    }
    let _ = guard_and_follow(config, agent).await;
}

// --- the app's route ---------------------------------------------------------------------------------------------------

/// `PUT /v1/agents/{agent_id}/private-tools` `{"on": true|false}` → `{"id", "on", "provider", "label"}`.
/// Self-hosted (`!config.cloud`) only (404 on cloud, 404 unknown agent, 409 `others_facing`, 400 `by_hand` /
/// `not_outside` / invalid `on`).
async fn put_private_tools(
    State(state): State<AppState>,
    UrlPath(agent_id): UrlPath<String>,
    JsonObject(body): JsonObject,
) -> ApiResult<Response> {
    let config = state.config();
    if config.cloud {
        return Err(HttpError::not_found());
    }
    let on = body
        .get("on")
        .and_then(Value::as_bool)
        .ok_or_else(|| HttpError::new(400, "on: true or false"))?;
    let agent = config.agent(Some(&agent_id)).cloned().ok_or_else(HttpError::not_found)?;
    if crate::vault::others_facing(&config, &agent.name) {
        return Err(HttpError::json(409, json!({"code": OTHERS_FACING})));
    }
    if !runs_profile(&config, &agent.name) {
        return Err(HttpError::json(400, json!({"code": BY_HAND})));
    }
    let Some((provider, label)) = outside_now(&config, &agent) else {
        return Err(HttpError::json(400, json!({"code": NOT_OUTSIDE, "detail": "this agent is not on an outside model"})));
    };
    let guard = {
        let _lock = crate::agents_admin::LOCK.lock().await;
        apply_private_tools(&config, &agent, on, py::time_time())?
    };
    let links_changed = guard.links.is_some();
    follow(state.config(), &agent.name, true, guard.links).await;
    if !on {
        fresh_sessions(&state).await;
    }
    if links_changed {
        let told: Vec<String> = crate::rules::World::of(&state.config(), false).linked.into_iter().collect();
        if !told.is_empty() {
            crate::rules_live::tell_all(&state, &told).await;
        }
    }
    Ok(web::ok(json!({
        "id": agent.name,
        "on": on,
        "provider": provider,
        "label": label,
    })))
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    Router::new().route("/agents/{agent_id}/private-tools", put(put_private_tools))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Some(json!({"on": true, "outside": {"provider": "openai-codex", "label": "OpenAI", "since": 1.0}}))
        );
        assert_eq!(view(&config, &budget), Some(json!({"on": false, "outside": null})));
        // once: the person turns « Outils privés » ON knowingly (1.2); the next start leaves them on
        apply_private_tools(&config, &gpt, true, 2.0).unwrap();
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
        config.agents.get_mut("gpt").unwrap().host_home = Some(dir.path().to_string_lossy().into_owned());
        assert_eq!(view(&config, config.agent(Some("gpt")).unwrap()), None, "set up by hand");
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
        // the person turns « Outils privés » ON knowingly (1.2): still doubt, it stays on
        apply_private_tools(&config, &gpt, true, 2.0).unwrap();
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
        // its page says so (and the pop-up names Outlook), the Outlook screen too
        assert_eq!(view(&config, &gpt).unwrap()["outside"]["outlook"], json!(true));
        let shown = outlook::view(&config, &outlook::all(&config));
        assert_eq!((&shown["agents"], &shown["outside"]), (&json!(["budget"]), &json!({"gpt": "OpenAI"})));
        // the app changes what they use (gpt shown off, so left out): gpt stays chosen, still off
        let mail_only = crate::outlook::PartsBody { mail: Some(true), calendar: Some(false), contacts: Some(false), contacts_write: None };
        let (shown, _) = outlook::set_agents(&config, &names(&["budget"]), Some(mail_only), None).await.unwrap();
        assert_eq!(shown["agents"], json!(["budget"]));
        assert!(outlook::chosen(&config, "gpt") && !outlook::mail_for(&config, "gpt"));
        // 1.2: legacy per-item Outlook reopen is refused while « Outils privés » is OFF
        let refused = outlook::set_agents(&config, &names(&["budget", "gpt"]), None, None).await.unwrap_err();
        assert_eq!(refused.status.as_u16(), 409);
        assert!(!outlook::mail_for(&config, "gpt"));
        // Turning « Outils privés » ON unlocks Outlook for OpenAI
        apply_private_tools(&config, &gpt, true, 2.0).unwrap();
        assert!(outlook::mail_for(&config, "gpt"));
        let shown = outlook::view(&config, &outlook::all(&config));
        assert_eq!((&shown["agents"], &shown["outside"]), (&json!(["budget", "gpt"]), &json!({})));
        assert!(view(&config, &gpt).unwrap()["outside"].get("outlook").is_none());
        assert_eq!(guard_full_at(&config, &gpt, 2.0), Guard::default(), "the same provider: as the person set it");
        assert!(outlook::mail_for(&config, "gpt"));
        // another outside provider: off again, private_tools cleared
        set_model(&config, "gpt", ANTHROPIC);
        assert!(!outlook::mail_for(&config, "gpt"), "off before the guard sees Anthropic");
        assert!(guard_full_at(&config, &gpt, 3.0).outlook);
        assert!(!outlook::mail_for(&config, "gpt") && read(&config).private_tools.is_empty());
        // back on the person's own model: Outlook again, as they had it
        set_model(&config, "gpt", SPARK);
        assert!(outlook::mail_for(&config, "gpt"));
        assert!(guard_full_at(&config, &gpt, 4.0).outlook);
        assert!(outlook::mail_for(&config, "gpt") && read(&config).private_tools.is_empty());
        // turned back on via « Outils privés », then taken out by the person while outside: not given back on the return
        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 5.0);
        apply_private_tools(&config, &gpt, true, 5.5).unwrap();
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
        // 1.2: legacy Outlook reopen is refused while « Outils privés » is OFF, and stale outlook_ok never opens it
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
        assert_eq!(shown["outside"], json!({"gpt": "OpenAI"}), "not listed under outside after disconnection: {shown}");
        assert!(read(&config).outlook_ok.is_empty(), "stale outlook_ok kept after disconnection: {:?}", read(&config).outlook_ok);
        outlook_for(&mut config, &["gpt"]);
        assert!(!outlook::mail_for(&config, "gpt"), "gpt reads the reconnected mailbox on OpenAI while private_tools is OFF");
    }

    /// Alex 29/11 13:12: unified « Outils privés » switch on self-hosted (`!config.cloud`) outside models:
    /// OFF by default; ON lifts shared memory, Carnet, Health (with its saved categories), Outlook, inter-agent links,
    /// `kept_from_cards`, `session_search` and « pour tous » tools together; OFF re-engages them all; changing to a
    /// different outside provider or returning to a local model resets it OFF; on cloud it is never exposed or active.
    #[test]
    fn outils_prives_unified_switch_and_provider_reset() {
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
        // Default OFF on outside model; absent on local/EU model
        assert_eq!(private_tools_view(&config, &gpt), Some(json!({"on": false, "provider": "openai-codex", "label": "OpenAI"})));
        assert_eq!(private_tools_view(&config, &budget), None);
        assert!(!private_tools_on(&config, &gpt));
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"));
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"));
        assert!(!crate::outlook::mail_for(&config, "gpt") && kept_from_cards(&config, &gpt) && protected(&config, &gpt));
        assert!(!crate::tool_access::takes_all(&config, &gpt));

        // Flip ON: everything lifted together, Health categories restored, treated like a normal own agent
        apply_private_tools(&config, &gpt, true, 2.0).unwrap();
        assert!(private_tools_on(&config, &gpt));
        assert_eq!(private_tools_view(&config, &gpt), Some(json!({"on": true, "provider": "openai-codex", "label": "OpenAI"})));
        assert!(enabled(&config, "gpt") && crate::notebook::enabled(&config, "gpt"));
        assert!(crate::health::enabled(&config, "gpt") && crate::health::categories(&config, "gpt") == ["activity"]);
        assert!(!crate::rules::isolated(&config, "gpt"));
        assert!(crate::outlook::mail_for(&config, "gpt") && !kept_from_cards(&config, &gpt) && !protected(&config, &gpt));
        assert!(crate::tool_access::takes_all(&config, &gpt));

        // Switching to a DIFFERENT outside provider (Anthropic): resets OFF immediately, guard re-engages everything
        set_model(&config, "gpt", ANTHROPIC);
        assert!(!private_tools_on(&config, &gpt), "bound to OpenAI, immediately false on Anthropic");
        assert!(!crate::outlook::mail_for(&config, "gpt") && !crate::tool_access::takes_all(&config, &gpt));
        guard_full_at(&config, &gpt, 3.0);
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"));
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"));
        assert!(read(&config).private_tools.is_empty());

        // Turn ON for Anthropic, then flip back OFF: all protections restored and fresh session marked
        apply_private_tools(&config, &gpt, true, 4.0).unwrap();
        assert!(private_tools_on(&config, &gpt) && crate::health::categories(&config, "gpt") == ["activity"]);
        apply_private_tools(&config, &gpt, false, 5.0).unwrap();
        assert!(!private_tools_on(&config, &gpt));
        assert!(!enabled(&config, "gpt") && !crate::notebook::enabled(&config, "gpt"));
        assert!(!crate::health::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"));
        assert!(!crate::outlook::mail_for(&config, "gpt") && !crate::tool_access::takes_all(&config, &gpt));
        assert!(read(&config).fresh.contains_key("gpt"));

        // Turn ON for Anthropic, return to Spark, then back to Anthropic: must start OFF again
        apply_private_tools(&config, &gpt, true, 6.0).unwrap();
        set_model(&config, "gpt", SPARK);
        guard_full_at(&config, &gpt, 7.0);
        assert!(read(&config).private_tools.is_empty());
        set_model(&config, "gpt", ANTHROPIC);
        assert!(!private_tools_on(&config, &gpt));

        // On cloud (`config.cloud = true`): never exposed, refused, and outside_restricted stays fail-closed
        apply_private_tools(&config, &gpt, true, 8.0).unwrap();
        let mut cloud = config.clone();
        cloud.cloud = true;
        assert!(!private_tools_on(&cloud, &gpt));
        assert_eq!(private_tools_view(&cloud, &gpt), None);
        assert!(outside_restricted(&cloud, &gpt).is_some());
        assert!(apply_private_tools(&cloud, &gpt, true, 9.0).is_err());
    }

    #[test]
    fn outils_prives_migration_on_only_when_everything_was_explicitly_re_enabled() {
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
            s.outside.insert("gpt".into(), Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![] });
            s.outside.insert("budget".into(), Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![] });
            s.outlook_ok.insert("budget".into(), "openai-codex".into());
        })
        .unwrap();
        let tightened = migrate_private_tools(&config);
        assert!(tightened.contains(&"gpt".to_string()) && !tightened.contains(&"budget".to_string()), "{tightened:?}");
        assert!(private_tools_on(&config, &budget), "everything was back on -> ON");
        assert!(!private_tools_on(&config, &gpt), "Outlook was still held -> OFF");
        assert!(!crate::notebook::enabled(&config, "gpt") && crate::rules::isolated(&config, "gpt"), "partial state cleanly closed");
        assert!(crate::notebook::enabled(&config, "budget") && !crate::rules::isolated(&config, "budget"));
        assert!(read(&config).private_tools_migrated);
        // Idempotent second run
        assert!(migrate_private_tools(&config).is_empty());
    }

    #[test]
    fn red_confirm_p1_private_tools_on_must_not_stay_active_when_agent_becomes_others_facing() {
        let (_dir, mut config) = place();
        config.cloud = false;
        outlook_for(&mut config, &["gpt"]);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        guard_full_at(&config, &gpt, 1.0);
        apply_private_tools(&config, &gpt, true, 2.0).unwrap();
        assert!(private_tools_on(&config, &gpt));

        // Now gpt is shared with a relative (becomes others_facing): private_tools disappears from settings
        // and PUT /v1/agents/gpt/private-tools returns 409, yet the stored private_tools entry must not stay active.
        let data = PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        std::fs::write(data.join("agent-shares.json"), r#"{"shared": {"gpt": ["lea"]}}"#).unwrap();
        assert!(crate::vault::others_facing(&config, "gpt"));
        assert_eq!(private_tools_view(&config, &gpt), None);

        let on = private_tools_on(&config, &gpt);
        let restricted = outside_restricted(&config, &gpt).is_some();
        let is_protected = protected(&config, &gpt);
        let cards_guarded = kept_from_cards(&config, &gpt);
        let outlook_ok = outlook_allowed(&config, &gpt);
        assert!(
            !on && restricted && is_protected && cards_guarded && !outlook_ok,
            "others_facing outside-model agent kept private_tools active: private_tools_on={on}, outside_restricted={restricted}, protected={is_protected}, kept_from_cards={cards_guarded}, outlook_allowed={outlook_ok}"
        );
    }

    #[test]
    fn p1_ineligible_transitions_tighten_and_strip_private_tools() {
        let (dir, mut config) = place();
        config.cloud = false;
        outlook_for(&mut config, &["gpt"]);
        set_model(&config, "gpt", CODEX);
        let gpt = config.agent(Some("gpt")).unwrap().clone();
        guard_full_at(&config, &gpt, 1.0);
        apply_private_tools(&config, &gpt, true, 2.0).unwrap();
        assert!(private_tools_on(&config, &gpt));

        // 1. Becoming by_hand (`host_home` set): private_tools switch is immediately OFF/absent and never in for_all
        //    (`why: "by_hand"`), without dead-ending a self-hosted own by-hand agent on explicit tool assignment; on
        //    cloud, by-hand still fails closed (`outside_restricted` = Some, `outlook_allowed` = false).
        let mut by_hand_cfg = config.clone();
        by_hand_cfg.agents.get_mut("gpt").unwrap().host_home = Some(dir.path().to_string_lossy().into_owned());
        let gpt_hand = by_hand_cfg.agent(Some("gpt")).unwrap().clone();
        assert!(!private_tools_on(&by_hand_cfg, &gpt_hand));
        assert_eq!(private_tools_view(&by_hand_cfg, &gpt_hand), None);
        assert!(outside_restricted(&by_hand_cfg, &gpt_hand).is_some());
        assert!(private_tool_outside_blocked(&by_hand_cfg, &gpt_hand).is_none());
        assert!(kept_from_cards(&by_hand_cfg, &gpt_hand));
        assert!(outlook_allowed(&by_hand_cfg, &gpt_hand));
        assert_eq!(crate::tool_access::never_why(&by_hand_cfg, &gpt_hand), Some("by_hand"));
        let mut cloud_hand = by_hand_cfg.clone();
        cloud_hand.cloud = true;
        assert!(private_tool_outside_blocked(&cloud_hand, &gpt_hand).is_some());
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
        assert!(!private_tools_on(&config, &gpt), "un-sharing must not silently restore private_tools");

        // 3. Re-enable private_tools, then become a household receiver (Way::In): readers treat private_tools
        //    as OFF immediately, and guard strips Carnet & private_tools without breaking rules::opens_to.
        apply_private_tools(&config, &gpt, true, 4.0).unwrap();
        assert!(private_tools_on(&config, &gpt) && crate::notebook::enabled(&config, "gpt"));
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
        assert!(!private_tools_on(&config, &gpt));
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
                Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![] },
            );
        })
        .unwrap();
        let conn_dir = PathBuf::from(config.data_dir()).join("connections");
        std::fs::create_dir_all(&conn_dir).unwrap();
        std::fs::write(conn_dir.join("connections.json.enc"), "not-decryptable-yet").unwrap();

        let _ = migrate_private_tools(&config);
        assert!(
            !private_tools_on(&config, &gpt) && !read(&config).private_tools_migrated,
            "unreadable connections.json.enc caused Outlook::held=false and silently enabled private_tools={}, migrated={}",
            private_tools_on(&config, &gpt),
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

        let _ = migrate_private_tools(&config);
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
                Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![] },
            );
        })
        .unwrap();
        let rules_file = PathBuf::from(config.data_dir()).join(crate::rules::FILE);
        std::fs::create_dir_all(rules_file.parent().unwrap()).unwrap();
        std::fs::write(&rules_file, "{corrupted-rules").unwrap();
        assert!(crate::rules::load(&config).closed);

        let _ = migrate_private_tools(&config);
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
                Guarded { provider: "openai-codex".into(), label: "OpenAI".into(), at: 1.0, off: vec![], health: vec![] },
            );
        })
        .unwrap();
        let conn_dir = PathBuf::from(config.data_dir()).join("connections");
        std::fs::create_dir_all(&conn_dir).unwrap();
        std::fs::write(conn_dir.join("connections.json.enc"), "not-decryptable-yet").unwrap();
        // Unreadable connections: held() fails closed (true), migration defers.
        assert!(crate::outlook::held(&config, "gpt"));
        assert!(migrate_private_tools(&config).is_empty());
        assert!(!read(&config).private_tools_migrated);

        // Next start: connections.json.enc is readable and lists gpt (without outlook_ok) -> migrates OFF cleanly.
        outlook_for(&mut config, &["gpt"]);
        let tightened = migrate_private_tools(&config);
        assert!(tightened.contains(&"gpt".to_string()));
        assert!(!private_tools_on(&config, &gpt));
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
        let res = apply_private_tools(&config, &gpt, true, 2.0);
        assert!(res.is_err(), "expected Err when agent-rules.json is unreadable");
        assert!(
            !crate::notebook::enabled(&config, "gpt") && !crate::health::enabled(&config, "gpt"),
            "failed apply_private_tools(on=true) leaked Carnet={} and Health={} ON while private_tools_on={}",
            crate::notebook::enabled(&config, "gpt"),
            crate::health::enabled(&config, "gpt"),
            private_tools_on(&config, &gpt)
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
        let res = apply_private_tools(&config, &gpt, true, 2.0);
        assert!(res.is_err(), "expected Err when health/agents.json cannot be written");
        assert!(
            crate::rules::isolated(&config, "gpt")
                && !crate::notebook::enabled(&config, "gpt")
                && !private_tools_on(&config, &gpt),
            "rollback failed: isolated={}, notebook={}, private_tools_on={}",
            crate::rules::isolated(&config, "gpt"),
            crate::notebook::enabled(&config, "gpt"),
            private_tools_on(&config, &gpt)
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

        apply_private_tools(&config, &gpt, true, 2.0).unwrap();
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&day_path).unwrap()).unwrap();
        assert_eq!(
            after.get("weight_kg"),
            Some(&json!(72.5)),
            "apply_private_tools(on=true) wiped non-default Health category `body` from kept day file: {after}"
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

        // 2. Back to CODEX, then fail apply_private_tools(on=true) at `update` (make shared_memory file unreadable/corrupt
        //    after pre-read? Better: make agent_shared_memory.json directory? Instead make data_dir/agent_shared_memory.tmp a dir so rename fails!)
        set_model(&config, "gpt", CODEX);
        guard_full_at(&config, &gpt, 3.0);
        let tmp_blocker = path(&config).with_extension("tmp");
        std::fs::create_dir_all(&tmp_blocker).unwrap();
        assert!(apply_private_tools(&config, &gpt, true, 4.0).is_err());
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
