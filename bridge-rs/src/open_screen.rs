//! An agent's answer about the app opens the right screen (Alex, 09/12: « amener directement de l'agent vers le bon
//! endroit dans les options / outils »). Under a turn that read the app's help (`app_help`, app_help.rs) and replied,
//! one `open_screen` item (`{screen, text}`, id `<turn>.open`, right after the turn's last item), made when the thread
//! is read, like the vault's line: the apps draw a button with `text` that opens `screen`.
//!
//! - `screen` is one id of the fixed list in `assets/app_help.json` `screens` (scripts/app_help_topics.py `SCREENS`,
//!   the apps' `AppScreen`): the help's topic gives it (its first screen), or the call's `screen` when it is one of
//!   that topic's. Anything else the model wrote is ignored: no address, no words of the model's reach the button.
//! - A button only navigates (the apps open a screen, never change a setting); an unknown id, an older app: no button,
//!   the answer stays as it is.
//! - `text`: « Ouvrir : Coordonnées » in the language of the call (fr, en, de, es; English for another), the label
//!   being the apps' own (the help's catalogs).
//! - One per turn, from its successful calls of the help on a topic with a screen and its reply (`choose`): the call
//!   whose topic's screen the reply names by its label, else the first call. The reply's words only ever choose among
//!   those topics' fixed screens.
//!
//! Rust bridge only (owner group: tools-knowledge).

use serde_json::{json, Value};

use crate::threads::timeline::Item;

/// The item's kind.
pub const KIND: &str = "open_screen";

fn screens() -> Option<&'static serde_json::Map<String, Value>> {
    crate::app_help::help().get("screens").and_then(Value::as_object)
}

/// The screens' ids, in the help's order (`app_help`'s `screen` enum).
pub fn ids() -> Vec<String> {
    screens().map(|s| s.keys().cloned().collect()).unwrap_or_default()
}

fn of_topic(screen: &Value, topic: &str) -> bool {
    screen.get("topics").and_then(Value::as_array).is_some_and(|t| t.iter().any(|x| x.as_str() == Some(topic)))
}

/// The screen an answer on `topic` opens: `asked` when it is a screen of that topic, else the topic's first; None
/// for a topic without a screen (or unknown).
pub fn target(topic: &str, asked: Option<&str>) -> Option<&'static str> {
    let all = screens()?;
    if let Some((id, _)) = asked.and_then(|a| all.get_key_value(a.trim())).filter(|(_, s)| of_topic(s, topic)) {
        return Some(id.as_str());
    }
    all.iter().find(|(_, s)| of_topic(s, topic)).map(|(id, _)| id.as_str())
}

/// The screen's label in `lang` (English for a language the apps don't speak).
pub fn label(screen: &str, lang: &str) -> Option<&'static str> {
    let labels = screens()?.get(screen)?.get("label")?;
    labels.get(lang).or_else(|| labels.get("en"))?.as_str()
}

/// The button's words: « Ouvrir : Coordonnées ».
pub fn button_text(screen: &str, lang: &str) -> Option<String> {
    let label = label(screen, lang)?;
    Some(match lang {
        "fr" => format!("Ouvrir : {label}"),
        "de" => format!("Öffnen: {label}"),
        "es" => format!("Abrir: {label}"),
        _ => format!("Open: {label}"),
    })
}

/// What `app_help`'s answer adds about the button (the agent still gives the way in words: an older app has none).
pub fn note(screen: &str) -> String {
    let label = label(screen, "en").unwrap_or(screen);
    format!("The app shows a button under your reply that opens « {label} » (newer apps); still say where it is in words.")
}

/// The help's call a tool item makes (its own name, or wrapped in `tool_call`), done: its arguments.
fn help_call(item: &Item) -> Option<Value> {
    let tool = item.body.get("tool")?;
    if tool.get("status").and_then(Value::as_str) != Some("done") {
        return None;
    }
    let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = tool.get("arguments").and_then(Value::as_str).unwrap_or("");
    let (name, arguments) = crate::vault_line::wrapped_call(name, arguments);
    (crate::loop_brake::bare(&name) == crate::app_help::TOOL_NAME).then(|| serde_json::from_str(&arguments).ok())?
}

/// Under each turn that called the help on a topic with a screen and then replied, its `open_screen` item.
pub fn with_open_screens(items: &mut Vec<Item>) {
    if !items.iter().any(|i| i.kind() == "tool" && help_call(i).is_some()) {
        return;
    }
    // each turn: its last item, its calls of the help with a screen (topic, screen asked, lang), its reply after them
    struct Turn {
        last: usize,
        calls: Vec<(String, Option<String>, String)>,
        reply: String,
    }
    let mut turns: Vec<(String, Turn)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if item.turn.is_empty() {
            continue;
        }
        let at = match turns.iter().position(|(t, _)| *t == item.turn) {
            Some(at) => at,
            None => {
                turns.push((item.turn.clone(), Turn { last: i, calls: Vec::new(), reply: String::new() }));
                turns.len() - 1
            }
        };
        let turn = &mut turns[at].1;
        turn.last = i;
        if let Some(args) = (item.kind() == "tool").then(|| help_call(item)).flatten() {
            let field = |k: &str| args.get(k).and_then(Value::as_str).map(|v| v.trim().to_string());
            let topic = field("topic").unwrap_or_default();
            if target(&topic, None).is_some() {
                turn.calls.push((topic, field("screen"), crate::souls::agent_language(field("lang").as_deref())));
            }
        } else if !turn.calls.is_empty()
            && item.kind() == "message"
            && item.body.get("role").and_then(Value::as_str) == Some("agent")
        {
            turn.reply.push_str(item.text());
            turn.reply.push('\n');
        }
    }
    let mut buttons: Vec<(usize, Item)> = Vec::new();
    for (id, turn) in turns {
        if turn.calls.is_empty() || turn.reply.trim().is_empty() {
            continue;
        }
        let Some((screen, lang)) = choose(&turn.calls, &turn.reply) else { continue };
        let Some(text) = button_text(screen, &lang) else { continue };
        let at = &items[turn.last];
        let Value::Object(body) = json!({"kind": KIND, "screen": screen, "text": text}) else { continue };
        let pos = (at.pos.0, at.pos.1, at.pos.2 + 1);
        let item = Item { id: format!("{id}.open"), pos, at: at.at, turn: id, segment: at.segment.clone(), row: at.row, body };
        buttons.push((turn.last, item));
    }
    // from the end, so each index still points at its turn's last item
    buttons.sort_by_key(|b| std::cmp::Reverse(b.0));
    for (index, item) in buttons {
        items.insert(index + 1, item);
    }
}

/// The turn's screen from its calls of the help (topic, screen asked, lang) and its reply: the first call whose
/// topic's screens the reply names first, else the first call (bench 09/12: models also read a second topic, before or after
/// the one asked — « carnet » then « vault », « isolate » then « privacy »). Its screen: the one asked (else the
/// topic's first), or a screen below it the reply names (« Coffre › Coordonnées »: models pick `screen` before they
/// read the help); with nothing asked, the screen the reply names. The reply's words only choose among the topics'
/// fixed screens.
fn choose(calls: &[(String, Option<String>, String)], reply: &str) -> Option<(&'static str, String)> {
    let pick = |(topic, asked, lang): &(String, Option<String>, String)| {
        let own = target(topic, asked.as_deref())?;
        let asked_ok = asked.as_deref() == Some(own);
        let named = named(topic, lang, reply);
        let below = named.iter().filter(|id| id.starts_with(&format!("{own}."))).max_by_key(|id| id.len());
        let screen = match (below, named.first()) {
            (Some(id), _) => *id,
            (None, Some(id)) if !asked_ok => *id,
            _ => own,
        };
        Some((screen, lang.clone()))
    };
    // the call whose screen the reply names first
    let lower = reply.to_lowercase();
    let first_named = |(topic, _, lang): &(String, Option<String>, String)| {
        named(topic, lang, reply).iter().filter_map(|id| lower.find(&label(id, lang)?.to_lowercase())).min()
    };
    calls
        .iter()
        .filter_map(|c| Some((first_named(c)?, c)))
        .min_by_key(|(at, _)| *at)
        .and_then(|(_, c)| pick(c))
        .or_else(|| calls.first().and_then(pick))
}

/// The screens of `topic` whose label `text` names (in `lang`), the longest label first.
fn named(topic: &str, lang: &str, text: &str) -> Vec<&'static str> {
    let text = text.to_lowercase();
    let mut found: Vec<(&'static str, &'static str)> = screens()
        .into_iter()
        .flatten()
        .filter(|(_, s)| of_topic(s, topic))
        .filter_map(|(id, _)| Some((id.as_str(), label(id, lang)?)))
        .filter(|(_, l)| text.contains(&l.to_lowercase()))
        .collect();
    found.sort_by_key(|(_, l)| std::cmp::Reverse(l.len()));
    found.into_iter().map(|(id, _)| id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, turn: &str, body: Value) -> Item {
        let Value::Object(body) = body else { panic!() };
        Item { id: id.into(), pos: (1, id.len() as i64, 0), at: 1.0, turn: turn.into(), segment: "s".into(), row: 1, body }
    }

    fn help(id: &str, turn: &str, args: Value, status: &str) -> Item {
        item(id, turn, json!({"kind": "tool", "tool": {"name": "mcp_bipagents_app_help", "arguments": args.to_string(),
                                                       "status": status}}))
    }

    fn says(id: &str, turn: &str, role: &str, text: &str) -> Item {
        item(id, turn, json!({"kind": "message", "role": role, "text": text}))
    }

    #[test]
    fn the_topic_gives_the_screen() {
        assert_eq!(target("vault", None), Some("settings.vault"));
        assert_eq!(target("language_voice", None), Some("settings.language_voice"));
        assert_eq!(target("isolate", None), Some("agent.isolate"));
        assert_eq!(target("apps_tools", None), Some("tools"));
        // a screen of that topic, asked
        assert_eq!(target("vault", Some("settings.vault.contact")), Some("settings.vault.contact"));
        assert_eq!(target("apps_tools", Some(" tools.mail ")), Some("tools.mail"));
        // topics that are a gesture, not a screen: none
        for topic in ["delete_agent", "live_call", "search", "groups", "nope", ""] {
            assert_eq!(target(topic, None), None, "{topic}");
        }
    }

    #[test]
    fn an_unknown_or_foreign_screen_is_rejected() {
        // never the model's words: an unknown id, an address, another topic's screen → the topic's own
        assert_eq!(target("vault", Some("settings.vault.cards")), Some("settings.vault"));
        assert_eq!(target("vault", Some("https://evil.example/x")), Some("settings.vault"));
        assert_eq!(target("vault", Some("tools.mail")), Some("settings.vault"));
        assert_eq!(target("delete_agent", Some("settings.account")), None);
    }

    #[test]
    fn every_screen_has_a_label_in_every_language_and_a_known_topic() {
        let topics = crate::app_help::topics();
        assert!(ids().len() >= 20, "{:?}", ids());
        for id in ids() {
            for lang in ["fr", "en", "de", "es", "nl"] {
                assert!(button_text(&id, lang).is_some_and(|t| t.len() > 6), "{id} {lang}");
            }
            let screen = &screens().unwrap()[&id];
            for t in screen["topics"].as_array().unwrap() {
                assert!(topics.contains(&t.as_str().unwrap().to_string()), "{id}: {t}");
            }
        }
        assert_eq!(button_text("settings.vault.contact", "fr").unwrap(), "Ouvrir : Coordonnées");
        assert_eq!(button_text("settings.language_voice", "de").unwrap(), "Öffnen: Sprache und Stimme");
        assert_eq!(button_text("tools.mail", "nl").unwrap(), "Open: Mail");
    }

    #[test]
    fn the_button_goes_under_the_reply_of_the_turn_that_read_the_help() {
        let mut items = vec![
            says("m_1", "m_1", "person", "où je mets mon adresse ?"),
            help("m_2.t0", "m_1", json!({"topic": "vault", "lang": "fr", "screen": "settings.vault.contact"}), "done"),
            says("m_3", "m_1", "agent", "Réglages › Coffre › Coordonnées."),
            says("m_4", "m_4", "person", "merci"),
            says("m_5", "m_4", "agent", "De rien"),
        ];
        with_open_screens(&mut items);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["m_1", "m_2.t0", "m_3", "m_1.open", "m_4", "m_5"]);
        let open = &items[3];
        assert_eq!(open.body["kind"], KIND);
        assert_eq!(open.body["screen"], "settings.vault.contact");
        assert_eq!(open.body["text"], "Ouvrir : Coordonnées");
        assert_eq!(open.pos, (items[2].pos.0, items[2].pos.1, items[2].pos.2 + 1)); // just after the turn's last item
    }

    #[test]
    fn no_button_without_a_done_help_call_and_a_reply() {
        // a failed call, a topic without a screen, no reply after the call, another tool: nothing
        for list in [
            vec![help("a.t0", "a", json!({"topic": "vault", "lang": "fr"}), "failed"), says("a1", "a", "agent", "x")],
            vec![help("b.t0", "b", json!({"topic": "delete_agent", "lang": "fr"}), "done"), says("b1", "b", "agent", "x")],
            vec![says("c1", "c", "agent", "x"), help("c.t0", "c", json!({"topic": "vault", "lang": "fr"}), "done")],
            vec![item("d.t0", "d", json!({"kind": "tool", "tool": {"name": "web_search", "arguments": "{\"topic\":\"vault\"}", "status": "done"}})),
                 says("d1", "d", "agent", "x")],
        ] {
            let mut items = list.clone();
            with_open_screens(&mut items);
            assert_eq!(items, list);
        }
    }

    #[test]
    fn the_first_call_and_a_wrapped_call_count() {
        let wrapped = json!({"name": "mcp_bipagents_app_help",
                             "arguments": {"topic": "apps_tools", "lang": "es", "screen": "tools.mail"}});
        let mut items = vec![
            help("m.t0", "m", json!({"topic": "delete_agent", "lang": "es"}), "done"), // no screen: not counted
            item("m.t1", "m", json!({"kind": "tool", "tool": {"name": "tool_call", "arguments": wrapped.to_string(), "status": "done"}})),
            help("m.t2", "m", json!({"topic": "carnet", "lang": "es"}), "done"),
            says("m1", "m", "agent", "Ve a Apps y herramientas."),
        ];
        with_open_screens(&mut items);
        assert_eq!(items.last().unwrap().body["screen"], "tools.mail");
        assert_eq!(items.last().unwrap().body["text"], "Abrir: Correo");
    }

    #[test]
    fn the_call_whose_screen_the_reply_names_wins() {
        let run = |calls: Vec<Value>, reply: &str| {
            let mut items: Vec<Item> = calls.into_iter().enumerate().map(|(n, a)| help(&format!("m.t{n}"), "m", a, "done")).collect();
            items.push(says("m1", "m", "agent", reply));
            with_open_screens(&mut items);
            items.last().unwrap().body["screen"].clone()
        };
        let (carnet, vault) = (json!({"topic": "carnet", "lang": "fr"}), json!({"topic": "vault", "lang": "fr"}));
        assert_eq!(run(vec![carnet.clone(), vault.clone()], "Réglages › Coffre › Coordonnées."), "settings.vault.contact");
        assert_eq!(run(vec![vault.clone(), carnet.clone()], "Dans le Coffre."), "settings.vault");
        // both named: the one named first
        assert_eq!(run(vec![carnet.clone(), vault.clone()], "Dans le Coffre › Coordonnées. Le Carnet, lui, retient."), "settings.vault.contact");
        // nothing named: the first call
        assert_eq!(run(vec![carnet, vault], "Je ne sais pas."), "carnet");
        let (isolate, privacy) = (json!({"topic": "isolate", "lang": "en", "screen": "agent.isolate"}),
                                  json!({"topic": "privacy", "lang": "en", "screen": "settings.privacy"}));
        assert_eq!(run(vec![isolate, privacy], "On its page, turn on « Isolate »."), "agent.isolate");
    }

    #[test]
    fn the_reply_names_a_finer_screen_of_the_topic_only() {
        let run = |args: Value, reply: &str| {
            let mut items = vec![help("m.t0", "m", args, "done"), says("m1", "m", "agent", reply)];
            with_open_screens(&mut items);
            items.last().unwrap().body["screen"].clone()
        };
        let vault = json!({"topic": "vault", "lang": "fr"});
        assert_eq!(run(vault.clone(), "Réglages › Coffre › « Coordonnées »."), "settings.vault.contact");
        assert_eq!(run(vault.clone(), "Réglages › Coffre."), "settings.vault");
        // another topic's label changes nothing; a screen asked stays
        assert_eq!(run(vault, "Va dans Mails puis Coffre"), "settings.vault");
        // a screen asked stays, unless the reply names one below it
        assert_eq!(run(json!({"topic": "vault", "lang": "fr", "screen": "settings.vault"}), "Coffre › Coordonnées"), "settings.vault.contact");
        assert_eq!(run(json!({"topic": "apps_tools", "lang": "fr", "screen": "tools.mail"}), "Applis et outils"), "tools.mail");
        assert_eq!(run(json!({"topic": "start_over", "lang": "fr", "screen": "settings.account"}), "Sa mémoire"), "settings.account");
        assert_eq!(run(json!({"topic": "start_over", "lang": "fr"}), "ouvre « Sa mémoire »"), "agent.memory");
        assert_eq!(run(json!({"topic": "apps_tools", "lang": "en"}), "Apps and tools › Mail and calendar › Calendar"), "tools.calendar");
    }
}
