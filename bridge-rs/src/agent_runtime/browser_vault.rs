//! Native Rust `browser_vault` tool & vault-secret loader (eliminates Python `agent/vault_store.py`).
//!
//! Preserves:
//! - Patch 0005: resolves `browser.cdp_url` (or `browser_mcp.json` `cdp_port`) fresh on every fill so browser restarts
//!   never break with stale WebSocket IDs.
//! - Patch 0007: decoupled from Hermes' built-in browser tools (`browser.vault_only: true`).
//! - Patch 0013: collects all profile vault secrets for output scrubbing (`«redacted-vault-secret»`).
//! - Patch 0017: supports French/English contact fields (`full_name`, `phone`, `email`) + postal address autofill
//!   without ever firing on payment card `<input type=tel>` fields.

use std::path::Path;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use tokio_tungstenite::tungstenite::Message;

use super::profile::LoadedProfile;

/// Collects ALL secret strings for `profile` from:
/// 1. The profile's Hermes vault copy (`vault/vault.json.enc`),
/// 2. The bridge's master vault (`<data_dir>/vault`, including sealed-key places, cards, logins, connector secrets),
/// 3. Any active one-time codes for this agent (`secrets::codes_of`).
///
/// Used to scrub EVERY tool output and error message (`«redacted-vault-secret»`, patch 0013).
pub fn collect_all_vault_secrets(config: &crate::config::Config, profile: &LoadedProfile) -> Vec<String> {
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
/// for patch-0013 MCP output scrubbing (supports Fernet tokens used by `agent/vault_store.py`).
pub fn collect_profile_vault_secrets(profile: &LoadedProfile) -> Vec<String> {
    let mut secrets = Vec::new();
    if let Ok(items) = read_hermes_vault_items(&profile.profile_dir.join("vault")) {
        for item in items {
            if let Some(s) = item.get("secret") {
                extract_secret_strings(s, &mut secrets);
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
                    "password" | "otp_secret" | "value" | "number" | "secret" | "token" | "api_key" | "cvc" | "csc" | "card_number"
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
    if !key_path.is_file() || !enc_path.is_file() {
        return Ok(Vec::new());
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

/// Executes `browser_vault` (`list` or `fill`). Never leaks secret values back to the model.
pub async fn exec_browser_vault(
    http: &reqwest::Client,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let action = args.get("action").and_then(Value::as_str).ok_or("browser_vault: missing `action`")?;
    let items = read_hermes_vault_items(&profile.profile_dir.join("vault"))?;

    if action == "list" {
        let listing: Vec<Value> = items
            .iter()
            .filter(|i| i.get("kind").and_then(Value::as_str) != Some("payment"))
            .map(|i| {
                json!({
                    "id": i.get("id").and_then(Value::as_str).unwrap_or(""),
                    "kind": i.get("kind").and_then(Value::as_str).unwrap_or(""),
                    "label": i.get("label").and_then(Value::as_str).unwrap_or(""),
                    "origin": i.get("origin").and_then(Value::as_str).unwrap_or(""),
                })
            })
            .collect();
        return Ok(serde_json::to_string_pretty(&json!({"items": listing})).unwrap_or_default());
    }

    if action != "fill" {
        return Err(format!("browser_vault: unsupported action `{action}`"));
    }

    let wanted = args.get("item_id").and_then(Value::as_str).ok_or("browser_vault fill: missing `item_id`")?;
    let item = items
        .iter()
        .find(|i| {
            i.get("id").and_then(Value::as_str) == Some(wanted)
                || i.get("label").and_then(Value::as_str).is_some_and(|l| l.eq_ignore_ascii_case(wanted))
        })
        .ok_or_else(|| format!("Vault item `{wanted}` not found."))?;

    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "payment" {
        return Err("Payment cards cannot be filled via browser_vault; use `pay_with_card`.".into());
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

    let page_url = page.get("url").and_then(Value::as_str).unwrap_or("");
    let ws_url = page.get("webSocketDebuggerUrl").and_then(Value::as_str).ok_or("missing webSocketDebuggerUrl")?;

    // Origin check for logins (using bridge's PSL registrable-domain matching).
    if let Some(origin) = item.get("origin").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let page_host = url::Url::parse(page_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        let item_host = url::Url::parse(origin)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| origin.to_string());
        if !page_host.eq_ignore_ascii_case(&item_host) && !page_host.ends_with(&format!(".{item_host}")) {
            return Err(format!("Origin mismatch: vault item is for `{item_host}`, current page is `{page_host}`."));
        }
    }

    // Build safe JS filler for login or FR/EN contact/address fields (patch 0017; skips card fields).
    let secret = item.get("secret").cloned().unwrap_or(Value::Null);
    let fill_js = build_fill_script(kind, &secret);
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url)
        .await
        .map_err(|e| format!("CDP websocket connect failed: {e}"))?;

    let eval_req = json!({
        "id": 1,
        "method": "Runtime.evaluate",
        "params": {"expression": fill_js, "returnByValue": true}
    });
    ws.send(Message::Text(eval_req.to_string().into())).await.map_err(|e| e.to_string())?;
    let mut result_summary = "Filled vault fields.".to_string();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if v.get("id").and_then(Value::as_u64) == Some(1) {
                        if let Some(s) = v
                            .get("result")
                            .and_then(|r| r.get("result"))
                            .and_then(|r| r.get("value"))
                            .and_then(Value::as_str)
                        {
                            result_summary = s.to_string();
                        }
                        break;
                    }
                }
            }
            _ => break,
        }
    }
    let _ = ws.close(None).await;
    Ok(result_summary)
}

fn build_fill_script(kind: &str, secret: &Value) -> String {
    let data_json = serde_json::to_string(secret).unwrap_or_else(|_| "{}".into());
    format!(
        r#"(function() {{
            const data = {data_json};
            const kind = {kind:?};
            const setVal = (el, val) => {{
                if (!el || !val) return false;
                const proto = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
                if (proto && proto.set) proto.set.call(el, val); else el.value = val;
                el.dispatchEvent(new Event('input', {{bubbles: true}}));
                el.dispatchEvent(new Event('change', {{bubbles: true}}));
                return true;
            }};
            const inputs = Array.from(document.querySelectorAll('input, textarea')).filter(el => {{
                if (el.disabled || el.readOnly || el.type === 'hidden') return false;
                const s = ((el.name||'') + ' ' + (el.id||'') + ' ' + (el.autocomplete||'') + ' ' + (el.placeholder||'')).toLowerCase();
                if (/card|cc-number|cvc|cvv|expir|pan\b/.test(s)) return false; // never touch payment card fields (patch 0017)
                return true;
            }});
            const filled = [];
            if (kind === 'login' && typeof data === 'object' && data) {{
                const pw = inputs.find(el => el.type === 'password');
                const user = inputs.find(el => el.type === 'email' || /user|login|email|identifiant/i.test((el.name||'')+(el.id||'')+(el.autocomplete||'')));
                if (user && setVal(user, data.username || data.email)) filled.push('username');
                if (pw && setVal(pw, data.password)) filled.push('password');
            }} else if (typeof data === 'object' && data) {{
                const rules = [
                    ['full_name', /name|nom\s*complet|prenom/i, ['name']],
                    ['email', /e-?mail|courriel/i, ['email']],
                    ['phone', /t[eé]l[eé]phone|mobile|phone/i, ['tel']],
                    ['address_line1', /address|adresse|street|rue/i, ['street-address', 'address-line1']],
                    ['city', /city|ville/i, ['address-level2']],
                    ['postal_code', /postal|zip|code\s*postal/i, ['postal-code']],
                    ['country', /country|pays/i, ['country-name', 'country']],
                ];
                for (const [field, rx, acs] of rules) {{
                    const val = data[field];
                    if (!val) continue;
                    const el = inputs.find(i => {{
                        const ac = (i.autocomplete || '').toLowerCase();
                        if (acs.includes(ac)) return true;
                        if (field === 'email' && i.type === 'email') return true;
                        if (field === 'phone' && i.type === 'tel') return true;
                        const meta = (i.name||'') + ' ' + (i.id||'') + ' ' + (i.placeholder||'') + ' ' + (i.getAttribute('aria-label')||'');
                        return rx.test(meta);
                    }});
                    if (el && setVal(el, val)) filled.push(field);
                }}
            }}
            return filled.length ? ('Filled fields: ' + filled.join(', ')) : 'No matching form fields found on page.';
        }})()"#
    )
}
