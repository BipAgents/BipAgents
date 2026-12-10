//! The agents' MCP sessions (`/v1/agent-tools/mcp`, agent_tools.rs): an agent sees a new tool as soon as the person
//! gives it one (a mailbox's calendar, the phone's calendar, the contacts, the weather…), without anybody restarting
//! it (Alex, 2026-10-28: « Personne ne va redémarrer ses agents soi-même »).
//!
//! `initialize` hands out an `Mcp-Session-Id`, kept in memory with the agent it belongs to and the tool set
//! (`version_of(tools_for(…))`) that session last listed. The client's GET opens the session's server stream; when the
//! agent's tool set differs from what the session listed, `notifications/tools/list_changed` goes down that stream
//! (and, as a fallback, before the result of a `tools/call` answered as SSE). Hermes' MCP client re-lists on it and
//! refreshes the live agent's tools (tools/mcp_tool_health.py). The tool list a model sees never changes unless the
//! tools really did (the prompt cache): nothing is sent while the fingerprint is the same, and once per new set.
//!
//! A Hermes that never re-lists (an old self-install, a client without the stream) sees its new tools at its next
//! restart (the nightly restart of idle agents).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::config::{AgentConfig, Config};

/// An open stream sleeps until something that may change its agent's tools pokes it (`poke`: the configuration, a
/// request that changed something, a tool call). A tool set can also follow the clock or a file nothing pokes for
/// (a card that expires, an offer's kinds « here, now »): it is worked out again when older than this, and a stream
/// looks at least this often (review 10/12: 5-7 min at 300 s with the keepalive). Lab 09/12: a look every 5 s on
/// every stream was a quarter of a core at rest (15 profiles); one a minute, its print shared, is nothing.
pub const SAFETY_SECONDS: f64 = 60.0;
/// A comment line on an idle stream, so the client keeps it open: Hermes' MCP client reads with a 300 s timeout
/// (tools/mcp/transport.py, v0.23.6), so half of it. Its own `ping` comes every 180 s (`keepalive_interval`, not set
/// in our entries). The place's HAProxy keeps a connection 6 h (seat-agent.py); local agents reach 127.0.0.1.
pub const KEEPALIVE_SECONDS: f64 = 150.0;
/// Sessions kept at most (the least recently used dropped first): a client that never says DELETE.
const MAX_SESSIONS: usize = 2000;

pub const LIST_CHANGED: &str = r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#;

/// A tool set worked out: for which poke, when.
struct Print {
    generation: u64,
    at: Instant,
    print: String,
}

/// The tool sets worked out, by configuration (its address: a changed configuration is a new one) and agent.
static PRINTS: LazyLock<Mutex<HashMap<(usize, String), Print>>> = LazyLock::new(Default::default);
/// How many times each agent's tool set was worked out (`worked_out`).
static WORKED: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);

/// The tool set's fingerprint for `agent`: worked out once per poke (at most `SAFETY_SECONDS` old) for all its
/// streams and the restarter (agent_restart.rs), not once per stream and look.
pub fn fingerprint(config: &Config, agent: &AgentConfig) -> String {
    let generation = SESSIONS.generation();
    let key = (config as *const Config as usize, agent.name.clone());
    if let Some(kept) = lock(&PRINTS).get(&key) {
        if kept.generation == generation && kept.at.elapsed().as_secs_f64() < SAFETY_SECONDS {
            return kept.print.clone();
        }
    }
    let print = crate::agent_tools::version_of(&crate::agent_tools::tools_for(config, agent));
    *lock(&WORKED).entry(agent.name.clone()).or_default() += 1;
    let mut prints = lock(&PRINTS);
    prints.retain(|_, p| p.generation == generation); // those of before a poke never serve again
    prints.insert(key, Print { generation, at: Instant::now(), print: print.clone() });
    print
}

/// How many times `agent`'s tool set was worked out in this process (tests, benches).
pub fn worked_out(agent: &str) -> u64 {
    lock(&WORKED).get(agent).copied().unwrap_or(0)
}

#[derive(Debug)]
struct Session {
    agent: String,
    /// What this session last listed (None: not yet, nothing to tell it).
    listed: Option<String>,
    /// When it listed (Unix time).
    listed_at: f64,
    /// A set other than the one it listed, and since when it was seen (Unix time).
    differs: Option<(String, f64)>,
    /// The set it was last told about (once per set).
    notified: Option<String>,
    /// Each GET stream opened gets the next number; an older stream of the session ends.
    stream: u64,
    used: Instant,
}

impl Session {
    /// `fingerprint` (not the listed set) seen at `now`: the time kept from its first sight.
    fn note_difference(&mut self, fingerprint: &str, now: f64) {
        if self.differs.as_ref().is_none_or(|(set, _)| set != fingerprint) {
            self.differs = Some((fingerprint.to_string(), now));
        }
    }
}

#[derive(Default)]
pub struct Sessions {
    sessions: Mutex<HashMap<String, Session>>,
    changed: Notify,
    /// New agents whose first turn waits for their tools (agents_admin.rs `tools_loaded`).
    first_turns: Mutex<std::collections::HashSet<String>>,
    /// New agents still being prepared after their creation answered (agent_prepare.rs): their turns wait.
    preparing: Mutex<std::collections::HashSet<String>>,
    /// A session listed its tools.
    listing: Notify,
    /// The pokes so far (a stream busy when one came still sees it).
    generation: AtomicU64,
    /// A stream stopped being the one to serve (DELETE, a newer stream).
    ended: Notify,
}

/// How long a new agent's first turn waits for its Hermes to list the bridge's tools (its gateway restarting once the
/// hub is calm); then it goes on without them.
pub const FIRST_TURN_WAIT: Duration = Duration::from_secs(20);

/// How long a turn of a new agent waits for its preparation (agent_prepare.rs: a spare's takes about 2 s, a profile
/// made when no spare was left 10 to 60 s, longer at the end of a burst); then it goes, and fails as it would.
pub const PREPARE_WAIT: Duration = Duration::from_secs(240);

pub static SESSIONS: LazyLock<Sessions> = LazyLock::new(Sessions::default);

/// Something that may change an agent's tools happened (a config change, a mailbox, a registration): the open
/// streams check now instead of at their next tick.
pub fn poke() {
    SESSIONS.poke();
}

/// Pokes when dropped (a request handled, whichever way it returned).
pub struct PokeOnDrop;

impl Drop for PokeOnDrop {
    fn drop(&mut self) {
        poke();
    }
}

/// The middleware (app.rs, around the routed app): a request that may have changed something (any successful
/// POST, PUT, PATCH or DELETE: a switch in Réglages, a mailbox connected, a card answered, a service's sign-in coming
/// back…) pokes the streams. Not the agents' own MCP requests (`/v1/agent-tools/…`: Hermes pings every 180 s; their
/// tool calls poke themselves, agent_tools.rs).
pub async fn poke_after_change(request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    let mut changes = changes(request.method(), request.uri().path());
    let mut request = request;
    if !changes && other_tools_server(request.method(), request.uri().path()) {
        // (review 10/12) the agents' other MCP servers (pay, vault, connectors, checkout, files, link): a tool call
        // there may change a tool set (a card used, a connector signed in); their pings and lists don't. Their
        // handlers take the whole body anyway.
        let (parts, body) = request.into_parts();
        let bytes = axum::body::to_bytes(body, OTHER_SERVERS_BODY_LIMIT).await.unwrap_or_default();
        changes = is_tool_call(&bytes);
        request = axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes));
    }
    let response = next.run(request).await;
    if changes && (response.status().is_success() || response.status().is_redirection()) {
        poke();
    }
    response
}

/// The largest body read to tell an agent tool call from a ping on the other MCP servers (as their handlers allow).
const OTHER_SERVERS_BODY_LIMIT: usize = 64 * 1024 * 1024;

/// A POST to one of the agents' MCP servers other than `/v1/agent-tools/mcp` (whose calls poke themselves).
pub fn other_tools_server(method: &axum::http::Method, path: &str) -> bool {
    *method == axum::http::Method::POST && path.starts_with("/v1/agent-tools/") && path != crate::agent_tools::PATH
}

/// A JSON-RPC body whose method is `tools/call`.
pub fn is_tool_call(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .is_some_and(|v| v.get("method").and_then(serde_json::Value::as_str) == Some("tools/call"))
}

/// The tool set the session just listed (`tools/list`, agent_tools.rs) kept as `agent`'s fingerprint for this poke:
/// the streams and the restarter then compare with what it was given, never with an older one kept up to
/// `SAFETY_SECONDS` (review 10/12: a spurious list_changed after each list).
/// `generation`: read before the list was worked out (re-check 10/12: a poke in between would keep the old list
/// under the new poke, its change told up to two minutes late).
pub fn listed_now(config: &Config, agent: &AgentConfig, print: &str, generation: u64) {
    let mut prints = lock(&PRINTS);
    if generation != SESSIONS.generation() {
        return; // a poke came meanwhile: the next look works the set out again
    }
    prints.retain(|_, p| p.generation == generation);
    prints.insert((config as *const Config as usize, agent.name.clone()),
                  Print { generation, at: Instant::now(), print: print.to_string() });
}

/// Whether a request with `method` on `path` may change an agent's tools (`poke_after_change`).
pub fn changes(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    matches!(*method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE) && !path.starts_with("/v1/agent-tools/")
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a session id stands for an agent's request.
#[derive(Debug, PartialEq, Eq)]
pub enum Known {
    Yes,
    /// Not known (a bridge restarted since): taken on for this agent.
    Adopted,
    /// Another agent's.
    Other,
}

impl Sessions {
    /// Something may have changed an agent's tools: the streams look now.
    pub fn poke(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    /// The pokes so far.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// A new session for `agent` (at `initialize`).
    pub fn open(&self, agent: &str) -> String {
        let id = crate::py::token_urlsafe(24);
        let mut sessions = lock(&self.sessions);
        if sessions.len() >= MAX_SESSIONS {
            if let Some(oldest) = sessions.iter().min_by_key(|(_, s)| s.used).map(|(k, _)| k.clone()) {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(
            id.clone(),
            Session {
                agent: agent.to_string(),
                listed: None,
                listed_at: 0.0,
                differs: None,
                notified: None,
                stream: 0,
                used: Instant::now(),
            },
        );
        id
    }

    /// The session `id` for a request of `agent`. An unknown one (this bridge restarted while the client kept its
    /// session) is taken on, with `baseline` as what it listed: the `?v=` of its URL, the tools' version when its
    /// entry was written.
    pub fn check(&self, id: &str, agent: &str, baseline: Option<&str>) -> Known {
        let mut sessions = lock(&self.sessions);
        if let Some(session) = sessions.get_mut(id) {
            if session.agent != agent {
                return Known::Other;
            }
            session.used = Instant::now();
            return Known::Yes;
        }
        sessions.insert(
            id.to_string(),
            Session {
                agent: agent.to_string(),
                listed: baseline.filter(|v| !v.is_empty()).map(str::to_string),
                listed_at: crate::py::time_time(),
                differs: None,
                notified: None,
                stream: 0,
                used: Instant::now(),
            },
        );
        Known::Adopted
    }

    /// Session `id` listed `fingerprint`.
    pub fn listed(&self, id: &str, fingerprint: &str) {
        if let Some(session) = lock(&self.sessions).get_mut(id) {
            if session.listed.is_none() {
                tracing::info!(target: "bipbridge::agents", agent = %session.agent, "tools listed");
            }
            session.listed = Some(fingerprint.to_string());
            session.listed_at = crate::py::time_time();
            session.differs = None;
            session.notified = None;
        }
        self.listing.notify_waiters();
    }

    /// `agent`'s first turn waits for its tools ([`Self::first_turn`]).
    pub fn hold_first_turn(&self, agent: &str) {
        lock(&self.first_turns).insert(agent.to_string());
    }

    /// No turn of `agent` waits any more (its tools listed, or its gateway restarted).
    pub fn release_first_turn(&self, agent: &str) {
        lock(&self.first_turns).remove(agent);
        self.listing.notify_waiters();
    }

    /// `agent` was just created and is being prepared (agent_prepare.rs): its turns wait ([`Self::prepared`]).
    pub fn hold_preparing(&self, agent: &str) {
        lock(&self.preparing).insert(agent.to_string());
    }

    /// `agent`'s preparation is over: the turns it held go.
    pub fn release_preparing(&self, agent: &str) {
        lock(&self.preparing).remove(agent);
        self.listing.notify_waiters();
    }

    /// Whether `agent` is still being prepared.
    pub fn preparing(&self, agent: &str) -> bool {
        lock(&self.preparing).contains(agent)
    }

    /// Before a turn of `agent` starts: a new agent still being prepared waits for the end of it, at most `limit`
    /// (its person's message, another agent's, a routine's: kept, then passed on, never refused). Whether it waited.
    pub async fn prepared(&self, agent: &str, limit: Duration) -> bool {
        if !self.preparing(agent) {
            return false;
        }
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let released = self.listing.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            if !self.preparing(agent) {
                break;
            }
            if tokio::time::timeout_at(deadline, released).await.is_err() {
                tracing::warn!(target: "bipbridge::agents", agent, "turn of a new agent: its preparation took too long, it goes");
                break;
            }
        }
        true
    }

    /// Before a turn of `agent` starts: a new agent still being prepared waits for it ([`Self::prepared`]); one held
    /// by `hold_first_turn` waits until its Hermes has listed the bridge's tools, at most `limit`, once (the turns
    /// after it never wait). Whether it waited.
    pub async fn first_turn(&self, agent: &str, limit: Duration) -> bool {
        let prepared = self.prepared(agent, PREPARE_WAIT).await;
        if !lock(&self.first_turns).contains(agent) {
            return prepared;
        }
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let listed = self.listing.notified();
            tokio::pin!(listed);
            listed.as_mut().enable();
            if self.has_listed(agent) || !lock(&self.first_turns).contains(agent) {
                break;
            }
            if tokio::time::timeout_at(deadline, listed).await.is_err() {
                tracing::info!(target: "bipbridge::agents", agent, "first turn without its tools: waited long enough");
                break;
            }
        }
        lock(&self.first_turns).remove(agent);
        true
    }

    /// Whether session `id` should be told its tools changed (`fingerprint`: the set now). True once per new set,
    /// and never for a session that hasn't listed yet or listed this very set.
    pub fn due(&self, id: &str, fingerprint: &str) -> bool {
        let mut sessions = lock(&self.sessions);
        let Some(session) = sessions.get_mut(id) else { return false };
        let Some(listed) = session.listed.as_deref() else { return false };
        let same = listed == fingerprint;
        if !same {
            session.note_difference(fingerprint, crate::py::time_time());
        }
        if same || session.notified.as_deref() == Some(fingerprint) {
            return false;
        }
        session.notified = Some(fingerprint.to_string());
        true
    }

    /// A GET stream opens for session `id`: its number (an older stream of the session ends).
    pub fn new_stream(&self, id: &str) -> Option<u64> {
        let mut sessions = lock(&self.sessions);
        let session = sessions.get_mut(id)?;
        session.stream += 1;
        let number = session.stream;
        drop(sessions);
        self.ended.notify_waiters(); // the older stream ends now
        Some(number)
    }

    /// Whether stream number `stream` of session `id` is still the one to serve.
    pub fn serves(&self, id: &str, stream: u64) -> bool {
        lock(&self.sessions).get(id).is_some_and(|s| s.stream == stream)
    }

    /// DELETE: the session ends (only the agent's own).
    pub fn end(&self, id: &str, agent: &str) -> bool {
        let mut sessions = lock(&self.sessions);
        if sessions.get(id).is_some_and(|s| s.agent == agent) {
            sessions.remove(id);
            drop(sessions);
            self.ended.notify_waiters(); // its stream ends now
            true
        } else {
            false
        }
    }

    /// Whether `agent`'s Hermes has listed the bridge's tools in a session this bridge knows: it has them.
    pub fn has_listed(&self, agent: &str) -> bool {
        lock(&self.sessions).values().any(|s| s.agent == agent && s.listed.is_some())
    }

    /// Whether an agent other than `agent` has listed the bridge's tools: this bridge's Hermes connect to it as
    /// soon as they load a profile, so one that hasn't for `agent` did not load its entry.
    pub fn others_listed(&self, agent: &str) -> bool {
        lock(&self.sessions).values().any(|s| s.agent != agent && s.listed.is_some())
    }

    /// The agents whose tools now (`current(agent)`, None: no such agent any more) differ from what their latest
    /// listing session listed, each with since when (Unix time: the first time this bridge saw the difference, at
    /// the latest `now`). An agent with no session that listed isn't stale.
    pub fn stale(&self, current: impl Fn(&str) -> Option<String>, now: f64) -> Vec<(String, f64)> {
        let mut sessions = lock(&self.sessions);
        let mut latest: HashMap<String, &mut Session> = HashMap::new();
        for session in sessions.values_mut().filter(|s| s.listed.is_some()) {
            match latest.get(&session.agent) {
                Some(kept) if kept.listed_at >= session.listed_at => {}
                _ => {
                    latest.insert(session.agent.clone(), session);
                }
            }
        }
        let mut out = Vec::new();
        for (agent, session) in latest {
            let Some(print) = current(&agent) else { continue };
            if session.listed.as_deref() == Some(print.as_str()) {
                session.differs = None;
                continue;
            }
            session.note_difference(&print, now);
            out.push((agent, session.differs.as_ref().map(|(_, since)| *since).unwrap_or(now)));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// A stream's sleep: until a poke after `seen` (the generation at its last look), until stream `number` of
    /// session `id` stops being the one to serve, or `seconds`.
    pub async fn wait_stream(&self, id: &str, number: u64, seen: u64, seconds: f64) {
        let poked = self.changed.notified();
        let ended = self.ended.notified();
        tokio::pin!(poked, ended);
        poked.as_mut().enable();
        ended.as_mut().enable();
        if self.generation() != seen || !self.serves(id, number) {
            return;
        }
        tokio::select! {
            _ = poked => {}
            _ = ended => {}
            _ = tokio::time::sleep(Duration::from_secs_f64(seconds)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_told_once_per_new_tool_set() {
        let s = Sessions::default();
        let id = s.open("vie");
        assert!(!s.due(&id, "aaa"), "not listed yet: it lists anyway");
        s.listed(&id, "aaa");
        assert!(!s.due(&id, "aaa"), "the same set: nothing (the prompt cache)");
        assert!(s.due(&id, "bbb"));
        assert!(!s.due(&id, "bbb"), "once");
        assert!(s.due(&id, "ccc"), "another change before it re-listed");
        s.listed(&id, "ccc");
        assert!(!s.due(&id, "ccc"));
        assert!(!s.due("nope", "ccc"));
    }

    #[test]
    fn a_new_agent_has_its_tools_once_its_hermes_listed_them() {
        // agents_admin.rs `tools_loaded`: waited for only where another agent listed already
        let s = Sessions::default();
        assert!(!s.others_listed("lea") && !s.has_listed("lea"));
        let vie = s.open("vie");
        assert!(!s.others_listed("lea"), "opened but not listed: no proof yet");
        s.listed(&vie, "aaa");
        assert!(s.others_listed("lea") && !s.others_listed("vie"));
        let lea = s.open("lea");
        assert!(!s.has_listed("lea"));
        s.listed(&lea, "aaa");
        assert!(s.has_listed("lea"));
    }

    /// Alex 2/12: an agent is created at once, prepared after; a turn meanwhile (its person's, another agent's) is
    /// kept and goes when the preparation ends, never refused.
    #[tokio::test]
    async fn a_turn_waits_for_the_new_agents_preparation() {
        let s = std::sync::Arc::new(Sessions::default());
        assert!(!s.first_turn("lea", Duration::from_secs(5)).await, "not being prepared: never waits");
        s.hold_preparing("lea");
        assert!(s.preparing("lea"));
        let (waiter, started) = (s.clone(), Instant::now());
        let turn = tokio::spawn(async move { waiter.first_turn("lea", Duration::from_secs(10)).await });
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!turn.is_finished(), "kept while it is prepared");
        s.release_preparing("lea");
        assert!(turn.await.unwrap());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!s.preparing("lea") && !s.first_turn("lea", Duration::from_secs(5)).await);
        // past its limit it goes anyway
        s.hold_preparing("max");
        let started = Instant::now();
        assert!(s.prepared("max", Duration::from_millis(200)).await);
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    #[tokio::test]
    async fn a_new_agents_first_turn_waits_for_its_tools() {
        let s = std::sync::Arc::new(Sessions::default());
        // not held: never waits
        assert!(!s.first_turn("lea", Duration::from_secs(5)).await);
        // held: goes as soon as its Hermes lists the tools
        s.hold_first_turn("lea");
        let id = s.open("lea");
        let (waiter, started) = (s.clone(), Instant::now());
        let turn = tokio::spawn(async move { waiter.first_turn("lea", Duration::from_secs(10)).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!turn.is_finished(), "still waiting");
        s.listed(&id, "aaa");
        assert!(turn.await.unwrap());
        assert!(started.elapsed() < Duration::from_secs(5));
        // once: the next turn doesn't wait
        assert!(!s.first_turn("lea", Duration::from_secs(5)).await);
        // never listed: it goes after the limit, once
        s.hold_first_turn("max");
        let started = Instant::now();
        assert!(s.first_turn("max", Duration::from_millis(200)).await);
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(!s.first_turn("max", Duration::from_secs(5)).await);
        // released (its gateway restarted): goes at once
        s.hold_first_turn("zoe");
        let waiter = s.clone();
        let turn = tokio::spawn(async move { waiter.first_turn("zoe", Duration::from_secs(10)).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        s.release_first_turn("zoe");
        assert!(turn.await.unwrap());
    }

    #[test]
    fn stale_agents_are_those_whose_latest_session_listed_another_set() {
        let s = Sessions::default();
        let tools: HashMap<&str, &str> = [("vie", "bbb"), ("coach", "kkk"), ("guide", "ggg")].into_iter().collect();
        let current = |a: &str| tools.get(a).map(|v| v.to_string());
        assert!(s.stale(current, 100.0).is_empty(), "no session: not stale");
        let old = s.open("vie");
        s.listed(&old, "aaa");
        let id = s.open("vie");
        assert!(s.stale(current, 100.0).len() == 1, "the session that listed counts, not the one that didn't yet");
        s.listed(&id, "aaa");
        let coach = s.open("coach");
        s.listed(&coach, "kkk");
        s.open("guide"); // never listed
        assert_eq!(s.stale(current, 200.0), vec![("vie".to_string(), 200.0)], "its latest listing session's");
        assert_eq!(s.stale(current, 300.0), vec![("vie".to_string(), 200.0)], "since its first sight");
        s.listed(&id, "bbb");
        assert!(s.stale(current, 400.0).is_empty(), "its latest session listed the new set");
        let gone = |a: &str| if a == "vie" { None } else { current(a) };
        s.listed(&id, "zzz");
        assert!(s.stale(gone, 500.0).is_empty(), "an agent removed: not stale");
    }

    #[test]
    fn sessions_belong_to_their_agent() {
        let s = Sessions::default();
        let id = s.open("vie");
        assert_eq!(s.check(&id, "vie", None), Known::Yes);
        assert_eq!(s.check(&id, "coach", None), Known::Other);
        assert!(!s.end(&id, "coach"));
        assert!(s.end(&id, "vie"));
        // a bridge restarted: the client's session taken on, its URL's version as what it listed
        assert_eq!(s.check(&id, "vie", Some("aaa")), Known::Adopted);
        assert!(!s.due(&id, "aaa") && s.due(&id, "bbb"));
        assert_eq!(s.check("other", "vie", Some("")), Known::Adopted);
        assert!(!s.due("other", "bbb"), "no version: nothing known, nothing told");
    }

    /// Lab 09/12: every open stream woke every 5 s to work its agent's tool set out again (~87 streams at rest on a
    /// place of 15 profiles: a quarter of a core). A stream now waits for a poke, for its end, or for its keepalive.
    #[tokio::test]
    async fn a_stream_wakes_at_once_on_a_poke_or_its_end_and_not_before() {
        let s = std::sync::Arc::new(Sessions::default());
        let id = s.open("vie");
        let number = s.new_stream(&id).unwrap();
        let wait = |seen: u64, number: u64| {
            let (s, id) = (s.clone(), id.clone());
            tokio::spawn(async move { s.wait_stream(&id, number, seen, 300.0).await })
        };
        let quick = Duration::from_millis(500);
        // nothing happens: it sleeps
        let waiting = wait(s.generation(), number);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waiting.is_finished(), "no poke, no end: it waits");
        // a poke: at once
        s.poke();
        tokio::time::timeout(quick, waiting).await.expect("woken by the poke").unwrap();
        // a poke between its look and its wait (it was busy): not lost
        let seen = s.generation();
        s.poke();
        tokio::time::timeout(quick, wait(seen, number)).await.expect("a poke it missed").unwrap();
        // a newer stream of the session: the older one at once
        let waiting = wait(s.generation(), number);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let newer = s.new_stream(&id).unwrap();
        tokio::time::timeout(quick, waiting).await.expect("woken by the newer stream").unwrap();
        // DELETE: at once
        let waiting = wait(s.generation(), newer);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        s.end(&id, "vie");
        tokio::time::timeout(quick, waiting).await.expect("woken by its end").unwrap();
        // its time: the keepalive's
        let id = s.open("vie");
        let number = s.new_stream(&id).unwrap();
        let started = Instant::now();
        s.wait_stream(&id, number, s.generation(), 0.2).await;
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn a_request_that_may_change_something_pokes_the_agents_own_mcp_requests_dont() {
        use axum::http::Method;
        assert!(changes(&Method::PATCH, "/v1/agents/vie/settings"));
        assert!(changes(&Method::POST, "/v1/approve") && changes(&Method::DELETE, "/v1/agents/vie/connectors/x"));
        assert!(changes(&Method::POST, "/connections/callback"), "a service's sign-in coming back");
        assert!(!changes(&Method::GET, "/v1/agents"), "a read");
        assert!(!changes(&Method::POST, "/v1/agent-tools/mcp") && !changes(&Method::POST, "/v1/agent-tools/vault"));
    }

    #[test]
    fn a_tool_call_on_the_agents_other_servers_pokes_their_pings_and_lists_dont() {
        use axum::http::Method;
        for path in ["/v1/agent-tools/pay", "/v1/agent-tools/vault", "/v1/agent-tools/connectors",
                     "/v1/agent-tools/checkout", "/v1/agent-tools/files", "/v1/agent-tools/link"] {
            assert!(other_tools_server(&Method::POST, path), "{path}");
        }
        assert!(!other_tools_server(&Method::POST, crate::agent_tools::PATH), "its calls poke themselves");
        assert!(!other_tools_server(&Method::GET, "/v1/agent-tools/vault"));
        assert!(is_tool_call(br#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"pay"}}"#));
        for body in [&br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#[..], br#"{"method":"tools/list"}"#, b"", b"not json"] {
            assert!(!is_tool_call(body));
        }
    }

    #[tokio::test]
    async fn the_middleware_hands_the_body_on_whole_and_pokes_after_a_tool_call() {
        use tower::ServiceExt;
        let app = axum::Router::new()
            .route("/v1/agent-tools/vault", axum::routing::post(|body: axum::body::Bytes| async move { body }))
            .layer(axum::middleware::from_fn(poke_after_change));
        let call = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"x"}}"#;
        let before = SESSIONS.generation();
        let request = axum::http::Request::post("/v1/agent-tools/vault").body(axum::body::Body::from(call)).unwrap();
        let response = app.oneshot(request).await.unwrap();
        let got = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        assert_eq!(&got[..], call.as_bytes());
        assert!(SESSIONS.generation() > before);
    }

    #[test]
    fn a_newer_stream_replaces_the_older() {
        let s = Sessions::default();
        let id = s.open("vie");
        let first = s.new_stream(&id).unwrap();
        assert!(s.serves(&id, first));
        let second = s.new_stream(&id).unwrap();
        assert!(!s.serves(&id, first) && s.serves(&id, second));
        s.end(&id, "vie");
        assert!(!s.serves(&id, second) && s.new_stream(&id).is_none());
    }
}
