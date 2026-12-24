//! What an agent asks while nobody is there (Alex 12/11: « une routine de nuit qui range les e-mails à 3 h ne déplace
//! jamais rien : personne ne valide à 3 h, la carte expire, le travail est perdu »).
//!
//! A turn nobody follows (any background turn: a routine, a watcher's or a trigger's wake-up, a background task, a
//! resumed turn after a card — `RunHub::mark_unattended`, with no app following the run, not a room's, not a
//! relative's) no longer waits inside Hermes for an answer that can only come hours later:
//!
//! - **A Hermes approval** (a command, a write in a service…) that neither the person's level nor a « Toujours »
//!   approves becomes a card of the bridge's own (`bip-held-<id>`): the same plain sentence, kept on disk, in the
//!   Boîte and in that turn's conversation (card_place.rs), pushed once. The run is told in a hidden note that it waits
//!   for the person (`HELD_NOTE`), Hermes is answered « deny » at once: the turn ends with its report in seconds.
//!   The same command asked again while its card waits joins that card; similar ones fold into one (card_place.rs
//!   `fold_key`: same agent and kind).
//!   « The same command » means the same call too (audit 1.5, 17/11): the MCP gate's `command` names only the tool
//!   (« MCP tool 'delete_page' on UNTRUSTED server 'notion'… »), so each card keeps `args_sha`, the hash of what it
//!   shows (`args_sha`: the sentence and the detail, where the call's arguments are), and a card joins or a grant
//!   answers only the same hash.
//! - **« Oui » later**: a one-use grant for exactly that command (`GRANT_SECONDS`), then the agent goes on in that
//!   conversation (card_place.rs `settle`, the note says to do exactly that again); the identical approval in that turn
//!   is answered « once » by the bridge (`take_grant`, runs.rs). A routine's turn: its report lands in the Boîte as the
//!   routine's (routines.rs `deliver_resumed`). « Non »: told, nothing done.
//! - **A question** (`clarify`) is answered at once with `QUESTION_NOTE` (nobody can answer now; a card for an OK,
//!   else the report says what is needed) instead of waiting an hour.
//! - **How long**: a card waits until answered, at most `KEEP_SECONDS`, or until its routine's next run (which asks
//!   again if it is still needed).
//!
//! A card payment is the exception (watcher-urgent-pay, 13/11): it never becomes a held card (the run would end and
//! the cart be lost); it waits for the person `card_pay::URGENT_WINDOW`, pushed urgent (card_pay.rs `urgent`).
//!
//! A family member's routine (`by`) keeps today's way (its cards are hers, family_thread.rs).
//!
//!     <data>/held-approvals.json (0600)   {held: [...], grants: [...]}
//!
//! In the private native lab, deferred.rs owns the decision. An owner
//! using Hermes or a family/shared agent keeps this book. Ids never cross.
//! No Python counterpart.

pub(crate) mod deferred;
mod scope;
use scope::{BookScope, Route};
use crate::threads::lab;

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::{py, Dict};

pub const RUN_PREFIX: &str = "bip-held-";
const FILE: &str = "held-approvals.json";
/// A held card waits at most this long (or until its routine runs again).
pub const KEEP_SECONDS: f64 = 24.0 * 3600.0;
/// An approved one may be done this long after the « Oui ».
pub const GRANT_SECONDS: f64 = 2.0 * 3600.0;
/// Answered cards are kept this long (the resumed turn reads its command).
const ANSWERED_SECONDS: f64 = 2.0 * 86400.0;
/// The decision kept for what read as a card payment and was not the bridge's question (`held`, refused at once).
pub const LOOKALIKE_REFUSED: &str = "Refused by the bridge: it looked like a card payment, but was not the bridge's own";

/// What the run reads before Hermes' « denied » (steered in: a hidden note, not in the timeline).
pub const HELD_NOTE: &str = "<!--bip:held\nNot from the person: they are not here now (this turn runs on its own). \
What you just asked waits for them as a card in their app; it was not refused. When they say yes, you will be told and \
do it then. Don't try another way meanwhile. Finish what does not need it, then end with your report, saying in one \
sentence what waits for their OK.\n-->";

/// Hermes' question answered at once in a turn nobody follows.
pub const QUESTION_NOTE: &str = "Nobody can answer now: your person is not here (this turn runs on its own). Don't ask \
questions in this turn. For an action that needs their OK, use your tool that makes a card for it (it waits for them \
and is done when they say yes). Otherwise decide what is reasonable, or end with your report saying what you need from \
them.";

/// One approval kept for the person.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Held {
    pub id: String,
    pub agent: String,
    /// approval_level.rs `classify_hermes`.
    pub kind: String,
    /// The Hermes run that asked, and its conversation.
    pub run: String,
    #[serde(default)]
    pub session: Option<String>,
    pub command: String,
    /// `args_sha` of what the card shows: the call the person reads, its arguments included.
    #[serde(default)]
    pub args_sha: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub pattern_key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub detail: String,
    /// The routine whose run asked (its next run ends the wait).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<String>,
    pub at: f64,
    pub until: f64,
    /// The person's answer (`once` / `deny`) and when: no more waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<(String, f64)>,
}

/// An approved command its agent may run once.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub agent: String,
    pub command: String,
    /// The card's `args_sha`: the « Oui » covers that call only.
    #[serde(default)]
    pub args_sha: String,
    pub card: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
    pub until: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Book {
    #[serde(default)]
    held: Vec<Held>,
    #[serde(default)]
    grants: Vec<Grant>,
}

static LOCK: Mutex<()> = Mutex::new(());

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(FILE)
}

/// The cards a deleted conversation (or agent) had waiting go with it (erase.rs).
pub(crate) fn erase(config: &Config, gone: &crate::erase::Gone) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = path(config);
    if !file.exists() {
        return Ok(());
    }
    let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600)
        .open(file.with_extension("lock"))?;
    lock.lock()?;
    crate::erase::book(&file, gone, &["held", "grants"], &[])
}

fn load(config: &Config) -> anyhow::Result<Book> {
    let book: Book = match std::fs::read(path(config)) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Book::default()),
        Err(e) => return Err(e.into()),
    };
    let mut ids = std::collections::HashSet::new();
    anyhow::ensure!(book.held.iter().all(|h| ids.insert(&h.id)), "duplicate card");
    let mut grants = std::collections::HashSet::new();
    anyhow::ensure!(book.grants.iter().all(|g| grants.insert(&g.card)), "duplicate grant");
    Ok(book)
}

// A failed read is not an empty book. A failed rename never hands out Once.
// Lock a stable inode across replacement, including between bridge processes.
fn change<T: Default>(config: &Config, agent: &str, scope: &BookScope, f: impl FnOnce(&mut Book) -> T) -> T {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let saved = (|| -> anyhow::Result<T> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let file = path(config);
        let parent = file.parent().expect("book directory");
        std::fs::create_dir_all(parent)?;
        let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600)
            .open(file.with_extension("lock"))?;
        lock.lock()?;
        anyhow::ensure!(scope::book(config, agent).as_ref() == Some(scope), "scope changed");
        let mut book = load(config)?;
        let before = book.clone();
        let out = f(&mut book);
        if book == before {
            return Ok(out);
        }
        let now = py::time_time();
        book.held.retain(|h| match &h.answered {
            Some((_, at)) => now - at < ANSWERED_SECONDS,
            None => now < h.until,
        });
        book.grants.retain(|g| now < g.until);
        let temporary = file.with_extension("tmp");
        let mut writer = std::fs::OpenOptions::new()
            .write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
        writer.write_all(&serde_json::to_vec(&book)?)?;
        writer.sync_all()?;
        anyhow::ensure!(scope::book(config, agent).as_ref() == Some(scope), "scope changed");
        let _phase = scope.guard(config)?;
        std::fs::rename(&temporary, &file)?;
        std::fs::File::open(parent)?.sync_all()?;
        Ok(out)
    })();
    saved.unwrap_or_else(|err| {
        tracing::warn!(target: "bipbridge::held_approvals", error = %err, "held approvals not kept");
        T::default()
    })
}

// Capture the original account and writer before a queue or routine lookup.
// A missing stamp stays a refusal, even if the account recovers in between.
pub(crate) fn origin(config: &Config, agent: &AgentConfig) -> Option<String> {
    if config.agent(Some(&agent.name)) != Some(agent) {
        return None;
    }
    Some(scope::route(config, &agent.name).ok()?.stamp())
}

pub(crate) fn book_available(state: &AppState, agent: &AgentConfig) -> bool {
    matches!(scope::current(state, agent), Ok(Route::Book(_)))
}

pub(crate) fn durable(run: &str) -> bool {
    run.strip_prefix(RUN_PREFIX).is_some_and(|id| id.starts_with("h13_"))
}

fn text(data: &Map<String, Value>, key: &str) -> String {
    data.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The hash of the call approval `data` asks for: what the call does, never words shown that may change for the same
/// call (review 07/12, B1: the service's title, learnt after the first card and lost at a restart, changed the
/// sentence, so the « Oui » on a routine's card no longer covered the same call asked again). Its command (Hermes 0.23
/// puts the MCP gate's arguments in it), its `description` (Hermes' own words; a bridge card's own sentence) and its
/// detail (`bip_detail`: for the MCP gate the server, the tool and the arguments the run's `tool.started` gave,
/// approval_text.rs); the sentence (`bip_summary`) only when there is neither description nor detail. The same tool
/// with other arguments: another hash, another card.
///
/// For the MCP gate, the arguments hashed are those Hermes previews in `tool.started` (one argument, cut): two calls
/// that differ only by another argument share a grant, used once (it is what the card showed). The bridge's own
/// cards (`calendar_delete`, Google Calendar's `calendar_add` / `calendar_update`) name
/// the whole call in their command (the event and what is sent): only it is hashed, never the agent's own words in the detail, so a retry in other words finds its grant
/// (review R5, 18/11).
pub fn args_sha(data: &Map<String, Value>) -> String {
    use sha2::{Digest, Sha256};
    let command = text(data, "command");
    let own = ["calendar_delete", "calendar_add", "calendar_update"]
        .iter()
        .any(|tool| command.starts_with(&format!("{tool} ")));
    let shown = if own {
        command
    } else {
        let (description, detail) = (text(data, "description"), text(data, "bip_detail"));
        let said = if description.is_empty() && detail.is_empty() { text(data, "bip_summary") } else { description };
        [command, said, detail].join("\u{0}")
    };
    hex::encode(Sha256::digest(shown.as_bytes()))
}

/// Approval `data` (the hub's pending item: command, bip_summary…) of `agent`'s run `run` kept as a card, until
/// `until`. The same call (command and `args_sha`) already waiting: that card, renewed (`true`: joined).
pub fn hold(
    config: &Config,
    agent: &str,
    run: &str,
    session: Option<&str>,
    data: &Map<String, Value>,
    routine: Option<&str>,
    until: f64,
) -> (Held, bool) {
    let Some(scope) = scope::book(config, agent) else { return (Held::default(), false) };
    let now = py::time_time();
    let fresh = presentation(agent, run, session, data, routine, until.max(now + 60.0), now);
    keep(config, &scope, fresh)
}

fn keep(config: &Config, scope: &BookScope, mut fresh: Held) -> (Held, bool) {
    scope.stamp(config, &mut fresh);
    if !scope.accepts(config, &fresh) {
        return (Held::default(), false);
    }
    let agent = fresh.agent.clone();
    let now = py::time_time();
    let (held, joined) = change(config, &agent, scope, |b| {
        if b.held.iter().any(|h| h.id == fresh.id) {
            return (Held::default(), false);
        }
        match b.held.iter_mut().find(|h| {
            h.answered.is_none() && now < h.until && h.agent == fresh.agent && h.command == fresh.command
                && h.args_sha == fresh.args_sha && scope.accepts(config, h)
        }) {
            Some(waiting) => {
                // the same thing asked again (a later run): one card, where it was asked last
                waiting.run = fresh.run.clone();
                waiting.session = fresh.session.clone();
                waiting.routine = fresh.routine.clone();
                waiting.until = fresh.until;
                (waiting.clone(), true)
            }
            None => {
                b.held.push(fresh.clone());
                (fresh, false)
            }
        }
    });
    if held.id.is_empty() {
        return (held, false);
    }
    tracing::info!(target: "bipbridge::held_approvals", agent = %agent, card = %held.id, kind = %held.kind, joined, "approval held for the person");
    (held, joined)
}

fn presentation(
    agent: &str,
    run: &str,
    session: Option<&str>,
    data: &Dict,
    routine: Option<&str>,
    until: f64,
    now: f64,
) -> Held {
    let summary =
        Some(text(data, "bip_summary")).filter(|s| !s.is_empty()).unwrap_or_else(|| text(data, "description"));
    Held {
        id: py::token_hex(6),
        agent: agent.to_string(),
        // the bridge's own cards say their kind (`bip_kind`: person_ok.rs, terms_consent.rs; review R3, 18/11)
        kind: data
            .get("bip_kind")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| crate::approval_level::classify_hermes(data).to_string()),
        run: run.to_string(),
        session: session.map(str::to_string),
        command: text(data, "command"),
        args_sha: args_sha(data),
        description: text(data, "description"),
        pattern_key: text(data, "pattern_key"),
        summary,
        detail: text(data, "bip_detail"),
        routine: routine.map(str::to_string),
        at: now,
        until,
        answered: None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn defer(
    state: &AppState,
    agent: &AgentConfig,
    run: &str,
    session: Option<String>,
    data: Dict,
    routine: Option<String>,
    until: f64,
    tool: Option<&str>,
    original: Option<String>,
) -> Option<(Held, bool)> {
    let route = scope::current(state, agent).ok()?;
    if original? != route.stamp() {
        return None;
    }
    let now = py::time_time();
    let mut card = presentation(&agent.name, run, session.as_deref(), &data, routine.as_deref(), until, now);
    if !scope::owner(&state.config(), &card)
        || card.routine.as_ref().is_some_and(|id| {
            crate::routines::get(&state.config(), id).is_none_or(|r| Some(&r.last_session) != card.session.as_ref())
        })
    {
        return None;
    }
    match route {
        Route::Native(principal) => deferred::hold(state, agent, card, &data, tool, principal).await.ok().map(|h| (h, false)),
        Route::Book(scope) => {
            card.until = until.max(now + 60.0);
            let config = state.config.clone();
            tokio::task::spawn_blocking(move || keep(&config.get(), &scope, card))
                .await.ok().filter(|(h, _)| !h.id.is_empty())
        }
    }
}

/// The person's answer to card `id` (`allow`: a one-use grant for its command). None: no such card waiting.
pub fn answer(config: &Config, agent: &str, id: &str, allow: bool) -> Option<Held> {
    let scope = scope::book(config, agent)?;
    change(config, agent, &scope, |b| {
        let now = py::time_time();
        if b.grants.iter().any(|g| g.card == id) {
            return None;
        }
        let held = b.held.iter_mut().find(|h| {
            h.agent == agent && h.id == id && h.answered.is_none() && h.at <= now && now < h.until && scope.accepts(config, h)
        })?;
        held.answered = Some((if allow { "once" } else { "deny" }.to_string(), now));
        let held = held.clone();
        if allow {
            b.grants.push(Grant {
                agent: agent.to_string(),
                command: held.command.clone(),
                args_sha: held.args_sha.clone(),
                card: held.id.clone(),
                proof: Some(scope.proof(config, &held)),
                until: now + GRANT_SECONDS,
            });
        }
        tracing::info!(target: "bipbridge::held_approvals", agent, card = id, allow, "held approval answered");
        Some(held)
    })
}

/// A grant for exactly `command` of `agent` with those arguments (`args_sha` of the approval asked now), taken (used
/// once). None: nothing approved for that call.
pub fn take_grant(config: &Config, agent: &str, command: &str, args_sha: &str) -> Option<Grant> {
    if command.is_empty() || args_sha.is_empty() || !path(config).exists() {
        return None;
    }
    let scope = scope::book(config, agent)?;
    change(config, agent, &scope, |b| {
        let now = py::time_time();
        let at = b.grants.iter().position(|g| {
            g.agent == agent && g.command == command && g.args_sha == args_sha && now < g.until
                && authorized(config, &scope, &b.held, g, now)
        })?;
        Some(b.grants.remove(at))
    })
}

fn authorized(config: &Config, scope: &BookScope, held: &[Held], grant: &Grant, now: f64) -> bool {
    let Some(card) = held.iter().find(|h| h.id == grant.card) else {
        // Pre-pilot books could keep a standalone grant. Never honor one
        // inside the pilot, nor for a new signed card or a native id.
        return !lab::enabled() && grant.proof.is_none() && !grant.card.starts_with("h13_") && !grant.card.starts_with("j13_");
    };
    let verified = match &grant.proof {
        Some(tag) => *tag == scope.proof(config, card),
        None => !card.id.starts_with("j13_"),
    };
    verified && card.agent == grant.agent && card.command == grant.command && card.args_sha == grant.args_sha
        && scope.accepts(config, card)
        && card.answered.as_ref().is_some_and(|(choice, at)| {
            choice == "once" && card.at <= *at && *at < card.until && *at <= now && now < *at + GRANT_SECONDS
        })
}

/// A grant of `agent` for a command starting with `prefix` but other than `command` (drives_write.rs: the same new
/// version asked again for another revision of its file, changed since the person's « Oui »), taken so that it is never
/// used. True when there was one.
pub fn take_stale_grant(config: &Config, agent: &str, prefix: &str, command: &str) -> bool {
    if prefix.is_empty() || !path(config).exists() {
        return false;
    }
    let Some(scope) = scope::book(config, agent) else { return false };
    change(config, agent, &scope, |b| {
        let now = py::time_time();
        let before = b.grants.len();
        b.grants.retain(|g| {
            !(g.agent == agent && g.command.starts_with(prefix) && g.command != command && now < g.until
                && authorized(config, &scope, &b.held, g, now))
        });
        b.grants.len() != before
    })
}

/// A held card by its id (answered or not).
pub fn get(config: &Config, id: &str) -> Option<Held> {
    if id.starts_with("h13_") {
        if !lab::enabled() {
            return None;
        }
        return deferred::read(config, None, Some(id)).ok()?.pop();
    }
    let h = load(config).ok()?.held.into_iter().find(|h| h.id == id)?;
    scope::book(config, &h.agent)?.accepts(config, &h).then_some(h)
}

// A surviving place is only a wake-up hint. Never reconstruct a positive
// decision from it after a refusal, a change of owner or consumption.
pub(crate) fn book_resume(config: &Config, agent: &str, id: &str, allow: bool) -> bool {
    let Some(scope) = scope::book(config, agent) else { return false };
    let Ok(b) = load(config) else { return false };
    let Some(h) = b.held.iter().find(|h| h.id == id && h.agent == agent && scope.accepts(config, h)) else {
        return false;
    };
    let Some(place) = crate::card_place::of(config, &format!("{RUN_PREFIX}{id}")) else { return false };
    if place.agent != agent || place.run.as_deref() != Some(h.run.as_str()) || place.session != h.session {
        return false;
    }
    if !allow {
        return h.answered.as_ref().is_some_and(|(choice, _)| choice == "deny");
    }
    let now = py::time_time();
    b.grants.iter().any(|g| g.card == id && now < g.until && authorized(config, &scope, &b.held, g, now))
}

/// The cards waiting, oldest first, in Hermes' approvals' shape.
pub fn pending_items(config: &Config, agent: Option<&str>) -> Vec<Dict> {
    let now = py::time_time();
    let mut cards = if lab::enabled() { deferred::read(config, agent, None).unwrap_or_default() } else { Vec::new() };
    let mut scopes = std::collections::HashMap::new();
    cards.extend(load(config).unwrap_or_default().held.into_iter().filter(|h| {
        h.answered.is_none() && now < h.until && agent.is_none_or(|a| a == h.agent)
            && scopes.entry(h.agent.clone()).or_insert_with(|| scope::book(config, &h.agent))
                .as_ref().is_some_and(|s| s.accepts(config, h))
    }));
    cards.sort_by(|a, b| a.at.total_cmp(&b.at));
    cards.iter().map(item_of).collect()
}

pub fn item_of(h: &Held) -> Dict {
    let item = json!({
        "agent": h.agent,
        "run_id": format!("{RUN_PREFIX}{}", h.id),
        "request_id": h.id,
        "command": h.command,
        "description": if h.description.is_empty() { &h.summary } else { &h.description },
        "choices": ["once", "deny"],
        "created_at": h.at,
        "session_id": null,
        "pattern_key": h.pattern_key,
        "bip_summary": h.summary,
        "bip_detail": h.detail,
        "bip_held": {"kind": h.kind, "until": h.until},
    });
    item.as_object().cloned().unwrap_or_default()
}

/// The line the resumed turn reads for card `card` (None: not a held card).
pub fn resume_words(config: &Config, card: &str, summary: &str, allowed: bool) -> Option<String> {
    let id = card.strip_prefix(RUN_PREFIX)?;
    let held = get(config, id)?;
    let what = if summary.is_empty() { held.summary.clone() } else { summary.to_string() };
    Some(if allowed {
        format!(
            "« {what} » — not done yet: do it yourself now, exactly as you asked it (it goes through without asking \
             this once): {}",
            crate::tools_knowledge::head(&held.command, 600)
        )
    } else {
        format!("« {what} »")
    })
}

// -- the hub's requests ---------------------------------------------------------------------------------------------

/// What the hub hands over from a turn nobody follows (runs.rs).
#[derive(Debug, Clone)]
pub enum Unattended {
    /// An approval Hermes waits for (`item`: the hub's pending item).
    Approval { agent: AgentConfig, run_id: String, session: Option<String>, item: Dict, origin: Option<String> },
    /// A question Hermes waits for.
    Question { agent: AgentConfig, run_id: String, request_id: Option<String> },
}

/// The hub's channel set up, and its reader started (app.rs).
pub fn start(state: &AppState) {
    let (tx, rx) = mpsc::unbounded_channel();
    if state.hub.unattended.set(tx).is_ok() {
        let state = state.clone();
        tokio::spawn(run_forever(state, rx));
    }
}

async fn run_forever(state: AppState, mut rx: mpsc::UnboundedReceiver<Unattended>) {
    while let Some(request) = rx.recv().await {
        let state = state.clone();
        tokio::spawn(async move {
            match request {
                Unattended::Approval { agent, run_id, session, item, origin } => {
                    held(&state, &agent, &run_id, session, item, origin).await
                }
                Unattended::Question { agent, run_id, request_id } => {
                    let answered = state.hermes.answer_prompt(&agent, &run_id, "clarify", QUESTION_NOTE, request_id.as_deref()).await;
                    tracing::info!(target: "bipbridge::held_approvals", agent = %agent.name, run_id = %run_id,
                        status = ?answered.as_ref().map(|r| r.0).ok(), "question in a turn nobody follows: answered at once");
                    state.hub.forget_approval(&agent.name, &run_id, request_id.as_deref());
                }
            }
        });
    }
}

/// The routine whose run conversation is `session` (None: not a routine's).
async fn routine_of(state: &AppState, agent: &AgentConfig, session: Option<&str>) -> Option<crate::routines::Routine> {
    crate::routines::of_session(state, agent, session?).await
}

async fn held(state: &AppState, agent: &AgentConfig, run_id: &str, session: Option<String>, item: Dict, origin: Option<String>) {
    let config = state.config();
    let request_id = item.get("request_id").and_then(Value::as_str).map(str::to_string);
    let command = item.get("command").and_then(Value::as_str).unwrap_or("");
    if crate::card_pay::payment_id(command).is_some() && crate::card_pay::payment_of(&item).is_none() {
        // what reads as a card payment but is not the bridge's question (approval_level.rs `card_payment`: a terminal
        // command, another server's question, another key): never a card. The apps read a payment in a card's command,
        // so a held card would be drawn as the payment waiting, its « Oui, payer » sending the code to that payment
        // (review of fix-card-pay-elicitation, 28/11, N1). Hermes told « deny », as a held card would have it.
        let answered = state.hermes.answer_prompt(agent, run_id, "approval", "deny", request_id.as_deref()).await;
        tracing::warn!(target: "bipbridge::held_approvals", agent = %agent.name, run_id,
            status = ?answered.as_ref().map(|r| r.0).ok(), "reads as a card payment, not the bridge's: denied, no card");
        // its line among the decisions, in the conversation where it was asked (review of bridge-money-sec-1-2, 29/11,
        // m5: refused without a word, a real payment the bridge failed to know would be lost unseen, a lookalike
        // unnoticed): only the bridge's words, none of the request's (its command, a payment's id, what it copied)
        let fields = json!({"session_id": session, "run_id": run_id, "request_id": request_id, "choice": "deny",
                            "via": "bridge", "description": LOOKALIKE_REFUSED});
        if let Some(Err(err)) = fields.as_object().map(|f| crate::approvals_log::record(&config, &agent.name, f)) {
            tracing::warn!(target: "bipbridge::held_approvals", agent = %agent.name, error = %err, "refusal not kept");
        }
        state.hub.forget_approval(&agent.name, run_id, request_id.as_deref());
        return;
    }
    let routine = routine_of(state, agent, session.as_deref()).await;
    if routine.as_ref().is_some_and(|r| r.by.is_some()) {
        // a family member's routine: hers, today's way (pushed, Hermes waits)
        let summary = item.get("bip_summary").or_else(|| item.get("command")).and_then(Value::as_str).map(str::to_string);
        let choices: Vec<Value> = item.get("choices").and_then(Value::as_array).cloned().unwrap_or_default();
        state
            .push
            .notify_approval_values(&agent.name, run_id, request_id.as_deref(), Some(&choices), summary.as_deref(), session.as_deref(), None)
            .await;
        return;
    }
    if crate::card_pay::payment_of(&item).is_some() {
        // a card payment (a watcher found the ticket): never a held card, which would end the run and lose the cart;
        // it waits for the person a few minutes, pushed urgent (card_pay.rs `urgent`)
        crate::card_pay::urgent(state, agent, run_id, session, &item).await;
        return;
    }
    let now = py::time_time();
    let until = routine
        .as_ref()
        .and_then(|r| r.next_run)
        .filter(|next| *next > now)
        .map_or(now + KEEP_SECONDS, |next| next.min(now + KEEP_SECONDS));
    let Some((card, joined)) = defer(state, agent, run_id, session, item, routine.map(|r| r.id), until, None, origin).await
    else {
        let _ = state.hermes.answer_prompt(agent, run_id, "approval", "deny", request_id.as_deref()).await;
        state.hub.forget_approval(&agent.name, run_id, request_id.as_deref());
        return;
    };
    // placed in the turn's conversation first (an answer from then on resumes the agent there)
    let card_run = format!("{RUN_PREFIX}{}", card.id);
    crate::card_place::place_for(state, agent, &card_run, Some(run_id)).await;
    // the turn told, then Hermes answered: it ends now, the card waits
    if let Err(err) = state.hermes.steer_run(agent, run_id, HELD_NOTE).await {
        tracing::info!(target: "bipbridge::held_approvals", agent = %agent.name, error = %err, "held note not steered");
    }
    let answered = state.hermes.answer_prompt(agent, run_id, "approval", "deny", request_id.as_deref()).await;
    tracing::info!(target: "bipbridge::held_approvals", agent = %agent.name, run_id, card = %card.id,
        status = ?answered.as_ref().map(|r| r.0).ok(), "Hermes told: the card waits for the person");
    state.hub.forget_approval(&agent.name, run_id, request_id.as_deref());
    if !joined {
        state.push.notify_bridge_card(&agent.name, &card.summary, "mail_request", &card_run).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_in(dir: &tempfile::TempDir, name: &str) -> Config {
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert(name.into(), AgentConfig { name: name.into(), ..Default::default() });
        crate::store::Store::open(&config.outbox.db_path).unwrap();
        // Keep this a book fixture even under a forced native runtime.
        std::fs::write(dir.path().join("family-agent.json"), json!({"agent":name}).to_string()).unwrap();
        let routine = json!({"id":"r1","agent":name,"name":"test","prompt":"test","schedule":{"kind":"interval","minutes":60}});
        std::fs::write(dir.path().join("routines.json"), json!({"routines":[routine]}).to_string()).unwrap();
        config
    }

    fn data(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn routine_service_cards_join_retries_but_separate_destinations_when_arguments_are_present() {
        // Model the two wire formats independently of the runtime. Critical
        // service sends are never folded together after the book joins them.
        for with_args in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let config = config_in(&dir, "vie");
            let mut gate = crate::approval_level::hermes_gate("send_message", "messages");
            let head = text(&gate, "command");
            let until = py::time_time() + 3600.0;
            for recipient in ["A", "A", "B"] {
                if with_args {
                    let args = json!({"to": recipient, "message": "Meeting at 10"});
                    gate.insert("command".into(), json!(format!("{head}\n\nArguments:\n{args}")));
                }
                let shown = crate::approval_text::describe_titled(
                    "Vie", "fr", &gate, None, crate::approval_text::Place::Own,
                    None,
                ).unwrap();
                gate.insert("bip_detail".into(), json!(shown.detail));
                let (card, _) = hold(&config, "vie", "run_1", Some("s_rout"), &gate, Some("r1"), until);
                assert_eq!(card.kind, "service_send");
            }
            let visible = crate::card_place::fold(&config, pending_items(&config, Some("vie")));
            assert_eq!(visible.len(), if with_args { 2 } else { 1 });
        }
    }

    #[test]
    fn a_held_approval_waits_joins_the_same_and_is_granted_once() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir, "vie");
        let mut ask = crate::approval_level::hermes_gate("move_page", "notion");
        ask.insert("bip_summary".into(), json!("Vie veut ranger"));
        let now = py::time_time();
        let (card, joined) = hold(&config, "vie", "run_1", Some("s_rout"), &ask, Some("r1"), now + 3600.0);
        assert!(!joined && card.summary == "Vie veut ranger" && card.kind == "service_send");
        // the next night's same request: the same card, where it was asked last
        let (again, joined) = hold(&config, "vie", "run_2", Some("s_rout2"), &ask, Some("r1"), now + 7200.0);
        assert!(joined && again.id == card.id && again.run == "run_2");
        let items = pending_items(&config, Some("vie"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["run_id"], format!("{RUN_PREFIX}{}", card.id));
        assert_eq!(items[0]["choices"], json!(["once", "deny"]));
        assert!(pending_items(&config, Some("coach")).is_empty());
        // nothing granted before the « Oui »
        let sha = args_sha(&ask);
        assert_eq!(card.args_sha, sha);
        assert!(take_grant(&config, "vie", &card.command, &sha).is_none());
        assert!(answer(&config, "coach", &card.id, true).is_none(), "another agent's card");
        let done = answer(&config, "vie", &card.id, true).unwrap();
        assert_eq!(done.answered.as_ref().map(|a| a.0.as_str()), Some("once"));
        assert!(pending_items(&config, None).is_empty());
        assert!(answer(&config, "vie", &card.id, true).is_none(), "answered once");
        // the exact command, once, for that agent only
        assert!(take_grant(&config, "coach", &card.command, &sha).is_none());
        assert!(take_grant(&config, "vie", "MCP tool 'delete_page' on UNTRUSTED server 'notion'", &sha).is_none());
        assert!(take_grant(&config, "vie", &card.command, "").is_none());
        assert!(take_grant(&config, "vie", &card.command, &sha).is_some());
        assert!(take_grant(&config, "vie", &card.command, &sha).is_none(), "used once");
        let words = resume_words(&config, &format!("{RUN_PREFIX}{}", card.id), "", true).unwrap();
        assert!(words.contains("Vie veut ranger") && words.contains("move_page"), "{words}");
        assert!(resume_words(&config, "bip-mail-x", "", true).is_none());
    }

    #[test]
    fn a_refused_or_expired_card_grants_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir, "vie");
        let ask = data(json!({"command": "rm -rf /tmp/x", "pattern_key": "recursive delete"}));
        let now = py::time_time();
        let (card, _) = hold(&config, "vie", "run_1", None, &ask, None, now + 3600.0);
        answer(&config, "vie", &card.id, false).unwrap();
        assert!(take_grant(&config, "vie", "rm -rf /tmp/x", &args_sha(&ask)).is_none());
        // past its time (its routine ran again): gone, not answerable
        let (late, _) = hold(&config, "vie", "run_2", None, &data(json!({"command": "ls"})), None, now + 3600.0);
        change(&config, "vie", &scope::book(&config, "vie").unwrap(), |b| b.held.iter_mut().for_each(|h| h.until = now - 1.0));
        assert!(pending_items(&config, None).is_empty());
        assert!(answer(&config, "vie", &late.id, true).is_none());
    }

    /// Audit 1.5 (17/11): the MCP gate's command has no arguments; a second call with other arguments gets its own
    /// card, and the « Oui » given for page A never serves page B (nor the same tool on other arguments in the detail).
    #[test]
    fn a_grant_is_bound_to_the_arguments_shown() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir, "vie");
        let gate = "MCP tool 'delete_page' on UNTRUSTED server 'notion' wants to run.";
        let a = data(json!({"command": gate, "bip_summary": "Vie veut supprimer la page « Courses »",
                            "bip_detail": "notion · delete_page\n{\"page\": \"Courses\"}"}));
        let b = data(json!({"command": gate, "bip_summary": "Vie veut supprimer la page « Budget 2026 »",
                            "bip_detail": "notion · delete_page\n{\"page\": \"Budget 2026\"}"}));
        // the sentence cut alike, the arguments different in the detail
        let mut c = a.clone();
        c.insert("bip_detail".into(), json!("notion · delete_page\n{\"page\": \"Courses\", \"all\": true}"));
        let now = py::time_time();
        let (card, _) = hold(&config, "vie", "run_1", None, &a, None, now + 3600.0);
        let (other, joined) = hold(&config, "vie", "run_2", None, &b, None, now + 3600.0);
        assert!(!joined && other.id != card.id && other.summary.contains("Budget 2026"), "{other:?}");
        assert_eq!(pending_items(&config, Some("vie")).len(), 2);
        answer(&config, "vie", &card.id, true).unwrap();
        // the person read « Courses »: neither « Budget 2026 » nor another call on « Courses » finds a grant
        assert!(take_grant(&config, "vie", gate, &args_sha(&b)).is_none());
        assert!(take_grant(&config, "vie", gate, &args_sha(&c)).is_none());
        // the call she read, once
        assert!(take_grant(&config, "vie", gate, &args_sha(&a)).is_some());
        assert!(take_grant(&config, "vie", gate, &args_sha(&a)).is_none());
    }

    /// drives_write.rs (review C4): a new version's « Oui » given overnight, the file changed since: the call made
    /// again for the new revision finds that stale grant, takes it (never used), and writes nothing.
    #[test]
    fn a_grant_for_another_revision_is_taken_never_used() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir, "vie");
        let ask = data(json!({"command": "drive_write dropbox:id:f plan.txt abc rev:r1/", "bip_summary": "Nouvelle version"}));
        let (card, _) = hold(&config, "vie", "run_1", Some("s1"), &ask, None, py::time_time() + 3600.0);
        answer(&config, "vie", &card.id, true).unwrap();
        let prefix = "drive_write dropbox:id:f plan.txt abc rev:";
        assert!(!take_stale_grant(&config, "vie", prefix, "drive_write dropbox:id:f plan.txt abc rev:r1/"), "the same revision");
        assert!(!take_stale_grant(&config, "coach", prefix, "drive_write dropbox:id:f plan.txt abc rev:r2/"), "another agent's");
        assert!(take_stale_grant(&config, "vie", prefix, "drive_write dropbox:id:f plan.txt abc rev:r2/"));
        assert!(take_grant(&config, "vie", &card.command, &card.args_sha).is_none(), "gone, never used");
    }
    /// Review 07/12 (fix-mcp-gate-card): the « Oui » on a routine's held MCP gate card must cover the same call when
    /// the resumed turn asks it again, even if the service's title (service_titles.rs) became known meanwhile (the first
    /// card after a bridge start never has it) or was lost (in memory only: a bridge restart).
    #[test]
    fn review_the_grant_of_a_held_gate_card_survives_the_title_arriving() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir, "compta");
        let mut gate = crate::approval_level::hermes_gate("ask_alex", "compta");
        gate.remove("pattern_key");
        let with = |title: Option<&str>| {
            let mut item = gate.clone();
            let d = crate::approval_text::describe_titled("Compta Kerfy", "fr", &gate, None,
                                                         crate::approval_text::Place::Own, title).unwrap();
            item.insert("bip_summary".into(), json!(d.summary));
            if let Some(detail) = d.detail {
                item.insert("bip_detail".into(), json!(detail));
            }
            item
        };
        let night = with(None);
        let now = py::time_time();
        let (card, _) = hold(&config, "compta", "run_1", Some("s1"), &night, Some("r1"), now + 3600.0);
        answer(&config, "compta", &card.id, true).unwrap();
        let morning = with(Some("Garder des questions pour la liste de la semaine"));
        assert!(take_grant(&config, "compta", &text(&morning, "command"), &args_sha(&morning)).is_some(),
                "the « Oui » must cover the same call: {} / {}", text(&night, "bip_summary"), text(&morning, "bip_summary"));
    }

}

#[cfg(test)]
#[path = "held_approvals/perimeter_tests.rs"]
mod perimeter;
