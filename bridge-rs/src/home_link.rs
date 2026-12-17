//! A linked home only calls out. The one-time registration credential is exchanged for a
//! bearer generated here. It never gives the bridge the phone's account session.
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
static LIVE: LazyLock<Mutex<Option<(PathBuf, Instant)>>> = LazyLock::new(Default::default);

/// Never accept yesterday's membership after a restart or an extended outage.
pub fn fresh(path: &Path) -> bool {
    LIVE.lock().unwrap().as_ref().is_some_and(|(file, at)| file == path && at.elapsed() < Duration::from_secs(150))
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

fn prune(state: &AppState, active: &[Value], replace: Option<&str>) -> anyhow::Result<()> {
    let keys = device_keys::of(&state.config());
    for (device, id) in keys.account_keys() {
        if Some(device.as_str()) == replace || !active.iter().any(|d| d == &device) {
            for gone in keys.remove(&id)? {
                crate::data_export::device_removed(&state.config(), &gone);
                crate::phone_exit::close_tunnels(Some(&gone));
            }
        }
    }
    Ok(())
}

async fn beat(state: &AppState, first: Option<&str>, body: Value) -> ApiResult<Value> {
    let path = credential(state);
    let bearer = match first {
        Some(once) => once.to_string(),
        None => std::fs::read_to_string(&path).map_err(|_| missing())?,
    };
    let reply = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| unavailable())?
        .post(endpoint())
        .bearer_auth(bearer)
        .json(&body)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|_| unavailable())?;
    if reply.status() == 401 && first.is_none() {
        *LIVE.lock().unwrap() = None;
        prune(state, &[], None)?;
        std::fs::remove_file(path).map_err(anyhow::Error::from)?;
        return Err(missing());
    }
    if !reply.status().is_success() {
        return Err(HttpError::new(reply.status().as_u16(), "account pairing unavailable"));
    }
    let out: Value = reply.json().await.map_err(|_| unavailable())?;
    let active = out["active"].as_array().ok_or_else(unavailable)?;
    prune(state, active, None)?;
    *LIVE.lock().unwrap() = Some((device_keys::of(&state.config()).path, Instant::now()));
    Ok(out)
}

pub async fn poll(state: AppState) {
    loop {
        if credential(&state).exists() {
            let _guard = SYNC.lock().await;
            let config = state.config();
            let door = json!({"bridgeURL":config.public_url,"lan":lan::lan_info(&config)});
            let _ = beat(&state, None, door).await;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

fn issue(state: &AppState, grant: &Value) -> ApiResult<Response> {
    let device = grant["device"].as_str().ok_or_else(unavailable)?;
    let name = grant["name"].as_str().ok_or_else(unavailable)?;
    prune(state, grant["active"].as_array().ok_or_else(unavailable)?, Some(device))?;
    let config = state.config();
    let (_, key) = device_keys::of(&config).mint_for(name, None, Some(device))?;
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
        return Err(HttpError::new(409, "already linked"));
    }
    let once = body.get("once").and_then(Value::as_str).filter(|v| v.len() == 43).ok_or_else(missing)?;
    let token = py::token_urlsafe(32);
    let input = json!({"token":token,"bridgeURL":config.public_url,"lan":lan::lan_info(&config)});
    let grant = beat(&state, Some(once), input).await?;
    let tmp = path.with_extension("tmp");
    let save = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&tmp)?;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(tmp, path)
    };
    save().map_err(anyhow::Error::from)?;
    // The scanning phone gets its own revocable key. The QR it scanned can no longer bypass removal.
    cloud_setup::rotate_bridge_key(&state)?;
    device_keys::of(&config).retire_key(&config.bridge_key);
    issue(&state, &grant)
}

pub fn router() -> Router<AppState> {
    Router::new().route("/device-keys/account", post(link))
}

pub async fn setup(state: &AppState, challenges: &Challenges, nonce: &str) -> ApiResult<Response> {
    if nonce.len() != 32 || !credential(state).exists() {
        return Err(missing());
    }
    let _guard = SYNC.lock().await;
    let grant = beat(state, None, json!({"nonce":nonce})).await?;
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
    let grant = beat(state, None, json!({"nonce":nonce})).await?;
    let secret = grant["pair"].as_str().and_then(cloud_setup::decode_pair).ok_or_else(missing)?;
    let expected = cloud_setup::proof(&secret, &[CLAIM_CONTEXT, &body.challenge, &body.request]);
    if !crate::auth::constant_time_eq(expected.as_bytes(), body.mac.as_bytes())
        || !serde_json::from_str::<Value>(&body.request).is_ok_and(|v| v["reopen"].is_object())
    {
        return Err(HttpError::new(401, "wrong pairing proof"));
    }
    let live = beat(state, None, json!({"nonce":nonce,"claimed":true})).await?;
    issue(state, &live)
}
