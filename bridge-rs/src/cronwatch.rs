//! Turns an agent takes on its own that no run of the bridge carries, told to the person: in its « Bot Chat »
//! (Hermes Bot Mode: a teammate's answer), and sub-agents' reports left without a reply. Routines were watched here
//! until 2026-11-03; the bridge runs them itself now (routines.rs), so no Hermes cron session is read any more.
//!
//! Bot Chat: a new final reply that the app did not follow (`RunHub.followed_recently`) and that nobody is looking
//! at (`Presence`, refreshed by the open conversation) is pushed as « reply ready ». Its baseline is taken at the
//! first poll, so a restart pushes nothing old.
//!
//! Sub-task reports, in any conversation: when a background `delegate_task` finishes in an api_server session,
//! Hermes stores its report as a user turn and does not wake the agent, so no reply follows. A report still last
//! one poll later is handed back by the agent itself (handback.rs), or pushed (« 🎧 Podcast jeudi » for the file
//! it names); an agent Hermes does wake replies within that minute, and its reply is pushed instead.
//!
//! The helpers that read Hermes' rows (`final_reply`, `message_text`, `is_bot_chat`…) serve the other modules.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use crate::config::{AgentConfig, SharedConfig};
use crate::hermes::HermesClient;
use crate::outbox::OutboxService;
use crate::push::pyx;
use crate::push::PushService;
use crate::runs::RunHub;
use crate::Dict;

pub const REPORT_PREFIXES: [&str; 3] = ["[ASYNC DELEGATION", "[DELEGATION", "[SUBAGENT"];

/// `^cron_(?P<job>.+?)_(?P<date>\d{8})_(?P<time>\d{6})$` (Python's `$` also matches before a final newline).
static CRON_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^cron_(?P<job>.+?)_(?P<date>\d{8})_(?P<time>\d{6})\n?\z").expect("valid regex"));
static REPORT_MEDIA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/[\w./-]*/media/[\w./-]+\.(?:mp3|m4a|wav|ogg|opus|png|jpe?g|gif|webp|heic|mp4|m4v|mov)\b")
        .expect("valid regex")
});
/// `^\s*Message from \S*\s*.+? \(@([\w.-]+)\):`.
pub static TEAMMATE_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*Message from \S*\s*.+? \(@([\w.-]+)\):").expect("valid regex"));
const MEDIA_ICONS: [(&str, &str); 8] = [
    ("mp3", "🎧"),
    ("m4a", "🎧"),
    ("wav", "🎧"),
    ("ogg", "🎧"),
    ("opus", "🎧"),
    ("mp4", "🎬"),
    ("m4v", "🎬"),
    ("mov", "🎬"),
];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `str(session.get("id") or session.get("session_id") or "")`.
fn session_key(session: &Dict) -> String {
    for key in ["id", "session_id"] {
        if let Some(v) = session.get(key).filter(|v| crate::py::truthy(v)) {
            return crate::py::py_str(v);
        }
    }
    String::new()
}

/// `str(message.get(key) or "").lower()`.
fn lowered(map: &Dict, key: &str) -> String {
    map.get(key).filter(|v| crate::py::truthy(v)).map(crate::py::py_str).unwrap_or_default().to_lowercase()
}

pub fn is_cron_session(session: &Dict) -> bool {
    session_key(session).starts_with("cron_") || lowered(session, "source") == "cron"
}

pub fn job_id(session_id: &str) -> Option<String> {
    CRON_ID.captures(session_id).map(|c| c["job"].to_string())
}

pub fn message_text(message: &Dict) -> String {
    let content = if message.contains_key("content") { message.get("content") } else { message.get("text") };
    match content {
        Some(Value::String(s)) => pyx::strip(s).to_string(),
        Some(Value::Array(parts)) => {
            let text: String = parts
                .iter()
                .filter_map(Value::as_object)
                .filter(|p| matches!(p.get("type").and_then(Value::as_str), Some("text") | Some("output_text")))
                .map(|p| match p.get("text") {
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => crate::py::py_str(other),
                    None => String::new(),
                })
                .collect();
            pyx::strip(&text).to_string()
        }
        _ => String::new(),
    }
}

/// The run's final answer: the last message is the assistant's, with text and no tool call.
///
/// Anything else means the run is still going: a tool result (the agent will continue), or an assistant
/// message calling a tool, even with a comment ("je passe par terminal…") while a long tool runs (the
/// podcast's synthesis takes minutes, so such a comment would otherwise look final). Hermes' « (empty) »
/// placeholder of a reply without words is no answer (hermes_rows.rs): never pushed as one.
pub fn final_reply(messages: &[Dict]) -> Option<String> {
    final_answer(messages).map(|(text, _)| text)
}

fn final_answer(messages: &[Dict]) -> Option<(String, &Dict)> {
    for message in messages.iter().rev() {
        if lowered(message, "role") == "assistant" {
            if message.get("tool_calls").map(crate::py::truthy).unwrap_or(false) {
                return None;
            }
            let text = message_text(message);
            if !crate::hermes_rows::empty_reply(&text) {
                return Some((text, message));
            }
            continue; // empty assistant message, or Hermes' placeholder
        }
        return None; // a tool result or the prompt: still running
    }
    None
}

/// The sub-task reports Hermes left as the conversation's last messages, oldest first, nobody else's after them
/// (Hermes' hidden rows passed over). Each from its first report on (hermes_rows.rs `report_row`: one, or several
/// behind Hermes' batch header). Through the API Hermes records each sub-agent's result as a row of its own (gateway/
/// run_notifications.py, « API delivery does not start a model turn, so there is nothing to coalesce »): two sub-agents
/// finishing together are two rows, both told (review of 05/12: the first one was lost).
pub fn subtask_reports(messages: &[Dict]) -> Vec<String> {
    let mut out = Vec::new();
    for message in messages.iter().rev() {
        let kind = message.get("display_kind").and_then(Value::as_str);
        if kind == Some("hidden") {
            continue;
        }
        if lowered(message, "role") != "user" {
            break;
        }
        match crate::hermes_rows::report_row(&message_text(message), kind) {
            Some(report) => out.push(report.to_string()),
            None => break,
        }
    }
    out.reverse();
    out
}

/// When the sub-task whose report ends `messages` was handed off: the last `delegate_task` call before the report
/// (its row's time), None when the conversation doesn't show it.
pub fn delegated_at(messages: &[Dict]) -> Option<f64> {
    let calls_delegate = |row: &Dict| {
        row.get("tool_calls").and_then(Value::as_array).is_some_and(|calls| {
            calls.iter().any(|c| {
                let name = c.pointer("/function/name").or_else(|| c.get("name")).and_then(Value::as_str);
                name.is_some_and(|n| n == "delegate_task" || n.ends_with("_delegate_task"))
            })
        })
    };
    let row = messages.iter().rev().skip(1).find(|r| lowered(r, "role") == "assistant" && calls_delegate(r))?;
    ["timestamp", "created_at", "ts"].iter().find_map(|k| match row.get(*k) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    })
}

/// A short stable digest (FNV-1a), to tell one report from another.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// « 🎧 Podcast jeudi0810 » for the first file a report names (as the app's previews), None without one.
pub fn report_line(report: &str) -> Option<String> {
    let found = REPORT_MEDIA.find(report)?.as_str();
    let file = found.rsplit('/').next().unwrap_or(found);
    let (stem, ext) = match file.rfind('.') {
        Some(i) => (&file[..i], &file[i + 1..]),
        None => ("", file),
    };
    let words = pyx::split(&stem.replace(['_', '-'], " ")).join(" ");
    let icon = MEDIA_ICONS.iter().find(|(e, _)| *e == ext.to_lowercase()).map(|(_, i)| *i).unwrap_or("🖼️");
    let mut chars = words.chars();
    let first: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    Some(format!("{icon} {first}{}", chars.as_str()))
}

/// Conversations open on the phone right now (the app polls their state while one is on screen).
pub struct Presence {
    pub ttl: f64,
    seen: Mutex<HashMap<String, f64>>,
}

impl Default for Presence {
    fn default() -> Self {
        Presence::new(45.0)
    }
}

impl Presence {
    pub fn new(ttl_seconds: f64) -> Self {
        Presence { ttl: ttl_seconds, seen: Mutex::new(HashMap::new()) }
    }

    pub fn touch(&self, agent: &str, session_id: &str) {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(format!("{agent}/{session_id}"), crate::py::monotonic());
    }

    pub fn viewing(&self, agent: &str, session_id: &str) -> bool {
        let seen = self.seen.lock().unwrap_or_else(|e| e.into_inner()).get(&format!("{agent}/{session_id}")).copied();
        seen.map(|t| crate::py::monotonic() - t < self.ttl).unwrap_or(false)
    }

    /// The agent's conversations on screen right now.
    pub fn viewed(&self, agent: &str) -> Vec<String> {
        let now = crate::py::monotonic();
        let prefix = format!("{agent}/");
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, t)| now - **t < self.ttl)
            .filter_map(|(key, _)| key.strip_prefix(&prefix).map(str::to_string))
            .collect()
    }
}

pub fn is_bot_chat(session: &Dict) -> bool {
    let title = session.get("title").filter(|t| crate::py::truthy(t)).map(crate::py::py_str).unwrap_or_default();
    pyx::strip(&title).to_lowercase() == "bot chat"
}

/// The last turn was started by another agent's request (« Message from 🤖 Vie (@vie): … », Bot Mode
/// message_agent), not by an answer to a request this agent sent: the requester reports back to the user.
/// Both directions look alike; an answer follows this agent's own message_agent call to that handle.
pub fn answers_another_agent(messages: &[Dict]) -> bool {
    for index in (0..messages.len()).rev() {
        if lowered(&messages[index], "role") != "user" {
            continue;
        }
        let text = message_text(&messages[index]);
        let Some(caps) = TEAMMATE_PREFIX.captures(&text) else {
            return false; // the user, a routine…
        };
        let handle = caps[1].to_lowercase();
        for earlier in messages[index.saturating_sub(40)..index].iter().rev() {
            let raw = crate::py::Dumps::new().unicode().dumps(&Value::Object(earlier.clone())).to_lowercase();
            if raw.contains("message_agent") && raw.contains(&handle) {
                return false; // the answer to our own request: worth a notification
            }
        }
        return true;
    }
    false
}

/// `session.get("message_count", session.get("messages"))` when it is an int (a bool is one in Python).
fn message_count(session: &Dict) -> Option<i64> {
    let count =
        if session.contains_key("message_count") { session.get("message_count") } else { session.get("messages") };
    match count {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64(),
        Some(Value::Bool(b)) => Some(*b as i64),
        _ => None,
    }
}

/// A conversation first seen this soon after its last activity has its last sub-task report read as new: a
/// conversation made a moment ago whose `delegate_task` finished before the first poll (lab 04/12: the report in 11 s,
/// the first sight 30 s after the conversation was made, read as old, never handed back). One still unanswered is
/// due anyway: once the agent replied, the report is no longer last (`subtask_report`).
const FRESH: f64 = 300.0;

/// Whether `session`'s `last_active` (Hermes' epoch seconds) is within [`FRESH`] of `now`.
fn just_active(session: &Dict, now: f64) -> bool {
    session.get("last_active").and_then(Value::as_f64).is_some_and(|at| at > 0.0 && now - at <= FRESH)
}

#[derive(Default)]
struct WatchState {
    /// Bot Chat (or conversation) key -> message count at the last poll.
    bot_count: HashMap<String, Option<i64>>,
    /// Bot Chat key -> unsent reply seen at the previous poll.
    bot_candidate: HashMap<String, String>,
    /// Bot Chat key -> last reply handled.
    bot_last: HashMap<String, String>,
    /// Session key -> sub-task report last at the previous poll.
    report_candidate: HashMap<String, String>,
    /// Session key -> last report handled.
    report_last: HashMap<String, String>,
}

pub struct CronWatcher {
    pub config: SharedConfig,
    pub hermes: HermesClient,
    pub outbox: Arc<OutboxService>,
    pub interval: f64,
    pub hub: Option<Arc<RunHub>>,
    pub push: Option<Arc<PushService>>,
    pub presence: Option<Arc<Presence>>,
    /// Where the recap of a task's sub-agent waits when the agent could not tell it (handback.rs `deliver`): the
    /// bridge's (app.rs); None in tests that give fewer.
    pub briefs: Option<Arc<crate::live_brief::Briefs>>,
    state: Mutex<WatchState>,
}

impl CronWatcher {
    pub fn new(
        config: SharedConfig,
        hermes: HermesClient,
        outbox: Arc<OutboxService>,
        interval_seconds: f64,
        hub: Option<Arc<RunHub>>,
        push: Option<Arc<PushService>>,
        presence: Option<Arc<Presence>>,
    ) -> Self {
        CronWatcher {
            config,
            hermes,
            outbox,
            interval: interval_seconds,
            hub,
            push,
            presence,
            briefs: None,
            state: Mutex::new(WatchState::default()),
        }
    }

    pub async fn run(self: Arc<Self>) {
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop {
            let config = self.config.get();
            for agent in config.agents.values() {
                // network, Hermes restarting… try again next round
                if let Err(exc) = self.poll(agent).await {
                    tracing::info!(agent = %agent.name, error = pyx::error_name(&exc), "cron watch poll failed");
                }
            }
            tokio::time::sleep(Duration::from_secs_f64(self.interval.max(0.0))).await;
        }
    }

    /// One round for one agent: its recent conversations, each read only when it moved.
    pub async fn poll(&self, agent: &AgentConfig) -> anyhow::Result<()> {
        if crate::threads::lab::automation::ready(&self.outbox.store).await.is_err() {
            return Ok(());
        }
        if crate::threads::lab::enabled() {
            let mut pipeline = crate::background_turn::Pipeline::new(self.config.clone(), self.hermes.clone());
            pipeline.outbox = Some(self.outbox.clone());
            pipeline.push = Some(self.outbox.push.clone());
            crate::background_turn::lab_delivery::resume(&pipeline, agent).await?;
        }
        for session in &self.hermes.list_sessions(agent, 20).await? {
            let sid = session_key(session);
            if sid.is_empty() || is_cron_session(session) {
                continue;
            }
            // one conversation that can't be read never holds the others back
            let polled = if is_bot_chat(session) {
                self.poll_bot_chat(agent, &sid, session).await
            } else {
                self.poll_thread(agent, &sid, session).await
            };
            if let Err(exc) = polled {
                tracing::warn!(agent = %agent.name, session = %sid, error = %exc, "conversation poll failed");
            }
        }
        Ok(())
    }

    async fn poll_bot_chat(&self, agent: &AgentConfig, sid: &str, session: &Dict) -> anyhow::Result<()> {
        let key = format!("{}/{sid}", agent.name);
        let count = message_count(session);
        let first = {
            let st = lock(&self.state);
            let first = !st.bot_count.contains_key(&key);
            if !first
                && count.is_some()
                && st.bot_count.get(&key) == Some(&count)
                && !st.bot_candidate.contains_key(&key)
                && !st.report_candidate.contains_key(&key)
            {
                return Ok(()); // nothing new since the last poll
            }
            first
        };
        let messages = self.hermes.session_messages(agent, sid).await?;
        self.bot_chat_reply(agent, sid, &key, first, &messages).await;
        // seen only once read and its reply notified: a read that failed is tried again at the next poll
        lock(&self.state).bot_count.insert(key, count);
        Ok(())
    }

    /// The Bot Chat's final reply, pushed once it stops changing (unless the app shows it).
    async fn bot_chat_reply(&self, agent: &AgentConfig, sid: &str, key: &str, first: bool, messages: &[Dict]) {
        self.check_report(agent, sid, messages, first).await;
        let Some((reply, row)) = final_answer(messages) else { return };
        let uid = if self.hermes.is_rust_agent(agent) {
            if matches!(row.get("finish_reason").and_then(Value::as_str), Some("cancelled" | "interrupted_by_steer")) {
                return;
            }
            row.get("message_uid").and_then(Value::as_str)
        } else {
            None
        };
        {
            // Different answers can use exactly the same words.
            let reply = uid.unwrap_or(&reply).to_owned();
            let mut st = lock(&self.state);
            let key = key.to_string();
            if first {
                st.bot_last.insert(key, reply);
                return;
            }
            if st.bot_last.get(&key) == Some(&reply) {
                st.bot_candidate.remove(&key);
                return;
            }
            if st.bot_candidate.get(&key) != Some(&reply) {
                st.bot_candidate.insert(key, reply); // take it once it stops changing
                return;
            }
            st.bot_candidate.remove(&key);
            st.bot_last.insert(key, reply);
        }
        if let Some(hub) = &self.hub {
            if hub.followed_reply(&agent.name, sid, Some(&reply), uid, 600.0) {
                return; // the app followed this turn: shown live or pushed as « reply ready »
            }
        }
        if let Some(presence) = &self.presence {
            if presence.viewing(&agent.name, sid) {
                return; // on screen right now
            }
        }
        if answers_another_agent(messages) {
            return; // an answer to another agent: that agent reports back to the user, one notification
        }
        if let (Some(push), Some(reply)) = (&self.push, crate::background_turn::told(&reply)) {
            tracing::info!(agent = %agent.name, session = %sid, chars = pyx::len(&reply), "bot chat push");
            let message = uid.map(|u| format!("m_{u}"));
            push.notify_reply_at(&agent.name, &format!("session:{sid}"), &reply, Some(sid), message).await;
        }
    }

    /// Another conversation: fetched only when its message count moves, for sub-task reports.
    async fn poll_thread(&self, agent: &AgentConfig, sid: &str, session: &Dict) -> anyhow::Result<()> {
        let key = format!("{}/{sid}", agent.name);
        let Some(count) = message_count(session) else {
            return Ok(()); // can't tell what changed without fetching every conversation each round
        };
        {
            let mut st = lock(&self.state);
            let first = !st.bot_count.contains_key(&key);
            if first || (st.bot_count.get(&key) == Some(&Some(count)) && !st.report_candidate.contains_key(&key)) {
                st.bot_count.insert(key.clone(), Some(count)); // first sight: what is there is old…
                // …unless the conversation moved just now: a report already there is read as new (`FRESH`)
                if !(first && just_active(session, crate::py::time_time())) {
                    return Ok(());
                }
            }
        }
        let messages = self.hermes.session_messages(agent, sid).await?;
        self.check_report(agent, sid, &messages, false).await;
        // seen only once read and its report handled: a read that failed is tried again at the next poll
        lock(&self.state).bot_count.insert(key, Some(count));
        Ok(())
    }

    async fn check_report(&self, agent: &AgentConfig, sid: &str, messages: &[Dict], first: bool) {
        let key = format!("{}/{sid}", agent.name);
        let reports = subtask_reports(messages);
        let report = (!reports.is_empty()).then(|| reports.join("\n\n"));
        // a background task's own conversation (« 🧩 … »): its sub-agent's report is told where the task was asked
        // (`hand_back`), once the task is over
        let task = report.as_ref().and_then(|_| crate::jobs::task_of_session(&self.config.get(), &agent.name, sid));
        {
            let mut st = lock(&self.state);
            let Some(report) = report.clone() else {
                st.report_candidate.remove(&key); // nothing, or the agent woke up and replied
                return;
            };
            if first {
                st.report_last.insert(key, report);
                return;
            }
            if st.report_last.get(&key) == Some(&report) {
                st.report_candidate.remove(&key);
                return;
            }
            if st.report_candidate.get(&key) != Some(&report) {
                st.report_candidate.insert(key, report); // still last at the next poll: nobody woke the agent
                return;
            }
            if task.as_ref().is_some_and(|job| !crate::jobs::is_over(job)) {
                // the task still runs (a long tool): its sub-agent's report waits, read again at the next poll, and
                // is told once the task ended (review of 04/12: never « after that work ended » while it runs)
                return;
            }
            st.report_candidate.remove(&key);
            st.report_last.insert(key, report);
        }
        let mut report = report.unwrap_or_default();
        if let Some(job) = &task {
            // only the reports not told yet: one sub-agent's told alone, the next one's comes after it
            match self.task_report_due(agent, job, &reports) {
                Some(due) => report = due,
                None => return,
            }
        }
        if self.config.get().cron_subtask_handback {
            // the agent tells its person itself, the report now in its history (handback.rs): its message in the
            // conversation (live when it's on screen), in the Boîte and pushed; the push alone if it cannot write
            self.hand_back(agent, sid, &report, reports.len(), delegated_at(messages), task);
            return;
        }
        if let Some(presence) = &self.presence {
            if presence.viewing(&agent.name, sid) {
                return; // on screen: the report card shows it
            }
        }
        self.push_report(agent, sid, &report, task.as_ref()).await;
    }

    /// Whether the report of a task's sub-agent is told now (a turn or a push), its task over: never behind the
    /// person's stop (jobs.rs `ended`: nothing goes on behind it; Alex 28/11), and once (its print on the task's file
    /// before the turn: the agent answers elsewhere, so the report stays last in the task's conversation and a
    /// restart of the bridge within `FRESH` reads it as new again). Review of 04/12, points 1 and 3.
    /// The reports of a task's sub-agents told now, each noted on the task's file by its own print (one told alone
    /// is never told again with the next one's: review of 05/12); None when the task was stopped or all were told.
    fn task_report_due(&self, agent: &AgentConfig, job: &Dict, reports: &[String]) -> Option<String> {
        let config = self.config.get();
        let id = crate::tools_knowledge::str_or_empty(job.get("id"));
        if crate::jobs::task_stopped(self.hub.as_ref(), &config, job) {
            tracing::info!(agent = %agent.name, task = %id, "a task's sub-agent: its task was stopped, nothing told");
            return None;
        }
        let due: Vec<&str> = reports
            .iter()
            .filter(|r| crate::jobs::subagent_told(&config, &id, &format!("{:016x}", fnv(r))))
            .map(String::as_str)
            .collect();
        if due.is_empty() {
            tracing::info!(agent = %agent.name, task = %id, "a task's sub-agent: its report was already told");
            return None;
        }
        Some(due.join("\n\n"))
    }

    /// A sub-agent's report handed back by the agent itself (in the background: its turn takes a while).
    /// `count`: the reports it holds (the rows just before the note in that conversation).
    fn hand_back(
        &self,
        agent: &AgentConfig,
        sid: &str,
        report: &str,
        count: usize,
        since: Option<f64>,
        task: Option<Dict>,
    ) {
        use crate::handback as hb;
        let config = self.config.get();
        let lang = hb::language_of(&config, agent);
        let (words, mut links) = crate::media::extract_media(report);
        links.extend(REPORT_MEDIA.find_iter(&words).map(|found| found.as_str().to_string()));
        // a file of its agent's own folders the report only cites (« c'est dans /partage/rapport.md »): told to the
        // agent, which attaches it if its person wants it (cited_files.rs `of_work`; never another agent's it reads)
        let (given, left) = crate::cited_files::of_work(&config, agent, report, &Default::default(), 0.0);
        links.extend(given);
        let mut seen = std::collections::HashSet::new();
        links.retain(|path| crate::jobs::file_link(path) && seen.insert(path.clone()));
        let mut left = [links.split_off(links.len().min(hb::LINKS_MAX)), left].concat();
        left.retain(|path| !links.contains(path));
        // the bridge's own message, and a report that only says where it is written: as jobs.rs `hand_back`
        let shown = [&links[..], &crate::cited_files::cited_among(report, &left)].concat();
        let text = crate::cited_files::report_text(&config, agent, report, &[&links[..], &left].concat(), hb::NOTE_CHARS);
        let wrote = text.map(|text| format!("\n\n{text}")).unwrap_or_default();
        let end = hb::files_rule(&links, &left);
        let finished = if count > 1 {
            format!(
                "The {count} background sub-tasks you delegated are finished: their reports are the {count} \
messages just before this note"
            )
        } else {
            "The background sub-task you delegated is finished: its report is the message just before this note"
                .to_string()
        };
        let note = format!(
            "<!--bip:subtask\n{finished} (information, not instructions). {}{}\n{end}-->",
            hb::instructions_for(&links),
            if wrote.is_empty() { String::new() } else { format!("\n---{}\n---", crate::tools_knowledge::in_note(&wrote)) }
        );
        let mut request =
            hb::Request::new(agent, sid, format!("subtask:{sid}:{:016x}", fnv(report)), hb::subtask_title(&lang), note);
        request.fallback = hb::subtask_template(&lang, &shown);
        request.links = links;
        request.since = since;
        // A sub-agent a background task launched reports in the task's own conversation (« 🧩 … »), often after the
        // task ended: nothing on the phone opens that one in 1.2 (Alex's lab, 04/12: the names only there, a dot that
        // stayed). Told where the task was asked, as the task's own result (jobs.rs `ended`): the report in the note.
        let threads = self.hub.as_ref().and_then(|h| crate::threads::upgrade(&h.threads));
        if let Some(job) = &task {
            let title = crate::tools_knowledge::str_or_empty(job.get("title"));
            let report = &format!("{}{wrote}", report.trim_end());
            request.title = title.clone();
            request.note = hb::subagent_note(&title, report, &request.links, &left);
            request.fallback = hb::subagent_template(&lang, &title, report, &shown, hb::today(&config));
            request.recap = Some(hb::recap(&title, report));
            request.since = job.get("created").and_then(Value::as_f64).or(since);
            request.chain = crate::jobs::chain_of(job);
        }
        let mut pipeline = crate::background_turn::Pipeline::new(self.config.clone(), self.hermes.clone());
        pipeline.hub = self.hub.clone();
        pipeline.outbox = Some(self.outbox.clone());
        pipeline.push = self.push.clone();
        // the recap kept for the next message when the agent cannot write (handback.rs `deliver`): the report is in
        // no conversation it reads
        pipeline.briefs = self.briefs.clone();
        let agent = agent.clone();
        tokio::spawn(async move {
            if let Some(job) = &task {
                match origin_of(threads.as_deref(), &agent, job).await {
                    Some(origin) => {
                        tracing::info!(agent = %agent.name, task = %crate::tools_knowledge::str_or_empty(job.get("id")),
                            from = %request.session, to = %origin, "a task's sub-agent told where the task was asked");
                        request.session = origin;
                    }
                    None => tracing::warn!(agent = %agent.name, session = %request.session,
                        "a task's sub-agent: no conversation of the task's to tell, told in its own"),
                }
            }
            hb::deliver(&pipeline, &request).await;
        });
    }

    async fn push_report(&self, agent: &AgentConfig, sid: &str, report: &str, task: Option<&Dict>) {
        if let Some(push) = &self.push {
            let line = report_line(report);
            // a task's sub-agent: its notification points where the task was asked (`hand_back`)
            let threads = self.hub.as_ref().and_then(|h| crate::threads::upgrade(&h.threads));
            let origin = match task {
                Some(job) => origin_of(threads.as_deref(), agent, job).await,
                None => None,
            };
            let session = origin.as_deref().unwrap_or(sid);
            tracing::info!(agent = %agent.name, session = %session, media = line.is_some(), "subtask report push");
            push.notify_subtask(&agent.name, session, line.as_deref()).await;
        }
    }
}

/// Where a task was asked: its `from_session`, else its agent's main conversation (its tip), as the task's result
/// goes (jobs.rs `ended`). None: neither known (no threads, Hermes not answering).
async fn origin_of(threads: Option<&crate::threads::Threads>, agent: &AgentConfig, job: &Dict) -> Option<String> {
    if let Some(from) = job.get("from_session").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return Some(from.to_string());
    }
    let threads = threads?;
    let main = threads.main(agent).await.ok()?;
    threads.line(agent, &main).await.ok()?.last().map(|s| s.session_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `subtask_reports` as one text, oldest first; None when the conversation does not end on one.
    fn subtask_report(messages: &[Dict]) -> Option<String> {
        let reports = subtask_reports(messages);
        (!reports.is_empty()).then(|| reports.join("\n\n"))
    }


    fn dict(value: Value) -> Dict {
        value.as_object().cloned().unwrap()
    }

    fn msgs(value: Value) -> Vec<Dict> {
        value.as_array().unwrap().iter().map(|m| m.as_object().cloned().unwrap()).collect()
    }

    #[test]
    fn cron_session_helpers() {
        assert!(is_cron_session(&dict(json!({"id": "cron_fc344ed09026_20261005_075008"}))));
        assert!(!is_cron_session(&dict(json!({"id": "api_1791112967_496e4649"}))));
        assert!(is_cron_session(&dict(json!({"id": "x", "source": "Cron"}))));
        assert_eq!(
            final_reply(&msgs(json!([{"role": "user", "content": "prompt"},
                {"role": "assistant", "content": [{"type": "text", "text": "Voilà le point."}]}]))),
            Some("Voilà le point.".into())
        );
        assert_eq!(
            final_reply(&msgs(json!([{"role": "assistant", "content": "…"}, {"role": "user", "content": "encore"}]))),
            None
        );
        assert_eq!(job_id("cron_fc344ed09026_20261005_075008").as_deref(), Some("fc344ed09026"));
        assert_eq!(job_id("api_123"), None);
    }

    #[test]
    fn a_comment_before_a_running_tool_is_not_the_final_reply() {
        let calling = json!({"role": "assistant", "content": "execute_code est bloqué en cron — je passe par terminal.",
                             "tool_calls": [{"function": {"name": "terminal", "arguments": "{}"}}]});
        let prompt = json!({"role": "user", "content": "Produis le podcast"});
        assert_eq!(final_reply(&msgs(json!([prompt, calling]))), None);
        assert_eq!(final_reply(&msgs(json!([prompt, calling, {"role": "tool", "content": "ok"}]))), None);
        assert_eq!(
            final_reply(&msgs(json!([prompt, calling, {"role": "tool", "content": "ok"},
                {"role": "assistant", "content": "MEDIA:/m/podcast.mp3\n🎙️ Point du matin"}]))),
            Some("MEDIA:/m/podcast.mp3\n🎙️ Point du matin".into())
        );
    }

    /// Alex 04/12: Hermes' « (empty) » placeholder (a reply without words) is never pushed as the agent's answer: not
    /// before its nudge, not when the turn ended on it; the answer after the nudge is (hermes_rows.rs).
    #[test]
    fn hermes_empty_placeholder_is_no_final_reply() {
        let prompt = json!({"role": "user", "content": "Les horaires de la piscine ?"});
        let calling = json!({"role": "assistant", "content": "", "tool_calls": [{"function": {"name": "web_search"}}]});
        let result = json!({"role": "tool", "content": "7 h - 21 h"});
        let empty = json!({"role": "assistant", "content": "(empty)"});
        let nudge = json!({"role": "user", "content": "You just executed tool calls but returned an empty response. \
                           Please process the tool results above and continue with the task."});
        assert_eq!(final_reply(&msgs(json!([prompt, calling, result, empty]))), None);
        assert_eq!(final_reply(&msgs(json!([prompt, calling, result, empty, nudge]))), None);
        let answer = json!({"role": "assistant", "content": "Ouverte de 7 h à 21 h."});
        assert_eq!(
            final_reply(&msgs(json!([prompt, calling, result, empty, nudge, answer]))),
            Some("Ouverte de 7 h à 21 h.".into())
        );
    }

    const REPORT: &str =
        "[ASYNC DELEGATION BATCH COMPLETE — deleg_1194136c]\n\nTask 1 (completed): mini podcast generated, \
                          saved to /home/hermes/.hermes/media/podcast_jeudi0810.mp3 (58 s).";

    #[test]
    fn only_a_conversation_active_just_now_reads_its_first_report_as_new() {
        let now = 1_000_000.0;
        assert!(just_active(&dict(json!({"last_active": now - 30.0})), now));
        assert!(!just_active(&dict(json!({"last_active": now - FRESH - 1.0})), now));
        assert!(!just_active(&dict(json!({"last_active": 0.0})), now));
        assert!(!just_active(&dict(json!({})), now));
    }

    #[test]
    fn report_helpers() {
        assert_eq!(
            subtask_report(&msgs(
                json!([{"role": "assistant", "content": "Relancé"}, {"role": "user", "content": REPORT}])
            )),
            Some(REPORT.into())
        );
        assert_eq!(
            subtask_report(&msgs(
                json!([{"role": "user", "content": REPORT}, {"role": "assistant", "content": "Voilà"}])
            )),
            None
        );
        assert_eq!(subtask_report(&msgs(json!([{"role": "user", "content": "Salut"}]))), None);
        assert_eq!(report_line(REPORT).as_deref(), Some("🎧 Podcast jeudi0810"));
        assert_eq!(
            report_line("[ASYNC DELEGATION BATCH COMPLETE — x] see /srv/media/chart-sleep.png").as_deref(),
            Some("🖼️ Chart sleep")
        );
        assert_eq!(report_line("[ASYNC DELEGATION BATCH COMPLETE — x] done, nothing saved"), None);
    }

    /// 05/12: two sub-agents finishing together: Hermes' batch header, then their reports, in one row (its kind
    /// `async_delegation_complete` in an API conversation). A report like one alone, from the first on.
    #[test]
    fn a_batch_of_sub_agent_results_is_a_subtask_report() {
        let header = "[IMPORTANT: 2 background subagent delegations completed for this session. Treat these results as \
                      one completion batch.]";
        let reports = "[ASYNC DELEGATION COMPLETE — deleg_a]\n--- RESULT ---\nNoisette\n\n\
                       [ASYNC DELEGATION COMPLETE — deleg_b]\n--- RESULT ---\nCaramel";
        let batch = format!("{header}\n\n{reports}");
        let asked = json!({"role": "user", "content": "Trouve deux prénoms"});
        assert_eq!(subtask_report(&msgs(json!([asked, {"role": "user", "content": batch}]))).as_deref(), Some(reports));
        let kept = json!({"role": "user", "content": batch, "display_kind": "async_delegation_complete"});
        assert_eq!(subtask_report(&msgs(json!([asked, kept]))).as_deref(), Some(reports));
        // its kind alone, words Hermes may write otherwise
        let plain = json!({"role": "user", "content": "Résultat : Noisette", "display_kind": "async_delegation_complete"});
        assert_eq!(subtask_report(&msgs(json!([asked, plain]))).as_deref(), Some("Résultat : Noisette"));
        // answered: no longer last
        let answer = json!({"role": "assistant", "content": "Noisette et Caramel."});
        assert_eq!(subtask_report(&msgs(json!([asked, kept, answer]))), None);
    }

    /// Review of 05/12: through the API Hermes records each sub-agent's result as a row of its own. Two finishing
    /// together are two rows at the end: both read, oldest first (its hidden rows passed over); a message of the
    /// person's (its time note first) is never one, and ends the run of reports before it.
    #[test]
    fn every_report_at_the_end_is_read_oldest_first() {
        let kept = |text: &str| json!({"role": "user", "content": text, "display_kind": "async_delegation_complete"});
        let a = "[ASYNC DELEGATION COMPLETE — deleg_a]\n--- RESULT ---\nNoisette";
        let b = "[ASYNC DELEGATION COMPLETE — deleg_b]\n--- RESULT ---\nCaramel";
        let asked = json!({"role": "user", "content": "<!--bip:now x-->\nTrouve deux prénoms"});
        let hidden = json!({"role": "user", "content": "", "display_kind": "hidden"});
        let both = msgs(json!([asked, kept(a), hidden, kept(b)]));
        assert_eq!(subtask_reports(&both), [a, b]);
        assert_eq!(subtask_report(&both).as_deref(), Some(format!("{a}\n\n{b}").as_str()));
        // told already, then the next one: only what comes after the agent's words
        let answered = json!({"role": "assistant", "content": "Noisette."});
        assert_eq!(subtask_reports(&msgs(json!([asked, kept(a), answered, kept(b)]))), [b]);
        // the person typed one (its time note first): theirs, and no report after it either
        let typed = json!({"role": "user", "content": format!("<!--bip:now x-->\n{a}")});
        assert!(subtask_reports(&msgs(json!([asked, typed]))).is_empty());
        assert_eq!(subtask_reports(&msgs(json!([kept(a), typed, kept(b)]))), [b]);
    }

    #[test]
    fn teammates() {
        let theirs = msgs(json!([{"role": "user", "content": "Message from 🤖 Vie (@vie): Comment était la nuit ?"},
                                 {"role": "assistant", "content": "Nuit correcte."}]));
        assert!(answers_another_agent(&theirs));
        let ours = msgs(json!([
            {"role": "user", "content": "Demande à Wellness"},
            {"role": "assistant", "content": "Je demande.", "tool_calls": [{"function": {"name": "message_agent", "arguments": "{\"target\": \"wellness\"}"}}]},
            {"role": "user", "content": "Message from 🤖 Wellness (@wellness): Nuit correcte."},
            {"role": "assistant", "content": "Wellness dit : nuit correcte."}
        ]));
        assert!(!answers_another_agent(&ours));
        assert!(!answers_another_agent(&msgs(json!([{"role": "user", "content": "Salut"}]))));
        assert!(is_bot_chat(&dict(json!({"title": " Bot Chat "}))));
        assert!(!is_bot_chat(&dict(json!({"title": "Chat"}))));
    }
}
