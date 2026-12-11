//! Native Rust `browser_vault` tool & vault-secret loader (eliminates Python `agent/vault_store.py`).
//!
//! Hardened to full Hermes parity (Claude Step 2 Review Finding #6):
//! - Patch 0005: resolves `browser.cdp_url` (or `browser_mcp.json` `cdp_port`) fresh on every fill.
//! - Patch 0007: decoupled from Hermes' built-in browser tools (`browser.vault_only: true`).
//! - Patch 0013: collects ALL profile + master vault secrets (including `otp_secret`!) fresh on every tool output.
//! - Patch 0017: supports French/English contact fields + postal address autofill without touching card fields.
//! - Reads login identifier from top-level `item["identifier"]` (fallback `secret.username` / `secret.email`).
//! - Computes RFC 6238 TOTP 6-digit code in Rust (`ring::hmac`) — `otp_secret` NEVER touches page JS!
//! - Focuses fields via non-secret selector JS and types secrets ONLY through trusted CDP `Input.insertText`
//!   (no secret literal is ever injected into page JavaScript!).
//! - Re-verifies exact `window.location.origin` right before typing inside the CDP session (closes TOCTOU).
//! - Refuses while the person holds the browser (`hold.token`) or a payment hold (`card.hold`) is active.
//! - Preserves `hints` / `indications` in `list` output (`souls.rs:806`).

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::{SinkExt, StreamExt};
use ring::hmac;
use serde_json::{json, Map, Value};
use tokio_tungstenite::tungstenite::Message;

use crate::config::Config;

use super::profile::LoadedProfile;

/// Collects ALL secret strings for `profile` from:
/// 1. The profile's Hermes vault copy (`vault/vault.json.enc`),
/// 2. The bridge's master vault (`<data_dir>/vault`, including sealed-key places, cards, logins, connector secrets),
/// 3. Any active one-time codes for this agent (`secrets::codes_of`).
///
/// Called fresh before scrubbing EVERY tool output and `todo.updated` (`«redacted-vault-secret»`, patch 0013),
/// so secrets created mid-turn (e.g. account creation passwords) are scrubbed immediately!
pub fn collect_all_vault_secrets(config: &Config, profile: &LoadedProfile) -> Vec<String> {
    let mut secrets = collect_profile_vault_secrets(profile);
    let master_dir = std::path::PathBuf::from(config.data_dir()).join("vault");
    let master = crate::vault::Vault::new(&master_dir.to_string_lossy());
    secrets.extend(master.all_secret_strings(&profile.agent_name));
    secrets.extend(crate::secrets::codes_of(&profile.agent_name).into_iter().map(|z| z.to_string()));
    secrets.sort();
    secrets.dedup();
    secrets
}

/// Reads all secret strings from the profile's encrypted vault copy (`vault/vault.json.enc` + `vault/vault.key`)
/// including `otp_secret` (Claude Finding #6).
pub fn collect_profile_vault_secrets(profile: &LoadedProfile) -> Vec<String> {
    let mut secrets = Vec::new();
    if let Ok(items) = read_hermes_vault_items(&profile.profile_dir.join("vault")) {
        for item in items {
            if let Some(s) = item.get("secret") {
                extract_secret_strings(s, &mut secrets);
            }
            if let Some(otp) = item.get("otp_secret").and_then(Value::as_str).filter(|s| s.len() >= 4) {
                secrets.push(otp.to_string());
            }
        }
    }
    secrets
}

fn extract_secret_strings(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::String(s) if s.len() >= 4 => out.push(s.clone()),
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "password"
                        | "otp_secret"
                        | "totp_secret"
                        | "value"
                        | "number"
                        | "secret"
                        | "token"
                        | "api_key"
                        | "cvc"
                        | "csc"
                        | "card_number"
                ) {
                    if let Some(s) = v.as_str().filter(|s| s.len() >= 4) {
                        out.push(s.to_string());
                    }
                }
            }
        }
        _ => {}
    }
}

/// Decrypts Hermes' `vault/vault.json.enc` using `vault/vault.key` (Fernet) natively in Rust — zero Python subprocess!
pub fn read_hermes_vault_items(vault_dir: &Path) -> Result<Vec<Value>, String> {
    let key_path = vault_dir.join("vault.key");
    let enc_path = vault_dir.join("vault.json.enc");
    if !enc_path.is_file() {
        return Ok(Vec::new());
    }
    if !key_path.is_file() {
        return Err("vault.json.enc present without readable vault.key".into());
    }
    let key_str = std::fs::read_to_string(&key_path).map_err(|e| e.to_string())?.trim().to_string();
    let enc_str = std::fs::read_to_string(&enc_path).map_err(|e| e.to_string())?.trim().to_string();
    let fernet = fernet::Fernet::new(&key_str).ok_or("invalid fernet vault.key")?;
    let plain = fernet.decrypt(&enc_str).map_err(|e| format!("vault decrypt failed: {e}"))?;
    let doc: Value = serde_json::from_slice(&plain).map_err(|e| format!("vault JSON parse failed: {e}"))?;
    if let Some(items) = doc.get("items").and_then(Value::as_array) {
        return Ok(items.clone());
    }
    if let Some(items) = doc.get("items").and_then(Value::as_object) {
        return Ok(items.values().cloned().collect());
    }
    Ok(Vec::new())
}

/// Physically removes legacy Hermes `payment`/`card` entries (which held raw card numbers + CVC) from a profile's
/// `vault/vault.json.enc`, re-encrypting the remaining entries atomically (Alex 17/11 rule, Claude Step 3 #4/#12).
pub fn purge_payment_cards_from_hermes_vault(vault_dir: &Path) -> Result<usize, String> {
    let key_path = vault_dir.join("vault.key");
    let enc_path = vault_dir.join("vault.json.enc");
    if !key_path.is_file() || !enc_path.is_file() {
        return Ok(0);
    }
    let key_str = std::fs::read_to_string(&key_path).map_err(|e| e.to_string())?.trim().to_string();
    let enc_str = std::fs::read_to_string(&enc_path).map_err(|e| e.to_string())?.trim().to_string();
    let fernet = fernet::Fernet::new(&key_str).ok_or("invalid fernet vault.key")?;
    let plain = fernet.decrypt(&enc_str).map_err(|e| format!("vault decrypt failed: {e}"))?;
    let mut doc: Value = serde_json::from_slice(&plain).map_err(|e| format!("vault JSON parse failed: {e}"))?;
    let is_card = |v: &Value| matches!(v.get("kind").and_then(Value::as_str), Some("payment" | "card"));
    let mut removed = 0usize;
    if let Some(arr) = doc.get_mut("items").and_then(Value::as_array_mut) {
        let before = arr.len();
        arr.retain(|i| !is_card(i));
        removed = before.saturating_sub(arr.len());
    } else if let Some(obj) = doc.get_mut("items").and_then(Value::as_object_mut) {
        let before = obj.len();
        obj.retain(|_, v| !is_card(v));
        removed = before.saturating_sub(obj.len());
    }
    if removed > 0 {
        let new_plain = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
        let new_enc = fernet.encrypt(&new_plain);
        let tmp = vault_dir.join(format!(".vault.json.enc.{}.tmp", std::process::id()));
        crate::py::write_with_mode(&tmp.to_string_lossy(), new_enc.as_bytes(), 0o600).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &enc_path).map_err(|e| e.to_string())?;
    }
    Ok(removed)
}

/// Decodes RFC 4648 Base32 (case-insensitive, ignores spaces/hyphens/`=`).
fn decode_base32(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits_left: u8 = 0;
    for ch in input.chars() {
        if ch.is_whitespace() || ch == '-' || ch == '=' {
            continue;
        }
        let val: u32 = match ch.to_ascii_uppercase() {
            'A'..='Z' => (ch.to_ascii_uppercase() as u32) - ('A' as u32),
            '2'..='7' => (ch as u32) - ('2' as u32) + 26,
            _ => return Err(format!("invalid base32 character `{ch}`")),
        };
        buffer = (buffer << 5) | val;
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xff) as u8);
        }
    }
    if out.is_empty() {
        return Err("empty TOTP secret".into());
    }
    Ok(out)
}

/// Computes a 6-digit RFC 6238 TOTP code (30s step, HMAC-SHA1) natively in Rust so `otp_secret` NEVER enters the page!
pub fn compute_totp(secret_base32: &str, unix_secs: u64) -> Result<String, String> {
    let key_bytes = decode_base32(secret_base32)?;
    let counter = (unix_secs / 30).to_be_bytes();
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &key_bytes);
    let tag = hmac::sign(&key, &counter);
    let digest = tag.as_ref();
    let offset = (digest[digest.len() - 1] & 0x0f) as usize;
    let bin_code = (((digest[offset] & 0x7f) as u32) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);
    Ok(format!("{:06}", bin_code % 1_000_000))
}

/// Verifies whether `page_origin` matches the saved vault item's `item_origin` using strict scheme + host/subdomain
/// rules (rejects HTTP downgrade for HTTPS items, rejects lookalike suffixes like `evil-example.com`).
pub fn origin_matches(page_origin: &str, item_origin: &str) -> bool {
    let Ok(page_u) = url::Url::parse(page_origin) else { return false };
    let item_u = url::Url::parse(item_origin)
        .or_else(|_| url::Url::parse(&format!("https://{item_origin}")));
    let Ok(item_u) = item_u else { return false };

    // Never downgrade HTTPS vault item onto a plain HTTP page.
    if item_u.scheme() == "https" && page_u.scheme() != "https" {
        return false;
    }
    let Some(page_host) = page_u.host_str().map(|s| s.to_ascii_lowercase()) else { return false };
    let Some(item_host) = item_u.host_str().map(|s| s.to_ascii_lowercase()) else { return false };
    if page_host == item_host {
        return true;
    }
    // Check PSL registrable-domain equivalence (matching `vault_match.rs`) so `login.example.com` matches `example.com`,
    // while `evil-example.com` or `example.com.attacker.net` NEVER matches!
    if let (Some(pd), Some(id)) = (psl::domain(page_host.as_bytes()), psl::domain(item_host.as_bytes())) {
        if pd.as_bytes() == id.as_bytes() {
            return true;
        }
    }
    false
}

/// Returns true if the person is currently holding the browser (`hold.token`) or a card payment hold (`card.hold`) is active.
pub fn browser_is_held(config: &Config, agent_name: &str) -> bool {
    if crate::browsers::hold_token(config, agent_name).is_some() {
        return true;
    }
    let folder = crate::browsers::folder(config, agent_name);
    folder.join(crate::browsers::CARD_HOLD).exists()
}

/// Resolves the live Chrome DevTools HTTP base URL dynamically on each call (patch 0005).
fn resolve_cdp_http_url(profile: &LoadedProfile) -> Option<String> {
    if let Some(u) = profile.browser_cdp_url.as_deref().filter(|s| !s.is_empty()) {
        return Some(u.trim_end_matches('/').to_string());
    }
    if let Some(stealth) = profile.mcp_servers.iter().find(|s| s.name == "stealth") {
        if let Some(cfg_path) = stealth.args.first() {
            if let Ok(raw) = std::fs::read_to_string(cfg_path) {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    if let Some(port) = v.get("cdp_port").and_then(Value::as_u64) {
                        return Some(format!("http://127.0.0.1:{port}"));
                    }
                }
            }
        }
    }
    None
}

async fn cdp_call<S>(ws: &mut S, id: u64, method: &str, params: Value) -> Result<Value, String>
where
    S: futures::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let req = json!({"id": id, "method": method, "params": params});
    ws.send(Message::Text(req.to_string().into())).await.map_err(|e| e.to_string())?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if v.get("id").and_then(Value::as_u64) == Some(id) {
                        return Ok(v);
                    }
                }
            }
            Ok(Some(Ok(_))) => continue,
            _ => break,
        }
    }
    Err(format!("CDP `{method}` timed out"))
}

/// Executes `browser_vault` (`list` or `fill`). Never leaks secret values back to the model or into page JS!
pub async fn exec_browser_vault(
    http: &reqwest::Client,
    config: &Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let action = args.get("action").and_then(Value::as_str).ok_or("browser_vault: missing `action`")?;
    // Blocker #3: read live granted items from the bridge's master vault whenever initialized so revocations
    // take effect IMMEDIATELY and an agent can NEVER fill a revoked credential from a stale Hermes copy!
    let master_dir = std::path::PathBuf::from(config.data_dir()).join("vault");
    let master = crate::vault::Vault::new(&master_dir.to_string_lossy());
    let items = if master.has_store() {
        master
            .items_for_agent(&profile.agent_name)
            .map_err(|e| format!("master vault read failed: {e}"))?
    } else {
        read_hermes_vault_items(&profile.profile_dir.join("vault"))?
    };

    if action == "list" {
        let listing: Vec<Value> = items
            .iter()
            .filter(|i| i.get("kind").and_then(Value::as_str) != Some("payment"))
            .map(|i| {
                let id = i.get("id").and_then(Value::as_str).unwrap_or("");
                let mut m = Map::new();
                // Hermes v0.23.6 contract uses `handle` (keep `id` too for backward compatibility).
                m.insert("handle".into(), json!(id));
                m.insert("id".into(), json!(id));
                m.insert("kind".into(), json!(i.get("kind").and_then(Value::as_str).unwrap_or("")));
                m.insert("label".into(), json!(i.get("label").and_then(Value::as_str).unwrap_or("")));
                m.insert("origin".into(), json!(i.get("origin").and_then(Value::as_str).unwrap_or("")));
                let has_otp = i
                    .get("otp_secret")
                    .or_else(|| i.get("secret").and_then(|s| s.get("otp_secret")))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                if has_otp {
                    m.insert("has_2fa".into(), json!(true));
                }
                if let Some(hints) = i.get("hints").or_else(|| i.get("indications")).filter(|v| !v.is_null()) {
                    m.insert("hints".into(), hints.clone());
                }
                Value::Object(m)
            })
            .collect();
        return Ok(serde_json::to_string_pretty(&json!({"items": listing, "locked": []})).unwrap_or_default());
    }

    if !matches!(action, "fill" | "enter_code") {
        if action == "save_login" {
            return Err("save_login requires the user to save credentials via the BipAgents app vault first.".into());
        }
        if action == "unlock" {
            return Err("No external password manager backend is locked.".into());
        }
        return Err(format!("browser_vault: unsupported action `{action}`"));
    }

    // Refuse immediately while the person holds the browser or a payment hold is active (Claude Finding #6).
    if browser_is_held(config, &profile.agent_name) {
        return Err("Le navigateur est actuellement tenu par la personne ou un paiement est en attente ; remplissage refusé.".into());
    }

    let wanted = args
        .get("handle")
        .or_else(|| args.get("item_id"))
        .and_then(Value::as_str)
        .ok_or("browser_vault: missing `handle`")?;
    let item = items
        .iter()
        .find(|i| {
            i.get("id").and_then(Value::as_str) == Some(wanted)
                || i.get("handle").and_then(Value::as_str) == Some(wanted)
                || i.get("label").and_then(Value::as_str).is_some_and(|l| l.eq_ignore_ascii_case(wanted))
        })
        .ok_or_else(|| format!("Vault item `{wanted}` not found."))?;

    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "payment" {
        return Err("Payment cards cannot be filled via browser_vault; use `pay_with_card`.".into());
    }

    // Prepare the ordered list of `(field_key, value_to_type)` in Rust — NEVER serialized into page JavaScript!
    let secret = item.get("secret").cloned().unwrap_or(Value::Null);
    let mut fields_to_type: Vec<(&'static str, String)> = Vec::new();
    if action == "enter_code" {
        let otp_seed = secret
            .get("otp_secret")
            .or_else(|| item.get("otp_secret"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or("No authenticator key saved for this vault item; ask the user to enter or approve the 2FA code.")?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let code = compute_totp(otp_seed, now)?;
        fields_to_type.push(("otp", code));
    } else if kind == "login" {
        // Top-level `item["identifier"]` first (Hermes `vault_store.py:628-637`), fallback to `secret.username/email`.
        let ident = item
            .get("identifier")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| secret.get("username").and_then(Value::as_str).filter(|s| !s.is_empty()))
            .or_else(|| secret.get("email").and_then(Value::as_str).filter(|s| !s.is_empty()));
        if let Some(u) = ident {
            fields_to_type.push(("username", u.to_string()));
        }
        if let Some(pw) = secret.get("password").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            fields_to_type.push(("password", pw.to_string()));
        }
        let otp_seed = secret
            .get("otp_secret")
            .or_else(|| item.get("otp_secret"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        if let Some(seed) = otp_seed {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            if let Ok(code) = compute_totp(seed, now) {
                fields_to_type.push(("otp", code));
            }
        }
    } else if let Some(obj) = secret.as_object() {
        for key in ["full_name", "email", "phone", "address_line1", "city", "postal_code", "country"] {
            if let Some(val) = obj.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                fields_to_type.push((key, val.to_string()));
            }
        }
    }

    // Dynamic fresh CDP attach (patch 0005).
    let cdp_http = resolve_cdp_http_url(profile).ok_or("No visible browser CDP endpoint configured.")?;
    let targets: Value = http
        .get(format!("{cdp_http}/json/list"))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("Could not reach browser CDP: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Bad CDP target list: {e}"))?;

    let page = targets
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|t| t.get("type").and_then(Value::as_str) == Some("page") && t.get("webSocketDebuggerUrl").is_some())
        })
        .ok_or("Could not determine the current page origin: no active browser page.")?;

    let ws_url = page.get("webSocketDebuggerUrl").and_then(Value::as_str).ok_or("missing webSocketDebuggerUrl")?;
    let expected_origin = item.get("origin").and_then(Value::as_str).filter(|s| !s.is_empty());

    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url)
        .await
        .map_err(|e| format!("CDP websocket connect failed: {e}"))?;

    let mut next_id = 1u64;
    let mut filled = Vec::new();

    for (field_key, value_to_type) in &fields_to_type {
        // Re-check hold AND live `window.location.origin` right before typing EVERY field (closes TOCTOU!).
        if browser_is_held(config, &profile.agent_name) {
            let _ = ws.close(None).await;
            return Err("Remplissage interrompu : la personne a pris la main sur le navigateur.".into());
        }
        if let Some(orig) = expected_origin {
            let origin_res = cdp_call(
                &mut ws,
                next_id,
                "Runtime.evaluate",
                json!({"expression": "window.location.origin", "returnByValue": true}),
            )
            .await?;
            next_id += 1;
            let live_origin = origin_res
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !origin_matches(live_origin, orig) {
                let _ = ws.close(None).await;
                return Err(format!("Origin mismatch: vault item is for `{orig}`, current page is `{live_origin}`."));
            }
        }

        // Focus target field & clear existing text using pure non-secret DOM selector JS.
        let focus_js = build_focus_field_js(field_key);
        let focus_res = cdp_call(
            &mut ws,
            next_id,
            "Runtime.evaluate",
            json!({"expression": focus_js, "returnByValue": true}),
        )
        .await?;
        next_id += 1;
        let focused = focus_res
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !focused {
            continue;
        }

        // Trusted CDP `Input.insertText` — secret NEVER enters main-world JS!
        let _ = cdp_call(&mut ws, next_id, "Input.insertText", json!({"text": value_to_type})).await?;
        next_id += 1;
        filled.push(*field_key);
    }

    let _ = ws.close(None).await;
    if filled.is_empty() {
        if action == "enter_code" {
            Ok(json!({"status": "no_code_field", "message": "No 2FA/OTP input field found on the current page."}).to_string())
        } else {
            Ok("No matching form fields found on page.".into())
        }
    } else {
        Ok(format!("Filled fields: {}", filled.join(", ")))
    }
}

/// Non-secret JS helper: finds, focuses, and clears one matching input element (skipping card fields, patch 0017).
fn build_focus_field_js(field_key: &str) -> String {
    format!(
        r#"(function() {{
            const field = {field_key:?};
            const inputs = Array.from(document.querySelectorAll('input, textarea')).filter(el => {{
                if (el.disabled || el.readOnly || el.type === 'hidden') return false;
                const rect = el.getBoundingClientRect ? el.getBoundingClientRect() : {{width: 1, height: 1}};
                if (rect.width === 0 && rect.height === 0) return false;
                const s = ((el.name||'') + ' ' + (el.id||'') + ' ' + (el.autocomplete||'') + ' ' + (el.placeholder||'')).toLowerCase();
                if (/card|cc-number|cvc|cvv|expir|pan\b/.test(s)) return false;
                return true;
            }});
            const metaOf = (i) => (i.name||'') + ' ' + (i.id||'') + ' ' + (i.placeholder||'') + ' ' + (i.getAttribute('aria-label')||'');
            let el = null;
            if (field === 'username') {{
                el = inputs.find(i => i.type === 'email' || /user|login|email|identifiant/i.test(metaOf(i) + ' ' + (i.autocomplete||'')));
            }} else if (field === 'password') {{
                el = inputs.find(i => i.type === 'password');
            }} else if (field === 'otp') {{
                el = inputs.find(i => (i.autocomplete||'').toLowerCase() === 'one-time-code' || /otp|totp|2fa|code.*v[eé]rif|auth.*code/i.test(metaOf(i)));
            }} else {{
                const rules = {{
                    full_name: [/name|nom\s*complet|prenom/i, ['name']],
                    email: [/e-?mail|courriel/i, ['email']],
                    phone: [/t[eé]l[eé]phone|mobile|phone/i, ['tel']],
                    address_line1: [/address|adresse|street|rue/i, ['street-address', 'address-line1']],
                    city: [/city|ville/i, ['address-level2']],
                    postal_code: [/postal|zip|code\s*postal/i, ['postal-code']],
                    country: [/country|pays/i, ['country-name', 'country']],
                }};
                const r = rules[field];
                if (r) {{
                    const [rx, acs] = r;
                    el = inputs.find(i => {{
                        const ac = (i.autocomplete || '').toLowerCase();
                        if (acs.includes(ac)) return true;
                        if (field === 'email' && i.type === 'email') return true;
                        if (field === 'phone' && i.type === 'tel') return true;
                        return rx.test(metaOf(i));
                    }});
                }}
            }}
            if (!el) return false;
            el.focus();
            const proto = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
            if (proto && proto.set) proto.set.call(el, ''); else el.value = '';
            return true;
        }})()"#
    )
}
