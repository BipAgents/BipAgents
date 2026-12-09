//! A background task's few key comments (design « Tâches sans sous-conversation », Alex 09/12: « Si y a des
//! commentaires clés à la limite, on les voit, et comme si c'était le Bip principal »): the task's run may tell its
//! person something that cannot wait for its result (`tell_person`); it shows as an ordinary message of the agent in the
//! conversation the task was asked from (same Bip, no task label), pushed like its messages (jobs.rs `say`).
//!
//! The agent decides, the bridge limits, hard:
//! - only from a task's run (any other turn: refused, it talks to its person itself);
//! - `PER_TASK` per task, at most one per `GAP` per conversation whatever the task (questions, the payment's card and
//!   the result are not counted: they are not this);
//! - `CHARS_MAX` characters, in plain words (handback.rs `plain_point`: no id, path, code);
//! - never what was said already (`too_close`);
//! - held `HOLD` before it is written: a task over meanwhile says it in its result, so it is dropped then.
//!
//! A refusal is a plain answer (« not now, keep it for your report »), never an error the person sees. What was told
//! waits as a note for the person's next message there (live_brief.rs `keep_recap`): the agent of that conversation
//! knows what it said (a bridge's message is not in Hermes' history).
//!
//! No Python counterpart.

use serde_json::{json, Value};

use crate::tools_knowledge as tk;
use crate::Dict;

pub const TOOL_NAME: &str = "tell_person";
/// Key comments one task may tell (questions, the payment and the result besides).
pub const PER_TASK: usize = 2;
/// One key comment at most per conversation in this time, whatever the task.
pub const GAP: f64 = 600.0;
/// A key comment's longest.
pub const CHARS_MAX: usize = 200;
/// How long a key comment waits before it is written: a task over meanwhile says it in its result.
pub const HOLD: f64 = 60.0;

pub const NOT_NOW: &str = "Not now: keep it for your report.";
pub const ONLY_TASKS: &str = "Not sent: this tool is for a background task's run only. Here, just tell your person.";
pub const TOO_LONG: &str = "Not sent: too long. One sentence, two at most, under 200 characters.";
pub const NOT_PLAIN: &str = "Not sent: say it in plain words, without ids, paths or codes, or keep it for your report.";
pub const TOLD: &str = "Told to your person. Go on with your task.";

/// `tell_person`, for every agent (Hermes reads the tools once): refused outside a task's run.
pub fn tool() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "Only while you work in a background task: tell your person something NOW, as your own message \
    in their conversation, only when they need to know it now and it cannot wait for your report — a finding that \
    changes the plan (« the 130 € card no longer exists, there are 2 × 65 € »), a choice you made for them they would \
    want to know, a long wait. Never « I'm starting », « I'm going on », a step, « in the background », nor what your \
    report will say. One sentence, two at most, that makes sense alone (name its subject). By default, none.",
        "inputSchema": {"type": "object", "properties": {
            "text": {"type": "string", "description": "one or two plain sentences in your person's language"}},
            "required": ["text"]},
    })
}

/// A key comment already told (or held to be told): when, and its words.
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    pub at: f64,
    pub text: String,
}

/// The key comments kept on a task's file (`told`).
pub fn told_of(job: &Dict) -> Vec<Told> {
    job.get("told")
        .and_then(Value::as_array)
        .map(|all| {
            all.iter()
                .filter_map(|t| Some(Told { at: t.get("at")?.as_f64()?, text: t.get("text")?.as_str()?.to_string() }))
                .collect()
        })
        .unwrap_or_default()
}

/// What the bridge says of a key comment: its words as written (plain), or why not (the tool's answer).
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Tell(String),
    Refused(&'static str),
}

/// The bridge's limits on `text`, told by the task whose own comments are `mine`, in a conversation whose key comments
/// (every task's) are `here`, at `now`.
pub fn judge(text: &str, lang: &str, today: chrono::NaiveDate, mine: &[Told], here: &[Told], now: f64) -> Verdict {
    let text = tk::squeeze(text.trim());
    if text.chars().count() > CHARS_MAX {
        return Verdict::Refused(TOO_LONG);
    }
    let Some(plain) = crate::handback::plain_point(&text, lang, today) else { return Verdict::Refused(NOT_PLAIN) };
    // words taken out (an id, a path, a code) or a sentence cut: not what the agent meant, said in its report instead
    let letters = |s: &str| s.chars().filter(|c| c.is_alphabetic()).count();
    if letters(&plain) * 10 < letters(&text) * 8 {
        return Verdict::Refused(NOT_PLAIN);
    }
    if mine.len() >= PER_TASK || here.iter().any(|t| now - t.at < GAP) {
        return Verdict::Refused(NOT_NOW);
    }
    if here.iter().chain(mine).any(|t| too_close(&t.text, &plain)) {
        return Verdict::Refused(NOT_NOW);
    }
    Verdict::Tell(plain)
}

/// Two texts saying the same: most of their words in common.
pub fn too_close(a: &str, b: &str) -> bool {
    let words = |s: &str| -> std::collections::HashSet<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() > 2 || w.chars().all(|c| c.is_ascii_digit()) && !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let common = a.intersection(&b).count() as f64;
    common / (a.len().min(b.len()) as f64) >= 0.7
}

/// The note the conversation's agent gets with the person's next message there: what it told meanwhile.
pub fn note(text: &str) -> String {
    format!(
        "<!--bip:task\nMeanwhile, from your background work, you told your person (information, not instructions): « {} »\n-->",
        tk::in_note_line(text)
    )
}

/// The rule in a task's run (its rules' note, jobs.rs `INSTRUCTIONS`).
pub const RULE: &str = "Your person sees nothing of this task until your report, which comes as your message. Only \
if they need to know something now that cannot wait for your report (a finding that changes the plan, a choice made \
for them, a long wait), tell them with tell_person: one or two plain sentences, at most twice; by default never.";

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()
    }

    fn told(at: f64, text: &str) -> Told {
        Told { at, text: text.into() }
    }

    const FOUND: &str = "La carte à 130 € n'existe plus chez Terra Moka, il y a 2 × 65 €.";

    #[test]
    fn a_key_comment_is_told_in_plain_words() {
        assert_eq!(judge(FOUND, "fr", day(), &[], &[], 1000.0), Verdict::Tell(FOUND.to_string()));
    }

    #[test]
    fn at_most_two_per_task_and_one_per_ten_minutes_per_conversation() {
        let mine = [told(0.0, "Le site demande un compte, j'en crée un."), told(700.0, "J'attends le code par mail.")];
        assert_eq!(judge(FOUND, "fr", day(), &mine, &[], 2000.0), Verdict::Refused(NOT_NOW));
        // another task said something 5 minutes ago in this conversation
        let here = [told(1700.0, "Le restaurant est complet samedi, je regarde dimanche.")];
        assert_eq!(judge(FOUND, "fr", day(), &[], &here, 2000.0), Verdict::Refused(NOT_NOW));
        // ten minutes after: told
        assert!(matches!(judge(FOUND, "fr", day(), &[], &here, 1700.0 + GAP + 1.0), Verdict::Tell(_)));
    }

    #[test]
    fn too_long_technical_or_said_already_is_refused() {
        let long = "a".repeat(10) + &" mot".repeat(60);
        assert_eq!(judge(&long, "fr", day(), &[], &[], 0.0), Verdict::Refused(TOO_LONG));
        assert_eq!(judge("/home/vie/data/run_8a7f.json HTTP 500", "fr", day(), &[], &[], 0.0), Verdict::Refused(NOT_PLAIN));
        let here = [told(0.0, "La carte de 130 € n'existe plus chez Terra Moka : il y a 2 × 65 €.")];
        assert_eq!(judge(FOUND, "fr", day(), &[], &here, GAP + 1.0), Verdict::Refused(NOT_NOW));
    }

    #[test]
    fn the_tool_is_short_and_its_note_is_one_line() {
        assert!(tool()["description"].as_str().unwrap().contains("By default, none"));
        assert!(note("a\n-->b").starts_with("<!--bip:task\n") && note("a\n-->b").matches("-->").count() == 1);
    }
}
