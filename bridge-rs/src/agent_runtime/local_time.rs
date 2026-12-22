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

/// A past instant (Unix seconds) as the agent reads the time: « mardi 22 décembre 2026, 15:10, Europe/Paris (UTC+01:00) ».
pub(super) fn when(config: &crate::config::Config, profile: &LoadedProfile, at: f64) -> String {
    let at = chrono::DateTime::from_timestamp(at as i64, 0).unwrap_or_default();
    let line = now::line_at(at, profile.current_zone(&dates::load(config)), &profile.language);
    line.trim_start_matches(now::OPEN).trim_end_matches("-->").to_owned()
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
