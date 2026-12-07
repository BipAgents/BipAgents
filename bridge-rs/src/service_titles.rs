//! The human titles a service gives its tools (MCP `Tool.title`, else `annotations.title`), for the approval card of
//! Hermes' MCP trust gate (approval_text.rs `describe_titled`): « Compta Kerfy veut agir dans Compta, ce qui peut y
//! changer quelque chose : « Garder une question pour la liste de la semaine » » rather than « veut utiliser ask_alex
//! de Compta » (07/12: Alex read the cards of his own accounting service as « faire une commande »).
//!
//! Nothing else keeps them: Hermes' schema cache (`cache/mcp_schema_cache.json`) has no title. So the bridge asks the
//! service itself (`tools/list`, as `hermes mcp test` does, from the same account and machine as the agent's gateway),
//! at the address and with the key of the agent's own profile (`mcp_servers.<name>.url`, its token in the profile's
//! `.env`, or the short-lived access token of a « Se connecter avec… » service). Only in the background, the first time
//! a card of that service is made, then again every `FRESH_SECONDS`: a card is never held back for it (the first one
//! may say the raw name). A service that doesn't answer, or gives no title: today's sentence.
//!
//! Kept in memory only (agent, service) → {tool: title}, at most `MAX_TOOLS` tools per service.
//!
//! No Python counterpart.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{AgentConfig, Config};

/// A service's titles are asked again after this long.
const FRESH_SECONDS: f64 = 6.0 * 3600.0;
/// A service that didn't answer is asked again after this long.
const RETRY_SECONDS: f64 = 600.0;
const MAX_TOOLS: usize = 256;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Known {
    at: f64,
    asking: bool,
    titles: HashMap<String, String>,
}

static KNOWN: LazyLock<Mutex<HashMap<(String, String), Known>>> = LazyLock::new(Default::default);

/// The title `server` gives `tool` for `agent`, as last asked (None: none, or not known yet). Asks the service in the
/// background when it was never asked or is due again (`config`: None in the unit tests of the cards).
pub fn title_of(config: Option<&Config>, agent: &AgentConfig, server: &str, tool: &str) -> Option<String> {
    let key = (agent.name.clone(), server.to_string());
    let now = crate::py::time_time();
    let (title, due) = {
        let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        let entry = known.entry(key.clone()).or_default();
        let wait = if entry.titles.is_empty() { RETRY_SECONDS } else { FRESH_SECONDS };
        let due = !entry.asking && now - entry.at >= wait;
        if due {
            entry.asking = true;
        }
        (entry.titles.get(tool).cloned(), due)
    };
    if due {
        match (config, tokio::runtime::Handle::try_current()) {
            (Some(config), Ok(runtime)) => {
                let (config, agent) = (config.clone(), agent.clone());
                runtime.spawn(async move {
                    let titles = ask(&config, &agent, &key.1).await;
                    remember(&key.0, &key.1, titles);
                });
            }
            _ => remember(&key.0, &key.1, None),
        }
    }
    title
}

/// What a service answered (also the tests' way in); None: it didn't, what was known stays.
pub fn remember(agent: &str, server: &str, titles: Option<HashMap<String, String>>) {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let entry = known.entry((agent.to_string(), server.to_string())).or_default();
    entry.at = crate::py::time_time();
    entry.asking = false;
    if let Some(titles) = titles {
        entry.titles = titles;
    }
}

/// Its tools' titles from a `tools/list` result: `title`, else `annotations.title`, non-empty text only.
pub fn titles_of(result: &Value) -> HashMap<String, String> {
    let tools = result.get("tools").and_then(Value::as_array).into_iter().flatten();
    tools
        .filter_map(|tool| {
            let name = tool.get("name").and_then(Value::as_str).filter(|n| !n.is_empty())?;
            let title = [tool.get("title"), tool.get("annotations").and_then(|a| a.get("title"))]
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .find(|t| !t.is_empty())?;
            Some((name.to_string(), title.chars().take(400).collect()))
        })
        .take(MAX_TOOLS)
        .collect()
}

fn env_value(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    crate::ssh_keys::splitlines(&text).into_iter().find_map(|line| {
        let (name, value) = line.trim().split_once('=')?;
        let value = value.trim().trim_matches(['\'', '"']);
        (name.trim() == key && !value.is_empty()).then(|| value.to_string())
    })
}

/// The service's key for this agent: its token in the profile's `.env`, else the access token Hermes holds for a
/// « Se connecter avec… » service (connections.rs). None: asked without one.
fn key_of(profile: &Path, server: &str) -> Option<String> {
    env_value(&profile.join(".env"), &crate::services::env_name(server)).or_else(|| {
        let text = std::fs::read_to_string(profile.join("mcp-tokens").join(format!("{server}.json"))).ok()?;
        let tokens: Value = serde_json::from_str(&text).ok()?;
        tokens.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string)
    })
}

/// `tools/list` of the agent's service `server` (an address only: a local command is never started for this).
async fn ask(config: &Config, agent: &AgentConfig, server: &str) -> Option<HashMap<String, String>> {
    let services = crate::services::listing(config, agent);
    let service = services.iter().find(|s| s.get("name").and_then(Value::as_str) == Some(server))?;
    let url =
        service.get("url").and_then(Value::as_str).filter(|u| u.starts_with("https://") || u.starts_with("http://"))?;
    let profile = crate::services::profile_home(config, agent).join("profiles").join(&agent.name);
    let token = key_of(&profile, server).unwrap_or_default();
    let http = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("BipAgents-bridge/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()?;
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": crate::give_file::PROTOCOL_VERSION, "capabilities": {},
        "clientInfo": {"name": "BipAgents", "version": env!("CARGO_PKG_VERSION")}}});
    let asked = async {
        let (session, _) = crate::give_file::post(&http, url, &token, None, &init).await?;
        let session = session.as_deref();
        crate::give_file::post(
            &http,
            url,
            &token,
            session,
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await?;
        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}});
        let (_, result) = crate::give_file::post(&http, url, &token, session, &list).await?;
        result.ok_or_else(|| "no result".to_string())
    };
    match asked.await {
        Ok(result) => Some(titles_of(&result)),
        // never the address (it may carry a key): how it failed only
        Err(why) => {
            tracing::info!(agent = %agent.name, service = %server, why = %why.split(':').next().unwrap_or("").chars().take(80).collect::<String>(),
                           "service tool titles not read");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_come_from_the_tool_or_its_annotations_and_only_as_text() {
        let result = json!({"tools": [
            {"name": "ask_alex", "title": "Garder une question pour la liste de la semaine",
             "annotations": {"title": "autre", "readOnlyHint": false}},
            {"name": "propose_entry", "annotations": {"title": " Proposer une écriture "}},
            {"name": "dashboard", "title": "  ", "annotations": {"title": "Tableau de bord"}},
            {"name": "plain"},
            {"name": "number", "title": 3},
            {"name": "", "title": "sans nom"},
            {"title": "sans nom"},
        ]});
        let titles = titles_of(&result);
        assert_eq!(titles.len(), 3, "{titles:?}");
        assert_eq!(titles["ask_alex"], "Garder une question pour la liste de la semaine");
        assert_eq!(titles["propose_entry"], "Proposer une écriture");
        assert_eq!(titles["dashboard"], "Tableau de bord");
        assert!(titles_of(&json!({})).is_empty() && titles_of(&json!({"tools": "x"})).is_empty());
    }

    #[test]
    fn a_title_is_known_once_remembered_and_never_asked_without_a_runtime() {
        let agent = AgentConfig { name: "titles-test-agent".into(), ..AgentConfig::default() };
        assert_eq!(title_of(None, &agent, "compta", "ask_alex"), None);
        remember(
            "titles-test-agent",
            "compta",
            Some(titles_of(&json!({"tools": [{"name": "ask_alex", "title": "Garder"}]}))),
        );
        assert_eq!(title_of(None, &agent, "compta", "ask_alex").as_deref(), Some("Garder"));
        assert_eq!(title_of(None, &agent, "compta", "other"), None);
        assert_eq!(title_of(None, &agent, "notion", "ask_alex"), None);
        // a service that didn't answer keeps what it said before
        remember("titles-test-agent", "compta", None);
        assert_eq!(title_of(None, &agent, "compta", "ask_alex").as_deref(), Some("Garder"));
    }

    #[test]
    fn the_key_is_the_profile_s_token_else_hermes_access_token() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(key_of(dir.path(), "compta"), None);
        std::fs::create_dir_all(dir.path().join("mcp-tokens")).unwrap();
        std::fs::write(dir.path().join("mcp-tokens/compta.json"), r#"{"access_token": "at", "token_type": "Bearer"}"#)
            .unwrap();
        assert_eq!(key_of(dir.path(), "compta").as_deref(), Some("at"));
        std::fs::write(dir.path().join(".env"), "OTHER=x\nMCP_COMPTA_API_KEY='tok'\n").unwrap();
        assert_eq!(key_of(dir.path(), "compta").as_deref(), Some("tok"));
    }
}
