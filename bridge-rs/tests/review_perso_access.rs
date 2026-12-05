//! Independent review (perso, 30/11) of `bridge-access-1-2` at 5abfa64a0: its red tests, green since fix-perso-isoler
//! (D1: a mail routine of an agent that lost the mailbox; D2: « Isoler », the one switch, Alex 30/11).
//! Each test says what Alex's rules (liste-1-2.md) expect.

use bipbridge::config::{AgentConfig, Config};
use serde_json::{json, Value};

fn config_in(dir: &std::path::Path) -> Config {
    let mut config = Config::with_key("k".repeat(40));
    config.outbox.db_path = dir.join("data/bridge.db").to_string_lossy().into_owned();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    config.cloud = false;
    config
}

fn dict(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap()
}

/// D1 (routines et veilleurs): a « Quand un e-mail arrive » routine keeps reading the new mails of a mailbox the
/// agent no longer may read. The bridge takes the agent out of the mailbox's list when it goes to an outside model
/// with « Outils privés » off, when it is shared with a relative, or when the person limits the tool
/// (tool_access::sync / set_agents) — but triggers_mail::offer queues each new mail's text for its routine all the
/// same, and triggers::fire gives it to the agent's turn (so to its model). Expected: nothing queued once the agent
/// is out of the mailbox's list.
#[test]
fn perso_d1_mail_routine_keeps_feeding_a_mailbox_the_agent_lost() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config_in(dir.path());
    config.agents.insert("gpt".into(), AgentConfig { name: "gpt".into(), ..Default::default() });
    let boxes = bipbridge::mailbox::of(&config);
    boxes.write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": ["gpt"]}))]).unwrap();
    let fields = bipbridge::triggers::Fields {
        name: Some("Factures".into()),
        prompt: Some("Range les factures".into()),
        kind: Some(bipbridge::triggers::MAIL.into()),
        mail: Some(bipbridge::triggers::MailFilter { account: "acc1".into(), ..Default::default() }),
        ..Default::default()
    };
    let t = bipbridge::triggers::create(&config, "gpt", &fields, "person").expect("made while gpt reads the mailbox");
    // what tool_access::sync writes when gpt goes outside (« Outils privés » off), is shared, or the tool is limited
    boxes.write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": []}))]).unwrap();
    assert!(boxes.of_agent("gpt").unwrap().is_empty(), "gpt no longer reads acc1");
    let event = bipbridge::triggers::Event {
        kind: bipbridge::triggers::MAIL.into(),
        message_id: "<1@banque.example>".into(),
        from: "banque@banque.example".into(),
        subject: "Votre relevé".into(),
        text: "IBAN FR76 ... solde 12 345,67 €".into(),
        ..Default::default()
    };
    let queued = bipbridge::triggers_mail::offer(&config, "acc1", &event);
    let pending = bipbridge::triggers::get(&config, &t.id).unwrap().pending.len();
    assert_eq!(
        (queued, pending),
        (0, 0),
        "a mail of acc1 queued for gpt's routine although gpt can no longer read acc1 (its text goes to gpt's model)"
    );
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

/// The place's agents on the person's own model (Ollama), so only the mailbox's list and « Isoler » decide.
fn own_model_place(dir: &std::path::Path) -> Config {
    let mut config = config_in(dir);
    let hub = dir.join("hub");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::write(hub.join("config.yaml"), "model:\n  provider: ollama\n  default: qwen3\n").unwrap();
    config.hermes.home = hub.to_string_lossy().into_owned();
    config.agents.insert("vie".into(), AgentConfig { name: "vie".into(), ..Default::default() });
    config
}

fn mail_routine(config: &Config, agent: &str) -> bipbridge::triggers::Trigger {
    let fields = bipbridge::triggers::Fields {
        name: Some("Factures".into()),
        prompt: Some("Range les factures".into()),
        kind: Some(bipbridge::triggers::MAIL.into()),
        mail: Some(bipbridge::triggers::MailFilter { account: "acc1".into(), ..Default::default() }),
        ..Default::default()
    };
    bipbridge::triggers::create(config, agent, &fields, "person").expect("made while it reads the mailbox")
}

fn a_mail(n: u32) -> bipbridge::triggers::Event {
    bipbridge::triggers::Event {
        kind: bipbridge::triggers::MAIL.into(),
        message_id: format!("<{n}@banque.example>"),
        from: "banque@banque.example".into(),
        subject: "Votre relevé".into(),
        text: "solde 12 345,67 €".into(),
        ..Default::default()
    }
}

/// D1 bis: on the person's own model (not isolated by default), the mailbox's list alone decides: a mail is offered
/// while the agent has the mailbox, not once it was taken out of the list.
#[test]
fn perso_d1_bis_on_own_model_the_mailbox_list_decides() {
    let dir = tempfile::tempdir().unwrap();
    let config = own_model_place(dir.path());
    let vie = config.agent(Some("vie")).unwrap().clone();
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &vie), "its own model: not isolated");
    let boxes = bipbridge::mailbox::of(&config);
    boxes.write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": ["vie"]}))]).unwrap();
    let t = mail_routine(&config, "vie");
    assert_eq!(bipbridge::triggers_mail::offer(&config, "acc1", &a_mail(1)), 1, "it reads acc1: queued");
    boxes.write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": []}))]).unwrap();
    assert_eq!(bipbridge::triggers_mail::offer(&config, "acc1", &a_mail(2)), 0, "out of acc1's list: not queued");
    assert_eq!(bipbridge::triggers::get(&config, &t.id).unwrap().pending.len(), 1);
}

/// « Isoler » on an agent on the person's own model (Alex 30/11): isolating it takes its private tools too (its mail
/// routine gets nothing, no tool « pour tous », no Outlook), its Carnet and its links; taking it out gives them back.
#[test]
fn perso_isoler_a_normal_agent_closes_its_private_tools_and_gives_them_back() {
    let dir = tempfile::tempdir().unwrap();
    let config = own_model_place(dir.path());
    let vie = config.agent(Some("vie")).unwrap().clone();
    let boxes = bipbridge::mailbox::of(&config);
    boxes.write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": ["vie"]}))]).unwrap();
    mail_routine(&config, "vie");
    assert!(bipbridge::notebook::enabled(&config, "vie"));
    bipbridge::agent_shared_memory::apply_isolation(&config, &vie, true, 1.0).unwrap();
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &vie));
    assert!(bipbridge::rules::isolated(&config, "vie"), "out of the other agents");
    assert!(!bipbridge::notebook::enabled(&config, "vie"), "its Carnet off");
    assert!(!bipbridge::agent_shared_memory::outlook_allowed(&config, &vie), "no Outlook");
    assert_eq!(bipbridge::tool_access::never_why(&config, &vie), Some("isolated"), "no tool « pour tous »");
    assert_eq!(bipbridge::triggers_mail::offer(&config, "acc1", &a_mail(1)), 0, "isolated: its routine gets no mail");
    assert_eq!(bipbridge::agent_shared_memory::view(&config, &vie), Some(json!({"on": true, "outside": null, "locked": false})));
    // taken out (no question: its model is the person's own)
    bipbridge::agent_shared_memory::apply_isolation(&config, &vie, false, 2.0).unwrap();
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &vie));
    assert!(!bipbridge::rules::isolated(&config, "vie") && bipbridge::notebook::enabled(&config, "vie"), "given back");
    assert_ne!(bipbridge::tool_access::never_why(&config, &vie), Some("isolated"));
    assert_eq!(bipbridge::triggers_mail::offer(&config, "acc1", &a_mail(2)), 1, "its routine gets the mail again");
}

/// Review R2 of fix-perso-isoler, from rules as a place made before 21/11 had them (no agent-rules.json: its pairs in
/// peers.json, « Certains »): at the update, an agent with no pair, the health agent and an agent whose shared memory
/// was off keep Health, Carnet and their tools (none of them chose « Isoler »); only « à l'écart » (a version 1
/// file's choice) is isolated in the new sense. The health agent talks to the others like any agent (Alex 05/12).
#[test]
fn perso_r2_bis_the_update_from_rules_of_before_21_11_isolates_only_what_the_person_chose() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = own_model_place(dir.path());
    for name in ["budget", "sante", "maison", "secret"] {
        config.agents.insert(name.into(), AgentConfig { name: name.into(), ..Default::default() });
    }
    let data = std::path::PathBuf::from(config.data_dir());
    std::fs::write(data.join("peers.json"), r#"{"links": [["vie", "budget"], ["budget", "vie"], ["vie", "secret"]]}"#).unwrap();
    std::fs::write(data.join("shares.json"), r#"{"reads": [["vie", "budget"]]}"#).unwrap();
    std::fs::write(data.join("agent_shared_memory.json"), r#"{"off": ["secret"]}"#).unwrap();
    bipbridge::health::set_enabled(&config, "sante", true).unwrap();
    bipbridge::mailbox::of(&config)
        .write(&[dict(json!({"id": "acc1", "label": "Perso", "agents": ["maison", "sante", "secret"]}))])
        .unwrap();
    bipbridge::rules::at_start(&config).unwrap();
    bipbridge::agent_shared_memory::migrate_isolation(&config);
    for name in ["vie", "budget", "sante", "maison", "secret"] {
        let agent = config.agent(Some(name)).unwrap().clone();
        assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &agent), "{name} isolated though nobody chose it");
        assert!(bipbridge::notebook::enabled(&config, name), "{name} lost its Carnet");
        assert!(bipbridge::triggers::reads_mailbox(&config, name, "acc1") || !["maison", "sante", "secret"].contains(&name),
            "{name} lost its mailbox");
    }
    assert!(bipbridge::health::enabled(&config, "sante"), "the health agent lost Health");
    assert!(bipbridge::rules::allows(&config, "vie", "sante"), "the health agent: no rule of its own (Alex 05/12)");
    assert!(bipbridge::rules::allows(&config, "vie", "maison"), "1.2: the person's agents talk to each other");
    assert!(bipbridge::agent_shared_memory::read(&config).off.contains(&"secret".to_string()), "its shared memory off as before");
}

/// The same from a version 1 file: « à l'écart » was the person's choice, so that agent is isolated in the new sense
/// (its Carnet off); the others keep what they had.
#[test]
fn perso_r2_ter_a_version_1_file_isolates_the_agent_a_l_ecart_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = own_model_place(dir.path());
    for name in ["budget", "coin", "maison"] {
        config.agents.insert(name.into(), AgentConfig { name: name.into(), ..Default::default() });
    }
    let data = std::path::PathBuf::from(config.data_dir());
    std::fs::write(
        data.join("agent-rules.json"),
        r#"{"version": 1, "write": "some", "pairs": [["vie", "budget"]], "read": "none", "reads": [], "aside": ["coin"]}"#,
    )
    .unwrap();
    bipbridge::rules::at_start(&config).unwrap();
    bipbridge::agent_shared_memory::migrate_isolation(&config);
    let coin = config.agent(Some("coin")).unwrap().clone();
    assert!(bipbridge::agent_shared_memory::isolated_now(&config, &coin) && !bipbridge::notebook::enabled(&config, "coin"));
    let maison = config.agent(Some("maison")).unwrap().clone();
    assert!(!bipbridge::agent_shared_memory::isolated_now(&config, &maison) && bipbridge::notebook::enabled(&config, "maison"));
}
