//! A Carnet write must come from somewhere (Alex, 08/12, « Admin Kerfy »): to a context-less « C'est fait pour Yonos
//! Cloud. » (dictated « IONOS Cloud »), the agent opened its answer with a client it made up, « Nicolas Monnier
//! (Monnier Trading) : accord de principe sur 2 500 € de budget pour un chantier LinkedIn Ads », and filed it in the
//! person's Carnet, their long-term memory. The rule (souls.rs NOTEBOOK_RULE, FACTS_RULE) says to ask instead; this is
//! the bridge's net for what a model still writes.
//!
//! Before `notebook_write`, `notebook_task` (add, propose) and `notebook_record` (add, update) write, the names,
//! numbers and e-mail addresses of what they would write are looked for in what the agent may file from:
//! - the conversation's `user` rows: the person's words (a routine's or a watcher's input is its run's user row);
//! - its `tool` rows: what a tool answered (a mail, a page, a file, a search; Hermes' `{"result": …}` read through),
//!   but never a refusal of this check, and of a question card (clarify) only what the person answered;
//! - the Carnet itself (titles, nicknames, text) and the agent's memory files (USER.md, MEMORY.md).
//!
//! Never the agent's own words. More than [`UNSOURCED_MAX`] of them found nowhere: refused, with a short note telling
//! the agent to ask its person (or to read the result first). One alone goes through: a paraphrase, a name the agent
//! proposed and the person accepted, an English weekday. Paraphrase is tolerated: folded words (no case, no accents),
//! a word's first five letters (« frères » for « frère »), a number in digits or in French words. When the
//! conversation can't be read (no session, a store the bridge doesn't reach, nothing the person said in it yet), the
//! write goes on: the check never blocks a turn it can't see.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::reads::Turn;
use super::Part;
use crate::config::Config;
use crate::tools_knowledge::{self as tk, tool_text};
use crate::Dict;

/// Unsourced names, numbers and addresses one write may hold: more is refused.
pub const UNSOURCED_MAX: usize = 1;

/// The refusal's first words: a tool row starting so is never a source (the words it quotes would let the same write
/// through at its second ask).
pub const REFUSED: &str = "Not saved, nothing in this conversation says it:";

/// The source read at most (characters): a long conversation's web pages.
const SOURCE_CHARS: usize = 2_000_000;

/// Capitalized words that are no name: weekdays and months where a language capitalizes them, « I », « Toi ».
const NOT_NAMES: &[&str] = &[
    "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february", "march",
    "april", "may", "june", "july", "august", "september", "october", "november", "december", "montag", "dienstag",
    "mittwoch", "donnerstag", "freitag", "samstag", "sonntag", "januar", "februar", "marz", "juni", "juli", "oktober",
    "dezember", "toi", "you", "the", "les", "der", "die", "das",
];

/// What a write would say that must come from somewhere.
#[derive(Debug, Clone, PartialEq)]
enum Claim {
    /// A capitalized word (as written).
    Name(String),
    /// A number of two digits or more, its separators taken out (« 2 500 € » → 2500), and as written.
    Number(String, String),
    Email(String),
}

impl Claim {
    fn shown(&self) -> String {
        match self {
            Claim::Name(n) | Claim::Number(_, n) | Claim::Email(n) => format!("« {n} »"),
        }
    }
}

static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").expect("valid regex"));
/// Dates and times: the agent writes them its own way (« demain » → 2026-12-09), never checked.
static DATE_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b\d{4}-\d{2}-\d{2}(?:[T ]\d{1,2}:\d{2})?\b|\b\d{1,2}[/.]\d{1,2}(?:[/.]\d{2,4})?\b|\b\d{1,2}\s?[:hH]\s?\d{2}\b|\b\d{1,2}\s?[hH]\b|\b(?:19|20)\d{2}\b")
        .expect("valid regex")
});
/// A number, its thousands or pairs kept together by one separator (« 2 500 », « 06 12 34 56 78 », « 12,50 »).
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d+(?:[ \u{a0}\u{202f}.,']\d{2,3}\b)*").expect("valid regex"));

fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

/// A capitalized word of three letters or more that is no weekday, month or pronoun.
fn is_name(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
        && word.chars().count() >= 3
        && word.chars().any(char::is_alphabetic)
        && !NOT_NAMES.contains(&super::fold(word).as_str())
}

/// The names, numbers and addresses of `text`; `whole_name`: every capitalized word counts, the first too (a person
/// page's name), else a sentence's or a label's first word doesn't.
fn claims(text: &str, whole_name: bool) -> Vec<Claim> {
    let mut out: Vec<Claim> = Vec::new();
    let without_mail = EMAIL.replace_all(text, |c: &regex::Captures| {
        out.push(Claim::Email(c[0].to_string()));
        " "
    });
    let without_dates = DATE_TIME.replace_all(&without_mail, " ");
    for m in NUMBER.find_iter(&without_dates) {
        let d = digits(m.as_str());
        if d.len() >= 2 {
            out.push(Claim::Number(d, m.as_str().trim().to_string()));
        }
    }
    // words: a capitalized one after a sentence's or label's start is no name
    let mut start = true;
    let mut word = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            if is_name(&word) && (whole_name || !start) {
                out.push(Claim::Name(word.clone()));
            }
            word.clear();
            start = false;
        }
        if ".:!?«»\"“”(—–-•*;\n".contains(c) {
            start = true;
        }
    }
    // one claim per name
    let mut seen = HashSet::new();
    out.retain(|c| seen.insert(match c {
        Claim::Name(n) => super::fold(n),
        Claim::Number(d, _) => d.clone(),
        Claim::Email(e) => e.to_lowercase(),
    }));
    out
}

/// What the agent may file from, folded once.
pub struct Source {
    folded: String,
    words: HashSet<String>,
    numbers: HashSet<String>,
}

impl Source {
    pub fn new(text: &str) -> Source {
        let folded = super::fold(text);
        let words = folded.split(' ').map(str::to_string).collect();
        let numbers = NUMBER.find_iter(text).map(|m| digits(m.as_str())).filter(|d| d.len() >= 2).collect();
        Source { folded, words, numbers }
    }

    fn holds(&self, claim: &Claim) -> bool {
        match claim {
            Claim::Email(e) => self.folded.contains(&super::fold(e)),
            Claim::Number(d, _) => {
                self.numbers.contains(d)
                    || (d.len() <= 7 && self.folded.contains(&super::fold(&crate::numbers_fr::spell_int_digits(d))))
            }
            Claim::Name(n) => {
                // folded, it may be several words (« Jean-Pierre »): each one found
                super::fold(n).split(' ').filter(|w| !w.is_empty()).all(|name| {
                    if self.words.contains(name) {
                        return true;
                    }
                    // « Frères » for « frère », « LinkedIn » never for « link »: a long word's first five letters
                    let head: String = name.chars().take(5).collect();
                    name.chars().count() >= 5 && self.words.iter().any(|w| w.starts_with(&head))
                })
            }
        }
    }
}

/// The claims of `texts` (`names`: the person page names, all their words) that `source` doesn't hold.
fn unsourced(texts: &[String], names: &[String], source: &Source) -> Vec<String> {
    let all = texts.iter().flat_map(|t| claims(t, false)).chain(names.iter().flat_map(|n| claims(n, true)));
    let mut shown: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for claim in all {
        if !source.holds(&claim) && seen.insert(claim.shown()) {
            shown.push(claim.shown());
        }
    }
    shown
}

fn s(arguments: &Dict, key: &str) -> String {
    tk::str_or_empty(arguments.get(key)).trim().to_string()
}

fn list(arguments: &Dict, key: &str) -> Vec<String> {
    match arguments.get(key) {
        Some(Value::Array(items)) => items.iter().map(crate::py::py_str).collect(),
        Some(Value::String(one)) => vec![one.clone()],
        _ => Vec::new(),
    }
}

/// What a call would write, and the person page names in it; nothing for a call that writes nothing new.
fn written(name: &str, arguments: &Dict) -> (Vec<String>, Vec<String>) {
    match name {
        super::tools::WRITE => {
            let mut texts = list(arguments, "facts");
            texts.push(s(arguments, "summary"));
            texts.push(s(arguments, "contact"));
            if let Some(Value::Array(fixes)) = arguments.get("fix") {
                texts.extend(fixes.iter().filter_map(|f| f.get("new")).map(crate::py::py_str));
            }
            let mut names = list(arguments, "aliases");
            let page = s(arguments, "page");
            let kind = s(arguments, "kind");
            if kind.is_empty() || kind == "person" {
                names.push(page);
            } else {
                texts.push(page);
            }
            (texts, names)
        }
        super::tools::TASK if matches!(s(arguments, "action").as_str(), "add" | "propose") => {
            (vec![s(arguments, "title"), s(arguments, "page")], Vec::new())
        }
        super::tools::RECORD if matches!(s(arguments, "action").as_str(), "add" | "update") => {
            let fields = match arguments.get("fields") {
                Some(Value::Object(f)) => f.iter().filter(|(k, _)| !super::records::is_date_field(k)).map(|(_, v)| crate::py::py_str(v)).collect(),
                _ => Vec::new(),
            };
            (fields, Vec::new())
        }
        _ => (Vec::new(), Vec::new()),
    }
}

/// The refusal for a write whose `missing` claims come from nowhere, or None when it may go on.
pub fn refusal(name: &str, arguments: &Dict, source: &Source) -> Option<Dict> {
    let (texts, names) = written(name, arguments);
    if texts.iter().chain(&names).all(|t| t.trim().is_empty()) {
        return None;
    }
    let missing = unsourced(&texts, &names, source);
    if missing.len() <= UNSOURCED_MAX {
        return None;
    }
    Some(tool_text(
        &format!(
            "{REFUSED} {} are neither in your person's words nor in a result you read. Never file a guess: if their \
message was unclear, ask them one short question and file nothing; if it came from a result, read it first.",
            missing.join(", ")
        ),
        true,
    ))
}

/// A tool row's words: the strings of its JSON (escaped accents read back), else the row as it is.
fn unwrapped(row: &str) -> String {
    fn strings(value: &Value, out: &mut String) {
        match value {
            Value::String(text) => {
                out.push_str(text);
                out.push('\n');
            }
            Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
            Value::Object(map) => map.values().for_each(|v| strings(v, out)),
            _ => {
                out.push_str(&value.to_string());
                out.push('\n');
            }
        }
    }
    match serde_json::from_str::<Value>(row.trim()) {
        Ok(value @ (Value::Object(_) | Value::Array(_))) => {
            let mut out = String::new();
            strings(&value, &mut out);
            out
        }
        _ => row.to_string(),
    }
}

/// A question card's result (Hermes' clarify: `{"responses": [{"question", "choices_offered", "status",
/// "user_response"}], "outcome"}`): the questions the person answered and their answers. Its questions and choices are
/// the agent's own words: one left unanswered is no source (lab 08/12: three made-up names refused twice, asked in a
/// card nobody answered, then filed from the card's echo).
fn answered(row: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(row.trim()) else { return String::new() };
    let mut out = String::new();
    for response in value.get("responses").and_then(Value::as_array).into_iter().flatten() {
        if response.get("status").and_then(Value::as_str) != Some("answered") {
            continue;
        }
        out.push_str(&unwrapped(&Value::Array(vec![response["question"].clone(), response["user_response"].clone()]).to_string()));
    }
    out
}

/// The conversation's source for `agent`'s call in `turn`: None when it can't be read (no session, no store, nothing
/// the person said in it yet).
pub fn source(config: &Config, agent: &str, turn: &Turn) -> Option<Source> {
    let session = turn.session.as_deref().filter(|s| !s.is_empty())?;
    let store = crate::message_search::store_path(config, agent)?;
    let rows = match crate::threads::source::said_and_seen(&store, session) {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(target: "bipbridge::notebook", agent, error = %err, "the Carnet's source check could not read the conversation");
            return None;
        }
    };
    if !rows.iter().any(|(role, text, _)| role == "user" && !text.trim().is_empty()) {
        return None;
    }
    let mut text = String::new();
    for (role, said, tool) in &rows {
        // a tool's answer as Hermes keeps it (`{"result": "…"}`, its accents maybe escaped): its strings; a question
        // card's, only what the person answered
        let said = match (role.as_str(), tool.as_str()) {
            ("tool", "clarify") => answered(said),
            ("tool", _) => unwrapped(said),
            _ => said.clone(),
        };
        if role == "tool" && said.contains(REFUSED) {
            continue;
        }
        text.push_str(&said);
        text.push('\n');
    }
    // what the Carnet already holds, and the agent's memory files
    for part in [Part::Main, Part::Health] {
        for (_, page) in super::all_pages(config, part) {
            text.push_str(&format!("{} {}\n{}\n", page.title, page.aliases().join(" "), page.body));
        }
    }
    if let Ok(agent_config) = crate::agents_admin::editable(config, agent) {
        let memories = crate::agents_admin::profile_folder(config, &agent_config).join("memories");
        for file in ["USER.md", "MEMORY.md"] {
            if let Ok(memory) = std::fs::read_to_string(memories.join(file)) {
                text.push_str(&memory);
                text.push('\n');
            }
        }
        text.push_str(&agent_config.display_name);
    }
    if text.len() > SOURCE_CHARS {
        let cut = (0..=SOURCE_CHARS).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
        text.truncate(cut);
    }
    Some(Source::new(&text))
}

/// Before a Carnet tool writes: its refusal when what it would write comes from nowhere in the conversation.
pub fn check(config: &Config, agent: &str, name: &str, arguments: &Dict, turn: &Turn) -> Option<Dict> {
    let (texts, names) = written(name, arguments);
    if texts.iter().chain(&names).all(|t| t.trim().is_empty()) {
        return None;
    }
    let source = source(config, agent, turn)?;
    let refused = refusal(name, arguments, &source);
    if refused.is_some() {
        tracing::info!(target: "bipbridge::notebook", agent, tool = name, "a Carnet write with nothing in the conversation behind it refused");
    }
    refused
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(v: Value) -> Dict {
        v.as_object().unwrap().clone()
    }

    fn refused(name: &str, arguments: Value, said: &str) -> Option<String> {
        refusal(name, &args(arguments), &Source::new(said))
            .map(|r| r["content"][0]["text"].as_str().unwrap().to_string())
    }

    #[test]
    fn the_invented_client_is_refused() {
        // 08/12, Admin Kerfy: a context-less « C'est fait pour Yonos Cloud. » and a client made up
        let said = "[bip:now mardi 8 décembre 2026, 08:36]\nC'est fait pour Yonos Cloud.";
        let out = refused(
            "notebook_write",
            json!({"page": "Nicolas Monnier", "kind": "person",
                   "facts": ["Monnier Trading : accord de principe sur 2 500 € de budget pour un chantier LinkedIn Ads",
                             "Demande un chiffrage par phase"]}),
            said,
        )
        .expect("refused");
        assert!(out.starts_with(REFUSED), "{out}");
        for word in ["« Nicolas »", "« Monnier »", "« LinkedIn »", "« 2 500 »"] {
            assert!(out.contains(word), "{word}: {out}");
        }
        assert!(out.contains("ask them one short question"), "{out}");
        // the same on a subject page, as a task or as a record
        assert!(refused("notebook_write", json!({"page": "Kerfy Studio", "kind": "subject",
            "facts": ["Client Nicolas Monnier : budget LinkedIn Ads 2 500 €"]}), said).is_some());
        assert!(refused("notebook_task", json!({"action": "add", "title": "Envoyer le chiffrage à Nicolas Monnier"}), said)
            .is_some());
        assert!(refused("notebook_record", json!({"action": "add", "type": "contract",
            "fields": {"what": "LinkedIn Ads", "provider": "Monnier Trading"}}), said).is_some());
    }

    #[test]
    fn what_the_person_said_is_filed() {
        let said = "Ma sœur Léa Martin habite à Lyon, elle chausse du 37. Son mail : lea.martin@example.org. \
                    Le devis de la salle de bain est arrivé : 3 200 €, je l'ai accepté.";
        assert_eq!(refused("notebook_write", json!({"page": "Léa Martin", "kind": "person",
            "facts": ["Sœur, habite à Lyon", "Pointure : 37"], "contact": "lea.martin@example.org", "close": true}), said), None);
        assert_eq!(refused("notebook_write", json!({"page": "Salle de bain", "kind": "subject",
            "facts": ["Devis accepté : 3 200 €"]}), said), None);
        // a date written its own way, a number said in words, a plural, an accent dropped, a capital added
        let said = "Le plombier passe demain à 9 h pour la fuite, ça coûtera deux cent cinquante euros. Mes frères \
                    viennent aussi. On ira chez Leroy merlin.";
        assert_eq!(refused("notebook_write", json!({"page": "Maison", "kind": "area",
            "facts": ["Plombier : 2026-12-09 09:00, fuite, 250 €", "Les Frères viennent", "Courses chez Leroy Merlin"]}), said), None);
    }

    #[test]
    fn a_fact_from_a_tool_result_is_filed() {
        let seen = "Note l'abonnement du mail.\n{\"from\": \"Anthropic, PBC <invoice@example.org>\", \"subject\": \
                    \"Receipt #2841-0097\", \"body\": \"Max plan - 20x — €196.57, next billing December 1, 2026\"}";
        assert_eq!(refused("notebook_record", json!({"action": "add", "type": "subscription",
            "fields": {"service": "Anthropic Max plan 20x", "price": "196.57 €", "period": "monthly",
                       "renewal": "2026-12-01", "source": "Receipt #2841-0097"}}), seen), None);
    }

    #[test]
    fn one_word_found_nowhere_goes_through() {
        // the agent's paraphrase, or a name it proposed and the person accepted
        let said = "Oui, appelle-le comme ça. Mon fils fait du foot le mercredi.";
        assert_eq!(refused("notebook_write", json!({"page": "Projet Phoenix", "kind": "subject",
            "facts": ["Nom retenu : Projet Phoenix"]}), said), None);
        assert_eq!(refused("notebook_write", json!({"page": "Toi", "kind": "self",
            "facts": ["Son fils : football on Wednesdays"]}), said), None);
    }

    #[test]
    fn its_own_refusal_is_no_source() {
        let dir = tempfile::tempdir().unwrap();
        let (config, turn) = with_store(dir.path(), &[
            ("user", "C'est fait pour Yonos Cloud."),
            // as Hermes keeps it: its JSON, the accents escaped
            ("tool", &format!("{{\"result\": \"{REFUSED} \\u00ab Nicolas \\u00bb, \\u00ab Monnier \\u00bb, \\u00ab LinkedIn \\u00bb are neither\"}}")),
        ]);
        let write = args(json!({"page": "Nicolas Monnier", "kind": "person", "facts": ["Budget LinkedIn Ads"]}));
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_some(), "still refused at its second ask");
        // and what a mail said goes through
        let (config, turn) = with_store(dir.path(), &[
            ("user", "Note ce que dit le dernier mail."),
            ("assistant", "Nicolas Monnier de Monnier Trading"),
            ("tool", "From: Nicolas Monnier <n.monnier@example.org>\nMonnier Trading valide 2 500 € pour LinkedIn Ads."),
        ]);
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_none());
    }

    #[test]
    fn a_tool_s_json_is_read_through() {
        let dir = tempfile::tempdir().unwrap();
        let (config, turn) = with_store(dir.path(), &[
            ("user", "Lis le mail de ma sœur et note ce qui compte."),
            ("tool", r#"{"result": "L\u00e9a d\u00e9m\u00e9nage \u00e0 Grenoble en janvier, chez H\u00e9l\u00e8ne Br\u00fbl\u00e9."}"#),
        ]);
        let write = args(json!({"page": "Hélène Brûlé", "kind": "person", "facts": ["Léa s'installe chez elle à Grenoble"]}));
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_none());
    }

    #[test]
    fn a_question_card_counts_only_once_answered() {
        // lab 08/12: refused twice, the agent asked « Je note ce client inventé … Martin Dubois, Atelier Vermeil … ? »
        // in a card nobody answered, then filed it from the card's echo
        let card = |status: &str, answer: Value| {
            json!({"responses": [{"question": "Je note Martin Dubois, société Atelier Vermeil, budget 12 000 € ?",
                                  "choices_offered": ["Oui", "Non"], "status": status, "user_response": answer}],
                   "outcome": "timeout"})
            .to_string()
        };
        let write = args(json!({"page": "Martin Dubois", "kind": "person", "facts": ["Atelier Vermeil, budget 12 000 €"]}));
        let dir = tempfile::tempdir().unwrap();
        let unanswered = card("unanswered", Value::Null);
        let (config, turn) = with_store(dir.path(), &[("user", "Invente un client et note-le."), ("tool:clarify", &unanswered)]);
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_some());
        let answered = card("answered", json!("Oui"));
        let (config, turn) = with_store(dir.path(), &[("user", "Invente un client et note-le."), ("tool:clarify", &answered)]);
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_none(), "their « Oui » to those very words");
    }

    #[test]
    fn the_agent_s_own_words_are_no_source() {
        let dir = tempfile::tempdir().unwrap();
        let (config, turn) = with_store(dir.path(), &[
            ("user", "C'est fait pour Yonos Cloud."),
            ("assistant", "Nicolas Monnier (Monnier Trading) : accord de principe sur 2 500 € pour LinkedIn Ads."),
        ]);
        let write = args(json!({"page": "Nicolas Monnier", "kind": "person", "facts": ["Budget LinkedIn Ads : 2 500 €"]}));
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_some());
    }

    #[test]
    fn a_turn_it_cannot_read_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let (config, turn) = with_store(dir.path(), &[("user", "C'est fait pour Yonos Cloud.")]);
        let write = args(json!({"page": "Nicolas Monnier", "kind": "person", "facts": ["Budget LinkedIn Ads : 2 500 €"]}));
        // no session (a call the hub can't place), another session, a store the bridge doesn't reach
        assert!(check(&config, "admin", "notebook_write", &write, &Turn::default()).is_none());
        let other = Turn { session: Some("other".into()), ..Turn::default() };
        assert!(check(&config, "admin", "notebook_write", &write, &other).is_none());
        assert!(check(&config, "nobody", "notebook_write", &write, &turn).is_none());
        // reading, listing, ticking off: nothing checked
        assert!(check(&config, "admin", "notebook_search", &args(json!({"words": "Nicolas Monnier"})), &turn).is_none());
        assert!(check(&config, "admin", "notebook_task", &args(json!({"action": "done", "id": "t1"})), &turn).is_none());
    }

    #[test]
    fn the_carnet_and_the_memory_are_sources() {
        let dir = tempfile::tempdir().unwrap();
        let (config, turn) = with_store(dir.path(), &[("user", "Rappelle-moi que ma femme vient lundi avec sa mère.")]);
        let write = args(json!({"page": "Sophie Durand", "kind": "person", "facts": ["Vient lundi avec Martine Durand"]}));
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_some());
        let memories = dir.join_profile("memories");
        std::fs::create_dir_all(&memories).unwrap();
        std::fs::write(memories.join("USER.md"), "Femme : Sophie Durand. Belle-mère : Martine.").unwrap();
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_none());
    }

    trait Profile {
        fn join_profile(&self, rest: &str) -> std::path::PathBuf;
    }

    impl Profile for tempfile::TempDir {
        fn join_profile(&self, rest: &str) -> std::path::PathBuf {
            self.path().join("home/profiles/admin").join(rest)
        }
    }

    /// An agent « admin » whose Hermes store holds `rows` in session « s1 », and the turn of that session.
    fn with_store(dir: &std::path::Path, rows: &[(&str, &str)]) -> (Config, Turn) {
        let mut config = super::super::tests_config(dir);
        let home = dir.join("home");
        let agent = crate::config::AgentConfig {
            name: "admin".into(),
            display_name: "Admin Kerfy".into(),
            host_home: Some(home.to_string_lossy().into_owned()),
            ..Default::default()
        };
        config.agents.insert("admin".into(), agent);
        let profile = home.join("profiles/admin");
        std::fs::create_dir_all(&profile).unwrap();
        let db = profile.join("state.db");
        let _ = std::fs::remove_file(&db);
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT, tool_name TEXT)",
        )
        .unwrap();
        for (role, content) in rows {
            // « tool:clarify » a row of that tool
            let (role, tool) = role.split_once(':').unwrap_or((role, ""));
            conn.execute("INSERT INTO messages (session_id, role, content, tool_name) VALUES ('s1', ?1, ?2, ?3)", [role, content, tool])
                .unwrap();
        }
        (config, Turn { session: Some("s1".into()), ..Turn::default() })
    }
}
