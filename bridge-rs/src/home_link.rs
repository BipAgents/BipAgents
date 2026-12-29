//! A linked home only calls out. The one-time registration credential is exchanged for a
//! bearer generated here. It never gives the bridge the phone's account session.
use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::{extract::State, response::Response, routing::post, Router};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::auth::Caller;
use crate::cloud_setup::{self, Challenges, Claim, CLAIM_CONTEXT, SETUP_CONTEXT};
use crate::web::{self, ApiResult, HttpError, JsonObject};
use crate::{device_keys, lan, py};

static SYNC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static REGISTERED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static LIVE: LazyLock<Mutex<Option<(PathBuf, Instant)>>> = LazyLock::new(Default::default);

/// Never accept yesterday's membership after a restart or an extended outage.
pub fn fresh(path: &Path) -> bool {
    LIVE.lock().unwrap().as_ref().is_some_and(|(file, at)| file == path && at.elapsed() < Duration::from_secs(150))
}

/// Only a missing entry proves that local execution is allowed. An unfinished
/// registration, a dangling symlink or a metadata error must all fail closed.
pub(crate) fn requires_sandbox(data_dir: &Path) -> bool {
    !matches!(data_dir.join("home-link").symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

static LINKING: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Wake active host commands immediately on registration. Also catch changes
/// made by another process, including a failed or partial write.
pub(crate) async fn wait_for_link(data_dir: &Path) {
    loop {
        let notified = LINKING.notified();
        if requires_sandbox(data_dir) {
            return;
        }
        tokio::select! {
            _ = notified => {},
            _ = tokio::time::sleep(Duration::from_millis(250)) => {},
        }
    }
}

fn credential(state: &AppState) -> PathBuf {
    PathBuf::from(state.config().data_dir()).join("home-link")
}

fn unavailable() -> HttpError {
    HttpError::new(503, "account unavailable")
}
fn missing() -> HttpError {
    HttpError::new(404, "not linked")
}

fn endpoint() -> String {
    #[cfg(debug_assertions)]
    if let Ok(port) = std::env::var("BIP_TEST_HOME_GUICHET_PORT").unwrap_or_default().parse::<u16>() {
        return format!("http://127.0.0.1:{port}/v1/home/beat");
    }
    format!("{}/v1/home/beat", crate::templates::DEFAULT_GUICHET)
}

fn prune(state: &AppState, active: &[Value]) -> anyhow::Result<()> {
    let keys = device_keys::of(&state.config());
    for (device, id) in keys.account_keys() {
        if !active.iter().any(|d| d == &device) {
            for gone in keys.remove_with(&id, Some(state))? {
                crate::data_export::device_removed(&state.config(), &gone);
                crate::phone_exit::close_tunnels(Some(&gone));
            }
        }
    }
    Ok(())
}

fn incomplete(link: &Value, qr: &str) -> bool {
    link["former"] == hex::encode(Sha256::digest(qr)) || !link["token"].is_string()
}

fn read_link(state: &AppState) -> ApiResult<Value> {
    let data = std::fs::read(credential(state)).map_err(|_| missing())?;
    let link: Value = serde_json::from_slice(&data).map_err(|_| missing())?;
    // The configuration rename is the commit point. A crash before it must never enable polling.
    if incomplete(&link, &state.config().bridge_key) {
        return Err(missing());
    }
    Ok(link)
}

fn cut(state: &AppState) -> ApiResult<()> {
    *LIVE.lock().unwrap() = None;
    device_keys::of(&state.config()).detach_qr().map_err(anyhow::Error::from)?;
    prune(state, &[])?;
    std::fs::remove_file(credential(state)).map_err(anyhow::Error::from)?;
    Ok(())
}

async fn send(bearer: &str, body: Value) -> ApiResult<Value> {
    let timeout = if body.get("token").is_some() { 4 } else { 8 };
    let reply = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| unavailable())?
        .post(endpoint())
        .bearer_auth(bearer)
        .json(&body)
        .timeout(Duration::from_secs(timeout))
        .send()
        .await
        .map_err(|_| unavailable())?;
    if !reply.status().is_success() {
        return Err(HttpError::new(reply.status().as_u16(), "account pairing unavailable"));
    }
    reply.json().await.map_err(|_| unavailable())
}

async fn beat(state: &AppState, body: Value) -> ApiResult<Value> {
    let link = read_link(state)?;
    let out = match send(link["token"].as_str().ok_or_else(missing)?, body).await {
        Err(e) if e.status == 401 => {
            cut(state)?;
            return Err(missing());
        }
        other => other?,
    };
    let active = out["active"].as_array().ok_or_else(unavailable)?;
    prune(state, active)?;
    *LIVE.lock().unwrap() = Some((device_keys::of(&state.config()).path, Instant::now()));
    Ok(out)
}

pub async fn poll(state: AppState) {
    {
        let _guard = SYNC.lock().await;
        // A crash before the configuration rename left the original QR in service.
        // Never let an unrelated later key change activate that unfinished link.
        let path = credential(&state);
        if let Ok(bytes) = std::fs::read(&path) {
            let link: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            // Only roll back a known, uncommitted registration. Keep unreadable
            // state in place so a restart cannot silently restore expert mode.
            if link["former"] == hex::encode(Sha256::digest(&state.config().bridge_key)) && link["token"].is_string() {
                let keys = device_keys::of(&state.config());
                if let Some(id) = link["local"].as_str().filter(|id| keys.is_local_qr(id)) {
                    let _ = keys.remove(id);
                }
                if std::fs::remove_file(path).is_err() {
                    tracing::warn!("could not remove incomplete home registration");
                }
            }
        }
    }
    loop {
        if credential(&state).exists() {
            let _guard = SYNC.lock().await;
            let config = state.config();
            let door = json!({"bridgeURL":config.public_url,"lan":lan::lan_info(&config)});
            let _ = beat(&state, door).await;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(60)) => {},
            _ = REGISTERED.notified() => {},
        }
    }
}

fn issue(state: &AppState, grant: &Value) -> ApiResult<Response> {
    let device = grant["device"].as_str().ok_or_else(unavailable)?;
    let name = grant["name"].as_str().ok_or_else(unavailable)?;
    // beat already pruned devices that left the account. This one is only rotating its key.
    let config = state.config();
    let (id, key) = device_keys::of(&config).mint_for(name, None, Some(device), None)?;
    state.desktop_tickets.revoke(Some(std::slice::from_ref(&id)));
    crate::data_export::device_removed(&config, &id);
    crate::phone_exit::close_tunnels(Some(&id));
    Ok(web::ok(
        json!({"bridgeURL":config.public_url,"bridgeKey":key,"fingerprint":lan::fingerprint(&config).unwrap_or_default(),"agents":[],"reopened":true}),
    ))
}

async fn link(
    State(state): State<AppState>,
    caller: Caller,
    headers: axum::http::HeaderMap,
    JsonObject(body): JsonObject,
) -> ApiResult<Response> {
    let _guard = SYNC.lock().await;
    let config = state.config();
    if config.cloud
        || config.setup_file.is_some()
        || caller.device.is_some()
        || !crate::auth::key_matches(&config.bridge_key, crate::auth::bearer_of(&headers).as_deref())
    {
        return Err(HttpError::new(403, "scan the install QR code"));
    }
    let path = credential(&state);
    if path.exists() {
        if read_link(&state).is_ok() {
            return Err(HttpError::new(409, "already linked"));
        }
        // An interrupted registration that never changed the QR.
        cut(&state)?;
    }
    let once = body.get("once").and_then(Value::as_str).filter(|v| v.len() == 43).ok_or_else(missing)?;
    let keys = device_keys::of(&config);
    if keys.listed(None).len() >= device_keys::MAX_DEVICES {
        return Err(HttpError::new(409, "too many devices: remove one first"));
    }
    let source = Path::new(config.source_path.as_deref().ok_or_else(unavailable)?);
    let probe = |file: &Path| -> std::io::Result<()> {
        let temp = file.with_extension(format!("{}.probe", py::token_hex(8)));
        std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&temp)?;
        std::fs::remove_file(temp)
    };
    if !source.is_file() || (keys.path.exists() && !keys.path.is_file()) {
        return Err(unavailable());
    }
    probe(source).and_then(|_| probe(&path)).map_err(anyhow::Error::from)?;
    let token = py::token_urlsafe(32);
    let input = json!({"token":token,"bridgeURL":config.public_url,"lan":lan::lan_info(&config)});
    let grant = match send(once, input).await {
        Ok(out) => out,
        Err(e) if e.status == 401 => {
            return Err(HttpError::with_code(409, "registration code expired", "home_code_expired"));
        }
        Err(e) => {
            if e.status.is_server_error() {
                forget(token);
            }
            return Err(e);
        }
    };
    let mut created = None;
    let mut commit = || -> ApiResult<String> {
        let name = grant["name"].as_str().ok_or_else(unavailable)?;
        let device = grant["device"].as_str().ok_or_else(unavailable)?;
        let account = grant["account"].as_str().ok_or_else(unavailable)?;
        let (id, key) = keys.mint_for(name, None, Some(device), Some(&config.bridge_key))?;
        let record = json!({"token":token, "account":account, "local":id,
            "former":hex::encode(Sha256::digest(&config.bridge_key))});
        created = Some(id);
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .map_err(anyhow::Error::from)?;
        LINKING.notify_waiters();
        file.write_all(record.to_string().as_bytes()).and_then(|_| file.sync_all()).map_err(anyhow::Error::from)?;
        // Last fallible operation. update_source atomically renames the new configuration.
        cloud_setup::rotate_bridge_key(&state)?;
        Ok(key)
    };
    let key = match commit() {
        Ok(key) => key,
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            if let Some(id) = created {
                let _ = keys.remove(&id);
            }
            forget(token);
            return Err(e);
        }
    };
    if let Err(exc) = state.store.own_devices(created.as_deref().unwrap_or_default()) {
        tracing::warn!(exc = %format!("{exc:#}"), "the phones' pushes say the old key until they register again");
    }
    // Confirm with the new bearer immediately, without delaying the phone's local key.
    REGISTERED.notify_one();
    Ok(web::ok(json!({"bridgeKey":key})))
}

/// Linking imposes the sandbox ([`requires_sandbox`]), refuses some working folders and renews the bridge key, which
/// signs the cards that wait: the apps link without a question only when no agent changes and no card would be lost.
async fn links_quietly(config: &crate::config::Config) -> bool {
    if config.hermes.expert_unsandboxed || !crate::held_approvals::pending_items(config, None).is_empty() {
        return false;
    }
    for agent in config.agents.values() {
        if crate::agents_admin::runs_on_host(config, agent).await
            || (crate::agent_runtime::is_enabled(Some(config), &agent.name)
                && !crate::agent_runtime::profile::load_profile(config, agent).workspace_once_linked())
        {
            return false;
        }
    }
    true
}

// Local removal never waits for the Internet. This bearer can only remove its own registration.
fn forget(token: String) {
    tokio::spawn(async move {
        let _ = send(&token, json!({"unlink":true})).await;
    });
}

async fn local(
    State(state): State<AppState>,
    caller: Caller,
    headers: axum::http::HeaderMap,
    method: axum::http::Method,
) -> ApiResult<Response> {
    let guard = SYNC.lock().await;
    let config = state.config();
    let root = crate::auth::key_matches(&config.bridge_key, crate::auth::bearer_of(&headers).as_deref());
    if config.cloud
        || config.setup_file.is_some()
        || !(root || caller.device.is_some_and(|id| device_keys::of(&config).is_local_qr(&id)))
    {
        return Err(HttpError::new(403, "scan the install QR code"));
    }
    // An empty or damaged file imposes the sandbox too: shown as linked, without an account, so it can be removed.
    let linked = requires_sandbox(Path::new(&config.data_dir()));
    let link = read_link(&state).unwrap_or_default();
    if method != axum::http::Method::DELETE {
        if linked {
            return Ok(web::ok(json!({"linked":true,"account":link["account"]})));
        }
        drop(guard); // the sandbox may take a moment to answer: never ahead of the poll
        return Ok(web::ok(json!({"linked":false,"quiet":root && links_quietly(&config).await})));
    }
    if linked {
        cut(&state)?;
        if let Some(token) = link["token"].as_str() {
            forget(token.into());
        }
    }
    Ok(web::ok(json!({"linked":false})))
}

pub fn router() -> Router<AppState> {
    Router::new().route("/device-keys/account", post(link).get(local).delete(local))
}

pub async fn setup(state: &AppState, challenges: &Challenges, nonce: &str) -> ApiResult<Response> {
    if nonce.len() != 32 || !credential(state).exists() {
        return Err(missing());
    }
    // Anonymous requests must never queue ahead of the scheduled poll.
    static SETUP: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let _slot = SETUP.try_acquire().map_err(|_| HttpError::new(429, "pairing busy"))?;
    let _guard = SYNC.lock().await;
    let grant = beat(state, json!({"nonce":nonce})).await?;
    let secret = grant["pair"].as_str().and_then(cloud_setup::decode_pair).ok_or_else(missing)?;
    let challenge = format!("{nonce}{}", challenges.issue());
    let fp = lan::fingerprint(&state.config()).unwrap_or_default();
    Ok(web::ok(json!({"state":"ready","fingerprint":fp,"challenge":challenge,
        "proof":cloud_setup::proof(&secret,&[SETUP_CONTEXT,nonce,&fp,&challenge])})))
}

pub async fn claim(state: &AppState, challenges: &Challenges, body: Claim) -> ApiResult<Response> {
    let _guard = SYNC.lock().await;
    if body.challenge.len() != 64
        || !body.challenge.bytes().all(|b| b.is_ascii_hexdigit())
        || !challenges.take(&body.challenge[32..])
    {
        return Err(missing());
    }
    let nonce = &body.challenge[..32];
    let grant = beat(state, json!({"nonce":nonce})).await?;
    let secret = grant["pair"].as_str().and_then(cloud_setup::decode_pair).ok_or_else(missing)?;
    let expected = cloud_setup::proof(&secret, &[CLAIM_CONTEXT, &body.challenge, &body.request]);
    if !crate::auth::constant_time_eq(expected.as_bytes(), body.mac.as_bytes())
        || !serde_json::from_str::<Value>(&body.request).is_ok_and(|v| v["reopen"].is_object())
    {
        return Err(HttpError::new(401, "wrong pairing proof"));
    }
    let live = beat(state, json!({"nonce":nonce,"claimed":true})).await?;
    issue(state, &live)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relinking_keeps_notifications_until_the_account_device_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::notebook::tests_config(dir.path());
        let keys = device_keys::of(&config);
        let app = crate::app::create_app(config, crate::app::AppOptions { start_background: false }).unwrap();
        let state = &app.state;
        let (id, old) = keys.mint_for("Phone", None, Some("phone"), None).unwrap();
        state.store.register_device("token", "sandbox", &[], None, Some(&id)).unwrap();
        let grant = json!({"active":["phone"], "device":"phone", "name":"Phone"});
        prune(state, grant["active"].as_array().unwrap()).unwrap();
        issue(state, &grant).unwrap();
        assert!(keys.was_retired(Some(&old)));
        assert_eq!(keys.account_keys(), vec![("phone".into(), id.clone())]);
        assert!(state.store.get_device("token").await.unwrap().is_some());
        let caller = Caller { device: Some(id) };
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("authorization", format!("Bearer {old}").parse().unwrap());
        assert!(device_keys::registration_guard(state, &caller, &headers).is_err());
        prune(state, &[]).unwrap();
        assert!(state.store.get_device("token").await.unwrap().is_none());
        app.shutdown().await;
    }

    /// The sandbox a link imposes would change the agents of an install in expert mode, or one that runs on the computer.
    #[tokio::test]
    async fn a_computer_links_quietly_only_when_no_agent_runs_outside_a_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::notebook::tests_config(dir.path());
        assert!(links_quietly(&config).await);
        config.agents.insert("vie".into(), Default::default());
        assert!(!links_quietly(&config).await, "on the computer itself");
        config.agents["vie"].sandboxed = true;
        assert!(links_quietly(&config).await);
        config.hermes.expert_unsandboxed = true;
        assert!(!links_quietly(&config).await, "expert mode");
    }

    /// The folder the person put in place of the agent's workspace: one a linked computer refuses is said before.
    #[tokio::test]
    async fn a_folder_the_link_refuses_is_not_quiet() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::notebook::tests_config(dir.path());
        config.hermes.rust_agent = true;
        let agent = crate::config::AgentConfig { name: "vie".into(), sandboxed: true, ..Default::default() };
        config.agents.insert("vie".into(), agent.clone());
        let folder = dir.path().join("hermes/profiles/vie");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        let theirs = tempfile::tempdir().unwrap();
        let link = dir.path().join("data/home-link");
        for (target, same) in [(theirs.path(), true), (dir.path(), false)] {
            let _ = std::fs::remove_file(folder.join("workspace"));
            std::os::unix::fs::symlink(target, folder.join("workspace")).unwrap();
            let works = || crate::agent_runtime::profile::load_profile(&config, &agent).workspace().is_ok();
            let quiet = links_quietly(&config).await;
            let before = works();
            std::fs::write(&link, "{}").unwrap();
            let after = works();
            std::fs::remove_file(&link).unwrap();
            assert_eq!((before, after, quiet), (true, same, same), "{target:?}");
        }
    }

    /// The new bridge key voids the cards that wait for the person: never linked over one.
    #[tokio::test]
    async fn a_waiting_card_is_not_quiet() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::notebook::tests_config(dir.path());
        config.agents.insert("vie".into(), crate::config::AgentConfig { name: "vie".into(), sandboxed: true, ..Default::default() });
        assert!(links_quietly(&config).await);
        let asked = json!({"command": "send the letter"}).as_object().unwrap().clone();
        let (card, _) = crate::held_approvals::hold(&config, "vie", "run_1", None, &asked, None, py::time_time() + 3600.0);
        assert!(!card.id.is_empty() && !links_quietly(&config).await);
        config.bridge_key = "the key a link makes".into();
        assert!(crate::held_approvals::pending_items(&config, None).is_empty(), "lost by the link");
    }

    #[test]
    fn only_a_committed_qr_rotation_activates_the_link() {
        let link = json!({"former":hex::encode(Sha256::digest("old")), "token":"test"});
        assert!(incomplete(&link, "old"));
        assert!(!incomplete(&link, "new"));
        assert!(incomplete(&Value::Null, "new"));
    }
}
