//! Push notifications to the agent's registered devices.
//!
//! What the agent said never travels in clear: a push carries the pointer (docs/conversations.md §9.3) and a neutral
//! line (`notif.<type>`, the phones translate it); a phone that gave its key (`devices.push_key`) gets the words sealed
//! for it in `enc` (seal.rs), opened by its Notification Service Extension. A phone without a key gets the neutral
//! line only.

use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::apns::{ApnsClient, ApnsResult, SendOptions};
use crate::config::SharedConfig;
use crate::fcm::FcmClient;
use crate::logs::{redact6, J};
use crate::notifications::{BoiteFrom, Kind};
use crate::relay::RelayClient;
use crate::store::{Row, Store};
use crate::Dict;

/// Python-compatible text helpers shared by the push-runs modules (whitespace, slicing, exception names).
#[path = "push_runs/pyx.rs"]
pub mod pyx;

/// Every notification as data and its pure builder (the contract's function, contracts/notifications/).
#[path = "push_runs/notices.rs"]
pub mod notices;
use notices::{Context, Notice, Pointer};

/// Sealed notifications: the words for each device's own key, a neutral line in clear (refonte phase 5).
#[path = "push_runs/seal.rs"]
pub mod seal;

/// The lines a sealed push shows, written here: in the language of the agent it comes from (« fr », « en », « de »,
/// « es »; Alex, 2026-11-01: « Veut écrire à … » reached an English person).
pub fn approval_line(lang: &str, command: &str) -> String {
    use crate::approval_text::{colon, pick};
    let said = pick(lang, "Approbation requise", "Approval needed", "Freigabe nötig", "Se necesita tu permiso");
    format!("{said}{}{}", colon(lang), preview(command, 120))
}

/// « Veut écrire à x@y » (an e-mail held for a new address, agent_email.rs).
pub fn email_held_line(lang: &str, to: &str) -> String {
    match lang {
        "fr" => format!("Veut écrire à {to}"),
        "de" => format!("Will {to} schreiben"),
        "es" => format!("Quiere escribir a {to}"),
        _ => format!("Wants to write to {to}"),
    }
}

/// Python's truthiness of an optional str (`if x:`).
fn given(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

/// `_preview(text, limit=160)`: whitespace squashed, cut with « … ».
pub fn preview(text: &str, limit: usize) -> String {
    let text = pyx::squash(text);
    if pyx::len(&text) <= limit {
        return text;
    }
    format!("{}…", pyx::rstrip(pyx::head(&text, limit.saturating_sub(1))))
}

fn object(value: Value) -> Dict {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The APNs category of a notification: Hermes' approvals (one command, all of it in the notification) have
/// « Approuver une fois / Refuser »; the bridge's own cards (a site, an account, a connector, a secret, a mail card)
/// `BRIDGE_CARD`, which no released app knows, so they show no button and a tap opens the card (Alex, 2026-11-05: a
/// sites card allowed from its notification allowed its first host only; « CARD » had « Autoriser une fois » on the
/// iPhone, « MESSAGE » « Répondre »); the others « Répondre ».
pub fn category(kind: Kind) -> &'static str {
    match kind {
        Kind::Approval => "APPROVAL",
        Kind::Connector | Kind::Secret | Kind::MailCard => BRIDGE_CARD,
        _ => "MESSAGE",
    }
}

/// The category of the bridge's own cards (`category`): never answered from the notification.
pub const BRIDGE_CARD: &str = "BRIDGE_CARD";

/// A notification's push (docs/conversations.md §9.3): the neutral line (`notif.<type>`: no title, no words; a device
/// with a key gets them sealed, `PushService::fanout`), `thread-id` per conversation (`<agent>/<c>`, the
/// agent's when it is about none), the badge (the journal's unread total), then the pointer: `v`, `n`, `t`, `agent`,
/// `c`, `m`, `r` (the run / request / card / job it is about) and an approval's or question's own fields (`run_id`,
/// `request_id`, `choices`: what its buttons answer).
#[allow(clippy::too_many_arguments)]
pub fn payload(
    kind: Kind,
    agent: &str,
    n: &str,
    thread: Option<&str>,
    message: Option<&str>,
    reference: Option<&str>,
    badge: i64,
    extra: &Dict,
) -> Dict {
    let thread_id = thread.map(|c| format!("{agent}/{c}")).unwrap_or_else(|| agent.to_string());
    let mut out = object(json!({
        "aps": {"alert": {"loc-key": kind.body_key(), "body": kind.body_key()}, "thread-id": thread_id, "mutable-content": 1,
                "category": category(kind), "sound": "default", "badge": badge},
        "v": 2, "n": n, "t": kind.as_str(), "agent": agent,
    }));
    for (key, value) in [("c", thread), ("m", message), ("r", reference)] {
        if let Some(v) = given(value) {
            out.insert(key.into(), json!(v));
        }
    }
    for (k, v) in extra {
        if !v.is_null() {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// `silent_payload(agent, reason, **extra)`: extras that are None are left out.
pub fn silent_payload(agent: &str, reason: &str, extra: &Dict) -> Dict {
    let mut payload = object(json!({"aps": {"content-available": 1}, "agent": agent, "reason": reason}));
    for (k, v) in extra {
        if !v.is_null() {
            payload.insert(k.clone(), v.clone());
        }
    }
    payload
}

/// Who sends a push: Apple's APNs (this bridge's .p8 key), Google's FCM (the Firebase service account), or a relay
/// (another bridge's, the publisher's). Python passes any of them where it expects « a client with `send` ».
#[derive(Clone)]
pub enum Sender {
    Apns(Arc<ApnsClient>),
    Fcm(Arc<FcmClient>),
    Relay(Arc<RelayClient>),
}

impl Sender {
    pub async fn send(&self, device_token: &str, payload: &Value, options: &SendOptions) -> ApnsResult {
        match self {
            Sender::Apns(c) => c.send(device_token, payload, options).await,
            Sender::Fcm(c) => c.send(device_token, payload, options).await,
            Sender::Relay(c) => c.send(device_token, payload, options).await,
        }
    }

    /// `send`, with what Python lets through as an exception (an unreadable key, an answer that is not JSON…).
    pub async fn try_send(
        &self,
        device_token: &str,
        payload: &Value,
        options: &SendOptions,
    ) -> anyhow::Result<ApnsResult> {
        match self {
            Sender::Apns(c) => c.try_send(device_token, payload, options).await,
            Sender::Fcm(c) => c.try_send(device_token, payload, options).await,
            Sender::Relay(c) => c.try_send(device_token, payload, options).await,
        }
    }
}

pub(crate) struct PreparedNotice {
    thread: Option<String>,
    message: Option<String>,
    title: String,
    key: String,
    pub(crate) settled: Option<&'static str>,
    on_screen: bool,
}

impl PreparedNotice {
    pub(crate) fn row<'a>(&'a self, event: &'a Event, pointer: &'a Pointer) -> crate::notifications::NewRow<'a> {
        crate::notifications::NewRow {
            id: &pointer.n, agent: &event.agent, kind: event.kind.as_str(),
            thread: self.thread.as_deref(), message: self.message.as_deref(),
            ref_id: event.ref_id.as_deref(), session: event.session.as_deref(),
            title: &self.title, text: event.text.as_deref(), state: "open", dedupe: &self.key,
            created_at: event.at.as_deref(), push: self.settled, read: self.on_screen,
        }
    }
}

pub struct PushService {
    pub config: SharedConfig,
    pub store: Store,
    /// iPhones: APNs, or the relay of an install without an Apple key.
    pub apns: Option<Sender>,
    /// FcmClient, or the relay (RelayClient) for Android devices.
    pub android: Option<Sender>,
    /// The publisher's relay (RelayClient), for devices registered there (« relay »).
    pub service: Option<Arc<RelayClient>>,
    /// The Live Activities (and Android's progress notifications) following an agent's work (live_activities.rs).
    pub live: crate::live_activities::Registry,
    /// The conversations (threads.rs): where a notification points.
    pub threads: crate::threads::Link,
}

/// One notification to journal and push ([`PushService::emit`]).
#[derive(Clone, Debug)]
pub struct Event {
    pub agent: String,
    pub kind: Kind,
    /// The Hermes session it is about (resolved to its thread), or the room.
    pub session: Option<String>,
    pub room: Option<String>,
    /// The run / request / card / job / mail / meet id it is about.
    pub ref_id: Option<String>,
    /// Its text: kept in the journal (`GET /v1/notifications/{n}`), sealed for each phone with a key.
    pub text: Option<String>,
    /// What a sealed push shows when it isn't `text` (a Boîte message's words, a task's generic line).
    pub shown: Option<String>,
    /// Another title than the agent's name (a room's « <agent> · <room> »).
    pub title: Option<String>,
    /// The message id when the producer knows it (a Boîte message: `o_<id>`).
    pub message: Option<String>,
    /// Wait for the reply's message to be stored and point at it.
    pub wait: bool,
    /// Journaled for the Boîte, never pushed (a muted routine's report, a mail digest).
    pub quiet: bool,
    /// The dedupe key without the message (`<kind>:<agent>:` is put first; a reply's is its message once found).
    pub key: String,
    pub from: Option<BoiteFrom>,
    /// What an approval's or a question's buttons need (`run_id`, `request_id`, `choices`).
    pub extra: Dict,
    /// What `aps` gets besides its usual keys (an urgent payment's category and interruption level).
    pub aps: Dict,
    /// The collapse id of a notification that replaces an earlier one (an approval's request); None for the others.
    pub collapse: Option<String>,
    /// When it happened, when not now: a Boîte message's arrival (its row's `created_at`, the order the Boîte shows).
    pub at: Option<String>,
}

impl Event {
    pub fn new(agent: &str, kind: Kind, key: impl Into<String>) -> Event {
        Event {
            agent: agent.to_string(),
            kind,
            session: None,
            room: None,
            ref_id: None,
            text: None,
            shown: None,
            title: None,
            message: None,
            wait: false,
            quiet: false,
            key: key.into(),
            from: None,
            extra: Dict::new(),
            aps: Dict::new(),
            collapse: None,
            at: None,
        }
    }

    fn session(mut self, session: Option<&str>) -> Self {
        self.session = given(session).map(str::to_string);
        self
    }

    fn reference(mut self, id: &str) -> Self {
        self.ref_id = Some(id.to_string()).filter(|i| !i.is_empty());
        self
    }

    /// The text kept and sealed.
    fn text(mut self, text: Option<&str>) -> Self {
        self.text = given(text).map(str::to_string);
        self
    }

    fn collapse(mut self, id: impl Into<String>) -> Self {
        self.collapse = Some(id.into());
        self
    }

    fn with(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.into(), value);
        self
    }
}

impl PushService {
    pub fn new(
        config: SharedConfig,
        store: Store,
        apns: Option<Sender>,
        android: Option<Sender>,
        service: Option<Arc<RelayClient>>,
    ) -> Self {
        if apns.is_none() {
            tracing::warn!("APNs not configured: iPhone push notifications disabled");
        }
        PushService { config, store, apns, android, service, live: Default::default(), threads: Default::default() }
    }

    fn title(&self, agent: &str) -> String {
        let config = self.config.get();
        match config.agent(Some(agent)) {
            Some(cfg) => cfg.display_name.clone(),
            // an agent a relative shares with this person: « Cuisine (Alex) », not its id (agent_shares.rs)
            None => crate::agent_shares::shown_name(&config, agent).unwrap_or_else(|| agent.to_string()),
        }
    }

    /// What `notices` needs of the agent: its shown name and its language.
    pub(crate) fn context(&self, agent: &str) -> Context {
        Context { title: self.title(agent), lang: self.lang(agent).to_string() }
    }

    /// Journals and pushes `notice` (`emit`); a silent one is only pushed.
    async fn notify(&self, agent: &str, notice: Notice) -> usize {
        match notice.event(agent, &self.context(agent)) {
            Some(event) => self.emit(event).await,
            None => {
                let built = notices::build(agent, &self.context(agent), &notice, &Pointer::default());
                self.fanout(agent, built.payload, None, built.push_type, built.priority, None).await.unwrap_or_default()
            }
        }
    }

    /// The language `agent` writes in (« fr », « en », « de », « es »), for the lines written here.
    fn lang(&self, agent: &str) -> &'static str {
        crate::names::names(&crate::names::agent_language(&self.config.get(), agent)).lang
    }

    /// The one entry of every notification (docs/conversations.md §9.1): the conversation and the message it is
    /// about (a reply waits until stored), one journal row per event (a second producer of the same event is
    /// dropped), the rules (« Me prévenir »: notifications.rs), then the push of the pointer. Returns the devices
    /// reached.
    pub async fn emit(&self, mut event: Event) -> usize {
        let pointer = self.resolve_pointer(&mut event).await;
        let prepared = self.prepare_notice(&event, &pointer);
        if crate::threads::lab::enabled() && event.kind == Kind::Reply {
            if let Some(id) = &prepared.message {
                match crate::background_turn::lab_delivery::owns(&self.store, &event.agent, id).await {
                    Ok(false) => {}
                    Ok(true) => return 0,
                    Err(err) => {
                        tracing::warn!(agent=%event.agent,error=%err,"cannot verify native delivery");
                        return 0;
                    }
                }
            }
        }
        let kind = event.kind.as_str();
        let key = &prepared.key;
        let row = prepared.row(&event, &pointer);
        match crate::notifications::insert(&self.store, &row).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::info!(agent = %event.agent, kind = kind, key = %key, "notification already sent");
                return 0;
            }
            Err(exc) => {
                tracing::error!(exc = %format!("{exc:#}"), "notification not journaled");
                if event.kind == Kind::Reply && event.message.is_some() {
                    return 0; // leave the watch unacknowledged, never send a duplicate on resume
                }
            }
        }
        self.dispatch(event, pointer, prepared.settled).await
    }

    pub(crate) async fn resolve_pointer(&self, event: &mut Event) -> Pointer {
        let config = self.config.get();
        let threads = crate::threads::upgrade(&self.threads);
        let agent = config.agent(Some(&event.agent)).cloned();
        // the thread of its session (the main thread for a Boîte message, or a threadless family/scan/task note)
        // and the stored reply it waits for
        let (mut resolved, mut found) = (None, None);
        let mut threadless_note = false;
        let is_common_family = crate::family_thread::is_common(&config, &event.agent);
        if let (None, Some(threads), Some(agent)) = (&event.room, &threads, &agent) {
            if let (true, Some(session)) = (event.wait, &event.session) {
                let wait = config.push_message_wait_seconds;
                if let Some((t, m)) = threads.find_message(agent, session, event.ref_id.as_deref(), event.text.as_deref(), wait).await {
                    resolved = Some(t);
                    found = Some(m);
                }
            }
            if resolved.is_none() {
                let mut resolve_failed = false;
                resolved = match &event.session {
                    Some(session) => match threads.resolve(agent, session).await {
                        Ok(Some(t)) => Some(t.id),
                        Ok(None) => None,
                        Err(exc) => {
                            resolve_failed = true;
                            tracing::warn!(
                                exc = %format!("{exc:#}"),
                                agent = %event.agent,
                                session = %session,
                                kind = event.kind.as_str(),
                                "notification thread resolve failed"
                            );
                            None
                        }
                    },
                    None if event.kind == Kind::Boite => match threads.main(agent).await {
                        Ok(t) => Some(t.id),
                        Err(exc) => {
                            tracing::warn!(
                                exc = %format!("{exc:#}"),
                                agent = %event.agent,
                                kind = event.kind.as_str(),
                                "notification main thread lookup failed"
                            );
                            None
                        }
                    },
                    None => None,
                };
                // A family note, mail scan or genuinely threadless task report lands in the agent's main thread
                // (1.2: no Boîte). Skip this fallback when:
                // - `threads.resolve` failed for an explicit session (Hermes unreachable: never duplicate a
                //   session-backed task into a threadless outbox row in `main`);
                // - the agent is a family common agent (privacy guard: never write `outbox` into `t_famille`, and
                //   keep `resolved = None` so `on_screen` does not swallow the push while `t_famille` is open;
                //   opening the conversation still clears `thread_id IS NULL` rows via `/v1/notifications/read`).
                if resolved.is_none()
                    && !resolve_failed
                    && !is_common_family
                    && matches!(event.kind, Kind::Family | Kind::Scan | Kind::Task)
                {
                    match threads.main(agent).await {
                        Ok(t) => resolved = Some(t.id),
                        Err(exc) => {
                            tracing::warn!(
                                exc = %format!("{exc:#}"),
                                agent = %event.agent,
                                kind = event.kind.as_str(),
                                "notification main thread lookup failed for threadless note"
                            );
                        }
                    }
                    threadless_note = true;
                }
            }
        }
        // a background task's, a routine's or another hidden work conversation: the conversation the person sees for
        // it instead (design « Tâches sans sous-conversation » 09/12: every push opens it, never the hidden one, and
        // a message of the hidden one is not pointed at); a family agent's stay as they were (its common conversation
        // is every member's)
        if let (Some(threads), Some(agent), Some(session), Some(id)) = (&threads, &agent, &event.session, &resolved) {
            if !is_common_family && event.room.is_none() {
                if let Ok(Some(t)) = threads.get(id).await {
                    if t.hidden && t.kind != "main" {
                        if let Ok(shown) = threads.shown_thread(agent, session).await {
                            resolved = Some(shown.id);
                            found = None;
                            if event.kind == Kind::Reply {
                                event.message = None;
                            }
                        }
                    }
                }
            }
        }
        // A family note, mail scan or threadless task report lands in the agent's main thread so the person can read
        // it without the Boîte (1.2). Never write to a family agent's common thread: `family_thread::member_timeline`
        // serves `boite` rows to every member of the family (family_thread.rs:349).
        if threadless_note && event.message.is_none() && !is_common_family {
            if let Some(body) = event.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let dedupe = format!("{}:{}:{}", event.kind.as_str(), event.agent, event.key);
                let extra = crate::store::NewOutbox {
                    ntfy_id: Some(dedupe),
                    title: event.title.clone(),
                    session_id: None,
                    attachments: None,
                };
                match self.store.add_outbox(&event.agent, body, extra).await {
                    Ok(Some(outbox_row)) => {
                        if let Some(oid) = outbox_row["id"].as_str() {
                            event.message = Some(format!("o_{oid}"));
                        }
                        if let Some(threads) = &threads {
                            threads.touch(&event.agent, None, "boite").await;
                        }
                    }
                    Ok(None) => {}
                    Err(exc) => {
                        tracing::error!(
                            exc = %format!("{exc:#}"),
                            agent = %event.agent,
                            kind = event.kind.as_str(),
                            "note not stored in main thread"
                        );
                    }
                }
            }
        }
        Pointer { n: crate::threads::new_id("n_"), thread: resolved, message: found, badge: 0 }
    }

    pub(crate) fn prepare_notice(&self, event: &Event, pointer: &Pointer) -> PreparedNotice {
        self.prepare_for_storage(event, pointer, true)
    }

    pub(crate) fn prepare_for_storage(
        &self, event: &Event, pointer: &Pointer, check_screen: bool,
    ) -> PreparedNotice {
        let config = self.config.get();
        let threads = crate::threads::upgrade(&self.threads);
        let (thread, message) = event.target(pointer);
        let kind = event.kind.as_str();
        let key = match (&message, event.kind) {
            (Some(m), Kind::Reply) => format!("{kind}:{}:{m}", event.agent),
            _ => format!("{kind}:{}:{}", event.agent, event.key),
        };
        let context = self.context(&event.agent);
        let title = event.shown_title(&context);
        let quiet = event.kind.follows_switch(event.from) && !crate::agent_notify::notifies(&config, &event.agent);
        // The outbox stores before preparing audio. Only delivery can tell whether the app is still there.
        let on_screen = check_screen && matches!((&threads, &thread), (Some(t), Some(c)) if t.is_on_screen(c));
        // an outcome known before any push is the row's from its first write: read there, nothing to push. Written
        // « pending » then settled, the row showed unread and « pending » to a Boîte read in between (a hand-back
        // landing while its conversation was open, 15/11)
        let settled = if on_screen {
            Some("skipped:on_screen")
        } else if event.quiet {
            Some("skipped:muted")
        } else if quiet {
            Some("skipped:switch")
        } else {
            None
        };
        PreparedNotice { thread, message, title, key, settled, on_screen }
    }

    /// Recheck the journal after audio or a restart. A read or a hide on any phone wins.
    /// Keep the same pointer until transport completes, even if the previous attempt lost its response.
    pub(crate) async fn send_pending(
        &self, event: &Event, pointer: &Pointer, muted: bool, replay: bool,
    ) -> anyhow::Result<()> {
        let rows = self.store.run(
            "SELECT push, push_attempts, read_at, hidden, state, created_at FROM notifications WHERE id=?",
            vec![pointer.n.clone().into()],
        ).await?;
        let Some(row) = rows.first() else { anyhow::bail!("missing notification") };
        if row["push"] == "pending" {
            let attempts = row["push_attempts"].as_i64().unwrap_or(2);
            let age = row["created_at"].as_str().and_then(|at| crate::store::parse_since(at).ok())
                .map(|at| crate::store::utcnow() - at);
            let outcome = if !row["read_at"].is_null() || row["hidden"] != 0 || row["state"] != "open" {
                "skipped:read".to_owned()
            } else if muted {
                "skipped:muted".to_owned()
            } else if let Some(reason) = self.prepare_notice(event, pointer).settled {
                reason.to_owned()
            } else if replay && age.is_none_or(|a| a > chrono::Duration::minutes(15)) {
                // A short upgrade can ring, a place restored hours later only fills the list.
                "skipped:expired".to_owned()
            } else if attempts >= 2 {
                "skipped:attempts".to_owned()
            } else {
                // Claim before I/O. Only recovery can take the second attempt after an ambiguous handoff.
                if (!replay && attempts != 0) || self.store.run_count(
                    "UPDATE notifications SET push_attempts=push_attempts+1
                     WHERE id=? AND push='pending' AND push_attempts=? AND read_at IS NULL AND hidden=0 AND state='open'",
                    vec![pointer.n.clone().into(), attempts.into()],
                ).await? == 0 {
                    return Ok(());
                }
                match self.transmit(event, pointer, !replay).await {
                    None => "skipped:no_device".to_owned(),
                    Some(0) if attempts == 1 => "skipped:attempts".to_owned(),
                    Some(0) => anyhow::bail!("no push acknowledged"),
                    Some(sent) => format!("sent:{sent}"),
                }
            };
            let read = (outcome == "skipped:on_screen").then(|| crate::store::iso(crate::store::utcnow()));
            self.store.run_count(
                "UPDATE notifications SET push=?, read_at=COALESCE(read_at,?) WHERE id=? AND push='pending'",
                vec![outcome.into(), read.into(), pointer.n.clone().into()],
            ).await?;
        }
        self.announce(event, pointer);
        Ok(())
    }

    async fn dispatch(&self, event: Event, pointer: Pointer, settled: Option<&str>) -> usize {
        let sent = if settled.is_some() {
            0
        } else {
            let sent = self.transmit(&event, &pointer, true).await.unwrap_or_default();
            let push = if sent > 0 { format!("sent:{sent}") } else { "skipped:no_device".into() };
            if let Err(exc) = crate::notifications::set_push(&self.store, &pointer.n, &push).await {
                tracing::error!(exc = %format!("{exc:#}"), "notification not journaled");
            }
            sent
        };
        self.announce(&event, &pointer);
        sent
    }

    pub(crate) fn announce(&self, event: &Event, pointer: &Pointer) {
        if let Some(threads) = crate::threads::upgrade(&self.threads) {
            let (thread, message) = event.target(pointer);
            threads.publish(&event.agent, "notification",
                json!({"n": pointer.n, "agent": event.agent, "t": event.kind.as_str(), "c": thread, "m": message, "state": "open"}));
        }
    }

    // Recovery sends only the neutral pointer, even to a device with a key.
    // None means no configured destination. Zero successes can be ambiguous.
    pub(crate) async fn transmit(&self, event: &Event, pointer: &Pointer, preview: bool) -> Option<usize> {
        let mut pointer = pointer.clone();
        pointer.badge = crate::notifications::unread_total(&self.store).await.unwrap_or(0);
        let built = event.push(&pointer);
        let sealed = preview.then(|| event.sealed(&self.context(&event.agent)));
        self.fanout(&event.agent, built.payload, sealed.as_ref(), built.push_type, built.priority, built.collapse_id).await
    }

    pub(crate) fn sender(&self, device: &Row) -> Option<Sender> {
        match device.get("environment").and_then(Value::as_str) {
            Some("relay") => self.service.clone().map(Sender::Relay),
            Some("fcm") => self.android.clone(),
            _ => self.apns.clone(),
        }
    }

    /// Sends `payload` to `agent`'s devices; a device that gave a key (`push_key`) gets `sealed` for it (seal.rs). A
    /// device without a key, or whose sealed push can't be made, gets the neutral line alone.
    async fn fanout(
        &self,
        agent: &str,
        payload: Dict,
        sealed: Option<&seal::Sealed>,
        push_type: &str,
        priority: u8,
        collapse_id: Option<String>,
    ) -> Option<usize> {
        let devices = match self.store.devices_for_agent(agent).await {
            Ok(devices) => devices,
            Err(exc) => {
                tracing::error!(exc = %format!("{exc:#}"), agent = %agent, "push failed");
                return Some(0);
            }
        };
        let devices: Vec<(Row, Sender)> = devices.into_iter().filter_map(|d| self.sender(&d).map(|s| (d, s))).collect();
        if devices.is_empty() {
            return None;
        }
        let payloads: Vec<Value> = devices
            .iter()
            .map(|(device, _)| Value::Object(self.payload_for(device, &payload, sealed, agent)))
            .collect();
        let sends = devices.iter().zip(&payloads).map(|((device, sender), payload)| {
            let options = SendOptions {
                environment: device.get("environment").and_then(Value::as_str).unwrap_or("").to_string(),
                push_type: push_type.to_string(),
                priority,
                collapse_id: collapse_id.clone(),
                expiration: None,
            };
            let token = device.get("token").and_then(Value::as_str).unwrap_or("").to_string();
            async move { sender.try_send(&token, payload, &options).await }
        });
        let results = futures::future::join_all(sends).await;
        let mut sent = 0;
        for ((device, _), result) in devices.iter().zip(results) {
            let token = device.get("token").and_then(Value::as_str).unwrap_or("");
            match result {
                Err(exc) => {
                    tracing::warn!(error = pyx::error_name(&exc), "apns send crashed");
                }
                Ok(result) if result.ok() => sent += 1,
                Ok(result) if result.token_is_dead() => {
                    if let Err(exc) = self.store.delete_device(token).await {
                        tracing::error!(exc = %format!("{exc:#}"), "push failed");
                        continue;
                    }
                    tracing::info!(token = %redact6(token), reason = ?J(&result.reason), "device token removed");
                }
                Ok(_) => {}
            }
        }
        Some(sent)
    }

    /// The push one device gets: sealed for its key when it gave one, else `payload` (the neutral line) as built.
    fn payload_for(&self, device: &Row, payload: &Dict, sealed: Option<&seal::Sealed>, agent: &str) -> Dict {
        let key = device.get("push_key").and_then(Value::as_str).and_then(seal::stored_key);
        let (Some(key), Some(sealed)) = (key, sealed) else { return payload.clone() };
        let from = crate::device_keys::mark(&self.config.get(), device.get("device_id").and_then(Value::as_str));
        seal::for_device(payload, &seal::Sealed { from, ..sealed.clone() }, agent, &key).unwrap_or_else(|exc| {
            tracing::warn!(exc = %format!("{exc:#}"), agent = %agent, "push not sealed: neutral line only");
            payload.clone()
        })
    }

    /// A Boîte message (outbox.rs): `from` says whose (its rule, notifications.rs); `notify` false: journaled only
    /// (the Boîte lists it), no push; `urgent`: pushed at the system's urgent level (notices.rs `Message`).
    #[allow(clippy::too_many_arguments)]
    pub async fn notify_message(
        &self,
        agent: &str,
        outbox_id: &str,
        text: &str,
        session_id: Option<&str>,
        from: BoiteFrom,
        notify: bool,
        urgent: bool,
    ) -> usize {
        let notice =
            Notice::Message { outbox_id: outbox_id.into(), text: text.into(), session_id: own(session_id), urgent };
        let Some(mut event) = notice.event(agent, &self.context(agent)) else { return 0 };
        event.from = Some(from);
        event.quiet = !notify;
        // dated by its arrival (the outbox's stamp, one per millisecond), not by its push, which waits for its audio
        // and its conversation: two messages stored 84 ms apart came to the Boîte the other way round (7/11)
        event.at = match self.store.get_outbox(outbox_id).await {
            Ok(row) => row.and_then(|r| r.get("created_at").and_then(Value::as_str).map(str::to_string)),
            Err(exc) => {
                tracing::warn!(id = %outbox_id, exc = %format!("{exc:#}"), "outbox message not read");
                None
            }
        };
        self.emit(event).await
    }

    pub async fn notify_approval(
        &self,
        agent: &str,
        run_id: &str,
        request_id: Option<&str>,
        choices: Option<&[String]>,
        command: Option<&str>,
        session_id: Option<&str>,
    ) -> usize {
        let choices: Option<Vec<Value>> = choices.map(|c| c.iter().map(|s| json!(s)).collect());
        self.notify_approval_values(agent, run_id, request_id, choices.as_deref(), command, session_id, None).await
    }

    /// An approval Hermes waits for (the choices as Hermes gave them); `room_id` when the run is a group
    /// discussion's turn (tapping opens the room).
    #[allow(clippy::too_many_arguments)]
    pub async fn notify_approval_values(
        &self,
        agent: &str,
        run_id: &str,
        request_id: Option<&str>,
        choices: Option<&[Value]>,
        command: Option<&str>,
        session_id: Option<&str>,
        room_id: Option<&str>,
    ) -> usize {
        let notice = Notice::Approval {
            run_id: run_id.into(),
            request_id: own(request_id),
            choices: choices.map(<[Value]>::to_vec),
            command: own(command),
            session_id: own(session_id),
            room_id: own(room_id),
        };
        self.notify(agent, notice).await
    }

    /// A run ended while nobody followed it; also a turn the agent took on its own in its main conversation
    /// (cronwatch.rs, `run_id` « session:<id> ») and a hand-back's reply (handback.rs): the same reply from two of
    /// them is one notification (its message's id).
    /// Its words only, never a reply's hidden spoken version (spoken.rs), whoever sends it.
    pub async fn notify_reply(&self, agent: &str, run_id: &str, text: &str, session_id: Option<&str>) -> usize {
        self.notify_reply_at(agent, run_id, text, session_id, None).await
    }

    /// The message id comes only from the committed answer in this conversation.
    pub(crate) async fn notify_reply_at(
        &self,
        agent: &str,
        run_id: &str,
        text: &str,
        session_id: Option<&str>,
        message: Option<String>,
    ) -> usize {
        let text = crate::spoken::strip(text);
        let notice = Notice::Reply { run_id: run_id.into(), text, session_id: own(session_id) };
        let Some(mut event) = notice.event(agent, &self.context(agent)) else { return 0 };
        event.wait = message.is_none();
        event.message = message;
        self.emit(event).await
    }

    /// An agent answered in a group discussion (rooms.rs): « <agent> · <room> »; tapping opens the discussion on its
    /// message (`m`, the room item's id). Collapsed per discussion.
    pub async fn notify_room(&self, agent: &str, room_id: &str, room_title: &str, text: &str, message: &str) -> usize {
        let notice = Notice::Room {
            room_id: room_id.into(),
            room_title: room_title.into(),
            text: crate::spoken::strip(text),
            message: message.into(),
        };
        self.notify(agent, notice).await
    }

    /// A background sub-task finished and Hermes left its report in the conversation without waking the agent:
    /// « 🎧 Podcast jeudi » when it made a file, else « Sous-tâche terminée ». Tapping opens the conversation.
    pub async fn notify_subtask(&self, agent: &str, session_id: &str, line: Option<&str>) -> usize {
        self.notify(agent, Notice::Subtask { session_id: session_id.into(), line: own(line) }).await
    }

    /// A step of a mailbox scan ended (mail_scan.rs); tapping opens the agent.
    pub async fn notify_scan(&self, agent: &str, line: &str) -> usize {
        self.notify(agent, Notice::Scan { line: line.into() }).await
    }

    /// A background task ended, paused at its budget, or was proposed by the agent (jobs.rs): `body` sealed when
    /// there is no line; tapping opens the task's conversation (the Boîte for a proposal). A task's latest state replaces
    /// the earlier one.
    pub async fn notify_job(
        &self,
        agent: &str,
        session_id: Option<&str>,
        line: &str,
        job_id: &str,
        body: &str,
    ) -> usize {
        let notice =
            Notice::Job { session_id: own(session_id), line: line.into(), job_id: job_id.into(), body: body.into() };
        self.notify(agent, notice).await
    }

    /// The agent asks something mid-run (clarify) while nobody follows it: always notified (an unanswered question
    /// holds the agent like an approval; adopted 2026-11-02).
    pub async fn notify_question(
        &self,
        agent: &str,
        run_id: &str,
        request_id: Option<&str>,
        question: Option<&str>,
        session_id: Option<&str>,
    ) -> usize {
        let notice = Notice::Question {
            run_id: run_id.into(),
            request_id: own(request_id),
            question: own(question),
            session_id: own(session_id),
        };
        self.notify(agent, notice).await
    }

    /// Someone of the family passed something on to this agent (family_news.rs); tapping opens the agent.
    pub async fn notify_family(&self, agent: &str, line: &str, note_id: &str) -> usize {
        self.notify(agent, Notice::Family { line: line.into(), note_id: note_id.into() }).await
    }

    /// The agent's e-mail to an address not allowed yet waits for the person (agent_email.rs): « Veut écrire à
    /// x@y »; tapping opens the agent's e-mail screen (`r`: the held mail's id).
    pub async fn notify_email_held(&self, agent: &str, to: &str, held_id: &str) -> usize {
        self.notify(agent, Notice::EmailHeld { to: to.into(), held_id: held_id.into() }).await
    }

    /// A secret card or a connector's / mail's approval card (secrets.rs, connectors.rs, agent_tools.rs). `key`:
    /// `secret_request`, `connector_request` or `mail_request`, with the card's request id.
    pub async fn notify_bridge_card(&self, agent: &str, line: &str, key: &str, id: &str) -> usize {
        self.notify(agent, Notice::Card { line: line.into(), key: key.into(), id: id.into() }).await
    }

    /// A card payment that waits for the person in a turn nobody follows (card_pay.rs `urgent`), or its test
    /// (« Faire un essai »): pushed urgent, « Payer » opening the card; `calm`: the same without the urgency (the work
    /// of an offer's « Oui », Alex 24/11: a plain notification).
    #[allow(clippy::too_many_arguments)]
    pub async fn notify_payment_urgent(
        &self,
        agent: &str,
        run_id: &str,
        request_id: &str,
        line: &str,
        session_id: Option<&str>,
        test: bool,
        calm: bool,
    ) -> usize {
        let notice = Notice::PaymentUrgent {
            run_id: run_id.into(),
            request_id: request_id.into(),
            line: line.into(),
            session_id: own(session_id),
            test,
            calm,
        };
        self.notify(agent, notice).await
    }

    /// A date to find with a relative's household (meet.rs): tapping opens the Boîte, where the card is.
    pub async fn notify_meet(&self, agent: &str, line: &str, id: &str) -> usize {
        self.notify(agent, Notice::Meet { line: line.into(), id: id.into() }).await
    }

    /// `notify_silent(agent, reason, **extra)`.
    pub async fn notify_silent(&self, agent: &str, reason: &str, extra: Dict) -> usize {
        self.notify(agent, Notice::Silent { reason: reason.into(), extra }).await
    }
}

fn own(value: Option<&str>) -> Option<String> {
    value.map(str::to_string)
}

/// A short stable digest of a text (dedupe keys).
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Proactive agents §2.4 (Alex 22/11, Q3 A): a watcher's URGENT message goes at the system's urgent level; nothing
    /// else does here, an offer's card never (a card of the bridge's, at the normal level). An app 1.0 gets the same
    /// pointer: the iPhone reads the level from `aps`, Android 1.0 routes by `t` (« Messages »).
    #[test]
    fn a_watcher_urgent_message_is_time_sensitive_offers_never_are() {
        let context = Context { title: "Vie".into(), lang: "fr".into() };
        let pointer = Pointer { n: "n_1".into(), thread: Some("t_w".into()), message: None, badge: 1 };
        let message = |urgent: bool| Notice::Message {
            outbox_id: "o1".into(),
            text: "Un créneau mardi à 10 h : réserve vite.".into(),
            session_id: Some("sess_w".into()),
            urgent,
        };
        let urgent = notices::build("vie", &context, &message(true), &pointer).payload;
        let usual = notices::build("vie", &context, &message(false), &pointer).payload;
        assert_eq!(urgent["aps"]["interruption-level"], json!("time-sensitive"));
        assert_eq!(urgent["urgent"], json!(1));
        // otherwise the very push of a usual Boîte message
        let mut plain = urgent.clone();
        plain.remove("urgent");
        plain["aps"].as_object_mut().unwrap().remove("interruption-level");
        assert_eq!(plain, usual);
        assert!(usual["aps"].get("interruption-level").is_none() && usual.get("urgent").is_none());
        // a card of the bridge's (an offer's, later) is never urgent
        let card = Notice::Card { line: "Vie propose : Je regarde les hôtels ?".into(), key: "connector_request".into(), id: "c1".into() };
        let card = notices::build("vie", &context, &card, &pointer).payload;
        assert!(card["aps"].get("interruption-level").is_none() && card.get("urgent").is_none());
    }

    /// 31/12: « Approuver une fois » on the lock screen did nothing for a card of the bridge's own.
    #[test]
    fn only_hermes_approvals_have_their_buttons() {
        let context = Context { title: "Vie".into(), lang: "fr".into() };
        for (run, category) in [("run_1", "APPROVAL"), ("bip-famask-1", BRIDGE_CARD), ("bip-held-1", BRIDGE_CARD)] {
            let asked = Notice::Approval {
                run_id: run.into(), request_id: Some("1".into()), choices: None, command: None, session_id: None, room_id: None,
            };
            let push = notices::build("vie", &context, &asked, &Pointer::default()).payload;
            assert_eq!((&push["aps"]["category"], &push["run_id"]), (&json!(category), &json!(run)));
        }
    }

    #[test]
    fn pointer_and_silent_payloads() {
        let extra = Map::new();
        let p = payload(Kind::Reply, "vie", "n_1", Some("t_1"), Some("m_1"), Some("r1"), 3, &extra);
        assert_eq!(
            Value::Object(p),
            json!({"aps": {"alert": {"loc-key": "notif.reply", "body": "notif.reply"}, "thread-id": "vie/t_1",
                           "mutable-content": 1, "category": "MESSAGE", "sound": "default", "badge": 3},
                   "v": 2, "n": "n_1", "t": "reply", "agent": "vie", "c": "t_1", "m": "m_1", "r": "r1"})
        );
        let p = payload(Kind::Connector, "vie", "n_2", None, None, None, 0, &extra);
        assert_eq!((p["aps"]["category"].as_str(), p["aps"]["thread-id"].as_str()), (Some("BRIDGE_CARD"), Some("vie")));
        assert_eq!(p["aps"]["alert"], json!({"loc-key": "notif.connector", "body": "notif.connector"}));
        // the bridge's own cards: a category no released app gives a button (a tap opens the card)
        for kind in [Kind::Connector, Kind::Secret, Kind::MailCard] {
            assert_eq!(category(kind), "BRIDGE_CARD", "{kind:?}");
        }
        assert_eq!(category(Kind::Approval), "APPROVAL"); // Hermes' own: its buttons stay
        assert_eq!((category(Kind::Reply), category(Kind::Meet), category(Kind::EmailHeld)), ("MESSAGE", "MESSAGE", "MESSAGE"));
        let mut extra = Map::new();
        extra.insert("run_id".into(), json!("r"));
        extra.insert("gone".into(), Value::Null);
        assert_eq!(
            Value::Object(silent_payload("vie", "run_finished", &extra)),
            json!({"aps": {"content-available": 1}, "agent": "vie", "reason": "run_finished", "run_id": "r"})
        );
        assert_eq!(preview("  a \n b  ", 160), "a b");
        assert_eq!(preview(&"x".repeat(200), 10), format!("{}…", "x".repeat(9)));
        assert_eq!(preview("abcd efgh", 6), "abcd…");
    }

    /// 15/11 (test_long_work's hand-back on screen, flaky under load): the row was written unread and « pending »,
    /// then marked read and settled; a Boîte read in between showed it so. Every write of the row is recorded here.
    #[tokio::test]
    async fn a_notification_on_screen_is_written_read_and_settled_at_once() {
        let mut config = crate::config::Config::with_key("k");
        config.agents.insert(
            "vie".into(),
            crate::config::AgentConfig {
                name: "vie".into(),
                hermes_url: "http://127.0.0.1:9".into(),
                hermes_key: "x".into(),
                ..Default::default()
            },
        );
        let shared = SharedConfig::new(config);
        let store = Store::open(":memory:").unwrap();
        let hermes = crate::hermes::HermesClient::new(reqwest::Client::new());
        let threads = Arc::new(crate::threads::Threads::new(shared.clone(), store.clone(), hermes));
        let push = PushService::new(shared, store.clone(), None, None, None);
        let _ = push.threads.set(Arc::downgrade(&threads));
        // the agent's main thread as the store keeps it (nothing asked of Hermes)
        for sql in [
            "INSERT INTO threads (id, agent, kind, created_at, updated_at) VALUES ('t_main', 'vie', 'main', 'x', 'x')",
            "INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) \
             VALUES ('vie', 'api_c', 't_main', 0, 'root', 'x')",
            "CREATE TABLE written (n TEXT, push TEXT, read_at TEXT)",
            "CREATE TRIGGER each_write AFTER INSERT ON notifications BEGIN \
             INSERT INTO written VALUES (NEW.id, NEW.push, NEW.read_at); END",
            "CREATE TRIGGER each_change AFTER UPDATE ON notifications BEGIN \
             INSERT INTO written VALUES (NEW.id, NEW.push, NEW.read_at); END",
        ] {
            store.run(sql, vec![]).await.unwrap();
        }
        let shown = threads.show("t_main");
        assert_eq!(push.notify_message("vie", "o_1", "C'est prêt.", None, BoiteFrom::Other, true, false).await, 0);
        let writes = store.run("SELECT * FROM written", vec![]).await.unwrap();
        assert_eq!(writes.len(), 1, "written once, as it ends: {writes:?}");
        assert_eq!(writes[0]["push"], json!("skipped:on_screen"));
        assert!(writes[0]["read_at"].is_string(), "{writes:?}");
        drop(shown);
        // off the screen: written « pending », then its outcome (no phone here)
        push.notify_message("vie", "o_2", "Autre chose.", None, BoiteFrom::Other, true, false).await;
        let writes = store.run("SELECT * FROM written", vec![]).await.unwrap();
        let pushes: Vec<&Value> = writes[1..].iter().map(|w| &w["push"]).collect();
        assert_eq!(pushes, [&json!("pending"), &json!("skipped:no_device")]);
        assert!(writes[1..].iter().all(|w| w["read_at"].is_null()));
    }

    #[test]
    fn the_lines_in_the_agents_language() {
        // French as it was
        assert_eq!(approval_line("fr", "rm -rf  x"), "Approbation requise : rm -rf x");
        assert_eq!(email_held_line("fr", "a@b.fr"), "Veut écrire à a@b.fr");
        assert_eq!(approval_line("en", "rm x"), "Approval needed: rm x");
        assert_eq!(email_held_line("en", "a@b.fr"), "Wants to write to a@b.fr");
        for lang in ["en", "de", "es"] {
            for line in [approval_line(lang, "ls"), email_held_line(lang, "a@b.fr")] {
                assert!(!line.contains("Veut") && !line.contains("requise") && !line.contains("coffre"), "{line}");
            }
        }
    }

    /// D4 (1.2): a family note, mail scan or threadless task report lands in its own agent's main thread as an
    /// outbox row (`o_<id>`), isolated to that agent (never crossing agents or leaving a Health agent). For a family
    /// agent (`family_thread::is_common`), NO outbox row is written so nothing private leaks into the common thread.
    #[tokio::test]
    async fn threadless_notes_land_in_own_main_thread_and_never_in_a_family_common_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        for name in ["vie", "sante", "famille", "asleep"] {
            config.agents.insert(
                name.into(),
                crate::config::AgentConfig {
                    name: name.into(),
                    display_name: name.into(),
                    hermes_url: "http://127.0.0.1:9".into(),
                    hermes_key: "x".into(),
                    ..Default::default()
                },
            );
        }
        std::fs::write(dir.path().join("family-agent.json"), r#"{"agent":"famille","agents":["famille"]}"#).unwrap();
        assert!(!crate::family_thread::is_common(&config, "vie"));
        assert!(!crate::family_thread::is_common(&config, "sante"));
        assert!(!crate::family_thread::is_common(&config, "asleep"));
        assert!(crate::family_thread::is_common(&config, "famille"));

        let shared = SharedConfig::new(config);
        let store = Store::open(":memory:").unwrap();
        let hermes = crate::hermes::HermesClient::new(reqwest::Client::new());
        let threads = Arc::new(crate::threads::Threads::new(shared.clone(), store.clone(), hermes));
        let push = PushService::new(shared, store.clone(), None, None, None);
        let _ = push.threads.set(Arc::downgrade(&threads));
        for (tid, ag, sid) in [("t_vie", "vie", "s_vie"), ("t_sante", "sante", "s_sante"), ("t_famille", "famille", "s_famille")] {
            store
                .run(
                    "INSERT INTO threads (id, agent, kind, created_at, updated_at) VALUES (?, ?, 'main', 'x', 'x')",
                    vec![rusqlite::types::Value::Text(tid.to_string()), rusqlite::types::Value::Text(ag.to_string())],
                )
                .await
                .unwrap();
            store
                .run(
                    "INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) \
                     VALUES (?, ?, ?, 0, 'first', 'x')",
                    vec![
                        rusqlite::types::Value::Text(ag.to_string()),
                        rusqlite::types::Value::Text(sid.to_string()),
                        rusqlite::types::Value::Text(tid.to_string()),
                    ],
                )
                .await
                .unwrap();
        }

        // Personal agent ("vie"): family, scan, and threadless task all point at t_vie and store their text in outbox
        push.notify_family("vie", "Léa a partagé les courses.", "note_1").await;
        push.notify_family("vie", "Léa a partagé les courses.", "note_1").await; // duplicate deduped
        push.notify_scan("vie", "3 factures rangées.").await;
        push.notify_job("vie", None, "Dossier prêt.", "job_1", "Terminé").await;

        let vie_notifs = store
            .run("SELECT type, thread_id, message_id FROM notifications WHERE agent = 'vie' ORDER BY type", vec![])
            .await
            .unwrap();
        assert_eq!(vie_notifs.len(), 3, "{vie_notifs:?}");
        for r in &vie_notifs {
            assert_eq!(r["thread_id"], json!("t_vie"), "{r:?}");
            let mid = r["message_id"].as_str().unwrap_or("");
            assert!(mid.starts_with("o_"), "expected outbox message pointer: {r:?}");
        }
        let vie_outbox = store.run("SELECT id, text, session_id FROM outbox WHERE agent = 'vie'", vec![]).await.unwrap();
        assert_eq!(vie_outbox.len(), 3, "{vie_outbox:?}");
        assert!(vie_outbox.iter().all(|r| r["session_id"].is_null()));

        // Health agent ("sante"): stays strictly under "sante", never leaks to other agents
        push.notify_scan("sante", "Résultats labo rangés.").await;
        let sante_outbox = store.run("SELECT agent, text FROM outbox WHERE agent = 'sante'", vec![]).await.unwrap();
        assert_eq!(sante_outbox.len(), 1);
        assert_eq!(sante_outbox[0]["text"], json!("Résultats labo rangés."));
        let vie_after = store.run("SELECT id FROM outbox WHERE agent = 'vie'", vec![]).await.unwrap();
        assert_eq!(vie_after.len(), 3);

        // Family common agent ("famille"): NEVER writes an outbox row and keeps `thread_id = NULL` (so `on_screen`
        // never swallows the push); reading `t_famille` still clears these rows via `notifications::read_query`.
        push.notify_family("famille", "Note privée.", "note_f1").await;
        push.notify_scan("famille", "Scan privé.").await;
        push.notify_job("famille", None, "Tâche privée.", "job_f1", "Terminé").await;
        let fam_notifs = store
            .run("SELECT id, type, thread_id, message_id FROM notifications WHERE agent = 'famille'", vec![])
            .await
            .unwrap();
        assert_eq!(fam_notifs.len(), 3, "{fam_notifs:?}");
        for r in &fam_notifs {
            assert!(r["thread_id"].is_null(), "family common threadless note must keep thread_id NULL: {r:?}");
            assert!(r["message_id"].is_null(), "family common thread must not get an outbox pointer: {r:?}");
        }
        let (sql, params) = crate::notifications::read_query(None, Some("famille"), Some("t_famille"), true);
        let cleared = store.run(&sql, params).await.unwrap();
        assert_eq!(cleared.len(), 3, "opening t_famille must still clear family threadless notifications: {cleared:?}");
        let fam_outbox = store.run("SELECT id FROM outbox WHERE agent = 'famille'", vec![]).await.unwrap();
        assert!(fam_outbox.is_empty(), "privacy violation: outbox rows written for common family agent: {fam_outbox:?}");

        // Unadopted / Hermes-asleep non-family agent ("asleep"): still writes its note to outbox for when main opens
        push.notify_scan("asleep", "Note pendant veille.").await;
        let asleep_outbox = store.run("SELECT text FROM outbox WHERE agent = 'asleep'", vec![]).await.unwrap();
        assert_eq!(asleep_outbox.len(), 1);
        assert_eq!(asleep_outbox[0]["text"], json!("Note pendant veille."));
    }

    /// N2 (D4, family common agent on screen): when the family common conversation (`t_famille`) is
    /// open on screen, a `family` / `scan` / threadless `task` note is NOT written to `outbox` (privacy guard), yet
    /// must not be marked `skipped:on_screen` + `read_at != NULL` with no push and no message in the timeline.
    #[tokio::test]
    async fn review_family_common_note_while_on_screen_must_not_be_silently_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert(
            "famille".into(),
            crate::config::AgentConfig {
                name: "famille".into(),
                display_name: "Famille".into(),
                hermes_url: "http://127.0.0.1:9".into(),
                hermes_key: "x".into(),
                ..Default::default()
            },
        );
        std::fs::write(dir.path().join("family-agent.json"), r#"{"agent":"famille","agents":["famille"]}"#).unwrap();
        assert!(crate::family_thread::is_common(&config, "famille"));

        let shared = SharedConfig::new(config);
        let store = Store::open(":memory:").unwrap();
        let hermes = crate::hermes::HermesClient::new(reqwest::Client::new());
        let threads = Arc::new(crate::threads::Threads::new(shared.clone(), store.clone(), hermes));
        let push = PushService::new(shared, store.clone(), None, None, None);
        let _ = push.threads.set(Arc::downgrade(&threads));
        for sql in [
            "INSERT INTO threads (id, agent, kind, created_at, updated_at) VALUES ('t_famille', 'famille', 'main', 'x', 'x')",
            "INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) \
             VALUES ('famille', 's_famille', 't_famille', 0, 'first', 'x')",
        ] {
            store.run(sql, vec![]).await.unwrap();
        }
        let _shown = threads.show("t_famille");

        push.notify_family("famille", "Léa : on dîne à 20 h ?", "note_f_onscreen").await;
        push.notify_scan("famille", "3 factures rangées.").await;
        push.notify_job("famille", None, "Dossier prêt.", "job_f_onscreen", "Terminé").await;

        let outbox = store.run("SELECT id FROM outbox WHERE agent = 'famille'", vec![]).await.unwrap();
        assert!(outbox.is_empty(), "privacy guard must keep outbox empty for common family agent");
        let rows = store
            .run("SELECT type, thread_id, message_id, push, read_at FROM notifications WHERE agent = 'famille' ORDER BY type", vec![])
            .await
            .unwrap();
        assert_eq!(rows.len(), 3, "{rows:?}");
        for r in &rows {
            assert_ne!(
                r["push"],
                json!("skipped:on_screen"),
                "note silently dropped while t_famille is on screen (nothing in outbox, no push, already read): {r:?}"
            );
            assert!(r["read_at"].is_null(), "note marked read even though never shown in t_famille: {r:?}");
        }
    }

    /// N3 (D4, Hermes asleep / unreachable): a `task` notification that HAS a real `session_id`
    /// whose `threads.resolve` fails because Hermes is unreachable must not silently turn into a threadless note
    /// written as `session_id = NULL` into `t_main` (hiding the resolve error and duplicating into main).
    #[tokio::test]
    async fn review_task_with_session_must_not_duplicate_into_main_when_resolve_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert(
            "vie".into(),
            crate::config::AgentConfig {
                name: "vie".into(),
                display_name: "Vie".into(),
                hermes_url: "http://127.0.0.1:9".into(),
                hermes_key: "x".into(),
                ..Default::default()
            },
        );
        let shared = SharedConfig::new(config);
        let store = Store::open(":memory:").unwrap();
        let hermes = crate::hermes::HermesClient::new(reqwest::Client::new());
        let threads = Arc::new(crate::threads::Threads::new(shared.clone(), store.clone(), hermes));
        let push = PushService::new(shared, store.clone(), None, None, None);
        let _ = push.threads.set(Arc::downgrade(&threads));
        for sql in [
            "INSERT INTO threads (id, agent, kind, created_at, updated_at) VALUES ('t_vie', 'vie', 'main', 'x', 'x')",
            "INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) \
             VALUES ('vie', 's_vie_main', 't_vie', 0, 'first', 'x')",
        ] {
            store.run(sql, vec![]).await.unwrap();
        }

        // Task ran in its own session (`sess_side_task`), Hermes momentarily unreachable -> resolve returns Err
        push.notify_job("vie", Some("sess_side_task"), "Tâche terminée : Dossier", "job_side_1", "Terminé").await;

        let outbox = store.run("SELECT id, text, session_id FROM outbox WHERE agent = 'vie'", vec![]).await.unwrap();
        let notifs = store
            .run("SELECT type, thread_id, message_id, session_id FROM notifications WHERE agent = 'vie'", vec![])
            .await
            .unwrap();
        assert!(
            outbox.is_empty(),
            "task with explicit session_id was duplicated as a threadless outbox row in main when resolve failed: outbox={outbox:?}, notifs={notifs:?}"
        );
    }

    /// Review perso (30/11), badges without the Boîte: a reply whose conversation could not be found —
    /// Hermes unreachable at `threads.resolve`, the case N3 keeps threadless — stays `thread_id IS NULL`. It counts in
    /// the badge and the agent's dot (`BOITE_MESSAGES`), but opening the agent's conversation reads only
    /// `THREADLESS_NOTES` (family, scan, task, boite): nothing in 1.2 ever reads it, the badge stays up for good.
    #[tokio::test]
    async fn review_perso_a_threadless_reply_is_read_once_its_agent_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.push_message_wait_seconds = 0.0;
        config.agents.insert(
            "vie".into(),
            crate::config::AgentConfig {
                name: "vie".into(),
                display_name: "Vie".into(),
                hermes_url: "http://127.0.0.1:9".into(),
                hermes_key: "x".into(),
                ..Default::default()
            },
        );
        let shared = SharedConfig::new(config);
        let store = Store::open(":memory:").unwrap();
        let hermes = crate::hermes::HermesClient::new(reqwest::Client::new());
        let threads = Arc::new(crate::threads::Threads::new(shared.clone(), store.clone(), hermes));
        let push = PushService::new(shared, store.clone(), None, None, None);
        let _ = push.threads.set(Arc::downgrade(&threads));
        for sql in [
            "INSERT INTO threads (id, agent, kind, created_at, updated_at) VALUES ('t_vie', 'vie', 'main', 'x', 'x')",
            "INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) \
             VALUES ('vie', 's_vie_main', 't_vie', 0, 'first', 'x')",
        ] {
            store.run(sql, vec![]).await.unwrap();
        }

        push.notify_reply("vie", "run_1", "Voilà ton résumé.", Some("sess_unknown")).await;
        let rows = store
            .run("SELECT id, type, thread_id FROM notifications WHERE agent = 'vie' AND read_at IS NULL", vec![])
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0]["thread_id"].is_null(), "{rows:?}");
        assert_eq!(crate::notifications::unread_total(&store).await.unwrap(), 1, "counted in the badge");

        // what the apps do when Vie's conversation opens (ConversationModel+Timeline.swift, ChatTimeline.kt)
        let (sql, params) = crate::notifications::read_query(None, Some("vie"), Some("t_vie"), true);
        let read = store.run(&sql, params).await.unwrap();
        assert_eq!(read.len(), 1, "a row nothing will ever read (badge and dot stuck): unread={rows:?}, read={read:?}");
    }
}
