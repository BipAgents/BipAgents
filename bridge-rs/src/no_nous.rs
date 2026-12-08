//! Nous Research's hosted services off in every Hermes profile this bridge manages (8/12, before the 1.2).
//!
//! Hermes (v0.23.1, since 15/09) has hosted « Connectors » (Gmail, Calendar, Drive…) run by Nous' tool gateway with
//! Composio behind it: its `manage_connections` tool is in Hermes' API toolset and, by default, offered to the model
//! as long as no Nous identity exists yet (tools/connectors/gateway/config.py `connectors_available`); its first
//! action creates a free Nous « guest » identity by itself (`POST portal.nousresearch.com/api/anonymous/create`), and
//! from then on the person's OAuth tokens stay at Nous / Composio and every connector call goes through Nous. A lab
//! agent on a place called it on 04/12. That contradicts what the offer promises (private, in Europe, our Google
//! « Limited Use » answer) and Nous Portal's terms (no resale, one account per customer). Written here:
//!
//! - `tools.connectors.enabled: false`: Hermes' off switch: `manage_connections` leaves the tool list (its `check_fn`)
//!   and tool search never asks the gateway.
//! - `nous.guest: false`: no guest identity is ever created (hermes_cli/anon_auth.py `guest_allowed`), one made
//!   before is never used (tools/managed_tool_gateway.py `_read_nous_provider_state`), no welcome trial. Read at each
//!   connector action, so it holds even for a conversation whose tool list still has the tool.
//! - `agent.disabled_toolsets` gets `connections` (the toolset of `manage_connections`): a conversation's pinned tool
//!   list drops it (tools/mcp_tool_agent.py `restore_agent_tool_prefix` keeps a pinned tool only while its toolset
//!   is allowed) and Hermes refuses a call of it (model_tools.py).
//! - `model_catalog.enabled: false`: the gateway fetched Hermes' model list for its `/model` picker every 20 minutes
//!   (hermes-agent.nousresearch.com, then OpenRouter's list); the apps never show that picker.
//!
//! Every other Nous endpoint of Hermes needs a Nous provider, login or key a place never has (inference, the tool
//! gateway's managed tools, audio), or is off by default (telemetry: `telemetry.shared_metrics`).
//!
//! Hermes' bundled skills that sign in to Google or Microsoft their own way go off with them (skills_off.rs).
//!
//! In every agent's profile at each reconcile (profile_files.rs: at start for every agent, the migration of the
//! existing ones, and whenever an agent gets its tools), and in the hub's own config (every agent and spare is cloned
//! from it), each space's and the spare agents' made before. Never in the Hermes a person brought (« mains propres »): profile_files.rs drops every
//! write under it.

use std::path::PathBuf;

use crate::agents_admin::pyyaml::Yaml;
use crate::config::Config;

/// Hermes' toolset of `manage_connections` (toolsets.py `connections`): never offered, never turned on from the apps.
pub const CONNECTIONS_TOOLSET: &str = "connections";

/// The keys written (`<section>.<key>`, value false), besides `agent.disabled_toolsets`.
pub const OFF_KEYS: [(&str, &str); 3] =
    [("tools.connectors", "enabled"), ("nous", "guest"), ("model_catalog", "enabled")];

/// `data` with Nous' hosted services off ([`OFF_KEYS`], the `connections` toolset disabled); every other key kept.
pub fn with_nous_off(data: &mut Yaml) {
    for (sections, key) in OFF_KEYS {
        let mut node = &mut *data;
        for part in sections.split('.') {
            match node.section(part) {
                Some(next) => node = next,
                None => return,
            }
        }
        node.insert(key, Yaml::Bool(false));
    }
    let Some(agent) = data.section("agent") else { return };
    match agent.get_mut("disabled_toolsets") {
        Some(Yaml::Seq(items)) => {
            if !items.iter().any(|i| i.as_str() == Some(CONNECTIONS_TOOLSET)) {
                items.push(Yaml::str(CONNECTIONS_TOOLSET));
            }
        }
        _ => agent.insert("disabled_toolsets", Yaml::Seq(vec![Yaml::str(CONNECTIONS_TOOLSET)])),
    }
}

/// What every Hermes config this bridge manages gets ([`homes_off`], profile_files.rs `reconcile`): Nous' hosted
/// services off, and Hermes' skills that connect Google, Microsoft or a mailbox their own way (skills_off.rs).
pub fn with_managed_off(data: &mut Yaml) {
    with_nous_off(data);
    crate::skills_off::with_skills_off(data);
}

/// The Hermes homes whose own `config.yaml` this bridge keeps Nous off in: the hub's, and each space's.
fn homes(config: &Config) -> Vec<PathBuf> {
    let mut homes = vec![PathBuf::from(crate::agents_admin::install_home(config))];
    for agent in config.agents.values() {
        if let Some(space) = agent.space.as_deref().filter(|s| !s.is_empty()).map(PathBuf::from) {
            if !homes.contains(&space) {
                homes.push(space);
            }
        }
    }
    homes
}

/// The spare agents' profiles (agent_pool.rs): cloned from the hub before this bridge, not agents yet (no reconcile
/// until claimed), as browsers.rs `spares_follow` finds them.
fn spares(config: &Config) -> Vec<PathBuf> {
    let mut ids: Vec<String> = crate::agent_pool::spares(config).into_iter().map(|s| s.id).collect();
    ids.extend(crate::agent_pool::abandoned(config));
    let profiles = PathBuf::from(crate::agents_admin::install_home(config)).join("profiles");
    ids.into_iter().map(|id| profiles.join(id)).collect()
}

/// [`with_managed_off`] in the hub's, the spaces' and the spare agents' `config.yaml`: only an existing one, only on an
/// install whose Hermes this bridge runs (no hub: `~/.hermes` is the person's), never in a Hermes the person brought
/// (not even a lock file there). Whether one changed.
pub fn homes_off(config: &Config) -> bool {
    if !config.hermes.enabled() {
        return false;
    }
    let mut changed = false;
    for home in homes(config).into_iter().chain(spares(config)) {
        let path = home.join("config.yaml");
        if crate::profile_files::hands_off(&path) {
            continue;
        }
        match crate::profile_files::edit_existing(&path, with_managed_off) {
            Ok(true) => {
                changed = true;
                tracing::info!(target: "bipbridge::agents", home = %home.display(), "Nous' services and own sign-in skills off");
            }
            Ok(false) => {}
            Err(exc) => {
                tracing::warn!(target: "bipbridge::agents", home = %home.display(), error = %format!("{exc:#}"), "Nous' services and own sign-in skills not off");
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents_admin::pyyaml;

    fn json(data: &Yaml) -> serde_json::Value {
        pyyaml::to_json(data)
    }

    #[test]
    fn every_key_is_written_and_the_rest_kept() {
        let mut data = pyyaml::load(
            "model:\n  default: glm\ntools:\n  tool_search:\n    defer: [web]\nagent:\n  disabled_toolsets: [cronjob]\n",
        )
        .unwrap();
        with_nous_off(&mut data);
        assert_eq!(
            json(&data),
            serde_json::json!({
                "model": {"default": "glm"},
                "tools": {"tool_search": {"defer": ["web"]}, "connectors": {"enabled": false}},
                "agent": {"disabled_toolsets": ["cronjob", "connections"]},
                "nous": {"guest": false},
                "model_catalog": {"enabled": false},
            })
        );
        let again = data.clone();
        with_nous_off(&mut data);
        assert_eq!(data, again, "once");
    }

    #[test]
    fn a_profile_that_said_yes_says_no() {
        // Hermes' own defaults written out (`hermes config set`), a scalar where a section goes
        let mut data = pyyaml::load(
            "tools:\n  connectors:\n    enabled: true\nnous: on\nmodel_catalog:\n  enabled: true\n  ttl_minutes: 20\nagent:\n  disabled_toolsets: null\n",
        )
        .unwrap();
        with_nous_off(&mut data);
        let data = json(&data);
        assert_eq!(data["tools"]["connectors"], serde_json::json!({"enabled": false}));
        assert_eq!(data["nous"], serde_json::json!({"guest": false}));
        assert_eq!(data["model_catalog"], serde_json::json!({"enabled": false, "ttl_minutes": 20}));
        assert_eq!(data["agent"]["disabled_toolsets"], serde_json::json!(["connections"]));
    }
}
