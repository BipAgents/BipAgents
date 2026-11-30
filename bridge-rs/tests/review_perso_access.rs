//! Independent review (perso, 30/11) of `bridge-access-1-2` at 5abfa64a0: its red tests, green since fix-perso-isoler
//! (D1: a mail routine of an agent that lost the mailbox; D2: « Isoler », the one switch, Alex 30/11).
//! Each test says what Alex's rules (liste-1-2.md) expect.

use bipbridge::config::{AgentConfig, Config};
use serde_json::json;

fn config_in(dir: &std::path::Path) -> Config {
    let mut config = Config::with_key("k".repeat(40));
    config.outbox.db_path = dir.join("data/bridge.db").to_string_lossy().into_owned();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    config.cloud = false;
    config
}

/// D2 (exception R0), as Alex decided on 30/11 (one switch « Isoler »): an agent the bridge does not run itself (set
/// up by hand: `host_home`, or a profile of a Hermes the person brought) on an outside model is isolated by default:
/// it gets none of the person's private tools (Outlook here) until the person takes it out of isolation, knowingly.
#[test]
fn perso_d2_by_hand_agent_on_outside_model_gets_outlook_with_no_question() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config_in(dir.path());
    config.hermes.home = dir.path().join("hub").to_string_lossy().into_owned();
    let home = dir.path().join("own-hermes");
    std::fs::create_dir_all(home.join("profiles/perso")).unwrap();
    std::fs::write(home.join("profiles/perso/config.yaml"), "model:\n  provider: openai-codex\n  default: gpt-6.1\n").unwrap();
    config.agents.insert(
        "perso".into(),
        AgentConfig { name: "perso".into(), host_home: Some(home.to_string_lossy().into_owned()), ..Default::default() },
    );
    let perso = config.agent(Some("perso")).unwrap().clone();
    assert!(bipbridge::agent_shared_memory::outside_now(&config, &perso).is_some(), "its model is outside (OpenAI)");
    assert_eq!(
        bipbridge::agent_shared_memory::view(&config, &perso).map(|v| v["on"].clone()),
        Some(json!(true)),
        "« Isoler » on its page, on by default"
    );
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &perso), "isolated by default");
    assert!(
        !bipbridge::agent_shared_memory::outlook_allowed(&config, &perso),
        "Outlook given to an agent on OpenAI while it is isolated (no question asked)"
    );
    bipbridge::agent_shared_memory::guard_full(&config, &perso);
    assert!(!bipbridge::agent_shared_memory::outlook_allowed(&config, &perso), "still isolated after the guard");
    // « Oui »: the person takes it out of isolation, knowingly
    bipbridge::agent_shared_memory::apply_isolation(&config, &perso, false, 1.0).unwrap();
    assert!(bipbridge::agent_shared_memory::outlook_allowed(&config, &perso), "taken out of isolation: Outlook as chosen");
}

/// D2 bis: the same for an agent whose model the bridge cannot tell (« in doubt, it protects », review C1): an agent
/// of a Hermes the bridge does not run (no hub, its profile unreadable) is isolated by default.
#[test]
fn perso_d2_unmanaged_agent_on_unknown_model_gets_outlook_with_no_question() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config_in(dir.path());
    config.hermes.home = dir.path().join("hub").to_string_lossy().into_owned();
    config.agents.insert(
        "wellness".into(),
        AgentConfig { name: "wellness".into(), hermes_url: "http://127.0.0.1:9".into(), ..Default::default() },
    );
    let wellness = config.agent(Some("wellness")).unwrap().clone();
    assert_eq!(
        bipbridge::agent_shared_memory::outside_now(&config, &wellness).map(|o| o.0),
        Some(bipbridge::outside_model::UNKNOWN.to_string()),
        "a model it cannot tell"
    );
    assert_eq!(
        bipbridge::agent_shared_memory::view(&config, &wellness).map(|v| v["on"].clone()),
        Some(json!(true)),
        "« Isoler » on its page, on by default"
    );
    assert!(
        !bipbridge::agent_shared_memory::outlook_allowed(&config, &wellness),
        "Outlook given to an agent on a model nobody can tell while it is isolated (no question asked)"
    );
}
