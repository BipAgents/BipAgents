//! Direct provider OAuth (PKCE & device-code) + automatic token refresh for OpenAI Codex,
//! Anthropic Claude, Google Gemini (consumer quota), and xAI (`xai-oauth`) — ZERO Nous Portal!
//!
//! Security & privacy invariants:
//! - Disabled on the all-included offer (`!model_choice::offered()` -> 404, `offer-model-fixed`).
//! - Persists tokens in Hermes-compatible `auth.json` (mode `0600`, atomic rename) so existing
//!   places migrate with zero re-login AND `outside_model.rs` / `limited_use.rs` automatically
//!   recognize consumer OAuth grants and keep Google Workspace data away from them.
//! - Secrets (access tokens, refresh tokens, PKCE verifiers) are never logged or returned to apps.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::agents_admin::{editable, profile_folder};
use crate::app::AppState;
use crate::model_choice;
use crate::web::{self, ApiResult, HttpError};

/// Specification of one direct provider OAuth flow (no Nous intermediary).
#[derive(Clone, Copy, Debug)]
pub struct OAuthProviderSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub authorize_url: &'static str,
    pub token_url: &'static str,
    pub client_id: &'static str,
    pub scope: &'static str,
    pub redirect_uri: &'static str,
    pub default_model: &'static str,
    pub base_url: &'static str,
}

/// Providers' OAuth endpoints.
/// IMPORTANT (legal/ToS compliance, Claude Step 3 #17): BipAgents NEVER embeds third-party products' OAuth
/// `client_id`s (Codex CLI, Claude Code, xai-cli). Every OAuth provider requires BipAgents' own registered
/// `client_id` supplied via request `client_id` or `BIPAGENTS_<PROVIDER>_OAUTH_CLIENT_ID`.
pub const OAUTH_PROVIDERS: [OAuthProviderSpec; 4] = [
    OAuthProviderSpec {
        id: "openai-codex",
        label: "OpenAI (OAuth)",
        authorize_url: "https://auth.openai.com/oauth/authorize",
        token_url: "https://auth.openai.com/oauth/token",
        client_id: "",
        scope: "openid profile email offline_access",
        redirect_uri: "http://localhost:1455/auth/callback",
        default_model: "gpt-5.3-codex",
        base_url: "https://chatgpt.com/backend-api/codex",
    },
    OAuthProviderSpec {
        id: "anthropic",
        label: "Anthropic (Claude OAuth)",
        authorize_url: "https://claude.ai/oauth/authorize",
        token_url: "https://console.anthropic.com/v1/oauth/token",
        client_id: "",
        scope: "org:create_api_key user:profile user:inference",
        redirect_uri: "https://console.anthropic.com/oauth/code/callback",
        default_model: "claude-sonnet-4-5",
        base_url: "https://api.anthropic.com/v1",
    },
    OAuthProviderSpec {
        id: "gemini-oauth",
        label: "Google Gemini (OAuth compte Google)",
        authorize_url: "https://accounts.google.com/o/oauth2/v2/auth",
        token_url: "https://oauth2.googleapis.com/token",
        client_id: "",
        scope: "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email",
        redirect_uri: "http://localhost:8085/oauth2callback",
        default_model: "gemini-2.5-pro",
        base_url: "https://cloudcode-pa.googleapis.com/v1internal",
    },
    OAuthProviderSpec {
        id: "xai-oauth",
        label: "xAI (OAuth)",
        authorize_url: "https://accounts.x.ai/oauth2/authorize",
        token_url: "https://accounts.x.ai/oauth2/token",
        client_id: "",
        scope: "openid profile offline_access",
        redirect_uri: "http://localhost:1456/callback",
        default_model: "grok-3",
        base_url: "https://api.x.ai/v1",
    },
];

fn env_client_id_for(canonical_id: &str) -> Option<String> {
    let var = match canonical_id {
        "openai-codex" => "BIPAGENTS_OPENAI_OAUTH_CLIENT_ID",
        "anthropic" => "BIPAGENTS_ANTHROPIC_OAUTH_CLIENT_ID",
        "gemini-oauth" => "BIPAGENTS_GEMINI_OAUTH_CLIENT_ID",
        "xai-oauth" => "BIPAGENTS_XAI_OAUTH_CLIENT_ID",
        _ => return None,
    };
    std::env::var(var).ok().filter(|s| !s.trim().is_empty())
}

pub fn provider_spec(id: &str) -> Option<&'static OAuthProviderSpec> {
    let low = id.trim().to_ascii_lowercase();
    let canonical = match low.as_str() {
        "openai" | "codex" | "openai-codex" => "openai-codex",
        "anthropic" | "claude" | "claude-oauth" => "anthropic",
        "gemini" | "gemini-oauth" | "solstice" | "solstice-oauth" => "gemini-oauth",
        "xai" | "xai-oauth" | "xai_oauth" => "xai-oauth",
        _ => return None,
    };
    OAUTH_PROVIDERS.iter().find(|p| p.id == canonical)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredOAuthGrant {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub auth_type: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone)]
struct PendingPkceFlow {
    agent: String,
    provider: String,
    verifier: String,
    state: String,
    client_id: String,
    redirect_uri: String,
    created_at: u64,
}

static PENDING_FLOWS: LazyLock<Mutex<HashMap<String, PendingPkceFlow>>> = LazyLock::new(Default::default);

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn random_urlsafe(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&buf)
}

pub fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn auth_json_path(dir: &Path) -> PathBuf {
    dir.join("auth.json")
}

fn read_auth_doc(dir: &Path) -> Value {
    let path = auth_json_path(dir);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({"providers": {}, "credential_pool": {}}))
}

fn write_auth_doc(dir: &Path, doc: &Value) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = auth_json_path(dir);
    let tmp = dir.join("auth.json.tmp");
    let text = serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?;
    crate::py::write_with_mode(&tmp.to_string_lossy(), text.as_bytes(), 0o600).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// Saves an OAuth grant in Hermes-compatible `auth.json` (mode `0600`) AND records `auth_type: "oauth"`
/// in `credential_pool` so `outside_model.rs::anthropic_oauth_rows` and Google Limited Use guards detect it!
pub fn save_oauth_grant(dir: &Path, provider: &str, grant: &StoredOAuthGrant) -> Result<(), String> {
    let mut doc = read_auth_doc(dir);
    let obj = doc.as_object_mut().ok_or("invalid auth.json")?;
    let providers = obj
        .entry("providers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("invalid providers map")?;
    providers.insert(provider.to_string(), serde_json::to_value(grant).map_err(|e| e.to_string())?);

    // Also mirror into `credential_pool.<provider>` so `outside_model.rs` always sees `auth_type: "oauth"`.
    let pool = obj
        .entry("credential_pool")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("invalid credential_pool")?;
    pool.insert(
        provider.to_string(),
        json!([{
            "auth_type": "oauth",
            "source": if grant.source.is_empty() { "bipagents_pkce" } else { grant.source.as_str() },
            "access_token": grant.access_token,
            "refresh_token": grant.refresh_token,
            "expires_at": grant.expires_at,
        }]),
    );
    write_auth_doc(dir, &doc)
}

pub fn remove_oauth_grant(dir: &Path, provider: &str) -> Result<bool, String> {
    let mut doc = read_auth_doc(dir);
    let mut removed = false;
    if let Some(p) = doc.get_mut("providers").and_then(Value::as_object_mut) {
        removed |= p.remove(provider).is_some();
    }
    if let Some(pool) = doc.get_mut("credential_pool").and_then(Value::as_object_mut) {
        removed |= pool.remove(provider).is_some();
    }
    if removed {
        write_auth_doc(dir, &doc)?;
    }
    Ok(removed)
}

pub fn load_oauth_grant(provider: &str, profile_dir: &Path, hub_dir: &Path) -> Option<(PathBuf, StoredOAuthGrant)> {
    let canonical = provider_spec(provider).map(|s| s.id).unwrap_or(provider);
    let keys: Vec<&str> = match canonical {
        "openai-codex" => vec!["openai-codex", "codex"],
        "anthropic" => vec!["anthropic", "claude", "claude-oauth"],
        "gemini-oauth" => vec!["gemini-oauth", "solstice", "solstice-oauth"],
        "xai-oauth" => vec!["xai-oauth", "xai_oauth"],
        other => vec![other],
    };
    for dir in [profile_dir, hub_dir] {
        let doc = read_auth_doc(dir);
        if let Some(providers) = doc.get("providers").and_then(Value::as_object) {
            for k in &keys {
                if let Some(v) = providers.get(*k) {
                    if let Some(tok) = v.get("access_token").or_else(|| v.get("token")).and_then(Value::as_str) {
                        if !tok.is_empty() {
                            return Some((
                                dir.to_path_buf(),
                                StoredOAuthGrant {
                                    access_token: tok.to_string(),
                                    refresh_token: v.get("refresh_token").and_then(Value::as_str).map(str::to_string),
                                    expires_at: v.get("expires_at").and_then(Value::as_u64),
                                    auth_type: v.get("auth_type").and_then(Value::as_str).unwrap_or("oauth").into(),
                                    source: v.get("source").and_then(Value::as_str).unwrap_or("").into(),
                                },
                            ));
                        }
                    }
                }
            }
        }
        if let Some(pool) = doc.get("credential_pool").and_then(Value::as_object) {
            for k in &keys {
                if let Some(rows) = pool.get(*k).and_then(Value::as_array) {
                    for row in rows {
                        if let Some(tok) = row.get("access_token").or_else(|| row.get("token")).and_then(Value::as_str) {
                            if !tok.is_empty() {
                                return Some((
                                    dir.to_path_buf(),
                                    StoredOAuthGrant {
                                        access_token: tok.to_string(),
                                        refresh_token: row.get("refresh_token").and_then(Value::as_str).map(str::to_string),
                                        expires_at: row.get("expires_at").and_then(Value::as_u64),
                                        auth_type: row.get("auth_type").and_then(Value::as_str).unwrap_or("oauth").into(),
                                        source: row.get("source").and_then(Value::as_str).unwrap_or("").into(),
                                    },
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Refreshes an expired (or expiring within 120s) OAuth access token using its `refresh_token` and persists it.
pub async fn ensure_fresh_token(
    http: &reqwest::Client,
    provider: &str,
    profile_dir: &Path,
    hub_dir: &Path,
    current_token: &str,
) -> String {
    let Some(spec) = provider_spec(provider) else {
        return current_token.to_string();
    };
    let Some((store_dir, grant)) = load_oauth_grant(spec.id, profile_dir, hub_dir) else {
        return current_token.to_string();
    };
    let needs_refresh = grant
        .expires_at
        .is_some_and(|exp| exp <= now_secs().saturating_add(120));
    if !needs_refresh {
        return grant.access_token;
    }
    let Some(refresh) = grant.refresh_token.as_deref().filter(|s| !s.is_empty()) else {
        return grant.access_token;
    };

    let client_id = if !spec.client_id.is_empty() {
        spec.client_id.to_string()
    } else {
        env_client_id_for(spec.id).unwrap_or_default()
    };
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
    ];
    if !client_id.is_empty() {
        form.push(("client_id", &client_id));
    }

    let Ok(resp) = http
        .post(spec.token_url)
        .timeout(Duration::from_secs(20))
        .form(&form)
        .send()
        .await
    else {
        return grant.access_token;
    };
    if !resp.status().is_success() {
        return grant.access_token;
    }
    let Ok(val) = resp.json::<Value>().await else {
        return grant.access_token;
    };
    let Some(new_access) = val.get("access_token").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return grant.access_token;
    };
    let expires_in = val.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
    let updated = StoredOAuthGrant {
        access_token: new_access.to_string(),
        refresh_token: val
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(grant.refresh_token),
        expires_at: Some(now_secs().saturating_add(expires_in)),
        auth_type: "oauth".into(),
        source: grant.source,
    };
    let _ = save_oauth_grant(&store_dir, spec.id, &updated);
    updated.access_token
}

/// Starts a PKCE S256 OAuth authorization flow for `provider` and returns `(flow_id, authorize_url)`.
pub fn start_pkce_flow(
    agent: &str,
    provider: &str,
    custom_client_id: Option<&str>,
    custom_redirect_uri: Option<&str>,
) -> Result<(String, String), String> {
    let spec = provider_spec(provider).ok_or_else(|| format!("unknown OAuth provider `{provider}`"))?;
    let client_id = custom_client_id
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| (!spec.client_id.is_empty()).then(|| spec.client_id.to_string()))
        .or_else(|| env_client_id_for(spec.id))
        .ok_or_else(|| {
            format!(
                "OAuth provider `{}` requires BipAgents' own registered client_id (never reuses third-party CLI client IDs)",
                spec.id
            )
        })?;
    let redirect_uri = custom_redirect_uri
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(spec.redirect_uri)
        .to_string();

    let flow_id = format!("oa_{}", random_urlsafe(12));
    let verifier = random_urlsafe(32);
    let challenge = pkce_challenge(&verifier);
    let state = random_urlsafe(16);

    let mut url = url::Url::parse(spec.authorize_url).map_err(|e| e.to_string())?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", &client_id);
        q.append_pair("redirect_uri", &redirect_uri);
        q.append_pair("scope", spec.scope);
        q.append_pair("state", &state);
        q.append_pair("code_challenge", &challenge);
        q.append_pair("code_challenge_method", "S256");
        if spec.id == "gemini-oauth" {
            q.append_pair("access_type", "offline");
            q.append_pair("prompt", "consent");
        }
    }

    let now = now_secs();
    let mut map = PENDING_FLOWS.lock().unwrap_or_else(|e| e.into_inner());
    // Evict stale pending flows (> 15 min)
    map.retain(|_, f| now.saturating_sub(f.created_at) < 900);
    map.insert(
        flow_id.clone(),
        PendingPkceFlow {
            agent: agent.to_string(),
            provider: spec.id.to_string(),
            verifier,
            state,
            client_id,
            redirect_uri,
            created_at: now,
        },
    );
    Ok((flow_id, url.to_string()))
}

/// Completes a pending PKCE flow by exchanging `code` (or a pasted `code#state` callback value) at the provider's token URL.
pub async fn complete_pkce_flow(
    http: &reqwest::Client,
    profile_dir: &Path,
    agent: &str,
    flow_id: &str,
    raw_code: &str,
    token_url_override: Option<&str>,
) -> Result<(String, StoredOAuthGrant), String> {
    let flow = {
        let mut map = PENDING_FLOWS.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(flow_id).ok_or("unknown or expired OAuth flow_id")?
    };
    if flow.agent != agent {
        return Err("OAuth flow belongs to another agent".into());
    }
    let spec = provider_spec(&flow.provider).ok_or("unknown provider")?;

    // Fail-closed CSRF protection (Low finding): callback MUST include the exact `state` value!
    let (code, returned_state) = parse_callback_code(raw_code);
    match returned_state {
        Some(st) if st == flow.state => {}
        Some(_) => return Err("OAuth state mismatch (possible CSRF)".into()),
        None => return Err("OAuth state missing in callback (CSRF check requires code#state or ?code=...&state=...)".into()),
    }
    if code.is_empty() {
        return Err("missing authorization code".into());
    }

    let token_url = token_url_override.unwrap_or(spec.token_url);
    let resp = http
        .post(token_url)
        .timeout(Duration::from_secs(30))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", flow.redirect_uri.as_str()),
            ("client_id", flow.client_id.as_str()),
            ("code_verifier", flow.verifier.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("token exchange failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        return Err(format!("provider token exchange rejected (HTTP {status})"));
    }
    let val: Value = resp.json().await.map_err(|e| format!("invalid token response: {e}"))?;
    let access = val
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("token response missing access_token")?;
    let expires_in = val.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
    let grant = StoredOAuthGrant {
        access_token: access.to_string(),
        refresh_token: val.get("refresh_token").and_then(Value::as_str).map(str::to_string),
        expires_at: Some(now_secs().saturating_add(expires_in)),
        auth_type: "oauth".into(),
        source: "bipagents_pkce".into(),
    };
    save_oauth_grant(profile_dir, spec.id, &grant)?;
    Ok((spec.id.to_string(), grant))
}

fn parse_callback_code(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Ok(u) = url::Url::parse(trimmed) {
        let mut code = String::new();
        let mut st = None;
        for (k, v) in u.query_pairs() {
            if k == "code" {
                code = v.into_owned();
            } else if k == "state" {
                st = Some(v.into_owned());
            }
        }
        return (code, st);
    }
    if let Some((c, s)) = trimmed.split_once('#') {
        return (c.trim().to_string(), Some(s.trim().to_string()));
    }
    (trimmed.to_string(), None)
}

// --- Bridge HTTP routes (disabled on the all-included offer) ---

#[derive(Deserialize)]
struct StartReq {
    provider: String,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    redirect_uri: Option<String>,
}

#[derive(Deserialize)]
struct CompleteReq {
    flow_id: String,
    code: String,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/agents/{agent}/model/oauth", get(list_oauth_route))
        .route("/agents/{agent}/model/oauth/start", post(start_oauth_route))
        .route("/agents/{agent}/model/oauth/complete", post(complete_oauth_route))
        .route("/agents/{agent}/model/oauth/{provider}", delete(disconnect_oauth_route))
}

fn ensure_offered() -> Result<(), HttpError> {
    if !model_choice::offered() {
        return Err(HttpError::new(404, "Model OAuth is not available on the all-included offer."));
    }
    Ok(())
}

fn lookup_editable(config: &crate::config::Config, name: &str) -> Result<crate::config::AgentConfig, HttpError> {
    editable(config, name).map_err(|e| HttpError::new(404, e.0))
}

async fn list_oauth_route(State(state): State<AppState>, UrlPath(agent_name): UrlPath<String>) -> ApiResult<Response> {
    ensure_offered()?;
    let config = state.config();
    let agent = lookup_editable(&config, &agent_name)?;
    let prof_dir = profile_folder(&config, &agent);
    let hub_dir = PathBuf::from(crate::agents_admin::install_home(&config));

    let items: Vec<Value> = OAUTH_PROVIDERS
        .iter()
        .map(|spec| {
            let connected = load_oauth_grant(spec.id, &prof_dir, &hub_dir).is_some();
            json!({
                "id": spec.id,
                "label": spec.label,
                "connected": connected,
                "default_model": spec.default_model,
            })
        })
        .collect();
    Ok(web::json_response(200, &json!({"providers": items, "mistral_oauth": false})))
}

async fn start_oauth_route(
    State(state): State<AppState>,
    UrlPath(agent_name): UrlPath<String>,
    Json(body): Json<StartReq>,
) -> ApiResult<Response> {
    ensure_offered()?;
    let config = state.config();
    let _agent = lookup_editable(&config, &agent_name)?;
    let (flow_id, auth_url) = start_pkce_flow(
        &agent_name,
        &body.provider,
        body.client_id.as_deref(),
        body.redirect_uri.as_deref(),
    )
    .map_err(|e| HttpError::new(400, e))?;
    Ok(web::json_response(200, &json!({"flow_id": flow_id, "auth_url": auth_url})))
}

async fn complete_oauth_route(
    State(state): State<AppState>,
    UrlPath(agent_name): UrlPath<String>,
    Json(body): Json<CompleteReq>,
) -> ApiResult<Response> {
    ensure_offered()?;
    let config = state.config();
    let agent = lookup_editable(&config, &agent_name)?;
    let prof_dir = profile_folder(&config, &agent);
    let (provider_id, grant) = complete_pkce_flow(&state.http, &prof_dir, &agent_name, &body.flow_id, &body.code, None)
        .await
        .map_err(|e| HttpError::new(400, e))?;
    Ok(web::json_response(
        200,
        &json!({
            "ok": true,
            "provider": provider_id,
            "expires_at": grant.expires_at,
        }),
    ))
}

async fn disconnect_oauth_route(
    State(state): State<AppState>,
    UrlPath((agent_name, provider)): UrlPath<(String, String)>,
) -> ApiResult<Response> {
    ensure_offered()?;
    let config = state.config();
    let agent = lookup_editable(&config, &agent_name)?;
    let prof_dir = profile_folder(&config, &agent);
    let spec = provider_spec(&provider).ok_or_else(|| HttpError::new(400, "unknown provider"))?;
    let removed = remove_oauth_grant(&prof_dir, spec.id).map_err(|e| HttpError::new(500, e))?;
    Ok(web::json_response(200, &json!({"ok": true, "removed": removed})))
}
