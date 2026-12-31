//! What the agent says is in the language its person wrote last, whatever the conversation was in before: a first question
//! in French, then a call and messages in English, and it went on « Je relance la réservation… » (Alex 27/12). The model
//! follows what it reads most of, so the turn says the language at its end, and a sentence that still isn't in it is
//! given back to the model once before it is shown.

use serde_json::Value;

use super::llm::{short_answer, CallUsage, ToolCall};
use super::{profile::ModelEndpoint, state_db::{StateDb, StoredMessage}};
use crate::config::Config;
use crate::handback::{foreign, language_after};
use crate::souls::{familiar_rule, language_name};
use crate::threads::timeline::{message_parts, person_text};

/// The arguments of a call that its person reads.
const SHOWN: [&str; 3] = ["say", "question", "reason"];

/// The person's side of a conversation: the language of their last message, their words, whether another came before.
#[derive(Default)]
pub(super) struct Said {
    pub lang: Option<&'static str>,
    words: Vec<String>,
    told: Option<&'static str>,
    mixed: bool,
}

impl Said {
    /// The person's rows of the conversation, then of a call that goes on from it since (its own session); a call's follow
    /// those of the conversation it goes on from.
    pub fn of(config: &Config, agent: &str, db: &StateDb, session: &str, rows: &[StoredMessage]) -> Self {
        let load = |session: &str| db.load_active_messages(session).unwrap_or_default();
        let before = crate::live_calls::continued_by(config, agent, session).map(|session| load(&session)).unwrap_or_default();
        let theirs = |r: &&StoredMessage| r.role == "user" && !r.is_summary;
        let mut said = Self::default();
        let mut written = 0.0;
        for row in before.iter().chain(rows).filter(theirs) {
            if said.hear(row.content.as_deref().unwrap_or_default()) {
                written = row.timestamp;
            }
        }
        let calls = crate::live_calls::sessions_of(config, agent, &[session.to_string()]);
        let mut spoken: Vec<_> = calls.iter().flat_map(|call| load(call)).filter(|r| theirs(&r) && r.timestamp > written).collect();
        spoken.sort_by(|a, b| a.timestamp.total_cmp(&b.timestamp));
        spoken.iter().for_each(|row| {
            said.hear(row.content.as_deref().unwrap_or_default());
        });
        said
    }

    /// One more row of theirs: a message, words added during a turn, what they said last in a call (its closing note).
    /// False: a note of the bridge's, which says nothing, nor do a routine's own words, written once in any language (Alex
    /// 31/12: one in English reported and asked him its question in English).
    pub fn hear(&mut self, raw: &str) -> bool {
        if crate::loop_brake::background_prompt(raw) {
            return false;
        }
        let words = if raw.contains("<!--bip:after-call") {
            raw.lines().rev().find_map(|l| l.strip_prefix("- The person: ")).unwrap_or_default().to_string()
        } else {
            let own = person_text(raw).map(|own| message_parts(&own, "s", 0).0).unwrap_or_default();
            crate::family_thread::unframe(&own).map_or(own.clone(), |(_, rest)| rest)
        };
        // (nor do another agent's words)
        if words.trim().is_empty() || crate::threads::timeline::peer_of(&words).is_some() {
            return false;
        }
        self.lang = language_after(self.lang, &words);
        self.mixed |= self.lang.is_some() && self.told.is_some_and(|told| Some(told) != self.lang);
        self.told = self.lang.or(self.told);
        self.words.push(words);
        true
    }

    /// No word of theirs here (a routine, a card's « Oui »): the language of their last message to this agent.
    pub fn or_last_written(&mut self, db: &StateDb) {
        if self.words.is_empty() {
            self.lang = self.lang.or_else(|| last_written(db));
        }
    }

    /// The clock's line with the language; the agent's own (`first`) while no words of theirs tell it (a starter tapped, a
    /// new agent's launch): left to guess, GLM greeted and noted in French on an English phone (Alex 30/12).
    pub fn stamp(&self, line: &str, first: &str) -> String {
        let lang = language_name(self.lang.unwrap_or(first));
        let said = match self.lang {
            Some(_) => format!("your person writes in {lang}: write to them in it unless asked otherwise.{}", familiar_rule(lang)),
            None if first == "fr" && !self.words.is_empty() => return line.to_string(), // what they write left to guess
            None => format!("write in {lang} unless your person writes in another language."),
        };
        line.replace("-->", &format!(", {said}-->"))
    }

    /// The request's last line in a conversation that changed language, once after each of their messages (« write in it »
    /// alone: French 2 times of 5; at every step: « Continuing in English… » each time).
    pub fn tail(&self) -> Option<String> {
        let lang = language_name(self.lang.filter(|_| self.mixed)?);
        Some(format!("Your person writes in {lang} now and may read nothing else: what they see from you is in {lang}, whatever \
language came before, except one they asked you to use, now or in an earlier message. Don't speak of the language."))
    }

    /// Only once they changed language: before, words in another are what they asked for (« réponds-moi toujours en
    /// anglais », put back in French 13 times of 15, 27/12).
    pub fn wrong(&self, text: &str) -> bool {
        self.lang.is_some_and(|lang| self.mixed && foreign(text, lang))
    }

    /// `text` as it is shown: in their language, unless their last messages ask for these words in another.
    pub async fn put(&self, http: &reqwest::Client, endpoint: &ModelEndpoint, used: &(dyn Fn(&CallUsage) + Sync), text: &mut String) {
        let Some(lang) = self.lang.filter(|_| self.wrong(text)).map(language_name) else { return };
        let rule = format!("An assistant's person writes in {lang}. Give the text it is about to show them in {lang}: same meaning, \
tone and layout; names, figures, links, and lines starting with MEDIA: or <!-- as they are. If their messages ask for words in another \
language (a translation, a text to write in it, to be answered in it), reply only KEEP. Reply with the text only.");
        let ask = format!("Their last messages:\n{}\n\nAbout to be shown:\n{text}", self.words[self.words.len().saturating_sub(4)..].join("\n"));
        let answer = tokio::time::timeout(std::time::Duration::from_secs(20), short_answer(http, endpoint, true, &rule, &ask)).await;
        let Ok(Ok(got)) = answer else {
            tracing::warn!(lang, "words in another language than the person's: shown as they are");
            return;
        };
        used(&got.usage);
        let kept = matches!(got.content.trim(), "" | "KEEP");
        tracing::info!(lang, kept, "words in another language than the person's: given again");
        if !kept {
            *text = got.content.trim().to_string();
        }
    }

    /// The same for what a call shows (`SHOWN`), alone or in a batch.
    pub async fn put_call(&self, http: &reqwest::Client, endpoint: &ModelEndpoint, used: &(dyn Fn(&CallUsage) + Sync), call: &mut ToolCall) {
        let Ok(mut args) = serde_json::from_str::<Value>(&call.arguments) else { return };
        let mut shown = Vec::new();
        find_shown(&mut args, &mut shown);
        shown.retain(|v| self.wrong(v.as_str().unwrap_or_default()));
        if shown.is_empty() {
            return;
        }
        for value in shown {
            let mut text = value.as_str().unwrap_or_default().to_string();
            self.put(http, endpoint, used, &mut text).await;
            *value = text.into();
        }
        call.arguments = args.to_string();
    }
}

/// The language the person last wrote to this agent in, whatever the conversation.
pub(super) fn last_written(db: &StateDb) -> Option<&'static str> {
    db.last_user_rows(60).unwrap_or_default().iter().find_map(|raw| {
        let mut said = Said::default();
        said.hear(raw);
        said.lang
    })
}

fn find_shown<'a>(args: &'a mut Value, out: &mut Vec<&'a mut Value>) {
    match args {
        Value::Object(map) => map.iter_mut().for_each(|(key, value)| match value {
            Value::String(_) if SHOWN.contains(&key.as_str()) => out.push(value),
            Value::Object(_) | Value::Array(_) if matches!(key.as_str(), "calls" | "arguments") => find_shown(value, out),
            _ => {}
        }),
        Value::Array(items) => items.iter_mut().for_each(|item| find_shown(item, out)),
        _ => {}
    }
}

/// A reply's first sentence (or 40 characters) waits to tell its language: the rest streams, or waits for `Said::put`.
pub(super) struct Held {
    lang: Option<&'static str>,
    kept: String,
}

impl Held {
    pub fn new(said: &Said) -> Self {
        Self { lang: said.lang.filter(|_| said.mixed), kept: String::new() }
    }

    /// More words: those to show now.
    pub fn more(&mut self, words: String) -> String {
        let Some(lang) = self.lang else { return words };
        self.kept.push_str(&words);
        let ended = self.kept.trim_end().ends_with(['.', '!', '?', '…', ':']);
        if !ended && self.kept.chars().count() < 40 || foreign(&self.kept, lang) {
            return String::new();
        }
        self.lang = None;
        std::mem::take(&mut self.kept)
    }

    /// The words never shown, the answer over.
    pub fn rest(&mut self) -> String {
        std::mem::take(&mut self.kept)
    }
}
