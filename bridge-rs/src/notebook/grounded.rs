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
//! Never the agent's own words: not its memory entries written in this conversation (Hermes' memory tool applies them
//! at once, and its answer echoes them), not a question card's words the person didn't say yes to. Each fact (or
//! field, name, summary) may hold one claim found nowhere — a paraphrase, a name the agent proposed and the person
//! accepted —; two in one: refused, with a short note telling the agent to ask its person (or to read the result
//! first). A made-up fact holding a single claim still goes through: the rule (FACTS_RULE) is the first guard. Paraphrase is tolerated: folded words
//! (no case, no accents), a word and its longer or shorter form by up to three letters (« frères » for « frère », never
//! « Nicole » for « Nicolas »), numbers compared by value (« 2,5k » is 2 500, « 2 500,00 » is 2500, « +33 6 » is
//! « 06 »), a number in French words, dates never checked, short all-caps words (« TTC », « RDV ») no name.
//!
//! What is read: the Carnet and the memory first, then the conversation from its newest row back, [`SOURCE_CHARS`] in
//! all. A Live call reads the conversation it continues too (its brief is in the system prompt, not in a row). A photo
//! among the person's last messages (a business card, a receipt: read by the model, never by the bridge) lets the write
//! go on, as does a conversation that can't be read (no session, a store the bridge doesn't reach, nothing the person
//! said in it yet): the check never blocks a turn it can't see. German capitalizes its nouns: a paraphrase there may
//! be refused more often (left as it is, 08/12 review).

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::reads::Turn;
use super::Part;
use crate::config::Config;
use crate::tools_knowledge::{self as tk, tool_text};
use crate::Dict;

/// Unsourced names, numbers and addresses one fact may hold: more is refused.
pub const UNSOURCED_MAX: usize = 1;

/// The person's last messages a photo among them lets the write go on.
const PHOTO_MESSAGES: usize = 3;

/// The refusal's first words: a tool row starting so is never a source (the words it quotes would let the same write
/// through at its second ask).
pub const REFUSED: &str = "Not saved, nothing in this conversation says it:";

/// The source read at most (characters): a long conversation's web pages.
pub const SOURCE_CHARS: usize = 2_000_000;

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
/// Month names (fr, en, de, es) and their short forms, for the dates written with one.
const MONTHS: &str = "janvier|janv|f[ée]vrier|f[ée]vr?|mars|avril|avr|mai|juin|juillet|juil|ao[uû]t|septembre|sept|octobre|\
novembre|d[ée]cembre|d[ée]c|january|jan|february|feb|march|mar|april|apr|may|june|jun|july|jul|august|aug|september|\
sep|october|oct|november|nov|december|dec|januar|februar|m[äa]rz|juni|juli|oktober|dezember|enero|febrero|marzo|abril|\
mayo|junio|julio|agosto|septiembre|octubre|noviembre|diciembre";

/// Dates and times: the agent writes them its own way (« demain » → 2026-12-09, « jeudi 17 décembre »), never checked.
static DATE_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)\b\d{{4}}-\d{{2}}-\d{{2}}(?:[T ]\d{{1,2}}:\d{{2}})?\b|\b\d{{1,2}}[/.]\d{{1,2}}(?:[/.]\d{{2,4}})?\b|\b\d{{1,2}}\s?[:hH]\s?\d{{2}}\b|\b\d{{1,2}}\s?[hH]\b|\b(?:19|20)\d{{2}}\b|\b\d{{1,2}}(?:er|st|nd|rd|th)?\.?\s+(?:de\s+)?(?:{MONTHS})\b\.?|\b(?:{MONTHS})\.?\s+\d{{1,2}}(?:st|nd|rd|th)?\b"
    ))
    .expect("valid regex")
});
/// A number: an international prefix, its thousands or pairs kept together by one separator (« 2 500 »,
/// « 06 12 34 56 78 »), its decimals, a « k » (« 2,5k »).
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d+(?:[ \u{a0}\u{202f}.,']\d{2,3}\b)*(?:[.,]\d{1,2})?(?:\s?[kK])?\b").expect("valid regex")
});
/// A phone number with its international prefix (« +33 6 12 34 56 78 », « 0033 6… »).
static PHONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:\+|\b00)\d{1,3}(?:[ .\u{a0}\-]?\d{1,4}){2,7}\b").expect("valid regex"));

/// The numbers of `text` by value: its phones with a prefix, then the rest.
fn numbers_in(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let rest = PHONE.replace_all(text, |c: &regex::Captures| {
        out.extend(number_value(&c[0]).map(|v| (v, c[0].trim().to_string())));
        " "
    });
    out.extend(NUMBER.find_iter(&rest).filter_map(|m| number_value(m.as_str()).map(|v| (v, m.as_str().trim().to_string()))));
    out
}

fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

/// A number by its value, as one text: « 2 500,00 » and « 2500 » → 2500, « 12,50 » → 12.5, « 2,5k » → 2500,
/// « +33 6 12 34 56 78 » and « 0033 6… » → 0612345678 (a phone's digits, leading zero kept); None under two digits.
fn number_value(raw: &str) -> Option<String> {
    let mut text = raw.trim();
    let thousand = text.ends_with(['k', 'K']);
    if thousand {
        text = text[..text.len() - 1].trim_end();
    }
    if text.starts_with('+') || text.starts_with("00") {
        let all = digits(text);
        let national = all.strip_prefix("0033").or_else(|| all.strip_prefix("33"));
        return Some(national.map(|rest| format!("0{rest}")).unwrap_or(all));
    }
    // decimals: after the last « . » or « , », when it is the only one of its kind and one or two digits follow (any
    // count before a « k »)
    let (mut int, mut dec) = (digits(text), String::new());
    if let Some(at) = text.rfind(['.', ',']) {
        let sep = text[at..].chars().next().unwrap_or('.');
        let after = &text[at + 1..];
        let alone = text.matches(sep).count() == 1;
        if alone && after.chars().all(|c| c.is_ascii_digit()) && (after.len() <= 2 || (thousand && after.len() <= 3)) {
            int = digits(&text[..at]);
            dec = after.to_string();
        }
    }
    if thousand {
        let padded = format!("{dec:0<3}");
        int = format!("{int}{}", &padded[..3]);
        dec = padded[3..].to_string();
    }
    let dec = dec.trim_end_matches('0');
    if dec.is_empty() && int.len() < 2 {
        return None;
    }
    Some(if dec.is_empty() { int } else { format!("{int}.{dec}") })
}

/// A capitalized word of three letters or more that is no weekday, month or pronoun, nor a short all-caps one
/// (« TTC », « RDV », « IONOS »: abbreviations as often as names).
fn is_name(word: &str) -> bool {
    let letters = word.chars().filter(|c| c.is_alphabetic()).count();
    let all_caps = word.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase);
    word.chars().next().is_some_and(char::is_uppercase)
        && word.chars().count() >= 3
        && letters > 0
        && !(all_caps && letters <= 5)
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
    out.extend(numbers_in(&without_dates).into_iter().map(|(value, shown)| Claim::Number(value, shown)));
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
        let numbers = numbers_in(text).into_iter().map(|(value, _)| value).collect();
        Source { folded, words, numbers }
    }

    fn holds(&self, claim: &Claim) -> bool {
        match claim {
            Claim::Email(e) => self.folded.contains(&super::fold(e)),
            Claim::Number(d, _) => {
                self.numbers.contains(d)
                    || (d.len() <= 7
                        && d.chars().all(|c| c.is_ascii_digit())
                        && self.folded.contains(&super::fold(&crate::numbers_fr::spell_int_digits(d))))
            }
            Claim::Name(n) => {
                // folded, it may be several words (« Jean-Pierre »): each one found
                super::fold(n).split(' ').filter(|w| !w.is_empty()).all(|name| {
                    if self.words.contains(name) {
                        return true;
                    }
                    // « Frères » for « frère »: one the other's start, three letters apart at most, four at least;
                    // never « Nicole » for « Nicolas », « traditionnelles » for « Trading »
                    let n = name.chars().count();
                    n >= 4
                        && self.words.iter().any(|w| {
                            let m = w.chars().count();
                            m >= 4 && n.abs_diff(m) <= 3 && (w.starts_with(name) || name.starts_with(w.as_str()))
                        })
                })
            }
        }
    }
}

/// The claims `source` doesn't hold, all of them (each once), and whether too many: more than [`UNSOURCED_MAX`] in one
/// text (a fact, a field, a name, the summary). `texts`: (text, every capitalized word a name: a person page's name, an
/// alias, a record's field).
fn unsourced(texts: &[(String, bool)], source: &Source) -> (Vec<String>, bool) {
    let mut shown: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut worst = 0usize;
    for (text, whole) in texts {
        let found = claims(text, *whole);
        if found.is_empty() {
            continue;
        }
        let missing: Vec<String> = found.iter().filter(|c| !source.holds(c)).map(Claim::shown).collect();
        worst = worst.max(missing.len());
        shown.extend(missing.into_iter().filter(|m| seen.insert(m.clone())));
    }
    (shown, worst > UNSOURCED_MAX)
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

/// What a call would write, each text with whether all its capitalized words are names (a person page's name, an
/// alias, a record's field: its first word too); nothing for a call that writes nothing new.
fn written(name: &str, arguments: &Dict) -> Vec<(String, bool)> {
    let mut texts: Vec<(String, bool)> = Vec::new();
    match name {
        super::tools::WRITE => {
            texts.extend(list(arguments, "facts").into_iter().map(|f| (f, false)));
            texts.push((s(arguments, "summary"), false));
            texts.push((s(arguments, "contact"), false));
            if let Some(Value::Array(fixes)) = arguments.get("fix") {
                texts.extend(fixes.iter().filter_map(|f| f.get("new")).map(|n| (crate::py::py_str(n), false)));
            }
            texts.extend(list(arguments, "aliases").into_iter().map(|a| (a, true)));
            let kind = s(arguments, "kind");
            texts.push((s(arguments, "page"), kind.is_empty() || kind == "person"));
        }
        super::tools::TASK if matches!(s(arguments, "action").as_str(), "add" | "propose") => {
            texts.push((s(arguments, "title"), false));
            texts.push((s(arguments, "page"), false));
        }
        super::tools::RECORD if matches!(s(arguments, "action").as_str(), "add" | "update") => {
            if let Some(Value::Object(fields)) = arguments.get("fields") {
                texts.extend(
                    fields
                        .iter()
                        .filter(|(k, _)| !super::records::is_date_field(k))
                        .map(|(_, v)| (crate::py::py_str(v), true)),
                );
            }
        }
        _ => {}
    }
    texts.retain(|(t, _)| !t.trim().is_empty());
    texts
}

/// The refusal for a write whose claims come from nowhere, or None when it may go on.
pub fn refusal(name: &str, arguments: &Dict, source: &Source) -> Option<Dict> {
    let texts = written(name, arguments);
    if texts.is_empty() {
        return None;
    }
    let (missing, too_many) = unsourced(&texts, source);
    if !too_many {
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
        let answer = &response["user_response"];
        out.push_str(&unwrapped(&Value::Array(vec![answer.clone()]).to_string()));
        // the question's words only on a yes: a « Non » to « Je note Martin Dubois ? » sources nothing
        if yes(answer) {
            out.push_str(&unwrapped(&Value::Array(vec![response["question"].clone()]).to_string()));
        }
    }
    out
}

/// A question card's answer that says yes (« Oui », « OK », « D'accord », « Yes »…).
fn yes(answer: &Value) -> bool {
    const YES: &[&str] = &["oui", "yes", "ok", "okay", "d accord", "ja", "si", "vas y", "go", "parfait", "exactement",
                           "c est ca", "oui note", "oui vas y", "bien sur", "sure", "yep", "ouais"];
    let said = match answer {
        Value::String(t) => t.clone(),
        Value::Array(items) => items.iter().map(crate::py::py_str).collect::<Vec<_>>().join(" "),
        _ => return false,
    };
    let folded = super::fold(&said);
    YES.iter().any(|y| folded == *y || folded.starts_with(&format!("{y} ")))
}

/// The agent's memory files, without the entries it wrote itself in `session` (Hermes' memory tool applies them at
/// once: an invented fact put there first would be its own source).
fn memories(config: &Config, agent: &str, store: &std::path::Path, session: &str) -> String {
    let Ok(agent_config) = crate::agents_admin::editable(config, agent) else { return String::new() };
    let written: Vec<String> = crate::threads::source::memory_writes(store, session)
        .unwrap_or_default()
        .iter()
        .map(|w| super::fold(w))
        .filter(|w| w.len() >= 8)
        .collect();
    let folder = crate::agents_admin::profile_folder(config, &agent_config).join("memories");
    let mut out = String::new();
    for file in ["USER.md", "MEMORY.md"] {
        let Ok(text) = std::fs::read_to_string(folder.join(file)) else { continue };
        for entry in text.split('§') {
            let folded = super::fold(entry);
            if written.iter().any(|w| folded.contains(w.as_str()) || (!folded.is_empty() && w.contains(&folded))) {
                continue;
            }
            out.push_str(entry);
            out.push('\n');
        }
    }
    out.push_str(&agent_config.display_name);
    out
}

/// The conversation's source for `agent`'s call in `turn`: None when it can't be read (no session, no store, nothing
/// the person said in it yet) or when a photo is among the person's last messages.
pub fn source(config: &Config, agent: &str, turn: &Turn) -> Option<Source> {
    let session = turn.session.as_deref().filter(|s| !s.is_empty())?;
    let store = crate::message_search::store_path(config, agent)?;
    // what the Carnet already holds and the memory first (half the budget at most), then the newest rows
    let mut text = String::new();
    for part in [Part::Main, Part::Health] {
        for (_, page) in super::all_pages(config, part) {
            text.push_str(&format!("{} {}\n{}\n", page.title, page.aliases().join(" "), page.body));
        }
    }
    text.push_str(&memories(config, agent, &store, session));
    text.push('\n');
    if text.len() > SOURCE_CHARS / 2 {
        let cut = (0..=SOURCE_CHARS / 2).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
        text.truncate(cut);
    }
    let budget = SOURCE_CHARS - text.len();
    let read = |session: &str, budget: usize| match crate::threads::source::said_and_seen(&store, session, budget) {
        Ok(rows) => Some(rows),
        Err(err) => {
            tracing::warn!(target: "bipbridge::notebook", agent, error = %err, "the Carnet's source check could not read the conversation");
            None
        }
    };
    let own = read(session, budget)?;
    // a photo among the person's last messages: the bridge can't read it, the model did
    if own.iter().filter(|r| r.role == "user").take(PHOTO_MESSAGES).any(|r| r.image) {
        return None;
    }
    let mut rows = own;
    // a Live call: the conversation it continues too (its brief is in the system prompt, not in a row)
    if let Some(continued) = turn.continues.as_deref().filter(|c| !c.is_empty() && *c != session) {
        let used: usize = rows.iter().map(|r| r.text.len()).sum();
        rows.extend(read(continued, budget.saturating_sub(used))?);
    }
    if !rows.iter().any(|r| r.role == "user" && !r.text.trim().is_empty()) {
        return None;
    }
    for row in &rows {
        // a tool's answer as Hermes keeps it (`{"result": "…"}`, its accents maybe escaped): its strings; a question
        // card's, only what the person answered; the memory tool's, never (it echoes the agent's own entries)
        let said = match (row.role.as_str(), row.tool.as_str()) {
            ("tool", "clarify") => answered(&row.text),
            ("tool", "memory") => continue,
            ("tool", _) => unwrapped(&row.text),
            _ => row.text.clone(),
        };
        if row.role == "tool" && said.contains(REFUSED) {
            continue;
        }
        text.push_str(&said);
        text.push('\n');
    }
    Some(Source::new(&text))
}

/// Before a Carnet tool writes: its refusal when what it would write comes from nowhere in the conversation.
pub fn check(config: &Config, agent: &str, name: &str, arguments: &Dict, turn: &Turn) -> Option<Dict> {
    if written(name, arguments).is_empty() {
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
        let rows: Vec<(&str, &str, &str)> = rows.iter().map(|(role, content)| ("s1", *role, *content)).collect();
        with_sessions(dir, &rows)
    }

    /// The same with rows in several sessions: (session, role, content); « tool:clarify » a row of that tool,
    /// « assistant:calls » an assistant row whose content is its `tool_calls`.
    fn with_sessions(dir: &std::path::Path, rows: &[(&str, &str, &str)]) -> (Config, Turn) {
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
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT, tool_name TEXT, \
             tool_calls TEXT)",
        )
        .unwrap();
        for (session, role, content) in rows {
            let (role, tool) = role.split_once(':').unwrap_or((role, ""));
            if tool == "calls" {
                conn.execute("INSERT INTO messages (session_id, role, content, tool_calls) VALUES (?1, ?2, '', ?3)",
                             rusqlite::params![session, role, content])
                    .unwrap();
                continue;
            }
            conn.execute("INSERT INTO messages (session_id, role, content, tool_name) VALUES (?1, ?2, ?3, ?4)",
                         rusqlite::params![session, role, content, tool])
                .unwrap();
        }
        (config, Turn { session: Some("s1".into()), ..Turn::default() })
    }

    /// Whether every claim of `written` is held by `said`.
    fn held(written: &str, said: &str) -> bool {
        let source = Source::new(said);
        claims(written, false).iter().all(|c| source.holds(c))
    }

    #[test]
    fn b1_a_photo_lets_the_write_go_on() {
        // a business card sent as a photo, then « Note ce contact »: the model read it, the bridge can't
        let photo = format!("{}{}", crate::threads::source::CONTENT_JSON_PREFIX,
            json!([{"type": "text", "text": "Voilà sa carte."},
                   {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AAAA"}}]));
        let dir = tempfile::tempdir().unwrap();
        let write = args(json!({"page": "Sophie Garnier", "kind": "person",
            "facts": ["Directrice, Atelier Lumière", "Téléphone : 06 41 22 87 90"], "contact": "s.garnier@example.org"}));
        let (config, turn) = with_store(dir.path(), &[("user", &photo), ("user", "Note ce contact.")]);
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_none());
        // as a place keeps it (lab 08/12): the photo in a file the person's message names
        let kept = "<!--bip:now mardi 8 décembre 2026, 12:14-->\nNote ce contact dans mon carnet.\n\n[Image attached at: \
                    /home/bip/.hermes/profiles/agent/cache/documents/native-inputs/b8b7/api_b8b7.png]\n[screenshot]\n";
        let (config, turn) = with_store(dir.path(), &[("user", kept)]);
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_none());
        // a photo four messages back: checked again
        let (config, turn) = with_store(dir.path(), &[("user", &photo), ("user", "Merci."), ("user", "Et sinon ?"),
                                                      ("user", "Bon."), ("user", "Note ce contact.")]);
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_some());
    }

    #[test]
    fn b2_the_newest_turn_is_read_first_in_a_long_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let page = "x ".repeat(1_080_000);
        let (config, turn) = with_store(dir.path(), &[
            ("user", "Lis cette page."),
            ("tool", &page),
            ("user", "Ma sœur Léa Martin habite à Grenoble, elle chausse du 38, son mail : lea.martin@example.org."),
        ]);
        let write = args(json!({"page": "Léa Martin", "kind": "person",
            "facts": ["Habite à Grenoble", "Pointure : 38"], "contact": "lea.martin@example.org"}));
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_none());
        // and only up to the budget: the oldest rows past it are not read
        let rows = crate::threads::source::said_and_seen(
            &dir.path().join("home/profiles/admin/state.db"), "s1", 1000).unwrap();
        assert_eq!(rows.len(), 2, "the newest row, then the long one reaching the budget");
        assert!(rows[0].text.starts_with("Ma sœur"));
    }

    #[test]
    fn s1_a_date_with_its_month_is_never_checked() {
        assert!(held("Rendez-vous jeudi 17 décembre chez le dentiste", "jeudi prochain, le dentiste"));
        assert!(held("Livraison le 1er mars", "livraison au début du mois prochain"));
        assert!(held("Call on December 17th", "next Thursday"));
        assert!(held("Termin am 17. Dezember", "nächsten Donnerstag"));
        assert!(!held("Budget : 1 700 €", "jeudi 17 décembre"));
    }

    #[test]
    fn s2_numbers_are_compared_by_value() {
        assert_eq!(number_value("2,5k").as_deref(), Some("2500"));
        assert_eq!(number_value("2 500,00").as_deref(), Some("2500"));
        assert_eq!(number_value("12,50").as_deref(), Some("12.5"));
        assert_eq!(number_value("2,500").as_deref(), Some("2500"));
        assert_eq!(number_value("+33 6 12 34 56 78").as_deref(), Some("0612345678"));
        assert_eq!(number_value("06.12.34.56.78").as_deref(), Some("0612345678"));
        assert_eq!(number_value("7"), None);
        assert!(held("Budget : 2 500 €", "ils mettent 2,5k sur la table"));
        assert!(held("Téléphone : +33 6 12 34 56 78", "son numéro c'est le 06 12 34 56 78"));
        assert!(held("Montant : 2 500,00 €", "2500 euros"));
        assert!(held("Prix : 12.50 €", "12,50 €"));
        assert!(!held("Budget : 3 500 €", "ils mettent 2,5k sur la table"));
    }

    #[test]
    fn s3_short_capitals_and_one_miss_per_fact() {
        let said = "Le devis c'est 1 200 euros toutes taxes, rendez-vous chez le docteur Martin mardi.";
        assert_eq!(refused("notebook_write", json!({"page": "Maison", "kind": "area",
            "facts": ["Devis : 1 200 € TTC", "RDV chez le Dr Martin"]}), said), None);
        // four facts, one paraphrase each: goes through
        let said = "Mon frère Paul vit à Nantes, ma sœur Inès à Lille, mon oncle Marc à Brest, ma tante Lise à Pau.";
        assert_eq!(refused("notebook_write", json!({"page": "Famille", "kind": "area",
            "facts": ["Paul : Nantes, quartier Chantenay", "Inès : Lille, quartier Wazemmes", "Marc : Brest, port",
                      "Lise : Pau, centre"]}), said), None);
        // two made up in one fact: refused
        assert!(refused("notebook_write", json!({"page": "Famille", "kind": "area",
            "facts": ["Paul : Nantes", "Inès travaille chez Airbus avec Gérard"]}), said).is_some());
        // long all-caps words still count
        assert!(!held("Campagne avec MONNIERTRADING", "une campagne"));
    }

    #[test]
    fn s4_what_the_agent_put_in_its_memory_is_no_source() {
        let dir = tempfile::tempdir().unwrap();
        let call = json!([{"id": "c1", "type": "function", "function": {"name": "memory", "arguments":
            json!({"action": "add", "target": "memory",
                   "content": "Client Nicolas Monnier (Monnier Trading) : 2 500 € LinkedIn Ads"}).to_string()}}]).to_string();
        let (config, turn) = with_store(dir.path(), &[
            ("user", "C'est fait pour Yonos Cloud."),
            ("assistant:calls", &call),
            ("tool:memory", r#"{"success": true, "current_entries": ["Client Nicolas Monnier (Monnier Trading) : 2 500 € LinkedIn Ads"]}"#),
        ]);
        let memories = dir.join_profile("memories");
        std::fs::create_dir_all(&memories).unwrap();
        std::fs::write(memories.join("MEMORY.md"),
            "Kerfy Studio : appli BipAgents\n§\nClient Nicolas Monnier (Monnier Trading) : 2 500 € LinkedIn Ads").unwrap();
        let write = args(json!({"page": "Nicolas Monnier", "kind": "person", "facts": ["Budget LinkedIn Ads : 2 500 €"]}));
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_some());
        // an entry from an earlier conversation stays a source
        let earlier = args(json!({"page": "Kerfy Studio", "kind": "subject", "facts": ["Appli BipAgents en bêta"]}));
        assert!(check(&config, "admin", "notebook_write", &earlier, &turn).is_none());
    }

    #[test]
    fn s5_a_longer_or_shorter_word_only_close_to_it() {
        assert!(!held("Contrat avec Monnier Trading", "les méthodes traditionnelles de Monnier"));
        assert!(!held("Rendez-vous avec Bruno Nicolas", "Nicole et Bruno"));
        assert!(held("Les Frères Martin", "mes frères Martin"));
        assert!(held("Avec les Durands", "les Durand"));
    }

    #[test]
    fn s6_a_live_call_reads_the_conversation_it_continues() {
        let dir = tempfile::tempdir().unwrap();
        let (config, _) = with_sessions(dir.path(), &[
            ("s1", "user", "Le devis de Carrelage Moreau est arrivé : 3 400 €, pose en février."),
            ("live1", "user", "Note ce qu'on a dit sur le devis."),
        ]);
        let write = args(json!({"page": "Salle de bain", "kind": "subject",
            "facts": ["Devis Carrelage Moreau : 3 400 €"]}));
        let live = Turn { session: Some("live1".into()), ..Turn::default() };
        assert!(check(&config, "admin", "notebook_write", &write, &live).is_some(), "the call alone");
        let continued = Turn { continues: Some("s1".into()), ..live };
        assert!(check(&config, "admin", "notebook_write", &write, &continued).is_none());
    }

    #[test]
    fn nit_a_no_to_a_card_sources_nothing() {
        let card = json!({"responses": [{"question": "Je note Martin Dubois, Atelier Vermeil, 12 000 € ?",
                                          "choices_offered": ["Oui", "Non"], "status": "answered",
                                          "user_response": "Non"}], "outcome": "answered"}).to_string();
        let dir = tempfile::tempdir().unwrap();
        let (config, turn) = with_store(dir.path(), &[("user", "Invente un client."), ("tool:clarify", &card)]);
        let write = args(json!({"page": "Martin Dubois", "kind": "person", "facts": ["Atelier Vermeil, 12 000 €"]}));
        assert!(check(&config, "admin", "notebook_write", &write, &turn).is_some());
    }

    #[test]
    fn nit_a_record_field_s_first_word_is_checked() {
        let said = "C'est fait pour Yonos Cloud.";
        assert!(refused("notebook_record", json!({"action": "add", "type": "contract",
            "fields": {"provider": "Monnier Trading", "what": "Budget LinkedIn"}}), said).is_some());
    }
}
