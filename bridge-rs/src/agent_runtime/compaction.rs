//! Local history compaction. Only visible conversation text may become a user-role summary.
use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::state_db::{strip_bip_now_prefix, StateDb, StoredMessage};

pub(super) fn compact_history_if_needed(
    db: &StateDb,
    session_id: &str,
    history: Vec<StoredMessage>,
    max_chars: usize,
    protect_last_n: usize,
) -> Vec<StoredMessage> {
    // Count actual turns. A single assistant response can have dozens of tool rows,
    // and a clarification in the middle of that turn must stay with its request.
    let Some((split, first)) = history.iter().enumerate().rev().filter(|(_, row)| {
        row.role == "user" && !row.is_summary
            && !row.content.as_deref().unwrap_or_default().starts_with(crate::threads::timeline::STEER_OPEN)
    }).nth(protect_last_n.saturating_sub(1)) else {
        return history;
    };
    if split <= 1 {
        return history;
    }
    let size: usize = history.iter().map(|m| {
        m.api_content.as_ref().or(m.content.as_ref()).map_or(0, String::len)
            + m.tool_calls.as_ref().map_or(0, |calls| calls.to_string().len())
    }).sum();
    if size <= max_chars {
        return history;
    }
    let summary = summarize(&history[..split]);
    match db.compact_old_messages(session_id, first.id, &summary).and_then(|_| db.load_active_messages(session_id)) {
        Ok(compacted) => compacted,
        Err(error) => {
            tracing::warn!(%error, "could not load compacted history");
            history
        }
    }
}

const SUMMARY_BYTES: usize = 12_000;
static FACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"(?i)\b(rdv|rendez-vous|appointment|meeting|deadline|échéance|décid\w*|décision|decid\w*|decision|convenu|agreed|choisi\w*|chose|préf\w*|prefer\w*|allerg\w*|objectif|target|goal|reste à|à faire|à confirmer|todo|pending|still need|my name|appelle|annul\w*|cancel\w*|reporté|rescheduled)\b"
).unwrap());

fn summarize(rows: &[StoredMessage]) -> String {
    // Rank short excerpts across the entire prefix, then emit them in conversation
    // order. On repeats keep the latest occurrence (including corrections).
    let mut excerpts = Vec::new();
    let mut seen = HashSet::new();
    for row in rows.iter().rev().filter(|r| matches!(r.role.as_str(), "user" | "assistant")) {
        let visible = strip_bip_now_prefix(row.content.as_deref().unwrap_or_default());
        let previous = row.is_summary && visible.starts_with("[Résumé automatique des ");
        for line in visible.lines().rev() {
            // Reuse earlier excerpts without nesting headers or relabelling assistant text.
            let (role, text) = if previous {
                if let Some(text) = line.strip_prefix("- assistant: ") {
                    ("assistant", text)
                } else if let Some(text) = line.strip_prefix("- user: ") {
                    ("user", text)
                } else {
                    continue;
                }
            } else {
                (row.role.as_str(), line)
            };
            let mut pieces = Vec::new();
            let mut rest = text.trim();
            while !rest.is_empty() {
                let end = rest.floor_char_boundary(600);
                let piece = &rest[..end];
                let cut = if end == rest.len() { end } else {
                    piece.rfind(". ").map(|i| i + 1).or_else(|| piece.rfind(char::is_whitespace)).unwrap_or(end)
                };
                pieces.push(rest[..cut].trim());
                rest = rest[cut..].trim_start();
            }
            for piece in pieces.into_iter().rev() {
                let line = format!("- {role}: {piece}");
                if !seen.insert(line.clone()) {
                    continue;
                }
                let score = 8 * u8::from(FACT.is_match(piece))
                    + 4 * u8::from(piece.contains(char::is_numeric))
                    + 2 * u8::from(piece.split_whitespace().skip(1).any(|w| w.starts_with(char::is_uppercase)))
                    + u8::from(role == "user");
                excerpts.push((score, excerpts.len(), line));
            }
        }
    }
    excerpts.sort_by_key(|(score, _, _)| std::cmp::Reverse(*score));
    let mut summary = format!("[Résumé automatique des {} messages précédents de cette conversation]", rows.len());
    let mut remaining = SUMMARY_BYTES - summary.len();
    excerpts.retain(|(_, _, line)| {
        if line.len() >= remaining {
            return false;
        }
        remaining -= line.len() + 1;
        true
    });
    excerpts.sort_by_key(|(_, index, _)| std::cmp::Reverse(*index));
    for (_, _, line) in excerpts {
        summary.push('\n');
        summary.push_str(&line);
    }
    summary
}

// Keep one full copy on the wire, and every original in the DB and tool events.
// Only direct local outputs qualify. Never shorten an error, a changed byte,
// an untrusted wrapper, a previous turn or a structured batch.
pub(super) fn reuse_result(turn: &[Value], name: &str, output: String, error: bool) -> String {
    if !error && matches!(name, "terminal" | "read_file") && output.len() >= 4096 {
        if let Some(index) = turn.iter().filter(|m| m["role"] == "tool" && m["name"] == name)
            .position(|m| m["content"].as_str() == Some(&output))
        {
            return format!("[Identical to {name} result #{} in this turn, reproduced above.]", index + 1);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_long_exact_duplicates_of_local_results_are_referenced() {
        let output = "déjà lu\n".repeat(900);
        let turn = [json!({"role":"tool","name":"read_file","content":output})];
        assert!(reuse_result(&turn, "read_file", output.clone(), false).contains("result #1"));
        assert_eq!(reuse_result(&turn, "terminal", output.clone(), false), output);
        assert_eq!(reuse_result(&turn, "read_file", output.clone(), true), output);
        let changed = output.clone() + "!";
        assert_eq!(reuse_result(&turn, "read_file", changed.clone(), false), changed);
        let remote = [json!({"role":"tool","name":"web_extract","content":output})];
        assert_eq!(reuse_result(&remote, "web_extract", output.clone(), false), output);
    }

    #[test]
    fn facts_survive_two_compactions_and_tool_heavy_turns_stay_whole() {
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        let sid = db.create_session("Test", "bip", None).unwrap();
        let append = |role: &str, text: &str| {
            db.append_message(&sid, role, Some(text), None, None, None, None, None, None, None).unwrap()
        };
        let details = "Rendez-vous avec Zoé le 3 mai à 09:45. Objectif 8 250 pas. Je préfère le vélo.";
        append("user", &format!("{} {details}", "Un peu de contexte. ".repeat(120)));
        append("assistant", "Décision prise ensemble. Reste à réserver la salle.");
        for round in 0..2 {
            for i in 0..40 {
                append("user", &format!("Note {i} {}", "Un autre sujet. ".repeat(150)));
                append("assistant", &format!("Réponse {i} {}", "Contexte banal. ".repeat(150)));
            }
            let keep = append("user", "First protected question");
            append("assistant", "First answer");
            append("user", "Second protected question");
            for i in 0..8 {
                let id = format!("read_{i}");
                let calls = json!([{"id":id,"type":"function","function":{"name":"read_file","arguments":"{}"}}]);
                db.append_message(&sid, "assistant", None, None, None, Some(&calls), None, None, None, None).unwrap();
                db.append_message(&sid, "tool", Some("raw-output"), None, Some(&id), None, None, None, None, None).unwrap();
            }
            append("user", "[OUT-OF-BAND USER MESSAGE]\nFollow up\n[/OUT-OF-BAND USER MESSAGE]");
            append("assistant", "Second answer");
            let rows = db.load_active_messages(&sid).unwrap();
            let start = rows.iter().position(|m| m.id == keep).unwrap();
            let expected = json!(&rows[start..]);
            let result = compact_history_if_needed(&db, &sid, rows, 135_000, 2);
            assert_eq!(json!(&result[1..]), expected);
            let summary = result[0].content.as_ref().unwrap();
            assert!(result[0].is_summary && summary.len() <= SUMMARY_BYTES);
            assert!(summary.contains(details), "round {round}");
            assert!(summary.contains("- assistant: Décision prise ensemble. Reste à réserver la salle."));
            assert!(!summary.contains("raw-output"));
            assert_eq!(summary.matches("Résumé automatique").count(), 1);
        }
    }
}
