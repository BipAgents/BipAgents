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

fn hash(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

static LOCK: Mutex<()> = Mutex::new(());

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

    /// The whole file, on the disk when it returns Ok: the temporary file synced before it takes the file's place,
    /// the folder after (a power cut just after a 200 DELETE must not bring a removed key back). Kept here, not in
    /// `py::write_with_mode`, which many writes share that need no sync.
    fn write(&self, rows: &[Dict]) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let parent = self.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        std::fs::create_dir_all(parent)?;
        let tmp = self.path.with_extension("tmp");
        let text = crate::py::dumps(&Value::Array(rows.iter().cloned().map(Value::Object).collect()));
        let mut fh = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        fh.write_all(text.as_bytes())?;
        fh.sync_all()?;
        drop(fh);
        std::fs::rename(&tmp, &self.path)?;
        std::fs::File::open(parent)?.sync_all()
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
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.read();
        if let Some(by) = by {
            if !rows.iter().any(|r| r.get("id") == Some(&json!(by))) {
                return Err(MakerGone.into());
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
        rows.push(row);
        self.write(&rows)?;
        Ok((device, key))
    }

    /// The successor is already sealed in the account. Replace this root and
    /// reparent its children in one durable write, even at the device limit.
    /// Never promote a descendant to an independent root, even if named like one.
    fn rotate_copy(&self, caller: &str, successor: &str) -> anyhow::Result<String> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.read();
        let digest = hash(successor);
        if rows.iter().any(|r| r["hash"] == digest) {
            anyhow::bail!("key already in use");
        }
        let root = rows.iter_mut().find(|r| r["id"] == caller && !r.contains_key("made_by")
            && r.get("name").and_then(Value::as_str) == Some("Compte BipAgents")).ok_or(MakerGone)?;
        let id = crate::py::token_hex(6);
        root.insert("hash".into(), json!(digest));
        root.insert("id".into(), json!(id));
        root.insert("created".into(), json!((self.clock)()));
        root.insert("seen".into(), Value::Null);
        for row in &mut rows {
            if row.get("made_by").and_then(Value::as_str) == Some(caller) {
                row.insert("made_by".into(), json!(id));
            }
        }
        self.write(&rows)?;
        Ok(id)
    }

    /// `device`'s key goes, and with it every key it made, and the ones those made in turn. The ids that went, that
    /// device's first; empty: no such device. Err: the file not written, every key still valid (nothing went).
    pub fn remove(&self, device: &str) -> std::io::Result<Vec<String>> {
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
        let kept: Vec<Dict> = rows.into_iter().filter(|r| !gone.contains(&id_of(r))).collect();
        self.write(&kept)?;
        Ok(gone)
    }

    /// Every key goes. Err: the file not written, every key still valid.
    pub fn clear(&self) -> std::io::Result<()> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.write(&[])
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
async fn removed(State(state): State<AppState>, Path(device): Path<String>) -> ApiResult<Response> {
    let gone = of(&state.config()).remove(&device).map_err(|exc| {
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
}

impl Validate for ChangeCopy {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_min_len(errors, "successor", Some(&self.successor), 64);
        check_max_len(errors, "successor", Some(&self.successor), 64);
    }
}

async fn rotate_copy(State(state): State<AppState>, caller: Caller, Json(body): Json<ChangeCopy>) -> ApiResult<Response> {
    let old = caller.device.ok_or_else(|| HttpError::new(403, "account key required"))?;
    if !body.successor.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(HttpError::new(400, "invalid successor"));
    }
    let id = of(&state.config()).rotate_copy(&old, &body.successor).map_err(|e| {
        if e.is::<MakerGone>() { HttpError::new(403, "account root required") }
        else if e.is::<std::io::Error>() { HttpError::new(500, "device keys not written") }
        else { HttpError::new(409, "key already in use") }
    })?;
    crate::data_export::device_removed(&state.config(), &old);
    crate::phone_exit::close_tunnels(Some(&old));
    Ok(web::ok(json!({"id": id})))
}

/// `device_keys_router()` (mounted under /v1 with the bridge key).
pub fn router() -> Router<AppState> {
    Router::new().route("/device-keys/rotate-copy", axum::routing::post(rotate_copy)).route("/device-keys", get(listed).post(mint)).route("/device-keys/{device}", delete(removed))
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
