//! « Télécharger mes données » (Alex, 26/11): the person gets everything of theirs from the app, without SSH (the
//! offer's places have none since 26/11), as the GDPR's right of access and portability asks. The app asks this place
//! for an archive and hands it to the person, a file to keep or share. The same on a place of the offer and on one's
//! own computer.
//!
//!     POST   /v1/export {lang?}             the plan: {id, parts: [{part, file, bytes}], bytes, files, expires_at};
//!                                           409 `export_busy` while another device is sent a part, 409
//!                                           `export_preparing` while a plan is being made (one at a time)
//!     GET    /v1/export                     the plan under way (404: none; 202 {preparing: true} while one is being
//!                                           made: the app asks again after its own POST timed out)
//!     GET    /v1/export/{id}/parts/{n}      part n (from 1) as a zip, written as it is sent (`x-bip-export-bytes`:
//!                                           about how big); asked again after a cut, that part comes again whole
//!     DELETE /v1/export/{id}                called off: the part being sent stops, the plan goes
//!
//! The same device (the same key) asking again while its part is still « sent » (its network gone without a word,
//! Wi-Fi to 4G, the phone locked) stops that part and gets the new one; another device gets 409 `export_busy`. A device
//! taken off (device_keys.rs) or every device at a reopen (cloud_setup.rs): the part it is sent stops at once, its
//! plan goes.
//!
//! What the archive holds (render.rs, plan.rs): each agent's conversations (Markdown and JSON, their photos and files),
//! its personality and memory (SOUL.md, MEMORY.md, USER.md, its pages), its files and pages, its routines and watchers,
//! its settings; the Carnet; the place's settings; a « LISEZ-MOI » at its head in the person's language, and a
//! `manifest.json` listing everything. Never a secret: no key of this bridge or of a device, no token, no mailbox
//! password, no backup key, nothing of the vault, no browser session; the folders walked are named one by one (plan.rs)
//! and read through folder descriptors, never through a link an agent or a sandbox put there.
//!
//! The limits: one plan per place, made one at a time, one part sent at a time (the place's disk and network are shared
//! with the agents); parts of about 1 GB, so a cut costs one part, never the whole: the first one holds the
//! conversations' text, their photos go in the parts like any file (plan.rs `add_photos`); files over 4 GB left out
//! and 60 000 entries a part at most, so a part is a plain zip every phone opens (no ZIP64: only a first part whose
//! conversations' text alone passed 4 GB would be one); 100 000 files at most, 500 000 names looked at when planning;
//! a plan kept 2 hours after its last use. Nothing is written on the place: each part is made as it is sent. Only the app asks for one (the bridge key or a device's key, auth.rs; the app asks for the phone's lock first).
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
    /// Who asked for the plan (`who`).
    by: String,
    sending: Option<Sending>,
}

/// The part being sent: which, to whom, and its stop.
struct Sending {
    part: usize,
    by: String,
    stop: Arc<AtomicBool>,
}

/// The places' exports, by data folder (one bridge serves one place; the tests run several in one process).
static SESSIONS: LazyLock<Mutex<HashMap<String, Session>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// The places whose plan is being made (one at a time: a second walk would only double the first's).
static PREPARING: LazyLock<Mutex<std::collections::HashSet<String>>> = LazyLock::new(Mutex::default);

fn sessions() -> std::sync::MutexGuard<'static, HashMap<String, Session>> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner())
}

fn preparing() -> std::sync::MutexGuard<'static, std::collections::HashSet<String>> {
    PREPARING.lock().unwrap_or_else(|e| e.into_inner())
}

/// A plan being made for a place, until dropped.
struct Preparing(String);

impl Preparing {
    fn take(key: &str) -> Option<Preparing> {
        preparing().insert(key.to_string()).then(|| Preparing(key.to_string()))
    }
}

impl Drop for Preparing {
    fn drop(&mut self) {
        preparing().remove(&self.0);
    }
}

fn who(caller: &Caller) -> String {
    caller.device.clone().unwrap_or_else(|| "bridge key".into())
}

fn busy() -> HttpError {
    HttpError::with_code(409, "an archive is already being downloaded from this place", "export_busy")
}

/// A part being sent to `by` stops (its device asks again: its connection went without a word); one sent to another
/// device: 409 `export_busy`.
fn free_for(session: &mut Session, by: &str) -> Result<(), HttpError> {
    match &session.sending {
        Some(sending) if sending.by == by => {
            sending.stop.store(true, Ordering::Relaxed);
            tracing::info!(target: "bipbridge::export", id = %session.id, by = %by, part = sending.part + 1,
                           "data export part asked again by its device: the one before stops");
            session.sending = None;
            Ok(())
        }
        Some(_) => Err(busy()),
        None => Ok(()),
    }
}

/// The exports of this place `gone` says (by who asked for them or is sent a part): the part being sent stops at once,
/// the plan goes.
fn stop_where(config: &Config, gone: impl Fn(&str) -> bool) -> usize {
    let key = config.data_dir();
    let mut all = sessions();
    let hit = all.get(&key).is_some_and(|s| gone(&s.by) || s.sending.as_ref().is_some_and(|p| gone(&p.by)));
    if !hit {
        return 0;
    }
    if let Some(session) = all.remove(&key) {
        if let Some(sending) = &session.sending {
            sending.stop.store(true, Ordering::Relaxed);
        }
        tracing::info!(target: "bipbridge::export", id = %session.id, by = %session.by,
                       "data export stopped: its device was taken off");
    }
    1
}

/// A device taken off (device_keys.rs): the archive it asked for, or the part it is sent, stops at once.
pub fn device_removed(config: &Config, device: &str) -> usize {
    stop_where(config, |by| by == device)
}

/// Every device taken off (cloud_setup.rs `reopen`: new keys for all): every export of the place stops.
pub fn forget_all(config: &Config) -> usize {
    stop_where(config, |_| true)
}

/// The place's home, where everything the archive takes is: the config's (`place_home`, a place of the offer), else
/// $HOME (one's own computer). Only read, never written.
pub fn home_of(config: &Config) -> PathBuf {
    config
        .place_home
        .as_deref()
        .filter(|h| Path::new(h).is_absolute())
        .map(PathBuf::from)
        .unwrap_or_else(crate::place_backup::home)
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
           "expires_at": crate::store::iso(expires), "sending": session.sending.as_ref().map(|s| s.part + 1)})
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
    let by = who(&caller);
    if let Some(session) = sessions().get_mut(&key) {
        free_for(session, &by)?;
    }
    let Some(preparing) = Preparing::take(&key) else {
        return Err(HttpError::with_code(409, "an archive of this place is being prepared", "export_preparing"));
    };
    let lang = language(&config, body.as_ref().and_then(|b| b.lang.as_deref()));
    // made in a task of its own: a phone that stopped waiting (its request's time past) finds it with GET /v1/export
    let task = tokio::spawn(async move {
        let _preparing = preparing;
        let made = make_plan(&state, lang, home_of(&config), Limits::default()).await?;
        let zone = crate::dates::load(&config).zone();
        let session = Session {
            id: crate::threads::new_id("x_"),
            plan: Arc::new(made),
            lang,
            made: now,
            used: now,
            by: by.clone(),
            sending: None,
        };
        let answer = view(&session, zone);
        tracing::info!(target: "bipbridge::export", id = %session.id, by = %by, parts = session.plan.parts.len(),
                       files = session.plan.files.len(), photos = session.plan.photos.len(), bytes = session.plan.bytes(),
                       links_left_out = session.plan.left_out.links, walk_stopped = session.plan.left_out.walk_stopped,
                       "data export planned");
        let mut all = sessions();
        if let Some(session) = all.get_mut(&key) {
            free_for(session, &by)?;
        }
        all.insert(key, session);
        Ok::<Value, HttpError>(answer)
    });
    let answer = task.await.map_err(anyhow::Error::from)??;
    let mut response = web::ok(answer);
    response.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
    Ok(response)
}

/// The plan: the walk of the place's folders off the async threads, then the conversations' photos (each named, with
/// its size, in the parts like any file).
pub async fn make_plan(state: &AppState, lang: &'static str, home: PathBuf, limits: Limits) -> ApiResult<Plan> {
    let w = words::words(lang);
    let config = state.config();
    let zone = crate::dates::load(&config).zone();
    let walked = config.clone();
    let mut made = tokio::task::spawn_blocking(move || plan::make(&walked, w, &home, limits))
        .await
        .map_err(anyhow::Error::from)?;
    let (photos, conversations, inline) = plan_photos(state, &made, w, zone).await;
    // the first part: the conversations' stores less their photos (base64 in them: 4/3 of their bytes), about
    let essentials = made.essentials.saturating_sub(inline.saturating_mul(4) / 3).max(64 * 1024);
    made.add_photos(photos, essentials, conversations);
    Ok(made)
}

async fn current(State(state): State<AppState>) -> ApiResult<Response> {
    let config = state.config();
    let zone = crate::dates::load(&config).zone();
    let now = crate::py::time_time();
    let key = config.data_dir();
    if preparing().contains(&key) {
        let mut response = web::ok(json!({"preparing": true}));
        *response.status_mut() = axum::http::StatusCode::ACCEPTED;
        return Ok(response);
    }
    let mut all = sessions();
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
            if let Some(sending) = &session.sending {
                sending.stop.store(true, Ordering::Relaxed);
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
    /// Its own stop: a part asked again since (by the same device) is another one, never ended by this one.
    stop: Arc<AtomicBool>,
}

impl Sent {
    fn done(self, bytes: u64, outcome: &str) {
        let mut all = sessions();
        if let Some(session) = all.get_mut(&self.key).filter(|s| s.id == self.id) {
            if session.sending.as_ref().is_some_and(|s| Arc::ptr_eq(&s.stop, &self.stop)) {
                session.sending = None;
            }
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
        let by = who(&caller);
        free_for(session, &by)?;
        let stop = Arc::new(AtomicBool::new(false));
        session.sending = Some(Sending { part: index, by, stop: stop.clone() });
        session.used = now;
        (session.plan.clone(), session.lang, session.made, stop, index)
    };
    let w = words::words(lang);
    let sent = Sent {
        key,
        id: id.clone(),
        part: index,
        by: who(&caller),
        started: std::time::Instant::now(),
        stop: stop.clone(),
    };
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

/// Mounted under /v1 with the bridge key or a device's key (the app only, auth.rs).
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

/// A photo of the part, read from its conversation by the async side (in the part's order; None: no longer there).
type PhotoBytes = Option<Vec<u8>>;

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
    let (photos_tx, mut photos_rx) = mpsc::channel::<PhotoBytes>(1);
    let config = state.config();
    let zone = crate::dates::load(&config).zone();
    {
        let (state, plan, stop) = (state.clone(), plan.clone(), stop.clone());
        tokio::spawn(async move { read_photos(state, plan, index, photos_tx, stop).await });
    }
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
        let failed = match write_part(&mut zip, &plan, index, lang, made, zone, &mut entries_rx, &mut photos_rx) {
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

#[allow(clippy::too_many_arguments)]
fn write_part(
    zip: &mut zip_out::Zip,
    plan: &Plan,
    index: usize,
    lang: &'static str,
    made: f64,
    zone: Tz,
    entries: &mut mpsc::Receiver<Entry>,
    photos: &mut mpsc::Receiver<PhotoBytes>,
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
        if f.photo.is_some() {
            match photos.blocking_recv() {
                Some(Some(bytes)) => zip_out::put(zip, &format!("{TOP}/{}", f.name), &bytes, f.mtime, zone)?,
                Some(None) => unreadable.push(f.name.clone()),
                None => return Err(std::io::Error::other("the photos were not read")),
            }
            continue;
        }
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
            "walk_stopped_after_500000_names": left.walk_stopped,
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
    if left.walk_stopped {
        list.push(w.left_stopped.to_string());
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
    let person = state.households.name();
    if let Some(notes) = family_notes(&config, &person, w) {
        if !send(w.family_notebook.to_string(), notes.into_bytes(), at).await {
            return;
        }
    }
    if let Some(rooms) = rooms_of(&config, w, zone) {
        if !send(w.rooms.to_string(), rooms.into_bytes(), at).await {
            return;
        }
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

/// Where a message's photo is: in its row (a `data:` URI), or in the file Hermes saved it in inside the agent's profile.
enum Found {
    Inline { mime: String, b64: String },
    /// Below the home (read from it through descriptors, never through a link).
    Saved { mime: &'static str, below: PathBuf },
}

impl Found {
    fn mime(&self) -> &str {
        match self {
            Found::Inline { mime, .. } => mime,
            Found::Saved { mime, .. } => mime,
        }
    }

    /// Its size without reading it whole (a `data:` URI's bytes from its length; a saved file's from the disk).
    async fn size(&self, home: &Path) -> Option<u64> {
        match self {
            Found::Inline { b64, .. } => {
                let padding = b64.bytes().rev().take_while(|b| *b == b'=').count() as u64;
                Some((b64.len() as u64 / 4 * 3).saturating_sub(padding)).filter(|n| *n <= PHOTO_MAX)
            }
            Found::Saved { below, .. } => {
                let (home, below) = (home.to_path_buf(), below.clone());
                tokio::task::spawn_blocking(move || {
                    let (parent, last) = crate::beneath::Dir::open(&home).ok()?.parent_of(&below).ok()?;
                    let st = parent.stat(&last).ok()?;
                    (st.kind == crate::beneath::Kind::File && st.size <= PHOTO_MAX).then_some(st.size)
                })
                .await
                .ok()
                .flatten()
            }
        }
    }

    async fn bytes(self, home: &Path) -> Option<Vec<u8>> {
        use base64::Engine;
        match self {
            Found::Inline { b64, .. } => {
                let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
                (bytes.len() as u64 <= PHOTO_MAX).then_some(bytes)
            }
            Found::Saved { below, .. } => {
                let home = home.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    use std::io::Read;
                    let file = crate::beneath::Dir::open(&home).ok()?.open_file(&below).ok()?;
                    let mut bytes = Vec::new();
                    file.take(PHOTO_MAX + 1).read_to_end(&mut bytes).ok()?;
                    (bytes.len() as u64 <= PHOTO_MAX).then_some(bytes)
                })
                .await
                .ok()
                .flatten()
            }
        }
    }
}

/// The n-th photo of row `row` of session `segment`: its image part, or the file Hermes saved it in inside the
/// agent's profile.
async fn find_photo(
    state: &AppState,
    home: &Path,
    agent: &AgentConfig,
    profile: Option<&Path>,
    segment: &str,
    row: i64,
    n: usize,
) -> Option<Found> {
    let content =
        crate::threads::threads_of(state).source(agent).content_with_images(segment, row).await.ok().flatten()?;
    let images: Vec<&str> = match &content {
        Value::Array(parts) => parts
            .iter()
            .filter(|p| matches!(p.get("type").and_then(Value::as_str), Some("image_url" | "input_image" | "image")))
            .filter_map(|p| p.get("image_url").and_then(|u| u.get("url").or(Some(u))).or_else(|| p.get("url")))
            .filter_map(Value::as_str)
            .collect(),
        _ => Vec::new(),
    };
    if let Some(data) = images.get(n) {
        let (head, b64) = data.strip_prefix("data:").and_then(|d| d.split_once(','))?;
        let mime = head.split(';').next().unwrap_or("image/jpeg").to_string();
        return Some(Found::Inline { mime, b64: b64.trim().to_string() });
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
    let below_profile = plan::below(profile, home, home)?;
    let inside = Path::new(&saved).strip_prefix(profile).ok()?.to_path_buf();
    let mime = match inside.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        _ => return None,
    };
    Some(Found::Saved { mime, below: below_profile.join(inside) })
}

/// The photos of part `index`, in its order, read one after the other for the zip writer.
async fn read_photos(
    state: AppState,
    plan: Arc<Plan>,
    index: usize,
    tx: mpsc::Sender<PhotoBytes>,
    stop: Arc<AtomicBool>,
) {
    let config = state.config();
    for i in plan.parts[index].files.clone() {
        let Some(photo) = plan.files[i].photo.as_ref() else { continue };
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let profile = plan.agents.iter().find(|a| a.agent == photo.agent).and_then(|a| a.profile.clone());
        let bytes = match config.agent(Some(&photo.agent)).cloned() {
            Some(agent) => {
                match find_photo(&state, &plan.home, &agent, profile.as_deref(), &photo.segment, photo.row, photo.n)
                    .await
                {
                    Some(found) => found.bytes(&plan.home).await,
                    None => None,
                }
            }
            None => None,
        };
        if tx.send(bytes).await.is_err() {
            return; // the zip writer stopped
        }
    }
}

/// One conversation as the archive names it.
struct Conversation {
    thread: crate::threads::Thread,
    items: Vec<crate::threads::timeline::Item>,
    title: String,
    hidden: bool,
    /// Its folder (`<agent>/Conversations`, or its « Autres »), its files' name without extension, and the folder of
    /// its photos.
    folder: String,
    base: String,
    files_folder: String,
}

/// An agent's conversations, one after the other, each named the same way at planning and when the first part is
/// written (its photos' names are the plan's).
struct Conversations {
    listed: std::vec::IntoIter<Value>,
    names: Names,
}

impl Conversations {
    async fn of(state: &AppState, agent: &AgentConfig) -> Result<Conversations, ()> {
        match crate::threads::listed(state, agent, true).await {
            Ok(listed) => Ok(Conversations { listed: listed.into_iter(), names: Names::default() }),
            Err(exc) => {
                tracing::warn!(target: "bipbridge::export", agent = %agent.name, error = ?exc.detail, "conversations not read");
                Err(())
            }
        }
    }

    async fn next(
        &mut self,
        state: &AppState,
        folder: &plan::AgentFolder,
        agent: &AgentConfig,
        w: &'static Words,
        zone: Tz,
    ) -> Option<Conversation> {
        let threads = crate::threads::threads_of(state);
        for listed_thread in self.listed.by_ref() {
            let Some(id) = listed_thread.get("id").and_then(Value::as_str) else { continue };
            let Ok(Some(thread)) = threads.get(id).await else { continue };
            let mut items = match crate::threads::items_of(state, agent, &thread).await {
                Ok(items) => items,
                Err(exc) => {
                    tracing::warn!(target: "bipbridge::export", agent = %agent.name, thread = %id, error = ?exc.detail, "conversation not read");
                    continue;
                }
            };
            let config = state.config();
            // the agents' own exchanges (with a relative's agents too) and the discussions' sessions (the person's
            // words there come from the rooms' file, `rooms_of`): not hers to keep
            if let Err(error) = crate::threads::bubbles::decorate(state, &thread, &mut items, true, None).await {
                tracing::warn!(%error, "could not export reactions");
            }
            let title = thread.title.as_deref().unwrap_or("");
            if thread.kind == "pair"
                || title.starts_with(crate::agent_pairs::SESSION_TITLE)
                || title.starts_with(crate::rooms::SESSION_TITLE)
            {
                continue;
            }
            if thread.kind == "main" && crate::family_thread::is_common(&config, &agent.name) {
                // the family's conversation: who wrote each message, the frames meant for the agent taken off, as
                // the app shows it (threads/mod.rs `timeline_route`)
                let former = crate::family_thread::Former::of(&config, &agent.name);
                crate::family_thread::with_by(
                    &mut items,
                    crate::family_thread::CREATOR,
                    &state.households.name(),
                    &former,
                );
            }
            only_hers(&config, &mut items);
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
            let base = self
                .names
                .unique(&format!("{conv_folder}/{}", render::base_name(&title, first_at, &thread.created_at, zone)));
            let base_file = base.rsplit('/').next().unwrap_or(&base).to_string();
            let files_folder = format!("{conv_folder}/{}/{base_file}", w.attachments);
            return Some(Conversation { thread, items, title, hidden, folder: conv_folder, base, files_folder });
        }
        None
    }
}

/// What a conversation keeps of others' words: nothing (Alex 30/11). A turn a relative started (a member's message in
/// the family's conversation, `by.mine` false; a message of another household's agent) goes whole, with what the agent
/// answered in it, until the person writes again.
pub fn only_hers(config: &Config, items: &mut Vec<crate::threads::timeline::Item>) {
    let own = |from: &str| config.agents.keys().any(|a| a.eq_ignore_ascii_case(from));
    let mut theirs = false;
    items.retain(|item| {
        if item.kind() == "message" {
            match item.body.get("role").and_then(Value::as_str) {
                Some("person") => {
                    theirs = item.body.get("by").and_then(|b| b.get("mine")).and_then(Value::as_bool) == Some(false);
                }
                Some("peer") => {
                    let from = item.body.get("from").and_then(Value::as_str).unwrap_or("");
                    theirs = !own(from);
                }
                _ => {}
            }
        }
        // the Boîte's lines are the agent's own, to the person
        item.kind() == "boite" || !theirs
    });
}

/// Her own notes of the family Carnet (`by`: her household's name), when this place holds it; None without any.
fn family_notes(config: &Config, person: &str, w: &Words) -> Option<String> {
    if person.trim().is_empty() {
        return None;
    }
    let data: Value = serde_json::from_str(&std::fs::read_to_string(crate::family_agent::notebook_path(config)).ok()?).ok()?;
    let mine = |v: &Value| v.get("by").and_then(Value::as_str) == Some(person);
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let mut out = String::new();
    for page in data.get("pages").and_then(Value::as_array).into_iter().flatten().filter(|p| mine(p)) {
        out.push_str(&format!("## {}\n\n{}\n\n", text(page, "title"), text(page, "text")));
    }
    for list in data.get("lists").and_then(Value::as_array).into_iter().flatten() {
        let items: Vec<String> = list
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|i| mine(i))
            .map(|i| format!("- [{}] {}", if i.get("done").and_then(Value::as_bool) == Some(true) { "x" } else { " " }, text(i, "text")))
            .collect();
        if items.is_empty() && !mine(list) {
            continue;
        }
        // a list a relative made: its title is theirs
        let title = if mine(list) { text(list, "title") } else { "…".to_string() };
        out.push_str(&format!("## {title}\n\n{}\n\n", items.join("\n")));
    }
    (!out.is_empty()).then(|| format!("# {}\n\n{out}", w.family_notebook.trim_end_matches(".md")))
}

/// Her own messages in the discussions between agents (the agents' and relatives' agents' words left out).
fn rooms_of(config: &Config, w: &Words, zone: Tz) -> Option<String> {
    let mut out = String::new();
    for room in crate::rooms::all(config) {
        let mine: Vec<String> = room
            .messages
            .iter()
            .filter(|m| m.kind == "person" && m.from == "person" && !m.text.trim().is_empty())
            .map(|m| {
                format!("**{}** · {}\n{}\n", w.you, render::day(m.at, zone), crate::rooms::exported(config, &room, m))
            })
            .collect();
        if !mine.is_empty() {
            out.push_str(&format!("## {}\n\n{}\n", room.title.trim(), mine.join("\n")));
        }
    }
    (!out.is_empty()).then(|| format!("# {}\n\n{out}", w.rooms.trim_end_matches(".md")))
}

/// A photo's name in the archive: beside its conversation, by its day and time.
fn photo_name(conv: &Conversation, at: f64, mime: &str, w: &Words, zone: Tz, names: &mut Names) -> String {
    let when = render::day(at, zone);
    let clock = zone
        .from_utc_datetime(&chrono::DateTime::<chrono::Utc>::from_timestamp(at as i64, 0).unwrap_or_default().naive_utc())
        .format("%H-%M");
    names.unique(&format!("{}/{when} {clock} {}.{}", conv.files_folder, w.photo, render::extension_of(mime)))
}

/// Every photo of the conversations, for the plan: (where it is, its name, its size, its time), how many
/// conversations, and the bytes of those kept in the conversations' store (`data:` URIs).
async fn plan_photos(
    state: &AppState,
    plan: &Plan,
    w: &'static Words,
    zone: Tz,
) -> (Vec<(plan::PhotoRef, String, u64, i64)>, usize, u64) {
    let config = state.config();
    let (mut out, mut count, mut inline) = (Vec::new(), 0usize, 0u64);
    for folder in &plan.agents {
        let Some(agent) = config.agent(Some(&folder.agent)).cloned() else { continue };
        let Ok(mut convs) = Conversations::of(state, &agent).await else { continue };
        while let Some(conv) = convs.next(state, folder, &agent, w, zone).await {
            count += 1;
            let mut names = Names::default();
            for item in conv.items.iter().filter(|i| render::kept(i)) {
                for (k, att) in render::attachments(item).iter().enumerate() {
                    let kind = att.get("kind").and_then(Value::as_str).unwrap_or("");
                    if kind != "image" || att.get("path").and_then(Value::as_str).is_some() {
                        continue;
                    }
                    let profile = folder.profile.as_deref();
                    let Some(found) = find_photo(state, &plan.home, &agent, profile, &item.segment, item.row, k).await
                    else {
                        continue;
                    };
                    let Some(size) = found.size(&plan.home).await else { continue };
                    if matches!(found, Found::Inline { .. }) {
                        inline += size;
                    }
                    let mime = found.mime().to_string();
                    let name = photo_name(&conv, item.at, &mime, w, zone, &mut names);
                    let photo =
                        plan::PhotoRef { agent: agent.name.clone(), segment: item.segment.clone(), row: item.row, n: k, mime };
                    out.push((photo, name, size, item.at as i64));
                }
            }
        }
    }
    (out, count, inline)
}

/// The agent's conversations, each as Markdown and JSON, linked to their photos (in the parts the plan put them in):
/// Some(Ok(counts)), Some(Err) when they couldn't be read, None when the zip writer stopped.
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
    let Ok(mut convs) = Conversations::of(state, agent).await else { return Some(Err(())) };
    let (mut count, mut attached_count) = (0usize, 0usize);
    while let Some(conv) = convs.next(state, folder, agent, w, zone).await {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        // each attachment: a link to its photo (where the plan put it) or to the file the archive takes
        let mut found: HashMap<(usize, usize), Attached> = HashMap::new();
        for (n, item) in conv.items.iter().enumerate().filter(|(_, i)| render::kept(i)) {
            for (k, att) in render::attachments(item).iter().enumerate() {
                let name = att.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                let mime = att.get("mime").and_then(Value::as_str).map(str::to_string);
                let size = att.get("size").and_then(Value::as_u64);
                let kind = att.get("kind").and_then(Value::as_str).unwrap_or("");
                let path = att.get("path").and_then(Value::as_str);
                let entry = match (kind, path) {
                    ("image", None) => match plan.photo(&agent.name, &item.segment, item.row, k) {
                        Some(i) => {
                            let planned = &plan.files[i];
                            let shown = planned.name.rsplit('/').next().unwrap_or(&planned.name).to_string();
                            attached_count += 1;
                            Attached {
                                name: shown,
                                mime: planned.photo.as_ref().map(|p| p.mime.clone()),
                                size: Some(planned.size),
                                link: Some(render::relative(&conv.folder, &planned.name)),
                            }
                        }
                        // a photo sent after the plan was made: named, not in this archive
                        None => Attached { name: name.unwrap_or_else(|| w.photo.to_string()), mime, size, link: None },
                    },
                    (_, Some(path)) => {
                        let link = linked_file(&config, plan, agent, path, &conv.folder);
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
            title: &conv.title,
            agent: &folder.name,
            kind: &conv.thread.kind,
            hidden: conv.hidden,
            id: &conv.thread.id,
            created_at: &conv.thread.created_at,
        };
        let attached = |n: usize, k: usize| found.get(&(n, k)).cloned();
        let md = render::markdown(&header, &conv.items, &attached, zone, w);
        let js = render::json_of(&header, &conv.items, &attached, w);
        let mtime = conv.items.last().map(|i| i.at as i64).unwrap_or(0);
        let base = &conv.base;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// One plan made at a time for a place (a second ask while the first walks: 409 `export_preparing`, and
    /// `GET /v1/export` says it is being made); another place is not held by it.
    #[test]
    fn one_preparation_at_a_time() {
        let first = Preparing::take("/data/one").expect("the first");
        assert!(Preparing::take("/data/one").is_none(), "a second one while the first runs");
        assert!(preparing().contains("/data/one"));
        let other = Preparing::take("/data/two").expect("another place");
        drop(first);
        assert!(!preparing().contains("/data/one"));
        assert!(Preparing::take("/data/one").is_some(), "once the first is over");
        drop(other);
    }

    /// The same device asking again stops the part it was sent; another device is refused.
    #[test]
    fn the_same_device_asking_again_stops_its_part() {
        let plan = Plan {
            home: PathBuf::from("/h"),
            roots: Vec::new(),
            files: Vec::new(),
            parts: vec![plan::Part { files: 0..0, bytes: 0 }],
            agents: Vec::new(),
            left_out: Default::default(),
            essentials: 0,
            by_host: HashMap::new(),
            photos: HashMap::new(),
            first_entries: 4,
            limits: Limits::default(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let mut session = Session {
            id: "x_1".into(),
            plan: Arc::new(plan),
            lang: "fr",
            made: 0.0,
            used: 0.0,
            by: "phone".into(),
            sending: Some(Sending { part: 0, by: "phone".into(), stop: stop.clone() }),
        };
        assert_eq!(free_for(&mut session, "ipad").unwrap_err().code, Some("export_busy"));
        assert!(!stop.load(Ordering::Relaxed) && session.sending.is_some());
        free_for(&mut session, "phone").unwrap();
        assert!(stop.load(Ordering::Relaxed) && session.sending.is_none());
    }
}
