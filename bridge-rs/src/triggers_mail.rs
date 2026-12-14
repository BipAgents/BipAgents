//! New e-mail for the routines that start on one (triggers.rs, kind `mail`): one IMAP connection per mailbox in use,
//! waiting with IDLE (RFC 2177) on its inbox — the server tells of new mail as it arrives, nothing is polled — renewed
//! every `idle_minutes`; a server without IDLE is looked at every `poll_minutes`. Each new message (by UID, above the
//! last one seen: a first connection starts from the newest, old mail is never replayed) is read once (its first
//! 256 KB, `BODY.PEEK`: it stays unread for the person; its headers only when only plans watch that mailbox:
//! triggers.rs `headers_only`), then offered to the mailbox's triggers, whose filters choose.
//!
//! A connection that fails (a server down, a password changed, the network) is tried again after 5 s, then twice as
//! long each time up to 15 min; a mailbox whose settings changed (a new password) gets a new connection; one no
//! trigger needs any more is closed. Each runs in a thread of its own (the IMAP client blocks), stopped within a
//! second or so of being told to.
//!
//! The standing mail rules' mailboxes (mail_rules.rs) are watched the same way: each new message's headers go to their
//! `sort_new` (only a mailbox a routine wants has its messages read whole). An Outlook mailbox (`outlook-<n>`) is no
//! IMAP box: outlook_watch.rs looks at it by Graph and offers its new mail here (`offer`).
//!
//!     <data>/triggers-mail.json (0600)   {account: {validity, last_uid}}   where each inbox was left
//!
//! No Python counterpart.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::app::AppState;
use crate::config::Config;
use crate::mailbox::{self, Connection};
use crate::tools_knowledge::imap::Data;
use crate::tools_knowledge::{self as tk};
use crate::triggers::{self, Event, MAIL};
use crate::{py, Dict};

pub const FOLDER: &str = "INBOX";
/// A message's first bytes read: its text, not its attachments.
pub const FETCH_BYTES: usize = 256 * 1024;
/// New messages read in one look (a mailbox that received thousands at once: the newest wait the next look).
pub const PER_LOOK: usize = 50;
pub const BACKOFF_START: f64 = 5.0;
pub const BACKOFF_MAX: f64 = 900.0;
/// How often the supervisor looks at which mailboxes are needed.
pub const SUPERVISE_SECONDS: f64 = 10.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Cursor {
    pub validity: u64,
    pub last_uid: u64,
}

// An old session may still hold its private UID after the last watch left.
// Track each session, including overlaps, under the cursor writer lock.
type Inbox = (PathBuf, String);
static CURSORS: Mutex<Vec<Inbox>> = Mutex::new(Vec::new());

struct OpenInbox(Inbox);

impl OpenInbox {
    fn register(config: &Config, id: &str) -> Self {
        let key = (cursors_path(config), id.to_string());
        CURSORS.lock().unwrap_or_else(|e| e.into_inner()).push(key.clone());
        Self(key)
    }
}

impl Drop for OpenInbox {
    fn drop(&mut self) {
        let mut open = CURSORS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = open.iter().position(|key| key == &self.0) {
            open.swap_remove(i);
        }
    }
}

fn cursors_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("triggers-mail.json")
}

// Failure counts travel with the last acknowledged UID, including across
// reconnects and restarts. Never charge transport or storage failures.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Checkpoint {
    #[serde(flatten)]
    at: Cursor,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    messages: HashMap<u64, u32>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    messages_since: HashMap<u64, f64>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    headers: HashMap<u64, u32>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    headers_since: HashMap<u64, f64>,
}

// START_TRIES in a saved message counter means the notice was already
// recorded. Keep the counter below that marker while waiting out an outage.
// A legacy counter with no date starts its grace period on the next refusal.
pub(crate) fn skip_refused(tries: &mut u32, first: f64, now: f64) -> bool {
    let limit = if now - first >= BACKOFF_MAX { triggers::START_TRIES } else { triggers::START_TRIES - 1 };
    *tries = tries.saturating_add(1).min(limit);
    *tries == triggers::START_TRIES
}

fn load_cursors(config: &Config) -> HashMap<String, Checkpoint> {
    std::fs::read_to_string(cursors_path(config)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn cursor(config: &Config, account: &str) -> Option<Cursor> {
    load_cursors(config).remove(account).map(|saved| saved.at)
}

#[cfg(test)]
fn save_cursor(config: &Config, account: &str, cursor: &Cursor) {
    save_checkpoint(config, account, &Checkpoint { at: cursor.clone(), ..Default::default() });
}

fn save_checkpoint(config: &Config, account: &str, saved: &Checkpoint) {
    let _held = CURSORS.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load_cursors(config);
    all.insert(account.to_string(), saved.clone());
    write_cursors(config, &all);
}

/// (under `CURSORS`)
fn write_cursors(config: &Config, all: &HashMap<String, Checkpoint>) {
    let file = cursors_path(config);
    if let Ok(body) = serde_json::to_vec(all) {
        let tmp = file.with_extension("part");
        if py::write_with_mode(&tmp.to_string_lossy(), &body, 0o600).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }
}

// Called with the trigger writer lock held, after validating the new
// replies watch. Lock order: triggers, mail rules, cursors.
pub(crate) fn forget_if_idle(config: &Config, account: &str) {
    crate::mail_rules::without_rule(config, account, || {
        let open = CURSORS.lock().unwrap_or_else(|e| e.into_inner());
        if open.contains(&(cursors_path(config), account.to_string())) {
            return;
        }
        // A reset rewrites the whole map. Do not silently fill missing
        // fields or strip another account's unknown fields on the way.
        let path = cursors_path(config);
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return;
        }
        let Ok(bytes) = std::fs::read(path) else { return };
        let Ok(mut all) = serde_json::from_slice::<HashMap<String, Checkpoint>>(&bytes) else { return };
        if serde_json::from_slice::<Value>(&bytes).ok() != serde_json::to_value(&all).ok() {
            return;
        }
        if all.remove(account).is_some() {
            write_cursors(config, &all);
        }
    });
}

/// The mailboxes some active e-mail routine needs (id → account, password included), each only for agents it is
/// given to.
pub fn needed(config: &Config) -> HashMap<String, Dict> {
    let wanted: Vec<(String, String)> = triggers::watched_mailboxes(config)
        .filter(|(_, agent)| config.agent(Some(agent)).is_some())
        .chain(crate::mail_rules::watched(config)) // the standing mail rules' mailboxes too (mail_rules.rs)
        .collect();
    if wanted.is_empty() {
        return HashMap::new();
    }
    let Ok(accounts) = mailbox::of(config).read() else { return HashMap::new() };
    let mut out = HashMap::new();
    for (id, agent) in wanted {
        if let Some(account) = accounts.iter().find(|a| tk::str_or_empty(a.get("id")) == id) {
            if tk::py_in(&agent, account.get("agents").unwrap_or(&json!([]))) {
                out.insert(id, account.clone());
            }
        }
    }
    out
}

/// What makes a new connection needed: where, who, the password.
fn fingerprint(account: &Dict) -> String {
    let mut h = Sha256::new();
    for k in ["host", "port", "username", "password", "starttls"] {
        h.update(py::py_str(account.get(k).unwrap_or(&Value::Null)).as_bytes());
        h.update([0]);
    }
    hex::encode(h.finalize())
}

fn numbers(data: &[Data]) -> Vec<u64> {
    let line = match data.first() {
        Some(Data::Line(l)) | Some(Data::Literal(l, _)) => l.clone(),
        _ => Vec::new(),
    };
    String::from_utf8_lossy(&line).split_whitespace().filter_map(|w| w.parse().ok()).collect()
}

/// The inbox's highest UID (`UID FETCH * (UID)`), 0 when empty.
fn newest_uid(conn: &mut Connection) -> Result<u64, String> {
    let (status, data) = conn.uid("FETCH", &["*", "(UID)"]).map_err(|e| e.to_string())?;
    if status != "OK" {
        return Ok(0);
    }
    let re = regex::Regex::new(r"UID (\d+)").expect("valid regex");
    let mut best = 0;
    for item in &data {
        if let Data::Line(l) | Data::Literal(l, _) = item {
            if let Some(c) = re.captures(&String::from_utf8_lossy(l)) {
                best = best.max(c[1].parse().unwrap_or(0));
            }
        }
    }
    Ok(best)
}

// Read both decisions from one registry. A failed read cannot authorize
// advancing the mailbox cursor as if no trigger needed these messages.
pub(crate) fn mail_scope(config: &Config, account: &str) -> Result<(bool, bool), String> {
    let watches = triggers::mail_watches(config, account, false).map_err(triggers::storage_error)?;
    Ok((!watches.is_empty(), watches.iter().any(|t| !triggers::headers_only(t))))
}

/// What a plan's watch fetches of a new message: these headers, never its text.
/// (A replies-due watch also needs a mass mailing's headers: still headers only, plans/sources.rs.)
const HEADERS_ONLY: &str = "(BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID LIST-ID LIST-UNSUBSCRIBE PRECEDENCE \
AUTO-SUBMITTED X-AUTO-RESPONSE-SUPPRESS)])";

/// A mass mailing by its headers (`Event.bulk`).
pub fn bulk_of(get: impl Fn(&str) -> Option<String>) -> bool {
    let has = |k: &str| get(k).is_some_and(|v| !v.trim().is_empty());
    let precedence = get("Precedence").unwrap_or_default().trim().to_lowercase();
    let auto = get("Auto-Submitted").unwrap_or_default().trim().to_lowercase();
    has("List-Id")
        || has("List-Unsubscribe")
        || has("X-Auto-Response-Suppress")
        || ["bulk", "list", "junk"].contains(&precedence.as_str())
        || (!auto.is_empty() && auto != "no")
}

#[derive(Debug)]
enum FetchError {
    Transport(String),
    Refused,
}

/// New messages' headers (mail_rules.rs: sender, list, flags, Message-ID), never their text.
fn headers_of(conn: &mut Connection, uids: &[u64]) -> Result<Vec<crate::mail_tidy::Row>, FetchError> {
    let small: Vec<u32> = uids.iter().filter_map(|u| u32::try_from(*u).ok()).collect();
    let (status, data) = conn
        .uid("FETCH", &[&crate::mail_tidy::uid_set(&small), crate::mail_tidy::FETCH_ITEMS])
        .map_err(|e| FetchError::Transport(e.to_string()))?;
    if status != "OK" {
        return Err(FetchError::Refused);
    }
    Ok(crate::mail_tidy::parse_fetch(&data))
}

/// UIDs above `last`, in order.
fn new_uids(conn: &mut Connection, last: u64) -> Result<Vec<u64>, String> {
    let range = format!("{}:*", last + 1);
    let (status, data) = conn.uid("SEARCH", &["UID", &range]).map_err(|e| e.to_string())?;
    if status != "OK" {
        return Err("the search was refused".into());
    }
    let mut found: Vec<u64> = numbers(&data).into_iter().filter(|u| *u > last).collect();
    found.sort_unstable();
    found.dedup();
    Ok(found)
}

/// One message read (its first bytes; `text` false: its headers only), as an event. None: gone meanwhile.
fn read_one(conn: &mut Connection, account: &str, uid: u64, text: bool) -> Result<Option<Event>, FetchError> {
    let items = if text { format!("(BODY.PEEK[]<0.{FETCH_BYTES}>)") } else { HEADERS_ONLY.to_string() };
    let (status, data) = conn.uid("FETCH", &[&uid.to_string(), &items]).map_err(|e| FetchError::Transport(e.to_string()))?;
    // Only a successful FETCH without a message can consume a vanished UID.
    if status != "OK" {
        return Err(FetchError::Refused);
    }
    let Some(raw) = data.iter().find_map(Data::literal).filter(|r| !r.is_empty()) else { return Ok(None) };
    let (message, text, files) = mailbox::message_text(raw);
    let mut text = text;
    if !files.is_empty() {
        text.push_str(&format!("\n\n[attachments: {}]", files.join(", ")));
    }
    Ok(Some(Event {
        kind: MAIL.into(),
        at: py::time_time(),
        from: mailbox::decode(message.get("From").as_deref()),
        subject: mailbox::decode(message.get("Subject").as_deref()),
        date: message.get("Date").unwrap_or_default(),
        message_id: message.get("Message-ID").unwrap_or_default().trim().to_string(),
        mail_ref: format!("{account}|{FOLDER}|{uid}"),
        text,
        bulk: bulk_of(|k| message.get(k)),
        ..Event::default()
    }))
}

// Keep the fast batch path. Before giving up on any UID, try it on
// its own: a refused set says nothing about the other messages.
fn filing_headers(
    config: &Config, id: &str, conn: &mut Connection, uids: &[u64], saved: &mut Checkpoint,
) -> Result<Vec<crate::mail_tidy::Row>, String> {
    let split = saved.headers.values().any(|n| *n >= triggers::START_TRIES - 1);
    let mut rows = Vec::new();
    let mut skipped = Vec::new();
    for group in uids.chunks(if split { 1 } else { uids.len() }) {
        match headers_of(conn, group) {
            Ok(batch) => rows.extend(batch),
            Err(FetchError::Transport(why)) => return Err(why),
            Err(FetchError::Refused) => {
                if !crate::threads::lab::automation::open(config) {
                    return Err("mail watch paused".into());
                }
                let now = py::time_time();
                for uid in group {
                    let first = *saved.headers_since.entry(*uid).or_insert(now);
                    skip_refused(saved.headers.entry(*uid).or_default(), first, now);
                }
                if group.len() > 1 || saved.headers[&group[0]] < triggers::START_TRIES {
                    save_checkpoint(config, id, saved);
                    return Err("the header fetch was refused".into());
                }
                skipped.push(group[0]);
            }
        }
    }
    crate::mail_rules::report_skipped(config, id, &skipped).map_err(|e| e.to_string())?;
    Ok(rows)
}

fn sleep_unless(stop: &AtomicBool, seconds: f64) {
    let until = std::time::Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
    while std::time::Instant::now() < until && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Where a session ended: told to stop, or failed (plain words).
enum Ended {
    Stopped,
    Failed(String),
}

/// One connection's life: log in, catch up, then IDLE (or look every `poll_minutes`) until it fails or is stopped.
fn session(shared: &crate::config::SharedConfig, id: &str, account: &Dict, stop: &AtomicBool) -> Ended {
    let initial = shared.get();
    let config = initial.as_ref();
    if !crate::threads::lab::automation::open(config) {
        return Ended::Stopped;
    }
    let _inbox = OpenInbox::register(config, id);
    let mut conn = match mailbox::connect(account) {
        Ok(c) => c,
        Err(e) => return Ended::Failed(e.0),
    };
    let ended = (|| -> Result<(), String> {
        let (status, _) = conn.select(&mailbox::quote_box(FOLDER), true).map_err(|e| e.to_string())?;
        if status != "OK" {
            return Err("no inbox".into());
        }
        let validity = conn.uid_validity().unwrap_or(0);
        let mut saved = match load_cursors(config).remove(id) {
            Some(c) if c.at.validity == validity => c,
            _ => {
                let fresh = Checkpoint {
                    at: Cursor { validity, last_uid: newest_uid(&mut conn)? }, ..Default::default()
                };
                if !crate::threads::lab::automation::open(config) {
                    return Ok(());
                }
                save_checkpoint(config, id, &fresh);
                tracing::info!(target: "bipbridge::triggers", account = id, uid = fresh.at.last_uid, "mailbox watched from its newest message");
                fresh
            }
        };
        let idle = conn.can_idle();
        let settings = config.triggers.clone();
        tracing::info!(target: "bipbridge::triggers", account = id, idle, "mailbox connected for routines");
        loop {
            if stop.load(Ordering::Relaxed) || !crate::threads::lab::automation::open(config) {
                return Ok(());
            }
            let uids: Vec<u64> = new_uids(&mut conn, saved.at.last_uid)?.into_iter().take(PER_LOOK).collect();
            if !uids.is_empty() && !crate::threads::lab::automation::open(config) {
                return Ok(());
            }
            // a mailbox watched only for its rules: no message read whole
            let (routines, text) = if uids.is_empty() { (false, false) } else { mail_scope(&shared.get(), id)? };
            // A rule consumes the entire batch. Never checkpoint a prefix that
            // has reached the watches but has not reached the filing step.
            let file_batch = !uids.is_empty() && crate::mail_rules::has_rules(config, id);
            saved.messages.retain(|uid, _| uids.contains(uid));
            saved.messages_since.retain(|uid, _| uids.contains(uid));
            saved.headers.retain(|uid, _| uids.contains(uid));
            saved.headers_since.retain(|uid, _| uids.contains(uid));
            for &uid in &uids {
                if routines && saved.messages.get(&uid).copied().unwrap_or(0) < triggers::START_TRIES {
                    let result = read_one(&mut conn, id, uid, text);
                    let current = shared.get();
                    if !crate::threads::lab::automation::open(&current) {
                        return Ok(());
                    }
                    match result {
                        Ok(event) => {
                            saved.messages.remove(&uid);
                            saved.messages_since.remove(&uid);
                            if let Some(event) = event {
                                offer_checked(&current, id, &event)?;
                            }
                        }
                        Err(FetchError::Transport(why)) => return Err(why),
                        Err(FetchError::Refused) => {
                            let now = py::time_time();
                            let first = *saved.messages_since.entry(uid).or_insert(now);
                            if !skip_refused(saved.messages.entry(uid).or_default(), first, now) {
                                save_checkpoint(config, id, &saved);
                                return Err("the message fetch was refused".into());
                            }
                            triggers::report_skipped_mail(&current, id, &format!("{validity}:{uid}"))?;
                            // A later failure may replay the whole batch from the old UID.
                            save_checkpoint(config, id, &saved);
                        }
                    }
                }
                if !file_batch && !crate::threads::lab::enabled() {
                    saved.at.last_uid = uid;
                    saved.messages.remove(&uid);
                    saved.messages_since.remove(&uid);
                    save_checkpoint(config, id, &saved);
                }
            }
            if let Some(&last) = uids.last() {
                let rows = if file_batch {
                    Some(filing_headers(config, id, &mut conn, &uids, &mut saved)?)
                } else {
                    None
                };
                if !crate::threads::lab::automation::open(config) {
                    return Ok(());
                }
                saved.at.last_uid = last;
                saved.messages.clear();
                saved.messages_since.clear();
                saved.headers.clear();
                saved.headers_since.clear();
                if file_batch && !crate::threads::lab::enabled() {
                    save_checkpoint(config, id, &saved);
                }
                if let Some(rows) = rows {
                    crate::mail_rules::sort_new(config, id, &rows, &mailbox::default_connect());
                }
                if crate::threads::lab::enabled() {
                    save_checkpoint(config, id, &saved);
                }
            }
            if idle {
                conn.idle(Duration::from_secs_f64(settings.idle_minutes * 60.0), &|| stop.load(Ordering::Relaxed))
                    .map_err(|e| e.to_string())?;
            } else {
                sleep_unless(stop, settings.poll_minutes * 60.0);
                conn.noop().map_err(|e| e.to_string())?;
            }
        }
    })();
    let _ = conn.logout();
    match ended {
        Ok(()) => Ended::Stopped,
        Err(why) => Ended::Failed(why),
    }
}

/// A mailbox watched until `stop`, reconnecting with backoff.
fn watch(config: crate::config::SharedConfig, id: String, account: Dict, stop: Arc<AtomicBool>) {
    let mut backoff = BACKOFF_START;
    while !stop.load(Ordering::Relaxed) {
        let started = std::time::Instant::now();
        match session(&config, &id, &account, &stop) {
            Ended::Stopped => break,
            Ended::Failed(why) => {
                if started.elapsed() > Duration::from_secs(300) {
                    backoff = BACKOFF_START; // it held a while: a short break
                }
                tracing::warn!(target: "bipbridge::triggers", account = %id, why = %why, retry_in = backoff, "mailbox watch failed");
                sleep_unless(&stop, backoff);
                backoff = (backoff * 2.0).min(BACKOFF_MAX);
            }
        }
    }
    tracing::info!(target: "bipbridge::triggers", account = %id, "mailbox no longer watched");
}

struct Worker {
    stop: Arc<AtomicBool>,
    fingerprint: String,
    thread: std::thread::JoinHandle<()>,
}

/// A new message offered to the routines of its mailbox: the ones whose filter it fits get it queued.
pub fn offer(config: &Config, account: &str, event: &Event) -> usize {
    offer_checked(config, account, event).unwrap_or_default()
}

pub(crate) fn offer_checked(config: &Config, account: &str, event: &Event) -> Result<usize, String> {
    let mut queued = 0;
    for t in triggers::mail_watches(config, account, true).map_err(triggers::storage_error)? {
        let Some(filter) = t.mail.as_ref() else { continue };
        if triggers::replies_watch(&t) {
            // a replies-due watch: its headers kept by plans/sources.rs (no turn, no queue)
            if triggers::reads_mailbox(config, &t.agent, account) && crate::plans::sources::seen_mail(config, &t, event) {
                tracing::info!(target: "bipbridge::triggers", agent = %t.agent, trigger = %t.id, "e-mail kept for the replies due");
            }
            continue;
        }
        if !triggers::takes(&t, filter, event) {
            continue;
        }
        // a plan's watch keeps the headers only (triggers.rs `headers_only`)
        let kept = if triggers::headers_only(&t) { triggers::headers_of(event) } else { event.clone() };
        match triggers::enqueue_checked(config, &t.id, kept, Some(&t)) {
            Ok(true) => {
                queued += 1;
                tracing::info!(target: "bipbridge::triggers", agent = %t.agent, trigger = %t.id, "e-mail queued for a routine");
            }
            Ok(false) => {}
            Err(why) => {
                tracing::info!(target: "bipbridge::triggers", trigger = %t.id, why = %why, "e-mail not queued");
                return Err(why);
            }
        }
    }
    Ok(queued)
}

/// Keeps one watcher per mailbox needed, and hands their messages to the routines.
pub async fn supervisor(state: AppState) {
    let mut workers: HashMap<String, Worker> = HashMap::new();
    loop {
        let config = state.config();
        let wanted = if config.triggers.mail && crate::threads::lab::automation::ready(&state.store).await.is_ok() {
            let c = config.clone();
            tokio::task::spawn_blocking(move || needed(&c)).await.unwrap_or_default()
        } else {
            HashMap::new()
        };
        workers.retain(|id, w| {
            let keep = !w.thread.is_finished() && wanted.get(id).is_some_and(|a| fingerprint(a) == w.fingerprint);
            if !keep {
                w.stop.store(true, Ordering::Relaxed);
            }
            // Wait for the previous worker to leave IDLE before replacing it.
            !w.thread.is_finished()
        });
        for (id, account) in wanted {
            if workers.contains_key(&id) {
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let (shared, s, i, a) = (state.config.clone(), stop.clone(), id.clone(), account.clone());
            let spawned = std::thread::Builder::new()
                .name(format!("mail-watch-{}", tk::head(&id, 8)))
                .spawn(move || watch(shared, i, a, s));
            match spawned {
                Ok(thread) => {
                    workers.insert(id, Worker { stop, fingerprint: fingerprint(&account), thread });
                }
                Err(err) => tracing::warn!(target: "bipbridge::triggers", error = %err, "mailbox watch not started"),
            }
        }
        tokio::time::sleep(Duration::from_secs_f64(SUPERVISE_SECONDS.min(config.triggers.tick_seconds * 2.0).max(0.5)))
            .await;
    }
}

#[cfg(test)]
mod registration_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    /// A small IMAP server with IDLE: one message at first, a second told while idling.
    pub(super) fn serve(one_batch: bool) -> (u16, std::sync::mpsc::Sender<()>) {
        serve_batch(one_batch, None)
    }

    pub(super) fn serve_batch(one_batch: bool, rules: Option<std::sync::mpsc::Sender<String>>) -> (u16, std::sync::mpsc::Sender<()>) {
        serve_fetch(one_batch, rules, Fetch::Normal)
    }

    enum Fetch {
        Normal,
        RefuseMessage,
        DisconnectAfterRefusal,
        Gone,
        RefuseHeaders,
        RefuseFirstHeader,
        ReturnHeaders,
    }

    fn serve_fetch(
        one_batch: bool, rules: Option<std::sync::mpsc::Sender<String>>, fetch: Fetch,
    ) -> (u16, std::sync::mpsc::Sender<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            sock.write_all(b"* OK [CAPABILITY IMAP4rev1 IDLE] ready\r\n").unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut messages: Vec<(u64, String)> = vec![(7, "Message-ID: <a@x>\r\nFrom: x@flytap.com\r\nSubject: un\r\n\r\nUn".into())];
            if rules.is_some() {
                messages.push((8, "Message-ID: <b@x>\r\nFrom: x@flytap.com\r\nSubject: deux\r\n\r\nDeux".into()));
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let tag = line.split(' ').next().unwrap().to_string();
                let rest = line[tag.len()..].trim().to_string();
                let upper = rest.to_uppercase();
                if upper.starts_with("CAPABILITY") {
                    sock.write_all(b"* CAPABILITY IMAP4rev1 IDLE\r\n").unwrap();
                } else if upper.starts_with("EXAMINE") {
                    sock.write_all(format!("* {} EXISTS\r\n* OK [UIDVALIDITY 3] ok\r\n", messages.len()).as_bytes()).unwrap();
                } else if upper.starts_with("UID FETCH * (UID)") {
                    sock.write_all(b"* 1 FETCH (UID 7)\r\n").unwrap();
                } else if upper.starts_with("UID SEARCH UID") {
                    let low: u64 = rest.split_whitespace().nth(3).unwrap().split(':').next().unwrap().parse().unwrap();
                    let mut uids: Vec<String> = messages.iter().filter(|m| m.0 >= low).map(|m| m.0.to_string()).collect();
                    if uids.is_empty() {
                        uids.push(messages.last().unwrap().0.to_string()); // `n:*` always gives the last one
                    }
                    sock.write_all(format!("* SEARCH {}\r\n", uids.join(" ")).as_bytes()).unwrap();
                } else if upper.starts_with("UID FETCH") && upper.contains("RFC822.SIZE") {
                    // Record the header set requested for filing. No message is moved by the fake server.
                    rules.as_ref().unwrap().send(rest.split_whitespace().nth(2).unwrap().to_string()).unwrap();
                    let requested = rest.split_whitespace().nth(2).unwrap();
                    if matches!(fetch, Fetch::RefuseHeaders)
                        || matches!(fetch, Fetch::RefuseFirstHeader) && requested.starts_with('7')
                    {
                        sock.write_all(format!("{tag} NO headers unavailable\r\n").as_bytes()).unwrap();
                        continue;
                    }
                    if matches!(fetch, Fetch::ReturnHeaders | Fetch::RefuseFirstHeader) {
                        for (i, (uid, raw)) in messages.iter().enumerate() {
                            if requested != "7:8" && requested != uid.to_string() {
                                continue;
                            }
                            let headers = &raw[..raw.find("\r\n\r\n").unwrap() + 4];
                            let line = format!("* {} FETCH (UID {uid} FLAGS () BODY[HEADER] {{{}}}\r\n{headers})\r\n",
                                               i + 1, headers.len());
                            sock.write_all(line.as_bytes()).unwrap();
                        }
                    }
                } else if upper == "UID FETCH 7:8 (UID FLAGS)" {
                    // The filing connection rechecks flags before marking either message read.
                    sock.write_all(b"* 1 FETCH (UID 7 FLAGS ())\r\n* 2 FETCH (UID 8 FLAGS ())\r\n").unwrap();
                } else if upper == "UID FETCH 8 (UID FLAGS)" {
                    sock.write_all(b"* 2 FETCH (UID 8 FLAGS ())\r\n").unwrap();
                } else if upper.starts_with("UID FETCH 8 ") && matches!(fetch, Fetch::DisconnectAfterRefusal) {
                    return;
                } else if upper.starts_with("UID FETCH 7 ")
                    && matches!(fetch, Fetch::RefuseMessage | Fetch::DisconnectAfterRefusal | Fetch::Gone)
                {
                    let status = if matches!(fetch, Fetch::Gone) { "OK" } else { "NO" };
                    sock.write_all(format!("{tag} {status} no message data\r\n").as_bytes()).unwrap();
                    continue;
                } else if upper.starts_with("UID FETCH") {
                    let uid: u64 = rest.split_whitespace().nth(2).unwrap().parse().unwrap();
                    let raw = &messages.iter().find(|m| m.0 == uid).unwrap().1;
                    sock.write_all(format!("* 1 FETCH (UID {uid} BODY[]<0> {{{}}}\r\n{raw})\r\n", raw.len()).as_bytes()).unwrap();
                } else if upper.starts_with("IDLE") && one_batch {
                    return; // end this session after its first batch
                } else if upper.starts_with("IDLE") {
                    sock.write_all(b"+ idling\r\n").unwrap();
                    // news when the test says so, DONE whenever the client sends it
                    sock.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
                    let mut done = String::new();
                    loop {
                        if rx.try_recv().is_ok() {
                            messages.push((8, "Message-ID: <b@x>\r\nFrom: Banque <b@banque.fr>\r\nSubject: deux\r\n\r\nDeux".into()));
                            sock.write_all(b"* 2 EXISTS\r\n").unwrap();
                        }
                        match reader.read_line(&mut done) {
                            Ok(0) => return,
                            Ok(_) if done.ends_with('\n') => break,
                            _ => {}
                        }
                    }
                    sock.set_read_timeout(None).unwrap();
                    assert_eq!(done.trim(), "DONE");
                } else if upper.starts_with("LOGOUT") {
                    sock.write_all(b"* BYE\r\n").unwrap();
                    sock.write_all(format!("{tag} OK bye\r\n").as_bytes()).unwrap();
                    return;
                }
                sock.write_all(format!("{tag} OK done\r\n").as_bytes()).unwrap();
            }
        });
        (port, tx)
    }

    pub(super) fn test_account(port: u16) -> Dict {
        serde_json::from_value(json!({
            "id":"a", "agents":["vie"], "host":"127.0.0.1", "port":port,
            "starttls":true, "username":"test", "password":"test"
        })).unwrap()
    }

    fn fetch_once(config: &Config, fetch: Fetch) -> (Ended, Vec<String>) {
        let shared = crate::config::SharedConfig::new(config.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let (port, _news) = serve_fetch(true, crate::mail_rules::has_rules(config, "a").then_some(tx), fetch);
        let result = session(&shared, "a", &test_account(port), &AtomicBool::new(false));
        (result, rx.try_iter().collect())
    }

    #[test]
    fn imap_fetch_no_retries_the_message_once() {
        let (_dir, config, _plan, t) = crate::plans::watch_tests::accepted();
        save_cursor(&config, "a", &Cursor { validity: 3, last_uid: 6 });
        let (result, _) = fetch_once(&config, Fetch::RefuseMessage);
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 6);
        // The fake also closes successful sessions at IDLE. Check which failure ended this one.
        assert!(matches!(result, Ended::Failed(why) if why == "the message fetch was refused"));
        assert_eq!(triggers::get(&config, &t.id).unwrap(), t);
        fetch_once(&config, Fetch::Normal);
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 7);
        fetch_once(&config, Fetch::Normal);
        let stored = triggers::get(&config, &t.id).unwrap();
        assert_eq!((stored.events_total, stored.pending.len()), (1, 1));
        assert_eq!(stored.pending[0].mail_ref, "a|INBOX|7");
        assert!(stored.pending[0].text.is_empty());
    }

    #[test]
    fn imap_fetch_ok_without_a_literal_consumes_the_vanished_uid() {
        let (_dir, config, _plan, t) = crate::plans::watch_tests::accepted();
        save_cursor(&config, "a", &Cursor { validity: 3, last_uid: 6 });
        fetch_once(&config, Fetch::Gone);
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 7);
        fetch_once(&config, Fetch::Normal);
        assert_eq!(triggers::get(&config, &t.id).unwrap(), t);
    }

    #[test]
    fn imap_fetch_no_retries_rule_headers_and_files_once() {
        let (_dir, config, _plan, t) = crate::plans::watch_tests::accepted();
        let rules = json!({"rules":[{
            "id":"fetch", "agent":"vie", "account":"a", "folder":"INBOX",
            "matcher":{"from":"x@flytap.com"}, "mark_read":true
        }]});
        std::fs::write(PathBuf::from(config.data_dir()).join("mail/rules.json"), rules.to_string()).unwrap();
        save_cursor(&config, "a", &Cursor { validity: 3, last_uid: 6 });
        let (result, headers) = fetch_once(&config, Fetch::RefuseHeaders);
        assert_eq!(headers, ["7:8"]);
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 6);
        assert!(matches!(result, Ended::Failed(why) if why == "the header fetch was refused"));
        assert_eq!(crate::mail_rules::rules_of(&config, None)[0].runs, 0);
        let offered = triggers::get(&config, &t.id).unwrap();
        assert_eq!((offered.events_total, offered.pending.len()), (2, 2));
        assert_eq!(offered.pending[0].mail_ref, "a|INBOX|7");
        assert_eq!(offered.pending[1].mail_ref, "a|INBOX|8");

        // sort_new opens its own connection. Only the retry supplies headers to sort.
        let (port, _news) = serve(true);
        mailbox::of(&config).write(&[test_account(port)]).unwrap();
        assert_eq!(fetch_once(&config, Fetch::ReturnHeaders).1, ["7:8"]);
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 8);
        assert!(fetch_once(&config, Fetch::ReturnHeaders).1.is_empty());
        assert_eq!(triggers::get(&config, &t.id).unwrap(), offered);
        let rules = crate::mail_rules::rules_of(&config, None);
        assert_eq!((rules[0].runs, rules[0].applied), (1, 2));
        assert_eq!(rules[0].filed_ids, ["<a@x>", "<b@x>"]);
    }

    #[test]
    fn imap_rule_headers_keep_the_first_uid_when_the_second_offer_fails() {
        use crate::plans::watch_tests::{accepted, FAIL_WATCH_SYNC_ON};
        for check in [4, 5] { // second message: reading the watch, then confirming it under the writer lock
            let (_dir, config, _plan, t) = accepted();
            let shared = crate::config::SharedConfig::new(config.clone());
            let mail = PathBuf::from(config.data_dir()).join("mail");
            std::fs::create_dir_all(&mail).unwrap();
            let rules = json!({"rules":[{"id":"r","agent":"vie","account":"a","folder":"INBOX"}]});
            std::fs::write(mail.join("rules.json"), rules.to_string()).unwrap();
            assert!(crate::mail_rules::has_rules(&config, "a"));
            save_cursor(&config, "a", &Cursor { validity: 3, last_uid: 6 });
            let run = || {
                let (tx, rx) = std::sync::mpsc::channel();
                let (port, _news) = serve_batch(true, Some(tx));
                let account = serde_json::from_value(json!({
                    "host":"127.0.0.1", "port":port, "starttls":true, "username":"test", "password":"test"
                })).unwrap();
                let result = session(&shared, "a", &account, &AtomicBool::new(false));
                (result, rx.try_iter().collect::<Vec<_>>())
            };
            FAIL_WATCH_SYNC_ON.set(check);
            let (result, headers) = run();
            assert!(matches!(result, Ended::Failed(_)));
            assert_eq!(FAIL_WATCH_SYNC_ON.get(), 0);
            assert!(headers.is_empty());
            assert_eq!(triggers::get(&config, &t.id).unwrap().events_total, 1);
            assert_eq!(cursor(&config, "a").unwrap().last_uid, 6);
            assert_eq!(run().1, vec!["7:8"]);
            assert_eq!(cursor(&config, "a").unwrap().last_uid, 8);
            assert!(run().1.is_empty());
            let stored = triggers::get(&config, &t.id).unwrap();
            assert_eq!((stored.events_total, stored.pending.len()), (2, 2));
            assert_eq!(stored.pending[0].mail_ref, "a|INBOX|7");
            assert_eq!(stored.pending[1].mail_ref, "a|INBOX|8");
        }
    }

    #[test]
    fn imap_uid_waits_for_watch_sync_at_scope_offer_and_enqueue() {
        use crate::plans::watch_tests::{accepted, FAIL_WATCH_SYNC_ON};
        let (_dir, config, _plan, t) = accepted();
        let shared = crate::config::SharedConfig::new(config.clone());
        save_cursor(&config, "a", &Cursor { validity: 3, last_uid: 6 });
        let run = || {
            let (port, _news) = serve(true);
            let account = serde_json::from_value(json!({
                "host":"127.0.0.1", "port":port, "starttls":true, "username":"test", "password":"test"
            })).unwrap();
            session(&shared, "a", &account, &AtomicBool::new(false))
        };
        for check in 1..=3 {
            FAIL_WATCH_SYNC_ON.set(check);
            assert!(matches!(run(), Ended::Failed(_)));
            assert_eq!(FAIL_WATCH_SYNC_ON.get(), 0);
            assert_eq!(cursor(&config, "a").unwrap().last_uid, 6);
            assert_eq!(triggers::get(&config, &t.id).unwrap(), t);
        }
        run();
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 7);
        run();
        let stored = triggers::get(&config, &t.id).unwrap();
        assert_eq!((stored.events_total, stored.pending.len()), (1, 1));
        assert_eq!(stored.pending[0].mail_ref, "a|INBOX|7");
        assert!(stored.pending[0].text.is_empty());
    }

    #[test]
    fn idle_tells_new_mail_and_only_new_mail() {
        let (port, news) = serve(false);
        let client = crate::tools_knowledge::imap::Client::connect_local("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        let mut conn: Connection = Box::new(client);
        conn.select("\"INBOX\"", true).unwrap();
        assert_eq!(conn.uid_validity(), Some(3));
        assert_eq!(newest_uid(&mut conn).unwrap(), 7);
        // `8:*` answers the last message (7) when nothing is newer: left out
        assert!(new_uids(&mut conn, 7).unwrap().is_empty());
        assert!(conn.can_idle());
        news.send(()).unwrap();
        assert!(conn.idle(Duration::from_secs(10), &|| false).unwrap());
        assert_eq!(new_uids(&mut conn, 7).unwrap(), vec![8]);
        let event = read_one(&mut conn, "acct", 8, true).unwrap().unwrap();
        assert_eq!(event.message_id, "<b@x>");
        assert_eq!(event.mail_ref, "acct|INBOX|8");
        assert!(event.from.contains("banque.fr"));
        // nothing new: the IDLE ends at its time, or when told to stop
        let started = std::time::Instant::now();
        assert!(!conn.idle(Duration::from_millis(800), &|| false).unwrap());
        assert!(started.elapsed() < Duration::from_secs(4));
        let stop = AtomicBool::new(true);
        assert!(!conn.idle(Duration::from_secs(60), &|| stop.load(Ordering::Relaxed)).unwrap());
        conn.logout().unwrap();
    }

    #[test]
    fn skipping_requires_both_three_refusals_and_fifteen_minutes() {
        let mut tries = 0;
        assert!(!skip_refused(&mut tries, 10.0, 10.0));
        assert!(!skip_refused(&mut tries, 10.0, 910.0));
        assert!(!skip_refused(&mut tries, 10.0, 909.99));
        assert!(skip_refused(&mut tries, 10.0, 910.0));
    }

    // Move just the persisted clock, so reconnects exercise the actual retry state.
    fn age_refusal(config: &Config, clock: &str, uid: &str) {
        let path = cursors_path(config);
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        saved["a"][clock][uid] = json!(py::time_time() - 901.0);
        std::fs::write(path, saved.to_string()).unwrap();
    }

    fn inbox_rule(config: &Config, skipped: &[u64]) {
        let rules = json!({"rules":[{
            "id":"r", "agent":"vie", "account":"a", "folder":"INBOX", "skipped":skipped,
            "matcher":{"from":"nobody@example.org"}
        }]});
        std::fs::write(PathBuf::from(config.data_dir()).join("mail/rules.json"), rules.to_string()).unwrap();
    }

    #[test]
    fn regression_a_refused_message_does_not_block_the_inbox_forever() {
        let (_dir, config, _plan, t) = crate::plans::watch_tests::accepted();
        save_cursor(&config, "a", &Cursor { validity: 3, last_uid: 6 });
        for _ in 0..10 {
            fetch_once(&config, Fetch::RefuseMessage);
            assert_eq!(cursor(&config, "a").unwrap().last_uid, 6);
            assert!(triggers::get(&config, &t.id).unwrap().runs.is_empty());
        }
        age_refusal(&config, "messages_since", "7");
        fetch_once(&config, Fetch::RefuseMessage);
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 7);
        let stored = triggers::get(&config, &t.id).unwrap();
        assert_eq!(stored.runs.len(), 1);
        assert!(!stored.runs[0].ok);
        assert!(stored.pending.is_empty());
    }

    #[test]
    fn temporary_refusals_do_not_lose_an_email_or_trigger_a_notice() {
        let (_dir, c, _plan, t) = crate::plans::watch_tests::accepted();
        save_cursor(&c, "a", &Cursor { validity: 3, last_uid: 6 });
        for _ in 0..4 {
            fetch_once(&c, Fetch::RefuseMessage);
        }
        fetch_once(&c, Fetch::Normal);
        let stored = triggers::get(&c, &t.id).unwrap();
        assert_eq!(stored.pending.len(), 1);
        assert!(stored.runs.is_empty());
    }

    #[test]
    fn a_later_disconnect_does_not_repeat_the_skip_notice() {
        let (_dir, c, _plan, t) = crate::plans::watch_tests::accepted();
        inbox_rule(&c, &[]);
        save_cursor(&c, "a", &Cursor { validity: 3, last_uid: 6 });
        fetch_once(&c, Fetch::RefuseMessage);
        age_refusal(&c, "messages_since", "7");
        fetch_once(&c, Fetch::RefuseMessage);
        assert!(triggers::get(&c, &t.id).unwrap().runs.is_empty());
        fetch_once(&c, Fetch::DisconnectAfterRefusal);
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 6);
        assert_eq!(triggers::get(&c, &t.id).unwrap().runs.len(), 1);
        fetch_once(&c, Fetch::RefuseMessage);
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 8);
        let stored = triggers::get(&c, &t.id).unwrap();
        assert_eq!(stored.runs.len(), 1);
        assert_eq!(stored.pending[0].mail_ref, "a|INBOX|8");
    }

    #[test]
    fn a_clean_header_batch_clears_the_previous_filing_notice() {
        let (_dir, c, _plan, t) = crate::plans::watch_tests::accepted();
        assert!(triggers::remove(&c, &t.id));
        inbox_rule(&c, &[5]);
        save_cursor(&c, "a", &Cursor { validity: 3, last_uid: 6 });
        fetch_once(&c, Fetch::ReturnHeaders);
        assert!(crate::mail_rules::rules_of(&c, None)[0].skipped.is_empty());
    }

    #[test]
    fn skipped_email_notices_use_plain_words_without_internal_numbers() {
        let (_dir, c, _plan, t) = crate::plans::watch_tests::accepted();
        inbox_rule(&c, &[987654]);
        // Retry the same notice after an interrupted cursor write.
        for _ in 0..2 {
            triggers::report_skipped_mail(&c, "a", "3:987654").unwrap();
        }
        assert_eq!(triggers::get(&c, &t.id).unwrap().runs.len(), 1);
        let rule = &crate::mail_rules::rules_of(&c, None)[0];
        let line = crate::mail_rules::view(&c, rule)["line"].as_str().unwrap().to_string();
        let run = triggers::get(&c, &t.id).unwrap().runs.remove(0);
        for text in [line, run.message] {
            assert!(text.to_lowercase().contains("e-mail"), "{text}");
            assert!(!text.contains("987654"), "{text}");
        }
    }

    #[test]
    fn all_skip_notices_are_short_and_use_the_same_noun() {
        for lang in ["fr", "en", "de", "es"] {
            for message in [triggers::skipped_notice(lang), crate::mail_rules::skipped_notice(lang, 1),
                crate::mail_rules::skipped_notice(lang, 2)] {
                assert!(message.to_lowercase().contains("e-mail"), "{message}");
                assert!(message.chars().count() < 60 && !message.contains(|c: char| c.is_ascii_digit()), "{message}");
            }
        }
    }

    #[test]
    fn brief_header_refusals_do_not_skip_filing() {
        let (_dir, c, _plan, t) = crate::plans::watch_tests::accepted();
        assert!(triggers::remove(&c, &t.id));
        inbox_rule(&c, &[]);
        save_cursor(&c, "a", &Cursor { validity: 3, last_uid: 6 });
        for _ in 0..4 {
            fetch_once(&c, Fetch::RefuseFirstHeader);
            assert_eq!(cursor(&c, "a").unwrap().last_uid, 6);
        }
        fetch_once(&c, Fetch::ReturnHeaders);
        assert_eq!(cursor(&c, "a").unwrap().last_uid, 8);
        assert!(crate::mail_rules::rules_of(&c, None)[0].skipped.is_empty());
    }

    #[test]
    fn refusing_one_header_still_files_the_next_uid_with_only_rules() {
        let (_dir, config, _plan, t) = crate::plans::watch_tests::accepted();
        assert!(triggers::remove(&config, &t.id));
        let rules = json!({"rules":[{
            "id":"fetch", "agent":"vie", "account":"a", "folder":"INBOX",
            "matcher":{"from":"x@flytap.com"}, "mark_read":true
        }]});
        std::fs::write(PathBuf::from(config.data_dir()).join("mail/rules.json"), rules.to_string()).unwrap();
        save_cursor(&config, "a", &Cursor { validity: 3, last_uid: 6 });
        for _ in 1..triggers::START_TRIES {
            assert_eq!(fetch_once(&config, Fetch::RefuseFirstHeader).1, ["7:8"]);
            assert_eq!(cursor(&config, "a").unwrap().last_uid, 6);
        }
        age_refusal(&config, "headers_since", "7");
        let (port, _news) = serve(true);
        mailbox::of(&config).write(&[test_account(port)]).unwrap();
        assert_eq!(fetch_once(&config, Fetch::RefuseFirstHeader).1, ["7", "8"]);
        assert_eq!(cursor(&config, "a").unwrap().last_uid, 8);
        let rule = &crate::mail_rules::rules_of(&config, None)[0];
        assert_eq!(rule.filed_ids, ["<b@x>"]);
        assert_eq!(rule.skipped, [7]);
    }
}
