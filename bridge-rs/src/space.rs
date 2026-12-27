//! The key service's half (Kerfy Studio's, keys-rs, at another provider than the servers), for a place whose vault's
//! keys are sealed (sealed_keys.rs): asked for with the place's own token, given to its server's address only.
//!
//! The place's own disk is encrypted beneath this program, by its server's root (installer/cloud/place-disk.py): the
//! bridge starts once it is open, and while it isn't, root's locked door answers in its place (`/health` says
//! `"space": "locked"`, everything else 423).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::py;

pub const DIR_ENV: &str = "BIPAGENTS_SPACE_DIR";
/// Tests only: a sealed vault's key kept in a folder that is not in memory is refused unless this is set.
pub const FAKE_ENV: &str = "BIPAGENTS_SPACE_FAKE";
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;
const SHARE_LEN: usize = 32;
/// Waits between tries to reach the key service while locked (then every five minutes).
pub(crate) const BACKOFF: [u64; 6] = [5, 10, 20, 40, 80, 160];
pub(crate) const BACKOFF_MAX: u64 = 300;

/// Where the place keeps its half and the key service's settings.
pub fn default_dir() -> PathBuf {
    match std::env::var(DIR_ENV) {
        Ok(d) if !d.is_empty() => PathBuf::from(py::expand(&d)),
        _ => PathBuf::from(py::expanduser("~/.local/share/bipagents/space")),
    }
}

/// Where the other share is, and how this place proves itself: its own key-service token (from its setup's
/// vault_keys.token; never the backups' token) and, the first time, the guichet's signed grant for it.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct KeyService {
    pub url: String,
    pub token: String,
    pub grant: Option<String>,
    pub signature: Option<String>,
}

impl std::fmt::Debug for KeyService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyService").field("url", &self.url).finish_non_exhaustive()
    }
}

pub fn new_share() -> Zeroizing<Vec<u8>> {
    let mut share = Zeroizing::new(vec![0u8; SHARE_LEN]);
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, share.as_mut_slice());
    share
}

// -- the other share -------------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    /// No answer (network, the service down): tried again.
    #[error("key service unreachable: {0}")]
    Unreachable(String),
    /// The service said no (stopped for this place, another address, too many tries): tried again, more slowly.
    #[error("key service refused: {0}")]
    Refused(String),
}

#[async_trait::async_trait]
pub trait ShareSource: Send + Sync {
    async fn share(&self) -> Result<Zeroizing<Vec<u8>>, ShareError>;
}

/// Kerfy's key service (keys-rs/): `POST {url}/v1/share` with the place's key-service token, the grant the first
/// time.
pub struct HttpShare {
    pub service: KeyService,
    pub client: reqwest::Client,
}

impl HttpShare {
    pub fn new(service: KeyService) -> Result<HttpShare> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .https_only(!service.url.starts_with("http://127.0.0.1") && !service.url.starts_with("http://localhost"))
            .build()?;
        Ok(HttpShare { service, client })
    }
}

#[async_trait::async_trait]
impl ShareSource for HttpShare {
    async fn share(&self) -> Result<Zeroizing<Vec<u8>>, ShareError> {
        let url = format!("{}/v1/share", self.service.url.trim_end_matches('/'));
        let body = json!({"grant": self.service.grant, "signature": self.service.signature});
        let response = self
            .client
            .post(&url)
            .bearer_auth(&self.service.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| ShareError::Unreachable(e.without_url().to_string()))?;
        let status = response.status();
        let text =
            Zeroizing::new(response.text().await.map_err(|e| ShareError::Unreachable(e.without_url().to_string()))?);
        if status.is_server_error() {
            return Err(ShareError::Unreachable(format!("HTTP {}", status.as_u16())));
        }
        let data: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !status.is_success() {
            let detail = data.get("detail").and_then(Value::as_str).unwrap_or("no reason given");
            return Err(ShareError::Refused(format!("HTTP {}: {detail}", status.as_u16())));
        }
        let share = data
            .get("share")
            .and_then(Value::as_str)
            .and_then(|s| B64.decode(s).ok())
            .filter(|s| s.len() == SHARE_LEN)
            .ok_or_else(|| ShareError::Refused("the answer holds no share".into()))?;
        Ok(Zeroizing::new(share))
    }
}

/// The place's state for /health: « on » when its home is a disk encrypted at rest, else « off ».
pub fn health_state() -> &'static str {
    let home = py::expanduser("~");
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let on = mounts.lines().any(|line| {
        line.split(' ').nth(4) == Some(home.as_str())
            && line.split(" - ").nth(1).is_some_and(|rest| rest.contains(" /dev/mapper/bipagents_"))
    });
    if on {
        "on"
    } else {
        "off"
    }
}
