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

/// This install as one phone knows it, for the pushes sealed to it: the start of the SHA-256 of the key it holds here
/// (`owner`: its registration's, "" the bridge key). The phone makes it from its own key: nothing to learn, and no other
/// install can say it. None: a registration from before its owner was noted.
pub(crate) fn mark(config: &Config, owner: Option<&str>) -> Option<String> {
    let hash = match owner? {
        "" => hash(&config.bridge_key),
        id => of(config).read().iter().find(|r| r["id"] == *id)?["hash"].as_str()?.to_owned(),
    };
    hash.get(..16).map(str::to_owned)
}

static LOCK: Mutex<()> = Mutex::new(());

/// A slow request can pass authentication before a removal and finish after it. Check again
/// while holding the same lock used to revoke registrations.
pub(crate) fn registration_guard(
    state: &AppState,
    caller: &Caller,
    headers: &axum::http::HeaderMap,
) -> ApiResult<std::sync::MutexGuard<'static, ()>> {
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let config = state.config();
    let current = match &caller.device {
        // An account reconnect rotates the key but keeps the device and its registrations.
        Some(id) => crate::auth::bearer_of(headers).is_some_and(|key| {
            let wanted = hash(&key);
            of(&config).read().iter().any(|row| {
                row["id"] == *id
                    && row["hash"]
                        .as_str()
                        .is_some_and(|stored| crate::auth::constant_time_eq(stored.as_bytes(), wanted.as_bytes()))
            })
        }),
        None => crate::auth::key_matches(&config.bridge_key, crate::auth::bearer_of(headers).as_deref()),
    };
    if !current {
        return Err(HttpError::new(401, KEY_WITHDRAWN));
    }
    Ok(guard)
}

/// A reopen changes every key, including the bridge key.
pub(crate) fn forget_registrations(state: &AppState) -> anyhow::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    state.desktop_tickets.revoke(None);
    state.push.live.revoke(None);
    state.store.revoke_devices(None)
}

pub struct DeviceKeys {
    pub path: PathBuf,
    pub clock: Clock,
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

    /// A valid account key while the bridge cannot confirm membership. The app should retry, not sign out.
    pub fn waiting_for_account(&self, presented: Option<&str>) -> bool {
        let Some(key) = presented.filter(|k| !k.is_empty()) else { return false };
        if crate::home_link::fresh(&self.path) || !self.path.with_file_name("home-link").exists() {
            return false;
        }
        let wanted = hash(key);
        self.read().iter().any(|r| {
            r.contains_key("account_device")
                && !r.contains_key("local_qr")
                && r.get("hash")
                    .and_then(Value::as_str)
                    .is_some_and(|h| crate::auth::constant_time_eq(h.as_bytes(), wanted.as_bytes()))
        })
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
        if found.contains_key("account_device")
            && !found.contains_key("local_qr")
            && !crate::home_link::fresh(&self.path)
        {
            return None;
        }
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
        self.mint_for(name, by, None, None)
    }

    pub(crate) fn is_local_qr(&self, id: &str) -> bool {
        self.read().iter().any(|r| r.get("id").and_then(Value::as_str) == Some(id) && r.contains_key("local_qr"))
    }

    /// The scanning phone follows explicit device removals while linked, but remains local after unlink.
    pub(crate) fn detach_qr(&self) -> std::io::Result<()> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.read();
        let mut changed = false;
        for row in &mut rows {
            if row.contains_key("local_qr") {
                changed |= row.remove("account_device").is_some();
            }
        }
        if changed {
            self.write(&rows)?;
        }
        Ok(())
    }

    pub(crate) fn account_keys(&self) -> Vec<(String, String)> {
        self.read()
            .into_iter()
            .filter_map(|row| {
                Some((row.get("account_device")?.as_str()?.to_owned(), row.get("id")?.as_str()?.to_owned()))
            })
            .collect()
    }

    /// `qr`: the computer's key so far, which becomes this device's: every phone paired with that QR code keeps coming in
    /// until this device goes. The computer gets a new one (home_link::link).
    pub(crate) fn mint_for(
        &self,
        name: &str,
        by: Option<&str>,
        account: Option<&str>,
        qr: Option<&str>,
    ) -> anyhow::Result<(String, String)> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.read();
        if let Some(by) = by {
            if !rows.iter().any(|r| r.get("id") == Some(&json!(by)) && !r.contains_key("account_device")) {
                return Err(MakerGone.into());
            }
        }
        // Refresh an account device in place. Keeping its id also lets a later removal
        // revoke tokens registered before the refresh. Never the QR code's row: other phones may use its key.
        let previous = account.filter(|_| qr.is_none()).and_then(|account| {
            let index = rows.iter().position(|row| {
                row.get("account_device").and_then(Value::as_str) == Some(account) && !row.contains_key("local_qr")
            })?;
            Some(rows.remove(index))
        });
        let key = qr.map(str::to_owned).unwrap_or_else(|| crate::py::token_urlsafe(32));
        rows.retain(|row| row.get("hash") != Some(&json!(hash(&key)))); // a link cut short by a power cut
        if rows.len() >= MAX_DEVICES {
            anyhow::bail!("too many devices: remove one first");
        }
        let device =
            previous.as_ref().map(|row| crate::py::py_str(&row["id"])).unwrap_or_else(|| crate::py::token_hex(6));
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
        if let Some(device) = account {
            row.insert("account_device".into(), json!(device));
        }
        if qr.is_some() {
            row.insert("local_qr".into(), json!(true));
        }
        rows.push(row);
        self.write(&rows)?;
        if let Some(old) = previous {
            self.retire(vec![crate::py::py_str(&old["hash"])]);
        }
        Ok((device, key))
    }

    /// `device`'s key goes, and with it every key it made, and the ones those made in turn. The ids that went, that
    /// device's first; empty: no such device. Err: the file not written, every key still valid (nothing went).
    pub fn remove(&self, device: &str) -> std::io::Result<Vec<String>> {
        self.remove_with(device, None)
    }

    pub(crate) fn remove_with(&self, device: &str, state: Option<&AppState>) -> std::io::Result<Vec<String>> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let rows = self.read();
        let id_of = |r: &Dict| r.get("id").map(crate::py::py_str).unwrap_or_default();
        if !rows.iter().any(|r| id_of(r) == device) {
            return Ok(Vec::new());
        }
        let mut gone = vec![device.to_string()];
        loop {
            let made: Vec<String> = rows
                .iter()
                .filter(|r| !gone.contains(&id_of(r)))
                .filter(|r| r.get("made_by").and_then(Value::as_str).is_some_and(|by| gone.iter().any(|g| g == by)))
                .map(id_of)
                .collect();
            if made.is_empty() {
                break;
            }
            gone.extend(made);
        }
        let (left, went): (Vec<Dict>, Vec<Dict>) = rows.into_iter().partition(|r| !gone.contains(&id_of(r)));
        if let Some(state) = state {
            // If SQLite is unavailable, leave the keys in place so removal can be retried.
            state.store.revoke_devices(Some(&gone)).map_err(std::io::Error::other)?;
        }
        self.write(&left)?;
        if let Some(state) = state {
            state.desktop_tickets.revoke(Some(&gone));
            state.push.live.revoke(Some(&gone));
        }
        self.retire(went.iter().map(|r| r.get("hash").map(crate::py::py_str).unwrap_or_default()).collect());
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
async fn mint(State(state): State<AppState>, caller: Caller, Json(body): Json<NewDevice>) -> ApiResult<Response> {
    minted(of(&state.config()), body.name, caller.device).await
}

/// The answer to a mint: 401 for a maker removed meanwhile, 500 for a file not written (no key made), 409 for too
/// many devices.
async fn minted(keys: DeviceKeys, name: String, by: Option<String>) -> ApiResult<Response> {
    match tokio::task::spawn_blocking(move || keys.mint(&name, by.as_deref())).await.map_err(anyhow::Error::from)? {
        Ok((device, key)) => Ok(web::ok(json!({"id": device, "key": key}))),
        Err(exc) if exc.is::<MakerGone>() => Err(HttpError::new(401, "unauthorized")),
        Err(exc) if exc.is::<std::io::Error>() => {
            tracing::error!(exc = %exc, "device keys not written");
            Err(HttpError::new(500, "the key can't be made right now (this computer's disk?)"))
        }
        Err(exc) => Err(HttpError::new(409, exc.to_string())),
    }
}

/// That device's key goes, and every key it made with it (`DeviceKeys::remove`). Its tunnels and archive downloads
/// stop only once the file is written: a 500 otherwise, every key still valid, the app tries again.
async fn removed(State(state): State<AppState>, caller: Caller, Path(device): Path<String>) -> ApiResult<Response> {
    if caller.device.as_ref() == Some(&device) && of(&state.config()).is_local_qr(&device) {
        // a phone that leaves: others may use this QR code's key, so it no longer goes with that phone's place in the
        // account (prune). A phone taken off by another device never gets here: its key goes.
        of(&state.config()).detach_qr().map_err(anyhow::Error::from)?;
        return Ok(web::ok(json!({"ok": true})));
    }
    let gone = of(&state.config()).remove_with(&device, Some(&state)).map_err(|exc| {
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

/// `device_keys_router()` (mounted under /v1 with the bridge key).
pub fn router() -> Router<AppState> {
    Router::new().route("/device-keys", get(listed).post(mint)).route("/device-keys/{device}", delete(removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_keys_need_a_recent_beat_and_cannot_create_independent_keys() {
        let dir = tempfile::tempdir().unwrap();
        let keys = DeviceKeys::new(dir.path().join("device-keys.json"));
        let (id, key) = keys.mint_for("Tablet", None, Some("dev-2"), None).unwrap();
        let (_, other) = keys.mint("Tablet", None).unwrap();
        assert_eq!(keys.account_keys(), vec![("dev-2".into(), id.clone())]);
        assert!(keys.match_key(Some(&key)).is_none());
        assert!(keys.match_key(Some(&other)).is_some());
        assert!(keys.mint("copy", Some(&id)).is_err());
        std::fs::write(dir.path().join("home-link"), "test").unwrap();
        assert!(keys.waiting_for_account(Some(&key)));
        assert!(!keys.waiting_for_account(Some(&other)));
        keys.remove(&id).unwrap();
        assert!(!keys.waiting_for_account(Some(&key)));
        assert!(keys.was_retired(Some(&key)));
    }

    #[test]
    fn only_the_scanning_phone_keeps_local_access_offline() {
        let dir = tempfile::tempdir().unwrap();
        let keys = DeviceKeys::new(dir.path().join("device-keys.json"));
        let (id, qr) = keys.mint_for("Phone", None, Some("first"), Some("the QR key")).unwrap();
        let (other, key) = keys.mint_for("Phone", None, Some("second"), None).unwrap();
        std::fs::write(dir.path().join("home-link"), "test").unwrap();
        assert_eq!(keys.match_key(Some(&qr)), Some(id.clone()));
        assert!(keys.is_local_qr(&id) && !keys.is_local_qr(&other));
        assert!(!keys.waiting_for_account(Some(&qr)) && keys.waiting_for_account(Some(&key)));
        assert_eq!(keys.account_keys().len(), 2);
        keys.detach_qr().unwrap();
        assert_eq!(keys.account_keys(), vec![("second".into(), other)]);
        assert_eq!(keys.match_key(Some(&qr)), Some(id));
    }

    /// Alex 24/12: linking takes nobody's access away. The QR code's key becomes the first phone's: kept when that phone
    /// pairs again by the account, one row whatever was cut short, gone with that phone and only then.
    #[test]
    fn the_qr_key_becomes_the_first_phones_until_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let keys = DeviceKeys::new(dir.path().join("device-keys.json"));
        keys.mint_for("Phone", None, Some("other"), Some("qr")).unwrap();
        let (id, key) = keys.mint_for("Phone", None, Some("first"), Some("qr")).unwrap();
        assert_eq!((key.as_str(), keys.account_keys()), ("qr", vec![("first".into(), id.clone())]));
        let (second, _) = keys.mint_for("Phone", None, Some("first"), None).unwrap();
        assert_eq!(keys.match_key(Some("qr")), Some(id.clone()));
        assert!(!keys.was_retired(Some("qr")) && keys.is_local_qr(&id) && !keys.is_local_qr(&second));
        for (_, gone) in keys.account_keys() {
            keys.remove(&gone).unwrap();
        }
        assert!(keys.match_key(Some("qr")).is_none() && keys.was_retired(Some("qr")));
    }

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

    /// The same as an HTTP answer: 401, not the 409 of too many devices. Through the route's own answer (`minted`):
    /// over the real server the key would have to go between the auth's read and the mint's, which nothing can order.
    #[tokio::test]
    async fn a_key_removed_meanwhile_is_answered_401() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device-keys.json");
        let keys = DeviceKeys::new(path.clone());
        let (mac, _) = keys.mint("Mac", None).unwrap();
        keys.remove(&mac).unwrap();
        let refused = minted(DeviceKeys::new(path.clone()), "iPhone".into(), Some(mac)).await.unwrap_err();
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
        let refused = minted(DeviceKeys::new(path.clone()), "iPad".into(), None).await.unwrap_err();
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
