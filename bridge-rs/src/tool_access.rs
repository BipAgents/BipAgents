//! Which agents have which tools (1.2, Alex 28/11: « trop compliqué », « un outil choisi sert à tous les agents par
//! défaut »).
//!
//! **Le socle.** Web search, the weather, memory, the Carnet, routines, files and archives are every agent's tools,
//! always there: the apps no longer list them, and the settings never turn one off ([`BASE`], [`refused`]). What the
//! bridge itself keeps off stays off: the family's agent and a project agent never get Hermes' tools that read the
//! place's disk (agents_admin::DISK_TOOLS, « Fichiers » is the files sent to them), an install whose agents are not
//! isolated from the bridge keeps « Fichiers » off until its person turns it on in Hermes, and the Carnet stays off
//! for an agent on an outside model (agent_shared_memory.rs) until the person brings it back.
//!
//! At start, once (`base_done` in `tool-access.json`): the 1.1 switches of the weather and the routines are dropped
//! (on for all), and web search and memory are turned back on in every profile that had them off.
//!
//!     data_dir/tool-access.json   {"v": 1, "base_done": bool}   (0600)
//!
//! No Python counterpart.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agents_admin::Run;
use crate::config::{AgentConfig, Config};
use crate::py;

pub const FILE: &str = "tool-access.json";
pub const VERSION: u32 = 1;

/// « Le socle », as the apps' tiles name them: always there, never in the list of tools.
pub const BASE: [&str; 7] = ["web", "weather", "memory", "notebook", "cronjob", "file", "archives"];
/// Hermes' toolsets of the socle: never turned off from the settings.
pub const BASE_TOOLSETS: [&str; 3] = ["web", "memory", "file"];
/// The ones turned back on at start where a profile had them off (« Fichiers » follows the install: `file_kept_off`).
pub const BASE_TURNED_ON: [&str; 2] = ["web", "memory"];

static LOCK: Mutex<()> = Mutex::new(());

/// What `tool-access.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Stored {
    #[serde(default = "version")]
    pub v: u32,
    /// The socle's switches of 1.1 were dropped and its toolsets turned on (once).
    #[serde(default)]
    pub base_done: bool,
}

fn version() -> u32 {
    VERSION
}

pub fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(FILE)
}

pub fn load(config: &Config) -> Stored {
    std::fs::read_to_string(path(config)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(config: &Config, stored: &Stored) -> std::io::Result<()> {
    let file = path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = file.with_extension("tmp");
    let text = serde_json::to_string_pretty(stored).unwrap_or_else(|_| "{}".into());
    py::write_with_mode(&tmp.to_string_lossy(), format!("{text}\n").as_bytes(), 0o600)?;
    std::fs::rename(&tmp, &file)
}

/// The file changed by `edit` under the lock (written when it changed).
pub fn change<T>(config: &Config, edit: impl FnOnce(&mut Stored) -> T) -> std::io::Result<T> {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = load(config);
    let mut after = before.clone();
    let out = edit(&mut after);
    if after != before || !path(config).exists() {
        save(config, &after)?;
    }
    Ok(out)
}

/// Whether the bridge keeps « Fichiers » (Hermes' `file`) off for `agent` itself: the family's agent and a project
/// agent always, and every agent of an install not isolated from the bridge (agents_admin::DISK_TOOLS).
pub fn file_kept_off(config: &Config, agent: &str) -> bool {
    !config.hermes.isolated || crate::family_agent::is_family(config, agent) || crate::project_agent::is_project(config, agent)
}

/// Why the settings refuse a change of the socle (None: not one of them). `toolsets`: Hermes' toolsets asked on or
/// off; `weather`, `notebook`: the 1.1 switches. Turning one on is no change (it is on).
pub fn refused(toolsets: &indexmap::IndexMap<String, bool>, weather: Option<bool>, notebook: Option<bool>) -> Option<&'static str> {
    let off = |name: &str| toolsets.get(name) == Some(&false);
    let base_off = BASE_TOOLSETS.iter().any(|t| off(t)) || off(crate::tool_diet::CRON_TOOLSET);
    (base_off || weather == Some(false) || notebook == Some(false)).then_some(crate::agents_admin::BASE_REFUSED)
}

/// The profile's own list of app toolsets when it is an explicit one (`hermes tools enable/disable` saved it); None:
/// Hermes' platform default (every toolset on), or a composite (`hermes-…`).
fn explicit_toolsets(config: &Config, agent: &AgentConfig) -> Option<Vec<String>> {
    let folder = crate::agents_admin::profile_folder(config, agent);
    let data = crate::shares::profile_config(&folder);
    match data.get("platform_toolsets").and_then(|p| p.get(crate::tool_diet::API_PLATFORM)) {
        Some(Value::Array(items)) => {
            let names: Vec<String> = items.iter().filter_map(Value::as_str).map(str::to_string).collect();
            (!names.iter().any(|n| n.starts_with("hermes-"))).then_some(names)
        }
        _ => None,
    }
}

/// The socle's toolsets `agent`'s profile has off (`BASE_TURNED_ON` only: « Fichiers » follows the install).
pub fn base_missing(config: &Config, agent: &AgentConfig) -> Vec<String> {
    match explicit_toolsets(config, agent) {
        Some(names) => BASE_TURNED_ON.iter().filter(|t| !names.iter().any(|n| n == *t)).map(|t| t.to_string()).collect(),
        None => Vec::new(),
    }
}

/// At start, once: the 1.1 switches of the socle dropped, and web search and memory turned back on in each profile
/// this bridge runs that had them off (the family's and project agents included: neither reads anyone's data). An
/// agent set up by hand, or a profile of a Hermes the person brought, is left as it is. Whether it ran now.
pub async fn at_start(config: &Config, run: &Run) -> bool {
    if load(config).base_done {
        return false;
    }
    let weather = crate::weather::forget_switches(config);
    let routines = crate::routines::forget_switches(config);
    let mut turned = 0;
    for agent in config.agents.values() {
        if crate::agents_admin::managed(config, &agent.name).is_err()
            || agent.host_home.as_deref().is_some_and(|h| !h.is_empty())
            || crate::profile_files::hands_off(&crate::agents_admin::profile_folder(config, agent))
        {
            continue;
        }
        let missing = base_missing(config, agent);
        if missing.is_empty() {
            continue;
        }
        let env = crate::agents_admin::env_of(&[("HERMES_HOME", &crate::agents_admin::home_root(config, agent))]);
        let mut args: Vec<String> = [config.hermes.bin.as_str(), "-p", agent.name.as_str(), "tools", "enable"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        args.extend(missing.iter().cloned());
        args.extend(["--platform".to_string(), "api_server".to_string()]);
        match run(args, env).await {
            Ok(_) => turned += 1,
            Err(exc) => {
                tracing::warn!(agent = %agent.name, error = %crate::agents_admin::tail(&exc.to_string(), 200),
                    "the socle's tools not turned back on: again at the next start");
                return false;
            }
        }
    }
    if let Err(err) = change(config, |s| s.base_done = true) {
        tracing::warn!(error = %err, "tool-access.json not written: the socle is looked at again at the next start");
        return false;
    }
    tracing::info!(weather, routines, profiles = turned, "the socle: every agent's tools, always there");
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn config_in(dir: &std::path::Path) -> Config {
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.join("bridge.db").to_string_lossy().into_owned();
        config.hermes.bin = "/opt/hermes".into();
        config.hermes.hub_url = "http://127.0.0.1:9".into();
        config.hermes.home = dir.join("hub").to_string_lossy().into_owned();
        config.hermes.isolated = true;
        for name in ["vie", "budget"] {
            let agent = AgentConfig {
                name: name.into(),
                hermes_url: format!("http://127.0.0.1:9/p/{name}"),
                ..Default::default()
            };
            config.agents.insert(name.into(), agent);
        }
        config
    }

    fn recorder() -> (Run, Arc<Mutex<Vec<Vec<String>>>>) {
        let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let kept = seen.clone();
        let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
            kept.lock().unwrap().push(args);
            Box::pin(async { Ok(String::new()) })
        });
        (run, seen)
    }

    /// 1.2 (red before: the 1.1 switches stayed): the socle's switches of before are dropped once, web search and
    /// memory come back in a profile that had them off, « Fichiers » is left as the install keeps it.
    #[tokio::test]
    async fn the_socle_comes_back_once_for_every_agent() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let weather = PathBuf::from(config.data_dir()).join("weather");
        std::fs::create_dir_all(&weather).unwrap();
        std::fs::write(weather.join("agents.json"), r#"{"agents": ["vie"]}"#).unwrap();
        std::fs::write(PathBuf::from(config.data_dir()).join("routines.json"), r#"{"routines": [], "off": ["budget"]}"#)
            .unwrap();
        let profile = PathBuf::from(&config.hermes.home).join("profiles/budget");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("config.yaml"), "platform_toolsets:\n  api_server: [terminal, vision]\n").unwrap();
        assert!(crate::weather::enabled(&config, "budget") && crate::routines::enabled(&config, "budget"));
        let (run, seen) = recorder();
        assert!(at_start(&config, &run).await);
        assert!(!weather.join("agents.json").exists());
        let routines = std::fs::read_to_string(PathBuf::from(config.data_dir()).join("routines.json")).unwrap();
        assert!(!routines.contains("off"), "{routines}");
        let ran = seen.lock().unwrap().clone();
        assert_eq!(ran, vec![["/opt/hermes", "-p", "budget", "tools", "enable", "web", "memory", "--platform", "api_server"]
            .iter().map(|s| s.to_string()).collect::<Vec<_>>()]);
        assert!(load(&config).base_done);
        // once
        assert!(!at_start(&config, &run).await);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn the_settings_never_turn_the_socle_off() {
        let off = |name: &str| [(name.to_string(), false)].into_iter().collect::<indexmap::IndexMap<String, bool>>();
        for name in ["web", "memory", "file", "cronjob"] {
            assert!(refused(&off(name), None, None).is_some(), "{name}");
        }
        assert!(refused(&off("terminal"), None, None).is_none());
        assert!(refused(&Default::default(), Some(false), None).is_some());
        assert!(refused(&Default::default(), None, Some(false)).is_some());
        assert!(refused(&Default::default(), Some(true), Some(true)).is_none());
    }
}
