//! Conversations owned by the bridge (docs/conversations.md): one stable thread id per conversation of an agent,
//! whatever Hermes does with titles and session ids; a thread is a chain of Hermes sessions (its segments: Hermes
//! goes on in a child session after compressing a long conversation); one timeline the apps draw, with stable item
//! ids, the Boîte's messages and what is still pending (the run going on, the queue, approvals).
//!
//! ```text
//! GET  /v1/threads?agent=[&include_hidden=1]                    {threads: [Thread]}
//! GET  /v1/threads?kind=room                                    {threads: [room thread]} (rooms.rs)
//! GET  /v1/threads/resolve?agent=&session_id= | &c=             {thread, tip}
//! GET  /v1/threads/events[?agent=&thread=]                      SSE: thread, notification, read, share; `thread`: on screen
//! GET  /v1/threads/{thread}[?agent=]                            Thread with its segments (`main` needs agent)
//! PATCH /v1/threads/{thread} {title, agent?}                    renamed
//! DELETE /v1/threads/{thread}[?agent=]                          its sessions deleted (the main thread stays, empty)
//! POST /v1/threads/{thread}/segments {session_id, agent?}       a session appended (migrations)
//! GET  /v1/threads/{thread}/timeline?agent=&limit=&before=&after=&around=&before_count=&after_count=
//! GET  /v1/threads/{thread}/items/{item}
//! GET  /v1/threads/{thread}/attachments/{attachment}
//! POST /v1/threads/{thread}/messages {client_id, text, attachments?…}   the person's message (send.rs)
//! POST /v1/threads/{thread}/stop                                        the turn going on stopped, and its tasks
//! GET  /v1/threads/{thread}/sends/{client_id}?agent=                    a sent message until its reply (follow.rs)
//! ```
//!
//! A shared agent's (`agent=<agent>__<household>`): the list and timeline pages relayed to the owner's bridge
//! (agent_shares.rs).
//!
//! Tables in bridge.db (store.rs): `threads`, `thread_segments`, `thread_sends`. Reads Hermes through
//! [`source::Source`]: the agent's `state.db` (no call to Hermes) or its API (cached).
//!
//! No Python counterpart.

pub(crate) mod bubbles;
pub mod follow;
pub(crate) mod eyes;
mod instant;
pub(crate) mod activation;
pub(crate) mod lab;
mod lab_cache;
pub(crate) mod lab_clock;
mod lab_history;
mod lab_legacy;
#[cfg(test)]
mod lab_scope_tests;
pub(crate) mod reach;
#[cfg(test)]
mod reach_mixed_tests;
#[cfg(test)]
mod reach_tests;
pub mod layout;
pub mod long_texts;
pub mod send;
pub mod source;
pub mod timeline;
#[cfg(test)]
mod timeline_guard;

use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as UrlPath, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Digest;
use tokio::sync::broadcast;

use crate::app::AppState;
use crate::config::{AgentConfig, SharedConfig};
use crate::hermes::HermesClient;
use crate::store::{iso, utcnow, Store};
use crate::web::{self, ApiResult, FieldError, HttpError, Json, QueryMap, Validate};
use lab_legacy::LegacyRead;
use reach::{Reach, FIRST_ROWS};
use source::{ApiCache, Session, Source};
use timeline::{Item, Want};

/// The title Hermes' Bot Mode gives the agent's permanent conversation: the one constant of the bridge for it (peers.rs
/// keeps Hermes' peer-protocol own). Read to adopt an existing place's main conversation (docs/conversations.md §8),
/// given to the main session the bridge makes (welcome.rs, agents_admin.rs); a thread's identity never depends on it.
pub const LEGACY_MAIN_TITLE: &str = "Bot Chat";
/// A record naming each agent's main session (`{agent: session_id}`), written by a migration that moves the person's
/// conversation to another session (botchat-v0225): read before any title.
pub const MAIN_HINTS: &str = "main-sessions.json";
pub const LIMIT_DEFAULT: usize = 50;
pub const LIMIT_MAX: usize = 500;
/// Sessions read when listing or adopting.
const LISTED: usize = 200;

/// A thread as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub id: String,
    pub agent: String,
    pub kind: String,
    pub title: Option<String>,
    pub origin: Value,
    pub hidden: bool,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl Thread {
    fn of(row: &crate::store::Row) -> Thread {
        let s = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Thread {
            id: s("id"),
            agent: s("agent"),
            kind: s("kind"),
            title: row.get("title").and_then(Value::as_str).map(str::to_string),
            origin: row
                .get("origin")
                .and_then(Value::as_str)
                .and_then(|o| serde_json::from_str(o).ok())
                .unwrap_or(Value::Null),
            hidden: row.get("hidden").and_then(Value::as_i64).unwrap_or(0) != 0,
            version: row.get("version").and_then(Value::as_i64).unwrap_or(0),
            created_at: s("created_at"),
            updated_at: s("updated_at"),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "agent": self.agent, "kind": self.kind, "title": self.title, "hidden": self.hidden,
               "origin": self.origin, "version": self.version, "created_at": self.created_at,
               "updated_at": self.updated_at})
    }
}

/// A segment of a thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub session_id: String,
    pub position: u32,
    pub linked: String,
}

type Param = rusqlite::types::Value;

fn text(v: &str) -> Param {
    Param::Text(v.to_string())
}

/// `t_` + 26 characters, sortable by creation time.
pub fn new_id(prefix: &str) -> String {
    let millis = chrono::Utc::now().timestamp_millis().max(0) as u64;
    format!("{prefix}{millis:013x}{}", &crate::py::uuid4_hex()[..13])
}

/// The legacy main title (case and spaces aside).
fn titled_main(session: &Session) -> bool {
    session.title.as_deref().map(str::trim).is_some_and(|t| t.eq_ignore_ascii_case(LEGACY_MAIN_TITLE))
}

/// C1: Upstream Hermes CLI/TUI/GUI/Desktop interactive conversations carry `local-…` ids with `hidden = false`
/// and interactive sources (`cli`, `tui`, `gui`, `desktop`, `local`, `oneshot`). They are normal visible conversations,
/// NEVER hidden routines!
fn is_hermes_interactive_local(session: &Session) -> bool {
    session.id.starts_with("local-")
        && !session.hidden
        && matches!(
            session.source.as_deref(),
            Some("cli" | "tui" | "gui" | "desktop" | "local" | "oneshot") | None
        )
}

/// A routine's run: `cron_<job>_<date>_<time>`, `source == "cron"`, or a hidden `local-<sha256>` session on v0.22.5
/// that is not a peer's own « Bot Chat » (patch 0021 makes those hidden `local-…` too).
fn routine_session(session: &Session) -> bool {
    if is_hermes_interactive_local(session) {
        return false;
    }
    session.id.starts_with("cron_")
        || session.source.as_deref() == Some("cron")
        || (session.id.starts_with("local-") && !titled_main(session) && session.hidden)
}

/// The background task (its id) whose own conversation `session` is: a task's file names it, or Hermes' title carries
/// the tasks' mark (« 🧩 … », jobs.rs `TITLE_MARK`: a task's file trimmed or lost). None: any other conversation.
fn task_conversation(config: &crate::config::Config, agent: &str, session: &Session) -> Option<Option<String>> {
    if let Some(job) = crate::jobs::task_of_session(config, agent, &session.id) {
        return Some(job.get("id").and_then(Value::as_str).map(str::to_string));
    }
    let marked = session.title.as_deref().map(str::trim_start).is_some_and(|t| t.starts_with(crate::jobs::TITLE_MARK.trim_end()));
    marked.then_some(None)
}

/// The bridge's other work conversations by Hermes' title (design 09/12, Alex: no sub-conversation at all): a routine
/// started by an e-mail or a link (« ⚡ <name> · 2/11 », triggers.rs `session_title`) or a watcher's (« Veilleur : … »
/// and its other languages, watchers.rs `session_title`): their kind of work. None: any other title.
pub fn work_kind(title: Option<&str>) -> Option<&'static str> {
    let title = title?.trim_start();
    if title.starts_with("⚡ ") {
        return Some("trigger");
    }
    const WATCHERS: [&str; 5] = ["Veilleur : ", "Watcher: ", "Wächter: ", "Vigilante: ", "Bewaker: "];
    WATCHERS.iter().any(|w| title.starts_with(w)).then_some("watcher")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    Items,
    /// The owner's own page; true: the messages waiting behind a turn too, the agent's 👀 on them (eyes.rs).
    OwnerPage(bool),
    SyncWindow(bool),
    Attachment,
}

impl Read {
    /// Whether what stands at `place` (and in the long turn's part it opens) is among the sure items, shown or not.
    fn holds(&self, place: (u32, i64)) -> bool {
        let Some((first, last)) = self.items[self.sure.clone()].first().zip(self.items[self.sure.clone()].last()) else { return false };
        (!self.before || (first.pos.0, first.pos.1) < place)
            && (self.to_the_end || (last.pos.0, last.pos.1) > (place.0, place.1.saturating_add(timeline::PART)))
    }
}

/// Items of a conversation, in order.
struct Read {
    items: Vec<Item>,
    /// Those known to be the ones the whole conversation gives, none missing between them.
    sure: std::ops::Range<usize>,
    /// The conversation has items before these.
    before: bool,
    /// They go on to its last one.
    to_the_end: bool,
    /// Its language, when the read may be kept for the next (lab_cache.rs).
    language: Option<String>,
    /// The rows read for them.
    #[cfg_attr(not(test), allow(dead_code))]
    rows: usize,
}

/// The service: the registry, the timelines, the events.
pub struct Threads {
    config: SharedConfig,
    store: Store,
    hermes: HermesClient,
    cache: Arc<ApiCache>,
    lab_readers: Arc<lab_clock::Readers>,
    lab_views: lab_cache::Cache,
    /// One adoption or resolution at a time (two requests never make two threads for one session).
    registry: tokio::sync::Mutex<()>,
    events: broadcast::Sender<(String, String, Value)>,
    /// When each thread's line was last looked at through Hermes' API (its continuations): not again before
    /// `source::TIP_TTL` unless the thread was touched. A store read (state.db) costs Hermes nothing: always.
    checked: std::sync::Mutex<std::collections::HashMap<String, f64>>,
    /// Where the Live calls' records are (live_calls.rs).
    briefs: Option<Arc<crate::live_brief::Briefs>>,
    /// The threads on screen: an app holds `/v1/threads/events?thread=<id>` open (presence: no push for them).
    on_screen: std::sync::Mutex<std::collections::HashMap<String, usize>>,
    /// The agents' queues (msg_queue.rs): a message waiting there shows in `pending.queue`, not as a sent item.
    queued: std::sync::OnceLock<Weak<crate::msg_queue::Queues>>,
    /// The vault: the item a fill of Hermes' named by its handle (vault_line.rs).
    vault: Option<Arc<crate::vault::Vault>>,
}

/// One app showing a thread, for as long as its event stream is open.
pub struct OnScreen {
    threads: Arc<Threads>,
    thread: String,
}

impl Drop for OnScreen {
    fn drop(&mut self) {
        let mut shown = self.threads.on_screen.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = shown.get_mut(&self.thread) {
            *n -= 1;
            if *n == 0 {
                shown.remove(&self.thread);
            }
        }
    }
}

pub fn threads_of(state: &AppState) -> Arc<Threads> {
    state
        .threads
        .get_or_init(|| {
            let mut threads = Threads::new(state.config.clone(), state.store.clone(), state.hermes.clone());
            threads.briefs = Some(state.briefs.clone());
            threads.vault = Some(state.vault.clone());
            let _ = threads.queued.set(Arc::downgrade(&crate::msg_queue::queues_of(state)));
            let threads = Arc::new(threads);
            let _ = state.hub.threads.set(Arc::downgrade(&threads));
            let _ = state.push.threads.set(Arc::downgrade(&threads));
            threads
        })
        .clone()
}

impl Threads {
    pub fn new(config: SharedConfig, store: Store, hermes: HermesClient) -> Threads {
        let (events, _) = broadcast::channel(512);
        Threads {
            config,
            store,
            hermes,
            cache: Arc::default(),
            lab_readers: Arc::default(),
            lab_views: Default::default(),
            registry: tokio::sync::Mutex::new(()),
            events,
            checked: Default::default(),
            briefs: None,
            on_screen: Default::default(),
            queued: Default::default(),
            vault: None,
        }
    }

    /// The thread is on an app's screen (its event stream open): a notification for it is journaled, read, not
    /// pushed.
    pub fn is_on_screen(&self, thread: &str) -> bool {
        self.on_screen.lock().unwrap_or_else(|e| e.into_inner()).contains_key(thread)
    }

    /// The agent's main thread is on an app's screen (a store read, nothing asked of Hermes): read_shares.rs looks at
    /// a shared project thread's viewers sooner while its owner has it open.
    pub async fn main_on_screen(&self, agent: &str) -> bool {
        if self.on_screen.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return false;
        }
        let sql = "SELECT * FROM threads WHERE agent = ? AND kind = 'main'";
        let rows = self.store.run(sql, vec![text(agent)]).await.unwrap_or_default();
        rows.first().map(Thread::of).is_some_and(|main| self.is_on_screen(&main.id))
    }

    pub fn show(self: &Arc<Self>, thread: &str) -> OnScreen {
        *self.on_screen.lock().unwrap_or_else(|e| e.into_inner()).entry(thread.to_string()).or_insert(0) += 1;
        OnScreen { threads: self.clone(), thread: thread.to_string() }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(String, String, Value)> {
        self.events.subscribe()
    }

    /// An event for the apps (`thread`, `notification`, `read`, `share`: a read share's people changed, read_shares.rs).
    pub fn publish(&self, agent: &str, kind: &str, data: Value) {
        let _ = self.events.send((agent.to_string(), kind.to_string(), data));
    }

    pub fn source(&self, agent: &AgentConfig) -> Source {
        let config = self.config.get();
        // A lab-native reader must use the exact database that owns the mutation
        // clock. The API fallback otherwise retains old rows for up to 30 seconds.
        if lab::private_native(&config, &self.hermes, agent) {
            let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&config, agent);
            let path = root.join("state.db");
            if path.is_file() {
                return Source::Db(path);
            }
        }
        Source::of(&config, agent, &self.hermes, &self.cache)
    }

    fn agent(&self, name: &str) -> Option<AgentConfig> {
        self.config.get().agent(Some(name)).cloned()
    }

    // -- registry -------------------------------------------------------------------------------------------------

    pub async fn get(&self, id: &str) -> anyhow::Result<Option<Thread>> {
        let rows = self.store.run("SELECT * FROM threads WHERE id = ?", vec![text(id)]).await?;
        Ok(rows.first().map(Thread::of))
    }

    pub async fn segments(&self, thread: &str) -> anyhow::Result<Vec<Segment>> {
        let rows = self
            .store
            .run(
                "SELECT session_id, position, linked FROM thread_segments WHERE thread_id = ? ORDER BY position",
                vec![text(thread)],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Segment {
                session_id: r["session_id"].as_str().unwrap_or("").to_string(),
                position: r["position"].as_i64().unwrap_or(0) as u32,
                linked: r["linked"].as_str().unwrap_or("").to_string(),
            })
            .collect())
    }

    /// The threads of `agent` whose newest segment was added before `before` (an ISO time, as `added_at`): the
    /// conversations to go on in a new session (agent_shared_memory.rs `fresh_sessions`).
    pub async fn begun_before(&self, agent: &str, before: &str) -> anyhow::Result<Vec<Thread>> {
        let rows = self
            .store
            .run(
                "SELECT t.* FROM threads t WHERE t.agent = ? AND (SELECT MAX(s.added_at) FROM thread_segments s \
                 WHERE s.thread_id = t.id) < ?",
                vec![text(agent), text(before)],
            )
            .await?;
        Ok(rows.iter().map(Thread::of).collect())
    }

    /// The thread holding `session` already (None: none yet, or the store unreadable).
    pub async fn thread_of(&self, agent: &AgentConfig, session: &str) -> Option<Thread> {
        let id = self.thread_of_session(&agent.name, session).await.ok().flatten()?;
        self.get(&id).await.ok().flatten()
    }

    async fn thread_of_session(&self, agent: &str, session: &str) -> anyhow::Result<Option<String>> {
        let rows = self
            .store
            .run(
                "SELECT thread_id FROM thread_segments WHERE agent = ? AND session_id = ?",
                vec![text(agent), text(session)],
            )
            .await?;
        Ok(rows.first().and_then(|r| r["thread_id"].as_str()).map(str::to_string))
    }

    async fn create(
        &self,
        agent: &str,
        kind: &str,
        title: Option<&str>,
        origin: Value,
        hidden: bool,
    ) -> anyhow::Result<Thread> {
        let now = iso(utcnow());
        let id = new_id("t_");
        let origin = if origin.is_null() { Param::Null } else { text(&origin.to_string()) };
        // Hermes' title of an adopted session, a task's conversation « 🧩 <task> »: never its wrapper of a steer
        let title = title.and_then(timeline::title_text).map(|t| text(&t)).unwrap_or(Param::Null);
        self.store
            .run(
                "INSERT INTO threads (id, agent, kind, title, origin, hidden, version, created_at, updated_at) \
                 VALUES (?,?,?,?,?,?,0,?,?)",
                vec![
                    text(&id),
                    text(agent),
                    text(kind),
                    title,
                    origin,
                    Param::Integer(hidden as i64),
                    text(&now),
                    text(&now),
                ],
            )
            .await?;
        Ok(self.get(&id).await?.expect("just inserted"))
    }

    async fn append(&self, agent: &str, thread: &str, session: &str, linked: &str) -> anyhow::Result<()> {
        self.store
            .run(
                "INSERT OR IGNORE INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) \
                 VALUES (?, ?, ?, (SELECT COALESCE(MAX(position) + 1, 0) FROM thread_segments WHERE thread_id = ?), ?, ?)",
                vec![text(agent), text(session), text(thread), text(thread), text(linked), text(&iso(utcnow()))],
            )
            .await?;
        Ok(())
    }

    /// The thread changed: its version grows, the apps are told.
    pub async fn bump(&self, thread: &Thread, reason: &str) -> anyhow::Result<i64> {
        let now = iso(utcnow());
        self.store
            .run(
                "UPDATE threads SET version = version + 1, updated_at = ? WHERE id = ?",
                vec![text(&now), text(&thread.id)],
            )
            .await?;
        let version = self.get(&thread.id).await?.map(|t| t.version).unwrap_or(thread.version + 1);
        self.publish(
            &thread.agent,
            "thread",
            json!({"thread": thread.id, "agent": thread.agent, "version": version, "reason": reason}),
        );
        Ok(version)
    }

    /// A message joined one of the agent's exchanges with another agent (agent_pairs.rs `told`): its main thread, where
    /// the exchanges' lines are, is told (`pair`), so that the apps read the pairs again. None yet (no app ever opened
    /// it): nothing to tell, and none made here.
    pub async fn pair_changed(&self, agent: &str) {
        let sql = "SELECT * FROM threads WHERE agent = ? AND kind = 'main'";
        let main = match self.store.run(sql, vec![text(agent)]).await {
            Ok(rows) => rows.first().map(Thread::of),
            Err(_) => None,
        };
        if let Some(thread) = main {
            if let Err(exc) = self.bump(&thread, "pair").await {
                tracing::warn!(agent = %agent, error = %format!("{exc:#}"), "thread not bumped");
            }
        }
    }

    /// The session's whole line: parents up to the root, continuations down to the tip.
    async fn line_of(&self, source: &Source, session: Session) -> anyhow::Result<Vec<Session>> {
        let mut line = vec![session];
        for _ in 0..64 {
            let first = &line[0];
            let Some(parent_id) = first.parent.clone() else { break };
            match source.session(&parent_id).await? {
                Some(parent) if first.continues(&parent) && !line.iter().any(|s| s.id == parent.id) => {
                    line.insert(0, parent)
                }
                _ => break,
            }
        }
        for _ in 0..64 {
            match source.continuation(line.last().expect("not empty")).await? {
                Some(child) if !line.iter().any(|s| s.id == child.id) => line.push(child),
                _ => break,
            }
        }
        Ok(line)
    }

    /// The session the person's main conversation is in now: a migration's record, else the conversation Hermes'
    /// Bot Mode titled (the newest shown one, then a hidden one).
    async fn main_session(&self, agent: &AgentConfig, source: &Source) -> anyhow::Result<Option<Session>> {
        let hints = std::path::Path::new(&self.config.get().data_dir()).join(MAIN_HINTS);
        let hinted = std::fs::read_to_string(hints)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get(&agent.name).and_then(Value::as_str).map(str::to_string));
        if let Some(id) = hinted {
            if let Some(session) = source.session(&id).await? {
                return Ok(Some(session));
            }
        }
        let titled: Vec<Session> = source
            .sessions(LISTED)
            .await?
            .into_iter()
            // a peer's own « Bot Chat » (patch 0021: a hidden local- session) is never the person's
            .filter(|s| titled_main(s) && !s.id.starts_with("local-"))
            .collect();
        Ok(titled.iter().find(|s| !s.hidden).or(titled.first()).cloned())
    }

    /// The agent's main thread, adopted from its existing conversation (docs/conversations.md §8): the first time, and
    /// again while it has no segment (a new agent before its first conversation, Hermes having moved it aside).
    pub async fn main(&self, agent: &AgentConfig) -> anyhow::Result<Thread> {
        let found = |rows: Vec<crate::store::Row>| rows.first().map(Thread::of);
        let sql = "SELECT * FROM threads WHERE agent = ? AND kind = 'main'";
        if activation::read_only(&agent.name) {
            return found(self.store.run(sql, vec![text(&agent.name)]).await?)
                .ok_or_else(|| anyhow::anyhow!("read-only profile"));
        }
        if let Some(main) = found(self.store.run(sql, vec![text(&agent.name)]).await?) {
            if !self.segments(&main.id).await?.is_empty() {
                return Ok(main);
            }
        }
        let _guard = self.registry.lock().await;
        let existing = found(self.store.run(sql, vec![text(&agent.name)]).await?);
        if let Some(main) = &existing {
            if !self.segments(&main.id).await?.is_empty() {
                return Ok(main.clone());
            }
        }
        let source = self.source(agent);
        if let (Some(main), Source::Api(..)) = (&existing, &source) {
            // an empty main thread looked for through Hermes' API at most every TIP_TTL (a store read is free)
            let (now, key) = (crate::py::time_time(), format!("main:{}", agent.name));
            let mut checked = self.checked.lock().unwrap_or_else(|e| e.into_inner());
            if checked.get(&key).is_some_and(|at| now - at < source::TIP_TTL) {
                return Ok(main.clone());
            }
            checked.insert(key, now);
        }
        // Hermes asleep or down: an error, tried again at the next request (nothing half made)
        let session =
            self.main_session(agent, &source).await.map_err(|e| e.context("main conversation not adopted yet"))?;
        let line = match session {
            Some(s) => self.line_of(&source, s).await?,
            None => Vec::new(),
        };
        // a session another thread holds (adopted as a side one before) moves to the main thread
        for s in &line {
            if let Some(other) = self.thread_of_session(&agent.name, &s.id).await? {
                self.store
                    .run(
                        "DELETE FROM thread_segments WHERE agent = ? AND session_id = ?",
                        vec![text(&agent.name), text(&s.id)],
                    )
                    .await?;
                if self.segments(&other).await?.is_empty() {
                    self.store.run("DELETE FROM threads WHERE id = ?", vec![text(&other)]).await?;
                }
            }
        }
        let thread = match existing {
            Some(main) => main,
            None => self.create(&agent.name, "main", None, Value::Null, false).await?,
        };
        for (i, s) in line.iter().enumerate() {
            self.append(&agent.name, &thread.id, &s.id, if i == 0 { "adopted" } else { "compression" }).await?;
        }
        if !line.is_empty() {
            tracing::info!(agent = %agent.name, thread = %thread.id, segments = line.len(), "main thread adopted");
        }
        Ok(thread)
    }

    /// Every conversation of the agent let go (its Hermes sessions deleted by the caller): their segments, messages sent,
    /// notifications and threads; its main thread keeps its id and starts again empty (family_thread.rs `migrate`).
    pub async fn forget_agent(&self, agent: &str) -> anyhow::Result<()> {
        let _guard = self.registry.lock().await;
        let rows = self.store.run("SELECT * FROM threads WHERE agent = ?", vec![text(agent)]).await?;
        let config = self.config.get();
        if let Some(a) = config.agents.get(agent) {
            long_texts::forget(&self.store, &config, a, None).await?; // their long texts' files with them
        }
        for thread in rows.iter().map(Thread::of) {
            let sessions = self.segments(&thread.id).await?.into_iter().map(|s| s.session_id).collect();
            let of = crate::erase::Conversation { thread: thread.id.clone(), kind: thread.kind.clone(), sessions };
            let gone = crate::erase::Gone::conversation(agent, of);
            crate::erase::rows(&self.store, &gone, false).await?;
            let config = config.clone();
            tokio::task::spawn_blocking(move || crate::erase::files(&config, &gone)).await??;
            self.publish(agent, "thread", json!({"thread": thread.id, "agent": agent, "reason": "deleted"}));
        }
        self.store.forget_agent_turn_times(agent).await?;
        self.cache.forget_agent(agent);
        Ok(())
    }

    /// What is kept in memory of a deleted conversation, or agent (erase.rs).
    pub(crate) fn forget_kept(&self, gone: &crate::erase::Gone) {
        match &gone.of {
            None => {
                self.cache.forget_agent(&gone.agent);
                self.lab_views.forget_agent(&gone.agent);
            }
            Some(of) => {
                of.sessions.iter().for_each(|s| self.cache.forget(&gone.agent, s));
                self.lab_views.forget(&of.thread);
            }
        }
    }

    /// The thread holding a Hermes session (a segment, a continuation of one, or a new thread for a root session).
    pub async fn resolve(&self, agent: &AgentConfig, session_id: &str) -> anyhow::Result<Option<Thread>> {
        let main = self.main(agent).await?;
        if let Some(id) = self.thread_of_session(&agent.name, session_id).await? {
            return self.get(&id).await;
        }
        let _guard = self.registry.lock().await;
        if let Some(id) = self.thread_of_session(&agent.name, session_id).await? {
            return self.get(&id).await;
        }
        let source = self.source(agent);
        let Some(session) = source.session(session_id).await? else { return Ok(None) };
        let line = self.line_of(&source, session.clone()).await?;
        // a line one of whose sessions is known: the rest is appended to that thread
        for s in &line {
            if let Some(id) = self.thread_of_session(&agent.name, &s.id).await? {
                let segments = self.segments(&id).await?;
                for later in line.iter().skip_while(|x| x.id != s.id).skip(1) {
                    if !segments.iter().any(|g| g.session_id == later.id) {
                        self.append(&agent.name, &id, &later.id, "compression").await?;
                    }
                }
                return self.get(&id).await;
            }
        }
        let root = &line[0];
        // the person's conversation appearing while the main thread is still empty: it is the main thread's
        if titled_main(root)
            && !root.hidden
            && !root.id.starts_with("local-")
            && self.segments(&main.id).await?.is_empty()
        {
            for (i, s) in line.iter().enumerate() {
                self.append(&agent.name, &main.id, &s.id, if i == 0 { "adopted" } else { "compression" }).await?;
            }
            return self.get(&main.id).await;
        }
        let task = task_conversation(&self.config.get(), &agent.name, root);
        let (kind, hidden) = if task.is_some() {
            ("task", true) // a background task's own conversation: never one of the person's (design 09/12)
        } else if routine_session(root) || work_kind(root.title.as_deref()).is_some() {
            ("routine", true) // a routine's run, a trigger's or a watcher's own conversation: hidden work
        } else if (root.id.starts_with("local-") && root.hidden) || (titled_main(root) && root.hidden) {
            ("pair", true) // the agents' own conversation (Bot Mode's peers)
        } else {
            ("side", root.hidden)
        };
        let origin = if let Some(job) = task {
            json!({"kind": "task", "job": job})
        } else if let Some(work) = work_kind(root.title.as_deref()).filter(|_| kind == "routine") {
            json!({"kind": work})
        } else if kind == "routine" {
            json!({"kind": "routine", "routine": crate::cronwatch::job_id(&root.id)})
        } else {
            Value::Null
        };
        let thread = self.create(&agent.name, kind, root.title.as_deref(), origin, hidden).await?;
        for (i, s) in line.iter().enumerate() {
            self.append(&agent.name, &thread.id, &s.id, if i == 0 { "root" } else { "compression" }).await?;
        }
        Ok(Some(thread))
    }

    /// A thread by id, or `main` for the agent's, as the person sees it: a background task's own conversation (kind
    /// `task`, design « Tâches sans sous-conversation » 09/12) is the conversation it shows in (`shown_thread`): an old
    /// notification, a link or an app that kept its id opens that one, its message goes there.
    pub async fn named(&self, agent: Option<&AgentConfig>, id: &str) -> ApiResult<(AgentConfig, Thread)> {
        let (agent, thread) = self.named_exact(agent, id).await?;
        if thread.kind != "task" {
            return Ok((agent, thread));
        }
        let first = self.segments(&thread.id).await?.first().map(|s| s.session_id.clone());
        let shown = match first {
            Some(session) => self.shown_thread(&agent, &session).await,
            None => self.main(&agent).await,
        };
        Ok((agent, shown.map_err(unavailable)?))
    }

    /// A thread by id, or `main` for the agent's, itself (renamed, deleted, a segment linked: never through an alias).
    pub async fn named_exact(&self, agent: Option<&AgentConfig>, id: &str) -> ApiResult<(AgentConfig, Thread)> {
        if id == "main" {
            let agent = agent.ok_or_else(|| HttpError::new(422, "agent is required with main"))?;
            return Ok((agent.clone(), self.main(agent).await.map_err(unavailable)?));
        }
        let thread = self.get(id).await?.ok_or_else(HttpError::not_found)?;
        if agent.is_some_and(|a| a.name != thread.agent) {
            return Err(HttpError::not_found());
        }
        let agent = self.agent(&thread.agent).ok_or_else(|| HttpError::new(404, "unknown agent"))?;
        Ok((agent, thread))
    }

    /// Live can be the very first exchange. Give it a durable destination even when the
    /// main thread has no segment yet. A warm-up or a previous call is never a destination.
    pub(crate) async fn live_main_session(&self, agent: &AgentConfig) -> anyhow::Result<String> {
        let main = self.main(agent).await?;
        let _guard = self.registry.lock().await;
        if let Some(tip) = self.line(agent, &main).await?.last() {
            return Ok(tip.session_id.clone());
        }
        let session = self.hermes.create_session(agent, LEGACY_MAIN_TITLE).await?;
        self.append(&agent.name, &main.id, &session, "root").await?;
        self.bump(&main, "segment").await?;
        Ok(session)
    }

    /// The segments, with the continuations Hermes made since (appended).
    pub async fn line(&self, agent: &AgentConfig, thread: &Thread) -> anyhow::Result<Vec<Segment>> {
        let mut segments = self.segments(&thread.id).await?;
        let Some(tip) = segments.last().cloned() else { return Ok(segments) };
        let source = self.source(agent);
        if matches!(source, Source::Api(..)) {
            let now = crate::py::time_time();
            let mut checked = self.checked.lock().unwrap_or_else(|e| e.into_inner());
            if checked.get(&thread.id).is_some_and(|at| now - at < source::TIP_TTL) {
                return Ok(segments);
            }
            checked.insert(thread.id.clone(), now);
        }
        let Some(mut current) = source.session(&tip.session_id).await? else { return Ok(segments) };
        let mut grew = false;
        for _ in 0..16 {
            match source.continuation(&current).await? {
                Some(child) if !segments.iter().any(|s| s.session_id == child.id) => {
                    self.store
                        .run(
                            "DELETE FROM thread_segments WHERE agent = ? AND session_id = ?",
                            vec![text(&agent.name), text(&child.id)],
                        )
                        .await?;
                    self.append(&agent.name, &thread.id, &child.id, "compression").await?;
                    current = child;
                    grew = true;
                }
                _ => break,
            }
        }
        if grew {
            segments = self.segments(&thread.id).await?;
            source.forget(&tip.session_id);
            self.bump(thread, "segment").await?;
        }
        Ok(segments)
    }

    /// A conversation the bridge made for work of its own (a routine's run: routines.rs) adopted as a hidden thread of
    /// `kind`, named `title` (the run's screen says what it is): its id (None: not adopted). A session another thread took first (a list or an event resolving it as a
    /// side one) moves here, so the work never shows in the person's conversations.
    pub async fn adopt(&self, agent: &AgentConfig, session: &str, title: &str, kind: &str, origin: Value) -> Option<String> {
        let _guard = self.registry.lock().await;
        let made = async {
            if let Some(id) = self.thread_of_session(&agent.name, session).await? {
                match self.get(&id).await? {
                    Some(held) if held.kind == kind && held.hidden => return Ok(id),
                    held => {
                        tracing::warn!(agent = %agent.name, session = %session, thread = %id,
                            kind = %held.as_ref().map_or("", |t| t.kind.as_str()), "work conversation taken by another thread: moved");
                        self.store
                            .run("DELETE FROM thread_segments WHERE agent = ? AND session_id = ?",
                                 vec![text(&agent.name), text(session)])
                            .await?;
                        if let Some(held) = held.filter(|t| t.kind != "main") {
                            if self.segments(&held.id).await?.is_empty() {
                                self.store.run("DELETE FROM threads WHERE id = ?", vec![text(&held.id)]).await?;
                            }
                        }
                    }
                }
            }
            let thread = self.create(&agent.name, kind, Some(title).filter(|t| !t.is_empty()), origin, true).await?;
            self.append(&agent.name, &thread.id, session, "root").await?;
            anyhow::Ok(thread.id)
        };
        match made.await {
            Ok(id) => Some(id),
            Err(exc) => {
                tracing::warn!(agent = %agent.name, error = %format!("{exc:#}"), "work conversation not adopted");
                None
            }
        }
    }

    /// The conversation the person sees for `session` (« fil montré », design 09/12): a background task's own
    /// conversation → the one it was asked from (None: the main one); a pair's, a routine's run, any other hidden work
    /// conversation → None (the main one); a person's conversation → itself. Every push, card and journal row of a
    /// session goes there (push.rs `emit`, card_place.rs `report_of`).
    pub async fn shown_session(&self, agent: &AgentConfig, session: &str) -> Option<String> {
        let config = self.config.get();
        if crate::agent_pairs::is_pair_session(&config, &agent.name, session) {
            return None;
        }
        let (name, wanted) = (agent.name.clone(), session.to_string());
        let task = tokio::task::spawn_blocking(move || {
            crate::jobs::tasks(&config).into_iter().find(|j| {
                j.get("agent").and_then(Value::as_str) == Some(name.as_str())
                    && j.get("session_id").and_then(Value::as_str) == Some(wanted.as_str())
            })
        })
        .await
        .ok()
        .flatten();
        if let Some(task) = task {
            return task.get("from_session").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        }
        match self.thread_of(agent, session).await {
            Some(thread) if thread.hidden => None,
            _ => Some(session.to_string()),
        }
    }

    /// The thread the person sees for `session` (`shown_session`; None: the agent's main one).
    pub async fn shown_thread(&self, agent: &AgentConfig, session: &str) -> anyhow::Result<Thread> {
        if let Some(shown) = self.shown_session(agent, session).await {
            if let Some(thread) = self.resolve(agent, &shown).await?.filter(|t| !t.hidden || t.kind == "main") {
                return Ok(thread);
            }
        }
        self.main(agent).await
    }

    /// Once at start (the version that hides them, no compatibility window): the background tasks' conversations
    /// adopted as visible `side` threads before 09/12 (« 🧩 … », or a task's own session) become hidden `task` threads,
    /// the triggers' and watchers' (`work_kind`) hidden `routine` ones (their Boîte lines show in the main conversation,
    /// `boite`), their unread notifications read (but a card still waiting: it shows where the thread reports). Their
    /// cards show in the conversation they report to only (card_place.rs `Place::shows_in`). Each thread's cards are
    /// moved first and it is hidden last, so a stop in between does it again at the next start; the hidden ones' cards
    /// are looked at again at every start (review of 11/12). How many hidden now.
    pub async fn hide_task_threads(&self) -> anyhow::Result<usize> {
        let config = self.config.get();
        let cfg_tasks = config.clone();
        let owned: std::collections::HashMap<(String, String), String> = tokio::task::spawn_blocking(move || {
            crate::jobs::tasks(&cfg_tasks)
                .into_iter()
                .filter_map(|j| {
                    let s = |k: &str| j.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
                    Some(((s("agent")?, s("session_id")?), s("id")?))
                })
                .collect()
        })
        .await?;
        let rows = self
            .store
            .run("SELECT * FROM threads WHERE kind = 'side' OR (hidden = 1 AND kind IN ('task', 'routine'))", vec![])
            .await?;
        // D4: prepare thread list and perform sync disk I/O (`jobs::load`, `card_place::report_moved`) outside
        // `self.registry.lock().await` so startup never stalls other thread operations on disk I/O.
        let mut to_hide: Vec<(String, &'static str, Value)> = Vec::new();
        for thread in rows.iter().map(Thread::of) {
            let segments = self.segments(&thread.id).await?;
            let sessions: Vec<String> = segments.iter().map(|g| g.session_id.clone()).collect();
            let job = segments.iter().find_map(|s| owned.get(&(thread.agent.clone(), s.session_id.clone())).cloned());
            let (kind_origin, is_hidden) = if thread.kind != "side" {
                (None, true)
            } else {
                let marked = thread.title.as_deref().is_some_and(|t| t.starts_with(crate::jobs::TITLE_MARK.trim_end()));
                let work = work_kind(thread.title.as_deref());
                match (job.clone(), marked, work) {
                    (Some(job), _, _) => (Some(("task", json!({"kind": "task", "job": job}))), false),
                    (None, true, _) => (Some(("task", json!({"kind": "task", "job": null}))), false),
                    (None, false, Some(work)) => (Some(("routine", json!({"kind": work}))), false),
                    (None, false, None) => continue,
                }
            };
            // where its cards show: a task's asker, else main; moved first so a stop in between retries cleanly
            let (c, agent_name) = (config.clone(), thread.agent.clone());
            tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let to = job
                    .as_deref()
                    .and_then(|j| crate::jobs::load(&c, j))
                    .and_then(|j| j.get("from_session").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string));
                crate::card_place::report_moved(&c, &agent_name, &sessions, to)?;
                Ok(())
            })
            .await??;
            if !is_hidden {
                if let Some((kind, origin)) = kind_origin {
                    to_hide.push((thread.id, kind, origin));
                }
            }
        }
        let mut changed = 0;
        if !to_hide.is_empty() {
            let _guard = self.registry.lock().await;
            for (thread_id, kind, origin) in to_hide {
                // D4 detail: re-check under lock + guard the UPDATE with `AND kind = 'side'` so a concurrent kind
                // change between the initial SELECT (outside the lock) and now can never be overwritten.
                let still_side = self
                    .store
                    .run("SELECT 1 FROM threads WHERE id = ? AND kind = 'side'", vec![text(&thread_id)])
                    .await?;
                if still_side.is_empty() {
                    continue;
                }
                self.store
                    .run(
                        "UPDATE notifications SET read_at = ? WHERE thread_id = ? AND read_at IS NULL AND type NOT IN \
                         ('approval', 'site', 'login', 'connector', 'secret', 'mail_card', 'question')",
                        vec![text(&iso(utcnow())), text(&thread_id)],
                    )
                    .await?;
                self.store
                    .run(
                        "UPDATE threads SET kind = ?, hidden = 1, origin = ?, updated_at = ? WHERE id = ? AND kind = 'side'",
                        vec![text(kind), text(&origin.to_string()), text(&iso(utcnow())), text(&thread_id)],
                    )
                    .await?;
                changed += 1;
            }
        }
        if changed > 0 {
            tracing::info!(threads = changed, "background tasks', triggers' and watchers' conversations hidden (one conversation per agent)");
        }
        Ok(changed)
    }

    /// Appends a session as the thread's next segment (a migration moving the conversation, a test).
    pub async fn link(&self, agent: &AgentConfig, thread: &Thread, session: &str) -> anyhow::Result<()> {
        let _guard = self.registry.lock().await;
        self.store
            .run(
                "DELETE FROM thread_segments WHERE agent = ? AND session_id = ?",
                vec![text(&agent.name), text(session)],
            )
            .await?;
        let linked = if self.segments(&thread.id).await?.is_empty() { "root" } else { "moved" };
        self.append(&agent.name, &thread.id, session, linked).await?;
        self.bump(thread, "segment").await?;
        Ok(())
    }

    /// Something happened in this session (a run ended, a Boîte message, a notification): its thread's version
    /// grows and the apps are told. Quiet when the session is no thread's yet.
    pub async fn touch(&self, agent: &str, session: Option<&str>, reason: &str) {
        let Some(cfg) = self.agent(agent) else { return };
        let thread = match session.filter(|s| !s.is_empty()) {
            Some(s) => {
                self.source(&cfg).forget(s);
                match self.thread_of_session(agent, s).await {
                    Ok(Some(id)) => self.get(&id).await.ok().flatten(),
                    _ => self.resolve(&cfg, s).await.ok().flatten(),
                }
            }
            None => self.main(&cfg).await.ok(),
        };
        if let Some(thread) = thread {
            self.checked.lock().unwrap_or_else(|e| e.into_inner()).remove(&thread.id);
            if let Err(exc) = self.bump(&thread, reason).await {
                tracing::warn!(agent = %agent, error = %format!("{exc:#}"), "thread not bumped");
            }
        }
    }

    /// The agent's task list in a run of this session changed (steps.rs): the thread's open screens are told, with the
    /// list, without a new version (nothing new to fetch; the stored item comes with the turn's rows). Apps from
    /// before 6/11 skip a hint whose version they hold.
    pub async fn steps_changed(&self, agent: &AgentConfig, session: &str, run_id: &str, steps: Value) {
        let Some(thread) = self.thread_of(agent, session).await else { return };
        self.publish(
            &thread.agent,
            "thread",
            json!({"thread": thread.id, "agent": thread.agent, "version": thread.version, "reason": "steps",
                   "run_id": run_id, "steps": steps}),
        );
    }

    // -- timeline -------------------------------------------------------------------------------------------------

    /// Every item of the thread, in order: its segments' rows, the Boîte's messages among them. For what needs them
    /// all (a deletion, the person's archive): a page or a message is read with `page_items`, `end`, `with_item`.
    pub async fn items(&self, agent: &AgentConfig, thread: &Thread, segments: &[Segment]) -> anyhow::Result<Vec<Item>> {
        Ok(self.read(agent, thread, segments, Projection::Items, Reach::All).await?.items)
    }

    /// The thread's last items: what waits, what was just sent and what answered it.
    async fn end(&self, agent: &AgentConfig, thread: &Thread, segments: &[Segment]) -> anyhow::Result<Vec<Item>> {
        self.back_to(agent, thread, segments, |items| !items.is_empty()).await
    }

    /// The thread's last items, as many as `enough` wants of them.
    async fn back_to(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        enough: impl Fn(&[Item]) -> bool + Send + Sync,
    ) -> anyhow::Result<Vec<Item>> {
        self.widened(agent, thread, segments, Projection::Items, Reach::End(FIRST_ROWS / 4), |read, sure| !read.before || enough(sure)).await
    }

    /// The sure items of the first stretch, from `reach` on, that `enough` takes.
    async fn widened(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        projection: Projection,
        mut reach: Reach,
        enough: impl Fn(&Read, &[Item]) -> bool + Send + Sync,
    ) -> anyhow::Result<Vec<Item>> {
        loop {
            let read = self.read(agent, thread, segments, projection, reach).await?;
            let whole = !read.before && read.to_the_end;
            if whole || enough(&read, &read.items[read.sure.clone()]) {
                return Ok(read.items[read.sure].to_vec());
            }
            reach = reach.more(true, true);
        }
    }

    /// Where each waiting card goes among the thread's items (`timeline::place_waiting`), those of the page's own that its
    /// read can't tell: around the last row written by the time the card was asked.
    async fn place_waiting(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        sure: &Sure,
        rows: &mut [Value],
    ) -> anyhow::Result<()> {
        let end;
        let (items, before) = if sure.to_the_end {
            (&sure.items, sure.before)
        } else {
            end = self.end(agent, thread, segments).await?;
            (&end, true)
        };
        timeline::place_waiting_among(items, rows, before);
        for row in rows.iter_mut().filter(|r| before && r["after"].is_null()) {
            let Some(at) = timeline::asked_at(row) else { continue };
            let start = segments.first().map_or((0, i64::MIN), |s| (s.position, i64::MIN));
            let place = self.place_at(agent, segments, at).await?.unwrap_or(start);
            let placed = |items: &[Item]| {
                let mut one = [row.clone()];
                timeline::place_waiting_among(items, &mut one, true);
                one[0]["after"].is_string()
            };
            let reach = Reach::Around(place, FIRST_ROWS / 4, FIRST_ROWS / 4);
            let items = self.widened(agent, thread, segments, Projection::Items, reach, |read, sure| {
                (read.to_the_end || sure.last().is_some_and(|i| (i.pos.0, i.pos.1) >= place)) && (!read.before || placed(sure))
            }).await?;
            // (nothing found from the start on: among the bridge's own lines there)
            let found = placed(&items);
            timeline::place_waiting_among(&items, std::slice::from_mut(row), found);
        }
        Ok(())
    }

    /// The items the page `want` is cut from, those `keep` takes: as many as it takes for the page to be the one the
    /// whole thread would give. `since`: `keep` takes nothing written before (none: it may).
    pub(crate) async fn page_items(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        want: &Want,
        since: Option<f64>,
        keep: impl Fn(&Item) -> bool,
    ) -> anyhow::Result<Vec<Item>> {
        Ok(self.read_page(agent, thread, segments, Projection::Items, want, since, keep).await?.items)
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_page(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        projection: Projection,
        want: &Want,
        since: Option<f64>,
        keep: impl Fn(&Item) -> bool,
    ) -> anyhow::Result<Read> {
        let last = Want { before: None, after: None, around: None, ..want.clone() };
        let (mut reach, mut wanted) = (Reach::of(want), want);
        let mut place = None;
        if let Some(id) = &want.around {
            match self.place_of(agent, segments, id).await? {
                // (« everything after it »: the rest of the conversation is asked for)
                // (an item made for a long turn's later part: about there)
                Some(at) => (place, reach) = (timeline::part_of(id).is_none().then_some(at), Reach::Around(at, 4 * want.before_count.clamp(25, 200), want.after_count.map_or(1600, |n| 4 * n.clamp(25, 400)))),
                None => wanted = &last, // no such message here: the latest page
            }
        }
        loop {
            let mut read = self.read(agent, thread, segments, projection, reach).await?;
            if let Some(since) = since.filter(|since| read.before && read.items[read.sure.clone()].iter().any(|i| i.at < *since)) {
                // what is older is not hers: nothing of the page is before these
                let first = read.items[read.sure.start].pos;
                read.before = self.source(agent).written_since(segments, (first.0, first.1), since).await?;
            }
            let held = place.is_some_and(|place| read.holds(place));
            // what `keep` leaves out moves the bounds
            let kept = |items: &[Item]| items.iter().filter(|i| keep(i)).count();
            read.sure = kept(&read.items[..read.sure.start])..kept(&read.items[..read.sure.end]);
            if !read.before {
                read.sure.start = 0;
            }
            timeline::keep_only(&mut read.items, &keep);
            if let Some(id) = want.around.as_ref().filter(|_| held) {
                // (taken back since, or not for this reader: known, and shown nowhere)
                if !read.items[read.sure.clone()].iter().any(|i| timeline::is_around(i, id)) {
                    (place, reach, wanted) = (None, Reach::of(&last), &last);
                    continue;
                }
            }
            match timeline::proof(&read.items, read.sure.clone(), wanted, read.before, !read.to_the_end) {
                timeline::Proof::Same => {
                    tracing::debug!(target: "bipbridge::threads", agent = %agent.name, rows = read.rows, items = read.items.len(), "a page read");
                    if reach == Reach::All {
                        tracing::info!(target: "bipbridge::threads", agent = %agent.name, rows = read.rows, "a page read from the whole conversation");
                    }
                    return Ok(read);
                }
                timeline::Proof::Latest => (reach, wanted) = (Reach::of(&last), &last),
                timeline::Proof::More { before, after } => {
                    // everything after a message is asked for: up to the end, once it is not near
                    reach = match reach {
                        Reach::Around(at, back, _) if after && wanted.around.is_some() && wanted.after_count.is_none() => {
                            Reach::Around(at, back, reach::TO_THE_END)
                        }
                        _ => reach.more(before, after),
                    };
                }
            }
        }
    }

    /// The items around `id` (`m_…`, a tool's or an attachment's id beside it), its whole turn with them.
    async fn with_item(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        projection: Projection,
        id: &str,
    ) -> anyhow::Result<Vec<Item>> {
        let around = |at| Reach::Around(at, FIRST_ROWS / 4, FIRST_ROWS / 4);
        // (a message on its way, and a line of the bridge's not known by its id: at the end)
        let known = self.place_of(agent, segments, id).await?;
        let found = |read: &Read, items: &[Item]| {
            known.is_none_or(|place| timeline::part_of(id).is_none() && read.holds(place)) || items.iter().any(|i| i.id == id || i.served_id() == id)
        };
        self.widened(agent, thread, segments, projection, known.map_or(Reach::End(FIRST_ROWS / 4), around), found).await
    }

    /// The items from the message sent as `client_id` to the next thing the person says, or the thread's end
    /// (follow.rs `state_of`). Not stored yet, or not known: the thread's end. A turn longer than a part of it
    /// (timeline.rs `PART`): the message and the end of its turn, where its answer is.
    async fn after_send(&self, agent: &AgentConfig, thread: &Thread, segments: &[Segment], client_id: &str) -> anyhow::Result<Vec<Item>> {
        let sql = "SELECT message_id FROM thread_sends WHERE agent = ? AND client_id = ? COLLATE NOCASE";
        let rows = self.store.run(sql, vec![text(&agent.name), text(client_id)]).await?;
        let stored = rows.first().and_then(|r| r["message_id"].as_str()).filter(|id| !id.is_empty()).map(str::to_string);
        let place = match &stored {
            Some(id) => self.place_of(agent, segments, id).await?,
            None => None,
        };
        let (Some(id), Some(at)) = (stored, place) else { return self.end(agent, thread, segments).await };
        let person = |i: &Item| i.kind() == "message" && i.body.get("role") == Some(&json!("person"));
        let long = std::sync::atomic::AtomicBool::new(false);
        let reach = Reach::Around(at, 0, FIRST_ROWS / 4);
        let items = self
            .widened(agent, thread, segments, Projection::Items, reach, |read, sure| {
                let Some(k) = sure.iter().position(|i| i.id == id) else { return read.holds(at) };
                let over = read.to_the_end || sure[k + 1..].iter().any(person);
                let far = !over && sure.last().is_some_and(|i| i.pos.0 == at.0 && i.pos.1 - at.1 > timeline::PART);
                long.store(far, std::sync::atomic::Ordering::Relaxed);
                over || far
            })
            .await?;
        if !long.into_inner() {
            return Ok(items);
        }
        let mut out: Vec<Item> = items.into_iter().filter(|i| i.id == id).collect();
        let tail = match self.source(agent).next_said(&agent.name, segments, at).await? {
            None => self.end(agent, thread, segments).await?,
            Some(next) => {
                let holds = |_: &Read, items: &[Item]| items.iter().any(|i| (i.pos.0, i.pos.1) == next);
                self.widened(agent, thread, segments, Projection::Items, Reach::Around(next, FIRST_ROWS / 4, FIRST_ROWS / 4), holds).await?
            }
        };
        out.extend(tail.into_iter().filter(|i| (i.pos.0, i.pos.1) > at));
        Ok(out)
    }

    /// Where the last row written by `at` stands.
    async fn place_at(&self, agent: &AgentConfig, segments: &[Segment], at: f64) -> anyhow::Result<Option<(u32, i64)>> {
        let source = self.source(agent);
        for segment in segments.iter().rev() {
            if let Some(order) = source.place_at(&segment.session_id, at).await? {
                return Ok(Some((segment.position, order)));
            }
        }
        Ok(None)
    }

    /// Where to look for an item of these segments; None: it is none of theirs.
    async fn place_of(&self, agent: &AgentConfig, segments: &[Segment], id: &str) -> anyhow::Result<Option<(u32, i64)>> {
        let source = self.source(agent);
        let root = segments.first().map_or((0, i64::MIN), |s| (s.position, i64::MIN));
        match source.place_of(&agent.name, id).await? {
            source::Placed::At(session, order) => {
                let own = segments.iter().find(|s| s.session_id == session).map(|s| s.position);
                return Ok(own.map(|position| match timeline::part_of(id) {
                    Some((segment, far)) if segment == position => (position, order.saturating_add(far)),
                    Some(elsewhere) => elsewhere,
                    None => (position, order),
                }));
            }
            source::Placed::Nowhere => return Ok(None),
            source::Placed::Unknown => {}
        }
        // one of the bridge's own: at its time
        let at = if let Some(report) = id.strip_prefix("o_") {
            let report = report.split('.').next().unwrap_or(report);
            let rows = self.store.run("SELECT created_at FROM outbox WHERE id = ? AND agent = ?", vec![text(report), text(&agent.name)]).await?;
            rows.first().and_then(|r| r["created_at"].as_str()).and_then(|c| crate::store::parse_since(c).ok()).map(|d| d.timestamp_micros() as f64 / 1e6)
        } else if let Some(client) = id.strip_prefix("i_").or(id.strip_prefix("s_")) {
            let sql = "SELECT message_id FROM thread_sends WHERE agent = ? AND client_id = ?";
            let rows = self.store.run(sql, vec![text(&agent.name), text(client)]).await?;
            let message = rows.first().and_then(|r| r["message_id"].as_str());
            return match message.filter(|m| m.starts_with("m_")) {
                Some(message) => Box::pin(self.place_of(agent, segments, message)).await,
                // on its way: at the end
                None => Ok(rows.first().and(segments.last()).filter(|_| message.is_none()).map(|s| (s.position, i64::MAX))),
            };
        } else {
            let kept = self.kept(agent, segments, Some((true, String::new()))).await?;
            let found = kept.iter().find(|i| i.id == id).map(|i| i.at);
            if found.is_none() {
                // a card of the Carnet goes under a turn of its own segment, its last one when others were written before it
                let Some((at, session)) = crate::notebook::forget::card_at(&self.config.get(), id) else { return Ok(None) };
                let Some(own) = segments.iter().find(|s| s.session_id == session) else { return Ok(None) };
                let place = self.place_at(agent, segments, at + 1.0).await?.unwrap_or(root);
                return Ok(Some(if place.0 > own.position { (own.position, i64::MAX) } else { place }));
            }
            found
        };
        let Some(at) = at else { return Ok(None) };
        Ok(Some(self.place_at(agent, segments, at).await?.unwrap_or(root)))
    }

    fn read<'a>(
        &'a self,
        agent: &'a AgentConfig,
        thread: &'a Thread,
        segments: &'a [Segment],
        projection: Projection,
        reach: Reach,
    ) -> futures::future::BoxFuture<'a, anyhow::Result<Read>> {
        Box::pin(self.read_now(agent, thread, segments, projection, reach))
    }

    async fn read_now(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        projection: Projection,
        reach: Reach,
    ) -> anyhow::Result<Read> {
        // A native turn may finish while we read its rows. Capture the attempt before that read.
        let active = if matches!(projection, Projection::OwnerPage(_) | Projection::SyncWindow(_))
            && thread.kind == "main" && !thread.hidden && lab::enabled()
        {
            self.queued.get().and_then(Weak::upgrade)
                .and_then(|q| q.running_run(&agent.name, &segments.last()?.session_id))
                .filter(|_| lab::private_native(&self.config.get(), &self.hermes, agent))
        } else {
            None
        };
        let source = self.source(agent);
        let queued: Vec<String> = self.queued.get().and_then(Weak::upgrade).map_or_else(Vec::new, |q| {
            q.get(&agent.name).items.into_iter().filter_map(|i| i.client_id).collect()
        });
        self.match_sends(agent, thread, segments, &source, &queued).await?;
        let found = source.find(&agent.name, segments, reach).await?;
        let (before, to_the_end) = (found.before, !found.after);
        let mut items = Vec::new();
        let mut going = found.going;
        let mut seen = timeline::Stretch::default();
        // Tool decorations, vault records and subagents have independent
        // sources. They must go through the ordinary projection on every read.
        let mut reusable = matches!(projection, Projection::SyncWindow(_)) && matches!(source, Source::Db(_)) && !before && to_the_end
            && found.parts.iter().flat_map(|(_, part)| part.rows.iter()).all(|r| {
                matches!(r.role.as_str(), "user" | "assistant")
                    && r.tool_calls.as_ref().is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            });
        let rows = found.parts.iter().map(|(_, part)| part.rows.len()).sum();
        for (n, part) in &found.parts {
            let segment = &segments[*n];
            going.next_segment();
            items.extend(timeline::segment_part(
                &agent.name, segment.position, &segment.session_id, &part.rows, &part.places, part.first, &part.skip, &mut going, &mut seen,
            ));
        }
        drop(found.parts);
        let edges: HashSet<String> = seen.edges.iter().cloned().collect();
        let clock = timeline::Clock::of(&seen.times, found.until);
        // what falls at other times than these is not among these items
        let times = (if before { clock.first() } else { f64::NEG_INFINITY }, found.until);
        clock.set(&mut items);
        with_services(&self.config.get(), &agent.name, &mut items);
        let lang = crate::handback::language_of(&self.config.get(), agent);
        crate::steps::fold(&mut items, &lang);
        // Hermes' own halt stored as the reply (« I stopped retrying… »): its plain line (hermes_halts.rs)
        crate::hermes_halts::fold(&mut items, &lang);
        // a turn that read the app's help: the button opening its screen, right under the reply (open_screen.rs)
        crate::open_screen::with_open_screens(&mut items);
        self.with_vault_lines(agent, &mut items);
        crate::pay_line::with_pay_lines(&mut items, &crate::pay_line::recorded_for(&self.config.get(), &agent.name));
        with_carnet_lines(&self.config.get(), agent, &mut items);
        // a run without the person that had nothing to tell (« [SILENT] », or outside main the code word translated):
        // no reply; the code word beside real words: those words only (27/11: every conversation, main included)
        timeline::quiet(&mut items, thread.kind == "main");
        let mut extra = self.boite(agent, thread, segments, times).await?;
        // Shared feeds, family reads, agent history and attachment routes
        // all use Items or Attachment. Only local app pages opt in.
        let owner = matches!(projection, Projection::OwnerPage(_) | Projection::SyncWindow(_))
            .then(|| (thread.kind == "main", lang.clone()));
        extra.extend(self.kept(agent, segments, owner).await?);
        extra.retain(|i| i.at >= times.0 && i.at < times.1);
        reusable = reusable && extra.is_empty();
        let mut items = timeline::merge(items, extra);
        // a family agent's common conversation shows the messages waiting there among its items too (each with who
        // wrote it), besides the queue (family_thread.rs)
        let common = crate::family_thread::is_common(&self.config.get(), &agent.name);
        let queued = if common { Vec::new() } else { queued };
        reusable = reusable && queued.is_empty();
        let shown: Vec<String> = match (self.queued.get().and_then(Weak::upgrade), segments.last()) {
            (Some(q), Some(tip)) if matches!(projection, Projection::OwnerPage(true) | Projection::SyncWindow(true)) => {
                q.get(&agent.name).waiting_with_eyes(&tip.session_id)
            }
            _ => Vec::new(),
        };
        let sending = to_the_end.then_some(send::Sending { queued: &queued, shown: &shown, active: active.as_deref(), before, source: &source });
        self.with_sends(agent, thread, &mut items, sending).await?;
        self.with_instant(agent, thread, &mut items, &queued, times).await?;
        self.with_files(agent, thread, &mut items).await?;
        let late = self.with_took(agent, &mut items, times).await?;
        clock.unset(&mut items);
        timeline::mark_parts(&mut items);
        timeline::join_parts(&mut items);
        // Detect pages before filtering: a missing page can reappear with no SQL write.
        reusable = reusable && !items.iter().any(|item| {
            item.body.get("attachments").and_then(Value::as_array).into_iter().flatten().any(|a| {
                a.get("path").and_then(Value::as_str).is_some_and(|p| p.starts_with(crate::pages::PREFIX))
            })
        });
        with_maps_once(self.config.get(), agent, &mut items).await;
        without_missing_pages(self.config.get(), &mut items).await;
        // Only JSON responses expose sizes. A redirect or a photo still needs
        // all the attachment merging, filtering and renumbering above.
        if projection != Projection::Attachment {
            with_document_sizes(self.config.get(), agent, &mut items).await;
        }
        let edge = |i: &Item| edges.contains(&i.id) || i.body.contains_key(timeline::CUT);
        // (the first turn read may be due a card of the one before: sure from the next)
        let head = items.iter().position(|i| i.row != 0).map_or(items.len(), |k| k + 1);
        let start = if before { items[head..].iter().position(edge).map_or(items.len(), |k| head + k) } else { 0 };
        // (the turn whose end is not read: up to its start)
        let read = late.map_or(items.len(), |k| k + 1);
        let end = if to_the_end { items.len() } else { items[..read].iter().rposition(edge).unwrap_or(0) };
        Ok(Read { sure: start.min(end)..end, items, before, to_the_end, language: reusable.then_some(lang), rows })
    }

    /// Where a long turn's time went (turn_status.rs `took`, kept by the run hub): on its last reply, for the apps'
    /// line under it (« 4 min 10 · surtout sncf-connect.com »). Only the segments of this page.
    /// `times`: the items are those between these times only. Some: the first of these whose turn may end later than the
    /// items read, with a later reply.
    async fn with_took(&self, agent: &AgentConfig, items: &mut [Item], times: (f64, f64)) -> anyhow::Result<Option<usize>> {
        let segments: HashSet<&str> = items.iter().map(|i| i.segment.as_str()).filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return Ok(None);
        }
        let marks = vec!["?"; segments.len()].join(",");
        let sql = format!(
            "SELECT session_id, started, ended, took FROM turn_times WHERE agent = ? AND session_id IN ({marks}) \
             AND ended >= ? AND started <= ? ORDER BY run_id"
        );
        let mut params = vec![text(&agent.name)];
        params.extend(segments.iter().map(|s| text(s)));
        params.extend([Param::Real(times.0 - 5.0), Param::Real(times.1)]);
        let rows = self.store.run(&sql, params).await?;
        let turns: Vec<(String, f64, f64, Value)> = rows
            .iter()
            .filter_map(|r| {
                let took = r["took"].as_str().and_then(|t| serde_json::from_str(t).ok())?;
                Some((r["session_id"].as_str()?.to_string(), r["started"].as_f64()?, r["ended"].as_f64()?, took))
            })
            .collect();
        let found: Vec<(&str, f64, bool)> = items
            .iter()
            .map(|i| {
                let agent_says = i.kind() == "message"
                    && i.body.get("role").and_then(Value::as_str) == Some("agent")
                    && !crate::instant_reply::is_instant(&i.body);
                (i.segment.as_str(), i.at, agent_says)
            })
            .collect();
        let mut late = None;
        for (turn, (i, took)) in crate::turn_status::place_took(&found, &turns) {
            if turns[turn].2 + 5.0 >= times.1 {
                late = late.min(Some(i)).or(Some(i));
            }
            items[i].body.insert("took".into(), took);
        }
        Ok(late)
    }

    /// Under each turn in which the vault typed a password, its line « Rempli par le coffre sur … » (vault_line.rs),
    /// before the Carnet's: from the bridge's record of its fills, and Hermes' own fills of one of this agent's logins
    /// kept for that host.
    fn with_vault_lines(&self, agent: &AgentConfig, items: &mut Vec<Item>) {
        let config = self.config.get();
        let lang = crate::handback::language_of(&config, agent);
        let recorded = crate::vault_line::recorded_for(&config, &agent.name);
        let mut known: Option<Vec<crate::vault::Item>> = None;
        crate::vault_line::with_vault_lines(items, &lang, &recorded, |handle, host| {
            let all = known.get_or_insert_with(|| self.vault.as_ref().and_then(|v| v.try_items().ok()).unwrap_or_default());
            all.iter()
                .filter(|i| i.kind == "login" && i.agents.get(&agent.name).is_some_and(|h| h == handle))
                .find(|i| i.origin.as_deref().and_then(crate::vault_match::site_of).is_some_and(|s| s.host == host))
                .map(|i| i.id.clone())
        });
    }

    /// The rows of `sql` (its parameters `who`) whose `column` is one of `ids`, asked for some at a time.
    async fn about(&self, sql: &str, who: [&str; 2], column: &str, mut ids: Vec<String>) -> anyhow::Result<Vec<crate::store::Row>> {
        ids.sort();
        ids.dedup();
        let mut out = Vec::new();
        for some in ids.chunks(400) {
            let sql = format!("{sql} AND {column} IN ({})", vec!["?"; some.len()].join(","));
            out.extend(self.store.run(&sql, who.into_iter().chain(some.iter().map(String::as_str)).map(text).collect()).await?);
        }
        Ok(out)
    }

    /// The files kept for the agent's messages (`attach`): added to those its `MEDIA:` lines give, stale ones left
    /// out, numbered after them.
    async fn with_files(&self, agent: &AgentConfig, thread: &Thread, items: &mut [Item]) -> anyhow::Result<()> {
        let sql = "SELECT message_id, files FROM thread_files WHERE agent = ? AND thread_id = ?";
        let who = [agent.name.as_str(), thread.id.as_str()];
        let messages = items.iter().filter(|i| i.kind() == "message").map(|i| i.id.clone()).collect();
        for row in &self.about(sql, who, "message_id", messages).await? {
            let Some(item) = items.iter_mut().find(|i| row["message_id"].as_str() == Some(i.id.as_str())) else { continue };
            let Some(Value::Array(kept)) = row["files"].as_str().and_then(|f| serde_json::from_str(f).ok()) else { continue };
            let mut atts = match item.body.get("attachments") {
                Some(Value::Array(own)) => own.clone(),
                _ => Vec::new(),
            };
            for a in kept {
                if a["stale"] == json!(true) {
                    atts.retain(|o| o["path"] != a["path"]);
                } else if !atts.iter().any(|o| o["path"] == a["path"]) {
                    atts.push(a);
                }
            }
            for (n, a) in atts.iter_mut().enumerate() {
                a["id"] = json!(format!("{}.a{n}", item.id));
            }
            if atts.is_empty() {
                item.body.remove("attachments");
            } else {
                item.body.insert("attachments".into(), Value::Array(atts));
            }
        }
        Ok(())
    }

    /// Files a background turn made (background_turn.rs), attached to the agent's message `message` whatever its words
    /// say: the timeline gives them as its attachments (`kind` from the path, as a `MEDIA:` line's).
    pub async fn attach(&self, agent: &AgentConfig, thread: &str, message: &str, files: &[String]) -> bool {
        self.attach_with(agent, thread, message, files, &[]).await
    }

    /// [`Self::attach`], and the `MEDIA:` lines of `stale` files left out of the message's attachments (an older
    /// podcast's path the model wrote from memory, an earlier version of a file it made again: made_files.rs).
    pub async fn attach_with(
        &self,
        agent: &AgentConfig,
        thread: &str,
        message: &str,
        files: &[String],
        stale: &[String],
    ) -> bool {
        let mut atts: Vec<Value> = files.iter().map(|p| timeline::file_attachment(p, None)).collect();
        atts.extend(stale.iter().map(|p| json!({"path": p, "stale": true})));
        // A direct handover and the later handback can each bring files. Merge by path
        // inside SQLite so both orders (and a repeated delivery) keep one copy of each.
        let sql = if self.hermes.is_rust_agent(agent) {
            "INSERT INTO thread_files (agent, message_id, thread_id, files, created_at) VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT (agent, message_id) DO UPDATE SET files = ( \
               SELECT json_group_array(json(value)) FROM ( \
                 SELECT value FROM json_each(thread_files.files) \
                 UNION ALL SELECT value FROM json_each(excluded.files) AS incoming \
                 WHERE NOT EXISTS (SELECT 1 FROM json_each(thread_files.files) AS previous \
                                   WHERE previous.value->>'path' = incoming.value->>'path') \
               ) \
             ) WHERE thread_files.thread_id = excluded.thread_id"
        } else {
            "INSERT INTO thread_files (agent, message_id, thread_id, files, created_at) VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT (agent, message_id) DO UPDATE SET files = excluded.files"
        };
        let params = vec![text(&agent.name), text(message), text(thread), text(&Value::Array(atts).to_string()),
                          text(&iso(utcnow()))];
        // Retry only the idempotent write, never the model or a tool call.
        let result = match self.store.run_count(sql, params.clone()).await {
            Err(_) if self.hermes.is_rust_agent(agent) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                self.store.run_count(sql, params).await
            }
            result => result,
        };
        match result {
            Ok(count) => count == 1,
            Err(exc) => {
                tracing::warn!(agent = %agent.name, error = %format!("{exc:#}"), "files not attached to their message");
                false
            }
        }
    }

    /// The Boîte's messages that belong to this thread: tagged with one of its sessions; for the main thread also
    /// those tagged with nothing or with a routine's run (a report without a conversation of its own).
    /// `times`: those between these times only.
    async fn boite(
        &self,
        agent: &AgentConfig,
        thread: &Thread,
        segments: &[Segment],
        times: (f64, f64),
    ) -> anyhow::Result<Vec<Item>> {
        let when = |at: f64, none: &str| chrono::DateTime::from_timestamp(at as i64, 0).map_or(none.to_string(), iso);
        let rows = self
            .store
            .run("SELECT id, title, text, created_at, session_id, audio_path, attachments FROM outbox WHERE agent = ? \
                  AND created_at >= ? AND created_at <= ? ORDER BY created_at",
                 vec![text(&agent.name), text(&when(times.0 - 1.0, "")), text(&when(times.1 + 1.0, "~"))])
            .await?;
        let sessions: HashSet<&str> = segments.iter().map(|s| s.session_id.as_str()).collect();
        let mut out = Vec::new();
        for row in &rows {
            let session = row["session_id"].as_str().filter(|s| !s.is_empty());
            let mine = match session {
                Some(s) if sessions.contains(s) => true,
                Some(s) if thread.kind == "main" => {
                    // a report tagged with a routine's run (no conversation of its own) or a session Hermes forgot
                    let holder = match self.thread_of_session(&agent.name, s).await? {
                        Some(id) => self.get(&id).await?,
                        None => self.resolve(agent, s).await.unwrap_or(None),
                    };
                    holder.is_none_or(|h| h.kind == "routine")
                }
                None => thread.kind == "main",
                _ => false,
            };
            if !mine {
                continue;
            }
            let id = format!("o_{}", row["id"].as_str().unwrap_or(""));
            let at = row["created_at"]
                .as_str()
                .and_then(|c| crate::store::parse_since(c).ok())
                .map(|d| d.timestamp_micros() as f64 / 1e6)
                .unwrap_or(0.0);
            let (words, mut attachments) = timeline::visible(row["text"].as_str().unwrap_or(""), &id, 0);
            if let Some(Value::Array(kept)) = row["attachments"].as_str().and_then(|a| serde_json::from_str(a).ok()) {
                attachments.extend(kept);
            }
            for (n, a) in attachments.iter_mut().enumerate() {
                a["id"] = json!(format!("{id}.a{n}"));
            }
            let mut body = json!({"kind": "boite", "text": words, "title": row["title"], "attachments": attachments,
                                  "boite": {"outbox_id": row["id"], "audio": !row["audio_path"].is_null()}});
            if let Some(said) = row["text"].as_str().and_then(|t| crate::spoken::split(t).1) {
                body["spoken"] = json!(said); // its hidden spoken version (spoken.rs), for « Écouter »
            }
            out.push(Item {
                id,
                pos: (0, 0, 0),
                at,
                turn: String::new(),
                segment: session.unwrap_or("").to_string(),
                row: 0,
                body: body.as_object().cloned().unwrap_or_default(),
            });
        }
        Ok(out)
    }

    /// What the bridge keeps for the thread besides Hermes: the approvals answered (approvals_log.rs: Hermes' history
    /// has none) and the Live calls' records (live_calls.rs), each an item at its time.
    async fn kept(&self, agent: &AgentConfig, segments: &[Segment], owner: Option<(bool, String)>) -> anyhow::Result<Vec<Item>> {
        let (config, name) = (self.config.get(), agent.name.clone());
        let sessions: Vec<String> = segments.iter().map(|s| s.session_id.clone()).collect();
        let calls = self.briefs.as_ref().map(|b| crate::live_calls::LiveCalls::of(b));
        let found = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            if let Some((main, lang)) = owner {
                for (id, at, segment, text) in crate::card_place::owner_notices(&config, &name, &sessions, main, &lang) {
                    let mut body = serde_json::Map::new();
                    body.insert("kind".into(), json!("notice"));
                    body.insert("notice".into(), json!({"code": "card_unconfirmed", "text": text}));
                    out.push((id, at, segment, body));
                }
            }
            for session in &sessions {
                for entry in crate::approvals_log::list(&config, &name, Some(session)) {
                    if !answered_line_shown(&entry) {
                        continue;
                    }
                    let at = entry.get("at").and_then(Value::as_f64).unwrap_or(0.0);
                    let key = (entry.get("run_id").and_then(Value::as_str).unwrap_or(""),
                               entry.get("request_id").and_then(Value::as_str).unwrap_or(""));
                    let mut body = serde_json::Map::new();
                    body.insert("kind".into(), json!("approval"));
                    body.insert("approval".into(), json!({
                        "run_id": entry.get("run_id"), "request_id": entry.get("request_id"), "command": entry.get("command"),
                        "description": entry.get("description"), "topic": entry.get("topic"),
                        "choice": entry.get("choice"), "state": "answered"}));
                    // the sentence the card showed, for its line (« Accordé · <it> »)
                    if let (Some(said), Some(Value::Object(a))) = (answered_sentence(&entry), body.get_mut("approval")) {
                        a.insert("bip_summary".into(), json!(said));
                    }
                    // what the answer did (a space card's « 230 Mo libérés »): the line under it
                    if let (Some(result), Some(Value::Object(a))) =
                        (entry.get("result").filter(|r| r.is_string()), body.get_mut("approval"))
                    {
                        a.insert("result".into(), result.clone());
                    }
                    // a plan's offer shown on its card: the apps 1.1 draw its answer there (plans/offers.rs `pill_views`)
                    if let (Some(plan), Some(Value::Object(a))) =
                        (entry.get("pill_of").filter(|p| p.is_string()), body.get_mut("approval"))
                    {
                        a.insert("pill_of".into(), plan.clone());
                    }
                    out.push((answered_id(Some(key.0), Some(key.1)), at, session.clone(), body));
                }
                for record in calls.as_ref().map(|c| c.records(&name, session)).unwrap_or_default() {
                    let Some(id) = record.get("id").and_then(Value::as_str).map(str::to_string) else { continue };
                    let at = record.get("started_at").and_then(Value::as_f64).unwrap_or(0.0);
                    let mut call = record.clone();
                    if let Some(m) = call.as_object_mut() {
                        m.remove("recapped");
                    }
                    let mut body = serde_json::Map::new();
                    body.insert("kind".into(), json!("call"));
                    body.insert("call".into(), call);
                    out.push((format!("c_{id}"), at, session.clone(), body));
                }
            }
            out
        })
        .await?;
        Ok(found
            .into_iter()
            .map(|(id, at, segment, body)| Item { id, pos: (0, 0, 0), at, turn: String::new(), segment, row: 0, body })
            .collect())
    }

    /// A native answer is committed before the terminal event. Check the original session
    /// and profile even if the visible conversation has since acquired a newer segment.
    /// Only a legacy Hermes run needs the polling and text fallback.
    pub async fn find_message(
        &self,
        agent: &AgentConfig,
        session: &str,
        run: Option<&str>,
        words: Option<&str>,
        wait: f64,
    ) -> Option<(String, String)> {
        let thread = self.resolve(agent, session).await.ok().flatten()?;
        if thread.agent != agent.name {
            return None;
        }
        if self.hermes.is_rust_agent(agent) {
            let rt = self.hermes.rust_runtime()?;
            let (uid, _) = rt.stored_reply(agent, session, run?).await.ok()??;
            return Some((thread.id, format!("m_{uid}")));
        }
        let wanted = words.map(|w| timeline::visible(w, "x", 0).0).filter(|w| !w.is_empty());
        let head: Option<String> = wanted.as_ref().map(|w| w.chars().take(40).collect());
        let deadline = std::time::Instant::now() + Duration::from_secs_f64(wait.max(0.0));
        loop {
            let segments = self.line(agent, &thread).await.ok()?;
            if let Some(tip) = segments.last() {
                self.source(agent).forget(&tip.session_id);
            }
            if let Ok(items) = self.end(agent, &thread, &segments).await {
                let found = items
                    .iter()
                    .rev()
                    .filter(|i| i.kind() == "message" && i.body.get("role") == Some(&json!("agent")))
                    .filter(|i| !crate::instant_reply::is_instant(&i.body))
                    .find(|i| match (&wanted, &head) {
                        (Some(w), Some(h)) => i.text() == w || i.text().starts_with(h.as_str()),
                        _ => true,
                    });
                if let Some(item) = found {
                    return Some((thread.id.clone(), item.id.clone()));
                }
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
}

/// The item an approval (or a question) becomes once answered: the same id while it waits (`pending`), so a card is
/// one row on every device, answered in place.
pub fn answered_id(run_id: Option<&str>, request_id: Option<&str>) -> String {
    let key = format!("{}/{}", run_id.unwrap_or(""), request_id.unwrap_or(""));
    format!("a_{}", &hex::encode(sha2::Sha256::digest(key.as_bytes()))[..24])
}

/// Hermes not reachable while adopting: the apps try again (503), nothing half made.
fn unavailable(exc: anyhow::Error) -> HttpError {
    tracing::warn!(error = %format!("{exc:#}"), "thread not available");
    HttpError::new(503, "the agent's conversations can't be read right now")
}

// -- routes -----------------------------------------------------------------------------------------------------------

/// A shared agent's (`<agent>__<household>`): relayed to the owner's bridge (agent_shares.rs).
async fn shared(state: &AppState, q: &QueryMap, what: &str) -> Option<ApiResult<Response>> {
    let agent = q.get("agent")?;
    crate::agent_shares::relay_thread(state, agent, what, q).await
}

fn agent_param(state: &AppState, q: &QueryMap) -> ApiResult<Option<AgentConfig>> {
    agent_param_of(state, q.get("agent"))
}

fn number(q: &QueryMap, key: &str, default: usize) -> ApiResult<usize> {
    match q.get(key) {
        None | Some("") => Ok(default),
        Some(v) => v.parse::<usize>().map_err(|_| HttpError::new(422, format!("{key}: a number"))),
    }
}

/// The thread as served, with its tip, segments and last message.
async fn served(threads: &Threads, agent: &AgentConfig, thread: &Thread, with_segments: bool) -> anyhow::Result<Value> {
    let cached = if thread.kind == "main"
        && !thread.hidden
        && thread.agent == agent.name
        && lab::private_native(&threads.config.get(), &threads.hermes, agent)
    {
        let stamp = lab_clock::read(threads, agent).await.ok();
        stamp.and_then(|s| threads.lab_views.find(threads, thread, &s))
    } else {
        None
    };
    let segments = match cached {
        Some(view) => view.segments.clone(),
        None => threads.line(agent, thread).await?,
    };
    let mut out = thread.to_json();
    out["tip"] = json!(segments.last().map(|s| s.session_id.clone()));
    if with_segments {
        out["segments"] =
            json!(segments.iter().map(|s| json!({"session_id": s.session_id, "linked": s.linked})).collect::<Vec<_>>());
    }
    out["unread"] = json!(crate::notifications::unread_in(&threads.store, &thread.id).await.unwrap_or(0));
    Ok(out)
}

/// A room as a thread, the room itself under `room` and its unread replies.
async fn room_served(state: &AppState, room: &crate::rooms::Room) -> Value {
    let mut out = crate::rooms::thread_view(room);
    out["room"] = crate::rooms::room_view(&state.config(), room, Some(&*state.hub));
    out["unread"] = json!(crate::notifications::unread_in(&state.store, &crate::rooms::thread_id(&room.id)).await.unwrap_or(0));
    out
}

async fn list(State(state): State<AppState>, q: QueryMap) -> ApiResult<Response> {
    if q.get("kind") == Some("room") {
        let mut out = Vec::new();
        for room in crate::rooms::all(&state.config()) {
            out.push(room_served(&state, &room).await);
        }
        return Ok(web::ok(json!({"threads": out})));
    }
    if let Some(relayed) = shared(&state, &q, "").await {
        return relayed;
    }
    let agent = agent_param(&state, &q)?.ok_or_else(|| HttpError::new(422, "agent is required"))?;
    let include_hidden = q.get("include_hidden").is_some_and(|v| v == "1" || v == "true");
    Ok(web::ok(json!({"threads": listed(&state, &agent, include_hidden).await?})))
}

/// The agent's conversations as `GET /v1/threads` lists them (the main one first, then the last active), each with
/// its tip, `last_active` and `unread`; also what a relative reads of a personal shared agent (agent_feed.rs).
pub async fn listed(state: &AppState, agent: &AgentConfig, include_hidden: bool) -> ApiResult<Vec<Value>> {
    let agent = agent.clone();
    let threads = threads_of(state);
    let main = threads.main(&agent).await.map_err(unavailable)?;
    if crate::family_thread::is_common(&state.config(), &agent.name) {
        // a family agent: its one conversation, the family's (family_thread.rs)
        let mut v = served(&threads, &agent, &main, false).await.map_err(unavailable)?;
        v["kind"] = json!("family");
        return Ok(vec![v]);
    }
    // every session Hermes keeps (not only the last 200): each root one is a thread (adopted at first sight)
    let sessions = threads.source(&agent).all_sessions().await.map_err(unavailable)?;
    let mut last_active: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    for session in &sessions {
        let thread = match threads.thread_of_session(&agent.name, &session.id).await? {
            Some(id) => threads.get(&id).await?,
            None if session.parent.is_none() => threads.resolve(&agent, &session.id).await?,
            None => None,
        };
        if let Some(t) = thread {
            let entry = last_active.entry(t.id).or_insert(0.0);
            *entry = entry.max(session.last_active);
        }
    }
    let rows = threads.store.run("SELECT * FROM threads WHERE agent = ?", vec![text(&agent.name)]).await?;
    // only what Hermes still keeps (a Live call's throwaway session, a deleted conversation: gone from the list)
    let mut all: Vec<Thread> = rows
        .iter()
        .map(Thread::of)
        .filter(|t| (include_hidden || !t.hidden) && (t.id == main.id || last_active.contains_key(&t.id)))
        .collect();
    all.sort_by(|a, b| {
        let key = |t: &Thread| (t.id != main.id, -last_active.get(&t.id).copied().unwrap_or(0.0) as i64);
        key(a).cmp(&key(b))
    });
    let mut out = Vec::new();
    for t in &all {
        let mut v = t.to_json();
        let segs = threads.segments(&t.id).await?;
        v["tip"] = json!(segs.last().map(|s| s.session_id.clone()));
        v["last_active"] = json!(last_active.get(&t.id));
        v["unread"] = json!(crate::notifications::unread_in(&threads.store, &t.id).await.unwrap_or(0));
        out.push(v);
    }
    Ok(out)
}

async fn one(State(state): State<AppState>, UrlPath(id): UrlPath<String>, q: QueryMap) -> ApiResult<Response> {
    if crate::rooms::of_thread(&id).is_some() {
        return Ok(web::ok(room_served(&state, &room_of(&state, &id)?).await));
    }
    let threads = threads_of(&state);
    let (agent, thread) = threads.named(agent_param(&state, &q)?.as_ref(), &id).await?;
    Ok(web::ok(served(&threads, &agent, &thread, true).await.map_err(unavailable)?))
}

async fn resolve(State(state): State<AppState>, q: QueryMap) -> ApiResult<Response> {
    let agent = agent_param(&state, &q)?.ok_or_else(|| HttpError::new(422, "agent is required"))?;
    let threads = threads_of(&state);
    let thread = match (q.get("session_id").filter(|s| !s.is_empty()), q.get("c").filter(|s| !s.is_empty())) {
        (Some(session), _) => {
            let found = threads.resolve(&agent, session).await.map_err(unavailable)?.ok_or_else(HttpError::not_found)?;
            // a background task's own conversation: the one it shows in (an old notification's `session_id`)
            if found.kind == "task" {
                threads.shown_thread(&agent, session).await.map_err(unavailable)?
            } else {
                found
            }
        }
        (None, Some(c)) => threads.named(Some(&agent), c).await?.1,
        _ => return Err(HttpError::new(422, "session_id or c is required")),
    };
    let out = served(&threads, &agent, &thread, true).await.map_err(unavailable)?;
    let tip = out["tip"].clone();
    Ok(web::ok(json!({"thread": out, "tip": tip})))
}

#[derive(Debug, Clone, Deserialize)]
pub struct LinkBody {
    pub session_id: String,
    #[serde(default)]
    pub agent: Option<String>,
}

impl Validate for LinkBody {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        if !crate::app::SESSION_ID.is_match(&self.session_id) {
            errors.push(FieldError::new(
                "value_error",
                vec![json!("body"), json!("session_id")],
                "invalid session id",
                json!(self.session_id),
            ));
        }
    }
}

async fn link(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<LinkBody>,
) -> ApiResult<Response> {
    let threads = threads_of(&state);
    let (agent, thread) = threads.named_exact(agent_param_of(&state, body.agent.as_deref())?.as_ref(), &id).await?;
    activation::check(&agent.name)?;
    threads.link(&agent, &thread, &body.session_id).await?;
    let thread = threads.get(&thread.id).await?.unwrap_or(thread);
    Ok(web::ok(served(&threads, &agent, &thread, true).await.map_err(unavailable)?))
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThreadPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
}

impl Validate for ThreadPatch {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        if self.title.as_ref().is_some_and(|t| t.chars().count() > 200) {
            errors.push(FieldError::new(
                "too_long",
                vec![json!("body"), json!("title")],
                "200 characters at most",
                Value::Null,
            ));
        }
    }
}

/// Renames a thread: the bridge's title (the main thread's Hermes session keeps its own, Bot Mode reads it).
async fn rename(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<ThreadPatch>,
) -> ApiResult<Response> {
    let threads = threads_of(&state);
    let (agent, thread) = threads.named_exact(agent_param_of(&state, body.agent.as_deref())?.as_ref(), &id).await?;
    activation::check(&agent.name)?;
    let title = body.title.as_deref().map(str::trim).filter(|t| !t.is_empty());
    threads
        .store
        .run(
            "UPDATE threads SET title = ? WHERE id = ?",
            vec![title.map(text).unwrap_or(Param::Null), text(&thread.id)],
        )
        .await?;
    if thread.kind != "main" {
        // the Historique's other readers (Hermes' own list, an older tool) see the same name
        if let (Some(tip), Some(t)) = (threads.segments(&thread.id).await?.last(), title) {
            let mut fields = serde_json::Map::new();
            fields.insert("title".into(), json!(t));
            let _ = threads.hermes.update_session(&agent, &tip.session_id, fields).await;
        }
    }
    let thread = threads.get(&thread.id).await?.unwrap_or(thread);
    threads.bump(&thread, "title").await?;
    let thread = threads.get(&thread.id).await?.unwrap_or(thread);
    Ok(web::ok(served(&threads, &agent, &thread, true).await.map_err(unavailable)?))
}

/// How long a deletion waits for the turn it stopped to end (a tool call ends first): past it, refused (409), nothing
/// deleted.
const DELETE_WAIT: Duration = Duration::from_secs(20);

/// Deletes a thread: its Hermes sessions and its journal rows. The main thread keeps its id and starts again empty
/// (its next conversation becomes its first segment).
async fn delete_thread(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    q: QueryMap,
) -> ApiResult<Response> {
    if let Some(relayed) = shared(&state, &q, &format!("{id}:delete")).await {
        return relayed;
    }
    let threads = threads_of(&state);
    let (agent, thread) = threads.named_exact(agent_param(&state, &q)?.as_ref(), &id).await?;
    activation::check(&agent.name)?;
    if thread.kind == "main" && crate::family_thread::is_common(&state.config(), &agent.name) {
        return Err(HttpError::new(409, "the family's conversation is everyone's: it can't be deleted"));
    }
    let _lab = if lab::scope(&state, &agent, &thread) {
        let guard = lab::gate(&agent.name).await;
        lab::writable_profile(&state, &agent).await?;
        Some(guard)
    } else {
        None
    };
    // A turn going on in it (a reply being written, or one just stopped and still ending): stopped as the person's Stop
    // stops it, and its end waited for. Hermes deletes no session a turn still holds (v0.23.1: 409
    // `session_active_turn`). 07/12, measured on the real Hermes: « stop » then delete at once was refused, the
    // stopped turn wrote its cut reply a moment later, and the conversation stayed, cut reply in it (J03 follow-ups).
    let deadline = tokio::time::Instant::now() + DELETE_WAIT;
    let held: Vec<String> = threads.segments(&thread.id).await?.into_iter().map(|s| s.session_id).collect();
    for run in held.iter().filter_map(|s| state.hub.session_run(&agent.name, s)) {
        state.hub.withdraw_restart(&agent.name, &run);
        state.hub.ask_stop(&agent.name, &run);
        if let Err(exc) = state.hermes.stop_run(&agent, &run).await {
            tracing::info!(agent = %agent.name, run_id = %run, error = %exc, "deletion: turn not stopped (over?)");
        }
    }
    let running = |s: &String| state.hub.session_run(&agent.name, s).is_some();
    while held.iter().any(running) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _guard = threads.registry.lock().await;
    let segments = threads.segments(&thread.id).await?;
    let sessions: Vec<String> = segments.iter().map(|s| s.session_id.clone()).collect();
    let deleted = if _lab.is_some() {
        Some(
            threads
                .items(&agent, &thread, &segments)
                .await
                .map_err(unavailable)?
                .into_iter()
                // a report of the Boîte that is not of these sessions stays in the main conversation
                .filter(|item| !item.id.starts_with("o_") || sessions.contains(&item.segment))
                .map(|item| item.id)
                .collect(),
        )
    } else {
        None
    };
    for segment in &segments {
        loop {
            match threads.hermes.delete_session(&agent, &segment.session_id).await {
                Ok(()) | Err(crate::hermes::HermesError::Http { status: 404, .. }) => break,
                // its turn's end not quite written yet (Hermes frees the session right after)
                Err(crate::hermes::HermesError::Http { status: 409, .. }) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(crate::hermes::HermesError::Http { status: 409, .. }) => {
                    let still = "a reply is still ending in this conversation: try again in a moment";
                    return Err(HttpError::new(409, still));
                }
                Err(exc) => {
                    return Err(HttpError::new(502, format!("Hermes refused the deletion: {}", exc.type_name())));
                }
            }
        }
        threads.source(&agent).forget(&segment.session_id);
    }
    if let Some(ids) = deleted {
        lab::deleted(&state.store, &thread, ids).await?;
    }
    // every word of it: the one list, a deleted agent's too (erase.rs). Its messages of the Boîte with it: they came
    // back in the main conversation (21/12); so did its messages sent and never stored, as « Pas envoyé » (6/11)
    let (config, name, of) = (state.config(), agent.name.clone(), sessions.clone());
    let hidden = tokio::task::spawn_blocking(move || crate::erase::hidden_sessions(&config, &name, &of))
        .await
        .map_err(anyhow::Error::from)?;
    let of = crate::erase::Conversation { thread: thread.id.clone(), kind: thread.kind.clone(), sessions };
    crate::erase::conversation(&state, &crate::erase::Gone::conversation(&agent.name, of), hidden).await?;
    threads.publish(&agent.name, "thread", json!({"thread": thread.id, "agent": agent.name, "reason": "deleted"}));
    tracing::info!(agent = %agent.name, thread = %thread.id, kind = %thread.kind, "thread deleted");
    Ok(web::no_content())
}

/// A timeline request's page (`limit`, `before`, `after`, `around`, `before_count`, `after_count`).
pub fn want_of(q: &QueryMap) -> ApiResult<Want> {
    Ok(Want {
        chosen: q.get("limit").is_none_or(|v| v.is_empty()),
        limit: number(q, "limit", LIMIT_DEFAULT)?.clamp(1, LIMIT_MAX),
        before: q.get("before").filter(|v| !v.is_empty()).map(str::to_string),
        after: q.get("after").filter(|v| !v.is_empty()).map(str::to_string),
        join_id: q.get("join_id").filter(|v| !v.is_empty()).map(str::to_string),
        around: q.get("around").filter(|v| !v.is_empty()).map(str::to_string),
        before_count: number(q, "before_count", 20)?.min(LIMIT_MAX),
        after_count: match q.get("after_count") {
            None | Some("") | Some("all") if q.get("reply_react") == Some("1") => Some(20),
            None | Some("") | Some("all") => None,
            Some(_) if q.get("reply_react") == Some("1") => Some(number(q, "after_count", 0)?.min(LIMIT_MAX)),
            Some(_) => Some(number(q, "after_count", 0)?),
        },
    })
}

async fn timeline_route(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    q: QueryMap,
) -> ApiResult<Response> {
    if crate::rooms::of_thread(&id).is_some() {
        let room = room_of(&state, &id)?;
        let modern = q.get("reply_react") == Some("1");
        return Ok(web::ok(crate::rooms::bubble_page(
            &state.config(),
            &room,
            Some(&*state.hub),
            &want_of(&q)?,
            modern,
        )));
    }
    if let Some(relayed) = shared(&state, &q, &format!("{id}/timeline")).await {
        return relayed;
    }
    read_page(state, id, q, false).await
}

async fn changes_route(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    q: QueryMap,
) -> ApiResult<Response> {
    if q.pairs.iter().any(|(key, _)| !matches!(key.as_str(), "agent" | "since" | "tz" | "compact")) {
        return Err(HttpError::new(422, "Not a paged timeline"));
    }
    if crate::rooms::of_thread(&id).is_some()
        || q.get("agent").is_some_and(|a| crate::agent_shares::is_shared_with_me(&state.config(), a))
    {
        return Err(HttpError::not_found());
    }
    read_page(state, id, q, true).await
}

async fn read_page(state: AppState, id: String, q: QueryMap, sync: bool) -> ApiResult<Response> {
    let mut target = lab_legacy::Target::default();
    // a turn going on wrote between two of the page's reads: again, a little after its burst of writes. Refused, the
    // iPhone says « Ton ordinateur a eu un souci » over a conversation that is fine
    for tried in 0..6u32 {
        match local_page(&state, &id, &q, sync, &mut target).await {
            Err(e) if e.code == Some("lab_snapshot_changed") => tokio::time::sleep(Duration::from_millis(10 << tried)).await,
            result => return result,
        }
    }
    Err(HttpError::new(503, "The conversation is changing. Please retry."))
}

async fn local_page(
    state: &AppState,
    id: &str,
    q: &QueryMap,
    sync: bool,
    target: &mut lab_legacy::Target,
) -> ApiResult<Response> {
    let threads = threads_of(state);
    let (agent, thread) = if sync {
        lab::named(state, agent_param(state, q)?.as_ref(), id).await?
    } else {
        threads.named(agent_param(state, q)?.as_ref(), id).await?
    };
    let _guard = if sync {
        Some(lab::gate(&agent.name).await)
    } else {
        None
    };
    let mut want = want_of(q)?;
    if sync {
        want.chosen = false;
        want.limit = 80;
    }
    // the day dividers where the phone is (`tz`, its IANA zone), else where the person said they live
    let zone =
        q.get("tz").and_then(crate::dates::parse_zone).unwrap_or_else(|| crate::dates::load(&state.config()).zone());
    let modern = sync || q.get("reply_react") == Some("1");
    let capable = !thread.hidden && !crate::family_thread::is_common(&state.config(), &agent.name);
    // Legacy pages use the ordinary projection, including the original tip
    // rows. Only /changes needs a history proof or a reusable window.
    let legacy = if sync { None } else { LegacyRead::begin(state, &threads, &agent, &thread).await };
    target.check(legacy.as_ref())?;
    let stamp = if sync { Some(lab_clock::read(&threads, &agent).await?) } else { None };
    let since = q.get("since");
    let compact = q.get("compact") == Some("1");
    let mut cached = stamp.as_ref().and_then(|s| threads.lab_views.find(&threads, &thread, s));
    if let Some(view) = &cached {
        if !view.current(state, &threads, &agent).await {
            cached = None;
        } else if let Some(window) = view.for_zone(zone.name()) {
            let stamp = stamp.as_ref().unwrap();
            let answer = lab::changes(&state.store, &thread, window, stamp.clone(), since).await?;
            return Ok(web::ok(lab::compact(answer, compact, since)));
        }
    }
    let mut sure = Sure::default();
    let (thread, segments, items, to_the_end, language) = if let Some(view) = &cached {
        (thread, view.segments.clone(), view.items.clone(), true, Some(view.language.clone()))
    } else {
        let segments = threads.line(&agent, &thread).await.map_err(unavailable)?;
        let thread = threads.get(&thread.id).await?.unwrap_or(thread);
        let waiting = capable && modern;
        let projection = if sync { Projection::SyncWindow(waiting) } else { Projection::OwnerPage(waiting) };
        let read = threads
            .read_page(&agent, &thread, &segments, projection, &want, None, |_| true)
            .await
            .map_err(unavailable)?;
        sure = Sure { items: read.items[read.sure.clone()].to_vec(), before: read.before, to_the_end: read.to_the_end };
        (thread, segments, read.items, read.to_the_end, read.language)
    };
    let mut candidate = stamp.as_ref().and_then(|s| {
        lab_cache::View::candidate(&threads, &agent, &thread, s, &segments, &items, language)
    });
    let mut items = items;
    if thread.kind == "main" && crate::family_thread::is_common(&state.config(), &agent.name) {
        // who wrote each message of the family's conversation, the frames taken off (family_thread.rs)
        let former = crate::family_thread::Former::of(&state.config(), &agent.name);
        crate::family_thread::with_by(&mut items, crate::family_thread::CREATOR, &state.households.name(), &former);
    }
    let days = timeline::days(&items, zone);
    let Waiting { tip, mut approvals, mut questions, run } = waiting_here(state, &agent, &thread, &segments, &items).await;
    for rows in [&mut approvals, &mut questions].into_iter().filter(|rows| !rows.is_empty()) {
        threads.place_waiting(&agent, &thread, &segments, &sure, rows).await.map_err(unavailable)?;
    }
    // (the turn going on is the last one: not among an older page's items)
    let (mut page, open) = conversation_page(items, &want, &days, run.as_ref().map(|r| r.1).filter(|_| to_the_end));
    if capable {
        bubbles::decorate(state, &thread, &mut page.items, modern, None).await?;
    }
    if let (true, Some(tip)) = (capable && modern, tip.as_deref()) {
        eyes::put(state, &agent.name, tip, &mut page.items);
    }
    let queue =
        tip.as_deref().map(|t| crate::msg_queue::queues_of(state).get(&agent.name).snapshot_of(&agent.name, t));
    let mut out_thread = thread.to_json();
    out_thread["tip"] = json!(tip);
    // `started`: the working line's clock on every phone, also on one that reopens the conversation mid-turn
    let run = run.map(|(r, started)| json!({"run_id": r, "status": "running", "started": started}));
    let config = state.config();
    // the background tasks launched from here still under way (its stop stops them, jobs.rs `launched_from`): the
    // apps keep the stop button while it is above 0, after the turn too (review of bridge-work-1-2, 29/11)
    let (tasks, launched) = {
        let (c, name, main) = (config.clone(), agent.name.clone(), thread.kind == "main");
        let sessions: Vec<String> = segments.iter().map(|s| s.session_id.clone()).collect();
        tokio::task::spawn_blocking(move || {
            let all = crate::jobs::launched_all(&c, &name, &sessions, main);
            (crate::jobs::launched_from(&c, &name, &sessions, main).len(), all)
        })
        .await
        .unwrap_or_default()
    };
    // the work going on in the background from here, during which the apps show the agent working as during a turn
    // (bg_work.rs): its tasks, and the sub-agents Hermes runs for it
    let now = crate::py::time_time();
    let subagents = match tip.as_deref() {
        // Cached projections contain no tool rows, hence no dispatched subagents.
        Some(tip) if cached.is_none() => threads
            .source(&agent)
            .dispatches(tip, now - crate::bg_work::SUBAGENT_MAX)
            .await
            .map(|rows| crate::bg_work::subagents(&rows, now))
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    crate::bg_work::saw(&agent.name, &thread.id, subagents.len(), now);
    let background = crate::bg_work::entries(&launched, &subagents, &agent.name, now);
    let showing_offer = approvals.iter().any(|a| a.get("bip_offer").is_some());
    let pending = json!({"run": run, "queue": queue, "tasks": tasks, "background": background,
                         "approvals": approvals, "questions": questions});
    let common = crate::family_thread::is_common(&config, &agent.name) && thread.kind == "main";
    let mut pending = pending;
    if common {
        // the family's conversation: whose turn goes on, whose cards (only their writer answers, family_thread.rs)
        out_thread["kind"] = json!("family");
        crate::family_thread::pending_by(&config, &agent.name, &state.households.name(), crate::family_thread::CREATOR, &mut pending);
    }
    let mut answer = page.answer(out_thread, thread.version, pending, q.get("debug").is_some_and(|d| d == "1"));
    if capable && modern {
        answer["reply_react"] = json!(1);
    }
    answer["layout"] = json!({"open": open});
    if common {
        crate::family_thread::own_urls(&agent.name, &mut answer);
    }
    if let Some(stamp) = stamp {
        if lab_clock::read(&threads, &agent).await? != stamp {
            return Err(lab::changed());
        }
        answer["version"] = json!(stamp.version());
        if !lab::scope(state, &agent, &thread) {
            return Err(HttpError::not_found());
        }
        let observed = stamp.reusable();
        let window = Arc::new(lab::Window::project(answer, zone.name()).map_err(unavailable)?);
        answer = lab::changes(&state.store, &thread, window.clone(), stamp, since).await?;
        if observed && lab_cache::idle(window.pending()) {
            if let Some(view) = &mut candidate {
                view.window = Some(window);
            }
            answer = lab::compact(answer, compact, since);
        } else {
            candidate = None;
        }
        if let Some(view) = candidate {
            threads.lab_views.remember(view);
        }
    } else if let Some(read) = legacy {
        let blocked = read.page(state, &threads, &agent).await?;
        answer["read_only"] = json!(blocked);
        answer["thread"]["read_only"] = json!(blocked);
    } else if lab::scope(state, &agent, &thread) {
        // Scope changed while resolving the line. Start again with its own clocks.
        return Err(lab::changed());
    }
    if showing_offer {
        crate::beta_measures::note(&config, |f| f.proposal_shown = true);
    }
    Ok(web::ok(answer))
}

/// The page a relative reads of a personal agent shared with her (agent_feed.rs): the conversation's items `keep`
/// takes (the owner's words and the agent's replies since the share), laid out as `timeline_route` does, no card,
/// the reply being written as `pending.run` (`status` "writing"), `thread.read_only`.
pub async fn read_only_page(
    state: &AppState,
    agent: &AgentConfig,
    thread: &Thread,
    want: &Want,
    from: f64,
) -> ApiResult<Value> {
    let threads = threads_of(state);
    let segments = threads.line(agent, thread).await.map_err(unavailable)?;
    let thread = threads.get(&thread.id).await?.unwrap_or_else(|| thread.clone());
    let items = threads.page_items(agent, &thread, &segments, want, Some(from), |i| crate::agent_feed::readable(i, from)).await.map_err(unavailable)?;
    let days = timeline::days(&items, crate::dates::load(&state.config()).zone());
    let tip = segments.last().map(|s| s.session_id.clone());
    let run = tip.as_deref().and_then(|t| state.hub.session_run_since(&agent.name, t));
    let (mut page, open) = conversation_page(items, want, &days, run.as_ref().map(|r| r.1));
    bubbles::decorate(state, &thread, &mut page.items, true, Some(from)).await?;
    let mut out_thread = thread.to_json();
    out_thread["tip"] = json!(tip);
    out_thread["read_only"] = json!(true);
    let run = run.map(|(r, started)| json!({"run_id": r, "status": "writing", "started": started}));
    let pending = json!({"run": run, "approvals": [], "questions": []});
    let mut answer = page.answer(out_thread, thread.version, pending, false);
    answer["reply_react"] = json!(1);
    answer["layout"] = json!({"open": open});
    Ok(answer)
}

/// Every item of a conversation, for the person's archive (data_export).
pub async fn items_of(state: &AppState, agent: &AgentConfig, thread: &Thread) -> ApiResult<Vec<Item>> {
    let threads = threads_of(state);
    let segments = threads.line(agent, thread).await.map_err(unavailable)?;
    threads.items(agent, thread, &segments).await.map_err(unavailable)
}

/// A conversation's last items, as many as `enough` wants (instant_reply.rs: what was said just before).
pub async fn last_items(
    state: &AppState,
    agent: &AgentConfig,
    thread: &Thread,
    enough: impl Fn(&[Item]) -> bool + Send + Sync,
) -> ApiResult<Vec<Item>> {
    let threads = threads_of(state);
    let segments = threads.line(agent, thread).await.map_err(unavailable)?;
    threads.back_to(agent, thread, &segments, enough).await.map_err(unavailable)
}

/// A conversation's items from the message sent as `client_id` on.
pub async fn sent_items(state: &AppState, agent: &AgentConfig, thread: &Thread, client_id: &str) -> ApiResult<Vec<Item>> {
    let threads = threads_of(state);
    let segments = threads.line(agent, thread).await.map_err(unavailable)?;
    threads.after_send(agent, thread, &segments, client_id).await.map_err(unavailable)
}

/// A conversation's items around `id` (agent_feed.rs: the message whose attachment a relative opens).
pub async fn items_around(state: &AppState, agent: &AgentConfig, thread: &Thread, id: &str) -> ApiResult<Vec<Item>> {
    let threads = threads_of(state);
    let segments = threads.line(agent, thread).await.map_err(unavailable)?;
    threads.with_item(agent, thread, &segments, Projection::Items, id).await.map_err(unavailable)
}

/// A conversation's page as `timeline_route` serves it, and its `layout.open`: the items `want` asks for among the
/// thread's (`items`), dated (`days`, of the whole thread). `run_started` is the active turn's start on the bridge clock.
/// Pure: the guard (`timeline_guard.rs`) reads every small conversation every way through it (7/11: a page built here
/// was a 500 that neither the unit tests nor the black-box suite had asked for).
fn conversation_page(
    mut items: Vec<Item>,
    want: &Want,
    days: &[Option<(chrono::NaiveDate, bool)>],
    run_started: Option<f64>,
) -> (timeline::Page, Option<String>) {
    let running = run_started.is_some();
    // Drop lost replies before paging so they cannot displace real rows or enter a changes cursor.
    let gone = timeline::lost_lines(&items, run_started);
    let kept_days: Vec<Option<(chrono::NaiveDate, bool)>>;
    let days = if gone.is_empty() {
        days
    } else {
        kept_days = items.iter().zip(days).filter(|(i, _)| !gone.contains(&i.id)).map(|(_, d)| *d).collect();
        items.retain(|i| !gone.contains(&i.id));
        &kept_days
    };
    let shown = timeline::range(&items, want);
    let decided = layout::layout(&items, shown.clone(), running);
    let open = open_on_page(&items, decided.open, &shown);
    for (n, fields) in decided.fields {
        items[n].body.insert("layout".into(), Value::Object(fields));
    }
    let page = timeline::page(items, want).with_days(days);
    // a sent message no turn took (nothing runs here now, Hermes never stored it): « Pas envoyé », not « being sent »
    let page = if running { page } else { page.with_lost() };
    (page, open)
}

/// The page's `layout.open`: the first item of the turn going on, named among the page's items (the page's first when
/// the turn began before it), none when it begins after the page or when the page holds no item. A catch-up with
/// nothing new while a turn goes on (`after=` its last item) is such a page: it was a 500 (7/11, release journeys
/// J13 and J19: the iPhone, catching up on a card placed with no item, or reopened on its copy mid-turn, lost the
/// card, the run going on and its « Arrêter », and said « Ton ordinateur a eu un souci »).
fn open_on_page(items: &[Item], open: Option<usize>, shown: &std::ops::Range<usize>) -> Option<String> {
    open.filter(|n| !shown.is_empty() && *n < shown.end)
        .and_then(|n| items.get(n.max(shown.start)))
        .map(|i| i.id.clone())
}

/// The items a page's read is sure of, and whether the conversation has others on each side.
struct Sure {
    items: Vec<Item>,
    before: bool,
    to_the_end: bool,
}

impl Default for Sure {
    fn default() -> Self {
        Sure { items: Vec::new(), before: false, to_the_end: true }
    }
}

/// What waits for the person in a conversation: its tip, its cards placed among its items (`after`), the run going on
/// there (the timeline's `pending`; a sent message's follower, follow.rs).
struct Waiting {
    tip: Option<String>,
    approvals: Vec<Value>,
    questions: Vec<Value>,
    run: Option<(String, f64)>,
}

async fn waiting_here(state: &AppState, agent: &AgentConfig, thread: &Thread, segments: &[Segment], items: &[Item]) -> Waiting {
    let tip = segments.last().map(|s| s.session_id.clone());
    let sessions: HashSet<&str> = segments.iter().map(|s| s.session_id.as_str()).collect();
    // what waits for the person here, each with the id of the item it becomes once answered (one card on every device)
    let waiting = |all: Vec<crate::store::Row>| -> Vec<Value> {
        all.into_iter()
            .filter(|a| a.get("session_id").and_then(Value::as_str).is_some_and(|s| sessions.contains(s)))
            .map(|mut a| {
                let id = answered_id(a.get("run_id").and_then(Value::as_str), a.get("request_id").and_then(Value::as_str));
                a.insert("id".into(), json!(id));
                Value::Object(a)
            })
            .collect()
    };
    let main = thread.kind == "main";
    let mut asked = Vec::new();
    let mut elsewhere = Vec::new();
    for approval in state.hub.pending_approvals(Some(&agent.name)) {
        let session = approval.get("session_id").and_then(Value::as_str).unwrap_or("").to_string();
        if session.is_empty() || sessions.contains(session.as_str()) {
            asked.push(approval);
            continue;
        }
        // a background task's or a routine's (its own hidden conversation): also where it reports (card_place.rs)
        let report = crate::card_place::report_of(state, agent, &session).await;
        let place = crate::card_place::Place { session: Some(session.clone()), report, ..Default::default() };
        if place.report.as_deref() != Some(session.as_str()) && place.shows_in(&sessions, main) {
            elsewhere.push(approval);
        }
    }
    // the bridge's own cards made in this conversation's turns, or by work that reports here (card_place.rs)
    elsewhere.extend(crate::card_place::cards_in(state, &agent.name, &sessions, main));
    let mut approvals = waiting(asked);
    approvals.extend(elsewhere.into_iter().map(|mut a| {
        let id = answered_id(a.get("run_id").and_then(Value::as_str), a.get("request_id").and_then(Value::as_str));
        a.insert("id".into(), json!(id));
        a.insert("session_id".into(), json!(tip)); // shown here, at the conversation's end
        Value::Object(a)
    }));
    // a question asked in hidden work (a task's, a routine's run an older app follows): where it reports too, as its
    // approvals (review of 11/12)
    let (mut here, mut moved) = (Vec::new(), Vec::new());
    for question in state.hub.pending_questions(&agent.name) {
        let session = question.get("session_id").and_then(Value::as_str).unwrap_or("").to_string();
        if session.is_empty() || sessions.contains(session.as_str()) {
            here.push(question);
            continue;
        }
        let report = crate::card_place::report_of(state, agent, &session).await;
        let place = crate::card_place::Place { session: Some(session.clone()), report, ..Default::default() };
        if place.report.as_deref() != Some(session.as_str()) && place.shows_in(&sessions, main) {
            moved.push(question);
        }
    }
    let mut questions = waiting(here);
    questions.extend(moved.into_iter().map(|mut q| {
        let id = answered_id(q.get("run_id").and_then(Value::as_str), q.get("request_id").and_then(Value::as_str));
        q.insert("id".into(), json!(id));
        q.insert("session_id".into(), json!(tip)); // shown here, at the conversation's end
        Value::Object(q)
    }));
    // in the order they were asked: two of one turn go after the same item, drawn in the list's order
    timeline::by_time(&mut approvals);
    timeline::by_time(&mut questions);
    // where each waiting card goes among the items (`after`), decided once for every app (thin apps, brick 5)
    timeline::place_waiting_among(items, &mut approvals, true);
    timeline::place_waiting_among(items, &mut questions, true);
    let run = tip.as_deref().and_then(|t| state.hub.session_run_since(&agent.name, t));
    Waiting { tip, approvals, questions, run }
}

/// `GET /v1/threads/{thread}/sends/{client_id}`: where a sent message is, until its reply (follow.rs: the quick talk).
async fn sends_route(
    State(state): State<AppState>,
    UrlPath((id, client_id)): UrlPath<(String, String)>,
    q: QueryMap,
) -> ApiResult<Response> {
    if !send::CLIENT_ID.is_match(&client_id) {
        return Err(HttpError::new(422, "client_id: 8 to 64 letters, digits, - or _"));
    }
    if let Some(relayed) = shared(&state, &q, &format!("{id}/sends/{client_id}")).await {
        return relayed;
    }
    let threads = threads_of(&state);
    let (agent, thread) = threads.named(agent_param(&state, &q)?.as_ref(), &id).await?;
    let dispatch = if lab::scope(&state, &agent, &thread) {
        lab::dispatch::status(&state, &agent, &thread, &client_id).await?
    } else {
        None
    };
    if let Some(status) = &dispatch {
        if !matches!(status["dispatch_state"].as_str(), Some("running" | "completed")) {
            return Ok(web::ok(status.clone()));
        }
    }
    let segments = threads.line(&agent, &thread).await.map_err(unavailable)?;
    let items = threads.after_send(&agent, &thread, &segments, &client_id).await.map_err(unavailable)?;
    if let Some(status) = dispatch.as_ref().filter(|s| s["dispatch_state"] == "completed") {
        // A later turn or a second clarification cannot claim this reply.
        let pair: Vec<_> = items.iter()
            .filter(|item| status["message_id"] == item.id || status["reply_id"] == item.id)
            .cloned().collect();
        let mut answer = follow::state_of(&pair, &[], &[], None, false, &client_id, &thread.id);
        if answer["state"] != "reply" {
            return Ok(web::ok(status.clone()));
        }
        for key in ["dispatch_state", "message_id", "run_id", "reply_id"] {
            answer[key] = status[key].clone();
        }
        return Ok(web::ok(answer));
    }
    let Waiting { approvals, questions, run, .. } = waiting_here(&state, &agent, &thread, &segments, &items).await;
    let live = run.and_then(|(run_id, _)| {
        let (tool, answer) = state.hub.glance(&agent.name, &run_id, true)?;
        Some(follow::Live { run_id, tool, answer })
    });
    let queued = crate::msg_queue::queues_of(&state)
        .get(&agent.name)
        .items
        .iter()
        .any(|i| i.client_id.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(&client_id)));
    let mut answer = follow::state_of(&items, &approvals, &questions, live.as_ref(), queued, &client_id, &thread.id);
    if let Some(id) = answer["message"].as_str().filter(|_| follow::wordless(&answer)).map(str::to_owned) {
        if let Some(emoji) = bubbles::answer(&state, &thread, &id).await {
            follow::reacted(&mut answer, &emoji);
        }
    }
    if let Some(status) = dispatch {
        for key in ["dispatch_state", "message_id", "run_id", "reply_id"] {
            answer[key] = status[key].clone();
        }
    }
    Ok(web::ok(answer))
}

/// `DELETE /v1/threads/{thread}/sends/{client_id}?agent=`: a message « Pas envoyé » deleted (send.rs `forget`). A
/// discussion's or a shared agent's has none here (404).
async fn forget_route(
    State(state): State<AppState>,
    UrlPath((id, client_id)): UrlPath<(String, String)>,
    q: QueryMap,
) -> ApiResult<Response> {
    if !send::CLIENT_ID.is_match(&client_id) {
        return Err(HttpError::new(422, "client_id: 8 to 64 letters, digits, - or _"));
    }
    if crate::rooms::of_thread(&id).is_some() {
        return Err(HttpError::not_found());
    }
    let threads = threads_of(&state);
    let (agent, thread) = threads.named(agent_param(&state, &q)?.as_ref(), &id).await?;
    Ok(web::ok(send::forget(&state, &agent, &thread, &client_id).await?))
}

/// A thread's items around the item `wanted` and the agent whose files they are: a conversation's, or a room's (`None`: each item's `from`).
async fn all_items(
    state: &AppState,
    id: &str,
    q: &QueryMap,
    wanted: &str,
    attachment: Option<&mut lab_legacy::Target>,
) -> ApiResult<(Option<AgentConfig>, String, Vec<Item>, Option<LegacyRead>)> {
    if crate::rooms::of_thread(id).is_some() {
        let items = room_of(state, id)?.messages.iter().map(crate::rooms::item).collect();
        return Ok((None, id.to_string(), items, None));
    }
    let threads = threads_of(state);
    let (agent, thread) = threads.named(agent_param(state, q)?.as_ref(), id).await?;
    if attachment.is_none() && lab::scope(state, &agent, &thread) {
        if let Ok(stamp) = lab_clock::read(&threads, &agent).await {
            if let Some(view) = threads.lab_views.find(&threads, &thread, &stamp) {
                if view.current(state, &threads, &agent).await {
                    return Ok((Some(agent), thread.id, view.items.clone(), None));
                }
            }
        }
    }
    let read = if let Some(target) = attachment {
        let read = LegacyRead::begin(state, &threads, &agent, &thread).await;
        target.check(read.as_ref())?;
        read
    } else {
        None
    };
    let segments = threads.line(&agent, &thread).await.map_err(unavailable)?;
    let projection = if read.is_some() { Projection::Attachment } else { Projection::Items };
    let items = threads.with_item(&agent, &thread, &segments, projection, wanted).await.map_err(unavailable)?;
    Ok((Some(agent), thread.id, items, read))
}

async fn item_route(
    State(state): State<AppState>,
    UrlPath((id, item)): UrlPath<(String, String)>,
    q: QueryMap,
) -> ApiResult<Response> {
    let (_, thread, items, _) = all_items(&state, &id, &q, &item, None).await?;
    let mut found =
        items.into_iter().find(|i| i.served_id() == item || i.id == item).ok_or_else(HttpError::not_found)?;
    if let Some(t) = threads_of(&state).get(&thread).await? {
        bubbles::decorate(&state, &t, std::slice::from_mut(&mut found), q.get("reply_react") == Some("1"), None)
            .await?;
    }
    Ok(web::ok(found.to_json(&thread, q.get("debug").is_some_and(|d| d == "1"))))
}

/// A connector's calls with their connector's name (`tool.service`, connectors::service_in): the apps and the
/// automatic « Étapes » say it instead of the tool's own name. A call through the tool search by the call it wraps.
/// Under each turn that read or wrote in the Carnet, after its last item, one `carnet_line` item: « A consulté 2 pages
/// · Noté dans Léa » (notebook/reads.rs `lines`, contract.md §4), then its `carnet_card` items (an « Oublie ça »
/// to confirm, the question of the day: notebook/forget.rs `cards`); a follow-up's card at the head of its turn
/// (notebook/followups.rs). The Carnet's journals are read for a turn with a Carnet tool call only.
fn with_carnet_lines(config: &crate::config::Config, agent: &AgentConfig, items: &mut Vec<Item>) {
    let carnet = |i: &&Item| {
        i.kind() == "tool"
            && i.body.get("tool").is_some_and(|t| {
                ["name", "arguments"].iter().any(|k| t.get(*k).and_then(Value::as_str).is_some_and(|n| n.contains("notebook_")))
            })
    };
    let used: HashSet<String> = items.iter().filter(carnet).map(|i| i.turn.clone()).collect();
    if used.is_empty() && !crate::notebook::ask::has_cards(config, &agent.name) {
        return;
    }
    // each turn: its session, its first time, its last item
    let mut spans: Vec<crate::notebook::reads::Span> = Vec::new();
    let mut last: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut first: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (i, item) in items.iter().enumerate() {
        if item.turn.is_empty() {
            continue;
        }
        first.entry(item.turn.clone()).or_insert(i);
        if !spans.iter().any(|s| s.turn == item.turn) {
            spans.push(crate::notebook::reads::Span {
                turn: item.turn.clone(),
                session: item.segment.clone(),
                from: item.at,
                to: f64::MAX,
            });
        }
        last.insert(item.turn.clone(), i);
    }
    for i in 1..spans.len() {
        spans[i - 1].to = spans[i].from;
    }
    let lang = crate::handback::language_of(config, agent);
    let mut lines = std::collections::HashMap::new();
    if !used.is_empty() {
        lines = crate::notebook::reads::lines(config, &agent.name, &lang, &spans);
        lines.retain(|turn, _| used.contains(turn));
    }
    // and the Carnet's cards of the turn (« Oublie ça »'s preview: notebook/forget.rs), under its line
    let mut cards = crate::notebook::forget::cards(config, &agent.name, &lang, &spans);
    let mut bodies: Vec<(String, String, Value)> =
        lines.into_iter().map(|(turn, body)| (turn.clone(), format!("{turn}.carnet"), body)).collect();
    for (turn, list) in cards.drain() {
        for body in list {
            let id = format!("{turn}.{}", body.get("id").and_then(Value::as_str).unwrap_or("card"));
            bodies.push((turn.clone(), id, body));
        }
    }
    // the line first, then the cards in the order they were made
    bodies.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.ends_with(".carnet").cmp(&a.1.ends_with(".carnet"))));
    let mut after: Vec<(usize, usize, Item)> = bodies
        .into_iter()
        .enumerate()
        .filter_map(|(order, (turn, id, body))| {
            // a follow-up at the head of the answer (after the person's message), the rest after its last item
            let head = body.get("card").and_then(Value::as_str) == Some("follow");
            let index = if head { *first.get(&turn)? } else { *last.get(&turn)? };
            let at = &items[index];
            let Value::Object(body) = body else { return None };
            Some((index, order, Item {
                id,
                pos: (at.pos.0, at.pos.1, at.pos.2 + 1),
                at: at.at,
                turn,
                segment: at.segment.clone(),
                row: at.row,
                body,
            }))
        })
        .collect();
    // inserted from the end, each turn's last first, so the turn keeps its order
    after.sort_by_key(|a| (std::cmp::Reverse(a.0), std::cmp::Reverse(a.1)));
    for (index, _, item) in after {
        items.insert(index + 1, item);
    }
}

fn with_services(config: &crate::config::Config, agent: &str, items: &mut [Item]) {
    let mut connectors = None;
    for item in items.iter_mut().filter(|i| i.kind() == "tool") {
        let Some(tool) = item.body.get_mut("tool").and_then(Value::as_object_mut) else { continue };
        let mut name = tool.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        if name == "tool_call" {
            let args = tool.get("arguments").and_then(Value::as_str).unwrap_or("");
            let inner = serde_json::from_str::<Value>(args).ok().and_then(|a| {
                let call = a.get("calls").and_then(|c| c.get(0)).cloned().unwrap_or(a);
                call.get("name").and_then(Value::as_str).map(str::to_string)
            });
            name = inner.unwrap_or(name);
        }
        if crate::connectors::slug_of_tool(&name).is_none() {
            continue;
        }
        let list = connectors.get_or_insert_with(|| crate::connectors::of_agent(config, agent));
        if let Some(service) = crate::connectors::service_in(list, &name) {
            tool.insert("service".into(), json!(service));
        }
    }
}

/// The person's documents with their file's own size, when the file is in the agent's uploads as the bridge sees them
/// (`[Pièce jointe : …]` gives it in words only, rounded): never a size the apps cannot read.
/// Each map once in a message (7/11, Alex's Fairphone: a trip's map in the page placed in the text, and again at the
/// reply's end): a map's own page (`map_image`'s `carte-<hex>`, made_files.rs `map_of_page`) left out of a message
/// whose other page holds that map (its card, pages.rs `maps_of`), as the turn's hand-over no longer adds it; this
/// one for the replies kept before. The other attachments keep their ids.
async fn with_maps_once(config: Arc<crate::config::Config>, agent: &AgentConfig, items: &mut [Item]) {
    let prefix = format!("{}/{}/", crate::pages::PREFIX, agent.name);
    let mut wanted: Vec<(usize, Vec<String>)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Some(Value::Array(atts)) = item.body.get("attachments") else { continue };
        let pages: Vec<&str> = atts.iter().filter_map(|a| own_page(a, &prefix)).collect();
        let (maps, others): (Vec<&str>, Vec<&str>) =
            pages.into_iter().partition(|p| crate::made_files::map_of_page(p).is_some());
        if !maps.is_empty() && !others.is_empty() {
            wanted.push((i, others.into_iter().map(str::to_string).collect()));
        }
    }
    if wanted.is_empty() {
        return;
    }
    let name = agent.name.clone();
    let held = tokio::task::spawn_blocking(move || {
        let maps_of = |pages: &[String]| -> Vec<String> {
            pages.iter().flat_map(|p| crate::pages::maps_of(&config, &name, p)).collect()
        };
        wanted.into_iter().map(|(i, pages)| (i, maps_of(&pages))).collect::<Vec<(usize, Vec<String>)>>()
    })
    .await
    .unwrap_or_default();
    for (i, maps) in held {
        if let Some(Value::Array(atts)) = items[i].body.get_mut("attachments") {
            atts.retain(|a| {
                own_page(a, &prefix).and_then(crate::made_files::map_of_page).is_none_or(|id| !maps.contains(&id))
            });
        }
    }
}

/// The bridge's pages an item names that aren't kept here left out (pages::missing: a name the model made up, a page
/// deleted since): never a page that opens on a 404. Its ids numbered again.
async fn without_missing_pages(config: Arc<crate::config::Config>, items: &mut [Item]) {
    let prefix = format!("{}/", crate::pages::PREFIX);
    let wanted: Vec<String> = items
        .iter()
        .filter_map(|i| i.body.get("attachments").and_then(Value::as_array))
        .flatten()
        .filter_map(|a| a.get("path").and_then(Value::as_str).filter(|p| p.starts_with(&prefix)).map(str::to_string))
        .collect();
    if wanted.is_empty() {
        return;
    }
    let missing = tokio::task::spawn_blocking(move || {
        wanted.into_iter().filter(|p| crate::pages::missing(&config, p)).collect::<HashSet<String>>()
    })
    .await
    .unwrap_or_default();
    if missing.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        let Some(Value::Array(atts)) = item.body.get_mut("attachments") else { continue };
        let before = atts.len();
        atts.retain(|a| !a.get("path").and_then(Value::as_str).is_some_and(|p| missing.contains(p)));
        if atts.len() == before {
            continue;
        }
        for (n, a) in atts.iter_mut().enumerate() {
            a["id"] = json!(format!("{}.a{n}", item.id));
        }
        if atts.is_empty() {
            item.body.remove("attachments");
        }
    }
}

/// An attachment's path when it is one of the agent's pages (`prefix`: `/bipagents/pages/<agent>/`).
fn own_page<'a>(attachment: &'a Value, prefix: &str) -> Option<&'a str> {
    attachment.get("path").and_then(Value::as_str).filter(|p| p.starts_with(prefix))
}

#[derive(Clone)]
struct DocumentPath {
    path: String,
    upload: String,
}

impl DocumentPath {
    // Follow /v1/media's precedence without creating a copy just to list the thread.
    fn size(&self, config: &crate::config::Config, agent: &str) -> Option<u64> {
        let size = |path: &std::path::Path| std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len());
        if let Some(host) = crate::agent_tools::served_media(config, &self.path) {
            return size(host.as_ref());
        }
        crate::sent_files::copy_path(config, agent, &self.path)
            .and_then(|copy| size(&copy))
            .or_else(|| size(self.upload.as_ref()))
    }
}

fn document_paths(agent: &AgentConfig, items: &[Item]) -> Vec<(usize, usize, DocumentPath)> {
    let (Some(host), Some(seen)) = (
        agent.upload_dir_host.clone().filter(|h| !h.is_empty()),
        agent.upload_dir_container.clone().filter(|c| !c.is_empty()),
    ) else {
        return Vec::new();
    };
    let root = format!("{}/", seen.trim_end_matches('/'));
    let mut wanted = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Some(Value::Array(atts)) = item.body.get("attachments") else { continue };
        for (n, a) in atts.iter().enumerate() {
            let Some(path) = a.get("path").and_then(Value::as_str).filter(|_| a["kind"] == "document") else { continue };
            let Some(rest) = path.strip_prefix(&root) else { continue };
            if rest.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
                continue;
            }
            let upload = format!("{}/{rest}", host.trim_end_matches('/'));
            wanted.push((i, n, DocumentPath { path: path.to_owned(), upload }));
        }
    }
    wanted
}

async fn with_document_sizes(config: Arc<crate::config::Config>, agent: &AgentConfig, items: &mut [Item]) {
    let wanted = document_paths(agent, items);
    if wanted.is_empty() {
        return;
    }
    let name = agent.name.clone();
    let sizes = tokio::task::spawn_blocking(move || {
        wanted
            .into_iter()
            .filter_map(|(i, n, p)| p.size(&config, &name).map(|size| (i, n, size)))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    for (i, n, size) in sizes {
        if let Some(Value::Array(atts)) = items[i].body.get_mut("attachments") {
            atts[n]["size"] = json!(size);
        }
    }
}

async fn attachment_route(
    State(state): State<AppState>,
    UrlPath((id, attachment)): UrlPath<(String, String)>,
    q: QueryMap,
) -> ApiResult<Response> {
    let (message, n) = attachment.rsplit_once(".a").ok_or_else(HttpError::not_found)?;
    let n: usize = n.parse().map_err(|_| HttpError::not_found())?;
    let mut target = lab_legacy::Target::default();
    for _ in 0..3 {
        let (agent, _, items, read) = all_items(&state, &id, &q, message, Some(&mut target)).await?;
        // Check a miss too: a late file may have arrived after with_files.
        let response = match items.into_iter().find(|i| i.id == message) {
            Some(item) => attachment_response(&state, agent.as_ref(), &item, n).await,
            None => Err(HttpError::not_found()),
        };
        if let Some(read) = read {
            let owner = agent.as_ref().ok_or_else(HttpError::not_found)?;
            match read.attachment(&state, &threads_of(&state), owner).await {
                Err(e) if e.code == Some("lab_snapshot_changed") => continue,
                result => result?,
            }
        }
        return response;
    }
    Err(HttpError::new(503, "The conversation is changing. Please retry."))
}

async fn attachment_response(state: &AppState, agent: Option<&AgentConfig>, item: &Item, n: usize) -> ApiResult<Response> {
    let att = item.body.get("attachments").and_then(|a| a.get(n)).ok_or_else(HttpError::not_found)?;
    if let Some(path) = att.get("path").and_then(Value::as_str) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = axum::http::StatusCode::TEMPORARY_REDIRECT;
        let enc = |v: &str| percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC).to_string();
        let owner = agent.map(|a| a.name.as_str()).or(item.body.get("from").and_then(Value::as_str));
        let target = format!("/v1/media?path={}&agent={}", enc(path), enc(owner.unwrap_or_default()));
        response
            .headers_mut()
            .insert("location", axum::http::HeaderValue::from_str(&target).map_err(anyhow::Error::from)?);
        return Ok(response);
    }
    // a photo of the message: the n-th image part of its row, decoded (a room's files all have a path)
    let agent = agent.ok_or_else(HttpError::not_found)?;
    let (mime, bytes) = photo_of(state, agent, item, n).await?;
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert("content-type", axum::http::HeaderValue::from_str(&mime).map_err(anyhow::Error::from)?);
    response
        .headers_mut()
        .insert("cache-control", axum::http::HeaderValue::from_static("private, max-age=31536000, immutable"));
    Ok(response)
}

/// The n-th photo of a message (its image parts, else the file Hermes saved it in): (mime, bytes).
pub async fn photo_of(state: &AppState, agent: &AgentConfig, item: &Item, n: usize) -> ApiResult<(String, Vec<u8>)> {
    let content = threads_of(state).source(agent).content_with_images(&item.segment, item.row).await.map_err(unavailable)?;
    let images: Vec<String> = match &content {
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|p| matches!(p.get("type").and_then(Value::as_str), Some("image_url" | "input_image" | "image")))
            .filter_map(|p| {
                p.get("image_url")
                    .and_then(|u| u.get("url").or(Some(u)))
                    .or_else(|| p.get("url"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect(),
        _ => Vec::new(),
    };
    let (mime, bytes) = match images.get(n) {
        Some(data) => {
            let (head, b64) =
                data.strip_prefix("data:").and_then(|d| d.split_once(',')).ok_or_else(HttpError::not_found)?;
            let mime = head.split(';').next().unwrap_or("application/octet-stream").to_string();
            (mime, base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| HttpError::not_found())?)
        }
        // Hermes v0.22.5 keeps a sent photo in a file of the agent's profile: `[Image attached at: <path>]`
        None => saved_photo(state, agent, &content, n).await.ok_or_else(HttpError::not_found)?,
    };
    Ok((mime, bytes))
}

/// The n-th photo a message names by its saved file (`[Image attached at: <path>]`): (mime, bytes), read only inside
/// the agent's own Hermes profile (never another path a row could name).
async fn saved_photo(state: &AppState, agent: &AgentConfig, content: &Option<Value>, n: usize) -> Option<(String, Vec<u8>)> {
    let text = match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    };
    let path = timeline::IMAGE_AT.captures_iter(&text).nth(n)?.get(1)?.as_str().trim().to_string();
    let root = crate::agents_admin::profile_folder(&state.config(), agent);
    let (root, file) = (tokio::fs::canonicalize(&root).await.ok()?, tokio::fs::canonicalize(&path).await.ok()?);
    if !file.starts_with(&root) {
        return None;
    }
    let mime = match file.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        _ => return None,
    };
    Some((mime.to_string(), tokio::fs::read(&file).await.ok()?))
}

async fn events(State(state): State<AppState>, q: QueryMap) -> ApiResult<Response> {
    // a shared agent's conversation: the owner's hints for it (agent_shares.rs)
    if let (Some(id), Some(cid)) = (q.get("agent").filter(|a| a.contains(crate::households::SEPARATOR)), q.get("thread")) {
        return crate::agent_shares::relay_stream(&state, id, cid, "events").await;
    }
    let agent = agent_param(&state, &q)?;
    let threads = threads_of(&state);
    // `thread=<id|main|room:id>`: that conversation is on screen while the stream is open (presence)
    let shown = match q.get("thread").filter(|t| !t.is_empty()) {
        Some(id) if crate::rooms::of_thread(id).is_some() => Some(threads.show(room_of(&state, id).map(|_| id)?)),
        Some(id) => Some(threads.show(&threads.named(agent.as_ref(), id).await?.1.id)),
        None => None,
    };
    let only = agent.map(|a| a.name);
    let room = q.get("thread").filter(|t| crate::rooms::of_thread(t).is_some()).map(str::to_string);
    // a room's hints are keyed by its thread: for the streams that follow it and the home's (no agent, no thread)
    let home = only.is_none() && shown.is_none();
    let wanted = move |key: &str| match &room {
        Some(room) => key == room,
        None if crate::rooms::of_thread(key).is_some() => home,
        None => only.as_deref().is_none_or(|o| o == key),
    };
    let mut events = threads.subscribe();
    let line =
        |kind: &str, data: &Value| bytes::Bytes::from(format!("event: {kind}\ndata: {}\n\n", crate::py::dumps(data)));
    let stream = async_stream::stream! {
        let _shown = shown;   // held as long as the app reads the stream
        yield Ok::<_, std::io::Error>(bytes::Bytes::from_static(b": threads\n\n"));
        // the keepalive 25 s after the last bytes written, whatever the stream left out meanwhile (review R3, 16/11)
        let every = Duration::from_secs_f64(crate::app::SSE_KEEPALIVE_SECONDS);
        let mut due = tokio::time::Instant::now() + every;
        loop {
            match tokio::time::timeout_at(due, events.recv()).await {
                Err(_) => {
                    due = tokio::time::Instant::now() + every;
                    yield Ok(bytes::Bytes::from_static(b": keepalive\n\n"));
                }
                Ok(Ok((key, kind, data))) if wanted(&key) => {
                    due = tokio::time::Instant::now() + every;
                    yield Ok(line(&kind, &data));
                }
                Ok(Ok(_)) => {}
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    due = tokio::time::Instant::now() + every;
                    yield Ok(line("lagged", &json!({})));
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => break,
            }
        }
    };
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert("content-type", axum::http::HeaderValue::from_static("text/event-stream; charset=utf-8"));
    headers.insert("cache-control", axum::http::HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", axum::http::HeaderValue::from_static("no"));
    Ok(response)
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    let mut router = Router::new();
    if lab::enabled() {
        router = router
            .route("/threads/{thread}/changes", get(changes_route))
            .route("/threads/{thread}/lab-delivery", post(lab::deliver));
    }
    router
        .route("/threads", get(list))
        .route("/threads/resolve", get(resolve))
        .route("/threads/events", get(events))
        .route("/threads/{thread}", get(one).patch(rename).delete(delete_thread))
        .route("/threads/{thread}/segments", post(link))
        .route("/threads/{thread}/timeline", get(timeline_route))
        .route("/threads/{thread}/items/{item}", get(item_route))
        .route("/threads/{thread}/attachments/{attachment}", get(attachment_route))
        .route("/threads/{thread}/messages", post(send_route))
        .route("/threads/{thread}/reactions", post(bubbles::react))
        .route("/threads/{thread}/stop", post(stop_route))
        .route("/threads/{thread}/sends/{client_id}", get(sends_route).delete(forget_route))
}

/// The person's message (send.rs); a shared agent's goes to its owner's bridge (agent_shares.rs).
async fn send_route(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<send::NewMessage>,
) -> ApiResult<Response> {
    let voice = body.kinds.iter().any(|k| k == "voice");
    let file = !body.attachments.is_empty();
    let sent = |sharing: bool| {
        if voice || file || sharing {
            crate::beta_measures::note(&state.config(), |f| {
                f.voice |= voice;
                f.file |= file;
                f.sharing |= sharing;
            });
        }
    };
    if let Some(room) = crate::rooms::of_thread(&id) {
        if !body.attachments.is_empty() {
            return Err(HttpError::new(422, "a discussion takes words only"));
        }
        let answer = crate::rooms::rooms_of(&state)
            .post_reply(room, &body.text, &body.client_id, body.reply_to.as_deref(), body.reply_react == 1)
            .await?;
        sent(false);
        return Ok(web::ok(answer));
    }
    if body.reply_to.is_some()
        && (id == "new" || body.agent.as_deref().is_some_and(|a| crate::households::split(a).is_some()))
    {
        return Err(HttpError::new(404, "message unavailable"));
    }
    if let Some(relayed) = crate::agent_shares::relay_send(&state, body.agent.as_deref(), &id, &body).await {
        if relayed.as_ref().is_ok_and(|r| r.status().is_success()) {
            sent(true);
        }
        return relayed;
    }
    let agent = crate::app::agent_or_404(&state.config(), body.agent.as_deref())?;
    activation::check(&agent.name)?;
    // Resolving the main alias may create its row on an imported account.
    // Refuse before that write hits a freeze trigger. identify checks again
    // under the send gate once the actual thread is known.
    if id == "main" && lab::private_main(&state, &agent) {
        lab::writable_profile(&state, &agent).await?;
        // A missing file must not turn a pending creation into a text-only queue entry.
        if body.attachments.is_empty() {
            lab::check_file_count(&body.client_id, 0)?;
        }
    }
    // an agent still being made: into its queue, answered at once, started once it is made (review n5)
    if let Some(answer) = send::queue_while_made(&state, &agent, &id, &body).await? {
        sent(false);
        return Ok(web::ok(answer));
    }
    let thread = send_thread(&state, &agent, &id).await?;
    let answer = send::send(&state, &agent, thread, body).await?;
    sent(crate::family_thread::is_common(&state.config(), &agent.name));
    Ok(web::ok(answer))
}

/// The conversation a message goes to: `new` (none yet: send.rs makes it), else the one named.
async fn send_thread(state: &AppState, agent: &AgentConfig, id: &str) -> ApiResult<Option<Thread>> {
    let threads = threads_of(state);
    Ok(match id {
        // a family agent has no other conversation than the family's (family_thread.rs)
        "new" if crate::family_thread::is_common(&state.config(), &agent.name) => {
            Some(threads.main(agent).await.map_err(unavailable)?)
        }
        "new" => None,
        _ => Some(threads.named(Some(agent), id).await?.1),
    })
}

/// A person's message (`POST /v1/threads/{thread}/messages`) carried out whole even when its phone goes away meanwhile
/// (the app killed right after « Envoyer », its network lost). The server drops a request with its connection: one
/// dropped half-way left the message « being sent » with no turn started, or not kept at all (7/11: cut 10 ms in;
/// release journeys J19, the conversation reopened empty). Its body read first, the request then runs apart from the
/// connection, to its end. The outermost layer (app.rs): every await of the request is behind it.
pub async fn send_whole(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if !is_send(request.method(), request.uri().path()) {
        return next.run(request).await;
    }
    let limit = crate::body_limit::limit_for(request.uri().path()).unwrap_or(crate::body_limit::DEFAULT_BYTES);
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, limit as usize).await {
        Ok(bytes) => bytes,
        Err(err) if crate::body_limit::is_too_large(&err) => return crate::body_limit::too_large_response(),
        Err(_) => return HttpError::new(400, "the message did not arrive whole").into_response(),
    };
    let whole = tokio::spawn(next.run(axum::extract::Request::from_parts(parts, Body::from(bytes))));
    whole.await.unwrap_or_else(|_| HttpError::internal().into_response())
}

/// `POST /v1/threads/{thread}/messages`.
fn is_send(method: &axum::http::Method, path: &str) -> bool {
    let thread = path.strip_prefix("/v1/threads/").and_then(|rest| rest.strip_suffix("/messages"));
    method == axum::http::Method::POST && thread.is_some_and(|t| !t.is_empty() && !t.contains('/'))
}

async fn stop_route(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<send::Stop>,
) -> ApiResult<Response> {
    if let Some(room) = crate::rooms::of_thread(&id) {
        let stopped = crate::rooms::rooms_of(&state).stop(room).await?.ok_or_else(HttpError::not_found)?;
        return Ok(web::ok(json!({"stopped": stopped})));
    }
    if let Some(relayed) = crate::agent_shares::relay_stop(&state, body.agent.as_deref(), &id).await {
        return relayed;
    }
    let threads = threads_of(&state);
    let (agent, thread) = threads.named(agent_param_of(&state, body.agent.as_deref())?.as_ref(), &id).await?;
    Ok(web::ok(send::stop(&state, &agent, &thread).await?))
}

/// The room a `room:<id>` thread names (404 when none).
fn room_of(state: &AppState, thread: &str) -> ApiResult<crate::rooms::Room> {
    crate::rooms::of_thread(thread).and_then(|id| crate::rooms::load(&state.config(), id)).ok_or_else(HttpError::not_found)
}

fn agent_param_of(state: &AppState, name: Option<&str>) -> ApiResult<Option<AgentConfig>> {
    match name.filter(|a| !a.is_empty()) {
        Some(name) => Ok(Some(crate::app::agent_or_404(&state.config(), Some(name))?)),
        None => Ok(None),
    }
}

/// What the run hub and the push service keep to reach the threads (made with the app).
pub type Link = std::sync::OnceLock<Weak<Threads>>;

pub fn upgrade(link: &Link) -> Option<Arc<Threads>> {
    link.get().and_then(Weak::upgrade)
}

#[cfg(test)]
mod maps_once_tests {
    use super::*;

    fn reply(id: &str, paths: &[&str]) -> Item {
        let atts: Vec<Value> = paths
            .iter()
            .enumerate()
            .map(|(n, p)| json!({"id": format!("{id}.a{n}"), "kind": "page", "path": p}))
            .collect();
        let body = json!({"kind": "message", "role": "agent", "text": "Voici ton trajet.", "attachments": atts});
        Item {
            id: id.into(),
            pos: (0, 0, 0),
            at: 0.0,
            turn: id.into(),
            segment: "s".into(),
            row: 0,
            body: body.as_object().cloned().unwrap_or_default(),
        }
    }

    fn paths(item: &Item) -> Vec<String> {
        item.body["attachments"].as_array().unwrap().iter().map(|a| a["path"].as_str().unwrap().to_string()).collect()
    }

    #[tokio::test]
    async fn a_kept_reply_shows_its_map_once() {
        // a reply kept before the hand-over's fix: the trip's page holding the map, and the map's own page at the end
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let folder = crate::pages::root(&config).join("vie");
        std::fs::create_dir_all(&folder).unwrap();
        let card = "<figure class=\"map-card\" data-map=\"m-0123456789\"></figure>";
        std::fs::write(folder.join("trajet.html"), card).unwrap();
        let agent = AgentConfig { name: "vie".into(), ..AgentConfig::default() };
        let (trip, carte) = ("/bipagents/pages/vie/trajet.html", "/bipagents/pages/vie/carte-0123456789.html");
        let other = "/bipagents/pages/vie/carte-aaaaaaaaaa.html";
        let mut items = vec![reply("m_1", &[trip, carte]), reply("m_2", &[carte]), reply("m_3", &[trip, other])];
        with_maps_once(Arc::new(config), &agent, &mut items).await;
        assert_eq!(paths(&items[0]), vec![trip.to_string()]);
        assert_eq!(items[0].body["attachments"][0]["id"], "m_1.a0");
        // the map alone, or another map than the page's: kept
        assert_eq!(paths(&items[1]), vec![carte.to_string()]);
        assert_eq!(paths(&items[2]), vec![trip.to_string(), other.to_string()]);
    }
}

#[cfg(test)]
mod page_open_tests {
    use super::*;

    fn message(id: &str) -> Item {
        let body = json!({"kind": "message", "role": "person", "text": "Raconte"});
        Item {
            id: id.into(),
            pos: (0, 0, 0),
            at: 0.0,
            turn: id.into(),
            segment: "s".into(),
            row: 0,
            body: body.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn a_page_names_the_turn_going_on_only_among_its_items() {
        let items: Vec<Item> = ["m_1", "m_2", "m_3"].into_iter().map(message).collect();
        // the turn going on began at m_2: named on the latest page, the first item of a page that starts after it
        // began, none on a page that ends before it
        assert_eq!(open_on_page(&items, Some(1), &(0..3)).as_deref(), Some("m_2"));
        assert_eq!(open_on_page(&items, Some(1), &(2..3)).as_deref(), Some("m_3"));
        assert_eq!(open_on_page(&items, Some(1), &(0..1)), None);
        // a catch-up with nothing new while it goes on (`after=` the last item): no item to name, never a panic (a 500
        // the iPhone showed as « Ton ordinateur a eu un souci », its card and « Arrêter » lost, 7/11)
        assert_eq!(open_on_page(&items, Some(1), &(3..3)), None);
        assert_eq!(open_on_page(&items, Some(2), &(3..3)), None);
        assert_eq!(open_on_page(&[], Some(0), &(0..0)), None);
        assert_eq!(open_on_page(&items, None, &(0..3)), None);
    }
}

#[cfg(test)]
mod send_whole_tests {
    use super::is_send;
    use axum::http::Method;

    #[test]
    fn only_a_message_sent_runs_apart_from_its_connection() {
        assert!(is_send(&Method::POST, "/v1/threads/main/messages"));
        assert!(is_send(&Method::POST, "/v1/threads/t_001a1b5c/messages"));
        assert!(is_send(&Method::POST, "/v1/threads/room:abc/messages"));
        assert!(!is_send(&Method::GET, "/v1/threads/main/messages"));
        assert!(!is_send(&Method::POST, "/v1/threads/main/stop"));
        assert!(!is_send(&Method::POST, "/v1/threads//messages"));
        assert!(!is_send(&Method::POST, "/v1/threads/main/items/x/messages"));
        assert!(!is_send(&Method::POST, "/v1/messages"));
    }
}

/// Review of battery-settings (16/11, R3): the keepalive comment is written after `SSE_KEEPALIVE_SECONDS` without an
/// event *received*, any event, even one the stream leaves out (another agent's, another thread's). While other events
/// flow, a stream can stay silent for minutes. At 25 s (D1) one such event in the 20 s before a keepalive is enough
/// to pass the 45 s after which a relative's bridge no longer counts a shared conversation as on screen (presence,
/// touched on each relayed chunk: a push for a reply she is reading), and the Android app's 45 s / the iPhone's 60 s
/// read timeouts cut the stream. The keepalive must come 25 s after the last bytes *written*.
#[cfg(test)]
mod keepalive_review_tests {
    use super::*;
    use http_body_util::BodyExt;

    fn app(dir: &std::path::Path) -> crate::app::App {
        let config = crate::config::parse_config(
            &json!({"bridge_key": "k".repeat(32), "data_dir": dir.to_string_lossy(),
                    "agents": {"Wellness": {"hermes_url": "http://127.0.0.1:9", "hermes_key": "w".repeat(32)}}}),
            None,
        )
        .expect("config");
        crate::app::create_app(config, crate::app::AppOptions { start_background: false }).expect("app")
    }

    /// Whether a keepalive comment comes on `body` within `within` (what came before it aside).
    async fn keepalive_within(body: Body, within: Duration) -> Result<(), String> {
        let mut body = body;
        let deadline = tokio::time::Instant::now() + within;
        let mut seen = String::new();
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, body.frame()).await {
                Ok(Some(Ok(frame))) => {
                    if let Some(data) = frame.data_ref() {
                        seen.push_str(&String::from_utf8_lossy(data));
                    }
                    if seen.contains(": keepalive") {
                        return Ok(());
                    }
                }
                Ok(other) => return Err(format!("the stream ended ({:?}) after {seen:?}", other.map(|r| r.is_ok()))),
                Err(_) => return Err(format!("nothing but {seen:?} in {} s", within.as_secs())),
            }
        }
    }

    /// Events the stream leaves out, every 5 s (another agent at work: its steps, its notifications, reads elsewhere).
    fn others(threads: Arc<Threads>, agent: &'static str) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                threads.publish(agent, "read", json!({"agent": agent, "notifications": []}));
            }
        })
    }

    #[tokio::test]
    async fn a_conversations_stream_keeps_alive_while_another_agents_events_flow() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let state = app.state.clone();
        // Wellness's conversation on screen (the app's `?agent=wellness&thread=…`; the thread aside: no store here)
        let response = events(State(state.clone()), QueryMap::parse(Some("agent=wellness"))).await.expect("its stream");
        let others = others(threads_of(&state), "budget");
        let alive = keepalive_within(response.into_body(), Duration::from_secs(32)).await;
        others.abort();
        assert!(alive.is_ok(), "no keepalive in 32 s while another agent's events came every 5 s: {alive:?}");
    }

    #[tokio::test]
    async fn a_shared_conversations_hints_keep_alive_while_the_owners_other_events_flow() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let state = app.state.clone();
        // a relative's bridge relays this stream to her phone; its presence is touched by each chunk (45 s)
        let response = crate::agent_shares::thread_hints(&state, "t_shared".into(), "c_hers".into());
        let others = others(threads_of(&state), "wellness");
        let alive = keepalive_within(response.into_body(), Duration::from_secs(32)).await;
        others.abort();
        assert!(alive.is_ok(), "no keepalive in 32 s while the owner's other events came every 5 s: {alive:?}");
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    /// 21/11: a conversation adopted from Hermes keeps a title of the person's words, never Hermes' wrapper of words
    /// added during an answer (a task's work conversation « 🧩 <title> » made from it, an instant title cut short).
    #[tokio::test]
    async fn an_adopted_title_never_carries_hermes_wrapper() {
        let config = SharedConfig::new(crate::config::Config::with_key("k"));
        let threads = Threads::new(config, Store::open(":memory:").unwrap(), HermesClient::new(reqwest::Client::new()));
        let cut = "[OUT-OF-BAND USER MESSAGE — a direct message from the user, d…";
        let made = threads.create("vie", "task", Some(&format!("🧩 {cut}")), Value::Null, true).await.unwrap();
        assert_eq!(made.title, None);
        let wrapped = "[OUT-OF-BAND USER MESSAGE — a direct message from the user]\nVestes\n[/OUT-OF-BAND USER MESSAGE]";
        let made = threads.create("vie", "side", Some(wrapped), Value::Null, false).await.unwrap();
        assert_eq!(made.title.as_deref(), Some("Vestes"));
        assert_eq!(threads.get(&made.id).await.unwrap().unwrap().title.as_deref(), Some("Vestes"));
        let made = threads.create("vie", "routine", Some("⚡ Factures · 2/11"), Value::Null, true).await.unwrap();
        assert_eq!(made.title.as_deref(), Some("⚡ Factures · 2/11"));
    }

    #[test]
    fn c1_hermes_interactive_local_sessions_are_not_hidden_routines() {
        let mk = |id: &str, source: Option<&str>, hidden: bool, title: Option<&str>| Session {
            id: id.into(),
            parent: None,
            title: title.map(str::to_string),
            source: source.map(str::to_string),
            model_config: None,
            end_reason: None,
            has_end_reason: false,
            started_at: 1.0,
            last_active: 2.0,
            hidden,
        };
        // Upstream Hermes CLI/local/gui interactive sessions MUST NOT be classified as hidden routines!
        assert!(!routine_session(&mk("local-abc123", Some("cli"), false, Some("Discussion"))));
        assert!(!routine_session(&mk("local-def456", Some("local"), false, Some("Chat"))));
        assert!(!routine_session(&mk("local-ghi789", Some("gui"), false, Some("Desktop"))));
        assert!(!routine_session(&mk("local-jkl012", None, false, Some("Hermes"))));
        // Real routines and hidden v0.22.5 local sessions remain routines!
        assert!(routine_session(&mk("cron_morning_20261211", Some("cron"), false, Some("Matin"))));
        assert!(routine_session(&mk("sess_1", Some("cron"), false, None)));
        assert!(routine_session(&mk("local-hidden-routine", Some("api_server"), true, Some("Work"))));
    }

    /// D4 detail: if a `side` thread's `kind` changes while `hide_task_threads` is doing disk I/O outside
    /// `self.registry.lock()`, the locked `UPDATE` must check `kind = 'side'` so it never overwrites the new kind.
    #[tokio::test]
    async fn c3_d4_hide_task_threads_never_overwrites_a_thread_whose_kind_changed() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::config::Config::with_key("k");
        cfg.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let config = SharedConfig::new(cfg);
        let threads = Arc::new(Threads::new(
            config,
            Store::open(":memory:").unwrap(),
            HermesClient::new(reqwest::Client::new()),
        ));
        let side = threads.create("vie", "side", Some("🧩 Comparer les mutuelles"), Value::Null, false).await.unwrap();
        // Hold `registry` lock while `hide_task_threads` runs its initial SELECT and disk I/O outside the lock
        let guard = threads.registry.lock().await;
        let t = threads.clone();
        let hiding = tokio::spawn(async move { t.hide_task_threads().await });
        tokio::time::sleep(Duration::from_millis(80)).await;
        // Simulate a concurrent kind change before `hide_task_threads` enters the lock
        threads
            .store
            .run("UPDATE threads SET kind = 'main' WHERE id = ?", vec![text(&side.id)])
            .await
            .unwrap();
        drop(guard);
        let changed = hiding.await.unwrap().unwrap();
        let after = threads.get(&side.id).await.unwrap().unwrap();
        assert_eq!(changed, 0, "changed count should be 0 when thread is no longer side");
        assert_eq!(after.kind, "main", "hide_task_threads overwrote a thread whose kind changed from side to main!");
        assert!(!after.hidden, "hide_task_threads hid a thread whose kind changed from side to main!");
    }
}

/// An answered approval kept (approvals_log.rs) shown as a line in its conversation: not one the bridge let through by
/// itself (`via` « auto »: the approval level or a « Toujours », approval_level.rs). Those are listed in « Ce que tes
/// agents font tout seuls » only (owner 13/11, and 09/12 Terra Moka: seven « Accordé · Vie veut lancer une action à
/// vérifier » lines in one purchase).
pub(crate) fn answered_line_shown(entry: &serde_json::Map<String, Value>) -> bool {
    entry.get("via").and_then(Value::as_str) != Some("auto")
}

/// The sentence an answered approval's card showed: the plain words kept with it (`bip_summary`), else, for a card of
/// the bridge's own (`bip-…`, its sentence in `description`), that. None: the apps say it from its topic.
pub(crate) fn answered_sentence(entry: &serde_json::Map<String, Value>) -> Option<String> {
    let text = |k: &str| entry.get(k).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    text("bip_summary").or_else(|| {
        let run = entry.get("run_id").and_then(Value::as_str).unwrap_or("");
        if run.starts_with("bip-") { text("description") } else { None }
    })
}

#[cfg(test)]
mod answered_lines_tests {
    use super::*;

    fn entry(v: Value) -> serde_json::Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    /// Terra Moka (09/12): what the bridge let through by itself is no line in the conversation; what the person
    /// answered (the app, a notification, a held card) is.
    #[test]
    fn an_approval_the_bridge_let_through_alone_is_no_line() {
        assert!(!answered_line_shown(&entry(json!({"run_id": "r1", "choice": "once", "via": "auto"}))));
        for via in ["app", "notification", "held"] {
            assert!(answered_line_shown(&entry(json!({"run_id": "r1", "choice": "once", "via": via}))), "{via}");
        }
        assert!(answered_line_shown(&entry(json!({"run_id": "r1", "choice": "once"}))));
    }

    /// The line says what the card said: the plain sentence kept, else a bridge card's own sentence; a Hermes
    /// approval without one leaves it to the apps (never Hermes' raw description as the line).
    #[test]
    fn an_answered_line_says_the_cards_sentence() {
        let kept = entry(json!({"run_id": "r1", "bip_summary": "Vie veut lancer un programme", "description": "dangerous"}));
        assert_eq!(answered_sentence(&kept).as_deref(), Some("Vie veut lancer un programme"));
        let own = entry(json!({"run_id": "bip-ok-1", "description": "Vie veut supprimer « Dentiste » de ton calendrier"}));
        assert_eq!(answered_sentence(&own).as_deref(), Some("Vie veut supprimer « Dentiste » de ton calendrier"));
        assert_eq!(answered_sentence(&entry(json!({"run_id": "r1", "description": "recursive delete"}))), None);
        assert_eq!(answered_sentence(&entry(json!({"run_id": "bip-ok-2", "description": "  "}))), None);
    }

    /// The plain words of a Hermes approval reach its kept answer (runs.rs records the hub item, which has them).
    #[test]
    fn the_kept_answer_keeps_the_plain_words() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let fields = entry(json!({"run_id": "r1", "request_id": "q1", "session_id": "s1", "choice": "once", "via": "app",
                                  "command": "rm -rf build", "bip_summary": "Vie veut supprimer des fichiers",
                                  "bip_detail": "rm -rf build"}));
        crate::approvals_log::record(&config, "vie", &fields).unwrap();
        let kept = crate::approvals_log::list(&config, "vie", Some("s1"));
        assert_eq!(kept[0]["bip_summary"], json!("Vie veut supprimer des fichiers"));
        assert_eq!(answered_sentence(&kept[0]).as_deref(), Some("Vie veut supprimer des fichiers"));
    }
}
