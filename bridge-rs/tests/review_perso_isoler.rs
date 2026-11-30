//! Independent review (perso, 30/11) of `fix-perso-isoler` at 6d8734010 (« Isoler », one switch, Alex 30/11 in
//! passation-pro/liste-1-2.md). Each test says what Alex's rule expects; each one is red on 6d8734010.

use std::collections::BTreeMap;
use std::sync::Arc;

use bipbridge::agents_admin::Run;
use bipbridge::config::{AgentConfig, Config};
use serde_json::{json, Value};

fn config_in(dir: &std::path::Path) -> Config {
    let mut config = Config::with_key("k".repeat(40));
    config.outbox.db_path = dir.join("data/bridge.db").to_string_lossy().into_owned();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    config.cloud = false;
    config
}

/// A self-hosted place whose agents run on the person's own model (Ollama), so only « Isoler » and the lists decide.
fn own_model_place(dir: &std::path::Path, agents: &[&str]) -> Config {
    let mut config = config_in(dir);
    let hub = dir.join("hub");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::write(hub.join("config.yaml"), "model:\n  provider: ollama\n  default: qwen3\n").unwrap();
    config.hermes.home = hub.to_string_lossy().into_owned();
    for name in agents {
        config.agents.insert((*name).into(), AgentConfig { name: (*name).into(), ..Default::default() });
    }
    config
}

/// `agent`'s own model, as a model changed by the app or by SSH writes it.
fn set_model(config: &Config, agent: &str, provider: &str, model: &str) {
    let folder = std::path::PathBuf::from(&config.hermes.home).join("profiles").join(agent);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.yaml"), format!("model:\n  provider: {provider}\n  default: {model}\n")).unwrap();
}

fn dict(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap()
}

/// A Run that records nothing and starts no Hermes.
fn quiet_run() -> Run {
    Arc::new(|_args: Vec<String>, _env: BTreeMap<String, String>| Box::pin(async { Ok(String::new()) }))
}

fn mailbox_agents(config: &Config, id: &str) -> Vec<String> {
    bipbridge::mailbox::of(config)
        .read()
        .unwrap()
        .into_iter()
        .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|a| a.get("agents").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// R1 (M2 of the author, confirmed): « Isoler » on an agent on the person's own model, then « Ne plus isoler »
/// (Alex 30/11: « isoler retire aussi leurs outils privés »; apply_isolation's doc: « taken out, it gets back what
/// isolation had turned off »). A mailbox the person had limited to that agent (« limité ») is emptied for good by
/// tool_access::sync while it is isolated, and never given back: the person must find every tool again and tick it.
/// Expected: taken out of isolation, the agent has its limited mailbox again (as its Carnet and Outlook come back).
#[tokio::test]
async fn perso_r1_taken_out_of_isolation_never_gets_its_limited_mailbox_back() {
    let dir = tempfile::tempdir().unwrap();
    let config = own_model_place(dir.path(), &["budget", "vie"]);
    let vie = config.agent(Some("vie")).unwrap().clone();
    let boxes = bipbridge::mailbox::of(&config);
    boxes.write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": ["vie"]}))]).unwrap();
    let run = quiet_run();
    bipbridge::tool_access::sync(&config, &run).await;
    assert_eq!(mailbox_agents(&config, "acc1"), ["vie"], "1.1's list kept, « limité » to Vie");
    // « Isoler » (rules_live::isolate does apply_isolation, then after_change → tool_access::sync)
    bipbridge::agent_shared_memory::apply_isolation(&config, &vie, true, 1.0).unwrap();
    bipbridge::tool_access::sync(&config, &run).await;
    assert!(mailbox_agents(&config, "acc1").is_empty(), "isolated: out of the mailbox");
    // « Ne plus isoler »
    bipbridge::agent_shared_memory::apply_isolation(&config, &vie, false, 2.0).unwrap();
    bipbridge::tool_access::sync(&config, &run).await;
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &vie), "taken out");
    assert_eq!(
        mailbox_agents(&config, "acc1"),
        ["vie"],
        "taken out of isolation, Vie never gets back the mailbox the person had limited to it"
    );
}

/// R2 (migration, real case of a 1.1 place): rules version 1 under « Certains » (every place made before 21/11,
/// Alex's and his wife's) isolate, at the 1.2 start (rules::migrate_v1), every agent of the person's that had no pair
/// — the health agent always (health agents never had links). That « isolated » meant « no links » until 29/11; since
/// this branch it means « no private tool, no Carnet, no Health », and migrate_isolation applies it. Result: the
/// person's health agent loses Health and its mailbox at the update, though the person never chose « Isoler ».
/// Expected (Alex 30/11: « isolé par défaut sur un modèle extérieur … ; pas isolé pour les autres »): an agent on the
/// person's own model the person never isolated keeps Health and its tools.
#[test]
fn perso_r2_a_1_1_health_agent_without_links_loses_health_and_its_tools_at_the_update() {
    let dir = tempfile::tempdir().unwrap();
    let config = own_model_place(dir.path(), &["budget", "sante", "vie"]);
    let data = std::path::PathBuf::from(config.data_dir());
    // 1.1's rules: « Certains », Vie and Budget linked, Santé (the health agent) with no pair, nobody « à l'écart »
    std::fs::write(
        data.join("agent-rules.json"),
        r#"{"version": 1, "write": "some", "pairs": [["vie", "budget"], ["budget", "vie"]], "read": "some", "reads": [["vie", "budget"]]}"#,
    )
    .unwrap();
    bipbridge::health::set_enabled(&config, "sante", true).unwrap();
    bipbridge::mailbox::of(&config)
        .write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": ["sante", "vie"]}))])
        .unwrap();
    let sante = config.agent(Some("sante")).unwrap().clone();
    assert!(!bipbridge::agent_shared_memory::outside_now(&config, &sante).is_some(), "the person's own model");
    // the 1.2 start (app.rs create_app): the rules first, then the « Isoler » migration
    bipbridge::rules::at_start(&config).unwrap();
    bipbridge::agent_shared_memory::migrate_isolation(&config);
    assert!(bipbridge::health::enabled(&config, "sante"), "Santé lost Health at the update (never isolated by the person)");
    assert!(
        !bipbridge::agent_shared_memory::isolated_now(&config, &sante),
        "Santé is isolated after the update: none of its private tools (its mailbox), though the person never chose it"
    );
}

/// R3: the person's own « Isoler » on an agent on an outside model they had taken out of isolation (Oui) is undone,
/// without a word, when the model comes back to the person's own: guard_place gives back what `outside[agent].off`
/// notes, and apply_isolation noted the person's isolation there. Until 30/11 (rules_live::isolate,
/// `person_set(LINKS)`): « the person's own choice from now on (an outside model's default no longer brings it
/// back) ». Expected: still isolated, its Carnet still off, as the person chose.
#[test]
fn perso_r3_the_persons_isoler_on_an_outside_model_is_undone_by_a_return_to_the_own_model() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = own_model_place(dir.path(), &["vie"]);
    config.agents.insert("gpt".into(), AgentConfig { name: "gpt".into(), ..Default::default() });
    set_model(&config, "gpt", "openai-codex", "gpt-6.1");
    let gpt = config.agent(Some("gpt")).unwrap().clone();
    bipbridge::agent_shared_memory::guard_full(&config, &gpt);
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &gpt), "isolated by default on OpenAI");
    // « Ne plus isoler » → Oui (the yes kept for OpenAI)
    bipbridge::agent_shared_memory::apply_isolation(&config, &gpt, false, 1.0).unwrap();
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &gpt) && bipbridge::notebook::enabled(&config, "gpt"));
    // the person isolates it again, on purpose
    bipbridge::agent_shared_memory::apply_isolation(&config, &gpt, true, 2.0).unwrap();
    assert!(bipbridge::rules::isolated(&config, "gpt") && !bipbridge::notebook::enabled(&config, "gpt"));
    // its model comes back to the person's own (Ollama)
    set_model(&config, "gpt", "ollama", "qwen3");
    bipbridge::agent_shared_memory::guard_full(&config, &gpt);
    assert!(
        bipbridge::agent_shared_memory::isolated_now(&config, &gpt) && bipbridge::rules::isolated(&config, "gpt"),
        "the person's « Isoler » undone by the return to the own model (its private tools and links open again)"
    );
    assert!(!bipbridge::notebook::enabled(&config, "gpt"), "its Carnet back on although the person isolated it");
}

/// R4 (« un autre fournisseur isole de nouveau l'agent, tout de suite »): taken out of isolation for OpenAI, the agent
/// goes to another outside provider by SSH (or, for an agent set up by hand, by the only way its model ever changes).
/// isolated_now says isolated at once, but its exchanges with the other agents (rules.rs `may_write`, which reads only
/// `rules.isolated`) and its Carnet stay open until the next guard (every 15 s). Expected: no exchange with the other
/// agents as soon as isolated_now says isolated.
#[test]
fn perso_r4_another_outside_provider_keeps_the_exchanges_open_until_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = own_model_place(dir.path(), &["vie"]);
    config.agents.insert("gpt".into(), AgentConfig { name: "gpt".into(), ..Default::default() });
    set_model(&config, "gpt", "openai-codex", "gpt-6.1");
    let gpt = config.agent(Some("gpt")).unwrap().clone();
    bipbridge::agent_shared_memory::guard_full(&config, &gpt);
    bipbridge::agent_shared_memory::apply_isolation(&config, &gpt, false, 1.0).unwrap();
    assert!(bipbridge::rules::allows(&config, "gpt", "vie"), "out of isolation for OpenAI: it writes to Vie");
    // another outside provider, written by SSH (no route, so no guard before the write)
    set_model(&config, "gpt", "anthropic", "claude-sonnet-4");
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &gpt), "isolated again at once");
    assert!(
        !bipbridge::rules::allows(&config, "gpt", "vie") && !bipbridge::rules::allows(&config, "vie", "gpt"),
        "isolated_now says isolated, but gpt and Vie still exchange (until the next guard)"
    );
}
