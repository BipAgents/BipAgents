//! An agent's answer about the app opens the right screen (Alex, 09/12: « amener directement de l'agent vers le bon
//! endroit dans les options / outils »). Under a turn that read the app's help (`app_help`, app_help.rs) and replied,
//! one `open_screen` item (`{screen, text}`, id `<turn>.open`, right after the turn's last item), made when the thread
//! is read, like the vault's line: the apps draw a card (its picture, its name, « Connecter » or « Ouvrir »), a tap
//! opens `screen`.
//!
//! - `screen` is one id of the fixed list in `assets/app_help.json` `screens` (scripts/app_help_topics.py `SCREENS`, the
//!   apps' `AppScreen`; `tools.<tile>` for every tool of « Applis et outils »): the help's topic gives it (its first
//!   screen), or the call's `screen` when it is one of that topic's. Anything else the model wrote is ignored: no
//!   address, no words of the model's reach the card.
//! - A card only navigates (the apps open a screen, never change a setting); an id an app doesn't know: no card.
//! - `text`: the screen's name (« Coordonnées ») in the language of the call (fr, en, de, es; English for another), the
//!   label being the apps' own (the help's catalogs).
//! - One per turn, from its successful calls of the help on a topic with a screen and its reply (`choose`): the call
//!   whose topic's screen the reply names by its label, else the first call. The reply's words only ever choose among
//!   those topics' fixed screens.
//! - Never beside « Vie demande un outil » (Alex 24/12): a question on connecting or opening something is the help's,
//!   this card; a task that needs a tool the agent has off is `ask_for_tool`'s (tool_asks.rs), and a turn that raised
//!   that card gets none here.
//! - A reply that tells what a page of the Carnet holds gets the same card on that page (`with_pages`; notebook/told.rs
//!   says when): `screen` « carnet.page », `text` its title, `page` {id, path, kind, icon, section (null: its top)}.
//!   One card a turn: the help's or the agent's ask for a tool first.
//!
//! Rust bridge only (owner group: tools-knowledge).

use serde_json::{json, Value};

use crate::config::Config;
use crate::threads::timeline::Item;

/// The item's kind.
pub const KIND: &str = "open_screen";

fn screens() -> Option<&'static serde_json::Map<String, Value>> {
    crate::app_help::help().get("screens").and_then(Value::as_object)
}

/// The screens' ids, in the help's order (`app_help`'s `screen` enum): those the place of `config` has (a tool it
/// doesn't offer isn't in the apps' list either, its route answers 404), else every one.
pub fn ids(config: Option<&Config>) -> Vec<&'static str> {
    let has = |id: &str| config.is_none_or(|config| match id {
        "tools.google_calendar" => config.google_calendar.enabled,
        "tools.outlook" => config.outlook.enabled,
        "tools.drives" => config.drives.on(),
        "tools.obsidian" => config.obsidian.enabled,
        "tools.link" => config.link.enabled,
        _ => true,
    });
    screens().into_iter().flat_map(|s| s.keys()).map(String::as_str).filter(|id| has(id)).collect()
}

/// `topic`'s screens this place has.
fn of_topic(config: &Config, topic: &str) -> Vec<&'static str> {
    let opens = |id: &str| screens()?.get(id)?.get("topics")?.as_array().map(|t| t.iter().any(|x| x.as_str() == Some(topic)));
    ids(Some(config)).into_iter().filter(|id| opens(id) == Some(true)).collect()
}

/// The screen an answer on `topic` opens: `asked` when it is a screen of that topic, else the topic's first; None
/// for a topic without a screen (or unknown).
pub fn target(config: &Config, topic: &str, asked: Option<&str>) -> Option<&'static str> {
    let all = of_topic(config, topic);
    all.iter().find(|id| asked.map(str::trim) == Some(**id)).or(all.first()).copied()
}

/// The screen's label in `lang` (English for a language the apps don't speak).
pub fn label(screen: &str, lang: &str) -> Option<&'static str> {
    let labels = screens()?.get(screen)?.get("label")?;
    labels.get(lang).or_else(|| labels.get("en"))?.as_str()
}

/// What `app_help`'s answer adds about the card (its way in words is left out, app_help.rs `call`).
pub fn note(screen: &str, lang: &str) -> String {
    let label = label(screen, lang).unwrap_or(screen);
    format!(
        "Under your reply the app shows the card « {label} », one tap opens it; they see it, so don't describe it. Reply \
         in their language with the answer and what it gives them, in one short sentence, like « Yes, connect your \
         mailbox and I'll read and search your mail. » No menu, no page, no steps."
    )
}

/// The call of the bridge's tool `tool` a tool item makes (its own name, or wrapped in `tool_call`): its status and
/// arguments.
fn call_of(item: &Item, tool: &str) -> Option<(String, Value)> {
    let field = |k: &str| item.body.get("tool")?.get(k)?.as_str();
    let (name, arguments) = crate::vault_line::wrapped_call(field("name")?, field("arguments").unwrap_or(""));
    (crate::loop_brake::bare(&name) == tool)
        .then(|| (field("status").unwrap_or("").to_string(), serde_json::from_str(&arguments).unwrap_or_default()))
}

/// The help's call, done: its arguments.
fn help_call(item: &Item) -> Option<Value> {
    call_of(item, crate::app_help::TOOL_NAME).filter(|(status, _)| status == "done").map(|(_, args)| args)
}

/// Under each turn that called the help on a topic with a screen and then replied, its `open_screen` item.
pub fn with_open_screens(config: &Config, items: &mut Vec<Item>) {
    if !items.iter().any(|i| i.kind() == "tool" && help_call(i).is_some()) {
        return;
    }
    // each turn: its last item, its calls of the help with a screen (topic, screen asked, lang), its reply after them
    struct Turn {
        last: usize,
        calls: Vec<(String, Option<String>, String)>,
        reply: String,
        /// Its own card « Vie demande un outil » (a refused call raised none).
        asks: bool,
    }
    let mut turns: Vec<(String, Turn)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if item.turn.is_empty() {
            continue;
        }
        let at = match turns.iter().position(|(t, _)| *t == item.turn) {
            Some(at) => at,
            None => {
                turns.push((item.turn.clone(), Turn { last: i, calls: Vec::new(), reply: String::new(), asks: false }));
                turns.len() - 1
            }
        };
        let turn = &mut turns[at].1;
        turn.last = i;
        turn.asks |= call_of(item, crate::tool_asks::TOOL_NAME).is_some_and(|(status, _)| status != "failed");
        if let Some(args) = (item.kind() == "tool").then(|| help_call(item)).flatten() {
            let field = |k: &str| args.get(k).and_then(Value::as_str).map(|v| v.trim().to_string());
            let topic = field("topic").unwrap_or_default();
            if target(config, &topic, None).is_some() {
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
    let mut cards: Vec<(usize, Item)> = Vec::new();
    for (_, turn) in turns {
        if turn.asks || turn.calls.is_empty() || turn.reply.trim().is_empty() {
            continue;
        }
        let Some((screen, lang)) = choose(config, &turn.calls, &turn.reply) else { continue };
        let Some(text) = label(screen, &lang) else { continue };
        cards.push((turn.last, card(&items[turn.last], json!({"kind": KIND, "screen": screen, "text": text}))));
    }
    insert(items, cards);
}

/// The card `body` of the turn whose last item is `last`.
fn card(last: &Item, body: Value) -> Item {
    let body = body.as_object().cloned().unwrap_or_default();
    Item { id: format!("{}.open", last.turn), pos: (last.pos.0, last.pos.1, last.pos.2 + 1), body, ..last.clone() }
}

fn insert(items: &mut Vec<Item>, mut cards: Vec<(usize, Item)>) {
    // from the end, so each index still points at its turn's last item
    cards.sort_by_key(|b| std::cmp::Reverse(b.0));
    for (index, item) in cards {
        items.insert(index + 1, item);
    }
}

/// Under each turn whose reply told a page of the Carnet (notebook/told.rs), the card opening it.
pub fn with_pages(config: &Config, agent: &str, lang: &str, items: &mut Vec<Item>) {
    let pages = crate::notebook::told::cards(config, agent, lang, &crate::threads::spans(items));
    let taken = |turn: &str| items.iter().any(|i| i.turn == turn && (i.kind() == KIND || call_of(i, crate::tool_asks::TOOL_NAME).is_some()));
    let cards = pages
        .into_iter()
        .filter(|(turn, _)| !taken(turn))
        .filter_map(|(turn, body)| items.iter().rposition(|i| i.turn == turn).map(|last| (last, card(&items[last], body))))
        .collect();
    insert(items, cards);
}

/// The turn's screen from its calls of the help (topic, screen asked, lang) and its reply: the first call whose
/// topic's screens the reply names first, else the first call (bench 09/12: models also read a second topic, before or after
/// the one asked — « carnet » then « vault », « isolate » then « privacy »). Its screen: the one asked (else the
/// topic's first), or a screen below it the reply names (« Coffre › Coordonnées »: models pick `screen` before they
/// read the help), the first it names; with nothing asked, the screen the reply names first. The reply's words only
/// choose among the topics' fixed screens.
fn choose(config: &Config, calls: &[(String, Option<String>, String)], reply: &str) -> Option<(&'static str, String)> {
    let pick = |(topic, asked, lang): &(String, Option<String>, String)| {
        let own = target(config, topic, asked.as_deref())?;
        let named = named(config, topic, lang, reply);
        let below = named.iter().find(|(_, id)| id.starts_with(&format!("{own}.")));
        let free = asked.as_deref() != Some(own);
        let screen = below.or(named.first().filter(|_| free)).map_or(own, |(_, id)| *id);
        Some((screen, lang.clone()))
    };
    // the call whose screen the reply names first
    calls
        .iter()
        .filter_map(|c| Some((named(config, &c.0, &c.2, reply).first()?.0, c)))
        .min_by_key(|(at, _)| *at)
        .and_then(|(_, c)| pick(c))
        .or_else(|| calls.first().and_then(pick))
}

/// The screens of `topic` whose label `text` names in whole words (in `lang`), each with where: the first named first
/// (at one place the longest: « Google Calendar » before « Google »).
fn named(config: &Config, topic: &str, lang: &str, text: &str) -> Vec<(usize, &'static str)> {
    let plain = |words: &str| words.to_lowercase().replace('’', "'");   // « l'agent », typed either way
    let text = plain(text);
    let mut found: Vec<(usize, std::cmp::Reverse<usize>, &'static str)> = of_topic(config, topic)
        .into_iter()
        .filter_map(|id| {
            // The help names the phone calendar differently on Android and iPhone.
            let android = (id == "tools.calendar").then(|| {
                let [fr, en, de, es] = crate::names::PHONE_CALENDAR;
                crate::approval_text::pick(lang, fr, en, de, es)
            });
            let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            [label(id, lang), android].into_iter().flatten().filter_map(|name| {
                let name = plain(name);
                let whole = |at: usize| !word(text[..at].chars().next_back()) && !word(text[at + name.len()..].chars().next());
                let at = text.match_indices(&name).map(|(at, _)| at).find(|at| whole(*at))?;
                Some((at, std::cmp::Reverse(name.len()), id))
            }).min()
        })
        .collect();
    found.sort();
    found.into_iter().map(|(at, _, id)| (at, id)).collect()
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
        assert_eq!(target(&Config::with_key("k"), "vault", None), Some("settings.vault"));
        assert_eq!(target(&Config::with_key("k"), "language_voice", None), Some("settings.language_voice"));
        assert_eq!(target(&Config::with_key("k"), "isolate", None), Some("agent.isolate"));
        assert_eq!(target(&Config::with_key("k"), "apps_tools", None), Some("tools"));
        // a screen of that topic, asked
        assert_eq!(target(&Config::with_key("k"), "vault", Some("settings.vault.contact")), Some("settings.vault.contact"));
        assert_eq!(target(&Config::with_key("k"), "apps_tools", Some(" tools.mail ")), Some("tools.mail"));
        // topics that are a gesture, not a screen: none
        // a tool this place doesn't offer (off until Google has verified it): the whole list
        assert_eq!(target(&Config::with_key("k"), "apps_tools", Some("tools.google_calendar")), Some("tools"));
        let mut offers = Config::with_key("k");
        offers.google_calendar.enabled = true;
        assert_eq!(target(&offers, "apps_tools", Some("tools.google_calendar")), Some("tools.google_calendar"));
        for topic in ["delete_agent", "live_call", "search", "groups", "nope", ""] {
            assert_eq!(target(&Config::with_key("k"), topic, None), None, "{topic}");
        }
    }

    #[test]
    fn an_unknown_or_foreign_screen_is_rejected() {
        // never the model's words: an unknown id, an address, another topic's screen → the topic's own
        assert_eq!(target(&Config::with_key("k"), "vault", Some("settings.vault.cards")), Some("settings.vault"));
        assert_eq!(target(&Config::with_key("k"), "vault", Some("https://evil.example/x")), Some("settings.vault"));
        assert_eq!(target(&Config::with_key("k"), "vault", Some("tools.mail")), Some("settings.vault"));
        assert_eq!(target(&Config::with_key("k"), "delete_agent", Some("settings.account")), None);
    }

    #[test]
    fn every_screen_has_a_label_in_every_language_and_a_known_topic() {
        let topics = crate::app_help::topics();
        assert!(ids(None).len() >= 20, "{:?}", ids(None));
        for id in ids(None) {
            for lang in ["fr", "en", "de", "es", "nl"] {
                assert!(label(id, lang).is_some_and(|t| !t.is_empty()), "{id} {lang}");
            }
            let screen = &screens().unwrap()[id];
            for t in screen["topics"].as_array().unwrap() {
                assert!(topics.contains(&t.as_str().unwrap().to_string()), "{id}: {t}");
            }
        }
        assert_eq!(label("settings.vault.contact", "fr").unwrap(), "Coordonnées");
        assert_eq!(label("settings.language_voice", "de").unwrap(), "Sprache und Stimme");
        assert_eq!(label("tools.mail", "nl").unwrap(), "Your mailboxes");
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
        with_open_screens(&Config::with_key("k"), &mut items);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["m_1", "m_2.t0", "m_3", "m_1.open", "m_4", "m_5"]);
        let open = &items[3];
        assert_eq!(open.body["kind"], KIND);
        assert_eq!(open.body["screen"], "settings.vault.contact");
        assert_eq!(open.body["text"], "Coordonnées");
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
            with_open_screens(&Config::with_key("k"), &mut items);
            assert_eq!(items, list);
        }
    }

    /// Alex, 24/12: never this card and « Vie demande un outil » for one question.
    #[test]
    fn no_card_beside_the_agents_own_ask_for_a_tool() {
        let ask = |status: &str| item("m.t1", "m", json!({"kind": "tool", "tool": {"name": "mcp_bipagents_ask_for_tool",
                                                           "arguments": "{\"tool\":\"mail\"}", "status": status}}));
        for (status, cards) in [("done", 0), ("running", 0), ("failed", 1)] {
            let mut items = vec![help("m.t0", "m", json!({"topic": "apps_tools", "lang": "fr", "screen": "tools.mail"}), "done"),
                                 ask(status), says("m1", "m", "agent", "Oui, dans Tes boîtes mail.")];
            with_open_screens(&Config::with_key("k"), &mut items);
            assert_eq!(items.iter().filter(|i| i.kind() == KIND).count(), cards, "{status}");
        }
    }

    /// One card a turn: the help's, or the agent's ask for a tool, before the Carnet's page.
    #[test]
    fn a_page_of_the_carnet_gets_the_card_the_tools_left_free() {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::notebook::tests_config(dir.path());
        let who = crate::notebook::Who::you(&config);
        let main = crate::notebook::Part::Main;
        crate::notebook::note(&config, main, "person", "Marc", "dates", &["Anniversaire : 14 mars".into()], &[], "", "", &who).unwrap();
        let id = crate::notebook::all_pages(&config, main)[0].1.id();
        crate::notebook::reads::beside("vie", "s", vec![id.clone()]);
        crate::notebook::told::keep(&config, "vie", "s", "run-card", "C'est le 14 mars.", 1.0);
        let ask = item("m.t0", "m", json!({"kind": "tool", "tool": {"name": "mcp_bipagents_ask_for_tool", "arguments": "{}", "status": "done"}}));
        let help = help("m.t0", "m", json!({"topic": "vault", "lang": "fr"}), "done");
        for (before, screens) in [(None, vec!["carnet.page"]), (Some(ask), vec![]), (Some(help), vec!["settings.vault"])] {
            let mut items = vec![says("m", "m", "person", "C'est quand, l'anniversaire de Marc ?")];
            items.extend(before);
            items.extend([says("m1", "m", "agent", "C'est le 14 mars."), item("m1.x", "m", json!({"kind": "notice"}))]);
            with_open_screens(&config, &mut items);
            with_pages(&config, "vie", "fr", &mut items);
            let cards: Vec<&Item> = items.iter().filter(|i| i.kind() == KIND).collect();
            assert_eq!(cards.iter().map(|c| c.body["screen"].as_str().unwrap()).collect::<Vec<_>>(), screens);
            if let Some(card) = cards.first() {
                assert_eq!((card.id.as_str(), items.last().unwrap().id.as_str()), ("m.open", "m.open"), "after the turn's last item");
            }
        }
    }

    #[test]
    fn a_label_is_named_in_whole_words() {
        let named = |text: &str| named(&Config::with_key("k"), "apps_tools", "en", text).into_iter().map(|(_, id)| id).collect::<Vec<_>>();
        assert_eq!(named("your e-mails and calendars"), Vec::<&str>::new());
        assert_eq!(named("Your mailboxes, then « iPhone calendar »"), ["tools.mail", "tools.calendar"]);
        assert_eq!(named("Contacts."), ["tools.contacts"]);
        assert_eq!(named("Agent's email address"), named("Agent’s email address"));
        assert_eq!(named("Agent's email address").len(), 1);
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
        with_open_screens(&Config::with_key("k"), &mut items);
        assert_eq!(items.last().unwrap().body["screen"], "tools.mail");
        assert_eq!(items.last().unwrap().body["text"], "Tus buzones");
    }

    #[test]
    fn the_call_whose_screen_the_reply_names_wins() {
        let run = |calls: Vec<Value>, reply: &str| {
            let mut items: Vec<Item> = calls.into_iter().enumerate().map(|(n, a)| help(&format!("m.t{n}"), "m", a, "done")).collect();
            items.push(says("m1", "m", "agent", reply));
            with_open_screens(&Config::with_key("k"), &mut items);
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
            with_open_screens(&Config::with_key("k"), &mut items);
            items.last().unwrap().body["screen"].clone()
        };
        let vault = json!({"topic": "vault", "lang": "fr"});
        assert_eq!(run(vault.clone(), "Réglages › Coffre › « Coordonnées »."), "settings.vault.contact");
        assert_eq!(run(vault.clone(), "Réglages › Coffre."), "settings.vault");
        // another topic's label changes nothing; a screen asked stays
        assert_eq!(run(vault, "Va dans Tes boîtes mail puis Coffre"), "settings.vault");
        // a screen asked stays, unless the reply names one below it
        assert_eq!(run(json!({"topic": "vault", "lang": "fr", "screen": "settings.vault"}), "Coffre › Coordonnées"), "settings.vault.contact");
        assert_eq!(run(json!({"topic": "apps_tools", "lang": "fr", "screen": "tools.mail"}), "Applis et outils"), "tools.mail");
        assert_eq!(run(json!({"topic": "start_over", "lang": "fr", "screen": "settings.account"}), "Sa mémoire"), "settings.account");
        assert_eq!(run(json!({"topic": "start_over", "lang": "fr"}), "ouvre « Sa mémoire »"), "agent.memory");
        assert_eq!(run(json!({"topic": "apps_tools", "lang": "en"}), "Apps and tools › Phone calendar"), "tools.calendar");
    }

    /// Alex, 24/12: « On peut se connecter à Gmail ? » opened the calendar, the longer id of the two the reply named.
    #[test]
    fn of_two_tools_the_reply_names_the_first_one_wins() {
        for args in [json!({"topic": "apps_tools", "lang": "fr"}), json!({"topic": "apps_tools", "lang": "fr", "screen": "tools"})] {
            let mut items = vec![
                help("m.t0", "m", args, "done"),
                says("m1", "m", "agent", "Oui ! « Mails et agenda » › « Tes boîtes mail ». Tu y trouveras aussi « Calendrier iPhone »."),
            ];
            with_open_screens(&Config::with_key("k"), &mut items);
            assert_eq!(items.last().unwrap().body["screen"], "tools.mail");
        }
    }
}
