//! Review of audit-security-1117 (18/11): tests that describe what should happen (red on c13a3d927 where a finding).

use bipbridge::config::Config;
use bipbridge::{card_place, held_approvals};
use serde_json::{json, Map, Value};

fn config_in(dir: &tempfile::TempDir) -> Config {
    let mut config = Config::with_key("k");
    config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
    config.agents.insert("vie".into(), bipbridge::config::AgentConfig { name: "vie".into(), ..Default::default() });
    bipbridge::store::Store::open(&config.outbox.db_path).unwrap();
    std::fs::write(dir.path().join("family-agent.json"), r#"{"agent":"vie"}"#).unwrap();
    config
}

fn data(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

/// What person_ok.rs `data_of` gives held_approvals for a card (command, summary, detail).
fn card(command: &str, summary: &str, detail: &str) -> Map<String, Value> {
    data(json!({"command": command, "description": summary, "bip_summary": summary, "bip_detail": detail}))
}

/// A routine held a deletion of the person's calendar (critical) and, in the same night, a new note in the person's
/// Obsidian and a terminal command: three different things. Each should be its own card: one « Oui » must not delete
/// the event AND write the note AND run the command. person_ok's held cards are classified by `classify_hermes` (« command »), so
/// card_place.rs `fold` merges them into one card under the first one's sentence.
#[test]
fn a_held_deletion_is_never_folded_with_other_held_requests() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_in(&dir);
    let now = bipbridge::py::time_time();
    let delete = card("calendar_delete ev1", "Vie veut supprimer un événement de ton calendrier : « Dentiste »",
                      "2026-11-20 10:00\n« Dentiste »");
    let send = card("obsidian_create Courses.md", "Vie veut créer une note dans ton Obsidian : « Courses »",
                    "« lait, pain »");
    let shell = data(json!({"command": "rm -rf /tmp/x", "description": "recursive delete", "pattern_key": "recursive delete"}));
    held_approvals::hold(&config, "vie", "run_1", None, &delete, None, now + 3600.0);
    held_approvals::hold(&config, "vie", "run_1", None, &send, None, now + 3600.0);
    held_approvals::hold(&config, "vie", "run_1", None, &shell, None, now + 3600.0);
    let items = held_approvals::pending_items(&config, Some("vie"));
    assert_eq!(items.len(), 3);
    let kinds: Vec<Value> = items.iter().map(|i| i["bip_held"]["kind"].clone()).collect();
    let cards = card_place::fold(&config, items);
    assert_eq!(cards.len(), 3, "folded into one card (held kinds {kinds:?}): {:?}",
               cards.iter().map(|c| c["bip_summary"].clone()).collect::<Vec<_>>());
}

/// A held calendar deletion (nobody follows the turn), the person says « Oui »; the agent, told to call again, says
/// the event's detail in other words: the grant is for that call (the card's command), never the agent's free words in
/// the detail, so the retry finds it. (Was `ask_to_send`'s case until 09/12: no site asks the person any more.)
#[test]
fn a_held_yes_serves_the_retry_whatever_words_the_agent_uses() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_in(&dir);
    let now = bipbridge::py::time_time();
    let summary = "Vie veut supprimer un événement de ton calendrier : « Dentiste »";
    let first = card("calendar_delete ev1", summary, "Ce que l’agent dit : « le dentiste de mardi »");
    let retry = card("calendar_delete ev1", summary, "Ce que l’agent dit : « rendez-vous dentiste »");
    let (held, _) = held_approvals::hold(&config, "vie", "run_1", None, &first, None, now + 3600.0);
    held_approvals::answer(&config, "vie", &held.id, true).unwrap();
    let grant = held_approvals::take_grant(&config, "vie", "calendar_delete ev1", &held_approvals::args_sha(&retry));
    assert!(grant.is_some(), "the person's « Oui » not found by the retry");
}
