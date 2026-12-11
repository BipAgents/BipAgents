//! Nous' hosted services off (no_nous.rs, 8/12): at the bridge's start every profile it manages, the hub's own config
//! (every new agent and spare is cloned from it) and each space's get `tools.connectors.enabled: false`,
//! `nous.guest: false`, `model_catalog.enabled: false` and the `connections` toolset disabled, the existing profiles
//! and the spares made before included (the migration at the next update); a Hermes the person brought is left byte
//! for byte. Hermes' skills that sign in to Google or Microsoft their own way go off with them (skills_off.rs).

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bipbridge::agents_admin::pyyaml;
use bipbridge::config::{parse_config, Config};
use serde_json::{json, Value};

/// A profile as an earlier bridge left it: the diet, the person's own keys, Hermes' connectors on, a skill of the
/// agent's own turned off.
const VIE: &str = "# Hermes Agent configuration\nmodel:\n  default: glm-5.3-flash  # the offer's\n  provider: custom\nagent:\n  max_turns: 60\n  disabled_toolsets:\n  - cronjob\ntools:\n  connectors:\n    enabled: true\n  tool_search:\n    defer:\n    - '!bipagents'\nskills:\n  disabled:\n  - plant-care\n";
const CUISINE: &str = "model:\n  default: glm-5.3-flash\n";
const HUB: &str = "model:\n  provider: custom\ngateway:\n  multiplex_profiles: true\n";

fn config(tmp: &Path, existing: bool) -> Config {
    let home = tmp.join(".hermes");
    // `agent_0123abcd`: a spare an earlier bridge made (agent_pool.rs), no agent yet
    for (name, text) in [("vie", VIE), ("cuisine", CUISINE), ("agent_0123abcd", CUISINE)] {
        std::fs::create_dir_all(home.join("profiles").join(name)).unwrap();
        std::fs::write(home.join("profiles").join(name).join("config.yaml"), text).unwrap();
    }
    std::fs::write(home.join("config.yaml"), HUB).unwrap();
    let space = tmp.join("spaces/lea");
    std::fs::create_dir_all(space.join("profiles/lea")).unwrap();
    std::fs::write(space.join("config.yaml"), HUB).unwrap();
    std::fs::write(space.join("profiles/lea/config.yaml"), CUISINE).unwrap();
    let path = tmp.join("bridge.toml");
    std::fs::write(&path, "# bridge\n").unwrap();
    if existing {
        std::fs::write(tmp.join("existing-hermes.json"), r#"{"preexisting": true, "gateway": "service"}"#).unwrap();
    }
    let mut data = common::config_dict(tmp, &common::Urls::default());
    data["hermes"] = json!({"bin": "/opt/hermes", "home": home.to_string_lossy(), "hub_url": "http://127.0.0.1:8642"});
    for name in ["Vie", "Cuisine"] {
        data["agents"][name] = json!({"hermes_url": format!("http://127.0.0.1:8642/p/{}", name.to_lowercase()),
                                     "hermes_key": "b".repeat(32)});
    }
    if !existing {
        data["agents"]["Lea"] = json!({"hermes_url": "http://127.0.0.1:8652/p/lea", "hermes_key": "c".repeat(32),
                                      "space": space.to_string_lossy()});
    }
    let config = parse_config(&data, Some(&path.to_string_lossy())).unwrap();
    bipbridge::profile_files::set_hands_off(bipbridge::profile_files::hands_off_home(&config));
    config
}

fn load(path: &Path) -> Value {
    pyyaml::to_json(&pyyaml::load(&std::fs::read_to_string(path).unwrap()).unwrap())
}

fn assert_off(path: &Path) {
    let data = load(path);
    assert_eq!(data["tools"]["connectors"]["enabled"], json!(false), "{path:?}");
    assert_eq!(data["nous"]["guest"], json!(false), "{path:?}");
    assert_eq!(data["model_catalog"]["enabled"], json!(false), "{path:?}");
    let off = data["agent"]["disabled_toolsets"].as_array().cloned().unwrap_or_default();
    assert!(off.contains(&json!("connections")), "{path:?}: {off:?}");
    let skills = data["skills"]["disabled"].as_array().cloned().unwrap_or_default();
    assert!(bipbridge::skills_off::OFF.iter().all(|s| skills.contains(&json!(s))), "{path:?}: {skills:?}");
    // Hermes installs nothing by itself (10/12): no default plugins, no packages on demand, no plugin update checks
    assert_eq!(data["security"]["allow_lazy_installs"], json!(false), "{path:?}");
    assert_eq!(data["plugins"]["auto_update_check_hours"], json!(0), "{path:?}");
    assert!(data["plugins"]["disabled"].as_array().is_some_and(|d| d.contains(&json!("hermes-mobile-app-connector"))), "{path:?}");
}

/// Every file under `root`, by its path (the bridge's empty lock files left out).
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with(".bipagents-profile.lock") {
                continue;
            }
            if path.is_dir() {
                out.insert(path.strip_prefix(root).unwrap().join(""), Vec::new());
                walk(root, &path, out);
            } else {
                out.insert(path.strip_prefix(root).unwrap().to_path_buf(), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn every_profile_the_bridge_manages_and_its_hubs_get_nous_off_once() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path();
    let config = config(tmp, false);
    let home = tmp.join(".hermes");
    bipbridge::profile_files::reconcile_all(&config);
    for path in [
        home.join("profiles/vie/config.yaml"),
        home.join("profiles/cuisine/config.yaml"),
        home.join("profiles/agent_0123abcd/config.yaml"),
        home.join("config.yaml"),
        tmp.join("spaces/lea/config.yaml"),
        tmp.join("spaces/lea/profiles/lea/config.yaml"),
    ] {
        assert_off(&path);
    }
    // an existing profile (the migration): its own keys kept, Hermes' « yes » turned « no », cronjob still off
    let vie = load(&home.join("profiles/vie/config.yaml"));
    assert_eq!(vie["model"]["default"], json!("glm-5.3-flash"));
    assert_eq!(vie["agent"]["disabled_toolsets"], json!(["cronjob", "connections"]));
    assert!(!vie["tools"]["order_first"].as_array().is_some_and(|o| o.contains(&json!("manage_connections"))));
    assert_eq!(vie["skills"]["disabled"][0], json!("plant-care")); // the agent's own skill still off
    // the hub: only these keys added, its own settings kept
    let hub = load(&home.join("config.yaml"));
    assert_eq!(hub["gateway"], json!({"multiplex_profiles": true}));
    // a second start writes nothing
    let before = tree(tmp);
    bipbridge::profile_files::reconcile_all(&config);
    assert!(tree(tmp) == before, "a second pass changed a file");
}

#[test]
fn a_hermes_the_person_brought_is_left_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path();
    let config = config(tmp, true);
    let home = tmp.join(".hermes");
    let before = tree(&home);
    // not even the bridge's lock file in their Hermes' own folder (review of 8/12)
    assert!(!bipbridge::no_nous::homes_off(&config));
    assert!(!home.join(".bipagents-profile.lock").exists());
    bipbridge::profile_files::reconcile_all(&config);
    bipbridge::no_nous::homes_off(&config);
    assert!(tree(&home) == before, "their Hermes changed");
    assert_eq!(std::fs::read_to_string(home.join("profiles/vie/config.yaml")).unwrap(), VIE);
}

/// A bridge without a hub of its own (`[hermes]` without its command or address): `~/.hermes` is the person's, never
/// written, not even a lock file (review of 8/12).
#[test]
fn without_a_hub_the_person_s_hermes_is_not_touched() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path();
    let mut config = config(tmp, false);
    config.hermes.hub_url.clear();
    let home = tmp.join(".hermes");
    let before = tree(&home);
    assert!(!bipbridge::no_nous::homes_off(&config));
    assert!(tree(&home) == before && !home.join(".bipagents-profile.lock").exists());
}

/// An agent set up by hand (not served by this bridge's hub nor a space): its profile is its administrator's, no
/// Nous key nor skill turned off there (review of 8/12).
#[test]
fn an_agent_set_up_by_hand_keeps_its_own_nous_settings() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path();
    let mut config = config(tmp, false);
    let (key, mut agent) =
        config.agents.iter().find(|(_, a)| a.name.eq_ignore_ascii_case("vie")).map(|(k, a)| (k.clone(), a.clone())).unwrap();
    agent.hermes_url = "http://192.168.1.20:8642".into();
    config.agents.insert(key, agent.clone());
    assert!(bipbridge::shares::profile_dir(&config, &agent).is_none());
    bipbridge::profile_files::reconcile(&config, &agent).unwrap();
    let vie = load(&tmp.join(".hermes/profiles/vie/config.yaml"));
    assert_eq!(vie["tools"]["connectors"]["enabled"], json!(true), "{vie}");
    assert!(vie.get("nous").is_none() && vie.get("model_catalog").is_none(), "{vie}");
    assert_eq!(vie["skills"]["disabled"], json!(["plant-care"]), "{vie}");
}

#[test]
fn the_hermes_commands_of_a_managed_install_install_nothing_by_themselves() {
    // a Hermes the person brought: their commands as they set them (nothing set by this bridge)
    let theirs = tempfile::tempdir().unwrap();
    assert!(!bipbridge::no_nous::lazy_off_wanted(&config(theirs.path(), true)));
    // ours: every Hermes command the bridge runs inherits Hermes' own switch (10/12), set before the runtime starts
    let ours = tempfile::tempdir().unwrap();
    assert!(bipbridge::no_nous::lazy_off_wanted(&config(ours.path(), false)));
    let main_cli = include_str!("../src/main_cli.rs");
    let set = main_cli.find("std::env::set_var(crate::no_nous::LAZY_OFF_ENV").expect("set in main_cli");
    let runtime = main_cli.find("tokio::runtime::Builder::new_current_thread()").expect("the runtime");
    assert!(set < runtime, "the environment is set before the runtime's threads exist");
    assert!(!include_str!("../src/app.rs").contains("set_var(crate::no_nous"), "never with the runtime running");
}
