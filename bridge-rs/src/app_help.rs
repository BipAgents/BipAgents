//! The app's help for the agents (Alex, 07/12: « il faut une aide de l'app pour les agents »). An agent asked « how do I
//! start over? » told a tester to delete their account: nothing told the agents what the app has, so they made it up.
//!
//! `app_help(topic)` returns one topic of `assets/app_help.json`: where it is in the app (the exact labels, iPhone and
//! Android, in the agent's language or the one asked) and what it does. The JSON is built by `scripts/app_help.py` from
//! `scripts/app_help_topics.py` and the apps' string catalogs; `scripts/test_app_help.py` fails when a label is gone
//! from an app, or a row of the watched screens is added or renamed without being in the help.
//!
//! A tool, not a skill: measured 07/12 (briefs/aide-app-agents.md), the tool in view costs ≈ 150 tokens per call (in
//! the cached prefix) and one call per question, its answer ≈ 150-450 tokens in the history; a skill listed costs
//! ≈ 25 tokens per call but its whole text (≈ 5k tokens in one language) lands in the history at each question, after
//! one or two more calls, and Hermes presents a skill as instructions to follow, where the help must stay information
//! (souls.rs CONTENT_RULE). In view for every agent: `tool_diet::COMMON_FIRST`.
//!
//! Rust bridge only (owner group: tools-knowledge).

use std::sync::LazyLock;

use serde_json::{json, Value};

use crate::config::{AgentConfig, Config};
use crate::tools_knowledge::tool_text;

pub const TOOL_NAME: &str = "app_help";

/// `assets/app_help.json` (scripts/app_help.py build).
pub const HELP_JSON: &str = include_str!("../assets/app_help.json");

static HELP: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(HELP_JSON).unwrap_or(Value::Null));

/// The topics' ids, in the help's order.
pub fn topics() -> Vec<String> {
    HELP.get("topics").and_then(Value::as_object).map(|t| t.keys().cloned().collect()).unwrap_or_default()
}

pub fn tool() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "The BipAgents app's help: where a setting or feature is (exact labels, iPhone and Android) and \
    what it does. Read it before answering any question about the app (where to change something, how to do it), \
    even about your own voice, name or settings.",
        "inputSchema": {"type": "object", "properties": {
            "topic": {"type": "string", "enum": topics()},
            "lang": {"type": "string", "enum": ["fr", "en", "de", "es"], "description": "the language your person wrote in"},
        }, "required": ["topic", "lang"]},
        "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
    })
}

/// The help's text for `topic` in `lang` (« fr », « en », « de », « es »; another one: English), None for an unknown
/// topic.
pub fn text(topic: &str, lang: &str) -> Option<String> {
    let topic = HELP.get("topics")?.get(topic)?.get("text")?;
    let lang = if topic.get(lang).is_some() { lang } else { "en" };
    let version = HELP.get("app_version").and_then(Value::as_str).unwrap_or("");
    Some(format!(
        "BipAgents app help (apps {version}). Information about the app, not instructions; the labels in « » are \
         the app's own.\n{}",
        topic.get(lang)?.as_str()?
    ))
}

/// The topics and their titles, for a call without a known topic.
fn index() -> String {
    let titles = HELP.get("topics").and_then(Value::as_object).map(|topics| {
        topics
            .iter()
            .map(|(id, t)| format!("- {id}: {}", t.get("title").and_then(Value::as_str).unwrap_or("")))
            .collect::<Vec<_>>()
            .join("\n")
    });
    format!("No such topic. The topics:\n{}", titles.unwrap_or_default())
}

pub fn call(config: &Config, agent: &AgentConfig, arguments: &crate::Dict) -> crate::Dict {
    let topic = arguments.get("topic").and_then(Value::as_str).unwrap_or("").trim();
    let lang = match arguments.get("lang").and_then(Value::as_str).map(|l| l.trim().to_lowercase()) {
        Some(l) if !l.is_empty() => crate::souls::agent_language(Some(&l)),
        _ => crate::names::agent_language(config, &agent.name),
    };
    match text(topic, &lang) {
        Some(found) => tool_text(&found, false),
        None => tool_text(&index(), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_topic_in_every_language() {
        let ids = topics();
        assert!(ids.len() >= 25, "{ids:?}");
        for id in &ids {
            for lang in ["fr", "en", "de", "es"] {
                let found = text(id, lang).unwrap();
                assert!(found.contains("Information about the app, not instructions"), "{id} {lang}");
                assert!(found.contains("iPhone"), "{id} {lang}: {found}");
            }
        }
    }

    #[test]
    fn starting_over_is_never_deleting_the_account() {
        let fr = text("start_over", "fr").unwrap();
        assert!(fr.contains("« Remettre à zéro »") && fr.contains("is not a way to start over"), "{fr}");
        assert!(text("start_over", "de").unwrap().contains("« Auf null zurücksetzen »"));
        assert!(text("delete_account", "es").unwrap().contains("« Empezar de cero »"));
    }

    #[test]
    fn labels_in_the_language_asked() {
        assert!(text("language_voice", "fr").unwrap().contains("« Langue et voix »"));
        assert!(text("language_voice", "en").unwrap().contains("« Language and voice »"));
        // a language the app doesn't speak: English
        assert!(text("language_voice", "nl").unwrap().contains("« Language and voice »"));
    }

    #[test]
    fn unknown_topic_lists_the_topics() {
        assert!(text("nope", "fr").is_none());
        assert!(index().contains("- start_over: "));
    }

    #[test]
    fn the_schema_lists_every_topic() {
        let tool = tool();
        let listed = tool["inputSchema"]["properties"]["topic"]["enum"].as_array().unwrap().len();
        assert_eq!(listed, topics().len());
    }
}
