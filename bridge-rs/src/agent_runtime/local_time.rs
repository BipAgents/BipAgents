//! The incoming bridge line may have waited in the queue. Stamp the new turn once,
//! before persistence. Subsequent clock changes belong only to the request tail.
use chrono::Utc;
use serde_json::{json, Value};

use super::{LoadedProfile, RustAgentRuntime};
use crate::dates::{self, now};

impl RustAgentRuntime {
    pub(super) fn clock_update(&self, profile: &LoadedProfile, anchor: &str) -> Option<String> {
        let line = self.time_line(profile);
        (line != anchor).then_some(line)
    }

    pub(super) fn time_line(&self, profile: &LoadedProfile) -> String {
        let person = dates::load(&self.config.get());
        let zone = profile.current_zone(&person);
        let lang = &profile.language;
        #[cfg(not(test))]
        let at = Utc::now();
        #[cfg(test)]
        let at = self.test_time.lock().unwrap().unwrap_or_else(Utc::now);
        now::with_country(&now::line_at(at, zone, lang), &person, zone, lang)
    }
}

/// The line with the language the person's `words` are in, when they tell it. GLM read « the person's language » from the
/// place's zone and the towns asked about: « Je cherche les vols… » to an English person, 5 first calls of 8, none of 8
/// with it (26/12).
pub(super) fn written_in(line: &str, words: &str) -> String {
    use crate::threads::timeline::{message_parts, own_text};
    let said = own_text(words).map(|own| message_parts(&own, "s", 0).0).unwrap_or_default();
    let said = crate::family_thread::unframe(&said).map_or(said.clone(), |(_, rest)| rest);
    match crate::handback::own_language(&said) {
        Some(lang) => {
            let lang = crate::souls::language_name(lang);
            line.replace("-->", &format!(", written in {lang}: answer in it unless asked otherwise-->"))
        }
        None => line.to_string(),
    }
}

/// Only the reserved, standalone first line is bridge metadata. Keep everything
/// after it byte for byte, including other notes, quoted dates and literal tags.
fn stamp_text(text: &mut String, line: &str) {
    let first = text.split('\n').next().unwrap_or_default();
    if first.starts_with(now::OPEN) && first.split_once("-->").is_some_and(|(_, rest)| rest.is_empty()) {
        if first != line {
            text.replace_range(..first.len(), line);
        }
    } else {
        text.insert_str(0, &format!("{line}\n"));
    }
}

pub(super) fn stamp(input: &mut Value, line: &str) {
    match input {
        Value::String(text) => stamp_text(text, line),
        Value::Array(items) => {
            // Runs API wrapper or a plain list of content parts, as in format_user_input.
            let parts = if items.first().is_some_and(|item| item["content"].is_array()) {
                items[0]["content"].as_array_mut().unwrap()
            } else {
                items
            };
            if let Some(Value::String(text)) = parts.first_mut().and_then(|part| part.get_mut("text")) {
                stamp_text(text, line);
            } else {
                parts.insert(0, json!({"type": "text", "text": line}));
            }
        }
        other => *other = Value::String(format!("{line}\n{other}")),
    }
}
