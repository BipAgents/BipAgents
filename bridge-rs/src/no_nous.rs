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
//! - `security.allow_lazy_installs: false` (10/12, the 1.2.1 blocker): Hermes 0.23.6 installs by itself, in every home,
//!   the plugins its LIVE catalog marks `default` (hermes_cli/default_plugins.py, read from
//!   hermes-agent.nousresearch.com at each CLI start and gateway boot), and the Python packages a feature asks for on
//!   the spot (pm/install.py `lazy_installs_allowed`). On a place's shared, sealed Hermes (installer shared_hermes.py)
//!   any package the shared tree lacks makes Hermes build a whole Python environment of the place's own in
//!   ~/.hermes/installs (~480 MB): `hermes-mobile-app-connector` (cryptography>=50) did, without `mcp`, and every agent
//!   lost the bridge's tools. Hermes' own switch: no default
//!   plugin is fetched or installed (`fetch_policy` « denied » in every home: the start's recheck stops before the
//!   catalog), no package installed on demand. Every place's Hermes is what BipAgents built and tested. (Hermes' own
//!   Docker image at our BASE does not run with it.) The switch is per home and Hermes needs every live profile to
//!   say no, so every Hermes process BipAgents starts also carries [`LAZY_OFF_ENV`] (installer hermes.py LAZY_OFF:
//!   the gateway's units, the launchers, the installer's and this bridge's Hermes commands), and an offer server's
//!   root writes it in Hermes' managed scope (/etc/hermes/config.yaml).
//! - `plugins.auto_update_check_hours: 0`: no update check of installed plugins (hermes_cli/plugins_cadence.py, at
//!   the gateway's start and each tick, which reads the live catalog).
//! - `plugins.disabled` gets [`REFUSED_PLUGINS`]: Hermes' defaults a home may have got before this (an rc-1.2.1 place)
//!   never load again; the installer removes their files (shared_hermes.py `follow`, the gateway stopped).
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

/// Hermes' environment switch with the same effect for one process and its children (pm/install.py, default_plugins.py
/// `fetch_policy`), whatever its homes' configs say.
pub const LAZY_OFF_ENV: &str = "HERMES_DISABLE_LAZY_INSTALLS";

/// Whether every Hermes command this bridge runs carries [`LAZY_OFF_ENV`]: on an install whose Hermes it manages, never
/// with a Hermes the person brought (theirs stays as they set it). `main_cli` puts it in the bridge's own environment
/// before the runtime and its threads start (setting the environment with threads running is unsound on glibc), and
/// every child (profile create, tools, spaces' gateways…) inherits it.
pub fn lazy_off_wanted(config: &Config) -> bool {
    config.hermes.enabled() && crate::profile_files::hands_off_home(config).is_none()
}

/// Hermes' default plugins (its live catalog's `default`, 10/12) a BipAgents home never runs: the connector of Hermes'
/// own mobile apps (the BipAgents apps are the phone side). Listed in `plugins.disabled`; its files removed by the
/// installer. (The catalog's other default today, `google`, needs no package and is left to a home that picks Gemini;
/// with lazy installs off none is fetched anyway.)
pub const REFUSED_PLUGINS: [&str; 1] = ["hermes-mobile-app-connector"];

/// `data` with Hermes' own installs off: no lazy installs (default plugins, packages on demand), no plugin update
/// checks, [`REFUSED_PLUGINS`] disabled. Every other key kept. On a server whose root wrote Hermes' managed scope
/// (installer shared_hermes.py `managed_config`: /etc/hermes/config.yaml) the first two are root's there: Hermes strips a
/// managed key from a profile at each save of it (hermes_cli/config.py `_strip_managed_keys_for_save`), so writing it
/// here would only rewrite the file at every start.
pub fn with_installs_off(data: &mut Yaml) {
    with_installs_off_given(data, managed_says_no());
}

/// [`with_installs_off`] knowing whether root's managed scope already says no.
pub fn with_installs_off_given(data: &mut Yaml, managed: bool) {
    if !managed {
        if let Some(security) = data.section("security") {
            security.insert("allow_lazy_installs", Yaml::Bool(false));
        }
    }
    let Some(plugins) = data.section("plugins") else { return };
    if !managed {
        plugins.insert("auto_update_check_hours", Yaml::Int(0));
    }
    match plugins.get_mut("disabled") {
        Some(Yaml::Seq(items)) => {
            for name in REFUSED_PLUGINS {
                if !items.iter().any(|i| i.as_str() == Some(name)) {
                    items.push(Yaml::str(name));
                }
            }
        }
        _ => plugins.insert("disabled", Yaml::Seq(REFUSED_PLUGINS.iter().map(|n| Yaml::str(*n)).collect())),
    }
}

/// Whether Hermes' managed scope (`$HERMES_MANAGED_DIR`, else /etc/hermes: hermes_cli/managed_scope.py) says
/// `allow_lazy_installs: false` for every account of this machine.
pub fn managed_says_no() -> bool {
    let dir = std::env::var("HERMES_MANAGED_DIR").ok().filter(|d| !d.trim().is_empty()).unwrap_or_else(|| "/etc/hermes".into());
    let Ok(text) = std::fs::read_to_string(std::path::Path::new(&dir).join("config.yaml")) else { return false };
    let Ok(data) = crate::agents_admin::pyyaml::load(&text) else { return false };
    let data = crate::agents_admin::pyyaml::to_json(&data);
    data["security"]["allow_lazy_installs"] == serde_json::json!(false)
        && data["plugins"]["auto_update_check_hours"] == serde_json::json!(0)
}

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
/// services off, Hermes' own installs off ([`with_installs_off`]), and Hermes' skills that connect Google, Microsoft or a mailbox their own way (skills_off.rs).
pub fn with_managed_off(data: &mut Yaml) {
    with_nous_off(data);
    with_installs_off(data);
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

    #[test]
    fn hermes_installs_nothing_by_itself() {
        // Hermes 0.23.6's defaults written out, a plugin the person turned off kept
        let mut data = pyyaml::load(
            "security:\n  allow_lazy_installs: true\n  redact_secrets: true\nplugins:\n  disabled: [mine]\n  auto_update_check_hours: 24\n",
        )
        .unwrap();
        with_installs_off_given(&mut data, false);
        let once = data.clone();
        with_installs_off_given(&mut data, false);
        assert_eq!(data, once, "once");
        assert_eq!(
            json(&data),
            serde_json::json!({
                "security": {"allow_lazy_installs": false, "redact_secrets": true},
                "plugins": {"disabled": ["mine", "hermes-mobile-app-connector"], "auto_update_check_hours": 0},
            })
        );
        // root's managed scope says it for every account: only the refused plugin, Hermes would strip the rest at its saves
        let mut managed = pyyaml::load("security:\n  redact_secrets: true\n").unwrap();
        with_installs_off_given(&mut managed, true);
        assert_eq!(
            json(&managed),
            serde_json::json!({"security": {"redact_secrets": true}, "plugins": {"disabled": ["hermes-mobile-app-connector"]}})
        );
        // a config without either section: both written
        let mut bare = pyyaml::load("model:\n  default: glm\n").unwrap();
        with_managed_off(&mut bare);
        let bare = json(&bare);
        assert_eq!(bare["security"]["allow_lazy_installs"], serde_json::json!(false));
        assert_eq!(bare["plugins"]["disabled"], serde_json::json!(["hermes-mobile-app-connector"]));
    }
}
