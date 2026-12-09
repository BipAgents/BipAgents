//! The person's first name, asked once by the guide (Alex, 09/12: agents didn't know it; « Bip » asks it at the
//! start, in one sentence, rather than the app pre-filling « Toi »).
//!
//! - **when**: a guide made by the first choice (`guide::make_guide` with its intro: the app's « Un assistant qui m'aide
//!   à tout mettre en place », or a claimed offer place) gets `first_name: pending` in guide.json. At the person's
//!   first message to it (live_brief.rs `message_notes`, never a routine's turn), one hidden note joins the message
//!   (`take_note`) and the state becomes `asked`: the note is given once, whatever the reply, so the question is
//!   never asked again: not by that guide, nor by a later one (the state is the person's, not the agent's). An install
//!   whose guide existed before this has no state: never asked;
//! - **already known**: no note when a first name is already there (`known`): a « Prénom : … » line (or « First name:
//!   … », « Name: … », « je m'appelle … »…) in the common memory (shared_memory.rs, which holds what an import
//!   « Venir d'un autre assistant » brought and the « Toi » page's facts) or the guide's own memory, or the name the
//!   person gave their relatives (households.rs). The note also tells the model not to ask when its memory or the
//!   conversation already has it (an imported fact in free form);
//! - **the question**: answer first, then one short sentence in the person's language (`QUESTIONS`), never as the
//!   first line of a reply to a request; declined or skipped is fine;
//! - **where it goes**: the guide saves the answer with Hermes' memory tool in its user memory, as one line
//!   « Prénom : Alex » (`LABELS`, in the agent's language); the common memory gives it to every agent of the person
//!   (and to an agent made later), and files it on « Toi ». The family's agent and agents other people talk to are out
//!   of the common memory: each message there names its writer (family_thread.rs `framed`). How often a name is used:
//!   souls::PERSON_RULE (rarely, never in every message).
//!
//! No Python counterpart.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{AgentConfig, Config};

/// Where the guide stands with the question (guide.json `first_name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ask {
    /// To ask at the person's first message to the guide.
    Pending,
    /// Asked (or found known): never again.
    Asked,
}

/// The question, by language (welcome::LANGUAGES), given to the model as the example to say.
pub const QUESTIONS: [(&str, &str); 5] = [
    ("fr", "Au fait, comment tu t'appelles ?"),
    ("en", "By the way, what's your name?"),
    ("de", "Übrigens, wie heißt du?"),
    ("es", "Por cierto, ¿cómo te llamas?"),
    ("nl", "Trouwens, hoe heet je?"),
];

/// The saved line's label, by language: « Prénom : Alex ».
pub const LABELS: [(&str, &str); 5] =
    [("fr", "Prénom : "), ("en", "First name: "), ("de", "Vorname: "), ("es", "Nombre: "), ("nl", "Voornaam: ")];

/// How the note opens.
pub const OPEN: &str = "<!--bip:firstname";

fn of(table: &[(&'static str, &'static str); 5], lang: &str) -> &'static str {
    let lang = crate::welcome::language(lang);
    table.iter().find(|(l, _)| *l == lang).map(|(_, t)| *t).unwrap_or(table[1].1)
}

/// The question in `lang` (English for another language).
pub fn question(lang: &str) -> &'static str {
    of(&QUESTIONS, lang)
}

/// The memory line for `name` in `lang`: « Prénom : Alex ».
pub fn line(lang: &str, name: &str) -> String {
    format!("{}{}", of(&LABELS, lang), name.trim())
}

/// A first name in a label line (« Prénom : Alex », « - First name: Alex », « Name: Alex (imported) ») or said in
/// the first person (« je m'appelle Alex », « my name is Alex »); « Nombre d'enfants : 2 » is not one.
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)(?:^|[«"“'(\-•*·|;])\s*(?:pr[ée]nom|first[ -]?name|given[ -]name|vorname|rufname|nombre|voornaam|"#,
        r#"roepnaam|name|nom|naam)\s*:\s*[«"“]?\s*(?-i:\p{Lu})"#,
        r#"|(?i)\b(?:je m['’]appelle|je me nomme|je suis|my name is|i['’]m called|call me|appelle-moi|ich hei(?:ß|ss)e|"#,
        r#"mein name ist|me llamo|mi nombre es|ik heet|mijn naam is|(?:user|person|their|his|her)['’]?s? name is|"#,
        r#"(?:^|\. )(?:il |elle )?s['’]appelle|se pr[ée]nomme|pr[ée]nomm[ée]e?)\s+[«"“]?(?-i:\p{Lu})"#
    ))
    .expect("a valid pattern")
});

/// A fact that starts with the person's name (« Alex, 41 ans, vit à Lyon », « Sam lives in Leeds »: how an import
/// or the guide writes who they are; notebook::self_names reads the same).
static STARTS_NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"^[«"“\-•*\s]*\p{Lu}[\p{Ll}'’-]+(?: \p{Lu}[\p{Ll}'’-]+, |(?: \p{Lu}[\p{Ll}'’-]+)?"#,
        // one word then a comma is a name only before an age (« Alex, 41 ans »; « Marié, deux enfants » is none)
        r#"(?:, \d{1,3}(?: ?(?:ans|years?|y/?o|Jahre|años|jaar)\b|,)"#,
        r#"| est | is | ist | es | vit | lives | wohnt | vive | woont ))"#,
    ))
    .expect("a valid pattern")
});

/// Whether one memory entry gives the person's first name.
pub fn names_person(entry: &str) -> bool {
    if STARTS_NAMED.is_match(entry.trim()) {
        return true;
    }
    // « je suis » only at the start (« Je suis Alex », not « je suis Allergique » mid-sentence): checked apart
    let entry = entry.trim();
    if let Some(found) = NAMED.find(entry) {
        let said = &entry[found.start()..found.end()].to_lowercase();
        if said.contains("je suis") {
            return found.start() == 0 && entry.split_whitespace().nth(3).is_none();
        }
        return true;
    }
    false
}

/// Whether the person's first name is already known: in `entries` (the common memory, the guide's own), or the name
/// they gave their relatives.
pub fn known_in(entries: &[String], household_name: &str) -> bool {
    !household_name.trim().is_empty() || entries.iter().any(|e| names_person(e))
}

/// What the bridge knows of the person: the common memory and `agent`'s own user memory.
fn entries(config: &Config, agent: &AgentConfig) -> Vec<String> {
    let mut all = crate::shared_memory::common_texts(config);
    let folder = crate::agents_admin::profile_folder(config, agent);
    all.extend(crate::memory_edit::read_locked(&folder, "user").unwrap_or_default());
    all
}

/// The form the note shows for the name (never a real first name where a model reads it: tests/prompt_examples.rs).
fn placeholder(lang: &str) -> &'static str {
    match crate::welcome::language(lang) {
        "fr" => "<prénom>",
        "de" => "<Vorname>",
        "es" => "<nombre>",
        "nl" => "<voornaam>",
        _ => "<first name>",
    }
}

/// The note for the guide's turn (in the agent's language `lang`).
pub fn note(lang: &str) -> String {
    format!(
        "{OPEN}\nYou don't know your person's first name yet. Answer what they wrote first (never open with this when \
they ask for something), then ask it once in one short sentence, in the language they write in, like « {} ». If they \
already said it, or your user memory names them, don't ask. When they give it, now or later, save it at once with your \
memory tool in user memory as one line « {} », then go on without remarking on it. If they decline or skip it, \
that's fine: save nothing and never ask again.\n-->",
        question(lang),
        line(lang, placeholder(lang)),
    )
}

/// The note for `agent`'s turn on a message of its person, once: only the guide, only while its state is `pending`
/// and no first name is known (the state becomes `asked` then too). `household_name`: households.rs `name`.
pub fn take_note(config: &Config, agent: &AgentConfig, session: &str, household_name: &str) -> Option<String> {
    if session.starts_with("cron_") {
        return None;
    }
    let state = crate::guide::load(config);
    if state.first_name != Some(Ask::Pending) || state.guide.as_deref() != Some(agent.name.as_str()) {
        return None;
    }
    let known = known_in(&entries(config, agent), household_name);
    let taken = crate::guide::change(config, |s| {
        let pending = s.first_name == Some(Ask::Pending) && s.guide.as_deref() == Some(agent.name.as_str());
        if pending {
            s.first_name = Some(Ask::Asked);
        }
        pending
    });
    match taken {
        Ok(true) if !known => Some(note(&crate::handback::language_of(config, agent))),
        Ok(_) => None,
        Err(err) => {
            tracing::warn!(target: "bipbridge::first_name", agent = %agent.name, error = %err, "first name state not kept");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_line_in_each_language() {
        assert_eq!(line("fr", "Alex"), "Prénom : Alex");
        assert_eq!(line("fr-FR", " Léa "), "Prénom : Léa");
        assert_eq!(line("en", "Alex"), "First name: Alex");
        assert_eq!(line("de", "Alex"), "Vorname: Alex");
        assert_eq!(line("es", "Alex"), "Nombre: Alex");
        assert_eq!(line("nl", "Alex"), "Voornaam: Alex");
        assert_eq!(line("it", "Alex"), "First name: Alex", "another language: English");
    }

    #[test]
    fn the_question_in_each_language() {
        assert_eq!(question("fr"), "Au fait, comment tu t'appelles ?");
        assert_eq!(question("en"), "By the way, what's your name?");
        assert_eq!(question("de"), "Übrigens, wie heißt du?");
        assert_eq!(question("es"), "Por cierto, ¿cómo te llamas?");
        assert_eq!(question("nl"), "Trouwens, hoe heet je?");
        for (lang, _) in QUESTIONS {
            let text = note(lang);
            assert!(text.starts_with(OPEN) && text.ends_with("-->"), "{text}");
            assert!(text.contains(question(lang)) && text.contains(&line(lang, placeholder(lang))), "{text}");
            assert!(text.contains("never ask again") && text.contains("Answer what they wrote first"), "{text}");
        }
    }

    #[test]
    fn a_saved_line_is_found_again_in_every_language() {
        for (lang, _) in LABELS {
            assert!(names_person(&line(lang, "Alex")), "{lang}");
            assert!(names_person(&line(lang, "Élodie")), "{lang}");
        }
    }

    #[test]
    fn a_first_name_already_known() {
        for entry in [
            "Prénom : Alex",
            "« Name: Alex » (importé depuis ChatGPT)",
            "- First name: Alex",
            "Nom : Alex Martin",
            "Je m'appelle Alex et je vis à Lyon",
            "S'appelle Alex, vit à Lyon",
            "The user's name is Alex.",
            "Me llamo Lucía",
            "Je suis Alex",
            "« Alex, 41 ans, vit à Lyon, deux enfants » (importé depuis ChatGPT)",
            "Sam lives in Leeds",
            "Alex Martin, développeur à Lyon",
            "Prénom : Alex · 41 ans",
        ] {
            assert!(names_person(entry), "{entry}");
        }
        for entry in [
            "Nombre d'enfants : 2",
            "Vit à Lyon, deux enfants",
            "Son chat s'appelle Félix",
            "Je suis allergique aux arachides",
            "Je suis Végétarien depuis 2019 et j'aime courir",
            "Rendez-vous : lundi",
            "Name: alex",
            "Vit à Lyon",
            "Aime cuisiner en semaine",
            "Centres d'intérêt : cuisine et sport",
            // a capitalised word then a comma is no name (review 09/12: these stopped the question for good)
            "Marié, deux enfants",
            "Végétarien, aime courir",
            "Vegetarian, loves running",
            "Retraité, 2 petits-enfants",
            // another thing's name, not theirs
            "Company name: Kerfy Studio",
            "Dog's name: Rex",
            "Travaille chez Acme, nom du projet : Hermes",
        ] {
            assert!(!names_person(entry), "{entry}");
        }
        assert!(known_in(&[], "Alex"), "the name given to relatives");
        assert!(!known_in(&["Vit à Lyon".into()], " "));
        assert!(known_in(&["Vit à Lyon".into(), "Prénom : Alex".into()], ""));
    }

    fn place() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::parse_config(
            &serde_json::json!({"bridge_key": "k".repeat(32), "data_dir": dir.path().to_string_lossy()}),
            None,
        )
        .unwrap();
        (dir, config)
    }

    /// An agent whose Hermes home is a test folder (never the account's ~/.hermes).
    fn agent(name: &str) -> AgentConfig {
        static HOME: LazyLock<tempfile::TempDir> = LazyLock::new(|| tempfile::tempdir().unwrap());
        AgentConfig {
            name: name.into(),
            display_name: name.into(),
            hermes_url: format!("http://h/p/{name}"),
            host_home: Some(HOME.path().join(name).to_string_lossy().into_owned()),
            ..Default::default()
        }
    }

    #[test]
    fn the_guide_asks_once_at_the_first_message_and_never_again() {
        let (_dir, config) = place();
        crate::guide::make_guide(&config, "bip", true).unwrap();
        assert_eq!(crate::guide::load(&config).first_name, Some(Ask::Pending));
        // another agent, a routine's turn: nothing, still pending
        assert_eq!(take_note(&config, &agent("coach"), "s1", ""), None);
        assert_eq!(take_note(&config, &agent("bip"), "cron_abc", ""), None);
        assert_eq!(crate::guide::load(&config).first_name, Some(Ask::Pending));
        // the person's first message to the guide: the note, once
        let first = take_note(&config, &agent("bip"), "s1", "").expect("the note");
        assert!(first.starts_with(OPEN), "{first}");
        assert_eq!(crate::guide::load(&config).first_name, Some(Ask::Asked));
        assert_eq!(take_note(&config, &agent("bip"), "s1", ""), None, "never re-asked");
        assert_eq!(take_note(&config, &agent("bip"), "s2", ""), None, "nor in another conversation");
        // a later guide (the role moved, or a first choice again): asked already, the person's state
        crate::guide::make_guide(&config, "vie", true).unwrap();
        assert_eq!(crate::guide::load(&config).first_name, Some(Ask::Asked));
        assert_eq!(take_note(&config, &agent("vie"), "s3", ""), None);
    }

    #[test]
    fn a_known_first_name_is_never_asked() {
        // the name given to the relatives
        let (_dir, config) = place();
        crate::guide::make_guide(&config, "bip", true).unwrap();
        assert_eq!(take_note(&config, &agent("bip"), "s1", "Alex"), None);
        assert_eq!(crate::guide::load(&config).first_name, Some(Ask::Asked), "found known: not asked later either");
        // the guide's own user memory (an import, or said before)
        let (_dir, config) = place();
        crate::guide::make_guide(&config, "memo", true).unwrap();
        let folder = crate::agents_admin::profile_folder(&config, &agent("memo"));
        std::fs::create_dir_all(folder.join("memories")).unwrap();
        std::fs::write(folder.join("memories/USER.md"), "Vit à Lyon\n§\n« Name: Alex » (importé depuis ChatGPT)")
            .unwrap();
        assert_eq!(take_note(&config, &agent("memo"), "s1", ""), None);
    }

    #[test]
    fn a_guide_from_before_or_made_by_hand_never_asks() {
        let (_dir, config) = place();
        // « Peut proposer de nouveaux agents » on an agent: no first conversation, no question
        crate::guide::make_guide(&config, "bip", false).unwrap();
        assert_eq!(crate::guide::load(&config).first_name, None);
        assert_eq!(take_note(&config, &agent("bip"), "s1", ""), None);
        // a guide.json written before the field: read as never asked, and written without it
        let (_dir, config) = place();
        std::fs::write(
            std::path::Path::new(&config.data_dir()).join("guide.json"),
            r#"{"guide": "bip", "intro": ["bip"]}"#,
        )
        .unwrap();
        assert_eq!(take_note(&config, &agent("bip"), "s1", ""), None);
        crate::guide::change(&config, |_| ()).unwrap();
        let saved = std::fs::read_to_string(std::path::Path::new(&config.data_dir()).join("guide.json")).unwrap();
        assert!(!saved.contains("first_name"), "{saved}");
    }
}
