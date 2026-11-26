//! « Télécharger mes données » (Alex, 26/11): the person gets everything of theirs from the app, without SSH (the
//! offer's places have none since 26/11), as the GDPR's right of access and portability asks. The app asks this place
//! for an archive and hands it to the person, a file to keep or share. The same on a place of the offer and on one's
//! own computer.
//!
//!     POST   /v1/export {lang?}             the plan: {id, parts: [{part, file, bytes}], bytes, files, expires_at};
//!                                           409 `export_busy` while a part of another one is being sent
//!     GET    /v1/export                     the plan under way (404: none), to go on after the app was closed
//!     GET    /v1/export/{id}/parts/{n}      part n (from 1) as a zip, written as it is sent (`x-bip-export-bytes`:
//!                                           about how big); asked again after a cut, that part comes again whole
//!     DELETE /v1/export/{id}                called off: the part being sent stops, the plan goes
//!
//! What the archive holds (render.rs, plan.rs): each agent's conversations (Markdown and JSON, their photos and files),
//! its personality and memory (SOUL.md, MEMORY.md, USER.md, its pages), its files and pages, its routines and watchers,
//! its settings; the Carnet; the place's settings; a « LISEZ-MOI » at its head in the person's language, and a
//! `manifest.json` listing everything. Never a secret: no key of this bridge or of a device, no token, no mailbox
//! password, no backup key, nothing of the vault, no browser session; the folders walked are named one by one (plan.rs)
//! and read through folder descriptors, never through a link an agent or a sandbox put there.
//!
//! The limits: one plan per place, one part sent at a time (the place's disk and network are shared with the agents);
//! parts of about 1 GB, so a cut costs one part, never the whole; files over 4 GB left out (a plain zip every phone
//! opens), 100 000 files at most; a plan kept 2 hours after its last use. Nothing is written on the place: each part is
//! made as it is sent. The web console never asks for one (auth.rs `app_only`: the app, behind the phone's lock).
//! Each plan, part and call-off is logged (who: the device's key, or the bridge key).
//!
//! No Python counterpart.

pub mod plan;
pub mod render;
pub mod words;
pub mod zip_out;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use axum::body::Body;
use axum::extract::{Path as UrlPath, State};
use axum::http::HeaderValue;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Router;
use chrono::TimeZone;
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::app::AppState;
use crate::auth::Caller;
use crate::config::{AgentConfig, Config};
use crate::web::{self, ApiResult, FieldError, HttpError, OptionalJson, Validate};
use plan::{Limits, Names, Plan, TOP};
use render::{Attached, Header};
use words::Words;

/// A plan is dropped this long after it was last used.
pub const KEEP_SECONDS: f64 = 2.0 * 3600.0;
/// A photo of a message is taken up to this size.
const PHOTO_MAX: u64 = 64 * 1024 * 1024;

// -- the place's export ---------------------------------------------------------------------------------------------

/// A plan made for the person, and the part being sent.
struct Session {
    id: String,
    plan: Arc<Plan>,
    lang: &'static str,
    made: f64,
    used: f64,
    sending: Option<(usize, Arc<AtomicBool>)>,
}

/// The places' exports, by data folder (one bridge serves one place; the tests run several in one process).
static SESSIONS: LazyLock<Mutex<HashMap<String, Session>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn sessions() -> std::sync::MutexGuard<'static, HashMap<String, Session>> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner())
}

fn who(caller: &Caller) -> String {
    caller.device.clone().unwrap_or_else(|| "bridge key".into())
}

/// A part's file name: `BipAgents-2026-11-26.zip`, or `…-partie-2-sur-3.zip`.
pub fn file_name(w: &Words, made: f64, zone: Tz, part: usize, parts: usize) -> String {
    let date = render::day(made, zone);
    if parts <= 1 {
        format!("BipAgents-{date}.zip")
    } else {
        format!("BipAgents-{date}-{}-{}-{}-{parts}.zip", w.part, part + 1, w.of)
    }
}

fn view(session: &Session, zone: Tz) -> Value {
    let w = words::words(session.lang);
    let plan = &session.plan;
    let parts: Vec<Value> = plan
        .parts
        .iter()
        .enumerate()
        .map(|(i, p)| json!({"part": i + 1, "file": file_name(w, session.made, zone, i, plan.parts.len()), "bytes": p.bytes}))
        .collect();
    let expires =
        chrono::DateTime::<chrono::Utc>::from_timestamp((session.used + KEEP_SECONDS) as i64, 0).unwrap_or_default();
    json!({"id": session.id, "parts": parts, "bytes": plan.bytes(), "files": plan.files.len(),
           "expires_at": crate::store::iso(expires), "sending": session.sending.as_ref().map(|s| s.0 + 1)})
}

/// The session's plan is too old to keep (and nothing is being sent).
fn stale(session: &Session, now: f64) -> bool {
    session.sending.is_none() && now - session.used > KEEP_SECONDS
}

#[derive(Debug, Default, Deserialize)]
pub struct StartBody {
    #[serde(default)]
    pub lang: Option<String>,
}

impl Validate for StartBody {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        crate::web::check_max_len(errors, "lang", self.lang.as_deref(), 16);
    }
}

/// The person's language for the archive: the app's, else the Carnet's (the agents'), else English.
fn language(config: &Config, asked: Option<&str>) -> &'static str {
    asked.and_then(words::known).or_else(|| words::known(&crate::notebook::language(config))).unwrap_or("en")
}

async fn start(
    State(state): State<AppState>,
    caller: Caller,
    OptionalJson(body): OptionalJson<StartBody>,
) -> ApiResult<Response> {
    let config = state.config();
    let key = config.data_dir();
    let now = crate::py::time_time();
    if sessions().get(&key).is_some_and(|s| s.sending.is_some()) {
        return Err(HttpError::with_code(409, "an archive is already being downloaded from this place", "export_busy"));
    }
    let lang = language(&config, body.as_ref().and_then(|b| b.lang.as_deref()));
    let home = crate::place_backup::home();
    let made = make_plan(config.clone(), lang, home, Limits::default()).await?;
    let zone = crate::dates::load(&config).zone();
    let session =
        Session { id: crate::threads::new_id("x_"), plan: Arc::new(made), lang, made: now, used: now, sending: None };
    let answer = view(&session, zone);
    tracing::info!(target: "bipbridge::export", id = %session.id, by = %who(&caller), parts = session.plan.parts.len(),
                   files = session.plan.files.len(), bytes = session.plan.bytes(), links_left_out = session.plan.left_out.links,
                   "data export planned");
    let mut all = sessions();
    if all.get(&key).is_some_and(|s| s.sending.is_some()) {
        return Err(HttpError::with_code(409, "an archive is already being downloaded from this place", "export_busy"));
    }
    all.insert(key, session);
    drop(all);
    let mut response = web::ok(answer);
    response.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
    Ok(response)
}

/// The plan, made off the async threads (a walk of the place's folders).
pub async fn make_plan(config: Arc<Config>, lang: &'static str, home: PathBuf, limits: Limits) -> ApiResult<Plan> {
    let w = words::words(lang);
    Ok(tokio::task::spawn_blocking(move || plan::make(&config, w, &home, limits)).await.map_err(anyhow::Error::from)?)
}

async fn current(State(state): State<AppState>) -> ApiResult<Response> {
    let config = state.config();
    let zone = crate::dates::load(&config).zone();
    let now = crate::py::time_time();
    let mut all = sessions();
    let key = config.data_dir();
    if all.get(&key).is_some_and(|s| stale(s, now)) {
        all.remove(&key);
    }
    let session = all.get(&key).ok_or_else(HttpError::not_found)?;
    Ok(web::ok(view(session, zone)))
}

async fn cancel(State(state): State<AppState>, caller: Caller, UrlPath(id): UrlPath<String>) -> ApiResult<Response> {
    let key = state.config().data_dir();
    let mut all = sessions();
    match all.get(&key) {
        Some(session) if session.id == id => {
            if let Some((_, stop)) = &session.sending {
                stop.store(true, Ordering::Relaxed);
            }
            all.remove(&key);
            drop(all);
            tracing::info!(target: "bipbridge::export", id = %id, by = %who(&caller), "data export called off");
            Ok(web::no_content())
        }
        _ => Err(HttpError::not_found()),
    }
}

/// The part being sent is over (sent, cut or called off): the place may send another.
struct Sent {
    key: String,
    id: String,
    part: usize,
    by: String,
    started: std::time::Instant,
}

impl Sent {
    fn done(self, bytes: u64, outcome: &str) {
        let mut all = sessions();
        if let Some(session) = all.get_mut(&self.key).filter(|s| s.id == self.id) {
            session.sending = None;
            session.used = crate::py::time_time();
        }
        drop(all);
        tracing::info!(target: "bipbridge::export", id = %self.id, by = %self.by, part = self.part + 1, bytes,
                       seconds = self.started.elapsed().as_secs(), outcome, "data export part sent");
    }
}

async fn part(
    State(state): State<AppState>,
    caller: Caller,
    UrlPath((id, n)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    let config = state.config();
    let key = config.data_dir();
    let now = crate::py::time_time();
    let zone = crate::dates::load(&config).zone();
    let (plan, lang, made, stop, index) = {
        let mut all = sessions();
        if all.get(&key).is_some_and(|s| stale(s, now)) {
            all.remove(&key);
        }
        let session = all.get_mut(&key).filter(|s| s.id == id).ok_or_else(HttpError::not_found)?;
        let index = n
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=session.plan.parts.len()).contains(n))
            .ok_or_else(HttpError::not_found)?
            - 1;
        if session.sending.is_some() {
            return Err(HttpError::with_code(
                409,
                "an archive is already being downloaded from this place",
                "export_busy",
            ));
        }
        let stop = Arc::new(AtomicBool::new(false));
        session.sending = Some((index, stop.clone()));
        session.used = now;
        (session.plan.clone(), session.lang, session.made, stop, index)
    };
    let w = words::words(lang);
    let sent = Sent { key, id: id.clone(), part: index, by: who(&caller), started: std::time::Instant::now() };
    tracing::info!(target: "bipbridge::export", id = %id, by = %sent.by, part = index + 1, "data export part asked");
    let name = file_name(w, made, zone, index, plan.parts.len());
    let bytes = plan.parts[index].bytes;
    let body =
        stream(state, plan.clone(), index, lang, made, stop, move |sent_bytes, outcome| sent.done(sent_bytes, outcome));
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert("content-type", HeaderValue::from_static("application/zip"));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert("content-disposition", v);
    }
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    if let Ok(v) = HeaderValue::from_str(&bytes.to_string()) {
        headers.insert("x-bip-export-bytes", v);
    }
    if let Ok(v) = HeaderValue::from_str(&format!("{}/{}", index + 1, plan.parts.len())) {
        headers.insert("x-bip-export-part", v);
    }
    Ok(response)
}

/// Mounted under /v1 with the bridge key (the app only: auth.rs `app_only`).
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/export", post(start).get(current))
        .route("/export/{id}", delete(cancel))
        .route("/export/{id}/parts/{n}", get(part))
}

// -- one part, written as it is sent ----------------------------------------------------------------------------------

/// What the first part's async side hands the zip writer.
enum Entry {
    Bytes { name: String, data: Vec<u8>, mtime: i64 },
    Done(Report),
}

/// What the conversations gave, for the manifest.
#[derive(Debug, Default, Clone)]
struct Report {
    /// agent → (conversations, attachments)
    agents: HashMap<String, (usize, usize)>,
    /// The agents whose conversations couldn't be read (their Hermes didn't answer).
    unreadable: Vec<String>,
}

/// Part `index` of `plan` as a zip body: the first one with the README, the settings, the conversations and the
/// manifest, every part with its share of the files. `done(bytes sent, outcome)` once it is over.
pub fn stream(
    state: AppState,
    plan: Arc<Plan>,
    index: usize,
    lang: &'static str,
    made: f64,
    stop: Arc<AtomicBool>,
    done: impl FnOnce(u64, &str) + Send + 'static,
) -> Body {
    let (out_tx, out_rx) = mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(4);
    let (entries_tx, mut entries_rx) = mpsc::channel::<Entry>(2);
    let config = state.config();
    let zone = crate::dates::load(&config).zone();
    if index == 0 {
        let (plan, stop) = (plan.clone(), stop.clone());
        tokio::spawn(async move { produce(state, plan, lang, made, zone, entries_tx, stop).await });
    } else {
        drop(entries_tx);
    }
    // a thread of its own (never one of the runtime's blocking pool: its lower priority can't be raised again)
    let finished = Arc::new(AtomicBool::new(false));
    let whole = finished.clone();
    let spawned = std::thread::Builder::new().name("bip-export".into()).spawn(move || {
        lower_priority();
        let out = zip_out::Out::new(out_tx, stop.clone());
        let (sent, quiet) = (out.sent.clone(), out.quiet());
        let mut zip = zip_out::new(out);
        let failed = match write_part(&mut zip, &plan, index, lang, made, zone, &mut entries_rx) {
            Ok(()) => match zip_out::finish(zip) {
                Ok(out) => {
                    whole.store(true, Ordering::Relaxed); // before its way out closes: the body ends whole
                    drop(out);
                    None
                }
                Err(err) => Some(err),
            },
            Err(err) => {
                quiet.store(true, Ordering::Relaxed); // its end written into nothing
                drop(zip);
                Some(err)
            }
        };
        let sent = sent.load(Ordering::Relaxed);
        match failed {
            None => done(sent, "sent"),
            Some(err) => {
                let why = if stop.load(Ordering::Relaxed) { "called off" } else { "cut" };
                tracing::info!(target: "bipbridge::export", part = index + 1, error = %err, "data export part not finished");
                done(sent, why);
            }
        }
    });
    if let Err(err) = spawned {
        tracing::warn!(target: "bipbridge::export", error = %err, "data export part not started");
    }
    // a part not finished ends the body with an error: the phone sees a cut download, never a short zip that looks whole
    let mut out_rx = out_rx;
    Body::from_stream(async_stream::stream! {
        while let Some(chunk) = out_rx.recv().await {
            yield chunk;
        }
        if !finished.load(Ordering::Relaxed) {
            yield Err(std::io::Error::other("the archive was not finished"));
        }
    })
}

/// The part's own thread at a lower priority than the agents (Linux: this thread's nice value; the thread ends with
/// the part).
fn lower_priority() {
    #[cfg(target_os = "linux")]
    // SAFETY: plain system calls on this thread's own id.
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 10);
    }
}

fn write_part(
    zip: &mut zip_out::Zip,
    plan: &Plan,
    index: usize,
    lang: &'static str,
    made: f64,
    zone: Tz,
    entries: &mut mpsc::Receiver<Entry>,
) -> std::io::Result<()> {
    let w = words::words(lang);
    let at = made as i64;
    let mut report = Report::default();
    while let Some(entry) = entries.blocking_recv() {
        match entry {
            Entry::Bytes { name, data, mtime } => zip_out::put(zip, &format!("{TOP}/{name}"), &data, mtime, zone)?,
            Entry::Done(r) => {
                report = r;
                break;
            }
        }
    }
    let mut roots: HashMap<usize, Option<crate::beneath::Dir>> = HashMap::new();
    let mut unreadable: Vec<String> = Vec::new();
    let part = &plan.parts[index];
    for i in part.files.clone() {
        let f = &plan.files[i];
        let root = roots.entry(f.root).or_insert_with(|| plan.open_root(f.root).ok());
        let file = match root.as_ref().map(|d| d.open_file(&f.relative)) {
            Some(Ok(file)) => file,
            _ => {
                unreadable.push(f.name.clone());
                continue;
            }
        };
        if let zip_out::Copied::Cut =
            zip_out::copy(zip, &format!("{TOP}/{}", f.name), file, f.mtime, zone, plan_limit(f.size))?
        {
            unreadable.push(f.name.clone());
        }
    }
    if index == 0 {
        let manifest = manifest(plan, w, made, zone, &report, &unreadable);
        zip_out::put(zip, &format!("{TOP}/manifest.json"), &pretty(&manifest), at, zone)?;
    } else {
        let mut text =
            w.part_readme.replace("{k}", &(index + 1).to_string()).replace("{n}", &plan.parts.len().to_string());
        if !unreadable.is_empty() {
            text.push('\n');
            text.push_str(&w.unreadable_line.replace("{list}", &unreadable.join(", ")));
            text.push('\n');
        }
        let (stem, ext) = plan::split_ext(w.readme);
        zip_out::put(zip, &format!("{TOP}/{stem} ({}){ext}", index + 1), text.as_bytes(), at, zone)?;
    }
    Ok(())
}

/// A file is read up to its planned size and a little more (a file growing while it is sent stops there).
fn plan_limit(size: u64) -> u64 {
    size.saturating_add(64 * 1024 * 1024).min(plan::Limits::default().max_file)
}

fn pretty(value: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(value).unwrap_or_default()
}

fn manifest(plan: &Plan, w: &Words, made: f64, zone: Tz, report: &Report, unreadable: &[String]) -> Value {
    let parts: Vec<Value> = plan
        .parts
        .iter()
        .enumerate()
        .map(|(i, p)| json!({"part": i + 1, "file": file_name(w, made, zone, i, plan.parts.len()), "files": p.files.len()}))
        .collect();
    let agents: Vec<Value> = plan
        .agents
        .iter()
        .map(|a| {
            let (conversations, attachments) = report.agents.get(&a.agent).copied().unwrap_or((0, 0));
            json!({"id": a.agent, "name": a.name, "folder": a.folder, "conversations": conversations,
                   "attachments": attachments})
        })
        .collect();
    let files: Vec<Value> = plan
        .parts
        .iter()
        .enumerate()
        .flat_map(|(k, p)| p.files.clone().map(move |i| (k, i)))
        .map(|(k, i)| json!({"path": plan.files[i].name, "bytes": plan.files[i].size, "part": k + 1}))
        .collect();
    let left = &plan.left_out;
    json!({
        "made_at": iso_of(made),
        "language": w.lang,
        "parts": parts,
        "agents": agents,
        "files": files,
        "left_out": {
            "links_never_followed": left.links,
            "links_at": left.link_names,
            "over_4_gb": left.too_big,
            "beyond_100000_files": left.over_limit,
            "outside_your_space": left.outside,
            "secret_looking_files": left.secret_looking,
            "unreadable": unreadable,
            "conversations_unreadable": report.unreadable,
        },
        "never_included": ["vault: passwords, cards, addresses", "mailbox passwords", "connections to services",
                           "browser sessions", "keys and tokens of this server and of your devices", "backup key",
                           "details of the agents' tool calls"],
    })
}

fn iso_of(seconds: f64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_micros((seconds * 1e6) as i64)
        .map(crate::store::iso)
        .unwrap_or_default()
}

/// The README at the archive's head.
pub fn readme(plan: &Plan, w: &Words, made: f64, zone: Tz) -> String {
    let at = zone.from_utc_datetime(
        &chrono::DateTime::<chrono::Utc>::from_timestamp(made as i64, 0).unwrap_or_default().naive_utc(),
    );
    let health = crate::notebook::words(w.lang).private;
    let mut text = w
        .readme_text
        .replace("{date}", &at.format(w.date_format).to_string())
        .replace("{time}", &at.format("%H:%M").to_string())
        .replace("{health}", health);
    if plan.parts.len() > 1 {
        text.push('\n');
        text.push_str(&w.parts_line.replace("{n}", &plan.parts.len().to_string()));
        text.push('\n');
    }
    let left = &plan.left_out;
    let mut list = Vec::new();
    for (n, template) in [
        (left.links, w.left_links),
        (left.too_big.len() as u64, w.left_big),
        (left.over_limit, w.left_many),
        (left.outside.len() as u64, w.left_outside),
    ] {
        if n > 0 {
            list.push(words::counted(template, n));
        }
    }
    if !list.is_empty() {
        text.push('\n');
        text.push_str(&w.left_out.replace("{list}", &list.join(", ")));
        text.push('\n');
    }
    text
}

// -- the first part's own entries (async: the conversations, the agents' settings) -------------------------------------

async fn produce(
    state: AppState,
    plan: Arc<Plan>,
    lang: &'static str,
    made: f64,
    zone: Tz,
    tx: mpsc::Sender<Entry>,
    stop: Arc<AtomicBool>,
) {
    let w = words::words(lang);
    let config = state.config();
    let at = made as i64;
    let mut report = Report::default();
    let send = |name: String, data: Vec<u8>, mtime: i64| {
        let tx = tx.clone();
        async move { tx.send(Entry::Bytes { name, data, mtime }).await.is_ok() }
    };
    if !send(w.readme.to_string(), readme(&plan, w, made, zone).into_bytes(), at).await {
        return;
    }
    if !send(w.settings.to_string(), pretty(&place_settings(&config, &plan, lang)), at).await {
        return;
    }
    for folder in &plan.agents {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(agent) = config.agent(Some(&folder.agent)).cloned() else { continue };
        let mut settings = agent_settings(&state, &config, &agent).await;
        render::scrub(&mut settings);
        if !send(format!("{}/{}", folder.folder, w.settings), pretty(&settings), at).await {
            return;
        }
        let mut routines = agent_routines(&state, &config, &agent).await;
        render::scrub(&mut routines);
        if !send(format!("{}/{}", folder.folder, w.routines), pretty(&routines), at).await {
            return;
        }
        match conversations(&state, &plan, folder, &agent, w, zone, &tx, &stop).await {
            Some(Ok(counts)) => {
                report.agents.insert(agent.name.clone(), counts);
            }
            Some(Err(())) => report.unreadable.push(folder.name.clone()),
            None => return, // the zip writer stopped
        }
    }
    let _ = tx.send(Entry::Done(report)).await;
}

fn place_settings(config: &Config, plan: &Plan, lang: &str) -> Value {
    let person = crate::dates::load(config);
    let mut v = json!({
        "language": lang,
        "time": crate::dates::view(config, &person, lang),
        "files_kept_days": crate::files_kept::kept_days(config),
        "approvals": crate::approval_level::person_level(config),
        "agents": plan.agents.iter().map(|a| json!({"id": a.agent, "name": a.name, "folder": a.folder})).collect::<Vec<_>>(),
    });
    render::scrub(&mut v);
    v
}

/// An agent's settings as the app shows them (its services by name only: their addresses may carry a key).
async fn agent_settings(state: &AppState, config: &Config, agent: &AgentConfig) -> Value {
    let read = match crate::agents_admin::editable(config, &agent.name) {
        Ok(managed) => crate::agents_admin::read_settings(config, &managed, &state.http).await.ok(),
        Err(_) => None,
    };
    let read = read.map(|mut v| {
        if let Some(services) = v.get_mut("services").and_then(Value::as_array_mut) {
            for s in services.iter_mut() {
                *s = json!({"name": s.get("name"), "enabled": s.get("enabled"), "catalog": s.get("catalog")});
            }
        }
        v
    });
    json!({
        "id": agent.name, "name": plan::shown_name(agent), "category": agent.category, "color": agent.color,
        "outfit": agent.outfit, "voice": agent.voice, "group": crate::agent_groups::group_of(config, &agent.name),
        "approvals": crate::approval_level::level_for(config, &agent.name),
        "answer_style": crate::answer_style::view(agent),
        "settings": read,
    })
}

/// What it does on its own: its routines (with what each asks), its watchers, the rest of « Ce que tes agents font
/// tout seuls ».
async fn agent_routines(state: &AppState, config: &Config, agent: &AgentConfig) -> Value {
    let routines: Vec<Value> =
        crate::routines::list(config, Some(&agent.name)).iter().map(|r| crate::routines::view_of(config, r)).collect();
    let (mut watchers, mut other) = (Vec::new(), Vec::new());
    for item in crate::autonomous::listing(state, Some(&agent.name)).await {
        match item.get("kind").and_then(Value::as_str) {
            Some("routine") => {}
            Some("watcher") => watchers.push(item),
            _ => other.push(item),
        }
    }
    json!({"routines": routines, "watchers": watchers, "other": other})
}

/// Where the archive has the file a message names by its path (the agent's or the server's), relative to the
/// conversation's folder: among the files it takes, by the file's real path.
fn linked_file(config: &Config, plan: &Plan, agent: &AgentConfig, path: &str, from: &str) -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(host) = crate::agent_tools::served_media(config, path) {
        candidates.push(PathBuf::from(host));
    }
    if let Some(copy) = crate::sent_files::copy_path(config, &agent.name, path) {
        candidates.push(copy);
    }
    if let Some(host) = agent.upload_dir_host.as_deref().filter(|h| !h.is_empty()) {
        let container = agent.upload_dir_container.as_deref().filter(|c| !c.is_empty());
        for prefix in container.into_iter().chain([crate::files::SANDBOX_UPLOADS]) {
            if let Some(rest) = path.strip_prefix(prefix).filter(|r| r.starts_with('/')) {
                candidates.push(Path::new(host).join(rest.trim_start_matches('/')));
            }
        }
    }
    candidates.push(PathBuf::from(path));
    candidates.into_iter().find_map(|c| {
        let real = std::fs::canonicalize(&c).unwrap_or(c);
        plan.name_of_host(&real).map(|name| render::relative(from, name))
    })
}

/// The n-th photo of a message: its image part, or the file Hermes saved it in inside the agent's profile (read
/// from the home through descriptors, never through a link).
async fn photo(
    state: &AppState,
    plan: &Plan,
    agent: &AgentConfig,
    profile: Option<&Path>,
    item: &crate::threads::timeline::Item,
    n: usize,
) -> Option<(String, Vec<u8>)> {
    use base64::Engine;
    let content = crate::threads::threads_of(state)
        .source(agent)
        .content_with_images(&item.segment, item.row)
        .await
        .ok()
        .flatten()?;
    let images: Vec<String> = match &content {
        Value::Array(parts) => parts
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
    if let Some(data) = images.get(n) {
        let (head, b64) = data.strip_prefix("data:").and_then(|d| d.split_once(','))?;
        let mime = head.split(';').next().unwrap_or("image/jpeg").to_string();
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
        return (bytes.len() as u64 <= PHOTO_MAX).then_some((mime, bytes));
    }
    let text = match &content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    };
    let saved = crate::threads::timeline::IMAGE_AT.captures_iter(&text).nth(n)?.get(1)?.as_str().trim().to_string();
    let profile = profile?;
    let below_profile = plan::below(profile, &plan.home, &plan.home)?;
    let inside = Path::new(&saved).strip_prefix(profile).ok()?.to_path_buf();
    let mime = match inside.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        _ => return None,
    };
    let home = plan.home.clone();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let file = crate::beneath::Dir::open(&home).ok()?.open_file(&below_profile.join(inside)).ok()?;
        let mut bytes = Vec::new();
        file.take(PHOTO_MAX + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= PHOTO_MAX).then(|| (mime.to_string(), bytes))
    })
    .await
    .ok()
    .flatten()
}

/// The agent's conversations, each as Markdown and JSON with its photos: Some(Ok(counts)), Some(Err) when they
/// couldn't be read, None when the zip writer stopped.
#[allow(clippy::too_many_arguments)]
async fn conversations(
    state: &AppState,
    plan: &Plan,
    folder: &plan::AgentFolder,
    agent: &AgentConfig,
    w: &'static Words,
    zone: Tz,
    tx: &mpsc::Sender<Entry>,
    stop: &AtomicBool,
) -> Option<Result<(usize, usize), ()>> {
    let config = state.config();
    let listed = match crate::threads::listed(state, agent, true).await {
        Ok(listed) => listed,
        Err(exc) => {
            tracing::warn!(target: "bipbridge::export", agent = %agent.name, error = ?exc.detail, "conversations not read");
            return Some(Err(()));
        }
    };
    let threads = crate::threads::threads_of(state);
    let mut names = Names::default();
    let (mut count, mut attached_count) = (0usize, 0usize);
    for listed_thread in listed {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let Some(id) = listed_thread.get("id").and_then(Value::as_str) else { continue };
        let Ok(Some(thread)) = threads.get(id).await else { continue };
        let items = match crate::threads::items_of(state, agent, &thread).await {
            Ok(items) => items,
            Err(exc) => {
                tracing::warn!(target: "bipbridge::export", agent = %agent.name, thread = %id, error = ?exc.detail, "conversation not read");
                continue;
            }
        };
        if !items.iter().any(render::kept) {
            continue;
        }
        let hidden = thread.hidden || !matches!(thread.kind.as_str(), "main" | "side" | "family");
        let title = thread
            .title
            .clone()
            .or_else(|| listed_thread.get("title").and_then(Value::as_str).map(str::to_string))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| if thread.kind == "main" { w.main.to_string() } else { w.untitled.to_string() });
        let conv_folder = if hidden {
            format!("{}/{}/{}", folder.folder, w.conversations, w.other)
        } else {
            format!("{}/{}", folder.folder, w.conversations)
        };
        let first_at = items.iter().find(|i| render::kept(i)).map(|i| i.at);
        let base =
            names.unique(&format!("{conv_folder}/{}", render::base_name(&title, first_at, &thread.created_at, zone)));
        let base_file = base.rsplit('/').next().unwrap_or(&base).to_string();
        let files_folder = format!("{conv_folder}/{}/{base_file}", w.attachments);
        // each attachment: its photo written beside the conversation, or a link to the file the archive takes
        let mut found: HashMap<(usize, usize), Attached> = HashMap::new();
        let mut file_names = Names::default();
        for (n, item) in items.iter().enumerate().filter(|(_, i)| render::kept(i)) {
            for (k, att) in render::attachments(item).iter().enumerate() {
                let name = att.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                let mime = att.get("mime").and_then(Value::as_str).map(str::to_string);
                let size = att.get("size").and_then(Value::as_u64);
                let kind = att.get("kind").and_then(Value::as_str).unwrap_or("");
                let path = att.get("path").and_then(Value::as_str);
                let entry = match (kind, path) {
                    ("image", None) => match photo(state, plan, agent, folder.profile.as_deref(), item, k).await {
                        Some((mime, bytes)) => {
                            let when = render::day(item.at, zone);
                            let clock = zone
                                .from_utc_datetime(
                                    &chrono::DateTime::<chrono::Utc>::from_timestamp(item.at as i64, 0)
                                        .unwrap_or_default()
                                        .naive_utc(),
                                )
                                .format("%H-%M");
                            let file = file_names.unique(&format!(
                                "{files_folder}/{when} {clock} {}.{}",
                                w.photo,
                                render::extension_of(&mime)
                            ));
                            let shown = file.rsplit('/').next().unwrap_or(&file).to_string();
                            let link = render::relative(&conv_folder, &file);
                            let len = bytes.len() as u64;
                            if tx.send(Entry::Bytes { name: file, data: bytes, mtime: item.at as i64 }).await.is_err() {
                                return None;
                            }
                            attached_count += 1;
                            Attached { name: shown, mime: Some(mime), size: Some(len), link: Some(link) }
                        }
                        None => Attached { name: name.unwrap_or_else(|| w.photo.to_string()), mime, size, link: None },
                    },
                    (_, Some(path)) => {
                        let link = linked_file(&config, plan, agent, path, &conv_folder);
                        attached_count += usize::from(link.is_some());
                        let shown = name.unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_string());
                        Attached { name: shown, mime, size, link }
                    }
                    _ => continue,
                };
                found.insert((n, k), entry);
            }
        }
        let header = Header {
            title: &title,
            agent: &folder.name,
            kind: &thread.kind,
            hidden,
            id: &thread.id,
            created_at: &thread.created_at,
        };
        let attached = |n: usize, k: usize| found.get(&(n, k)).cloned();
        let md = render::markdown(&header, &items, &attached, zone, w);
        let js = render::json_of(&header, &items, &attached, w);
        let mtime = items.last().map(|i| i.at as i64).unwrap_or(0);
        if tx.send(Entry::Bytes { name: format!("{base}.md"), data: md.into_bytes(), mtime }).await.is_err() {
            return None;
        }
        if tx.send(Entry::Bytes { name: format!("{base}.json"), data: pretty(&js), mtime }).await.is_err() {
            return None;
        }
        count += 1;
    }
    Some(Ok((count, attached_count)))
}
