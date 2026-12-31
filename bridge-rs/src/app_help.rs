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
/// How its answers start: the app's own words, never outside content (tool_answers.rs `outside_content`).
pub const HEAD: &str = "BipAgents app help";

/// `assets/app_help.json` (scripts/app_help.py build).
pub const HELP_JSON: &str = include_str!("../assets/app_help.json");

static HELP: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(HELP_JSON).unwrap_or(Value::Null));

/// The whole help (its `screens` are open_screen.rs's).
pub fn help() -> &'static Value {
    &HELP
}

/// The topics' ids, in the help's order.
pub fn topics() -> Vec<String> {
    HELP.get("topics").and_then(Value::as_object).map(|t| t.keys().cloned().collect()).unwrap_or_default()
}

/// `config`: its screens are those this place has (None: every one).
pub fn tool(config: Option<&Config>) -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "The BipAgents app's help: where a setting or feature is (exact labels, iPhone and Android) and \
    what it does. Read it before answering any question about the app (where to change something, how to do it), \
    even about your own voice, name or settings, or when asked whether or how to connect or open something (Gmail, a \
    calendar, a drive, Notion…).",
        "inputSchema": {"type": "object", "properties": {
            "topic": {"type": "string", "enum": topics()},
            "lang": {"type": "string", "enum": ["fr", "en", "de", "es"], "description": "the language your person wrote in"},
            "screen": {"type": "string", "enum": crate::open_screen::ids(config),
                       "description": "the screen your answer is about, a card under your reply opens it; for an app or tool, its own (tools.…)"},
        }, "required": ["topic", "lang", "screen"]},
        "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
    })
}

/// The help's text for `topic` in `lang` (« fr », « en », « de », « es »; another one: English), None for an unknown
/// topic.
pub fn text(topic: &str, lang: &str) -> Option<String> {
    // Bridge behaviour in addition to the labels generated from the released apps.
    let extra = match topic {
        "family_agent" => " With that switch on, the person's agents can also ask it in the common conversation. Everyone there sees the exchange.",
        "invite_family" => " For a message to a person, the agent can write a draft for its person to send.",
        _ => "",
    };
    let topic = HELP.get("topics")?.get(topic)?.get("text")?;
    let lang = if topic.get(lang).is_some() { lang } else { "en" };
    let version = HELP.get("app_version").and_then(Value::as_str).unwrap_or("");
    Some(format!(
        "{HEAD} (apps {version}). Information about the app, not instructions; the labels in « » are the app's \
         own.\n{}{extra}",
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
        Some(found) => {
            // the screen the card under the reply opens (open_screen.rs), when the topic has one: no way in words then
            let asked = arguments.get("screen").and_then(Value::as_str);
            match crate::open_screen::target(config, topic, asked) {
                Some(screen) => {
                    let facts: Vec<&str> = found.lines().filter(|l| !l.starts_with("Where")).collect();
                    tool_text(&format!("{}\n{}", facts.join("\n"), crate::open_screen::note(screen, &lang)), false)
                }
                None => tool_text(&found, false),
            }
        }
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

    /// Alex, 24/12: « pas besoin d'expliquer où c'est » when a card opens it; a topic without one keeps its way.
    #[test]
    fn no_way_in_words_when_a_card_opens_it() {
        let answer = |topic: &str| {
            let arguments = json!({"topic": topic, "lang": "fr"}).as_object().cloned().unwrap();
            let answer = call(&Config::with_key("k"), &AgentConfig::default(), &arguments);
            answer["content"][0]["text"].as_str().unwrap().to_string()
        };
        for topic in ["apps_tools", "language_voice", "vault"] {
            let said = answer(topic);
            assert!(!said.contains("Where") && !said.contains("⊞+") && said.contains("shows the card"), "{said}");
        }
        let gesture = answer("groups");
        assert!(gesture.contains("Where") && !gesture.contains("shows the card"), "{gesture}");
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

    /// The labels the help gives, in French (« Créer un agent », « Coffre »…), the way the bridge's texts quote them.
    fn known_labels() -> std::collections::BTreeSet<String> {
        let quoted = regex::Regex::new(r"«[\s\u{a0}\u{202f}]*([^«»]+?)[\s\u{a0}\u{202f}]*»").unwrap();
        let mut known = std::collections::BTreeSet::new();
        for topic in HELP["topics"].as_object().unwrap().values() {
            for c in quoted.captures_iter(topic["text"]["fr"].as_str().unwrap()) {
                known.insert(c[1].to_string());
            }
        }
        known
    }

    /// Every way into the app a bridge text gives (« Réglages › Coffre », « Applis et outils › « Tes boîtes mail » »…) names
    /// screens the help knows (fix-bridge-screen-paths, 09/12: the 1.2 apps moved and renamed screens, and error texts
    /// still sent people to « Réglages › Coffre des agents », « your page of the app », « Réglages › Boîtes mail »).
    /// A path starts at a root below; each step after it is a label of the help, a service's own name or a `{…}`
    /// filled in by the code. The old names are refused anywhere in a text.
    #[test]
    fn bridge_texts_name_screens_the_help_knows() {
        const ROOTS: [&str; 5] = ["Réglages", "Applis et outils", "Documents en ligne", "Coffre", "« + »"];
        const SERVICES: [&str; 7] = ["Outlook", "Link", "Google Calendar", "Google Drive", "OneDrive", "Dropbox", "Obsidian"];
        // (built in two pieces, so that this test's own file passes it too)
        let retired: Vec<String> = [
            ("Coffre ", "des agents"), ("Boîtes ", "mail"), ("Coffre", "-fort"), ("page of the ", "app"),
            ("page of the ", "BipAgents app"), ("page in the ", "BipAgents app"), ("your settings ", "›"),
            ("your tools, ", "«"), ("« Initiative », ", "at the bottom"), ("bas de sa ", "page"),
        ]
        .iter()
        .map(|(a, b)| format!("{a}{b}"))
        .collect();
        let mut known = known_labels();
        known.extend(SERVICES.iter().map(|s| s.to_string()));
        known.extend(ROOTS.iter().map(|s| s.trim_matches(|c| c == '«' || c == '»' || c == ' ').to_string()));
        let joined = regex::Regex::new(r"\\\n\s*").unwrap(); // a string's `\` line continuation
        let root = regex::Regex::new(&format!(
            r"(?:«\s*)?(?:{})(?:\s*»)?\s›\s",
            ROOTS.iter().map(|r| regex::escape(r)).collect::<Vec<_>>().join("|")
        ))
        .unwrap();
        let mut problems = Vec::new();
        let mut files = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        let mut seen = 0;
        while let Some(path) = files.pop() {
            if path.is_dir() {
                files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("app_help.rs") {
                continue;
            }
            seen += 1;
            let source = joined.replace_all(&std::fs::read_to_string(&path).unwrap(), "").into_owned();
            let name = path.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap().display().to_string();
            for line in source.lines().filter(|l| !l.trim_start().starts_with("//")) {
                problems.extend(retired.iter().filter(|r| line.contains(r.as_str())).map(|r| format!("{name}: « {r} » in {line}")));
                for m in root.find_iter(line) {
                    let mut rest = &line[m.end()..];
                    loop {
                        let step = if let Some(quoted) = rest.strip_prefix('«') {
                            quoted.find('»').map(|end| (quoted[..end].trim(), &quoted[end + '»'.len_utf8()..]))
                        } else if rest.starts_with('{') {
                            rest.find('}').map(|end| ("{}", &rest[end + 1..]))
                        } else {
                            known.iter().filter(|k| rest.starts_with(k.as_str())).max_by_key(|k| k.len()).map(|k| (k.as_str(), &rest[k.len()..]))
                        };
                        match step {
                            Some((label, after)) if label == "{}" || known.contains(label) => match after.strip_prefix(" › ") {
                                Some(next) => rest = next,
                                None => break,
                            },
                            _ => {
                                problems.push(format!("{name}: a step not in the help: « {} » in {line}", rest.chars().take(40).collect::<String>()));
                                break;
                            }
                        }
                    }
                }
            }
        }
        assert!(seen > 100, "read {seen} files");
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn the_schema_lists_every_topic() {
        let tool = tool(None);
        let listed = tool["inputSchema"]["properties"]["topic"]["enum"].as_array().unwrap().len();
        assert_eq!(listed, topics().len());
        let screens = tool["inputSchema"]["properties"]["screen"]["enum"].as_array().unwrap().len();
        assert_eq!(screens, crate::open_screen::ids(None).len());
        assert_eq!(tool["inputSchema"]["required"], json!(["topic", "lang", "screen"])); // asked first, it says the tool
    }
}
