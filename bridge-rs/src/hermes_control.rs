//! The hub's Hermes gateway asked over its control socket (`<HERMES_HOME>/gateway.sock`, or the path written in
//! `gateway.sock.path` when it is too long for a socket address; one JSON line per connection: `{"verb", "id",
//! "protocol", "params"}` → `{"ok", "result" | "error"}`).
//!
//! Why (26/11, measured on a real Hermes v0.23.1, the /tmp/acl-rig bench): `hermes profile create` has the gateway
//! serve the new profile at once, and its MCP servers are discovered right then, before the bridge has written its
//! own entry into the profile's config.yaml. Hermes only reconciles them again at its housekeeping tick (60 s, the
//! first one per profile skipped): 60 to 120 s. The bridge waited 20 s for the new agent's tools, then restarted the
//! hub's whole gateway (agents_admin.rs `tools_loaded`), a creation took 30 to 140 s, and several cards in a row went
//! past the apps' waits. The `reload-plugins` verb reconciles one served profile's MCP servers now (its tools listed
//! in ~0.13 s), with no cut for its sessions nor anything for the other profiles. Hermes 0.23.5 (lab of 01/12): a
//! gateway busy or just restarted serves a new profile only at its next rescan, so a refusal « not served » is followed
//! by `rescan-profiles` and the reload asked again for a moment (`reload_profile`), before the restart.
//!
//! No Python counterpart.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{AgentConfig, Config};

/// How long the gateway gets to answer (`reload-plugins` waits up to 10 s for the servers to connect).
pub const ANSWER_WAIT: Duration = Duration::from_secs(12);

/// The gateway's control socket in `home` (its HERMES_HOME).
pub fn socket_path(home: &Path) -> PathBuf {
    match std::fs::read_to_string(home.join("gateway.sock.path")) {
        Ok(text) if !text.trim().is_empty() => PathBuf::from(text.trim()),
        _ => home.join("gateway.sock"),
    }
}

/// One request: the answer's `result`. Err: no gateway listening, no answer in time, or its refusal.
#[cfg(unix)]
pub async fn call(home: &Path, verb: &str, params: Value, wait: Duration) -> anyhow::Result<Value> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let path = socket_path(home);
    let work = async {
        let mut stream = tokio::net::UnixStream::connect(&path).await?;
        let line = json!({"verb": verb, "id": 1, "protocol": 1, "params": params}).to_string() + "\n";
        stream.write_all(line.as_bytes()).await?;
        let mut answer = String::new();
        tokio::io::BufReader::new(stream).read_line(&mut answer).await?;
        let answer: Value = serde_json::from_str(answer.trim())?;
        let result = answer.get("result").cloned().unwrap_or(Value::Null);
        let refused = answer.get("error").or_else(|| result.get("error")).filter(|e| !e.is_null());
        if answer.get("ok") == Some(&json!(false)) || refused.is_some() {
            anyhow::bail!("{verb} refused: {}", refused.map(Value::to_string).unwrap_or_default());
        }
        Ok(result)
    };
    tokio::time::timeout(wait, work).await.map_err(|_| anyhow::anyhow!("{verb}: no answer"))?
}

#[cfg(not(unix))]
pub async fn call(_home: &Path, verb: &str, _params: Value, _wait: Duration) -> anyhow::Result<Value> {
    anyhow::bail!("{verb}: no control socket here")
}

/// The gateway home serving `agent`: its space's, else the hub's.
fn gateway_home(config: &Config, agent: &AgentConfig) -> PathBuf {
    match agent.space.as_deref().filter(|s| !s.is_empty()) {
        Some(space) => PathBuf::from(space),
        None => PathBuf::from(crate::agents_admin::install_home(config)),
    }
}

/// How long a profile `profile create` just made may take to be served by its gateway (Hermes 0.23.5, lab of 01/12:
/// a gateway busy or just restarted serves it at its next rescan, up to 30 s later): rescanned, then asked again.
pub const SERVED_WAIT: Duration = Duration::from_secs(15);

/// A served profile's MCP servers brought in line with its config.yaml now (Hermes' `reload-plugins` verb): the
/// bridge's tools listed by a new agent's Hermes in a moment, not at the gateway's next tick. Whether it was done (an
/// older Hermes, or none listening: the bridge's own wait and restart follow, as before).
pub async fn reload_mcp(config: &Config, agent: &AgentConfig) -> bool {
    if !config.hermes.enabled() || crate::agent_runtime::is_enabled(Some(config), &agent.name) {
        return false;
    }
    let home = gateway_home(config, agent);
    let profile = home.join("profiles").join(&agent.name);
    match reload_profile(&home, &profile).await {
        Ok(ms) => {
            tracing::info!(target: "bipbridge::agents", agent = %agent.name, ms, "agent's tools reloaded by its gateway");
            true
        }
        Err(exc) => {
            tracing::info!(target: "bipbridge::agents", agent = %agent.name, error = %crate::agents_admin::tail(&format!("{exc:#}"), 200), "agent's tools not reloaded by its gateway");
            false
        }
    }
}

/// `reload-plugins` of `profile` on the gateway of `home`; refused as « not served » (a profile just made, the
/// gateway busy or just restarted), the gateway is asked to rescan its profiles (`rescan-profiles`) and the reload
/// asked again, for `SERVED_WAIT` at most. The milliseconds it took.
pub async fn reload_profile(home: &Path, profile: &Path) -> anyhow::Result<u64> {
    let started = std::time::Instant::now();
    let mut rescanned = false;
    loop {
        match call(home, "reload-plugins", json!({"home": profile.to_string_lossy()}), ANSWER_WAIT).await {
            Ok(_) => return Ok(started.elapsed().as_millis() as u64),
            Err(exc) if format!("{exc:#}").contains("not served by this gateway") && started.elapsed() < SERVED_WAIT => {
                if !rescanned {
                    rescanned = true;
                    if let Err(exc) = call(home, "rescan-profiles", json!({}), ANSWER_WAIT).await {
                        tracing::debug!(target: "bipbridge::agents", error = %format!("{exc:#}"), "rescan-profiles refused");
                    }
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(exc) => return Err(exc),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A gateway's socket answering one line: what it was asked, and its answer.
    async fn gateway(home: &Path, answer: &'static str) -> tokio::task::JoinHandle<String> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let listener = tokio::net::UnixListener::bind(home.join("gateway.sock")).unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut asked = String::new();
            tokio::io::BufReader::new(read).read_line(&mut asked).await.unwrap();
            write.write_all(answer.as_bytes()).await.unwrap();
            asked
        })
    }

    #[tokio::test]
    async fn a_verb_is_one_json_line_and_its_result_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let asked = gateway(dir.path(), "{\"ok\": true, \"result\": {\"reloaded\": 1}}\n").await;
        let result = call(dir.path(), "reload-plugins", json!({"home": "/h/profiles/cuisine"}), ANSWER_WAIT).await;
        assert_eq!(result.unwrap(), json!({"reloaded": 1}));
        let asked: Value = serde_json::from_str(asked.await.unwrap().trim()).unwrap();
        assert_eq!(asked, json!({"verb": "reload-plugins", "id": 1, "protocol": 1, "params": {"home": "/h/profiles/cuisine"}}));
    }

    #[tokio::test]
    async fn a_refusal_or_no_gateway_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(call(dir.path(), "reload-plugins", json!({}), Duration::from_secs(1)).await.is_err());
        let _asked = gateway(dir.path(), "{\"ok\": true, \"result\": {\"error\": \"home is not served by this gateway\"}}\n").await;
        let refused = call(dir.path(), "reload-plugins", json!({}), ANSWER_WAIT).await.unwrap_err();
        assert!(refused.to_string().contains("not served"), "{refused}");
    }

    /// A gateway answering one line per connection, in order; the verbs it was asked come back.
    async fn gateway_answers(home: &Path, answers: Vec<&'static str>) -> tokio::task::JoinHandle<Vec<String>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let listener = tokio::net::UnixListener::bind(home.join("gateway.sock")).unwrap();
        tokio::spawn(async move {
            let mut verbs = Vec::new();
            for answer in answers {
                let (stream, _) = listener.accept().await.unwrap();
                let (read, mut write) = stream.into_split();
                let mut asked = String::new();
                tokio::io::BufReader::new(read).read_line(&mut asked).await.unwrap();
                let asked: Value = serde_json::from_str(asked.trim()).unwrap();
                verbs.push(asked["verb"].as_str().unwrap_or_default().to_string());
                write.write_all(answer.as_bytes()).await.unwrap();
            }
            verbs
        })
    }

    /// Hermes 0.23.5 (lab of 01/12): a gateway busy or just restarted serves a new profile at its next rescan, so a
    /// `reload-plugins` right after `profile create` was refused (« home is not served by this gateway ») and the
    /// bridge restarted the hub's whole gateway for the new agent's tools. Now: the gateway is asked to rescan its
    /// profiles, then the reload is asked again, for a moment; only then the restart, as before.
    #[tokio::test]
    async fn a_profile_not_served_yet_is_rescanned_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let refused = "{\"ok\": true, \"result\": {\"reloaded\": false, \"error\": \"home is not served by this gateway\"}}\n";
        let verbs = gateway_answers(
            dir.path(),
            vec![
                refused,
                "{\"ok\": true, \"result\": {\"multiplex\": true, \"pending\": true}}\n",
                refused,
                "{\"ok\": true, \"result\": {\"reloaded\": true}}\n",
            ],
        )
        .await;
        let profile = dir.path().join("profiles").join("cuisine");
        assert!(reload_profile(dir.path(), &profile).await.is_ok());
        assert_eq!(verbs.await.unwrap(), ["reload-plugins", "rescan-profiles", "reload-plugins", "reload-plugins"]);
        // any other refusal: no wait, the caller's own fallback
        let other = tempfile::tempdir().unwrap();
        let _verbs = gateway_answers(other.path(), vec!["{\"ok\": false, \"error\": \"unknown verb\"}\n"]).await;
        assert!(reload_profile(other.path(), &other.path().join("profiles").join("x")).await.is_err());
    }

    #[test]
    fn a_long_socket_path_is_read_from_its_pointer() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(socket_path(dir.path()), dir.path().join("gateway.sock"));
        std::fs::write(dir.path().join("gateway.sock.path"), "/run/user/1000/hermes-1a2b.sock\n").unwrap();
        assert_eq!(socket_path(dir.path()), PathBuf::from("/run/user/1000/hermes-1a2b.sock"));
    }
}
