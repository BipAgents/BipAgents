//! A key of its own for each of the person's devices, besides the bridge key: one device lost is one key removed, the
//! others keep working. A device the person approves from another (the guichet's accounts) gets its key from this other
//! device, which asks the bridge for it and sends it sealed. Only their SHA-256 is kept here.
//!
//! Each key notes the device key that made it (`made_by`; none: made with the bridge key, or before 1.2.1). A key
//! removed takes with it every key it made, and the ones those made in turn (Alex 04/12, choice (b): « Le pont note
//! quel appareil a fait chaque clé. Quand un appareil est retiré, les clés qu'il a faites partent avec lui. »): a
//! device taken off the account can't keep a key it made itself, under any name. A key of before, with no maker
//! noted, stays as it is.
//!
//!     GET    /v1/device-keys        {devices: [{id, name, created, seen, me}]}
//!     POST   /v1/device-keys        {name}  ->  {id, key}          a key for another device of the person (asked
//!                                                                  by a paired device)
//!     DELETE /v1/device-keys/{id}   that device can't come in any more, nor any key it made
//!
//!     data_dir/device-keys.json   [{id, name, hash, created, seen, made_by?}]   (chmod 600)
//!     data_dir/retired-keys.json  [{hash, at}]                                  (chmod 600)
//!
//! A key that goes (removed, or every key at a reopen, when the guichet takes a device off the account: removed by the
//! person, or unused for 90 days) leaves its SHA-256 in `retired-keys.json` for a year (the last 200). Presented again,
//! it opens nothing and is answered 401 « key withdrawn », without counting as a wrong key (guard.rs): an iPad the
//! guichet took off after 90 days, still knocking from the home's network, never gets that address blocked, the
//! person's phone behind it with it (review 17/12 of eeeb370e0). Its app then asks the guichet, which says why.

use std::path::PathBuf;
use std::sync::Mutex;

use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{delete, get};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::app::AppState;
use crate::auth::Caller;
use crate::config::Config;
use crate::py::Clock;
use crate::web::{self, check_max_len, check_min_len, ApiResult, FieldError, HttpError, Json, Validate};
use crate::Dict;

pub const MAX_DEVICES: usize = 20;
pub const SEEN_EVERY: f64 = 3600.0;
/// the retired keys' hashes kept: this many at most, this long at most
pub const RETIRED_KEPT: usize = 200;
pub const RETIRED_DAYS: f64 = 365.0;
/// A retired key's refusal (401): never counted as a wrong key.
pub const KEY_WITHDRAWN: &str = "key withdrawn";

fn hash(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

static LOCK: Mutex<()> = Mutex::new(());

pub struct DeviceKeys {
    pub path: PathBuf,
    pub clock: Clock,
}

// The QR holder pins the account-specific verification key. A display
// name (including the reserved name used by older clients) grants no rights.
#[derive(Deserialize)]
struct Permit {
    scope: String,
    op: String,
    root: String,
    next: String,
    device: String,
    active: Vec<String>,
    until: i64,
}

fn authority(value: &str) -> Option<ed25519_dalek::VerifyingKey> {
    let bytes: [u8; 32] = hex::decode(value).ok()?.try_into().ok()?;
    ed25519_dalek::VerifyingKey::from_bytes(&bytes).ok().filter(|key| !key.is_weak())
}

/// The grant `wire` for `op` at `root`, if the account signed it for this root and successor and it is valid now.
/// Err([GrantRequired]) for anything else; Err([ClockOff]) for a grant right in every way but its time: this
/// computer's clock is off (the grant lives 45 s from the guichet's time; reserve 3, 17/12), said to the person.
fn permit(root: &Dict, wire: &str, op: &str, next: &str, now: f64) -> anyhow::Result<Permit> {
    let p = signed_permit(root, wire).filter(|p| {
        p.scope == "bip-home-v1"
            && p.op == op
            && p.root == root["hash"]
            && p.next == next
            && !p.device.is_empty()
            && p.active.contains(&p.device)
    });
    match p {
        None => Err(GrantRequired.into()),
        Some(p) if p.until < now as i64 || p.until > now as i64 + 90 => Err(ClockOff.into()),
        Some(p) => Ok(p),
    }
}

fn signed_permit(root: &Dict, wire: &str) -> Option<Permit> {
    if root.contains_key("made_by") || wire.len() > 32768 {
        return None;
    }
    let public = authority(root.get("authority")?.as_str()?)?;
    let (sig, message) = wire.split_once('.')?;
    let signature = ed25519_dalek::Signature::from_slice(&hex::decode(sig).ok()?).ok()?;
    let bytes = hex::decode(message).ok()?;
    public.verify_strict(&bytes, &signature).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn prune(rows: &mut Vec<Dict>, mut gone: Vec<String>) -> Vec<String> {
    let mut index = 0;
    while index < gone.len() {
        for row in rows.iter() {
            if row.get("made_by").and_then(Value::as_str) == Some(&gone[index]) {
                let id = crate::py::py_str(&row["id"]);
                if !gone.contains(&id) {
                    gone.push(id);
                }
            }
        }
        index += 1;
    }
    rows.retain(|row| !gone.iter().any(|id| row["id"] == *id));
    gone
}

fn stop(gone: &[String], config: &Config) {
    for id in gone {
        crate::data_export::device_removed(config, id);
        crate::phone_exit::close_tunnels(Some(id));
    }
}

fn rejected(err: anyhow::Error) -> HttpError {
    if err.is::<MakerGone>() {
        HttpError::new(401, "unauthorized")
    } else if err.is::<GrantRequired>() {
        HttpError::new(403, "home authorization required")
    } else if err.is::<ClockOff>() {
        // the apps say « L'horloge de ton serveur n'est pas à l'heure. » on this one (reserve 3, 17/12)
        HttpError::new(403, "home clock off")
    } else if err.is::<std::io::Error>() {
        HttpError::new(500, "device keys not written")
    } else {
        HttpError::new(409, "key conflict or device limit")
    }
}

impl DeviceKeys {
    pub fn new(path: PathBuf) -> Self {
        DeviceKeys { path, clock: crate::py::wall_clock() }
    }

    fn read(&self) -> Vec<Dict> {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return Vec::new() };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(rows)) => rows
                .into_iter()
                .filter_map(|r| match r {
                    Value::Object(m)
                        if m.get("id").map(crate::py::truthy).unwrap_or(false)
                            && m.get("hash").map(crate::py::truthy).unwrap_or(false) =>
                    {
                        Some(m)
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The whole file, on the disk when it returns Ok (`write_synced`).
    fn write(&self, rows: &[Dict]) -> std::io::Result<()> {
        write_synced(&self.path, rows)
    }

    /// The keys' file written, then every key in `before` whose hash isn't in `rows` any more retired (a reparented
    /// child keeps its hash: it stays valid, never retired).
    fn write_retiring(&self, before: &[Dict], rows: &[Dict]) -> std::io::Result<()> {
        self.write(rows)?;
        let hash_of = |r: &Dict| r.get("hash").map(crate::py::py_str).unwrap_or_default();
        self.retire(
            before.iter().map(hash_of).filter(|h| !h.is_empty() && !rows.iter().any(|r| hash_of(r) == *h)).collect(),
        );
        Ok(())
    }

    /// `retired-keys.json`, beside the keys.
    fn retired_path(&self) -> PathBuf {
        self.path.with_file_name("retired-keys.json")
    }

    fn retired(&self) -> Vec<Dict> {
        let Ok(text) = std::fs::read_to_string(self.retired_path()) else { return Vec::new() };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(rows)) => rows
                .into_iter()
                .filter_map(|r| match r {
                    Value::Object(m) if m.get("hash").and_then(Value::as_str).is_some_and(|h| !h.is_empty()) => Some(m),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// These hashes of keys that went, kept as retired (the year's last [`RETIRED_KEPT`]). Called with the lock held,
    /// after the keys' own file is written: not written, the keys are gone all the same (only the 401's words and the
    /// wrong keys' count differ), so it is logged, never an error.
    fn retire(&self, hashes: Vec<String>) {
        if hashes.is_empty() {
            return;
        }
        let now = (self.clock)();
        let mut rows: Vec<Dict> = self
            .retired()
            .into_iter()
            .filter(|r| now - r.get("at").and_then(Value::as_f64).unwrap_or(0.0) < RETIRED_DAYS * 86400.0)
            .filter(|r| !hashes.iter().any(|h| r.get("hash") == Some(&json!(h))))
            .collect();
        for hash in hashes {
            let mut row = Dict::new();
            row.insert("hash".into(), json!(hash));
            row.insert("at".into(), json!(now));
            rows.push(row);
        }
        let skip = rows.len().saturating_sub(RETIRED_KEPT);
        if let Err(exc) = write_synced(&self.retired_path(), &rows[skip..]) {
            tracing::warn!(exc = %exc, "retired keys not written");
        }
    }

    /// The bridge key a reopen replaces (cloud_setup::reopen), retired as the device keys.
    pub fn retire_key(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.retire(vec![hash(key)]);
    }

    /// Whether this key went (removed, or at a reopen) within the year: every hash compared, in constant time.
    pub fn was_retired(&self, presented: Option<&str>) -> bool {
        let Some(presented) = presented.filter(|p| !p.is_empty()) else { return false };
        let wanted = hash(presented);
        let now = (self.clock)();
        let mut found = false;
        for row in self.retired() {
            let stored = row.get("hash").map(crate::py::py_str).unwrap_or_default();
            let fresh = now - row.get("at").and_then(Value::as_f64).unwrap_or(0.0) < RETIRED_DAYS * 86400.0;
            found |= crate::auth::constant_time_eq(stored.as_bytes(), wanted.as_bytes()) && fresh;
        }
        found
    }

    /// The device whose key this is (its id), else None. Every key compared, in constant time.
    pub fn match_key(&self, presented: Option<&str>) -> Option<String> {
        let presented = presented.filter(|p| !p.is_empty())?;
        let wanted = hash(presented);
        let rows = self.read();
        let mut found: Option<Dict> = None;
        for row in &rows {
            let stored = row.get("hash").map(crate::py::py_str).unwrap_or_default();
            if crate::auth::constant_time_eq(stored.as_bytes(), wanted.as_bytes()) {
                found = Some(row.clone());
            }
        }
        let found = found?;
        let now = (self.clock)();
        let seen = found.get("seen").and_then(Value::as_f64).unwrap_or(0.0);
        if now - seen > SEEN_EVERY {
            let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut rows = self.read();
            for row in rows.iter_mut() {
                if row.get("id") == found.get("id") {
                    row.insert("seen".into(), json!(now));
                }
            }
            let _ = self.write(&rows);
        }
        found.get("id").map(crate::py::py_str)
    }

    /// A key for another device of the person: (its id, the key). `by`: the device key that asks for it (None: the
    /// bridge key), noted as its maker. Err (Python's `ValueError`): too many devices; [MakerGone]: the key that asks
    /// was removed meanwhile (what it would make would outlive it).
    pub fn mint(&self, name: &str, by: Option<&str>) -> anyhow::Result<(String, String)> {
        let (id, key, _) = self.issue(name, by, None, None)?;
        Ok((id, key))
    }

    fn issue(
        &self,
        name: &str,
        by: Option<&str>,
        pin: Option<&str>,
        ticket: Option<&str>,
    ) -> anyhow::Result<(String, String, Vec<String>)> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.read();
        let before = rows.clone();
        let mut owner = None;
        let mut gone = Vec::new();
        if let Some(public) = pin {
            if by.is_some() || authority(public).is_none() {
                return Err(GrantRequired.into());
            }
            // The QR holder replaces the account's root: an older one (maybe taken while its maker was still a
            // member) goes with every key below it, in the same write.
            let roots =
                rows.iter().filter(|r| r.contains_key("authority")).map(|r| crate::py::py_str(&r["id"])).collect();
            gone = prune(&mut rows, roots);
        }
        if let Some(by) = by {
            let maker = rows.iter().find(|r| r["id"] == by).ok_or(MakerGone)?;
            if maker.contains_key("owner") {
                return Err(GrantRequired.into());
            }
            if maker.contains_key("authority") {
                let p = permit(maker, ticket.ok_or(GrantRequired)?, "mint", "", (self.clock)())?;
                let stale = rows
                    .iter()
                    .filter(|r| {
                        r.get("made_by").and_then(Value::as_str) == Some(by)
                            && r.get("owner")
                                .and_then(Value::as_str)
                                .is_none_or(|id| id == p.device || !p.active.iter().any(|x| x == id))
                    })
                    .map(|r| crate::py::py_str(&r["id"]))
                    .collect();
                gone = prune(&mut rows, stale);
                owner = Some(p.device);
            } else if ticket.is_some() {
                return Err(GrantRequired.into());
            }
        }
        if rows.len() >= MAX_DEVICES {
            anyhow::bail!("too many devices: remove one first");
        }
        let (device, key) = (crate::py::token_hex(6), crate::py::token_urlsafe(32));
        let words: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
        let mut row = Dict::new();
        row.insert("id".into(), json!(device));
        row.insert("name".into(), json!(if words.is_empty() { "?".to_string() } else { words }));
        row.insert("hash".into(), json!(hash(&key)));
        row.insert("created".into(), json!((self.clock)()));
        row.insert("seen".into(), Value::Null);
        if let Some(by) = by {
            row.insert("made_by".into(), json!(by));
        }
        if let Some(owner) = owner {
            row.insert("owner".into(), json!(owner));
        }
        if let Some(pin) = pin {
            row.insert("authority".into(), json!(pin));
        }
        rows.push(row);
        self.write_retiring(&before, &rows)?;
        Ok((device, key, gone))
    }

    /// Reparent only certified, still active children. Purge everything
    /// else below the old root in the same durable write, even at capacity.
    fn change_copy(
        &self,
        caller: &str,
        successor: Option<&str>,
        ticket: &str,
    ) -> anyhow::Result<(String, Vec<String>)> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.read();
        let before = rows.clone();
        let digest = successor.map(hash).unwrap_or_default();
        let root = rows.iter().find(|r| r["id"] == caller).ok_or(MakerGone)?;
        let op = if successor.is_some() { "rotate" } else { "drop" };
        let p = permit(root, ticket, op, &digest, (self.clock)())?;
        if successor.is_none() {
            let gone = prune(&mut rows, vec![caller.to_string()]);
            self.write_retiring(&before, &rows)?;
            return Ok((String::new(), gone));
        }
        if rows.iter().any(|r| r["hash"] == digest) {
            anyhow::bail!("key already in use");
        }
        let id = crate::py::token_hex(6);
        let mut replacement = root.clone();
        replacement.insert("hash".into(), json!(digest));
        replacement.insert("id".into(), json!(id));
        replacement.insert("created".into(), json!((self.clock)()));
        replacement.insert("seen".into(), Value::Null);
        let mut survivors = Vec::new();
        for row in &rows {
            if row.get("made_by").and_then(Value::as_str) == Some(caller)
                && row.get("owner").and_then(Value::as_str).is_some_and(|owner| p.active.iter().any(|x| x == owner))
            {
                let mut child = row.clone();
                child.insert("made_by".into(), json!(id));
                survivors.push(child);
            }
        }
        let mut gone = prune(&mut rows, vec![caller.to_string()]);
        gone.retain(|x| !survivors.iter().any(|row| row["id"] == *x));
        rows.push(replacement);
        rows.extend(survivors);
        self.write_retiring(&before, &rows)?;
        Ok((id, gone))
    }

    pub fn remove(&self, device: &str) -> std::io::Result<Vec<String>> {
        self.remove_as(device, None)
    }

    fn remove_as(&self, device: &str, caller: Option<&str>) -> std::io::Result<Vec<String>> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.read();
        let before = rows.clone();
        let Some(target) = rows.iter().find(|r| r["id"] == device) else { return Ok(Vec::new()) };
        if let Some(who) = caller {
            let deny = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
            let me = rows.iter().find(|r| r["id"] == who).ok_or_else(deny)?;
            if target.contains_key("authority")
                || (target.contains_key("owner") && who != device)
                || (who != device && (me.contains_key("owner") || me.contains_key("authority")))
            {
                return Err(deny());
            }
            let mut row = me;
            for _ in 0..rows.len() {
                let Some(parent) = row.get("made_by").and_then(Value::as_str) else { break };
                if parent == device {
                    return Err(deny());
                }
                let Some(next) = rows.iter().find(|r| r["id"] == parent) else { break };
                row = next;
            }
        }
        let gone = prune(&mut rows, vec![device.to_string()]);
        self.write_retiring(&before, &rows)?;
        Ok(gone)
    }

    /// Every key goes (retired). Err: the file not written, every key still valid.
    pub fn clear(&self) -> std::io::Result<()> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let went: Vec<String> =
            self.read().iter().map(|r| r.get("hash").map(crate::py::py_str).unwrap_or_default()).collect();
        self.write(&[])?;
        self.retire(went);
        Ok(())
    }

    pub fn listed(&self, me: Option<&str>) -> Vec<Dict> {
        self.read()
            .into_iter()
            .map(|r| {
                let mut out = Dict::new();
                let id = r.get("id").cloned().unwrap_or(Value::Null);
                out.insert("id".into(), id.clone());
                let name = r.get("name").filter(|n| crate::py::truthy(n)).cloned().unwrap_or_else(|| json!("?"));
                out.insert("name".into(), name);
                out.insert("created".into(), r.get("created").cloned().unwrap_or(Value::Null));
                out.insert("seen".into(), r.get("seen").cloned().unwrap_or(Value::Null));
                out.insert("me".into(), json!(me.map(|m| id == json!(m)).unwrap_or(false)));
                out
            })
            .collect()
    }
}

/// A whole JSON list, on the disk when it returns Ok: the temporary file synced before it takes the file's place, the
/// folder after (a power cut just after a 200 DELETE must not bring a removed key back). Kept here, not in
/// `py::write_with_mode`, which many writes share that need no sync.
fn write_synced(path: &std::path::Path, rows: &[Dict]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp = path.with_extension("tmp");
    let text = crate::py::dumps(&Value::Array(rows.iter().cloned().map(Value::Object).collect()));
    let mut fh = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    fh.write_all(text.as_bytes())?;
    fh.sync_all()?;
    drop(fh);
    std::fs::rename(&tmp, path)?;
    std::fs::File::open(parent)?.sync_all()
}

/// The device key that asked for a new one was removed while it asked.
#[derive(Debug)]
pub struct MakerGone;

#[derive(Debug)]
struct GrantRequired;

/// A grant signed right, out of its time here: this computer's clock is off.
#[derive(Debug)]
struct ClockOff;

impl std::fmt::Display for ClockOff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("home clock off")
    }
}

impl std::error::Error for ClockOff {}

impl std::fmt::Display for GrantRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("home authorization required")
    }
}

impl std::error::Error for GrantRequired {}

impl std::fmt::Display for MakerGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unauthorized")
    }
}

impl std::error::Error for MakerGone {}

/// `data_dir/device-keys.json`.
pub fn of(config: &Config) -> DeviceKeys {
    DeviceKeys::new(PathBuf::from(config.data_dir()).join("device-keys.json"))
}

#[derive(Debug, Deserialize)]
struct NewDevice {
    name: String,
    authority: Option<String>,
    ticket: Option<String>,
}

impl Validate for NewDevice {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_min_len(errors, "name", Some(&self.name), 1);
        check_max_len(errors, "name", Some(&self.name), 60);
    }
}

async fn listed(State(state): State<AppState>, caller: Caller) -> Response {
    web::ok(json!({"devices": of(&state.config()).listed(caller.device.as_deref())}))
}

/// Only a paired device mints one: the bridge key or a device key are the only callers since the web console went
/// (1.1; it was refused here, audit 11/11 BA-6). A device key that mints is noted as the new key's maker.
///
/// With `authority` (the QR phone's root for the copy kept with the account): the reply names the account key pinned,
/// which a bridge from before it (that ignores it and makes an ordinary key) never does; the apps keep no copy without
/// it (reserve 1, 17/12).
async fn mint(State(state): State<AppState>, caller: Caller, Json(body): Json<NewDevice>) -> ApiResult<Response> {
    let keys = of(&state.config());
    let pinned = body.authority.clone();
    let (id, key, gone) = tokio::task::spawn_blocking(move || {
        keys.issue(&body.name, caller.device.as_deref(), body.authority.as_deref(), body.ticket.as_deref())
    })
    .await
    .map_err(anyhow::Error::from)?
    .map_err(rejected)?;
    stop(&gone, &state.config());
    let mut reply = json!({"id":id,"key":key});
    if let Some(pinned) = pinned {
        reply["authority"] = json!(pinned);
    }
    Ok(web::ok(reply))
}

/// That device's key goes, and every key it made with it (`DeviceKeys::remove`). Its tunnels and archive downloads
/// stop only once the file is written: a 500 otherwise, every key still valid, the app tries again.
async fn removed(State(state): State<AppState>, Path(device): Path<String>, caller: Caller) -> ApiResult<Response> {
    let gone = of(&state.config()).remove_as(&device, caller.device.as_deref()).map_err(|exc| {
        if exc.kind() == std::io::ErrorKind::PermissionDenied {
            return HttpError::new(403, "protected key");
        }
        tracing::error!(exc = %exc, device = %device, "device keys not written");
        HttpError::new(500, "the device can't be removed right now (this computer's disk?)")
    })?;
    if gone.is_empty() {
        return Err(HttpError::new(404, "no such device"));
    }
    if gone.len() > 1 {
        tracing::info!(device = %device, made = gone.len() - 1, "device key removed with the keys it made");
    }
    for id in &gone {
        // what it was being sent of the person's archive stops at once (data_export.rs; review 27/11, R3)
        crate::data_export::device_removed(&state.config(), id);
        // its phone's open tunnel too (phone_exit: the key it came in with is gone)
        crate::phone_exit::close_tunnels(Some(id));
    }
    Ok(web::ok(json!({"ok": true})))
}

#[derive(Deserialize)]
struct ChangeCopy {
    successor: String,
    ticket: Option<String>,
}

impl Validate for ChangeCopy {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_min_len(errors, "successor", Some(&self.successor), 64);
        check_max_len(errors, "successor", Some(&self.successor), 64);
    }
}

async fn rotate_copy(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<ChangeCopy>,
) -> ApiResult<Response> {
    let old = caller.device.ok_or_else(|| HttpError::new(403, "account key required"))?;
    if !body.successor.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(HttpError::new(400, "invalid successor"));
    }
    let (id, gone) = of(&state.config())
        .change_copy(&old, Some(&body.successor), body.ticket.as_deref().unwrap_or_default())
        .map_err(rejected)?;
    stop(&gone, &state.config());
    Ok(web::ok(json!({"id": id})))
}

#[derive(Deserialize)]
struct DropCopy {
    ticket: String,
}
impl Validate for DropCopy {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_max_len(errors, "ticket", Some(&self.ticket), 32768);
    }
}
async fn drop_copy(State(state): State<AppState>, caller: Caller, Json(body): Json<DropCopy>) -> ApiResult<Response> {
    let old = caller.device.ok_or_else(|| HttpError::new(403, "account key required"))?;
    let (_, gone) = of(&state.config()).change_copy(&old, None, &body.ticket).map_err(rejected)?;
    stop(&gone, &state.config());
    Ok(web::ok(json!({"ok":true})))
}

/// `device_keys_router()` (mounted under /v1 with the bridge key).
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/device-keys/drop-copy", axum::routing::post(drop_copy))
        .route("/device-keys/rotate-copy", axum::routing::post(rotate_copy))
        .route("/device-keys", get(listed).post(mint))
        .route("/device-keys/{device}", delete(removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_key_matches_and_is_seen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-keys.json");
        let key = "k".repeat(43);
        std::fs::write(
            &path,
            format!(
                "[{{\"id\": \"abc\", \"name\": \"iPad\", \"hash\": \"{}\", \"created\": 1, \"seen\": null}}]",
                hash(&key)
            ),
        )
        .unwrap();
        let keys = DeviceKeys::new(path.clone());
        assert_eq!(keys.match_key(Some(&key)).as_deref(), Some("abc"));
        assert_eq!(keys.match_key(Some("nope")), None);
        assert_eq!(keys.match_key(None), None);
        let rows: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(rows[0]["seen"].as_f64().unwrap() > 0.0);
    }

    /// Alex 04/12, choice (b): a key removed takes every key it made, and the ones those made; a key made with the
    /// bridge key (no maker) and one of before stay.
    #[test]
    fn a_key_removed_takes_the_keys_it_made_and_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-keys.json");
        // one of before 1.2.1: no maker noted
        std::fs::write(
            &path,
            format!(
                "[{{\"id\": \"old\", \"name\": \"iPad\", \"hash\": \"{}\", \"created\": 1, \"seen\": null}}]",
                hash("o")
            ),
        )
        .unwrap();
        let keys = DeviceKeys::new(path.clone());
        let (mac, _) = keys.mint("Mac de Camille [device-2]", None).unwrap();
        let (spare, _) = keys.mint("iPhone", Some(&mac)).unwrap();
        let (spare2, _) = keys.mint("iPad [device-3]", Some(&spare)).unwrap();
        let (ipad, _) = keys.mint("iPad [device-3]", None).unwrap();
        let (by_old, _) = keys.mint("Pixel", Some("old")).unwrap();
        let rows: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rows[1].get("made_by"), None, "made with the bridge key: no maker");
        assert_eq!(rows[2]["made_by"], json!(mac));

        assert_eq!(keys.remove(&mac).unwrap(), vec![mac.clone(), spare.clone(), spare2.clone()]);
        let left: Vec<String> = keys.listed(None).iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(left, vec!["old".to_string(), ipad.clone(), by_old.clone()]);
        assert_eq!(keys.remove(&mac).unwrap(), Vec::<String>::new(), "gone already: no such device");
        assert_eq!(keys.remove(&ipad).unwrap(), vec![ipad], "it made nothing: only itself");
        assert_eq!(
            keys.remove("old").unwrap(),
            vec!["old".to_string(), by_old],
            "one of before takes what it made since"
        );
        assert_eq!(keys.listed(None), Vec::<Dict>::new());
    }

    /// A key removed while it asks for one makes nothing: what it made would outlive it.
    #[test]
    fn a_key_removed_meanwhile_makes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let keys = DeviceKeys::new(dir.path().join("device-keys.json"));
        let (mac, _) = keys.mint("Mac", None).unwrap();
        keys.remove(&mac).unwrap();
        assert!(keys.mint("iPhone", Some(&mac)).unwrap_err().is::<MakerGone>());
        assert_eq!(keys.listed(None), Vec::<Dict>::new());
    }

    /// The same as an HTTP answer: 401, not the 409 of too many devices. Through the route's error mapping:
    /// over the real server the key would have to go between the auth's read and the mint's, which nothing can order.
    #[tokio::test]
    async fn a_key_removed_meanwhile_is_answered_401() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-keys.json");
        let keys = DeviceKeys::new(path.clone());
        let (mac, _) = keys.mint("Mac", None).unwrap();
        keys.remove(&mac).unwrap();
        let refused = rejected(keys.issue("iPhone", Some(&mac), None, None).unwrap_err());
        assert_eq!(refused.status.as_u16(), 401);
        assert_eq!(keys.listed(None), Vec::<Dict>::new());
    }

    /// The file can't be written (here: a folder where its temporary file goes; a full disk, a read-only one): nothing
    /// is said to have gone, every key stays valid, a mint is a 500 (not the 409 of too many devices).
    #[tokio::test]
    async fn a_file_not_written_is_never_a_success() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-keys.json");
        let keys = DeviceKeys::new(path.clone());
        let (mac, mac_key) = keys.mint("Mac", None).unwrap();
        let (spare, spare_key) = keys.mint("iPhone", Some(&mac)).unwrap();
        std::fs::create_dir(path.with_extension("tmp")).unwrap();
        assert!(keys.remove(&mac).is_err());
        assert!(keys.clear().is_err());
        assert_eq!(keys.match_key(Some(&mac_key)), Some(mac.clone()));
        assert_eq!(keys.match_key(Some(&spare_key)), Some(spare));
        assert!(keys.mint("iPad", None).unwrap_err().is::<std::io::Error>());
        let refused = rejected(keys.issue("iPad", None, None, None).unwrap_err());
        assert_eq!(refused.status.as_u16(), 500);
        assert_eq!(keys.listed(None).len(), 2);
    }

    /// Review 17/12 of eeeb370e0: a key that went (removed, its children with it, or every key at a reopen) is known
    /// as retired for a year, the last 200; a key never made is not.
    #[test]
    fn keys_that_went_are_retired_for_a_year() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let at = Arc::new(AtomicU64::new(1_000_000));
        let clock_at = at.clone();
        let keys = DeviceKeys {
            path: dir.path().join("device-keys.json"),
            clock: Arc::new(move || clock_at.load(Ordering::SeqCst) as f64),
        };
        let (mac, mac_key) = keys.mint("Mac", None).unwrap();
        let (_, child_key) = keys.mint("iPhone", Some(&mac)).unwrap();
        let (_, ipad_key) = keys.mint("iPad", None).unwrap();
        assert!(!keys.was_retired(Some(&mac_key)) && !keys.was_retired(Some("never made")) && !keys.was_retired(None));
        keys.remove(&mac).unwrap();
        assert!(keys.was_retired(Some(&mac_key)) && keys.was_retired(Some(&child_key)));
        assert!(!keys.was_retired(Some(&ipad_key)));
        assert_eq!(keys.match_key(Some(&mac_key)), None);
        keys.clear().unwrap();
        assert!(keys.was_retired(Some(&ipad_key)));
        keys.retire_key("old bridge key");
        assert!(keys.was_retired(Some("old bridge key")));
        let path = dir.path().join("retired-keys.json");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&mac_key) && !text.contains("old bridge key"), "only hashes");
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // a year on: forgotten
        at.fetch_add((RETIRED_DAYS * 86400.0) as u64, Ordering::SeqCst);
        assert!(!keys.was_retired(Some(&ipad_key)) && !keys.was_retired(Some("old bridge key")));
        // the last 200 only
        for n in 0..RETIRED_KEPT + 5 {
            keys.retire_key(&format!("key {n}"));
        }
        assert!(!keys.was_retired(Some("key 0")) && keys.was_retired(Some(&format!("key {}", RETIRED_KEPT + 4))));
        let rows: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), RETIRED_KEPT);
    }

    /// Written: nothing left of the temporary file, the file chmod 600.
    #[test]
    fn a_write_leaves_only_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("device-keys.json");
        let keys = DeviceKeys::new(path.clone());
        keys.mint("Mac", None).unwrap();
        assert!(!path.with_extension("tmp").exists());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
