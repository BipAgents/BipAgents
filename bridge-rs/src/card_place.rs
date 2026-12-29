//! Where a card shows: the bridge's own cards (`bip-mail-`, `bip-mailrule-`, `bip-trig-`, a connector's, a site's…)
//! in the conversation whose turn made them, like Hermes' approvals, and in the Boîte; answered in either place, gone
//! from both on every device (Alex, 2026-11-04: the mail cards were only in the Boîte, never where Vie asked).
//!
//! - A card made by a tool call is placed when the call ends (agent_tools.rs), or while it runs (`watch`): the turn's
//!   conversation (`session`) and
//!   the conversation that one reports to (`report`): itself for a person's conversation, the conversation a
//!   background task was asked from (jobs.rs `from_session`), none (the main one) for a task asked from nowhere, a
//!   routine's run or another hidden conversation. A card made with no turn (a routine run by Hermes' cron) has
//!   neither: the main conversation shows it. A card never placed shows in no conversation.
//! - Hermes' own approvals of a background task follow the same rule (`report_of`, threads `shown_session`): only in
//!   the conversation it reports to (09/12: a task has no conversation of its own in the person's view).
//! - Answered (app.rs `approve`): the conversations it showed in are touched (their `pending` refreshed on every
//!   device), the decision kept in the conversation it showed in, its notification read everywhere.
//!
//! - EVERY card that waits for the person shows inline (Alex, 2026-11-05: a secret card, a site, a connector were in
//!   the Boîte only, never where the agent asked): the generic ones (mail, rules, triggers) and those with their own
//!   screen (a secret, a site, a connector, an account), each drawn by the apps' own card. A card made while a tool call
//!   still runs (`ask_secret` waits for the answer; a site from the egress proxy or the sandbox's tools; a connector)
//!   is placed by `watch` within a second, with the turn going on.
//! - Since 1.2 the Boîte is gone (Alex 28/11 and 29/11): what lived only there is in the main conversation of the
//!   agent concerned. The place's own cards, asked by no conversation (`MAIN_ONLY`: space, suggestions, a relative's
//!   rules, the time zone's question after a trip), are placed there at once; a card never placed (older than `FRESH_SECONDS` when first seen, or made before
//!   placements) shows there too, at its time; a placed card stays where it was asked however long it waits (no more
//!   `STALE_DAYS` cut: it was the Boîte only past 3 days).
//! - A card answered or gone through its own route (the secret's secure field, the site's screen…): `watch` sees it go
//!   and does what `answered` does (its conversations touched, its notifications read on every device).
//! - A card's notification still unread when its card waits no more (never placed, gone before `watch` followed it,
//!   a Hermes approval lost with its run): read every minute by `sweep` (notifications.rs `read_gone`), so no badge
//!   counts a card the Boîte cannot show (Alex's iPhone, 5/11).
//!
//! - Answered, any way, at any time: the agent goes on exactly once with the answer (`settle`, below).
//!
//! Kept in `<data_dir>/card-places.json` (`{run_id: {agent, session, report, at, run, summary, decided, taken}}`), the
//! last `KEEP_DAYS`.
//!
//! No Python counterpart.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::{py, Dict};

const KEEP_DAYS: f64 = 30.0;
const FILE: &str = "card-places.json";
/// A card first seen unplaced later than this after it was made: never placed in a turn (made before placements, or
/// while the bridge was off), shown in its agent's main conversation (`cards_in`).
const FRESH_SECONDS: f64 = 120.0;
/// An answer older than this is not told to the agent any more (`settle`), a placed card gone without its answer seen
/// at the first look after a start not taken for one (`watch`).
const STALE_DAYS: f64 = 3.0;
/// The cards of the place itself, asked by no conversation: placed in their agent's main conversation (1.2: they were
/// the Boîte's only), never in a turn of theirs.
const MAIN_ONLY: [&str; 5] = [
    crate::storage_watch::RUN_PREFIX,
    crate::feature_tips::RUN_PREFIX,
    crate::rules_live::RUN_PREFIX,
    crate::dates::RUN_PREFIX,
    crate::meet::RUN_PREFIX,
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub agent: String,
    /// The conversation (Hermes session) whose turn made the card.
    pub session: Option<String>,
    /// The conversation it reports to (None: the main one).
    pub report: Option<String>,
    #[serde(default)]
    pub at: f64,
    /// The turn (run) that asked it; None: no turn, or placed before 5/11 afternoon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// What it asks, in the person's words (the card's sentence): told to the agent when it resumes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// The person's answer, not told to the agent yet (`settle` resumes it once the asking turn is over).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided: Option<Decision>,
    /// A terminal failure leaves only a system notice to deliver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup: Option<Followup>,
    /// The tool call that waited for it (`ask_secret`, `connector_register`) returned the answer to its turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
    /// A phone exit's card: the hub said LIVE to a browser call waiting for it (« reload the page and go on »), so a
    /// page the turn loads after the answer means it learnt it (`telling_tools`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
}

/// An answer the agent was not told yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub choice: String,
    pub at: f64,
    /// The asking turn as the hub followed it when the answer came: since when, and its tool calls so far (the calls
    /// after the answer tell whether the turn learnt it by itself).
    #[serde(default)]
    pub followed_since: f64,
    #[serde(default)]
    pub calls: u32,
    /// The bridge process that started its resumed turn (`BOOT`): another one's means the bridge restarted meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resuming: Option<String>,
    /// Saved immediately before dispatch. A different boot may only tell the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sending: Option<Followup>,
    /// « Je le taperai moi-même » (secrets.rs, 17/11): the person was seen holding the agent's browser since; the agent
    /// goes on once they hand it back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

impl Place {
    /// Shown in a conversation made of `sessions` (`main`: the agent's main conversation).
    /// Once (design « Tâches sans sous-conversation », 09/12): only where it reports — a background task's, a
    /// routine's or another hidden conversation's card never in that conversation too.
    pub fn shows_in(&self, sessions: &HashSet<&str>, main: bool) -> bool {
        match self.report.as_deref() {
            Some(report) => sessions.contains(report),
            None => main,
        }
    }
}

static LOCK: Mutex<()> = Mutex::new(());

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(FILE)
}

/// Where a deleted conversation's (or agent's) cards were asked goes with it (erase.rs).
pub(crate) fn erase(config: &Config, gone: &crate::erase::Gone) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::erase::book(&path(config), gone, &[""], &[])
}

fn load(config: &Config) -> BTreeMap<String, Place> {
    std::fs::read_to_string(path(config)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// The card `run_id`'s place (None: never placed, the main conversation shows it).
pub fn of(config: &Config, run_id: &str) -> Option<Place> {
    load(config).remove(run_id)
}

fn keep(config: &Config, run_id: &str, place: Place) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(config);
    let now = py::time_time();
    all.retain(|_, p| now - p.at < KEEP_DAYS * 86400.0);
    // placed again (`watch` and the card's maker at the same moment): a card whose answer its tool call told stays so
    let taken = place.taken || all.get(run_id).is_some_and(|p| p.taken);
    all.insert(run_id.to_string(), Place { at: now, taken, ..place });
    save(config, &all)
}

/// The cards placed to report in one of `sessions` (a conversation hidden since: a trigger's, a watcher's, a task's,
/// threads `hide_task_threads`) reported to `to` instead (None: the agent's main conversation), so they show again:
/// a held approval, a « Panier prêt » (review of 10/12). How many moved.
pub fn report_moved(config: &Config, agent: &str, sessions: &[String], to: Option<String>) -> anyhow::Result<usize> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(config);
    let mut moved = 0;
    for place in all.values_mut().filter(|p| p.agent == agent) {
        if place.report.as_ref().is_some_and(|r| sessions.contains(r)) && place.report != to {
            place.report = to.clone();
            moved += 1;
        }
    }
    if moved > 0 {
        save(config, &all).inspect_err(|err| tracing::warn!(agent, error = %err, "cards of a hidden conversation not moved"))?;
    }
    Ok(moved)
}

/// The card `run_id`'s place changed by `change` (kept as it is when there is none). Its result, if any.
fn update<T>(config: &Config, run_id: &str, change: impl FnOnce(&mut Place) -> T) -> Option<T> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(config);
    let place = all.get_mut(run_id)?;
    let out = change(place);
    if let Err(err) = save(config, &all) {
        tracing::warn!(run_id, error = %err, "card place not kept");
    }
    Some(out)
}

fn save(config: &Config, all: &BTreeMap<String, Place>) -> std::io::Result<()> {
    let file = path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = file.with_extension("tmp");
    let text = serde_json::to_string(all).map_err(std::io::Error::other)?;
    py::write_with_mode(&temporary.to_string_lossy(), text.as_bytes(), 0o600)?;
    std::fs::rename(&temporary, &file)
}

/// Every card of the bridge's own waiting for `agent` (None: every agent), in Hermes' approvals' shape.
pub fn bridge_cards(state: &AppState, config: &Config, agent: Option<&str>) -> Vec<Dict> {
    let mut items = Vec::new();
    items.extend(crate::person_ok::pending_items(config, agent));
    items.extend(crate::secrets::pending_items(config, agent));
    items.extend(crate::connectors::pending_items(state, config, agent));
    items.extend(crate::storage_watch::pending_items(config, agent));
    items.extend(crate::mail_tidy::pending_items(config, agent));
    items.extend(crate::mail_rules::pending_items(config, agent));
    items.extend(crate::feature_tips::pending_items(config, agent));
    items.extend(crate::triggers::pending_items(config, agent));
    items.extend(crate::phone_exit::store::pending_items(config, agent));
    items.extend(crate::routines::pending_items(config, agent));
    items.extend(crate::plans::pending_items(config, agent));
    items.extend(crate::plans::offers::pending_items(config, agent));
    items.extend(crate::task_frame::pending_items(config, agent));
    items.extend(crate::agent_hops::pending_items(config, agent));
    items.extend(crate::held_approvals::pending_items(config, agent));
    items.extend(crate::card_pay::pending_items(agent));
    items.extend(crate::urgent_pay::pending_items(config, agent));
    items.extend(crate::tool_asks::pending_items(config, agent));
    items.extend(crate::rules_live::pending_items(config, agent));
    items.extend(crate::dates::pending_items(config, agent));
    items.extend(crate::meet::pending_items(config, agent));
    // the kinds a « Toujours » may cover offer it (approval_level.rs)
    items.into_iter().map(|item| crate::approval_level::with_always(config, item)).collect()
}

fn run_id_of(item: &Dict) -> String {
    item.get("run_id").and_then(Value::as_str).unwrap_or("").to_string()
}

// -- one card for requests of the same kind -------------------------------------------------------------------------
//
// Alex, 2026-11-04: « réunir ce genre de demandes en masse en une seule ». Each kind says whether its cards fold and
// on what (`fold_key`): the same agent's cards with the same key are ONE card (the oldest leads: its run id answers
// all of them, `members`), its sentence the lead's with how many more, « Voir la liste » every one of them. A payment,
// a secret, an account, a site, a connector, a space or a tip never folds (each is its own decision, with its own
// screen); a mail tidy card also joins the waiting one in its own store (mail_tidy.rs `same_decision`).

/// What a card folds on (None: never folds).
fn fold_key(item: &Dict) -> Option<String> {
    let run = run_id_of(item);
    let agent = item.get("agent").and_then(Value::as_str).unwrap_or("");
    let field = |obj: &str, key: &str| {
        item.get(obj).and_then(|o| o.get(key)).map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
    };
    if run.starts_with(crate::mail_tidy::RUN_PREFIX) {
        // the same action on the same folder of the same mailbox
        let (action, mailbox, folder) =
            (field("bip_mail", "action")?, field("bip_mail", "mailbox")?, field("bip_mail", "folder")?);
        return Some(format!("{agent}\u{1f}mail\u{1f}{action}\u{1f}{mailbox}\u{1f}{folder}"));
    }
    if run.starts_with(crate::mail_rules::RUN_PREFIX) {
        // standing rules doing the same thing in the same mailbox (several senders to « Factures »)
        let (action, mailbox) = (field("bip_mail_rule", "action")?, field("bip_mail_rule", "mailbox")?);
        return Some(format!("{agent}\u{1f}mailrule\u{1f}{action}\u{1f}{mailbox}"));
    }
    if run.starts_with(crate::held_approvals::RUN_PREFIX) {
        if crate::held_approvals::durable(&run) {
            return None; // a later request of the same kind was not on this card
        }
        // what a turn nobody followed asked, of the same kind (held_approvals.rs): one card; a critical kind never
        // (review R3, 18/11: one « Oui » must not delete an event, send a form and run a command at once)
        let kind = field("bip_held", "kind")?;
        if crate::approval_level::rule_of(&kind).critical {
            return None;
        }
        return Some(format!("{agent}\u{1f}held\u{1f}{kind}"));
    }
    None
}

fn summary_of(item: &Dict) -> String {
    item.get("bip_summary").or_else(|| item.get("description")).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The cards with the same fold key as one, in the order of their leads (the oldest of each).
pub fn fold(config: &Config, items: Vec<Dict>) -> Vec<Dict> {
    let mut out: Vec<(Option<String>, Vec<Dict>)> = Vec::new();
    for item in items {
        let key = fold_key(&item);
        match key.as_ref().and_then(|k| out.iter_mut().find(|(o, _)| o.as_ref() == Some(k))) {
            Some((_, group)) => group.push(item),
            None => out.push((key, vec![item])),
        }
    }
    out.into_iter().map(|(_, group)| merged(config, group)).collect()
}

fn merged(config: &Config, mut group: Vec<Dict>) -> Dict {
    if group.len() == 1 {
        return group.remove(0);
    }
    let at = |d: &Dict| d.get("created_at").and_then(Value::as_f64).unwrap_or(0.0);
    group.sort_by(|a, b| at(a).total_cmp(&at(b)));
    let mut lead = group[0].clone();
    let agent = lead.get("agent").and_then(Value::as_str).unwrap_or("").to_string();
    let lang = crate::mail_tidy::language(config, &agent);
    let more = group.len() - 1;
    let tail = match lang.as_str() {
        "fr" => format!(" (+{more} {} du même genre)", if more == 1 { "demande" } else { "demandes" }),
        "de" => format!(" (+{more} {} dieser Art)", if more == 1 { "Anfrage" } else { "Anfragen" }),
        "es" => format!(" (+{more} {} del mismo tipo)", if more == 1 { "solicitud" } else { "solicitudes" }),
        _ => format!(" (+{more} more of the same kind)"),
    };
    let summary = format!("{}{tail}", summary_of(&lead));
    let mut detail: Vec<String> = group.iter().map(|i| format!("• {}", summary_of(i))).collect();
    for item in &group {
        if let Some(d) = item.get("bip_detail").and_then(Value::as_str).filter(|d| !d.is_empty()) {
            detail.push(String::new());
            detail.push(d.to_string());
        }
    }
    lead.insert("bip_summary".into(), json!(summary));
    lead.insert("description".into(), json!(summary));
    lead.insert("bip_detail".into(), json!(detail.join("\n")));
    lead.insert("bip_folded".into(), json!(group.iter().map(run_id_of).collect::<Vec<_>>()));
    lead
}

/// The requests a card's « Oui » / « Non » answers: those it folds (its lead's run id), else itself.
pub fn members(state: &AppState, agent: &str, run_id: &str) -> Vec<String> {
    let config = state.config();
    let cards = bridge_cards(state, &config, Some(agent));
    let Some(item) = cards.iter().find(|i| run_id_of(i) == run_id) else { return vec![run_id.to_string()] };
    let Some(key) = fold_key(item) else { return vec![run_id.to_string()] };
    let mut group: Vec<&Dict> = cards.iter().filter(|i| fold_key(i).as_ref() == Some(&key)).collect();
    let at = |d: &Dict| d.get("created_at").and_then(Value::as_f64).unwrap_or(0.0);
    group.sort_by(|a, b| at(a).total_cmp(&at(b)));
    if group.first().map(|lead| run_id_of(lead)) != Some(run_id.to_string()) {
        return vec![run_id.to_string()]; // a member answered by its own id (an older app, a notification): itself
    }
    group.into_iter().map(run_id_of).collect()
}

/// The run ids of the agent's cards now (before a tool call: the new ones after it are its).
pub fn waiting(state: &AppState, agent: &str) -> HashSet<String> {
    bridge_cards(state, &state.config(), Some(agent)).iter().map(run_id_of).collect()
}

/// The conversation `session` reports to: itself for a person's conversation, a background task's asker (None: the
/// main one), None for a routine's run, a pair's conversation (agent_pairs.rs: hidden in Hermes, no thread of the
/// bridge) or another hidden conversation.
pub async fn report_of(state: &AppState, agent: &AgentConfig, session: &str) -> Option<String> {
    crate::threads::threads_of(state).shown_session(agent, session).await
}

/// After a tool call of `agent` in the turn `run_id`: the cards it made (not in `before`) placed in that turn's
/// conversation.
pub async fn place_new(state: &AppState, agent: &AgentConfig, before: &HashSet<String>, run_id: Option<&str>) {
    let placed = load(&state.config());
    let made: Vec<String> = waiting(state, &agent.name)
        .into_iter()
        .filter(|r| !before.contains(r) && !placed.contains_key(r) && !main_only(r))
        .collect();
    if made.is_empty() {
        return;
    }
    place(state, agent, &made, run_id).await;
}

/// A card just made by the agent's tool `tool` outside the agent tools' route (a tool of the bridge's own MCPs):
/// placed now, in the turn calling it, before its notification goes (the main-next battery, 6/11: a sites card
/// answered within a second, before `watch` placed it, was never told to the agent).
pub async fn place_made(state: &AppState, agent: &AgentConfig, run_id: &str, tool: &str) {
    if main_only(run_id) {
        return;
    }
    let turn = state.hub.turn_of(&agent.name, tool).map(|t| t.run_id);
    place(state, agent, &[run_id.to_string()], turn.as_deref()).await;
}

/// The turn a call of `agent`'s tool `tool` asks from, to place its card, and whether it is a background task's: the
/// hub's (`turn_of`: the call's session's run, runs.rs); a sub-agent's call (Hermes' `delegate_task`: a session of its
/// own, patch 0028, with no run the hub follows) the run of the session it was delegated from, up Hermes' store (its
/// `parent_session_id`, a few levels) — never a guess: before 04/12 its card fell into the agent's main conversation.
/// None: no turn known.
pub async fn asking_turn(state: &AppState, agent: &AgentConfig, tool: &str) -> Option<(String, bool)> {
    if let Some(turn) = state.hub.turn_of(&agent.name, tool) {
        return Some((turn.run_id, turn.background));
    }
    let mut session = crate::runs::CALL_SESSION.try_with(|s| s.clone()).ok().flatten().filter(|s| !s.is_empty())?;
    let source = crate::threads::threads_of(state).source(agent);
    for _ in 0..4 {
        let row = source.session(&session).await.ok().flatten()?;
        // a branch or a reset is a conversation of its own, never a sub-agent of the one it came from
        let config = row.model_config.as_deref().unwrap_or("");
        if ["_branched_from", "_reset_from"].iter().any(|k| config.contains(&format!("\"{k}\""))) {
            return None;
        }
        let parent = row.parent.filter(|p| !p.is_empty())?;
        let runs = state.hub.live_runs(&agent.name);
        if let Some(run) = runs.into_iter().find(|r| r.session_id.as_deref() == Some(parent.as_str())) {
            return Some((run.run_id, run.background));
        }
        session = parent;
    }
    None
}

/// A card made for another conversation than the calling turn's (agent_hops.rs: the one a chain of messages between
/// agents started from, while another agent's turn hit the cap): placed in the turn `run_id` of `agent` (None: its
/// main conversation).
pub async fn place_for(state: &AppState, agent: &AgentConfig, card: &str, run_id: Option<&str>) {
    place(state, agent, &[card.to_string()], run_id).await;
}

/// A card of the place itself (`MAIN_ONLY`): its agent's main conversation, never a turn's (the quick talk never waits
/// for one either: threads/follow.rs).
pub fn main_only(run_id: &str) -> bool {
    MAIN_ONLY.iter().any(|p| run_id.starts_with(p))
}

/// `made` (the place's own cards of `agent`) placed in its main conversation: its tip session, so its answer is kept
/// there (approvals_log.rs) and shows on every device.
async fn place_in_main(state: &AppState, agent: &AgentConfig, made: &[String]) {
    // never the family's agent's conversation: every member reads it, and these are the person's own decisions
    if crate::family_thread::is_common(&state.config(), &agent.name) {
        return;
    }
    let threads = crate::threads::threads_of(state);
    let tip = match threads.main(agent).await {
        Ok(main) => threads.line(agent, &main).await.ok().and_then(|l| l.last().map(|s| s.session_id.clone())),
        Err(_) => None,
    };
    let config = state.config();
    let cards = bridge_cards(state, &config, Some(&agent.name));
    for run_id in made {
        let summary = cards.iter().find(|i| run_id_of(i) == *run_id).map(summary_of).unwrap_or_default();
        let place = Place { agent: agent.name.clone(), session: tip.clone(), report: tip.clone(), summary, ..Place::default() };
        if let Err(err) = keep(&config, run_id, place) {
            tracing::warn!(agent = %agent.name, error = %err, "card place not kept");
        }
    }
    threads.touch(&agent.name, tip.as_deref(), "asked").await;
}

/// `made` placed in the conversation of the turn `run_id` (None: no turn, the main conversation), those showing it
/// touched.
async fn place(state: &AppState, agent: &AgentConfig, made: &[String], run_id: Option<&str>) {
    let session = run_id
        .and_then(|r| state.hub.subscription(&agent.name, r))
        .and_then(|s| s.session_id())
        .filter(|s| !s.is_empty());
    let report = match session.as_deref() {
        Some(s) => report_of(state, agent, s).await,
        None => None,
    };
    let place = Place {
        agent: agent.name.clone(),
        session: session.clone(),
        report: report.clone(),
        at: 0.0,
        run: run_id.map(str::to_string),
        ..Place::default()
    };
    let config = state.config();
    let cards = bridge_cards(state, &config, Some(&agent.name));
    for run_id in made {
        let summary = cards.iter().find(|i| run_id_of(i) == *run_id).map(summary_of).unwrap_or_default();
        if let Err(err) = keep(&config, run_id, Place { summary, ..place.clone() }) {
            tracing::warn!(agent = %agent.name, error = %err, "card place not kept");
        }
    }
    let threads = crate::threads::threads_of(state);
    // the conversations showing it now: their `pending` on every device
    threads.touch(&agent.name, report.as_deref(), "asked").await;
    if session.is_some() && session != report {
        threads.touch(&agent.name, session.as_deref(), "asked").await;
    }
}

fn created_at(item: &Dict) -> f64 {
    item.get("created_at").and_then(Value::as_f64).unwrap_or(0.0)
}

/// The bridge's cards shown in a conversation of `agent` made of `sessions`: those placed there (`watch`,
/// `place_new`, `place_in_main`), however long they wait, and in the main one (`main`) those that will never be placed
/// (1.2: the Boîte's only before). Each keeps its `created_at`: the apps draw it at its time.
pub fn cards_in(state: &AppState, agent: &str, sessions: &HashSet<&str>, main: bool) -> Vec<Dict> {
    let config = state.config();
    let places = load(&config);
    // never placed: one `watch` will not place any more (first seen past `FRESH_SECONDS`; a fresh one is placed in its
    // turn within a second, its answer kept there) and the place's own at once (`watch` runs only on a managed
    // install), never in the family's agent's conversation, which every member reads
    let unplaced_here = main && !crate::family_thread::is_common(&config, agent);
    let now = py::time_time();
    let shown = bridge_cards(state, &config, Some(agent))
        .into_iter()
        .filter(|item| match places.get(&run_id_of(item)) {
            Some(place) => place.shows_in(sessions, main),
            None => unplaced_here && (main_only(&run_id_of(item)) || now - created_at(item) > FRESH_SECONDS),
        })
        .collect();
    fold(&config, shown)
}

/// The tip session of `agent`'s main conversation, when it has one.
async fn main_tip(state: &AppState, config: &Config, agent_name: &str) -> Option<String> {
    let agent = config.agent(Some(agent_name))?;
    let threads = crate::threads::threads_of(state);
    match threads.main(agent).await {
        Ok(main) => threads.line(agent, &main).await.ok().and_then(|l| l.last().map(|s| s.session_id.clone())),
        Err(_) => None,
    }
}

/// A card or question listed in the Boîte (`GET /v1/approvals`): the conversation it shows in, for the row to open —
/// the one it reports to, else its agent's main one (its tip), never the hidden session of a task, trigger, routine,
/// or watcher (review of 11/12, A15).
pub async fn with_session(state: &AppState, config: &Config, mut item: Dict) -> Dict {
    if let Some(place) = of(config, &run_id_of(&item)) {
        let session = match place.report {
            Some(report) => Some(report),
            None => main_tip(state, config, &place.agent).await,
        };
        item.insert("session_id".into(), json!(session));
        return item;
    }
    // Hermes approval or question (not in card-places.json): rewrite any hidden session to where it reports
    let Some(agent_name) = item.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string) else {
        return item;
    };
    let Some(session) = item.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string) else {
        return item;
    };
    let Some(agent) = config.agent(Some(&agent_name)) else { return item };
    let report = report_of(state, agent, &session).await;
    if report.as_deref() != Some(session.as_str()) {
        let shown = match report {
            Some(r) => Some(r),
            None => main_tip(state, config, &agent_name).await,
        };
        item.insert("session_id".into(), json!(shown));
    }
    item
}

/// A card answered (any device, the Boîte or the conversation): the conversations showing it touched, the decision
/// kept in the one it showed in, its notifications read on every device.
pub async fn answered(state: &AppState, agent: &AgentConfig, run_id: &str, choice: &str) {
    answered_via(state, agent, run_id, choice, None, None).await;
}

/// `answered`, saying how (`via`: « auto » for one approved by the person's level, approval_level.rs), with the card as
/// it was shown (`card`, taken before its answer took it away): what it asked is kept with the decision, as every other
/// card's answered item says it (J68, 24/11: an answered plan, offer or « Réparer » card drew empty on another device
/// and on an app 1.0). A card whose own route kept its words (a site's, a space's…) keeps them.
pub async fn answered_via(
    state: &AppState,
    agent: &AgentConfig,
    run_id: &str,
    choice: &str,
    via: Option<&str>,
    card: Option<&Dict>,
) {
    note_answered(run_id);
    let config = state.config();
    // the card's id: its request id in the approvals' shape, its notification's `ref`
    let id = run_id.strip_prefix("bip-").and_then(|r| r.split_once('-')).map(|(_, id)| id).unwrap_or(run_id);
    let place = of(&config, run_id).unwrap_or_default();
    let threads = crate::threads::threads_of(state);
    // the decision as an item of the conversation it showed in (approvals_log.rs merges it with what was kept);
    // A14: `place.report == None` means main, never fall back to a hidden `place.session`!
    let shown = match place.report.clone() {
        Some(s) => Some(s),
        None => match threads.main(agent).await {
            Ok(main) => threads.line(agent, &main).await.ok().and_then(|l| l.last().map(|s| s.session_id.clone())),
            Err(_) => None,
        },
    };
    if let Some(session) = shown.as_deref() {
        let mut fields = serde_json::Map::new();
        fields.insert("run_id".into(), json!(run_id));
        fields.insert("request_id".into(), json!(id));
        // its word, never its number (a space card's « keep_last:5 » is « keep_last »: approvals_log.rs `CHOICES`)
        fields.insert("choice".into(), json!(choice.split(':').next().unwrap_or(choice)));
        fields.insert("session_id".into(), json!(session));
        if let Some(via) = via {
            fields.insert("via".into(), json!(via));
        }
        // (the place's own cards keep their words where no conversation shows them: copied here, 1.2)
        if main_only(run_id) || !crate::approvals_log::says_what(&config, &agent.name, run_id, id) {
            fields.extend(asked_words(card, &place));
        }
        // what its own route did with it (a space card's « 230 Mo libérés »): the line under the answer
        if let Some(result) = crate::approvals_log::result_of(&config, &agent.name, run_id, id) {
            fields.insert("result".into(), json!(result));
        }
        if let Err(err) = crate::approvals_log::record(&config, &agent.name, &fields) {
            tracing::debug!(agent = %agent.name, error = %err, "card decision not placed");
        }
    }
    threads.touch(&agent.name, place.report.as_deref(), "answered").await;
    if place.session.is_some() && place.session != place.report {
        threads.touch(&agent.name, place.session.as_deref(), "answered").await;
    }
    crate::notifications::read_card(state, &agent.name, id, run_id).await;
    decide(state, run_id, &place, choice);
}

/// What a card asked, for its answered item (approvals_log.rs): its command, its sentence (`bip_summary`, else its
/// description; else the sentence kept when it was placed) and its topic; a plan's offer shown on its card says so
/// (`pill_of`: the apps 1.1 draw it in the plan's card, never as a line of its own).
fn asked_words(shown: Option<&Dict>, place: &Place) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    let text = |key: &str| {
        shown.and_then(|c| c.get(key)).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
    };
    if let Some(command) = text("command") {
        out.insert("command".into(), json!(command));
    }
    let sentence = text("bip_summary").or_else(|| text("description")).or_else(|| {
        Some(place.summary.trim().to_string()).filter(|s| !s.is_empty())
    });
    if let Some(sentence) = sentence {
        out.insert("description".into(), json!(sentence));
    }
    if let Some(topic) = text("topic").or_else(|| text("bip_topic")) {
        out.insert("topic".into(), json!(topic));
    }
    let offer = shown.and_then(|c| c.get("bip_offer"));
    if offer.and_then(|o| o.get("pill")).and_then(Value::as_bool) == Some(true) {
        if let Some(plan) = offer.and_then(|o| o.get("plan")).and_then(Value::as_str).filter(|p| !p.is_empty()) {
            out.insert("pill_of".into(), json!(plan));
        }
    }
    out
}

/// The cards `answered` did, the last 200 (`watch` leaves them).
static ANSWERED: Mutex<std::collections::VecDeque<String>> = Mutex::new(std::collections::VecDeque::new());

fn note_answered(run_id: &str) {
    let mut done = ANSWERED.lock().unwrap_or_else(|e| e.into_inner());
    if done.len() >= 200 {
        done.pop_front();
    }
    done.push_back(run_id.to_string());
}

/// Answered through `/v1/approve` (`answered` did it all): forgotten here.
fn was_answered(run_id: &str) -> bool {
    let mut done = ANSWERED.lock().unwrap_or_else(|e| e.into_inner());
    let at = done.iter().position(|r| r == run_id);
    at.and_then(|i| done.remove(i)).is_some()
}

/// The agent's tool that makes a card of this kind while it runs (`turn_of` prefers the turn calling it).
fn asking_tool(run_id: &str) -> &'static str {
    if run_id.starts_with(crate::secrets::RUN_PREFIX) {
        crate::connectors::ASK_SECRET
    } else if run_id.starts_with(crate::connectors::RUN_PREFIX) {
        crate::connectors::REGISTER
    } else if run_id.starts_with(crate::phone_exit::store::RUN_PREFIX) {
        crate::phone_exit::agent::TOOL_NAME
    } else if run_id.starts_with(crate::tool_asks::RUN_PREFIX) {
        crate::tool_asks::TOOL_NAME
    } else {
        ""
    }
}

const WATCH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// Every second: a card made while a tool call still runs (or with no turn) placed in its turn's conversation, and a
/// card answered elsewhere than `/v1/approve` (or withdrawn) gone from the conversations that showed it.
pub async fn watch(state: AppState) {
    let mut before: Option<HashSet<String>> = None;
    let started = py::time_time();
    let mut last_look = started;
    loop {
        tokio::time::sleep(WATCH_EVERY).await;
        let (s, config) = (state.clone(), state.config());
        let Ok(cards) = tokio::task::spawn_blocking(move || bridge_cards(&s, &config, None)).await else { continue };
        let config = state.config();
        let places = load(&config);
        let now = py::time_time();
        let ids: HashSet<String> = cards.iter().map(run_id_of).collect();
        // new and unplaced: its turn's conversation (one of each agent's cards at a time: they share the turn)
        let mut made: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for item in &cards {
            let run = run_id_of(item);
            // a card asked again after it was placed (its time moved on: sandbox_sites.rs `ask`) is placed again
            let placed = places.get(&run).is_some_and(|p| created_at(item) <= p.at + 1.0);
            if placed || (now - created_at(item) > FRESH_SECONDS && !main_only(&run)) {
                continue;
            }
            let agent = item.get("agent").and_then(Value::as_str).unwrap_or("").to_string();
            made.entry(agent).or_default().push(run);
        }
        for (name, runs) in made {
            // by the agent's id (its profile, `vie`, `test-agent`), never its shown name: a renamed agent's cards too
            let Some(agent) = config.agent(Some(&name)).cloned() else { continue };
            // the place's own (space, suggestions, a relative's rules): its main conversation, never a turn
            let (own, runs): (Vec<String>, Vec<String>) = runs.into_iter().partition(|r| main_only(r));
            if !own.is_empty() {
                place_in_main(&state, &agent, &own).await;
            }
            if runs.is_empty() {
                continue;
            }
            // the turn whose last call is the tool that makes such a card, else the one that called a tool last
            let tool = runs.first().map(|r| asking_tool(r)).unwrap_or("");
            let turn = state.hub.turn_of(&agent.name, tool).map(|t| t.run_id);
            place(&state, &agent, &runs, turn.as_deref()).await;
        }
        // gone without `/v1/approve`: what `answered` does, but the decision (its own route kept it). Seen waiting at
        // the last look; or never seen (placed since the last look, or this is the first look after a start: answered
        // within that second) and answered through its own route since.
        let first = before.is_none();
        let seen = before.take().unwrap_or_default();
        for (run, place) in places.iter().filter(|(run, _)| !ids.contains(*run)) {
            let unseen = !seen.contains(run);
            let recent = if first { now - place.at < STALE_DAYS * 86400.0 } else { place.at >= last_look - 1.0 };
            if unseen && !recent {
                continue;
            }
            if was_answered(run) {
                continue;
            }
            let Some(agent) = config.agent(Some(&place.agent)).cloned() else { continue };
            if unseen
                && (place.decided.is_some()
                    || place.followup.is_some()
                    || place.taken
                    || decision_since(&config, &agent.name, run, started.max(place.at - 1.0)).is_none())
            {
                continue;
            }
            gone(&state, &agent, run, place).await;
        }
        last_look = now;
        let placed = load(&config);
        before = Some(ids.into_iter().filter(|r| placed.contains_key(r)).collect());
        // the answers not told yet whose turn is over: the agent goes on
        settle(&state).await;
    }
}

const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Every minute (the first a minute after the start: the hub follows its runs again by then), on every install
/// (Hermes' own approvals too): the rows of cards gone that nothing read (a secret not answered in time, never placed,
/// gone before `watch` followed it, a Hermes approval lost with its run) read, so the badges count only what the Boîte
/// shows (Alex's iPhone, 5/11).
pub async fn sweep(state: AppState) {
    loop {
        tokio::time::sleep(SWEEP_EVERY).await;
        let (s, config) = (state.clone(), state.config());
        let Ok(cards) = tokio::task::spawn_blocking(move || bridge_cards(&s, &config, None)).await else { continue };
        crate::notifications::read_gone(&state, &waiting_refs(&state, &cards), FRESH_SECONDS as i64).await;
    }
}

/// The ids a waiting card's notification has as `ref`: the bridge's cards (their run id, their id, their request id)
/// and Hermes' approvals (run and request ids), a relative's agent's too.
fn waiting_refs(state: &AppState, cards: &[Dict]) -> HashSet<String> {
    let mut refs = HashSet::new();
    let mut hermes = state.hub.pending_approvals(None);
    hermes.extend(crate::agent_shares::pending_mine(None));
    // the questions waiting (their rows' `ref` is the prompt's id): this place's agents', and hers in agents shared
    // with her (a family member's turn, followed from her bridge: its row kept while it waits)
    hermes.extend(state.hub.pending_questions_of(None));
    hermes.extend(crate::agent_shares::pending_questions_mine(None));
    for item in cards.iter().chain(hermes.iter()) {
        let run = run_id_of(item);
        if let Some((_, id)) = run.strip_prefix("bip-").and_then(|r| r.split_once('-')) {
            refs.insert(id.to_string());
        }
        if let Some(request) = item.get("request_id").and_then(Value::as_str) {
            refs.insert(request.to_string());
        }
        refs.insert(run);
    }
    refs
}

/// A placed card no longer waiting: the conversations showing it touched, its notifications read on every device.
async fn gone(state: &AppState, agent: &AgentConfig, run_id: &str, place: &Place) {
    let threads = crate::threads::threads_of(state);
    threads.touch(&agent.name, place.report.as_deref(), "answered").await;
    if place.session.is_some() && place.session != place.report {
        threads.touch(&agent.name, place.session.as_deref(), "answered").await;
    }
    let id = run_id.strip_prefix("bip-").and_then(|r| r.split_once('-')).map(|(_, id)| id).unwrap_or(run_id);
    crate::notifications::read_card(state, &agent.name, id, run_id).await;
    // answered through its own route (the secure field, the sites' or the connector's screen): the decision it kept;
    // none (withdrawn, expired): nobody answered, nothing to resume
    let config = state.config();
    let came = || crate::phone_exit::agent::came_for(&config, run_id).then(|| "once".to_string());
    if let Some(choice) = decision_since(&config, &agent.name, run_id, 0.0).or_else(came) {
        decide(state, run_id, place, &choice);
    }
}

/// The last answer to card `run_id` its own route kept (approvals_log.rs), given at `since` or later.
fn decision_since(config: &Config, agent: &str, run_id: &str, since: f64) -> Option<String> {
    crate::approvals_log::list(config, agent, None)
        .into_iter()
        .rev()
        .find(|e| e.get("run_id").and_then(Value::as_str) == Some(run_id))
        .filter(|e| e.get("at").and_then(Value::as_f64).unwrap_or(0.0) >= since)
        .and_then(|e| e.get("choice").and_then(Value::as_str).map(str::to_string))
}

// -- a card answered: the agent goes on, once ------------------------------------------------------------------------
//
// Alex, 2026-11-05: « Valider une carte bien longtemps après devrait quand même relancer l'agent. Là il s'arrête et
// attend qu'on lui dise d'y aller. » Then, the same evening, « tout de suite » neither: a site's or a mail card's call
// never waits, so an answer given while the turn still went on (its reply streaming, other tools running) reached
// nobody, and the agent never learnt it.
//
// Every answer (`answered`, or `gone` through the card's own route) is kept with the card's place (`decided`) until
// the agent knows it:
// - a tool call waiting for it (`ask_secret`, `connector_register`) returns it to its turn and says so (`taken`):
//   nothing more;
// - else, once the turn that asked is over (ended, failed, stopped; unknown to the hub after a restart: as Hermes says
//   it), ONE turn of the agent in the conversation that asked (a background task: its own) says what was decided,
//   unless that turn learnt it by itself (it called the card's own tool again after the answer: `told_by`). A card
//   with no turn: at once.
// `settle` looks every second (`watch`), an answer being left `TAKE_GRACE` to the call waiting for it. The answers of
// the same conversation within `RESUME_GATHER` make one turn (a folded card's members, several at once). The turn goes
// through background_turn.rs: the AI credit, the brake, `RESUME_BUDGET`, a busy conversation waited for (still
// busy, or Hermes unreachable: tried again); its reply lands like a hand-back's (pushed unless on screen); « [SILENT] »
// lands nothing. Exactly once: an answer leaves its place when its turn has started (`resuming` holds it meanwhile;
// another bridge process's `resuming` is a restart before the start: resumed then).
// Hermes' own approvals are not kept here: Hermes' waiting call gets the answer, and once it stopped waiting the run
// was told it was refused and the card went (runs.rs `forget_pending`).

/// Answers gathered into one turn.
const RESUME_GATHER: std::time::Duration = std::time::Duration::from_secs(2);
/// Tokens a resumed turn may take.
pub const RESUME_BUDGET: i64 = 300_000;
/// An answer younger than this is left to the tool call waiting for it (`taken`).
const TAKE_GRACE: f64 = 1.0;
/// The same for a secret's or a connector's card asked with no turn the hub follows (a routine of Hermes' cron): its
/// call may still wait, and a connector's answer reaches it only once its tools are listed (connectors.rs `answer`).
const TAKE_GRACE_NO_TURN: f64 = 30.0;

/// Seconds an answer to `card` is left to a call that may wait for it.
fn take_grace(card: &str, place: &Place) -> f64 {
    let waits = [crate::secrets::RUN_PREFIX, crate::connectors::RUN_PREFIX, crate::tool_asks::RUN_PREFIX]
        .iter()
        .any(|p| card.starts_with(p));
    if waits && place.run.is_none() {
        TAKE_GRACE_NO_TURN
    } else {
        TAKE_GRACE
    }
}
/// Accesses asked together are told together: an answer waits for those still asked in its conversation, at most this long
/// after the last one given (then the agent goes on with what it has).
const SISTERS_WAIT: f64 = 120.0;

fn sisters_wait(places: &BTreeMap<String, Place>, place: &Place, now: f64, waits: impl Fn(&str) -> bool) -> bool {
    let sisters = || {
        places.iter().filter(|(card, p)| {
            card.starts_with(crate::secrets::RUN_PREFIX) && p.agent == place.agent && p.session == place.session
        })
    };
    let last = sisters().filter_map(|(_, p)| p.decided.as_ref()).map(|d| d.at).fold(0.0, f64::max);
    now - last < SISTERS_WAIT && sisters().any(|(card, p)| p.decided.is_none() && !p.taken && waits(card))
}

/// Seconds between two questions to Hermes about a turn the hub no longer follows.
const ASK_HERMES_EVERY: f64 = 10.0;

/// This bridge process (`Decision::resuming`).
static BOOT: LazyLock<String> = LazyLock::new(py::uuid4_hex);

/// What each answer said: (the card's run id, what it asked, allowed), by agent, conversation and account.
type Decisions = Vec<(String, String, bool)>;
type ResumeKey = (String, String, String);
static RESUMES: Mutex<BTreeMap<ResumeKey, Decisions>> = Mutex::new(BTreeMap::new());
/// When Hermes was last asked about a turn (`turn_now`).
static ASKED: Mutex<BTreeMap<String, f64>> = Mutex::new(BTreeMap::new());

/// The hub said LIVE to a browser call waiting for phone exit card `run_id` (phone_exit/mod.rs `STATE`).
pub fn phone_live(config: &Config, run_id: &str) {
    update(config, run_id, |p| p.live = true);
}

/// A tool call waiting for card `run_id` returned its answer to the turn: the agent knows it.
pub fn taken(config: &Config, run_id: &str) {
    update(config, run_id, |p| p.taken = true);
}

/// A card answered before `watch` placed it (within its first second), whose waiting call could not tell the agent
/// (« Je le taperai moi-même », the browser still held when the call ended: secrets.rs): placed now in the turn of
/// the call, its answer kept for `settle` (`summary`: what it asked).
pub async fn answered_unplaced(state: &AppState, agent: &AgentConfig, run_id: &str, tool: &str, choice: &str, summary: &str) {
    let config = state.config();
    if of(&config, run_id).is_none() {
        place_made(state, agent, run_id, tool).await;
    }
    let Some(place) = update(&config, run_id, |p| {
        if p.summary.is_empty() {
            p.summary = summary.to_string();
        }
        p.clone()
    }) else {
        return;
    };
    if place.decided.is_none() && !place.taken {
        decide(state, run_id, &place, choice);
    }
}

/// The card `place` answered with `choice`: kept until the agent knows it (`settle`). A card never placed was asked
/// in no conversation: nobody to tell.
fn decide(state: &AppState, run_id: &str, place: &Place, choice: &str) {
    if crate::held_approvals::durable(run_id) && !allowed(choice) {
        return;
    }
    if place.agent.is_empty() || run_id.starts_with(crate::plans::offers::RUN_PREFIX) || main_only(run_id) {
        // an offer's card never resumes its agent: its « Oui » does what it must itself (plans/offers.rs; review R1);
        // nor does one of the place's own (a space, a tip, the time zone: their route did it, no turn asked them)
        return;
    }
    let followed = place.run.as_deref().and_then(|r| state.hub.subscription(&place.agent, r)).map(|sub| {
        let st = sub.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.followed_since, st.tool_calls)
    });
    let (followed_since, calls) = followed.unwrap_or_default();
    let decision =
        Decision { choice: choice.to_string(), at: py::time_time(), followed_since, calls, resuming: None, sending: None, held: false };
    let config = state.config();
    if update(&config, run_id, |p| {
        if p.followup.is_none() && p.decided.is_none() {
            p.decided = Some(decision.clone());
        }
    }).is_none() {
        // its place dropped meanwhile (`watch` read it before): kept again
        if let Err(err) = keep(&config, run_id, Place { decided: Some(decision), ..place.clone() }) {
            tracing::warn!(run_id, error = %err, "card answer not kept");
        }
    }
}

/// The answer leaves the card's place: the agent knows it, or never will.
fn forget(config: &Config, run_id: &str) {
    update(config, run_id, |p| p.decided = None);
}

/// The background task whose own conversation asked phone exit card `card` (None: any other card, or a card asked in
/// another conversation).
fn phone_task(config: &Config, card: &str, place: &Place) -> Option<Dict> {
    if !card.starts_with(crate::phone_exit::store::RUN_PREFIX) {
        return None;
    }
    let session = place.session.as_deref()?;
    crate::jobs::tasks(config).into_iter().find(|j| {
        j.get("agent").and_then(Value::as_str) == Some(place.agent.as_str())
            && j.get("session_id").and_then(Value::as_str) == Some(session)
    })
}

/// A phone exit's card asked in a background task that is over now (done, failed): the conversation that task was
/// asked from, and its title. Its answer goes on there, where the person is, never in the task's own conversation
/// nobody sees (1.2): Alex's Vinted job, 04/12 (« Réponds Oui à la carte et je relance le tour complet »). None: any
/// other card, or a task still under way (its own turn learns the answer, or resumes there). A task the person stopped
/// never gets here (`resume`: nothing goes on behind their stop).
fn task_over(config: &Config, card: &str, place: &Place) -> Option<(String, String)> {
    let task = phone_task(config, card, place)?;
    let session = place.session.as_deref()?;
    let asked_from = place.report.as_deref().filter(|r| *r != session)?;
    let state = task.get("state").and_then(Value::as_str).unwrap_or("");
    if !["done", "failed"].contains(&state) {
        return None;
    }
    let title = task.get("title").and_then(Value::as_str).unwrap_or("").to_string();
    Some((asked_from.to_string(), title))
}

/// Where the agent goes on: the conversation whose turn asked (a task's own), else the one it showed in, else main.
pub fn resume_in(place: &Place) -> String {
    place.session.clone().or_else(|| place.report.clone()).unwrap_or_else(|| "main".to_string())
}

/// Allowed (`once`, `always`…) or refused (`deny`, `deny_always`…). Only the words a card offers for going on are
/// allowed (Hermes' approvals, the bridge's own cards: routines, space, tips); any other word, unknown, new or
/// misspelt, is refused (11/11 review B-1: « Refuser toujours », `deny_always`, was told to the agent as ALLOWED).
pub fn allowed(choice: &str) -> bool {
    let word = choice.trim().to_lowercase();
    let word = word.split(':').next().unwrap_or_default();
    const GO_ON: [&str; 12] = [
        "once",
        "session",
        "always",
        "notify",
        "silent",
        "keep_last",
        "archive",
        "send",
        "delete",
        "try",
        "later",
        "never",
    ];
    GO_ON.contains(&word)
}

/// What the resumed turn reads (a hidden note: not in the conversation's timeline). For a routine's run (`routine`: its
/// name): the reply is that routine's report. A line already in quotes (`told_words`) is kept as it is.
pub fn resume_note_for(decisions: &[(String, bool)], routine: Option<&str>) -> String {
    let lines: Vec<String> = decisions
        .iter()
        .map(|(what, ok)| {
            let what = match what.as_str() {
                "" => "your request".to_string(),
                w if w.starts_with('«') => w.to_string(),
                w => format!("« {w} »"),
            };
            format!("- {what}: {}", if *ok { "ALLOWED" } else { "REFUSED" })
        })
        .collect();
    let report = match routine {
        Some(name) => format!(
            " Your reply is the report of your routine « {name} » to them: in a few words, what was done now that they \
             answered."
        ),
        None => String::new(),
    };
    format!(
        "<!--bip:card\nNot from the person: they answered in the app, and your turn ended before you were told:\n{}\nGo \
         on with what you were doing from where it stopped, now that you have the answer (don't ask for it again). \
         Refused: don't do it and don't ask again; say in one short sentence what that changes.{report} If nothing is \
         left to do or say, {}.\n-->",
        lines.join("\n"),
        crate::background_turn::SILENT_RULE
    )
}

/// What the resumed turn reads of card `card`'s answer: a held approval's says to do it now, exactly
/// (held_approvals.rs); a mail card's, that the bridge does it already (its « Oui » moves the mails itself).
fn told_words(config: &Config, card: &str, summary: &str, ok: bool) -> String {
    if let Some(words) = crate::held_approvals::resume_words(config, card, summary, ok) {
        return words;
    }
    if let Some(words) = crate::tool_asks::resume_words(config, card, ok) {
        return words;
    }
    let by_bridge = card.starts_with(crate::mail_tidy::RUN_PREFIX) || card.starts_with(crate::mail_rules::RUN_PREFIX);
    match (ok && by_bridge, summary.is_empty()) {
        (true, true) => "« your request » — being done now by the app itself: don't do it again".to_string(),
        (true, false) => format!("« {summary} » — being done now by the app itself: don't do it again"),
        (false, _) => summary.to_string(),
    }
}

/// The card's own tools whose result tells its answer (an access asked again). `live`:
/// the hub said LIVE to a browser call waiting for this card (`Place::live`).
fn telling_tools(card: &str, live: bool) -> &'static [&'static str] {
    const SECRET: [&str; 1] = [crate::connectors::ASK_SECRET];
    const CONNECTOR: [&str; 1] = [crate::connectors::REGISTER];
    // the phone exit's card: its tool asked again; and once the hub said LIVE to a browser call waiting for it (« reload
    // the page and go on »: browser_mcp.rs `check_phone_text`), a page the browser loads after the answer. Never that
    // LIVE alone: the call's answer may never reach the turn (it ended, Hermes gave up on the call: Alex, 01/12
    // evening); never a page alone: a turn that goes on elsewhere after a ban's card never learnt the « Oui » (review
    // of 6e86d5aed, 02/12)
    const PHONE_EXIT: [&str; 1] = [crate::phone_exit::agent::TOOL_NAME];
    const PHONE_EXIT_LIVE: [&str; 4] = [crate::phone_exit::agent::TOOL_NAME, "navigate", "reload_page", "new_tab"];
    if card.starts_with(crate::phone_exit::store::RUN_PREFIX) {
        return if live { &PHONE_EXIT_LIVE } else { &PHONE_EXIT };
    }
    if card.starts_with(crate::secrets::RUN_PREFIX) {
        &SECRET
    } else if card.starts_with(crate::connectors::RUN_PREFIX) {
        &CONNECTOR
    } else {
        &[]
    }
}

/// The turn learnt card `card`'s answer by itself: it called the card's own tool after the answer. `recent`, `calls`
/// and `followed_since`: the turn's last tool names, its count of calls and since when the hub follows it (another
/// following, after a restart, counts again from its start: not comparable, so not learnt). `live`: `Place::live`.
fn told_by(
    card: &str,
    live: bool,
    recent: &VecDeque<String>,
    calls: u32,
    followed_since: f64,
    decision: &Decision,
) -> bool {
    let tools = telling_tools(card, live);
    if tools.is_empty() || (followed_since - decision.followed_since).abs() > 1e-3 || calls < decision.calls {
        return false;
    }
    let after = (calls - decision.calls) as usize;
    // as Hermes names them: `mcp_bipagents_files_sandbox_sites_request`, `mcp_bipagents_connectors_ask_secret`
    let is = |name: &str, tool: &str| name == tool || name.strip_suffix(tool).is_some_and(|head| head.ends_with('_'));
    recent.iter().rev().take(after).any(|t| tools.iter().any(|tool| is(crate::loop_brake::bare(t), tool)))
}

/// Where the turn that asked a card is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnNow {
    /// Still going on: it may learn the answer yet.
    Going,
    /// Over, and it learnt the answer by itself.
    Told,
    /// Over without knowing it (or no turn).
    Over,
}

async fn turn_now(state: &AppState, card: &str, place: &Place, decision: &Decision) -> TurnNow {
    let Some(run) = place.run.as_deref() else { return TurnNow::Over };
    let followed = state.hub.subscription(&place.agent, run).and_then(|sub| {
        let st = sub.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.terminal.is_some() {
            let told = told_by(card, place.live, &st.recent_tools, st.tool_calls, st.followed_since, decision);
            Some(if told { TurnNow::Told } else { TurnNow::Over })
        } else if !st.finished {
            Some(TurnNow::Going)
        } else {
            None // followed no more before its end (the hub's watch gave up): as Hermes says it
        }
    });
    if let Some(now) = followed {
        return now;
    }
    // not followed here (the bridge restarted since, the run long forgotten): its status in Hermes
    let Some(agent) = state.config().agent(Some(&place.agent)).cloned() else { return TurnNow::Over };
    {
        let now = py::time_time();
        let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
        if asked.get(run).is_some_and(|at| now - at < ASK_HERMES_EVERY) {
            return TurnNow::Going;
        }
        asked.retain(|_, at| now - *at < 3600.0);
        asked.insert(run.to_string(), now);
    }
    match state.hermes.run(&agent, run).await {
        Ok(found) => {
            let status = found.get("status").and_then(Value::as_str).unwrap_or("");
            if crate::jobs::TERMINAL.contains(&status) {
                TurnNow::Over
            } else {
                TurnNow::Going
            }
        }
        Err(crate::hermes::HermesError::Http { status: 404 | 410, .. }) => TurnNow::Over,
        Err(_) => TurnNow::Going, // Hermes restarting: asked again later
    }
}

/// Every second (`watch`): each answer not told yet, its turn over, resumed (see above).
async fn settle(state: &AppState) {
    let config = state.config();
    let now = py::time_time();
    let places = load(&config);
    let mut groups = HashSet::new();
    for p in places.values() {
        let Some(n) = p.followup.as_ref() else { continue };
        if !n.owner_only && now >= n.next && groups.insert((&p.agent, &n.key)) {
            send_notice(state, &p.agent, n.clone(), now);
        }
    }
    let open: Vec<(String, Place, Decision)> = places
        .iter()
        .filter_map(|(run, place)| place.decided.clone().map(|d| (run.clone(), place.clone(), d)))
        .collect();
    for (card, place, decision) in open {
        if decision.resuming.as_deref() == Some(BOOT.as_str()) {
            continue; // its turn starting
        }
        if let Some(notice) = &decision.sending {
            // Recover the entire group together. Never regroup these decisions
            // with later answers, even if publishing the notice fails.
            if let Err(error) = recover_sending(&config, &place.agent, notice) {
                tracing::warn!(%error, "card dispatch recovery deferred");
            }
            continue;
        }
        if place.taken || now - decision.at > STALE_DAYS * 86400.0 {
            forget(&config, &card);
            continue;
        }
        if now - decision.at < take_grace(&card, &place)
            || card.starts_with(crate::secrets::RUN_PREFIX) && sisters_wait(&places, &place, now, crate::secrets::waits)
        {
            continue;
        }
        // « Je le taperai moi-même »: once the person has taken the agent's browser and handed it back (secrets.rs)
        match crate::secrets::self_hand(state, &card, &place.agent, &decision.choice, decision.held, now - decision.at) {
            Some(crate::secrets::Hand::Taken) => {
                update(&config, &card, |p| p.decided.iter_mut().for_each(|d| d.held = true));
                continue;
            }
            Some(crate::secrets::Hand::Wait) => continue,
            Some(crate::secrets::Hand::Closed) => {
                // never taken while the agent waited, or kept too long: nothing told (review of 17/11)
                tracing::info!(agent = %place.agent, card = %card, "typed by the person: closed, the hand never came back");
                forget(&config, &card);
                continue;
            }
            Some(crate::secrets::Hand::Back) | None => {}
        }
        match turn_now(state, &card, &place, &decision).await {
            TurnNow::Going => {}
            TurnNow::Told => {
                tracing::info!(agent = %place.agent, card = %card, "the turn learnt the card's answer by itself");
                forget(&config, &card);
            }
            TurnNow::Over => resume(state, &card, &place, &decision),
        }
    }
}

/// Card `card`'s answer, not told yet, taken by this process to tell it (false: told, taken by a call, or being told).
fn claim(config: &Config, card: &str) -> bool {
    update(config, card, |p| match p.decided.as_mut() {
        Some(d) if !p.taken && d.sending.is_none() && d.resuming.as_deref() != Some(BOOT.as_str()) => {
            d.resuming = Some(BOOT.clone());
            true
        }
        _ => false,
    }) == Some(true)
}

/// The answer `decision` to card `card` claimed by this process, then told in one turn with those of the same
/// conversation answered within `RESUME_GATHER`.
fn resume(state: &AppState, card: &str, place: &Place, decision: &Decision) {
    let config = state.config();
    let Some(agent) = config.agent(Some(&place.agent)).cloned() else {
        forget(&config, card);
        return;
    };
    // a phone card of a background task the person stopped (their conversation's stop stops what it launched): their
    // later « Oui » resumes nothing — never « start it again » behind their stop (review of 476126456; as tool_asks.rs
    // `hold_back`, jobs.rs « nothing goes on behind the person's stop »). The session it made stays, unused.
    if phone_task(&config, card, place).is_some_and(|task| crate::jobs::task_stopped(Some(&state.hub), &config, &task)) {
        tracing::info!(agent = %agent.name, card, "a phone card of a task the person stopped: answered, nothing resumes");
        forget(&config, card);
        return;
    }
    if let Some(id) = card.strip_prefix(crate::held_approvals::RUN_PREFIX) {
        if !crate::threads::lab::automation::open(&config) {
            return; // still pending after the pause
        }
        if !crate::held_approvals::durable(card)
            && !crate::held_approvals::book_resume(&config, &agent.name, id, allowed(&decision.choice))
        {
            return;
        }
    }
    if !claim(&config, card) {
        return;
    }
    if let Some(id) = card.strip_prefix(crate::held_approvals::RUN_PREFIX).filter(|id| id.starts_with("h13_")) {
        // Never mix two lab capabilities, nor take the action from the place/log.
        let held = crate::held_approvals::get(&config, id).filter(|h| {
            crate::threads::lab::enabled()
                && state.hermes.is_rust_agent(&agent)
                && h.agent == agent.name
                && h.session == place.session
                && place.run.as_deref() == Some(h.run.as_str())
                && h.answered.as_ref().is_some_and(|(choice, at)| {
                    choice == "once" && py::time_time() < at + crate::held_approvals::GRANT_SECONDS
                })
        });
        let Some(session) = held.and_then(|h| h.session) else {
            forget(&config, card);
            return;
        };
        let state = state.clone();
        let decisions = vec![(card.to_string(), String::new(), true)];
        tokio::spawn(async move { resume_turn(&state, &agent, &session, &decisions).await });
        return;
    }
    let over = task_over(&config, card, place);
    let conversation = match &over {
        Some((asked_from, _)) => asked_from.clone(),
        None => resume_in(place),
    };
    let key = (agent.name.clone(), conversation, config.outbox.db_path.clone());
    let first = {
        let mut waiting = RESUMES.lock().unwrap_or_else(|e| e.into_inner());
        let list = waiting.entry(key.clone()).or_default();
        // « Je le taperai moi-même »: the person signed in themselves, the agent goes on (secrets.rs)
        let ok = allowed(&decision.choice) || decision.choice == crate::secrets::SELF;
        let mut words = crate::secrets::resume_words(card, &decision.choice, &place.summary)
            .or_else(|| crate::phone_exit::agent::resume_words(&config, &place.agent, card, ok))
            .unwrap_or_else(|| told_words(&config, card, &place.summary, ok));
        if let (Some((_, title)), true) = (&over, ok) {
            words.push_str(&format!(
                " (your background task « {title} » that needed it is over: start it again with start_task to finish \
                 it, now that it can)"
            ));
        }
        list.push((card.to_string(), words, ok));
        list.len() == 1
    };
    if !first {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(RESUME_GATHER).await;
        let decisions = RESUMES.lock().unwrap_or_else(|e| e.into_inner()).remove(&key).unwrap_or_default();
        // one a waiting call returned meanwhile is known already
        let config = state.config();
        let decisions: Decisions = decisions
            .into_iter()
            .filter(|(card, _, ok)| {
                if let Some(id) = card.strip_prefix(crate::held_approvals::RUN_PREFIX) {
                    if !crate::held_approvals::book_resume(&config, &agent.name, id, *ok) {
                        update(&config, card, |p| {
                            if let Some(d) = p.decided.as_mut() {
                                d.resuming = None;
                            }
                        });
                        return false;
                    }
                }
                let taken = of(&config, card).is_none_or(|p| p.taken || p.decided.is_none());
                if taken {
                    forget(&config, card);
                }
                !taken
            })
            .collect();
        if !decisions.is_empty() {
            resume_turn(&state, &agent, &key.1, &decisions).await;
        }
    });
}

// A card can already have taken effect (e.g. moving mail) even though
// the next turn never produced a receipt. A notice is not a new task.
fn missing_followup(lang: &str) -> &'static str {
    match lang {
        "fr" => "Ta réponse à la carte est enregistrée. Je n’ai pas pu confirmer la suite. Vérifie le résultat avant de répéter l’action.",
        "de" => "Deine Antwort auf die Karte ist gespeichert. Ich konnte die Fortsetzung nicht bestätigen. Prüfe das Ergebnis, bevor du die Aktion wiederholst.",
        "es" => "Tu respuesta a la tarjeta se ha guardado. No he podido confirmar la continuación. Comprueba el resultado antes de repetir la acción.",
        "nl" => "Je antwoord op de kaart is opgeslagen. Ik kon het vervolg niet bevestigen. Controleer het resultaat voordat je de actie herhaalt.",
        _ => "Your response to the card was recorded. I couldn’t confirm the next step. Check the result before repeating the action.",
    }
}

fn followup_key(conversation: &str, cards: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut ids = cards.to_vec();
    ids.sort_unstable();
    let mut hash = Sha256::new();
    for part in std::iter::once(conversation).chain(ids) {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("handback:card-unconfirmed-{}", hex::encode(hash.finalize()))
}

/// Only a delivery receipt may retire this notice. No decision or tool
/// payload travels with it. All members of the group use the same outbox id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Followup {
    key: String,
    session: String,
    notify: bool,
    at: f64,
    next: f64,
    // Render on the owner route only. Never hand this entry to the
    // outbox, other households, project readers, the model or push.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    owner_only: bool,
}

/// A shared agent has no private outbox. Its owner still sees what happened
/// under the recorded card, without making this notice part of the shared feed.
pub(crate) fn owner_notices(
    config: &Config, name: &str, sessions: &[String], main: bool, lang: &str,
) -> Vec<(String, f64, String, &'static str)> {
    let sessions = sessions.iter().map(String::as_str).collect();
    let mut keys = HashSet::new();
    let mut notices = Vec::new();
    for place in load(config).into_values() {
        let Some(n) = place.followup.as_ref() else { continue };
        if !n.owner_only || place.agent != name || !place.shows_in(&sessions, main) || !keys.insert(n.key.clone()) {
            continue;
        }
        let Some(hash) = n.key.strip_prefix("handback:card-unconfirmed-") else { continue };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        notices.push((format!("n_{hash}"), n.at, place.report.unwrap_or_default(), missing_followup(lang)));
    }
    notices
}

fn private_recipient(config: &Config, name: &str) -> bool {
    matches!(crate::family_agent::family_for_delivery(config, name), Ok(false))
        && matches!(crate::project_agent::project_for_delivery(config, name), Ok(false))
        && matches!(crate::agent_shares::shared_for_delivery(config, name), Ok(false))
        && matches!(crate::read_shares::shared_for_delivery(config, name), Ok(false))
}

fn followup_notice(config: &Config, name: &str, cards: &[&str], conversation: &str, notify: bool) -> Followup {
    Followup {
        key: followup_key(conversation, cards),
        session: if conversation == "main" { String::new() } else { conversation.to_owned() },
        notify,
        at: py::time_time(),
        next: 0.0,
        owner_only: !private_recipient(config, name),
    }
}

pub(crate) fn mark_sending(
    config: &Config, name: &str, cards: &[&str], conversation: &str, notify: bool,
) -> std::io::Result<()> {
    let notice = followup_notice(config, name, cards, conversation, notify);
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(config);
    for card in cards {
        let decision = all.get_mut(*card).filter(|p| p.agent == name && !p.taken && p.followup.is_none())
            .and_then(|p| p.decided.as_mut())
            .filter(|d| d.resuming.as_deref() == Some(BOOT.as_str()) && d.sending.is_none())
            .ok_or(std::io::ErrorKind::NotFound)?;
        decision.sending = Some(notice.clone());
    }
    crate::profile_files::write_registry(&path(config), &serde_json::to_vec(&all)?)
}

fn recover_sending(config: &Config, name: &str, notice: &Followup) -> std::io::Result<()> {
    let family = matches!(crate::family_agent::family_for_delivery(config, name), Ok(true));
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(config);
    let mut changed = false;
    for place in all.values_mut().filter(|p| p.agent == name) {
        if place.decided.as_ref().is_some_and(|d| d.sending.as_ref() == Some(notice)
            && d.resuming.as_deref() != Some(BOOT.as_str()))
        {
            place.decided = None;
            if !place.taken && !family {
                place.followup = Some(notice.clone());
            }
            changed = true;
        }
    }
    if changed {
        save(config, &all)?;
    }
    Ok(())
}

fn queue_followup(config: &Config, name: &str, cards: &[&str], conversation: &str, notify: bool) -> std::io::Result<()> {
    let notice = followup_notice(config, name, cards, conversation, notify);
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(config);
    let mut changed = false;
    for card in cards {
        let Some(p) = all.get_mut(*card) else { continue };
        if p.agent == name && p.decided.as_ref().and_then(|d| d.resuming.as_deref()) == Some(BOOT.as_str()) {
            p.decided = None;
            if !p.taken {
                p.followup = Some(notice.clone());
            }
            changed = true;
        }
    }
    if !changed {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    save(config, &all)
}

// One timed claim across all cards. The watcher can retry only this notice
// after a crash. A lost acknowledgement reuses the same outbox key.
fn advance_notice(config: &Config, name: &str, notice: &Followup, next: Option<f64>) -> std::io::Result<bool> {
    replace_notice(config, name, notice, next.map(|next| Followup { next, ..notice.clone() }))
}

fn replace_notice(
    config: &Config, name: &str, notice: &Followup, replacement: Option<Followup>,
) -> std::io::Result<bool> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load(config);
    let mut changed = false;
    for p in all.values_mut().filter(|p| p.agent == name) {
        if p.followup.as_ref() == Some(notice) {
            p.followup.clone_from(&replacement);
            changed = true;
        }
    }
    if changed {
        save(config, &all)?;
    }
    Ok(changed)
}

fn send_notice(state: &AppState, name: &str, mut pending: Followup, now: f64) {
    use crate::background_turn::{Delivery, Pipeline};
    let config = state.config();
    let next = now + 60.0;
    if !matches!(advance_notice(&config, name, &pending, Some(next)), Ok(true)) {
        return;
    }
    pending.next = next;
    let Some(agent) = config.agent(Some(name)).filter(|a| a.name == name).cloned() else { return };
    let state = state.clone();
    tokio::spawn(async move {
        let config = state.config();
        if config.agent(Some(&agent.name)) != Some(&agent) {
            return;
        }
        // A share may have started while the bridge was down. A lost
        // acknowledgement must not cause a second line to be projected.
        if !private_recipient(&config, &agent.name) {
            let Ok(rows) = state.store.run(
                "SELECT 1 FROM outbox WHERE agent=? AND ntfy_id=? LIMIT 1",
                vec![agent.name.clone().into(), pending.key.clone().into()],
            ).await else {
                return; // still pending, check again after the lease
            };
            let local = rows.is_empty();
            let replacement = local.then(|| Followup {
                owner_only: true, notify: false, next: 0.0, ..pending.clone()
            });
            match replace_notice(&config, &agent.name, &pending, replacement) {
                Ok(true) if local => {
                    let mut reports = HashSet::new();
                    for place in load(&config).into_values() {
                        if place.agent == agent.name
                            && place.followup.as_ref().is_some_and(|n| n.owner_only && n.key == pending.key)
                            && reports.insert(place.report.clone())
                        {
                            crate::threads::threads_of(&state).touch(&agent.name, place.report.as_deref(), "answered").await;
                        }
                    }
                }
                Err(err) => tracing::warn!(error = %err, "card notice change not recorded"),
                _ => {}
            }
            return;
        }
        if now - pending.at > STALE_DAYS * 86400.0 {
            if let Err(err) = advance_notice(&config, &agent.name, &pending, None) {
                tracing::warn!(error = %err, "expired card notice not cleared");
            }
            return;
        }
        let lang = crate::handback::language_of(&config, &agent);
        let notice = Delivery {
            agent: agent.clone(),
            session: pending.session.clone(),
            key: pending.key.clone(),
            title: if agent.display_name.is_empty() { agent.name.clone() } else { agent.display_name.clone() },
            text: missing_followup(&lang).into(),
            as_written: false,
            seen: true,
            run_id: None,
            notify: pending.notify,
            files: Vec::new(),
        };
        if Pipeline::of(&state).deliver(&notice).await {
            if let Err(err) = advance_notice(&config, &agent.name, &pending, None) {
                tracing::warn!(error = %err, "card notice receipt not kept");
            }
        } else {
            tracing::warn!(agent = %agent.name, "card follow-up notice pending");
        }
    });
}

async fn resume_turn(state: &AppState, agent: &AgentConfig, conversation: &str, decisions: &Decisions) {
    use crate::background_turn::{Delivery, Kind, Pipeline, Turn};
    let pipeline = Pipeline::of(state);
    let told: Vec<(String, bool)> = decisions.iter().map(|(_, what, ok)| (what.clone(), *ok)).collect();
    // a routine's run (a card it asked at night): the reply is its report, in the Boîte as the routine's
    let routine = crate::routines::of_session(state, agent, conversation).await;
    let note = resume_note_for(&told, routine.as_ref().map(|r| r.name.as_str()));
    let mut turn = Turn::new(agent, Kind::Card, conversation, note);
    turn.budget = Some(RESUME_BUDGET);
    tracing::info!(agent = %agent.name, conversation, cards = decisions.len(), "a card answered: the agent resumes");
    let config = state.config();
    let cards: Vec<&str> = decisions.iter().map(|(card, ..)| card.as_str()).collect();
    let is_routine = routine.is_some();
    // started: the answers leave their places (told now, never again)
    let started = |run: &str| {
        if is_routine {
            state.hub.mark_hidden_thread(&agent.name, run);
        }
        cards.iter().for_each(|card| forget(&config, card));
    };
    let held = cards
        .first()
        .and_then(|card| card.strip_prefix(crate::held_approvals::RUN_PREFIX))
        .filter(|id| id.starts_with("h13_"))
        .map(|id| (state, id));
    let notify = routine.as_ref().is_none_or(|r| !r.muted);
    match pipeline.run_then_held(&turn, started, held, &cards, notify).await {
        Ok(ran) if ran.answered() && !crate::background_turn::is_silent(&ran.text) && routine.is_some() => {
            if let Some(r) = &routine {
                let sent = crate::routines::deliver_resumed(state, &pipeline, agent, r, &ran).await;
                tracing::info!(agent = %agent.name, routine = %r.id, sent = %sent, "a routine's card answered: its report");
            }
        }
        Ok(ran) if ran.answered() && !crate::background_turn::is_silent(&ran.text) => {
            let title = config.agent(Some(&agent.name)).map(|a| a.display_name.clone()).filter(|n| !n.is_empty());
            let delivery = Delivery {
                agent: agent.clone(),
                session: ran.session.clone(),
                key: format!("handback:card-{}", ran.run_id),
                title: title.unwrap_or_else(|| agent.name.clone()),
                text: ran.text.clone(),
                as_written: true,
                seen: false,
                run_id: Some(ran.run_id.clone()),
                notify: true,
                files: Vec::new(),
            };
            pipeline.deliver(&delivery).await;
        }
        Ok(ran) => {
            // the brake stopped it: its plain line, never silence
            let title = config.agent(Some(&agent.name)).map(|a| a.display_name.clone()).filter(|n| !n.is_empty());
            let told = !ran.answered()
                && pipeline.tell_stopped(agent, &ran, &title.unwrap_or_else(|| agent.name.clone()), "handback:card").await;
            tracing::info!(agent = %agent.name, status = %ran.status, told, "resumed turn: nothing to tell");
        }
        Err(why) if again(&why) => {
            // the conversation still busy, Hermes unreachable: tried again (`settle`)
            tracing::info!(agent = %agent.name, why = %why, "resumed turn not run yet: tried again");
            for card in &cards {
                update(&config, card, |p| {
                    if let Some(d) = p.decided.as_mut() {
                        d.resuming = None;
                        d.sending = None;
                    }
                });
            }
        }
        Err(why) => {
            tracing::info!(agent = %agent.name, why = %why, "resumed turn not run");
            // The common family thread can contain another person's answers.
            if matches!(crate::family_agent::family_for_delivery(&config, &agent.name), Ok(true)) {
                cards.iter().for_each(|card| forget(&config, card));
                return;
            }
            // Replace the entire group's decisions with the notice in a single rename.
            if let Err(err) = queue_followup(&config, &agent.name, &cards, conversation, notify) {
                tracing::warn!(agent = %agent.name, error = %err, "card notice not recorded");
                return;
            }
            // Wake only the local view that showed the card. The job or
            // routine which asked it may be in a different, hidden session.
            let places = load(&config);
            let mut reports = HashSet::new();
            for card in &cards {
                let Some(place) = places.get(*card) else { continue };
                if place.followup.as_ref().is_some_and(|n| n.owner_only) && reports.insert(place.report.clone()) {
                    crate::threads::threads_of(state).touch(&agent.name, place.report.as_deref(), "answered").await;
                }
            }
        }
    }
}

/// A resumed turn that could not start now but may later.
fn again(why: &crate::background_turn::NotRun) -> bool {
    use crate::background_turn::NotRun;
    match why {
        NotRun::Busy => true,
        NotRun::Refused(err) => err.is_transport(),
        NotRun::Credit | NotRun::Gone => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_followup_only_retries_the_notice_even_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let cards = ["bip-site-a", "bip-site-b"];
        for card in cards {
            let place = Place { agent: "vie".into(), decided: Some(decision(5.0, 2)), ..Place::default() };
            keep(&config, card, place).unwrap();
            assert!(claim(&config, card));
        }
        queue_followup(&config, "vie", &cards, "s1", false).unwrap();
        let reopen = config_in(dir.path());
        let pending = of(&reopen, cards[0]).unwrap().followup.unwrap();
        assert_eq!(pending.key, followup_key("s1", &cards));
        assert_eq!(pending.session, "s1");
        assert!(!pending.notify);
        for card in cards {
            assert_eq!(of(&reopen, card).unwrap().followup.as_ref(), Some(&pending));
            assert!(!claim(&reopen, card));
        }
        assert!(!advance_notice(&reopen, "other", &pending, None).unwrap());
        assert!(advance_notice(&reopen, "vie", &pending, Some(100.0)).unwrap());
        assert!(!advance_notice(&config, "vie", &pending, None).unwrap());
        let retry = of(&config, cards[1]).unwrap().followup.unwrap();
        assert_eq!(retry.key, pending.key);
        assert!(advance_notice(&config, "vie", &retry, None).unwrap());
        for card in cards {
            let p = of(&reopen, card).unwrap();
            assert!(p.followup.is_none() && p.decided.is_none());
            assert!(!claim(&reopen, card));
        }
    }

    #[test]
    fn shared_followup_stays_on_the_owner_page_even_after_the_share_ends() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let registry = dir.path().join("read-shares.json");
        std::fs::write(&registry, r#"{"shares":{"x":{"agent":"vie","ends":9999999999}}}"#).unwrap();
        assert!(!private_recipient(&config, "vie"));
        let cards = ["bip-mail-one", "bip-mail-two"];
        for card in cards {
            let place = Place { agent: "vie".into(), report: Some("shown".into()), session: Some("hidden".into()),
                decided: Some(decision(5., 2)), ..Place::default() };
            keep(&config, card, place).unwrap();
            assert!(claim(&config, card));
        }
        queue_followup(&config, "vie", &cards, "hidden", true).unwrap();
        std::fs::remove_file(registry).unwrap();
        let config = config_in(dir.path());
        assert!(private_recipient(&config, "vie"));
        for card in cards {
            let saved = of(&config, card).unwrap();
            assert!(saved.decided.is_none() && saved.followup.unwrap().owner_only);
            assert!(!claim(&config, card));
        }
        let sessions = ["shown".into()];
        let local = owner_notices(&config, "vie", &sessions, false, "fr");
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].3, missing_followup("fr"));
        assert!(owner_notices(&config, "vie", &["hidden".into()], false, "fr").is_empty());
        assert!(owner_notices(&config, "vie", &[], true, "fr").is_empty());
        assert!(owner_notices(&config, "other", &sessions, true, "fr").is_empty());
    }

    #[test]
    fn one_followup_notice_per_conversation_and_group() {
        let key = followup_key("s1", &["first", "second"]);
        assert_eq!(key, followup_key("s1", &["second", "first"]));
        assert_ne!(key, followup_key("s2", &["first", "second"]));
        assert_ne!(key, followup_key("s1", &["firstsecond"]));
        assert_ne!(key, followup_key("s1", &["first"]));
        assert!(!key.contains("first"));
        assert_eq!(missing_followup("unknown"), missing_followup("en"));
        let lines: HashSet<_> = ["fr", "en", "de", "es", "nl"].map(missing_followup).into_iter().collect();
        assert_eq!(lines.len(), 5);
    }

    #[test]
    fn a_card_shows_where_it_was_asked_and_where_that_reports() {
        let sessions: HashSet<&str> = ["s_main"].into_iter().collect();
        let place = |s: Option<&str>, r: Option<&str>| Place {
            agent: "vie".into(),
            session: s.map(str::to_string),
            report: r.map(str::to_string),
            ..Place::default()
        };
        // asked in the main conversation
        assert!(place(Some("s_main"), Some("s_main")).shows_in(&sessions, true));
        // a task asked from nowhere, a routine: the main conversation only, never its own too (one card, 09/12)
        assert!(place(Some("s_task"), None).shows_in(&sessions, true));
        assert!(!place(Some("s_task"), None).shows_in(&["s_task"].into_iter().collect(), false));
        // a task asked from a side conversation: there, not in the main one nor its own
        assert!(!place(Some("s_task"), Some("s_side")).shows_in(&sessions, true));
        assert!(place(Some("s_task"), Some("s_side")).shows_in(&["s_side"].into_iter().collect(), false));
        assert!(!place(Some("s_task"), Some("s_side")).shows_in(&["s_task"].into_iter().collect(), false));
        // a side conversation's card is not the main one's
        assert!(!place(Some("s_side"), Some("s_side")).shows_in(&sessions, true));
    }

    /// Review of 10/12: a card placed in a trigger's conversation before the upgrade hid it shows in main again.
    #[test]
    fn cards_of_a_conversation_hidden_since_report_to_main() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let place = |s: &str| Place { agent: "vie".into(), session: Some(s.into()), report: Some(s.into()), ..Place::default() };
        keep(&config, "bip-cart-1", place("trig_s")).unwrap();
        keep(&config, "bip-mail-2", place("person_s")).unwrap();
        assert_eq!(report_moved(&config, "vie", &["trig_s".to_string()], None).unwrap(), 1);
        let main: HashSet<&str> = ["main_s"].into_iter().collect();
        assert!(of(&config, "bip-cart-1").unwrap().shows_in(&main, true));
        assert_eq!(of(&config, "bip-mail-2").unwrap().report.as_deref(), Some("person_s"));
    }

    #[test]
    fn a_routines_late_answer_says_what_the_app_did_and_asks_for_its_report() {
        let config = Config::with_key("k");
        // a mail card: the bridge moves the mails itself on « Oui »; never told to do it again
        let mail = told_words(&config, "bip-mail-x", "Vie veut déplacer 12 e-mails", true);
        assert!(mail.starts_with("« Vie veut déplacer 12 e-mails »") && mail.contains("don't do it again"), "{mail}");
        assert_eq!(told_words(&config, "bip-mail-x", "Vie veut déplacer 12 e-mails", false), "Vie veut déplacer 12 e-mails");
        assert_eq!(told_words(&config, "bip-site-x", "s", true), "s");
        let note = resume_note_for(&[(mail, true), ("s".into(), false)], Some("Tri de nuit"));
        assert!(note.contains("- « Vie veut déplacer 12 e-mails » — being done") && note.contains("- « s »: REFUSED"), "{note}");
        assert!(note.contains("report of your routine « Tri de nuit »"));
        assert!(!resume_note_for(&[("s".into(), true)], None).contains("routine"));
    }

    #[test]
    fn a_late_answer_resumes_where_it_was_asked_saying_what_was_decided() {
        let place = |s: Option<&str>, r: Option<&str>| Place {
            agent: "vie".into(),
            session: s.map(str::to_string),
            report: r.map(str::to_string),
            ..Place::default()
        };
        // a background task in its own conversation, a person's in theirs, no turn in the main one
        assert_eq!(resume_in(&place(Some("s_task"), Some("s_side"))), "s_task");
        assert_eq!(resume_in(&place(Some("s_side"), Some("s_side"))), "s_side");
        assert_eq!(resume_in(&place(None, None)), "main");
        assert!(allowed("once") && allowed("always") && !allowed("deny"));
        // a word no card offers for going on is refused: « Refuser toujours », a new or misspelt word
        assert!(!allowed("deny_always") && !allowed("refused") && !allowed("alwyas") && !allowed(""));
        assert!(allowed(" Always ") && allowed("keep_last") && allowed("notify"));
        let note = resume_note_for(&[("Vie veut envoyer des données à connect.garmin.com".into(), true), (String::new(), false)], None);
        assert!(note.starts_with("<!--bip:card\n") && note.ends_with("-->"));
        assert!(note.contains("your turn ended before you were told"));
        assert!(note.contains("- « Vie veut envoyer des données à connect.garmin.com »: ALLOWED"));
        assert!(note.contains("- your request: REFUSED") && note.contains("[SILENT]"));
        // kept with the place, read back by an older file too
        let kept: Place = serde_json::from_str(r#"{"agent": "vie", "session": "s", "report": "s", "at": 1.0}"#).unwrap();
        assert_eq!((kept.run, kept.summary, kept.decided, kept.taken), (None, String::new(), None, false));
    }

    fn config_in(dir: &std::path::Path) -> Config {
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.join("bridge.db").to_string_lossy().into_owned();
        config
    }

    fn decision(followed_since: f64, calls: u32) -> Decision {
        Decision { choice: "once".into(), at: 10.0, followed_since, calls, resuming: None, sending: None, held: false }
    }

    fn told_by_now(card: &str, recent: &VecDeque<String>, calls: u32, followed_since: f64, d: &Decision) -> bool {
        told_by(card, false, recent, calls, followed_since, d)
    }

    #[test]
    fn an_answer_is_kept_until_told_once_whatever_the_order() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let place = Place { agent: "vie".into(), session: Some("s".into()), run: Some("run_1".into()), ..Place::default() };
        // no place: nothing kept, nothing to tell
        assert!(!claim(&config, "bip-site-a"));
        taken(&config, "bip-site-a");
        assert_eq!(of(&config, "bip-site-a"), None);
        keep(&config, "bip-site-a", place.clone()).unwrap();
        keep(&config, "bip-secret-b", place.clone()).unwrap();
        // placed, not answered: nothing to claim
        assert!(!claim(&config, "bip-site-a"));
        // answered (the turn going on): claimed once, never twice by this process
        update(&config, "bip-site-a", |p| p.decided = Some(decision(5.0, 2)));
        assert!(claim(&config, "bip-site-a"));
        assert!(!claim(&config, "bip-site-a"));
        assert_eq!(of(&config, "bip-site-a").unwrap().decided.unwrap().resuming.as_deref(), Some(BOOT.as_str()));
        // its turn started: told, gone
        forget(&config, "bip-site-a");
        assert!(!claim(&config, "bip-site-a") && of(&config, "bip-site-a").unwrap().decided.is_none());
        // a bridge restarted before its turn started: claimed again by the new process
        update(&config, "bip-site-a", |p| {
            p.decided = Some(Decision { resuming: Some("another-process".into()), ..decision(5.0, 2) })
        });
        assert!(claim(&config, "bip-site-a"));
        // a waiting call returned it, before or after the answer was kept: never claimed
        taken(&config, "bip-secret-b");
        update(&config, "bip-secret-b", |p| p.decided = Some(decision(5.0, 2)));
        assert!(!claim(&config, "bip-secret-b"));
        let kept = of(&config, "bip-secret-b").unwrap();
        assert!(kept.taken && kept.decided.is_some());
        // a call may wait with no turn followed (Hermes' cron): left to it longer; a site's or a mail card's never waits
        let turnless = Place { run: None, ..place.clone() };
        assert_eq!(take_grace("bip-secret-b", &place), TAKE_GRACE);
        assert_eq!(take_grace("bip-secret-b", &turnless), TAKE_GRACE_NO_TURN);
        // three accesses asked together: the first answer waits for the others, not for ever, nor for another conversation's
        let at = |t: Option<f64>, session: &str| Place {
            agent: "vie".into(), session: Some(session.into()), decided: t.map(|at| Decision { at, ..decision(0.0, 0) }), ..Place::default()
        };
        let all: BTreeMap<String, Place> = [("bip-secret-1", at(Some(10.0), "s")), ("bip-secret-2", at(Some(60.0), "s")),
            ("bip-secret-3", at(None, "s")), ("bip-secret-4", at(Some(10.0), "other"))]
            .into_iter().map(|(card, p)| (card.to_string(), p)).collect();
        let wait = |card: &str, now: f64, waits: bool| sisters_wait(&all, &all[card], now, |_| waits);
        assert!(wait("bip-secret-1", 170.0, true) && wait("bip-secret-2", 170.0, true), "after the last answer");
        assert!(!wait("bip-secret-1", 181.0, true) && !wait("bip-secret-1", 70.0, false) && !wait("bip-secret-4", 12.0, true));
        assert_eq!(take_grace("bip-conn-c", &turnless), TAKE_GRACE_NO_TURN);
        assert_eq!(take_grace("bip-site-a", &turnless), TAKE_GRACE);
        assert_eq!(take_grace("bip-mail-d", &turnless), TAKE_GRACE);
        // kept on disk: read back by the next process, its place unchanged
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(path(&config)).unwrap()).unwrap();
        assert_eq!(raw["bip-secret-b"]["taken"], json!(true));
        assert_eq!(raw["bip-secret-b"]["decided"]["choice"], json!("once"));
        assert_eq!(raw["bip-secret-b"]["session"], json!("s"));
        assert!(raw["bip-site-a"].get("taken").is_none());
    }

    #[test]
    fn a_turn_learnt_the_answer_only_by_calling_the_cards_own_tool_after_it() {
        let recent = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<VecDeque<String>>();
        let tools = recent(&["mcp_bipagents_connectors_ask_secret", "terminal", "mcp_bipagents_connectors_ask_secret"]);
        // two calls since the answer (terminal, the access asked again): learnt
        assert!(told_by_now("bip-secret-x", &tools, 3, 5.0, &decision(5.0, 1)));
        // only the call that asked was before the answer: not learnt
        let asked = recent(&["mcp_bipagents_connectors_ask_secret", "terminal"]);
        assert!(!told_by_now("bip-secret-x", &asked, 2, 5.0, &decision(5.0, 1)));
        assert!(!told_by_now("bip-secret-x", &tools, 1, 5.0, &decision(5.0, 1)));
        // the hub follows it again after a restart (its count from the start): not comparable
        assert!(!told_by_now("bip-secret-x", &tools, 3, 99.0, &decision(5.0, 1)));
        assert!(!told_by_now("bip-secret-x", &tools, 0, 5.0, &decision(5.0, 1)));
        // a site's card of before 09/12 has no such tool any more
        assert!(!told_by_now("bip-site-x", &tools, 3, 5.0, &decision(5.0, 1)));
        // a secret asked again; a mail card has no such tool (always told by a resume)
        let secret = recent(&["mcp_bipagents_connectors_ask_secret"]);
        assert!(told_by_now("bip-secret-x", &secret, 2, 5.0, &decision(5.0, 1)));
        assert!(!told_by_now("bip-conn-x", &secret, 2, 5.0, &decision(5.0, 1)));
        assert!(!told_by_now("bip-mail-x", &tools, 3, 5.0, &decision(5.0, 0)));
        // a tool whose name only ends the same way is another tool
        let other = recent(&["mcp_bipagents_connectors_notask_secret"]);
        assert!(!told_by_now("bip-secret-x", &other, 2, 5.0, &decision(5.0, 1)));
        // the phone exit's card: a page loaded after the answer tells it only once the hub said LIVE to a browser call
        // waiting for it (review of 6e86d5aed, 02/12: a ban's turn that goes on elsewhere never learnt the « Oui »)
        let page = recent(&["mcp_stealth_navigate", "mcp_stealth_reload_page"]);
        assert!(!told_by("bip-exit-x", false, &page, 2, 5.0, &decision(5.0, 1)));
        assert!(told_by("bip-exit-x", true, &page, 2, 5.0, &decision(5.0, 1)));
        assert!(!told_by("bip-exit-x", true, &page, 1, 5.0, &decision(5.0, 1)), "no call since the answer");
        let asked_again = recent(&["mcp_stealth_navigate", "mcp_bipagents_ask_phone_exit"]);
        assert!(told_by("bip-exit-x", false, &asked_again, 2, 5.0, &decision(5.0, 1)));
    }

    /// A14 (#27.3/#28.2) & D13: `answered_via` for a bridge card placed from a hidden session (`report: None`,
    /// `session: Some("trig_s")`) must record the decision under `main`'s tip session, never under `"trig_s"`,
    /// and `with_session` must map it to `main`'s tip too.
    #[tokio::test]
    async fn c2_a14_and_d13_answered_via_and_with_session_use_main_tip_never_hidden_session() {
        use axum::{routing::get, Json, Router};
        let hermes_router = Router::new()
            .route("/api/sessions", get(|| async { Json(json!({"sessions": [{"id": "api_main", "title": "Bot Chat"}]})) }))
            .route("/api/sessions/{id}", get(|| async { Json(json!({"id": "api_main", "messages": []})) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { let _ = axum::serve(listener, hermes_router).await; });

        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::parse_config(
            &json!({
                "bridge_key": "k".repeat(32),
                "data_dir": dir.path().join("data").to_string_lossy(),
                "outbox": {"db_path": dir.path().join("data/bridge.db").to_string_lossy()},
                "agents": {"vie": {"display_name": "Vie", "hermes_url": format!("http://127.0.0.1:{port}"), "hermes_key": "h".repeat(32)}}
            }),
            None,
        )
        .unwrap();
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        let app = crate::app::create_app(config.clone(), crate::app::AppOptions::default()).unwrap();
        let state = app.state.clone();
        let agent = config.agent(Some("vie")).unwrap().clone();
        state
            .store
            .run(
                "INSERT INTO threads (id, agent, kind, created_at, updated_at) VALUES ('t_main', 'vie', 'main', 'x', 'x')",
                vec![],
            )
            .await
            .unwrap();
        state
            .store
            .run(
                "INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) VALUES ('vie', 'api_main', 't_main', 0, 'root', 'x')",
                vec![],
            )
            .await
            .unwrap();

        let place = Place {
            agent: "vie".into(),
            session: Some("trig_s".into()),
            report: None,
            summary: "Créer le déclencheur".into(),
            ..Place::default()
        };
        keep(&config, "bip-trig-abc", place).unwrap();

        // D13: with_session maps hidden bridge card to main's tip
        let mut item = Dict::new();
        item.insert("run_id".into(), json!("bip-trig-abc"));
        item.insert("agent".into(), json!("vie"));
        let mapped = with_session(&state, &config, item).await;
        assert_eq!(mapped.get("session_id").and_then(Value::as_str), Some("api_main"));

        // A14: answered_via logs under api_main, never under hidden trig_s
        answered_via(&state, &agent, "bip-trig-abc", "once", None, None).await;
        let in_main = crate::approvals_log::list(&config, "vie", Some("api_main"));
        let in_hidden = crate::approvals_log::list(&config, "vie", Some("trig_s"));
        assert!(
            in_main.iter().any(|e| e.get("run_id").and_then(Value::as_str) == Some("bip-trig-abc")),
            "A14: decision missing from main's approvals_log! main={in_main:?} hidden={in_hidden:?}"
        );
        assert!(
            in_hidden.is_empty(),
            "A14: decision leaked into hidden trig_s approvals_log! {in_hidden:?}"
        );
    }
}
