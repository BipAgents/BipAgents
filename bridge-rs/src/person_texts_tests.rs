//! The bridge's own words for a person (cards, pushes, notices in the thread, reports, errors and pages the apps show)
//! follow the person's language: fr, en, de, es; another (nl…) reads English, as the apps do. Until 07/12 a class of
//! them was French whatever the language (tracker row `bridge-texts-language`): the connectors' and watchers' cards,
//! states and schedules, the secrets', terms' and accounts' cards, the event routines' words, the space card, the
//! agents' proposals between households, a model's import, the cap between agents, the hand-over to a background
//! task… This test builds each of them for a person who doesn't read French and looks for French in them.

use serde_json::json;

use crate::config::{AgentConfig, Config};

/// What gives French away: its own letters, its spaced colon and marks, its small words (« quoted » names are no
/// French: the bridge quotes that way in English too).
fn french_in(text: &str, lang: &str) -> Option<String> {
    if let Some(c) = text.chars().find(|c| "èêàçùûîôâœÉÈÀÇ".contains(*c)) {
        return Some(format!("the letter « {c} »"));
    }
    for mark in [" : ", " ?", " !", " ;"] {
        if text.contains(mark) {
            return Some(format!("« {mark} »"));
        }
    }
    let padded = format!(" {} ", text.to_lowercase().replace(|c: char| !c.is_alphanumeric() && c != '\'', " "));
    let mut words = vec![
        "le", "du", "des", "ton", "tes", "ta", "pour", "avec", "dans", "est", "pas", "une", "ne", "je", "il", "quand",
        "tous", "toutes", "chaque", "ou", "au", "aux", "sur", "fichiers", "agents", "agent", "veut", "créer", "coupé",
        "réapprouver", "accord", "toutes", "jours", "heures", "vérifie", "réveille", "modèle", "lourd", "proches",
        "connecteur", "veilleur", "secret", "coffre", "espace", "travail", "arrière", "plan", "j'ai", "c'est", "l'app",
    ];
    if lang != "es" {
        // Spanish: « les », « la », « tu »… are its own words too
        words.extend(["les", "la", "tu", "ses", "sa", "mon"]);
    }
    if lang == "de" {
        // German: « du », « des »
        words.retain(|w| !["du", "des"].contains(w));
    }
    if lang == "nl" {
        // Dutch (where a text has it, else English): « je »
        words.retain(|w| *w != "je");
    }
    if lang == "en" {
        words.retain(|w| !["agent", "agents", "plan", "secret"].contains(w));
    } else {
        words.retain(|w| !["agent", "agents", "plan", "secret", "ne", "au", "est", "une"].contains(w));
    }
    words.into_iter().find(|w| padded.contains(&format!(" {w} "))).map(|w| format!("the word « {w} »"))
}

/// An English place: no Carnet, no personality, an English browser (the agents' language comes from there), or
/// another language when `lang` is given.
fn place(dir: &tempfile::TempDir, lang: &str) -> Config {
    let mut config = Config::with_key("k");
    config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
    config.browser.language = lang.into();
    config.agents.insert(
        "sam".into(),
        AgentConfig { name: "sam".into(), display_name: "Sam".into(), ..AgentConfig::default() },
    );
    config
}

/// Every text the bridge builds for a person, in `lang`.
fn texts(lang: &str) -> Vec<(&'static str, String)> {
    use crate::connectors::{Connector, Purchase, Schedule, Watch};
    use crate::connectors_run::{parse_when, when_text, RunError};
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut add = |what: &'static str, text: String| out.push((what, text));

    // connectors and watchers: their cards, states, schedules, last runs
    let conn = Connector {
        id: "c1".into(),
        name: "Garmin".into(),
        status: crate::connectors::APPROVED.into(),
        enabled: true,
        schedule: Some(Schedule { when: "weekly mon 07:30".into(), ..Default::default() }),
        ..Default::default()
    };
    let watch = Watch { every: "2h".into(), notify: "on_condition".into(), once: true, ..Default::default() };
    let watcher = Connector { watch: Some(watch.clone()), schedule: None, ..conn.clone() };
    for change in ["new", "update", "template", "changed"] {
        add("connector card", crate::connectors::sentence(lang, "Sam", &conn, change));
        add("watcher card", crate::connectors::sentence(lang, "Sam", &watcher, change));
    }
    for status in [crate::connectors::APPROVED, crate::connectors::REAPPROVE, crate::connectors::PENDING] {
        for enabled in [true, false] {
            let c = Connector { status: status.into(), enabled, ..conn.clone() };
            add("connector state", crate::connectors::status_text(lang, &c).into());
        }
    }
    add("connector schedule", crate::connectors::schedule_text(lang, &conn.schedule));
    add("connector on request", crate::connectors::schedule_text(lang, &None));
    add("watcher line", crate::connectors::when_line(lang, &watcher));
    for when in ["hourly", "daily 07:00", "weekly sun 18:05", "every 30 minutes", "every 120 minutes"] {
        add("connector when", when_text(lang, &parse_when(when).unwrap()));
    }
    let errors = [
        RunError::Unknown,
        RunError::NotApproved,
        RunError::Off,
        RunError::Changed,
        RunError::NoSandbox("x".into()),
        RunError::MissingSecret("API_KEY".into()),
        RunError::Timeout,
        RunError::Failed("timeout".into()),
        RunError::VaultClosed(String::new()),
    ];
    for err in errors {
        add("connector last run", err.person_text(lang));
    }
    for minutes in [15, 60, 360, 1440, 2880] {
        add("watcher every", crate::watchers::every_text(lang, minutes));
    }
    add("watcher card line", crate::watchers::card_text_in(lang, &watch, chrono_tz::Tz::UTC));
    let plain = Watch { notify: "on_change".into(), once: false, ..watch };
    add("watcher card line", crate::watchers::card_text_in(lang, &plain, chrono_tz::Tz::UTC));
    let purchase = Purchase { site: "shop.test".into(), what: "Tickets".into(), cents: 4500, currency: "EUR".into() };
    add("purchase line", crate::watchers::purchase_text(lang, &purchase));
    add("watcher message", crate::watchers::template(lang, "Tickets", "", true));
    add("watcher message", crate::watchers::template(lang, "Tickets", "Back in stock", false));

    // the cards of secrets, terms, accounts, event routines, proposals between households
    for kind in ["password", "token", "code"] {
        let request = crate::secrets::Request {
            name: "garmin".into(),
            origin: "https://connect.garmin.com".into(),
            kind: kind.into(),
            ..Default::default()
        };
        add("secret card", crate::secrets::sentence(lang, "Sam", &request));
    }
    add("terms line", crate::terms_consent::sentence(lang, "Sam", "shop.test", "I accept the terms"));
    add("account line", crate::vault_logins::sentence(lang, "Sam", "shop.test", "sam@example.com"));
    let mail = crate::triggers::Trigger {
        agent: "sam".into(),
        name: "Bills".into(),
        kind: crate::triggers::MAIL.into(),
        mail: Some(crate::triggers::MailFilter { from: "bank.test".into(), words: "bill".into(), ..Default::default() }),
        ..Default::default()
    };
    let link = crate::triggers::Trigger { kind: crate::triggers::LINK.into(), mail: None, ..mail.clone() };
    add("event routine when", crate::triggers::when_text(lang, &mail));
    add("event routine when", crate::triggers::when_text(lang, &link));
    use crate::rules::Way;
    for (way, all, shown) in [
        (Way::In, true, vec![]),
        (Way::In, false, vec!["Vie".to_string()]),
        (Way::In, false, vec!["Vie".to_string(), "Coach".to_string()]),
        (Way::Out, true, vec![]),
        (Way::Out, false, vec!["Vie".to_string()]),
        (Way::Out, false, vec!["Vie".to_string(), "Coach".to_string()]),
    ] {
        let (sentence, line) = crate::rules_live::card_words(lang, "Alex", way, all, &shown);
        add("households card", sentence);
        add("households card line", line);
    }

    // a model's import, the routines' old question, a feature's card
    use crate::templates::LeftOut;
    for what in [LeftOut::Tools, LeftOut::Browser, LeftOut::Skill, LeftOut::Routine, LeftOut::Connector] {
        add("model import", crate::templates::left_out_words(crate::names::lang(lang), what, "Garmin"));
    }
    add("model too big", crate::templates_words::words(lang).too_big.into());
    add("routine question", crate::routines::question(crate::names::lang(lang)).into());
    let tip = crate::feature_tips::feature("connectors").expect("the connectors' tip");
    add("tip card", crate::feature_tips::sentence(lang, tip, Some("notion")));

    // the cap between agents, the hand-over to a background task, a turn that failed, calls, payments, chats
    let capped = crate::agent_messages::capped(crate::names::lang(lang));
    let said = capped["content"][0]["text"].as_str().unwrap_or("").to_string();
    add("cap label", said.lines().next().unwrap_or("").to_string());
    add("cap line", said.rsplit_once("« ").map(|(_, l)| l.trim_end_matches(" »").to_string()).unwrap_or_default());
    add("hand-over", crate::runs::handoff_words(crate::names::lang(lang), "Find a jacket", None));
    add("hand-over failed", crate::runs::handoff_words(crate::names::lang(lang), "Find a jacket", Some("busy")));
    add("rescue title", crate::runs::rescue_title(crate::names::lang(lang), ""));
    add("model failed", crate::model_choice::failure_sentence("Sam", lang));
    add("after a call", crate::live_calls::after_call_title(lang).into());
    add("after a call", crate::live_calls::after_call_made_text(lang).into());
    let about = crate::card_pay::About { merchant: "Tickets".into(), site: "shop.test".into(), cents: 4500,
                                         currency: "EUR".into(), ..Default::default() };
    add("urgent payment", crate::urgent_pay::found_line(lang, &about));
    add("urgent payment", crate::urgent_pay::late_line(lang, &about));
    add("urgent payment", crate::urgent_pay::changed_line(lang, &about, 4000));
    add("urgent payment", crate::urgent_pay::test_line(lang).into());
    add("rehearsal", crate::urgent_pay::rehearsal_line(lang, "shop.test", true, ""));
    add("rehearsal", crate::urgent_pay::rehearsal_line(lang, "shop.test", false, "a captcha"));
    add("rehearsal", crate::urgent_pay::cut_reason(lang, true).into());
    add("set-up", crate::urgent_pay::unfinished_line(lang, "shop.test"));
    let counts = json!({"people": 2, "subjects": 1, "dates": 0, "tasks": 1});
    add("chat import", crate::whatsapp_import::report_line(lang, "Lea", &counts, 12, Some("budget")));
    add("credit used up", crate::credit::routines_note(lang, true, None));
    add("credit used up", crate::credit::routines_note(lang, false, None));
    out
}

/// The texts built from a place (its agents' language): the card of a full space, a routine's last run, the
/// card-payments' notice, the shares' refusals and consent.
fn place_texts(config: &Config) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let card = crate::storage_watch::Card {
        agent: "sam".into(),
        level: 92,
        stage: "ask".into(),
        kind: "audio".into(),
        kind_bytes: 300_000_000,
        paused: true,
        ..Default::default()
    };
    out.push(("space card", crate::storage_watch::sentence(config, &card)));
    let sent = crate::storage_watch::Card { stage: "sent".into(), send_count: 3, send_bytes: 1_200_000_000, ..card };
    out.push(("space card", crate::storage_watch::sentence(config, &sent)));
    let job = json!({"id": "j1", "prompt": "Weather", "last_status": "error", "last_run_at": "2026-10-26T08:00:00+00:00"});
    let lang = crate::names::person_lang(config, Some("sam"));
    let row = crate::autonomous::routine_item("sam", job.as_object().unwrap(), lang).unwrap();
    out.push(("routine last run", row["last_run"]["error"].as_str().unwrap_or("").to_string()));
    out.push(("cards paused", crate::cards::remote_off_notice(config).into()));
    let refused = crate::agent_shares::read_only_refused(config);
    out.push(("read only", refused.detail.as_str().unwrap_or("").to_string()));
    let (line, tick) = crate::agent_shares::health_consent_text(config);
    out.push(("health consent", line.into()));
    out.push(("health consent", tick.into()));
    let trigger = crate::triggers::Trigger {
        agent: "sam".into(),
        name: "Bills".into(),
        kind: crate::triggers::LINK.into(),
        ..Default::default()
    };
    out.push(("event routine card", crate::triggers::card_sentence(config, &trigger)));
    out
}

#[test]
fn no_french_reaches_a_person_who_reads_another_language() {
    let dir = tempfile::tempdir().unwrap();
    let mut found = Vec::new();
    for lang in ["en", "de", "es", "nl"] {
        let mut all = texts(lang);
        all.extend(place_texts(&place(&dir, lang)));
        for (what, text) in all {
            assert!(!text.trim().is_empty(), "{lang}: {what} is empty");
            if let Some(why) = french_in(&text, lang) {
                found.push(format!("{lang} {what}: « {text} » ({why})"));
            }
        }
    }
    assert!(found.is_empty(), "French for a person who doesn't read it:\n{}", found.join("\n"));
}

#[test]
fn a_french_person_still_reads_french() {
    let dir = tempfile::tempdir().unwrap();
    let mut all = texts("fr");
    all.extend(place_texts(&place(&dir, "fr")));
    let french = all.iter().filter(|(_, t)| french_in(t, "fr").is_some()).count();
    // brands, names and times alone (« Garmin », « 15 h ») say nothing: most of them read French
    assert!(french * 10 >= all.len() * 7, "only {french} of {} read French", all.len());
    assert_eq!(crate::connectors::status_text("fr", &crate::connectors::Connector::default()), "En attente de ton accord");
}

#[test]
fn the_french_of_before_is_caught() {
    // what these builders said to everyone before 07/12
    for text in [
        "Tous les jours à 7\u{a0}h",
        "Coupé.",
        "En attente de ton accord",
        "Vérifie toutes les 15 min, ne réveille l'agent que si ça change",
        "Sam a besoin de ton accès Garmin (connect.garmin.com)",
        "Sam voudrait une routine « Bills » qui se lance quand un autre service l'appelle par un lien.",
        "ce modèle est trop lourd",
        "Alex propose que ses agents écrivent à ton agent Vie",
        "Je continue en arrière-plan : « Find a jacket ». Je te dis quand c'est prêt.",
    ] {
        assert!(french_in(text, "en").is_some(), "« {text} » not seen as French");
    }
    for text in ["Every day at 7:00 AM", "Sam needs your access to Garmin", "Jeden Tag um 7:00 Uhr", "Cada día a las 7:00"] {
        assert!(french_in(text, "en").is_none() || french_in(text, "de").is_none() || french_in(text, "es").is_none());
    }
    assert_eq!(french_in("Sam necesita tu acceso a Garmin", "es"), None);
    assert_eq!(french_in("Sam braucht deinen Zugang zu Garmin, du kannst", "de"), None);
}

#[test]
fn a_place_nobody_knows_the_language_of_reads_french_as_before() {
    // no Carnet, no personality, no browser language: French, as these words always were (not changed unvalidated)
    let dir = tempfile::tempdir().unwrap();
    let config = place(&dir, "");
    assert_eq!(crate::names::person_lang(&config, Some("sam")), "fr");
    assert_eq!(crate::names::person_lang(&config, None), "fr");
    let texts = place_texts(&config);
    let french = texts.iter().filter(|(_, t)| french_in(t, "en").is_some()).count();
    assert_eq!(french, texts.len(), "{texts:?}");
    // known: theirs
    assert_eq!(crate::names::person_lang(&place(&dir, "de"), Some("sam")), "de");
    assert_eq!(crate::names::person_lang(&place(&dir, "nl"), None), "en");
}
