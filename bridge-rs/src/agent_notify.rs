//! « Me prévenir quand il a fini ou qu'il t'attend »: always on since 1.2 (Alex 28/11: retired from the agent's page,
//! « toujours activé par défaut »). What notifies is decided in push.rs: a reply ready, a room turn, a sub-task, a
//! background task or a mailbox scan ended, a question; approvals and accord requests always did.
//!
//! The 1.1 switch (`PUT /v1/agents/{agent_id}/notify`, `data_dir/agent_notify.json {"quiet": [agent]}`) is gone: its
//! file is dropped once at start (tool_access.rs `at_start`). `GET /v1/agents/{agent_id}/settings` gives no `notify`
//! any more.
//!
//! No Python counterpart.

use std::path::PathBuf;

use crate::config::Config;

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("agent_notify.json")
}

/// The agent's work and questions notify the person: always.
pub fn notifies(_config: &Config, _agent: &str) -> bool {
    true
}

/// The 1.1 switch's file, dropped. Whether there was one.
pub fn forget_switches(config: &Config) -> bool {
    let file = path(config);
    let had = file.exists();
    if had {
        let _ = std::fs::remove_file(&file);
    }
    had
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1.2 (red before: an agent switched « quiet » stayed quiet): always on, the 1.1 file dropped.
    #[test]
    fn every_agent_notifies_and_the_old_switch_goes() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        std::fs::create_dir_all(config.data_dir()).unwrap();
        std::fs::write(path(&config), r#"{"quiet": ["vie"]}"#).unwrap();
        assert!(notifies(&config, "vie"));
        assert!(forget_switches(&config) && !path(&config).exists());
        assert!(!forget_switches(&config));
    }
}
