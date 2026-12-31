//! An agent's waiting messages (« En attente », Alex 2026-11-02: « File de messages visible par agent… et un moyen de
//! le pousser au milieu d'une exécution, pour rajouter du contexte ou corriger »).
//!
//! While an agent works on a turn, a message the person sends goes into that turn by default (Hermes v0.22.5's
//! `POST /v1/runs/{id}/steer`: delivered as its own user message right after the agent's current tool calls, without
//! stopping it; the apps mark it « Ajouté pendant la réponse »; before the turn did anything, it is started again
//! with them instead: turn_restart.rs). « Après » puts it here instead: the bridge keeps it,
//! per agent, on disk, and starts it as the next turn of its conversation once the turn going on there ends, one after
//! another. Every device of the person reads the same list (`GET`, the run stream's `bridge.queue` events,
//! `session_state`), and changes it the same way:
//!
//!     GET    /v1/agents/{id}/queue                    the agent's queue (below)
//!     POST   /v1/agents/{id}/queue/order              {ids: [...]}  those first, in that order; the rest after
//!     DELETE /v1/agents/{id}/queue/{item}             cancelled
//!     POST   /v1/agents/{id}/queue/{item}/now         into the turn going on (a steer), else started at once; with
//!                                                     files (Hermes' steer takes words only): `pushed`, the turn
//!                                                     told to wrap up, the message started the moment it ends
//!     POST   /v1/agents/{id}/queue/pause | resume     paused, nothing new starts (the turn going on finishes)
//!
//! Messages come in through the conversation's one sending route (threads/send.rs, `POST /v1/threads/{id}/messages`):
//! into the turn going on (a steer), or here with « Après », or when the turn takes no words (files, a turn just
//! ending).
//!
//! The queue: `{agent, version, paused, items: [{id, session_id, text, created_at, late, client_id, attachments?,
//! voice?}], running:
//! {item_id, run_id, session_id, text, started_at} | null}`; `version` grows at each change (an app keeps the highest it saw), `late`:
//! words a turn no longer took (Hermes' `pending_steer` on its end), first in line. `attachments`: the message's files
//! as the apps show them (`{kind, name, mime, size, path}`, a photo kept as a file by threads/send.rs), `voice`: sent
//! as a voice note (its words are the transcript) — a message of files alone has no `text` (6/11: its row was blank).
//!
//! What the bridge decides (the run hub tells it each run's end, runs.rs):
//! - the next item starts when nothing runs in its conversation (the hub's runs, else Hermes asked about the last run
//!   the queue knows there) and the queue isn't paused; one item at a time per agent;
//! - a turn the person stopped, or that failed, pauses the queue when items wait in its conversation (nothing goes on
//!   behind a stop, nor into a model that just failed); « Reprendre » goes on. A stop holds only what waited when it
//!   was tapped: a message sent after it (the stopped turn still ending) starts at its end;
//! - « reply ready » is pushed once, at the end of the last turn (the hub skips it while more follows), under the
//!   agent's « Me prévenir » switch as before (push.rs);
//! - words steered through the bridge that the turn did not take come back first in the queue (the apps leave them
//!   to the bridge when it has this feature: `agent_queue` in /health).
//!
//! Rooms, background tasks and Live calls run in their own conversations: no item is ever in them, so they neither
//! wait for the queue nor hold it.
//!
//! No Python counterpart. Files: `data_dir/queue/<agent>.json` (0600, folder 0700).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::{AgentConfig, SharedConfig};
use crate::hermes::{HermesClient, HermesError};
use crate::runs::RunHub;
use crate::threads::lab::{self, dispatch};
use crate::web::{self, ApiResult, FieldError, HttpError, Json, Validate};

/// The steer's mark when the person pushes a message with files (the timeline hides `[bipagents:` steers).
pub const PUSH_MARK: &str = "[bipagents:files_next]";
/// The same when such a message just waits for the turn's end (threads/send.rs).
pub const WAIT_MARK: &str = "[bipagents:files_waiting]";
/// How long a turn told to wrap up for a pushed message may still go on before the bridge stops it (a tool call
/// that runs for minutes: the steer waits for it). `BIPAGENTS_PUSH_STOP_SECONDS` in the tests.
pub const PUSH_STOP_SECONDS: f64 = 90.0;
/// The note before words a turn took but never got to, the brake having stopped it (runs.rs `loop_rescue`): they start
/// again as the person's next message, first in line (`carry`), and the conversation shows them there once
/// (threads/timeline.rs: their row « Ajouté pendant la réponse » leaves, its check would say they were dealt with).
pub const CARRIED_OPEN: &str = "<!--bip:carried";
pub const CARRIED_NOTE: &str = "<!--bip:carried\nNot a new subject: your person wrote this while you were working on \
your answer just before, which was stopped before you could do it. Do it now.\n-->";

/// Items an agent's queue holds at most.
pub const ITEMS_MAX: usize = 30;
/// One item's words at most (a message, not a document).
pub const TEXT_MAX: usize = 20_000;
/// How often the queues are looked at besides the runs' ends (a run the hub didn't follow, a start that failed).
pub const TICK_SECONDS: f64 = 10.0;
/// The event the apps get in a run's stream when the queue changes (live only, not replayed).
pub const RUN_EVENT: &str = "bridge.queue";
/// Run states during which a conversation is busy (Hermes v0.22.5: `queued`, `claimed`, `running`,
/// `waiting_for_approval`, `stopping`, `unknown` until resolved).
const BUSY_STATES: [&str; 6] = ["queued", "claimed", "running", "waiting_for_approval", "stopping", "unknown"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub id: String,
    pub session_id: String,
    pub text: String,
    pub created_at: String,
    #[serde(default)]
    pub late: bool,
    /// The app's id for the message (threads/send.rs): its timeline item carries it once Hermes has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// What goes to Hermes when it starts (notes, photos), kept off the apps' answers; else `text`.
    #[serde(default, skip_serializing)]
    pub input: Option<Value>,
    /// Its files as the apps show them (never their bytes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Value>,
    /// Sent as a voice note.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub voice: bool,
    /// The phone it was sent from (threads/send.rs), for its turn (`RunHub::set_phone`); not shown to the apps.
    #[serde(default, skip_serializing)]
    pub phone: Option<String>,
    /// The phone's decision for its turn's thinking (turn_thinking.rs); not shown to the apps.
    #[serde(default, skip_serializing)]
    pub thinking: Option<bool>,
    /// « Pousser » on a message Hermes' steer cannot carry (files: its steer takes words only): the turn going on was
    /// told to wrap up, and this one starts the moment it ends, whatever its end (a stop too) and even paused. The
    /// apps say so on its row (« Part dès la fin de l'étape en cours »).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pushed: bool,
    /// Who wrote it in a family agent's common conversation (family_thread.rs): `{household, name}`, `household` ""
    /// for the creator; kept across a restart, so its turn is still its writer's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Value>,
    /// It waits behind a turn with the Bip's 👀 on it (threads/eyes.rs), until its own turn ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub eyes: bool,
}

/// A message the sending route hands to the queue: its app id and Hermes' input.
#[derive(Debug, Clone, Default)]
pub struct Sent {
    pub client_id: Option<String>,
    pub input: Option<Value>,
    /// Its files as the apps show them (`Attachment::shown`).
    pub attachments: Vec<Value>,
    pub voice: bool,
    /// The phone it was sent from (« ios », « android »), when the app said.
    pub phone: Option<String>,
    /// The phone's decision for its turn's thinking (turn_thinking.rs), when it sent one.
    pub thinking: Option<bool>,
    /// Its writer in a family agent's common conversation (family_thread.rs).
    pub by: Option<Value>,
    /// [`Item::eyes`].
    pub eyes: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Running {
    pub item_id: String,
    pub run_id: String,
    pub session_id: String,
    pub text: String,
    pub started_at: String,
    /// The app's id for its message, when it waited with the Bip's 👀 ([`Item::eyes`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Steer {
    run_id: String,
    text: String,
    #[serde(default)]
    client_id: Option<String>,
}

impl Item {
    /// Starts even while the queue is paused.
    fn goes(&self) -> bool {
        self.pushed || self.by.is_some()
    }
}

/// A message a turn took with the Bip's 👀 on it (threads/eyes.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Taken {
    run_id: String,
    client_id: String,
}

/// One agent's queue, as kept on disk.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentQueue {
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub running: Option<Running>,
    /// The last run the queue knows of in each conversation (the one an item waits for, the one it started).
    #[serde(default)]
    runs: BTreeMap<String, String>,
    /// Words steered through the bridge into runs going on: those a run did not take come back in the queue.
    #[serde(default)]
    steers: Vec<Steer>,
    /// The messages steered into runs going on that carry the Bip's 👀: only those of a run still going on count.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    taken: Vec<Taken>,
}

#[cfg(test)]
impl AgentQueue {
    pub(crate) fn record_steer_for_test(&mut self, run_id: &str, text: &str, client_id: Option<&str>) {
        self.steers.push(Steer {
            run_id: run_id.to_string(),
            text: text.to_string(),
            client_id: client_id.map(str::to_string),
        });
    }
}

impl AgentQueue {
    /// What the apps read.
    pub fn snapshot(&self, agent: &str) -> Value {
        json!({"agent": agent, "version": self.version, "paused": self.paused, "items": self.items,
               "running": self.running})
    }

    /// The same, for one conversation only (its items; `running` when it runs there).
    pub fn snapshot_of(&self, agent: &str, session_id: &str) -> Value {
        let items: Vec<&Item> = self.items.iter().filter(|i| i.session_id == session_id).collect();
        let running = self.running.as_ref().filter(|r| r.session_id == session_id);
        json!({"agent": agent, "version": self.version, "paused": self.paused, "items": items, "running": running})
    }

    fn changed(&mut self) {
        self.version += 1;
        // nothing left to wait: no pause kept for later (a forgotten pause would hold tomorrow's « Après »)
        if self.items.is_empty() {
            self.paused = false;
        }
    }

    fn waits_in(&self, session_id: &str) -> bool {
        self.items.iter().any(|i| i.session_id == session_id)
    }

    /// The app ids of the messages waiting in this conversation with the Bip's 👀, whether it shows now or not.
    pub fn waiting_with_eyes(&self, session_id: &str) -> Vec<String> {
        self.items.iter().filter(|i| i.eyes && i.session_id == session_id).filter_map(|i| i.client_id.clone()).collect()
    }

    /// The app ids of the messages the Bip's 👀 is on now: steered into one of the turns going on here (`live`), the
    /// queue's own turn's when it waited behind another, and those that start once the turn ends (none held by a pause
    /// with nothing running). Said of what is known now: a turn over, stopped or lost with the bridge takes them away.
    pub fn with_eyes(&self, session_id: &str, live: &[String]) -> Vec<String> {
        let taken = self.taken.iter().filter(|t| live.contains(&t.run_id)).map(|t| t.client_id.clone());
        let running = self
            .running
            .iter()
            .filter(|r| r.session_id == session_id && live.contains(&r.run_id))
            .filter_map(|r| r.client_id.clone());
        let waiting = self
            .items
            .iter()
            .filter(|i| i.eyes && i.session_id == session_id && (!live.is_empty() || !self.paused || i.goes()))
            .filter_map(|i| i.client_id.clone());
        taken.chain(running).chain(waiting).collect()
    }

    /// Ids listed first, in that order; the rest after, as they were. Unknown ids are left out.
    pub fn reorder(&mut self, ids: &[String]) {
        let mut rest = std::mem::take(&mut self.items);
        let mut ordered = Vec::with_capacity(rest.len());
        for id in ids {
            if let Some(at) = rest.iter().position(|i| &i.id == id) {
                ordered.push(rest.remove(at));
            }
        }
        ordered.extend(rest);
        self.items = ordered;
    }

    /// A run of the agent ended: what changes in the queue, and whether more work follows in its conversation (no
    /// « reply ready » then). `stopped_at`: when the person tapped Stop on it (Unix seconds), if they did.
    pub fn run_ended(
        &mut self,
        run_id: &str,
        session_id: Option<&str>,
        kind: &str,
        pending_steer: Option<&str>,
        stopped_at: Option<f64>,
    ) -> (bool, bool) {
        let mut changed = false;
        if self.running.as_ref().is_some_and(|r| r.run_id == run_id) {
            self.running = None;
            changed = true;
        }
        let session = session_id
            .map(str::to_string)
            .or_else(|| self.runs.iter().find(|(_, r)| r.as_str() == run_id).map(|(s, _)| s.clone()));
        if let Some(s) = session.as_deref() {
            if self.runs.get(s).is_some_and(|r| r == run_id) {
                self.runs.remove(s);
            }
        }
        // words steered through the bridge that the turn never took: first in line.
        // B-n1: drop queued steer words ONLY on an explicit user Stop (`stopped_at.is_some()`); keep them on
        // completed turns, failed turns (401/429/credit/network), loop-brake stops, and token/euro limit stops.
        let steered: Vec<Steer> = self.steers.iter().filter(|s| s.run_id == run_id).cloned().collect();
        self.steers.retain(|s| s.run_id != run_id);
        let (taken, others): (Vec<Taken>, _) = self.taken.drain(..).partition(|t| t.run_id == run_id);
        self.taken = others;
        // a first message's line note steered beside the turn and never read is not the person's (instant_reply.rs)
        let pending_steer = if stopped_at.is_some() {
            None
        } else {
            pending_steer.map(crate::instant_reply::without_first_note)
        };
        if let (Some(s), Some(pending)) = (session.as_deref(), pending_steer.as_deref().map(str::trim).filter(|p| !p.is_empty())) {
            if let Some(first) = steered.iter().find(|t| pending.contains(t.text.trim())) {
                // shown without the bridge's note to the agent (instant_reply.rs), which still goes with the words
                let (by, shown) = crate::family_thread::written_by(&crate::instant_reply::without_note(pending));
                let input = (shown != pending).then(|| Value::String(pending.to_string()));
                let eyes = taken.iter().any(|t| Some(&t.client_id) == first.client_id.as_ref());
                let sent = Sent { client_id: first.client_id.clone(), input, eyes, by, ..Sent::default() };
                self.items.insert(0, new_item(s, &shown, true, sent));
                changed = true;
            }
        }
        let Some(s) = session else {
            if changed {
                self.changed();
            }
            return (changed, false);
        };
        // what the person's Stop holds: what waited in the conversation when they tapped it; a message sent after it
        // (photos chosen right after « stop », 06/12: « Noted, I'll get to it right after », then nothing) is their
        // next one and starts. Failed, or stopped otherwise: everything waiting there.
        // Never in the family's conversation (`by`): one's Stop, or a turn that failed, would hold everyone's messages
        // there, and no app has « Reprendre » (31/12).
        let held = |i: &Item| {
            i.session_id == s
                && i.by.is_none()
                && stopped_at.is_none_or(|at| {
                    let sent = crate::store::parse_since(&i.created_at).ok();
                    sent.is_none_or(|c| c.timestamp_micros() as f64 / 1e6 <= at)
                })
        };
        if self.items.iter().any(held)
            && matches!(kind, "run.cancelled" | "run.canceled" | "run.interrupted" | "run.failed")
            && !self.paused
            && !self.items.iter().any(|i| i.session_id == s && i.pushed)
        {
            // stopped by the person, or failed: nothing goes on behind it until « Reprendre »
            self.paused = true;
            changed = true;
        }
        if changed {
            self.changed();
        }
        let pushed = self.items.iter().any(|i| i.session_id == s && i.goes());
        (changed, (!self.paused || pushed) && self.waits_in(&s))
    }

    /// The item first in line, pushed (« Pousser »).
    fn push_first(&mut self, item_id: &str) -> bool {
        let Some(at) = self.items.iter().position(|i| i.id == item_id) else { return false };
        let mut item = self.items.remove(at);
        let changed = at != 0 || !item.pushed;
        item.pushed = true;
        self.items.insert(0, item);
        if changed {
            self.changed();
        }
        changed
    }
}

pub(crate) fn new_item(session_id: &str, text: &str, late: bool, sent: Sent) -> Item {
    Item {
        id: format!("q{}", crate::py::token_urlsafe(9).replace(['-', '_'], "x")),
        session_id: session_id.to_string(),
        text: text.to_string(),
        created_at: crate::store::iso(crate::store::utcnow()),
        late,
        client_id: sent.client_id,
        input: sent.input,
        attachments: sent.attachments,
        voice: sent.voice,
        phone: sent.phone,
        thinking: sent.thinking,
        pushed: false,
        by: sent.by,
        eyes: sent.eyes,
    }
}

/// What a message carries that Hermes' steer cannot (it takes words only), as the turn going on is told it.
pub fn files_said(attachments: &[Value]) -> String {
    let photos = attachments.iter().filter(|a| a.get("kind").and_then(Value::as_str) == Some("image")).count();
    let others = attachments.len() - photos;
    let mut parts = Vec::new();
    match photos {
        0 => {}
        1 => parts.push("a photo".to_string()),
        n => parts.push(format!("{n} photos")),
    }
    match others {
        0 => {}
        1 => parts.push("a file".to_string()),
        n => parts.push(format!("{n} files")),
    }
    if parts.is_empty() {
        "a message".to_string()
    } else {
        parts.join(" and ")
    }
}

/// The steer that tells the turn going on of a message with files it cannot take (hidden in the apps: the bridge's
/// mark). `pushed`: the person asked for it now (« Pousser »): the turn wraps up and it starts right after; else it
/// only waits for the turn's end, and the turn knows not to finish or hand off the work without it.
pub fn files_steer(attachments: &[Value], pushed: bool) -> String {
    let what = files_said(attachments);
    if pushed {
        format!(
            "{PUSH_MARK} Your person has just sent you {what}. It is on its way: you see it in their next message, the \
moment this turn ends (not in this turn). Wrap up now: start no new tool, background task or sub-agent; end this turn \
in one or two short sentences in their language: where you are, and that you look at it right after. Never ask them \
to send it: it is sent."
        )
    } else {
        format!(
            "{WAIT_MARK} Your person has just sent you {what} while you work. It is on its way: you see it in their next \
message, right after this turn ends (not in this turn). If your work depends on it, keep this turn short and don't \
start a background task or sub-agent without it. Never ask them to send it: it is sent."
        )
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every agent's queue, the runs they start, and the devices told of each change.
pub struct Queues {
    config: SharedConfig,
    hermes: HermesClient,
    hub: Arc<RunHub>,
    state: Mutex<HashMap<String, AgentQueue>>,
    /// One start per agent at a time. Never hold the map lock while preparing a session.
    advancing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    me: Weak<Queues>,
    lab_state: std::sync::OnceLock<Weak<crate::app::Services>>,
}

impl Queues {
    pub fn new(config: SharedConfig, hermes: HermesClient, hub: Arc<RunHub>) -> Arc<Queues> {
        Arc::new_cyclic(|me| Queues {
            config,
            hermes,
            hub,
            state: Mutex::new(HashMap::new()),
            advancing: Mutex::new(HashMap::new()),
            me: me.clone(),
            lab_state: Default::default(),
        })
    }

    fn folder(&self) -> PathBuf {
        PathBuf::from(self.config.get().data_dir()).join("queue")
    }

    fn path_of(&self, agent: &str) -> PathBuf {
        self.folder().join(format!("{agent}.json"))
    }

    fn read(&self, agent: &str) -> AgentQueue {
        std::fs::read_to_string(self.path_of(agent))
            .ok()
            .and_then(|text| serde_json::from_str::<AgentQueue>(&text).ok())
            .unwrap_or_default()
    }

    fn write(&self, agent: &str, queue: &AgentQueue) {
        use std::os::unix::fs::DirBuilderExt;
        let folder = self.folder();
        if !folder.is_dir() {
            if let Some(parent) = folder.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::DirBuilder::new().mode(0o700).create(&folder);
        }
        let path = self.path_of(agent);
        let temporary = path.with_extension("tmp");
        let text = serde_json::to_string(queue).unwrap_or_default();
        let written = crate::py::write_with_mode(&temporary.to_string_lossy(), text.as_bytes(), 0o600)
            .and_then(|_| std::fs::rename(&temporary, &path));
        if let Err(exc) = written {
            tracing::error!(agent = %agent, error = %exc, "queue: not saved");
        }
    }

    /// The agent's queue (read from disk the first time).
    pub fn get(&self, agent: &str) -> AgentQueue {
        let mut state = lock(&self.state);
        state.entry(agent.to_string()).or_insert_with(|| self.read(agent)).clone()
    }

    /// Changes the agent's queue: kept on disk and told to every device when `change` says it changed.
    fn update<T>(&self, agent: &str, change: impl FnOnce(&mut AgentQueue) -> (bool, T)) -> (AgentQueue, T) {
        let (queue, changed, out) = self.update_quiet(agent, change);
        if changed {
            self.tell(agent, "queue", queue.snapshot(agent));
        }
        (queue, out)
    }

    /// [`Self::update`] without telling the devices (the caller does, outside any lock of the hub's).
    fn update_quiet<T>(&self, agent: &str, change: impl FnOnce(&mut AgentQueue) -> (bool, T)) -> (AgentQueue, bool, T) {
        let (queue, changed, out) = {
            let mut state = lock(&self.state);
            let queue = state.entry(agent.to_string()).or_insert_with(|| self.read(agent));
            let (changed, out) = change(queue);
            if changed {
                self.write(agent, queue);
            }
            (queue.clone(), changed, out)
        };
        (queue, changed, out)
    }

    fn tell(&self, agent: &str, kind: &str, data: Value) {
        if let Value::Object(map) = data {
            let mut map = map;
            map.insert("kind".into(), json!(kind));
            self.hub.tell_agent_live(agent, RUN_EVENT, map);
        }
    }

    /// Looks at the agent's queue soon (a task of its own: never inside the hub's locks).
    pub fn kick(&self, agent: &str) {
        let (Some(me), Ok(runtime)) = (self.me.upgrade(), tokio::runtime::Handle::try_current()) else { return };
        let agent = agent.to_string();
        runtime.spawn(async move { me.advance(&agent).await });
    }

    /// The run hub's word at each run's end (inside its locks: quick, no I/O but the queue's small file). Returns
    /// whether more of the queue follows in that conversation (the hub then pushes no « reply ready »).
    pub fn run_ended(
        &self,
        agent: &str,
        run_id: &str,
        session_id: Option<&str>,
        kind: &str,
        pending_steer: Option<&str>,
        stopped_at: Option<f64>,
    ) -> bool {
        let known = {
            let state = lock(&self.state);
            state.get(agent).cloned()
        };
        // an agent whose queue was never read: only its file can say (none, for most agents)
        if known.is_none() && !self.path_of(agent).exists() {
            return false;
        }
        let (queue, changed, (_, follows)) = self.update_quiet(agent, |q| {
            let (changed, follows) = q.run_ended(run_id, session_id, kind, pending_steer, stopped_at);
            (changed, (changed, follows))
        });
        if follows {
            tracing::info!(agent = %agent, run_id = %run_id, "queue: the next message follows");
        }
        // told and looked at in a task of its own: the hub's locks are held here
        if let (Some(me), Ok(runtime)) = (self.me.upgrade(), tokio::runtime::Handle::try_current()) {
            let agent = agent.to_string();
            runtime.spawn(async move {
                if changed {
                    me.tell(&agent, "queue", queue.snapshot(&agent));
                }
                me.advance(&agent).await;
            });
        }
        follows
    }

    /// A message to send after the turn going on (`waits_for`: the run the app follows there).
    pub fn add(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        text: &str,
        waits_for: Option<&str>,
        front: bool,
        sent: Sent,
    ) -> Result<AgentQueue, &'static str> {
        let (queue, added) = self.update(&agent.name, |q| {
            if q.items.len() >= ITEMS_MAX {
                return (false, false);
            }
            let item = new_item(session_id, text.trim(), false, sent);
            if front {
                q.items.insert(0, item);
            } else {
                q.items.push(item);
            }
            if let Some(run) = waits_for {
                if q.running.as_ref().is_none_or(|r| r.session_id != session_id) {
                    q.runs.insert(session_id.to_string(), run.to_string());
                }
            }
            q.changed();
            (true, true)
        });
        if !added {
            return Err("full");
        }
        tracing::info!(agent = %agent.name, items = queue.items.len(), front = front, "queue: message added");
        self.kick(&agent.name);
        Ok(queue)
    }

    /// The items waiting under session `from` moved to `to` (an agent made: threads/send.rs `start_made`), told, and
    /// the queue looked at.
    pub fn move_session(&self, agent: &str, from: &str, to: &str) {
        let (queue, moved) = self.update(agent, |q| {
            let mut moved = false;
            for item in q.items.iter_mut().filter(|i| i.session_id == from) {
                item.session_id = to.to_string();
                moved = true;
            }
            if moved {
                q.changed();
            }
            (moved, moved)
        });
        if moved {
            self.tell(agent, "queue", queue.snapshot(agent));
            self.kick(agent);
        }
    }

    /// Words a turn was stopped for that Hermes would not start again (runs.rs `restart`): first in line, pushed
    /// (the stopped turn's end pauses nothing, they start the moment it ends).
    pub fn add_first(&self, agent: &AgentConfig, session_id: &str, text: &str, sent: Sent) -> Result<AgentQueue, &'static str> {
        let (queue, added) = self.update(&agent.name, |q| {
            if q.items.len() >= ITEMS_MAX {
                return (false, false);
            }
            let mut item = new_item(session_id, text.trim(), true, sent);
            item.pushed = true;
            q.items.insert(0, item);
            q.changed();
            (true, true)
        });
        if !added {
            return Err("full");
        }
        tracing::info!(agent = %agent.name, "queue: words of a stopped turn first in line");
        self.kick(&agent.name);
        Ok(queue)
    }

    /// A conversation deleted (threads/mod.rs `delete_thread`): what waited in its sessions goes with it (started, it
    /// would go to a session Hermes no longer has, refused at every look).
    pub fn forget_sessions(&self, agent: &str, sessions: &[String]) {
        self.update(agent, |q| {
            let before = q.items.len();
            q.items.retain(|i| !sessions.contains(&i.session_id));
            let gone = q.items.len() != before;
            if gone {
                q.changed();
            }
            let mut runs: Vec<String> = sessions.iter().filter_map(|s| q.runs.remove(s.as_str())).collect();
            // the words it was running, and those steered into its last turns
            let ran = q.running.take_if(|r| sessions.contains(&r.session_id));
            runs.extend(ran.map(|r| r.run_id));
            let steers = q.steers.len();
            q.steers.retain(|s| !runs.contains(&s.run_id));
            (gone || !runs.is_empty() || q.steers.len() != steers, ())
        });
    }

    /// An agent deleted: its queue goes, from memory too (its file: erase.rs).
    pub fn forget(&self, agent: &str) {
        lock(&self.state).remove(agent);
    }

    pub fn remove(&self, agent: &str, item_id: &str) -> Option<AgentQueue> {
        let (queue, found) = self.update(agent, |q| {
            let before = q.items.len();
            q.items.retain(|i| i.id != item_id);
            let found = q.items.len() != before;
            if found {
                q.changed();
            }
            (found, found)
        });
        found.then_some(queue)
    }

    pub fn reorder(&self, agent: &str, ids: &[String]) -> AgentQueue {
        let (queue, _) = self.update(agent, |q| {
            let before = q.items.clone();
            q.reorder(ids);
            let changed = q.items != before;
            if changed {
                q.changed();
            }
            (changed, ())
        });
        self.kick(agent);
        queue
    }

    pub fn set_paused(&self, agent: &str, paused: bool) -> AgentQueue {
        let (queue, _) = self.update(agent, |q| {
            // a pause with nothing waiting is no pause (`changed`)
            let changed = q.paused != paused && !(paused && q.items.is_empty());
            if changed {
                q.paused = paused;
                q.changed();
            }
            (changed, ())
        });
        tracing::info!(agent = %agent, paused = queue.paused, "queue: paused or resumed");
        if !paused {
            self.kick(agent);
        }
        queue
    }

    /// A message of the agent's waits in line for that conversation (only what was read already: inside the hub's
    /// locks, no file read).
    pub fn waits_in(&self, agent: &str, session_id: &str) -> bool {
        lock(&self.state).get(agent).is_some_and(|q| q.waits_in(session_id))
    }

    /// The person's words steered into that run (`steer`), theirs only (the bridge's notes out), in order.
    pub fn steered_words(&self, agent: &str, run_id: &str) -> Vec<String> {
        lock(&self.state)
            .get(agent)
            .map(|q| {
                q.steers
                    .iter()
                    .filter(|s| s.run_id == run_id)
                    .filter_map(|s| crate::threads::timeline::own_text(&s.text))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The brake stopped `run_id` (runs.rs `loop_rescue`): the person's words steered into it, those it took and those
    /// it never took (`pending`: Hermes' `pending_steer`, which `run_ended` then finds nothing more to bring back), are
    /// its conversation's next messages, in the order the person wrote them (review 27/11), first in line and started
    /// the moment it ends, told why (`CARRIED_NOTE`), each with its app id (the apps that hold its row « Ajouté pendant
    /// la réponse » see it come again under that id). Whether some were.
    pub fn carry(&self, agent: &AgentConfig, session_id: &str, run_id: &str, _pending: Option<&str>) -> bool {
        let (_, carried) = self.update(&agent.name, |q| {
            let steered: Vec<Steer> = q.steers.iter().filter(|s| s.run_id == run_id).cloned().collect();
            let words: Vec<(String, Option<String>)> = steered
                .iter()
                .filter_map(|s| crate::threads::timeline::own_text(&s.text).map(|w| (w, s.client_id.clone())))
                .collect();
            if words.is_empty() || q.items.len() + words.len() > ITEMS_MAX {
                return (false, false);
            }
            q.steers.retain(|s| s.run_id != run_id);
            for (at, (said, client_id)) in words.into_iter().enumerate() {
                let input = Some(Value::String(format!("{CARRIED_NOTE}\n{said}")));
                let (by, said) = crate::family_thread::written_by(&said);
                let eyes = q.taken.iter().any(|t| Some(&t.client_id) == client_id.as_ref());
                let mut item = new_item(session_id, &said, true, Sent { input, client_id, eyes, by, ..Sent::default() });
                item.pushed = true;
                q.items.insert(at, item);
            }
            q.changed();
            (true, true)
        });
        if carried {
            tracing::info!(agent = %agent.name, run_id = %run_id, "queue: words of a turn the brake stopped carried to the next");
            self.kick(&agent.name);
        }
        carried
    }

    /// Words of the person went into that run while it went on (`steer`; read like `waits_in`).
    pub fn steered_into(&self, agent: &str, run_id: &str) -> bool {
        lock(&self.state).get(agent).is_some_and(|q| q.steers.iter().any(|s| s.run_id == run_id))
    }

    /// The Bip's 👀 on a message that went into `run_id` (threads/eyes.rs), kept quietly: the send tells the apps.
    pub fn took_with_eyes(&self, agent: &str, run_id: &str, client_id: &str) {
        self.update_quiet(agent, |q| {
            q.taken.push(Taken { run_id: run_id.to_string(), client_id: client_id.to_string() });
            let extra = q.taken.len().saturating_sub(50);
            q.taken.drain(..extra);
            (true, ())
        });
    }

    /// The run going on in a conversation, as the hub follows it.
    pub fn running_run(&self, agent: &str, session_id: &str) -> Option<String> {
        self.hub.session_run(agent, session_id)
    }

    /// Words into the turn going on in `session_id` (`run_id`: the one the app follows). Ok(Some(run)) when Hermes
    /// took them; Ok(None) when no turn takes words now (the caller queues them).
    pub async fn steer(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        run_id: Option<&str>,
        text: &str,
        client_id: Option<&str>,
    ) -> Result<Option<String>, HermesError> {
        let Some(run) = run_id.map(str::to_string).or_else(|| self.running_run(&agent.name, session_id)) else {
            return Ok(None);
        };
        match self.hermes.steer_run(agent, &run, text).await {
            Ok(()) => {
                // kept quietly: nothing the apps show changed
                self.update_quiet(&agent.name, |q| {
                    q.steers.push(Steer {
                        run_id: run.clone(),
                        text: text.trim().to_string(),
                        client_id: client_id.map(str::to_string),
                    });
                    let extra = q.steers.len().saturating_sub(50);
                    q.steers.drain(..extra);
                    (true, ())
                });
                tracing::info!(agent = %agent.name, run_id = %run, "steer: words added to the turn going on");
                Ok(Some(run))
            }
            Err(HermesError::Http { status, .. }) if [404, 409, 410].contains(&status) => Ok(None),
            Err(exc) => Err(exc),
        }
    }

    /// Whether a run goes on in the agent's conversation: the hub's runs, else the last run the queue knows there.
    async fn busy(&self, agent: &AgentConfig, session_id: &str) -> bool {
        if self.hub.session_run(&agent.name, session_id).is_some() {
            return true;
        }
        let Some(run) = self.get(&agent.name).runs.get(session_id).cloned() else { return false };
        if self.hub.subscription(&agent.name, &run).is_some() {
            // followed by the hub and over (else `session_run` had it): its end is ours already
            self.forget_run(&agent.name, session_id, &run);
            return false;
        }
        match self.hermes.run(agent, &run).await {
            Ok(status) => {
                let state = status.get("status").and_then(Value::as_str).unwrap_or("").to_string();
                if BUSY_STATES.contains(&state.as_str()) {
                    // followed from now on: its end starts what waits
                    self.hub.keep(agent, &run, Some(session_id));
                    true
                } else {
                    self.forget_run(&agent.name, session_id, &run);
                    false
                }
            }
            Err(HermesError::Http { status, .. }) if [404, 410].contains(&status) => {
                self.forget_run(&agent.name, session_id, &run);
                false
            }
            Err(_) => true, // Hermes not reached: asked again at the next look
        }
    }

    fn forget_run(&self, agent: &str, session_id: &str, run_id: &str) {
        self.update(agent, |q| {
            let known = q.runs.get(session_id).is_some_and(|r| r == run_id);
            if known {
                q.runs.remove(session_id);
            }
            if q.running.as_ref().is_some_and(|r| r.run_id == run_id) {
                q.running = None;
                q.changed();
            }
            (known, ())
        });
    }

    fn start_lock(&self, agent: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.advancing).entry(agent.trim().to_lowercase()).or_default().clone()
    }

    fn lab_app(&self) -> Option<AppState> {
        self.lab_state.get()?.upgrade().map(AppState)
    }

    /// The caller holds lab::gate. Discard stale queue copies, including those
    /// left between launching a reserved run and removing the item from disk.
    pub(crate) async fn recover(&self, state: &AppState, agent: &AgentConfig) -> ApiResult<()> {
        let pending = dispatch::pending(state, agent).await?;
        let mut known = std::collections::HashSet::new();
        for item in self.get(&agent.name).items {
            if let Some(client) = item.client_id.filter(|_| !item.id.starts_with("lab_")) {
                let rows = state.store.run("SELECT 1 FROM lab_requests WHERE agent=? AND client_id=?",
                    vec![agent.name.clone().into(), client.clone().into()]).await?;
                if !rows.is_empty() {
                    known.insert(client);
                }
            }
        }
        self.update(&agent.name, |q| {
            let before = q.items.clone();
            q.items.retain(|i| !i.id.starts_with("lab_") && !i.client_id.as_ref().is_some_and(|c| known.contains(c)));
            q.items.extend(pending);
            let changed = before != q.items;
            if changed { q.changed(); }
            (changed, ())
        });
        Ok(())
    }

    /// Starts the agent's next item when nothing holds it (paused, a turn going on in its conversation, or the
    /// queue's own turn still running).
    pub async fn advance(&self, agent_name: &str) {
        let one = self.start_lock(agent_name).lock_owned().await;
        self.advance_locked(agent_name, one).await;
    }

    async fn advance_locked(&self, agent_name: &str, _one: tokio::sync::OwnedMutexGuard<()>) {
        let Some(agent) = self.config.get().agent(Some(agent_name)).cloned() else { return };
        let _gate = if let Some(state) = self.lab_app() {
            let guard = lab::gate(&agent.name).await;
            if let Err(error) = self.recover(&state, &agent).await {
                tracing::warn!(agent=%agent.name, status=%error.status, "request recovery suspended");
                return;
            }
            Some(guard)
        } else { None };
        let queue = self.get(&agent.name);
        // a pushed message goes even paused (the person asked for it now)
        let Some(head) = queue.items.first().cloned().filter(|h| !queue.paused || h.goes()) else { return };
        if head.session_id == crate::threads::send::MADE_SESSION {
            // its agent still being made: its conversation comes then (threads/send.rs `start_made`)
            return;
        }
        if self.busy(&agent, &head.session_id).await {
            return;
        }
        if let Some(running) = queue.running.as_ref().filter(|r| r.session_id != head.session_id) {
            if self.busy(&agent, &running.session_id).await {
                return;
            }
        }
        self.start(&agent, &head).await;
    }

    /// Re-read the current tip, including a session moved since this message was queued. A failed
    /// creation leaves the item in the queue, ready for the next attempt.
    async fn tip_for(&self, config: &crate::config::Config, agent: &AgentConfig, session: &str) -> Option<String> {
        let Some(threads) = crate::threads::upgrade(&self.hub.threads) else { return Some(session.into()) };
        let Some(thread) = threads.thread_of(agent, session).await else { return Some(session.into()) };
        let segments = threads.segments(&thread.id).await.ok()?;
        let tip = segments.last()?;
        crate::agent_shared_memory::chat_tip(config, &self.hub, &threads, agent, &thread, &tip.session_id).await.ok()
    }

    /// Starts an item as a turn of its conversation (taken out of the list once Hermes has it).
    async fn start(&self, agent: &AgentConfig, item: &Item) -> Option<String> {
        // an outside model the bridge has not seen yet (SSH, a restart, the update): protected before this turn, as
        // the send does (review 3, B2-a)
        crate::agent_shared_memory::guard_on_send(self.config.get(), agent).await;
        let config = self.config.get();
        // its conversation moved on to another session since it was queued (a new one for a shared memory off, review
        // 2 B2-a; a migration): it starts there, and the others waiting for the old one follow it
        let mut item = item.clone();
        let durable = item.id.starts_with("lab_");
        let lab = if durable { Some(self.lab_app()?) } else { None };
        let tip = self.tip_for(&config, agent, &item.session_id).await?;
        if tip != item.session_id {
            if let Some(state) = &lab {
                // A different session needs a new, explicit binding before it may execute.
                let generation = lab::writable_profile(state, agent).await.ok()?;
                dispatch::end_pending(&state.store, &agent.name, item.id.strip_prefix("lab_")?, generation, "needs_review").await.ok()?;
                return None;
            }
            let old = std::mem::replace(&mut item.session_id, tip.clone());
            self.update(&agent.name, |q| {
                for waiting in q.items.iter_mut().filter(|i| i.session_id == old) {
                    waiting.session_id = tip.clone();
                }
                q.changed();
                (true, ())
            });
        }
        let item = &item;
        // a family agent's common conversation (family_thread.rs): its writer's frame (the input lost by a restart: the
        // words framed again) and a member's instructions
        let again = crate::family_thread::input_again(&config, &agent.name, item.by.as_ref(), &item.text);
        let (input, instructions, launch) = if let Some(state) = &lab {
            let (input, instructions) = match dispatch::load(state, agent, item).await {
                Ok(data) => data,
                Err(error) => {
                    tracing::warn!(agent=%agent.name, status=%error.status, "cannot restore queued request");
                    return None;
                }
            };
            let launch = match dispatch::reserve(state, agent, &item.session_id, item.client_id.as_deref()?, None).await {
                Ok(launch) => launch,
                Err(error) => {
                    tracing::warn!(agent=%agent.name, status=%error.status, "queued request was not reserved");
                    return None;
                }
            };
            (input, instructions, Some(launch))
        } else {
            let instructions = again.as_ref().and_then(|(_, i)| i.clone());
            let input = item.input.clone().or_else(|| again.map(|(i, _)| i)).unwrap_or_else(|| Value::String(item.text.clone()));
            (input, instructions, None)
        };
        let options = crate::turn_thinking::turn_options(&config, agent, &item.text, item.thinking);
        let thinks = crate::turn_thinking::thought(options.as_ref());
        let started = self
            .hermes
            .start_request(
                agent,
                input,
                &item.session_id,
                instructions.as_deref(),
                options.clone(),
                launch,
            )
            .await;
        let run_id = match started {
            Ok(run_id) => run_id,
            Err(exc) => {
                tracing::warn!(agent = %agent.name, error = %exc, "queue: the next message did not start (tried again soon)");
                return None;
            }
        };
        if thinks {
            crate::turn_thinking::thinking_run(&run_id);
        }
        if durable {
            // The first send may have stopped before send::send could bind its
            // welcome. Only the successful launch can finish an existing one.
            crate::welcome::done(&config, &agent.name, Some(&item.session_id));
        }
        if let Some(client) = item.client_id.as_deref().filter(|_| item.by.is_some()) {
            crate::agent_hops::start_message(client, &run_id);
        }
        // whose turn it is in a family agent's common conversation, noted before the hub reads it (family_thread.rs)
        crate::family_thread::started_queued(agent, &run_id, item.by.as_ref(), &item.session_id);
        // watched: kept across a restart, « reply ready » pushed at the end if nobody looks (and nothing follows)
        self.hub.watch(agent, &run_id, Some(&item.session_id), true);
        self.hub.keep(agent, &run_id, Some(&item.session_id));
        self.hub.set_phone(&agent.name, &run_id, item.phone.as_deref());
        self.hub.set_turn(&agent.name, &run_id, instructions.as_deref(), options);
        let started = crate::store::iso(crate::store::utcnow());
        self.update(&agent.name, |q| {
            q.items.retain(|i| i.id != item.id);
            q.running = Some(Running {
                item_id: item.id.clone(),
                run_id: run_id.clone(),
                session_id: item.session_id.clone(),
                text: item.text.clone(),
                started_at: started,
                client_id: item.client_id.clone().filter(|_| item.eyes),
            });
            q.runs.insert(item.session_id.clone(), run_id.clone());
            q.changed();
            (true, ())
        });
        tracing::info!(agent = %agent.name, run_id = %run_id, "queue: next message started");
        // its conversation's open screens told now (its thread's version grows): with their event stream open the apps no
        // longer ask the queue every 5 s (16/11, D1), and nothing else is said before the turn ends (review R4)
        if let Some(threads) = crate::threads::upgrade(&self.hub.threads) {
            let (name, session) = (agent.name.clone(), item.session_id.clone());
            tokio::spawn(async move { threads.touch(&name, Some(&session), "queue").await });
        }
        self.tell(
            &agent.name,
            "queue.started",
            json!({"agent": agent.name, "run_id": run_id, "session_id": item.session_id, "item_id": item.id,
                   "text": item.text}),
        );
        Some(run_id)
    }

    /// « Envoyer maintenant » / « Pousser »: words into the turn going on in its conversation; a message with files
    /// (Hermes' steer takes words only, 10/11: Alex's photo « poussée » several times reached nothing, it only went
    /// first in line without a word) is told to that turn, which wraps up, and starts the moment it ends (`pushed`;
    /// stopped after `PUSH_STOP_SECONDS` if it goes on); nothing going on: started at once (even paused).
    /// Answer: `{steered, pushed, run_id?, queue}`.
    pub async fn send_now(&self, agent: &AgentConfig, item_id: &str) -> Result<Value, HttpError> {
        // A second device must see that the first has already sent or steered this item.
        let _one = self.start_lock(&agent.name).lock_owned().await;
        let _gate = if let Some(state) = self.lab_app() {
            let guard = lab::gate(&agent.name).await;
            self.recover(&state, agent).await?;
            Some(guard)
        } else { None };
        let queue = self.get(&agent.name);
        let item = queue.items.iter().find(|i| i.id == item_id).cloned().ok_or_else(HttpError::not_found)?;
        if item.id.starts_with("lab_") {
            if queue.items.first() != Some(&item) || self.busy(agent, &item.session_id).await {
                return Err(HttpError::new(409, "This message must wait for the preceding request"));
            }
            let run = self.start(agent, &item).await.ok_or_else(|| HttpError::new(409, "Request did not start"))?;
            return Ok(json!({"steered":false,"pushed":false,"run_id":run,"queue":self.get(&agent.name).snapshot(&agent.name)}));
        }
        let steerable = item.input.as_ref().is_none_or(Value::is_string) && item.attachments.is_empty();
        if steerable {
            // answered at once « right after » when it was queued (instant_reply.rs): now in the turn, it says so too
            let answered = item.input.as_ref().and_then(Value::as_str).is_some_and(|i| i.contains(crate::instant_reply::MARK));
            let words = match answered {
                true => crate::instant_reply::with_note(&item.text, crate::instant_reply::Mode::Steered),
                false => item.text.clone(),
            };
            let steered =
                self.steer(agent, &item.session_id, None, &words, item.client_id.as_deref()).await.map_err(hermes_error)?;
            if let Some(run) = steered {
                self.hub.set_phone(&agent.name, &run, item.phone.as_deref());
                if let Some(client_id) = item.client_id.as_deref().filter(|_| item.eyes) {
                    self.took_with_eyes(&agent.name, &run, client_id);
                }
                let queue = self.remove(&agent.name, item_id).unwrap_or_else(|| self.get(&agent.name));
                return Ok(json!({"steered": true, "pushed": false, "run_id": run, "queue": queue.snapshot(&agent.name)}));
            }
        } else if let Some(run) = self.running_run(&agent.name, &item.session_id) {
            // first in line and pushed before the turn hears of it: its end, however quick, starts it
            let (queue, changed) = self.update(&agent.name, |q| {
                let changed = q.push_first(item_id);
                (changed, changed)
            });
            // Pushing a photo already first and pushed must not ask the turn to wrap up twice.
            if changed {
                let told = self.hermes.steer_run(agent, &run, &files_steer(&item.attachments, true)).await;
                match &told {
                    Ok(()) => self.stop_if_still_going(agent, &item, &run),
                    Err(exc) => tracing::info!(agent = %agent.name, run_id = %run, error = %exc,
                        "queue: the turn could not be told of a pushed message (it starts at its end)"),
                }
                tracing::info!(agent = %agent.name, run_id = %run, told = told.is_ok(), "queue: a message with files pushed");
            }
            self.kick(&agent.name); // the turn may have ended meanwhile
            return Ok(json!({"steered": false, "pushed": true, "run_id": run, "queue": queue.snapshot(&agent.name)}));
        }
        if self.busy(agent, &item.session_id).await {
            // a turn just started there and takes no words yet (or one the hub doesn't follow): first in line,
            // pushed, starts at its end
            let (queue, _) = self.update(&agent.name, |q| (q.push_first(item_id), ()));
            return Ok(json!({"steered": false, "pushed": true, "queue": queue.snapshot(&agent.name)}));
        }
        let run = self
            .start(agent, &item)
            .await
            .ok_or_else(|| HttpError::new(502, "your agent isn't answering right now: try again in a moment"))?;
        Ok(json!({"steered": false, "pushed": false, "run_id": run, "queue": self.get(&agent.name).snapshot(&agent.name)}))
    }

    /// The turn told to wrap up for a pushed message, stopped if it still goes on a while later (the message still
    /// waiting for it): the person asked for their message now.
    fn stop_if_still_going(&self, agent: &AgentConfig, item: &Item, run: &str) {
        let (Some(me), Ok(runtime)) = (self.me.upgrade(), tokio::runtime::Handle::try_current()) else { return };
        let wait = std::env::var("BIPAGENTS_PUSH_STOP_SECONDS")
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|s| s.is_finite() && *s >= 0.0)
            .unwrap_or(PUSH_STOP_SECONDS);
        let (agent, item_id, session, run) = (agent.clone(), item.id.clone(), item.session_id.clone(), run.to_string());
        runtime.spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
            let waits = me.get(&agent.name).items.iter().any(|i| i.id == item_id && i.pushed);
            if !waits || me.running_run(&agent.name, &session).as_deref() != Some(run.as_str()) {
                return;
            }
            tracing::info!(agent = %agent.name, run_id = %run, "queue: the turn did not wrap up for a pushed message: stopped");
            if let Err(exc) = me.hermes.stop_run(&agent, &run).await {
                tracing::warn!(agent = %agent.name, run_id = %run, error = %exc, "queue: the turn could not be stopped");
            }
        });
    }

    /// Every agent with items waiting, looked at again (a run's end the hub never saw, a start that failed, a restart).
    pub async fn run_forever(self: Arc<Self>) {
        // the queues kept on disk before a restart
        if let Ok(entries) = std::fs::read_dir(self.folder()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if let Some(agent) = name.strip_suffix(".json") {
                    let _ = self.get(agent);
                }
            }
        }
        self.hub.resumed().await;
        loop {
            let mut agents: Vec<String> = {
                let state = lock(&self.state);
                state
                    .iter()
                    .filter(|(_, q)| q.items.first().is_some_and(|i| !q.paused || i.goes()))
                    .map(|(a, _)| a.clone())
                    .collect()
            };
            if let Some(state) = self.lab_app() {
                match dispatch::pending_agents(&state.store).await {
                    Ok(pending) => {
                        agents.extend(pending);
                        agents.sort();
                        agents.dedup();
                    }
                    Err(error) => tracing::warn!(%error, "cannot enumerate pending requests"),
                }
            }
            for agent in agents {
                // A slow check must not delay the other queues or the next tick. Skip an
                // already active check instead of accumulating retries behind it.
                if let Ok(one) = self.start_lock(&agent).try_lock_owned() {
                    let me = self.clone();
                    tokio::spawn(async move { me.advance_locked(&agent, one).await });
                }
            }
            tokio::time::sleep(Duration::from_secs_f64(TICK_SECONDS)).await;
        }
    }
}

fn hermes_error(exc: HermesError) -> HttpError {
    match exc.status() {
        Some(401) | Some(403) => HttpError::new(502, "your agent refused this request"),
        _ => HttpError::new(502, "your agent isn't answering right now: try again in a moment"),
    }
}

/// The queues of this bridge, made with its state (and told of each run's end by the hub).
pub fn queues_of(state: &AppState) -> Arc<Queues> {
    state
        .queues
        .get_or_init(|| {
            let queues = Queues::new(state.config.clone(), state.hermes.clone(), state.hub.clone());
            if lab::enabled() {
                let _ = queues.lab_state.set(Arc::downgrade(&state.0));
            }
            let _ = state.hub.queues.set(Arc::downgrade(&queues));
            queues
        })
        .clone()
}

// -- routes -----------------------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct Order {
    pub ids: Vec<String>,
}

impl Validate for Order {
    fn validate(&self, _errors: &mut Vec<FieldError>) {}
}

fn agent_of(state: &AppState, agent_id: &str) -> ApiResult<AgentConfig> {
    crate::app::agent_or_404(&state.config(), Some(agent_id))
}

async fn get_queue(State(state): State<AppState>, UrlPath(agent_id): UrlPath<String>) -> ApiResult<Response> {
    let agent = agent_of(&state, &agent_id)?;
    Ok(web::ok(queues_of(&state).get(&agent.name).snapshot(&agent.name)))
}

async fn order_items(
    State(state): State<AppState>,
    UrlPath(agent_id): UrlPath<String>,
    Json(body): Json<Order>,
) -> ApiResult<Response> {
    let agent = agent_of(&state, &agent_id)?;
    let queues = queues_of(&state);
    if lab::enabled() && queues.get(&agent.name).items.iter().any(|i| i.id.starts_with("lab_")) {
        return Err(HttpError::new(409, "Pending private requests keep their acceptance order"));
    }
    Ok(web::ok(queues.reorder(&agent.name, &body.ids).snapshot(&agent.name)))
}

async fn delete_item(
    State(state): State<AppState>,
    UrlPath((agent_id, item_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let agent = agent_of(&state, &agent_id)?;
    let queues = queues_of(&state);
    let _guard = if let Some(uid) = item_id.strip_prefix("lab_") {
        if !lab::enabled() { return Err(HttpError::not_found()); }
        let guard = lab::gate(&agent.name).await;
        queues.recover(&state, &agent).await?;
        if !queues.get(&agent.name).items.iter().any(|i| i.id == item_id) {
            return Err(HttpError::not_found());
        }
        let generation = lab::writable_profile(&state, &agent).await?;
        dispatch::end_pending(&state.store, &agent.name, uid, generation, "cancelled").await?;
        Some(guard)
    } else { None };
    let session = queues.get(&agent.name).items.into_iter().find(|i| i.id == item_id && i.eyes).map(|i| i.session_id);
    let queue = queues.remove(&agent.name, &item_id).ok_or_else(HttpError::not_found)?;
    tracing::info!(agent = %agent.name, "queue: message cancelled");
    if session.is_some() {
        // its bubble was in the conversation (threads/eyes.rs): the open screens read it again
        crate::threads::threads_of(&state).touch(&agent.name, session.as_deref(), "queue").await;
    }
    Ok(web::ok(queue.snapshot(&agent.name)))
}

async fn send_now(
    State(state): State<AppState>,
    UrlPath((agent_id, item_id)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let agent = agent_of(&state, &agent_id)?;
    let queues = queues_of(&state);
    let item = queues.get(&agent.name).items.into_iter().find(|i| i.id == item_id);
    let answer = queues.send_now(&agent, &item_id).await?;
    // words into the turn: the phones told once it has taken them (their ✓), as for any steer (instant_reply.rs)
    if let (Some(item), Some(run), true) = (item, answer["run_id"].as_str(), answer["steered"] == json!(true)) {
        let threads = crate::threads::threads_of(&state);
        if let (Some(client_id), Ok(Some(thread))) = (item.client_id.as_deref(), threads.resolve(&agent, &item.session_id).await) {
            crate::instant_reply::watch_taken(&state, &agent, &thread, run, client_id);
        }
    }
    Ok(web::ok(answer))
}

async fn pause(State(state): State<AppState>, UrlPath(agent_id): UrlPath<String>) -> ApiResult<Response> {
    let agent = agent_of(&state, &agent_id)?;
    Ok(web::ok(queues_of(&state).set_paused(&agent.name, true).snapshot(&agent.name)))
}

async fn resume(State(state): State<AppState>, UrlPath(agent_id): UrlPath<String>) -> ApiResult<Response> {
    let agent = agent_of(&state, &agent_id)?;
    Ok(web::ok(queues_of(&state).set_paused(&agent.name, false).snapshot(&agent.name)))
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/agents/{agent_id}/queue", get(get_queue))
        .route("/agents/{agent_id}/queue/order", post(order_items))
        .route("/agents/{agent_id}/queue/pause", post(pause))
        .route("/agents/{agent_id}/queue/resume", post(resume))
        .route("/agents/{agent_id}/queue/{item_id}", delete(delete_item))
        .route("/agents/{agent_id}/queue/{item_id}/now", post(send_now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, session: &str) -> Item {
        Item {
            id: id.into(),
            session_id: session.into(),
            text: format!("text {id}"),
            created_at: "t".into(),
            late: false,
            client_id: None,
            input: None,
            attachments: Vec::new(),
            voice: false,
            phone: None,
            thinking: None,
            pushed: false,
            by: None,
            eyes: false,
        }
    }

    #[test]
    fn a_pushed_message_goes_first_and_right_after_even_a_stop() {
        // 10/11: Alex's photo pushed during a turn stayed « En attente » without a word
        let mut q = queue_of(&[("a", "s1"), ("b", "s1")]);
        assert!(q.push_first("b"));
        assert_eq!(q.items.iter().map(|i| (i.id.as_str(), i.pushed)).collect::<Vec<_>>(), [("b", true), ("a", false)]);
        assert!(!q.push_first("b"), "pushed twice: nothing changes");
        assert!(!q.push_first("nope"));
        // the turn stopped (by the bridge, or the person) or failed: no pause, the pushed one follows
        let (_, follows) = q.run_ended("r1", Some("s1"), "run.cancelled", None, None);
        assert!(follows && !q.paused);
        // the person's pause holds the rest, not a pushed message
        q.paused = true;
        assert!(q.run_ended("r2", Some("s1"), "run.completed", None, None).1);
        q.items.remove(0);
        assert!(!q.run_ended("r3", Some("s1"), "run.completed", None, None).1);
        let shown = q.snapshot("maison");
        assert!(shown["items"][0].get("pushed").is_none());
        q.push_first("a");
        assert_eq!(q.snapshot("maison")["items"][0]["pushed"], true);
        // the family's conversation: one's Stop, or a turn that failed, holds nobody's message (review 31/12)
        for end in ["run.cancelled", "run.failed"] {
            let mut q = queue_of(&[("marie", "s1")]);
            q.items[0].by = Some(json!({"household": "marie", "name": "Marie"}));
            assert!(q.run_ended("r1", Some("s1"), end, None, None).1 && !q.paused, "{end}");
        }
    }

    #[test]
    fn the_turn_is_told_what_it_cannot_see() {
        let photo = json!({"kind": "image", "name": "p.jpg"});
        let doc = json!({"kind": "document", "name": "devis.pdf"});
        assert_eq!(files_said(std::slice::from_ref(&photo)), "a photo");
        assert_eq!(files_said(&[photo.clone(), photo.clone(), doc.clone()]), "2 photos and a file");
        let pushed = files_steer(std::slice::from_ref(&photo), true);
        assert!(pushed.starts_with("[bipagents:files_next] Your person has just sent you a photo") && pushed.contains("Wrap up now"));
        let waiting = files_steer(&[doc], false);
        assert!(waiting.starts_with("[bipagents:files_waiting] Your person has just sent you a file while you work"));
        assert!(!waiting.contains("Wrap up"));
    }

    #[test]
    fn a_message_of_files_alone_says_its_files() {
        // 6/11: a photo sent alone waited as an empty row (« En attente (1) », nothing to read)
        let photo = json!({"kind": "image", "name": "photo.jpg", "mime": "image/jpeg", "size": 1234, "path": "/u/2026-11/a-photo.jpg"});
        let sent = Sent { client_id: Some("c1".into()), input: None, attachments: vec![photo.clone()], voice: false, phone: None, thinking: None, by: None, eyes: false };
        let mut q = queue_of(&[]);
        q.items.push(new_item("s1", "", false, sent));
        let shown = q.snapshot("maison");
        assert_eq!(shown["items"][0]["text"], "");
        assert_eq!(shown["items"][0]["attachments"][0], photo);
        assert!(shown["items"][0].get("voice").is_none() && shown["items"][0].get("input").is_none());
        let voice = Sent { voice: true, ..Sent::default() };
        q.items.push(new_item("s1", "rappelle-moi", false, voice));
        let shown = q.snapshot("maison");
        assert_eq!(shown["items"][1]["voice"], true);
        assert!(shown["items"][1].get("attachments").is_none());
        // a queue written by a bridge from before reads back without them
        let old: Item = serde_json::from_value(json!({"id": "q1", "session_id": "s1", "text": "x", "created_at": "t"})).unwrap();
        assert!(old.attachments.is_empty() && !old.voice);
    }

    fn queue_of(ids: &[(&str, &str)]) -> AgentQueue {
        AgentQueue { items: ids.iter().map(|(i, s)| item(i, s)).collect(), ..Default::default() }
    }

    #[test]
    fn reordering_puts_the_listed_ones_first() {
        let mut q = queue_of(&[("a", "s"), ("b", "s"), ("c", "s"), ("d", "s")]);
        q.reorder(&["c".into(), "nope".into(), "a".into()]);
        let ids: Vec<&str> = q.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["c", "a", "b", "d"]);
    }

    #[test]
    fn a_completed_turn_lets_the_next_one_follow() {
        let mut q = queue_of(&[("a", "s1")]);
        q.runs.insert("s1".into(), "r1".into());
        let (changed, follows) = q.run_ended("r1", Some("s1"), "run.completed", None, None);
        assert!(!changed && follows && !q.paused);
        assert!(q.runs.is_empty());
        // another conversation's end: nothing follows there
        assert_eq!(q.run_ended("r9", Some("s2"), "run.completed", None, None), (false, false));
    }

    #[test]
    fn a_stopped_or_failed_turn_pauses_what_waits_in_its_conversation() {
        for kind in ["run.cancelled", "run.failed", "run.interrupted"] {
            let mut q = queue_of(&[("a", "s1")]);
            let (changed, follows) = q.run_ended("r1", Some("s1"), kind, None, None);
            assert!(changed && !follows && q.paused, "{kind}");
            assert_eq!(q.version, 1);
        }
        // nothing waiting there: no pause
        let mut q = queue_of(&[("a", "s2")]);
        assert_eq!(q.run_ended("r1", Some("s1"), "run.cancelled", None, None), (false, false));
        assert!(!q.paused);
    }

    #[test]
    fn a_stop_holds_only_what_waited_before_it() {
        // 06/12 (J03 follow-up): photos sent right after « stop », while the stopped turn was still ending, waited
        // behind it and its end paused the queue: « Noted, I'll get to it right after », then nothing for minutes
        let at = |s: f64| crate::store::iso(chrono::DateTime::from_timestamp_micros((s * 1e6) as i64).unwrap());
        let mut q = queue_of(&[("photos", "s1")]);
        q.items[0].created_at = at(1_000.5);
        let (_, follows) = q.run_ended("r1", Some("s1"), "run.cancelled", None, Some(1_000.0));
        assert!(follows && !q.paused, "sent after the stop: it starts");
        // what waited before the stop stays held (« Reprendre »), the later one behind it
        let mut q = queue_of(&[("before", "s1"), ("after", "s1")]);
        q.items[0].created_at = at(999.0);
        q.items[1].created_at = at(1_000.5);
        let (_, follows) = q.run_ended("r1", Some("s1"), "run.cancelled", None, Some(1_000.0));
        assert!(!follows && q.paused);
        // a failed turn pauses what waits, whenever sent
        let mut q = queue_of(&[("photos", "s1")]);
        q.items[0].created_at = at(1_000.5);
        assert!(!q.run_ended("r1", Some("s1"), "run.failed", None, None).1 && q.paused);
    }

    #[test]
    fn words_the_turn_did_not_take_come_back_first() {
        let mut q = queue_of(&[("a", "s1")]);
        q.steers.push(Steer { run_id: "r1".into(), text: "et en bio".into(), client_id: Some("c-steer-1".into()) });
        let (changed, follows) = q.run_ended("r1", Some("s1"), "run.completed", Some("et en bio"), None);
        assert!(changed && follows);
        assert_eq!(q.items.len(), 2);
        assert!(q.items[0].late && q.items[0].text == "et en bio" && q.items[0].session_id == "s1");
        assert_eq!(q.items[0].client_id.as_deref(), Some("c-steer-1"), "still the app's message");
        assert!(q.steers.is_empty());
        // words steered straight at Hermes (not through the bridge) are the app's own to send
        let mut q = AgentQueue::default();
        assert_eq!(q.run_ended("r2", Some("s1"), "run.completed", Some("autre chose"), None), (false, false));
        assert!(q.items.is_empty());
        // words answered at once (instant_reply.rs): shown without the bridge's note, which still goes with them
        let steer = crate::instant_reply::with_note("sans gluten", crate::instant_reply::Mode::Steered);
        let mut q = queue_of(&[]);
        q.steers.push(Steer { run_id: "r3".into(), text: steer.clone(), client_id: Some("c-steer-2".into()) });
        q.run_ended("r3", Some("s1"), "run.completed", Some(&steer), None);
        assert_eq!(q.items[0].text, "sans gluten");
        assert_eq!(q.items[0].input, Some(Value::String(steer)));
        // a relative's in the family's conversation stay hers, never the creator's (review 31/12: his agents then acted
        // for her)
        let marie = crate::family_thread::Author { household: "marie".into(), name: "Marie".into() };
        let framed = crate::family_thread::framed(&marie, "et annule son rendez-vous");
        let mut q = queue_of(&[]);
        q.steers.push(Steer { run_id: "r4".into(), text: framed.clone(), client_id: Some("c-steer-3".into()) });
        q.run_ended("r4", Some("s1"), "run.completed", Some(&framed), None);
        assert_eq!((q.items[0].text.as_str(), q.items[0].by.clone()), ("et annule son rendez-vous", Some(marie.to_value())));
        assert_eq!(q.items[0].input, Some(Value::String(framed)));
    }

    #[test]
    fn b_n1_pending_steer_dropped_only_on_explicit_user_stop() {
        // Explicit user Stop (`stopped_at = Some(...)`): drop pending_steer so nothing restarts or lingers.
        let mut q = AgentQueue::default();
        q.record_steer_for_test("r1", "Kerfy studio", Some("c-1"));
        let (_, follows) = q.run_ended("r1", Some("s1"), "run.cancelled", Some("Kerfy studio"), Some(1_000.0));
        assert!(!follows && q.items.is_empty(), "explicit user Stop must drop queued steer words");

        // Failed turn (`run.failed`, `stopped_at = None`): preserve pending_steer first in line, paused for Reprendre.
        let mut q = AgentQueue::default();
        q.record_steer_for_test("r2", "Kerfy studio", Some("c-2"));
        let (changed, follows) = q.run_ended("r2", Some("s1"), "run.failed", Some("Kerfy studio"), None);
        assert!(changed && !follows && q.paused);
        assert_eq!(q.items.len(), 1);
        assert_eq!(q.items[0].text, "Kerfy studio");

        // Bridge-initiated stop (loop brake or token/euro cap: `run.cancelled`, `stopped_at = None`): preserve words!
        let mut q = AgentQueue::default();
        q.record_steer_for_test("r3", "Kerfy studio", Some("c-3"));
        let (changed, follows) = q.run_ended("r3", Some("s1"), "run.cancelled", Some("Kerfy studio"), None);
        assert!(changed && !follows && q.paused);
        assert_eq!(q.items.len(), 1);
        assert_eq!(q.items[0].text, "Kerfy studio");
    }

    /// The Bip's 👀 (threads/eyes.rs) is only on what a turn still going on took, or what one going on makes wait.
    #[test]
    fn the_eyes_follow_the_turn_that_takes_the_message() {
        let mut q = queue_of(&[("a", "s1"), ("b", "s1"), ("c", "s2")]);
        for (n, i) in q.items.iter_mut().enumerate() {
            i.client_id = Some(format!("c{n}"));
            i.eyes = n != 1;
        }
        q.taken = vec![
            Taken { run_id: "r1".into(), client_id: "in".into() },
            Taken { run_id: "lost".into(), client_id: "crashed".into() },
        ];
        let live = |r: &str| vec![r.to_string()];
        assert_eq!(q.with_eyes("s1", &live("r1")), ["in", "c0"], "neither the other's, nor one without, nor a dead run's");
        // kept on disk, and a queue written before reads back
        let kept: AgentQueue = serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
        assert_eq!(kept.with_eyes("s1", &live("r1")), ["in", "c0"]);
        // the turn ends: its own go; the next one waits a moment for its start, still in hand
        assert!(q.run_ended("r1", Some("s1"), "run.completed", None, None).1);
        assert_eq!(q.with_eyes("s1", &[]), ["c0"]);
        assert_eq!(q.taken.len(), 1);
        // its own turn: until that one ends, or is lost
        q.items.remove(0);
        let mut running: Running =
            serde_json::from_value(json!({"item_id": "a", "run_id": "r2", "session_id": "s1", "text": "", "started_at": ""})).unwrap();
        running.client_id = Some("c0".into());
        q.running = Some(running);
        assert_eq!(q.with_eyes("s1", &live("r2")), ["c0"]);
        assert!(q.with_eyes("s1", &[]).is_empty());
        // stopped with something waiting: paused, nothing in hand
        q.items[0].eyes = true;
        assert!(!q.run_ended("r2", Some("s1"), "run.cancelled", None, None).1);
        assert!(q.paused && q.with_eyes("s1", &[]).is_empty());
        assert_eq!(q.waiting_with_eyes("s1"), ["c1"]);
        // words a turn never took come back first in line with their sign
        q.paused = false;
        q.record_steer_for_test("r3", "late words", Some("late"));
        q.taken.push(Taken { run_id: "r3".into(), client_id: "late".into() });
        q.run_ended("r3", Some("s1"), "run.completed", Some("late words"), None);
        assert_eq!(q.with_eyes("s1", &[]), ["late", "c1"]);
    }

    #[test]
    fn the_queues_own_turn_ending_is_forgotten() {
        let mut q = queue_of(&[]);
        q.running = Some(Running {
            item_id: "a".into(),
            run_id: "r3".into(),
            session_id: "s1".into(),
            text: "x".into(),
            started_at: "t".into(),
            client_id: None,
        });
        q.runs.insert("s1".into(), "r3".into());
        let (changed, follows) = q.run_ended("r3", None, "run.completed", None, None);
        assert!(changed && !follows && q.running.is_none() && q.runs.is_empty());
    }

    #[test]
    fn an_empty_queue_keeps_no_pause() {
        let mut q = queue_of(&[("a", "s1")]);
        q.paused = true;
        q.items.clear();
        q.changed();
        assert!(!q.paused);
    }

    #[test]
    fn a_conversations_snapshot_shows_only_its_items() {
        let q = queue_of(&[("a", "s1"), ("b", "s2")]);
        let one = q.snapshot_of("maison", "s2");
        assert_eq!(one["items"].as_array().unwrap().len(), 1);
        assert_eq!(one["items"][0]["id"], "b");
        assert_eq!(q.snapshot("maison")["items"].as_array().unwrap().len(), 2);
        // what is kept for the bridge only stays out
        assert!(one.get("runs").is_none() && one.get("steers").is_none());
    }

    #[tokio::test]
    async fn kept_on_disk_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert(
            "maison".into(),
            crate::config::AgentConfig {
                name: "maison".into(),
                hermes_url: "http://127.0.0.1:9".into(),
                hermes_key: "x".into(),
                ..Default::default()
            },
        );
        let shared = SharedConfig::new(config.clone());
        let hermes = HermesClient::new(reqwest::Client::new());
        let hub = Arc::new(RunHub::new(hermes.clone(), None, 60, None));
        let queues = Queues::new(shared.clone(), hermes.clone(), hub.clone());
        let agent = config.agents["maison"].clone();
        queues.add(&agent, "s1", "  puis range  ", Some("r1"), false, Sent::default()).unwrap();
        queues.add(&agent, "s1", "et appelle", None, true, Sent::default()).unwrap();
        let data = queues.get("maison").snapshot("maison");
        assert_eq!(data["items"][0]["text"], "et appelle");
        assert_eq!(data["items"][1]["text"], "puis range");
        let path = dir.path().join("queue").join("maison.json");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        // read again by another bridge (a restart)
        let again = Queues::new(shared, hermes, hub);
        let q = again.get("maison");
        assert_eq!(q.items.len(), 2);
        assert_eq!(q.runs.get("s1").map(String::as_str), Some("r1"));
        assert_eq!(q.version, 2);
        for i in 2..ITEMS_MAX {
            again.add(&agent, "s1", &format!("m{i}"), None, false, Sent::default()).unwrap();
        }
        assert_eq!(again.add(&agent, "s1", "one more", None, false, Sent::default()).unwrap_err(), "full");
    }
}

// -- independent review of fix-brake-network (27/11): red tests on 1d4df2027, kept as tests ------------------------------
#[cfg(test)]
mod review_fix_brake_network {
    use super::*;

    /// B1. Words added during a turn the brake stopped: one the turn took (« Écris aussi à Paul », carried by `carry`)
    /// and one it never took (« Et trouve des gants », Hermes' `pending_steer`, brought back by `run_ended` on the
    /// rescue turn's end). `carry` puts the first in front, then `run_ended` puts the later words in front of it: the
    /// person's words start in the wrong order (the later first).
    #[tokio::test]
    async fn words_taken_and_words_never_taken_start_in_the_order_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert(
            "maison".into(),
            crate::config::AgentConfig {
                name: "maison".into(),
                hermes_url: "http://127.0.0.1:9".into(),
                hermes_key: "x".into(),
                ..Default::default()
            },
        );
        let shared = SharedConfig::new(config.clone());
        let hermes = HermesClient::new(reqwest::Client::new());
        let hub = Arc::new(RunHub::new(hermes.clone(), None, 60, None));
        let queues = Queues::new(shared, hermes, hub);
        let agent = config.agents["maison"].clone();
        let (taken, never) = ("Écris aussi à Paul", "Et trouve des gants");
        queues.update_quiet("maison", |q| {
            q.steers.push(Steer { run_id: "r1".into(), text: taken.into(), client_id: Some("c1".into()) });
            q.steers.push(Steer { run_id: "r1".into(), text: never.into(), client_id: Some("c2".into()) });
            (true, ())
        });
        let marie = crate::family_thread::Author { household: "marie".into(), name: "Marie".into() };
        queues.update_quiet("maison", |q| {
            let text = crate::family_thread::framed(&marie, "Et mardi ?");
            q.steers.push(Steer { run_id: "r9".into(), text, client_id: Some("c9".into()) });
            (true, ())
        });
        assert!(queues.carry(&agent, "s9", "r9", None));
        let hers = queues.get("maison").items.remove(0);
        assert_eq!((hers.text.as_str(), hers.by), ("Et mardi ?", Some(marie.to_value())));
        assert!(hers.input.unwrap().as_str().unwrap().contains("[Marie, a member of the family"));
        queues.update_quiet("maison", |q| { q.items.clear(); (true, ()) });
        // runs.rs `loop_rescue`: carried after the rescue turn, then the end (the rescue's, with the pending words)
        assert!(queues.carry(&agent, "s1", "r1", Some(never)));
        queues.run_ended("maison", "r1", Some("s1"), "run.completed", Some(never), None);
        let texts: Vec<String> = queues.get("maison").items.iter().map(|i| i.text.clone()).collect();
        assert_eq!(texts, [taken, never], "the words in the order the person wrote them");
    }
}
