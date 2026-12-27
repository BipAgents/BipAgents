//! What the agent says is in the language its person wrote last, whatever the conversation was in before: a first question
//! in French, then a call and messages in English, and it went on « Je relance la réservation… » (Alex 27/12). The model
//! follows what it reads most of, so the turn says the language at its end, and a sentence that still isn't in it is
//! given back to the model once before it is shown.

use serde_json::Value;

use super::llm::{short_answer, CallUsage, ToolCall};
use super::{profile::ModelEndpoint, state_db::StoredMessage};
use crate::handback::{foreign, language_after};
use crate::souls::{familiar_rule, language_name};
use crate::threads::timeline::{message_parts, person_text};

/// The arguments of a call that its person reads.
const SHOWN: [&str; 3] = ["say", "question", "reason"];

/// The person's side of a conversation: the language of their last message, its words, whether another came before.
#[derive(Default)]
pub(super) struct Said {
    pub lang: Option<&'static str>,
    words: String,
    mixed: bool,
}

impl Said {
    pub fn of(rows: &[StoredMessage]) -> Self {
        let mut said = Self::default();
        for row in rows.iter().filter(|r| r.role == "user" && !r.is_summary) {
            said.hear(row.content.as_deref().unwrap_or_default());
        }
        said
    }

    /// One more row of theirs: a message, words added during a turn, what they said last in a call (its closing note).
    /// A note of the bridge's says nothing.
    pub fn hear(&mut self, raw: &str) {
        let words = if raw.contains("<!--bip:after-call") {
            raw.lines().rev().find_map(|l| l.strip_prefix("- The person: ")).unwrap_or_default().to_string()
        } else {
            let own = person_text(raw).map(|own| message_parts(&own, "s", 0).0).unwrap_or_default();
            crate::family_thread::unframe(&own).map_or(own.clone(), |(_, rest)| rest)
        };
        if words.trim().is_empty() {
            return;
        }
        let lang = language_after(self.lang, &words);
        self.mixed |= self.lang.is_some() && lang != self.lang;
        (self.lang, self.words) = (lang, words);
    }

    /// The clock's line with the language.
    pub fn stamp(&self, line: &str) -> String {
        match self.lang {
            Some(lang) => {
                let (lang, familiar) = (language_name(lang), familiar_rule(language_name(lang)));
                line.replace("-->", &format!(", your person writes in {lang}: write to them in it unless asked otherwise.{familiar}-->"))
            }
            None => line.to_string(),
        }
    }

    /// The request's last line in a conversation that changed language, once after each of their messages (« write in it »
    /// alone: French 2 times of 5; at every step: « Continuing in English… » each time).
    pub fn tail(&self) -> Option<String> {
        let lang = language_name(self.lang.filter(|_| self.mixed)?);
        Some(format!("Your person writes in {lang} now and may read nothing else: what they see from you is in {lang}, whatever \
language came before, unless they ask for another. Don't speak of the language."))
    }

    pub fn wrong(&self, text: &str) -> bool {
        self.lang.is_some_and(|lang| foreign(text, lang))
    }

    /// `text` as it is shown: in their language, unless their message asks for these words in another.
    pub async fn put(&self, http: &reqwest::Client, endpoint: &ModelEndpoint, used: &(dyn Fn(&CallUsage) + Sync), text: &mut String) {
        let Some(lang) = self.lang.filter(|_| self.wrong(text)).map(language_name) else { return };
        let rule = format!("An assistant's person writes in {lang}. Give the text it is about to show them in {lang}: same meaning, \
tone and layout; names, figures, links, and lines starting with MEDIA: or <!-- as they are. If their message asks for words in another \
language (a translation, a text to write in it), reply only KEEP. Reply with the text only.");
        let ask = format!("Their message:\n{}\n\nAbout to be shown:\n{text}", self.words);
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
        Self { lang: said.lang, kept: String::new() }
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
