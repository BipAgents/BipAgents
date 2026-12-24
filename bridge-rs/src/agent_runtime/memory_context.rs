//! Projection for model requests only. Never edit the original conversation or a personal Hermes profile.
use serde_json::Value;
use std::collections::HashSet;

use super::prompt::{DailyPromptSnapshot, INSTRUCTIONS_NOTE_PREFIX, MEMORY_NOTE_END, MEMORY_NOTE_PREFIX};

/// References to retired memory are derived only for this model request. Never
/// store a second list of the removed entries in the profile or the conversation.
#[derive(Default)]
pub(super) struct Removed([HashSet<String>; 2]);

impl Removed {
    fn observe(&mut self, live: &DailyPromptSnapshot, user: bool, value: &str, span: bool) {
        let s = value.trim();
        if !s.is_empty()
            && !s.starts_with("[BLOCKED:")
            && !live.entries(user).iter().any(|e| e == s || (span && e.contains(s)))
        {
            self.0[user as usize].insert(s.to_owned());
        }
    }

    fn observe_note(&mut self, live: &DailyPromptSnapshot, note: &str) {
        let mut current = None;
        let mut entry = String::new();
        for line in note.lines() {
            if let Some((user, text)) = line
                .strip_prefix("- MEMORY: ")
                .map(|s| (false, s))
                .or_else(|| line.strip_prefix("- USER PROFILE: ").map(|s| (true, s)))
            {
                if let Some(prev) = current {
                    self.observe(live, prev, &entry, false);
                }
                current = Some(user);
                entry = text.to_string();
            } else if line == MEMORY_NOTE_END || line.starts_with("No longer in your memory (") {
                if let Some(prev) = current.take() {
                    self.observe(live, prev, &entry, false);
                }
            } else if current.is_some() {
                entry.push('\n');
                entry.push_str(line);
            }
        }
    }
}

/// The only evidence of provenance is the extra material appended to the API copy.
/// A marker in the displayed text, a legacy row without separate copies, an assistant
/// answer or a summary is not evidence that the bridge added a memory.
pub(super) fn project_user(content: &mut Value, original: &str, live: &DailyPromptSnapshot, removed: &mut Removed) {
    match content {
        Value::String(api) => {
            let Some(notes) = api.strip_prefix(original).and_then(|s| s.strip_prefix("\n\n")) else { return };
            if let Some(clean) = without_obsolete_note(notes, live, removed) {
                api.truncate(original.len());
                if !clean.is_empty() {
                    api.push_str("\n\n");
                    api.push_str(&clean);
                }
            }
        }
        Value::Array(parts) => {
            let Some((last, body)) = parts.split_last_mut() else { return };
            let Some(notes) = last.get("text").and_then(Value::as_str) else { return };
            if last["type"] != "text" || !notes.contains(MEMORY_NOTE_PREFIX) {
                return;
            }
            let display = body.iter().filter_map(|p| p.get("text")?.as_str()).collect::<Vec<_>>().join("\n");
            if display != original {
                return;
            }
            if let Some(clean) = without_obsolete_note(notes, live, removed) {
                if clean.is_empty() {
                    parts.pop();
                } else {
                    last["text"] = Value::String(clean);
                }
            }
        }
        _ => {}
    }
}

fn without_obsolete_note(notes: &str, live: &DailyPromptSnapshot, removed: &mut Removed) -> Option<String> {
    // Rust appends memory before instructions. Hermes can append it after the other notes.
    let (before, note) = if notes.starts_with(MEMORY_NOTE_PREFIX) {
        ("", notes)
    } else {
        let (prefix, _) = notes.rsplit_once(MEMORY_NOTE_PREFIX)?;
        (prefix.strip_suffix("\n\n")?, &notes[prefix.len()..])
    };
    let (memory, after) = if note.ends_with(MEMORY_NOTE_END) {
        (note, "")
    } else {
        let (head, rest) = note.split_once(&format!("{MEMORY_NOTE_END}\n\n"))?;
        if !rest.starts_with(INSTRUCTIONS_NOTE_PREFIX) {
            return None;
        }
        (&note[..head.len() + MEMORY_NOTE_END.len()], rest)
    };
    if live.current_note(memory) {
        return None;
    }
    removed.observe_note(live, memory);
    Some([before, after].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"))
}

/// Work on complete call/result pairs. Only a successful operation or an entry
/// returned by the store proves that a value was a memory. A failed add alone
/// is not such evidence: its content and the explanation are needed to retry.
pub(super) fn project_tools(messages: &mut [Value], live: &DailyPromptSnapshot, revoked: &mut Removed) {
    for (index, set) in revoked.0.iter_mut().enumerate() {
        set.retain(|s| !live.entries(index == 1).contains(s));
    }
    visit_memory(messages, |args, result| {
        let user = args["target"] == "user";
        let mut observe = |s: &str, span: bool| revoked.observe(live, user, s, span);
        // Hermes returns entries in several structured fields, including on failure.
        if let Some(fields) = result.as_object() {
            for (name, value) in fields {
                if !entry_field(name) {
                    continue;
                }
                match value {
                    Value::String(s) => observe(s, false),
                    Value::Array(values) => {
                        for s in values.iter().filter_map(Value::as_str) {
                            // On ambiguous requests Hermes shows the first 80 characters and "...".
                            if name == "matches"
                                && s.chars().count() == 83
                                && s.ends_with("...")
                                && live.entries(user).iter().any(|e| e.starts_with(&s[..s.len() - 3]))
                            {
                                continue;
                            }
                            observe(s, false);
                        }
                    }
                    Value::Object(map) => map.values().filter_map(Value::as_str).for_each(|s| observe(s, false)),
                    _ => {}
                }
            }
        }
        // Native quota errors list the current entries, delimited like the memory file.
        let text = result.as_str().unwrap_or("");
        if let Some((_, body)) = quota_entries(text) {
            for s in body.split("\n§\n") {
                observe(s, false);
            }
        }
        if (result["success"] == true && result["staged"] != true)
            || (text.starts_with("Updated ") && text.contains(" op(s) applied,"))
        {
            let operations = args["operations"].as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(args));
            for op in operations {
                for key in ["old_text", "content", "new_text"] {
                    if let Some(s) = op[key].as_str() {
                        observe(s, key == "old_text" || op["action"] == "patch" || op["action"] == "remove");
                    }
                }
            }
        }
    });
    if revoked.0.iter().all(|v| v.is_empty()) {
        return;
    }
    visit_memory(messages, |args, result| {
        let user = args["target"] == "user";
        let removed = &revoked.0[user as usize];
        if removed.is_empty() {
            return;
        }
        let keep = |v: &Value| v.as_str().is_none_or(|s| !removed.contains(s.trim()));
        let failed = result["success"] == false;
        let mut prune = |op: &mut Value| {
            let Some(fields) = op.as_object_mut() else { return };
            // A settings edit leaves only the full entry in the old API note. Hermes
            // quotes the exact old_text selector (possibly just a span) on a miss.
            if let (Some(selector), Some(Value::String(error))) =
                (fields.get("old_text").and_then(Value::as_str), result.get_mut("error"))
            {
                let quote = format!("No entry matched '{selector}'.");
                if failed
                    && !selector.trim().is_empty()
                    && error.contains(&quote)
                    && (removed.contains(selector.trim())
                        || (removed.iter().any(|entry| entry.contains(selector))
                            && !live.entries(user).iter().any(|entry| entry.contains(selector))))
                {
                    *error = error.replacen(&quote, "No entry matched.", 1);
                    fields.remove("old_text");
                }
            }
            fields.retain(|key, val| !matches!(key.as_str(), "old_text" | "content" | "new_text") || keep(val));
        };
        if let Some(ops) = args.get_mut("operations").and_then(Value::as_array_mut) {
            ops.iter_mut().for_each(prune);
        } else {
            prune(args);
        }
        if let Some(fields) = result.as_object_mut() {
            fields.retain(|key, val| {
                if key == "error" || key == "message" {
                    // A short entry such as "a" or "1" must not suppress a
                    // capacity error, the retry instructions or an unrelated word.
                    return val.as_str().is_none_or(|text| {
                        !removed.iter().any(|secret| {
                            text == secret
                                || text == format!("No entry matched {secret}")
                                || text.contains(&format!("'{secret}'"))
                                || text.contains(&format!("\"{secret}\""))
                        })
                    });
                }
                if !entry_field(key) {
                    return true;
                }
                match val {
                    Value::Array(values) => {
                        let was_empty = values.is_empty();
                        values.retain(keep);
                        was_empty || !values.is_empty()
                    }
                    Value::Object(map) => {
                        let was_empty = map.is_empty();
                        map.retain(|_, v| keep(v));
                        was_empty || !map.is_empty()
                    }
                    _ => keep(val),
                }
            });
        } else if let Some((header, body)) = result.as_str().and_then(quota_entries) {
            let kept = body.split("\n§\n").filter(|s| !removed.contains(s.trim())).collect::<Vec<_>>();
            *result = Value::String(format!("{header}{}", kept.join("\n§\n")));
        }
    });
}

fn entry_field(name: &str) -> bool {
    matches!(
        name,
        "removed_entry"
            | "removed_entries"
            | "replaced_entry"
            | "replaced_entries"
            | "patched_entry_before"
            | "patched_entry_after"
            | "patched_entries"
            | "patched_entries_after"
            | "closest_entries"
            | "current_entries"
            | "matched_entry"
            | "matched_entries"
            | "matches"
    )
}

fn quota_entries(text: &str) -> Option<(&str, &str)> {
    // An opaque Hermes object with an untrusted tail is not a native quota error.
    if text.trim_start().starts_with('{') {
        return None;
    }
    let (_, details) = text.split_once("\nCurrent entries in ")?;
    let (_, entries) = details.split_once(":\n")?;
    Some((&text[..text.len() - entries.len()], entries))
}

/// Resolve IDs within the current assistant round. A later turn can reuse a
/// provider ID. Never parse unrelated tools as memory or re-encode unchanged JSON.
fn visit_memory(messages: &mut [Value], mut visit: impl FnMut(&mut Value, &mut Value)) {
    for index in 0..messages.len() {
        let (before, after) = messages.split_at_mut(index + 1);
        if before[index]["role"] != "assistant" {
            continue;
        }
        let Some(calls) = before[index].get_mut("tool_calls").and_then(Value::as_array_mut) else { continue };
        for i in 0..calls.len() {
            let Some(id) = calls[i]["id"].as_str() else { continue };
            let Some(f) = calls[i].get("function") else { continue };
            let wrapped = match f["name"].as_str() {
                Some("memory") => false,
                Some("tool_call") => true,
                _ => continue,
            };
            if id.is_empty() || calls.iter().filter(|c| c["id"] == id).nth(1).is_some() {
                continue;
            }
            let mut args = decoded(&f["arguments"]);
            if wrapped
                && args["name"] != "memory"
                && !args["calls"].as_array().is_some_and(|calls| calls.iter().any(|c| c["name"] == "memory"))
            {
                continue;
            }
            let mut matching = after.iter_mut().take_while(|r| r["role"] == "tool").filter(|r| r["tool_call_id"] == id);
            let Some(row) = matching.next() else { continue };
            if matching.next().is_some() || (!row["name"].is_null() && row["name"] != f["name"]) {
                continue;
            }
            let (mut output, suffix) = decoded_result(&row["content"]);
            let prior = (args.clone(), output.clone());
            if !wrapped {
                visit(&mut args, &mut output);
            } else if let Some(items) = args.get_mut("calls").and_then(Value::as_array_mut) {
                for (i, item) in items.iter_mut().enumerate() {
                    if item["name"] == "memory" && output[i]["name"] == "memory" && item.get("arguments").is_some() {
                        let (mut result, note) = decoded_result(&output[i]["result"]);
                        let original = result.clone();
                        visit(&mut item["arguments"], &mut result);
                        if original != result {
                            output[i]["result"] = encoded(&output[i]["result"], result, note);
                        }
                    }
                }
            } else if args["name"] == "memory" && args.get("arguments").is_some() {
                visit(&mut args["arguments"], &mut output);
            }
            if args != prior.0 {
                calls[i]["function"]["arguments"] = encoded(&f["arguments"], args, "");
            }
            if output != prior.1 {
                row["content"] = encoded(&row["content"], output, suffix);
            }
        }
    }
}

fn decoded(value: &Value) -> Value {
    value.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| value.clone())
}

// Hermes adds paragraphs *after* the object. byte_offset stops at the closing
// brace, even with embedded markers, escapes, nested objects and UTF-8.
fn decoded_result(value: &Value) -> (Value, &str) {
    const WS: [char; 4] = [' ', '\t', '\r', '\n'];
    let Some(text) = value.as_str().filter(|s| s.trim_start_matches(WS).starts_with('{')) else {
        return (decoded(value), "");
    };
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    if let Some(Ok(object @ Value::Object(_))) = stream.next() {
        let suffix = &text[stream.byte_offset()..];
        let tail = suffix.trim_start_matches(WS);
        if tail.is_empty()
            || (suffix[..suffix.len() - tail.len()].ends_with("\n\n") && hermes_guidance(tail.trim_end_matches(WS)))
        {
            return (object, suffix);
        }
    }
    (value.clone(), "")
}

// Match run_agent._append_guardrail_observation and agent.tool_guardrails
// (0.23.1 / 0.23.6). Only the counters vary. Never consume a partial match.
fn hermes_guidance(text: &str) -> bool {
    let (first, rest) = text.split_once("\n\n").map_or((text, None), |(head, rest)| (head, Some(rest)));
    let Some((kind, details)) = first.split_once("; count=") else {
        return stall_guidance(text, false);
    };
    let Some((count, message)) = details.split_once("; ") else { return false };
    let Ok(n) = count.parse::<u64>() else { return false };
    if n == 0 || count != n.to_string() {
        return false;
    }
    let expected = match kind {
        "[Tool loop warning: repeated_exact_failure_warning" => format!(
            "memory has failed {n} times with identical arguments. This looks like a loop; \
             inspect the error and change strategy instead of retrying it unchanged.]"
        ),
        "[Tool loop warning: same_tool_failure_warning" => format!(
            "memory has failed {n} times this turn. This looks like a loop. \
             Do not switch to text-only replies; keep using tools, but diagnose before retrying. \
             First inspect the latest error/output and verify your assumptions. \
             Try different arguments, a narrower query/path, an absolute path when relevant, \
             or a different tool that can make progress. If the blocker is external, report \
             the blocker after one diagnostic attempt instead of repeating the same failing path.]"
        ),
        "[Tool loop hard stop: same_tool_failure_halt" => format!(
            "Stopped memory: it failed {n} times this turn. \
             Stop retrying the same failing tool path and choose a different approach.]"
        ),
        _ => return stall_guidance(text, false),
    };
    message == expected
        && rest.is_none_or(|s| {
            !(kind.starts_with("[Tool loop hard stop:") && s.starts_with("[Tool loop hard stop:"))
                && stall_guidance(s, true)
        })
}

// 0.23.1 appends a streak/cycle halt *and* its matching notice. In 0.23.6
// a steer replaces the notice. Pre-call refusals live inside JSON instead.
fn stall_guidance(text: &str, after_failure: bool) -> bool {
    let Some(i) = text.find(|c: char| c.is_ascii_digit()) else { return false };
    let kind = &text[..i];
    let mut numbers = text[i..].split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty());
    let Some(n @ 3..) = numbers.next().and_then(|s| s.parse::<u64>().ok()) else { return false };
    let ordinal = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    let steer = "Repeating it will not change the outcome. Change your approach (different arguments or a \
                 different tool) or answer the user with what you already have.]";
    let notice = format!(
        "[hermes note: this is the {n}{ordinal} consecutive identical call to memory with identical arguments returning \
         the same result. Do not repeat it — change arguments, use a different tool, or proceed with what you have.]"
    );
    let expected = match kind {
        "[hermes note: this is the " if text == notice => return true,
        "[hermes note: this is the " if !after_failure => format!(
            "[hermes note: this is the {n}{ordinal} consecutive call to memory with identical arguments, and each one \
             succeeded. The action is already done — repeating it unchanged only duplicates its effect. \
             Move on to the next step or report back.]"
        ),
        "[Tool loop hard stop: identical_call_streak_halt; count=" => format!(
            "[Tool loop hard stop: identical_call_streak_halt; count={n}; Stopped memory: the same call with identical \
             arguments returned the same result {n} times in a row. Stop repeating it unchanged; use the result \
             already provided or change strategy.]\n\n{notice}"
        ),
        "[Tool loop steer: identical_call_streak_steer; count=" => format!(
            "[Tool loop steer: identical_call_streak_steer; count={n}; This is the {n}{ordinal} consecutive identical \
             call to memory: you have now made it {n} times in a row with identical arguments and it returned \
             the same result each time. {steer}"
        ),
        _ => {
            // The controller searches periods 2..4 in a window of 64 calls.
            let Some(period @ 2..=4) = numbers.next().and_then(|s| s.parse::<u64>().ok()) else { return false };
            if n > 64 / period {
                return false;
            }
            let cycle = format!(
                "[hermes note: the last {n} rounds repeated the same cycle of {period} tool calls (ending with memory) \
                 with identical arguments and identical results. Do not repeat the batch — change arguments, \
                 use a different tool, or proceed with what you have.]"
            );
            match kind {
                "[hermes note: the last " => cycle,
                "[Tool loop hard stop: identical_cycle_halt; count=" => format!(
                    "[Tool loop hard stop: identical_cycle_halt; count={n}; Stopped memory: the same repeating cycle of \
                     tool calls (period {period}) with identical arguments and identical results has run {n} times. \
                     Repeating the batch unchanged is not progress; use the results already provided or change strategy.]\n\n{cycle}"
                ),
                "[Tool loop steer: identical_cycle_steer; count=" => format!(
                    "[Tool loop steer: identical_cycle_steer; count={n}; You have now repeated the same cycle of {period} \
                     tool calls (ending with memory) {n} times with identical arguments and identical results. {steer}"
                ),
                _ => return false,
            }
        }
    };
    text == expected
}

fn encoded(dest: &Value, source: Value, suffix: &str) -> Value {
    if dest.is_string() && !source.is_string() {
        Value::String(source.to_string() + suffix)
    } else {
        source
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_runtime::{format_user_input, prompt::INSTRUCTIONS_NOTE_END};
    use serde_json::json;

    #[test]
    fn memory_forget_preserves_multimodal_user_text_instructions_and_false_markers() {
        let live: DailyPromptSnapshot = serde_json::from_value(json!({
            "day": "2026-01-02", "memory": ["note\nsuite"], "user": ["présent"]
        }))
        .unwrap();
        let instructions = format!("{INSTRUCTIONS_NOTE_PREFIX}\nParle français.\n{INSTRUCTIONS_NOTE_END}");
        let stale = format!("{MEMORY_NOTE_PREFIX}\nNow in your memory too:\n- MEMORY: retiré\n{MEMORY_NOTE_END}");
        let valid = format!("{MEMORY_NOTE_PREFIX}\nNow in your memory too:\n- MEMORY: note\nsuite\n- USER PROFILE: présent\n{MEMORY_NOTE_END}");
        let prior = format!("{MEMORY_NOTE_PREFIX}\nNo longer in your memory (disregard these entries of the system prompt):\n- MEMORY: retiré\n{MEMORY_NOTE_END}");
        let typed = format!("Le contenu tapé\n\n{stale}");
        for input in [
            json!(typed),
            json!([{"type":"text","text":typed},{"type":"image_url","image_url":{"url":"data:image/png;base64,QQ=="}}]),
            json!([{"type":"image_url","image_url":{"url":"data:image/png;base64,QQ=="}}]),
        ] {
            for notes in [vec![stale.clone(), instructions.clone()], vec![instructions.clone(), prior.clone()]] {
                let (original, mut projection) = format_user_input(&input, &notes);
                project_user(&mut projection, &original, &live, &mut Removed::default());
                assert_eq!(projection, format_user_input(&input, std::slice::from_ref(&instructions)).1);
            }
            let (original, mut projection) = format_user_input(&input, std::slice::from_ref(&stale));
            project_user(&mut projection, &original, &live, &mut Removed::default());
            assert_eq!(projection, input);
            for notes in [vec![], vec![valid.clone()]] {
                let (original, mut projection) = format_user_input(&input, &notes);
                let before = projection.clone();
                project_user(&mut projection, &original, &live, &mut Removed::default());
                assert_eq!(projection, before);
            }
        }
    }

    #[test]
    fn memory_forget_removes_only_the_memory_arguments_in_a_mixed_batch() {
        let op = json!({"target":"user","operations":[
            {"action":"add","content":"entrée"},
            {"action":"patch","old_text":"entrée","content":"entrée suivante"}
        ]});
        let wrapped = json!({"name":"memory","arguments": op});
        let ordinary = json!({"name":"read_file","arguments":{"path":"rapport.md"}});
        let args = json!({"calls":[ordinary, wrapped]});
        let calls = json!([
            {"id":"a","function":{"name":"tool_call","arguments":args.to_string()}},
            {"id":"b","function":{"name":"tool_call","arguments":wrapped}},
            {"id":"c","function":{"name":"memory","arguments":{"action":"remove","old_text":"entrée"}}},
            {"id":"d","function":ordinary}
        ]);
        let live = serde_json::from_value(json!({"day":"x", "memory":[], "user":[]})).unwrap();
        let success = "Updated USER.md (1 op(s) applied, 0 entries, 0/100 chars).";
        let mut rows = vec![
            json!({"role":"assistant", "tool_calls":calls}),
            json!({"role":"tool","tool_call_id":"b","content":success}),
            json!({"role":"tool","tool_call_id":"a","content":json!([{"name":"read_file","result":"entrée"},{"name":"memory","result":success}]).to_string()}),
            json!({"role":"tool","tool_call_id":"c","content":success}),
        ];
        project_tools(&mut rows, &live, &mut Removed::default());
        let model = &rows[0]["tool_calls"];
        assert!(rows[2]["content"].as_str().unwrap().contains("entrée"));
        assert!(!model.to_string().contains("entrée"));
        let batch: Value = serde_json::from_str(model[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(batch["calls"][0], ordinary);
        assert_eq!(batch["calls"][1]["arguments"]["operations"][1]["action"], "patch");
        assert_eq!(model[3], calls[3]);
        assert!(calls.to_string().contains("entrée"));
    }

    #[test]
    fn memory_forget_hermes_results_never_replay_entries_or_quoted_errors() {
        for success in [true, false] {
            let mut result = Value::String(
                json!({
                    "success":success, "target":"user", "entry_count":1,
                    "removed_entries":{"1":"obsolete"}, "replaced_entry":"obsolete",
                    "error":"No entry matched obsolete", "current_entries":["obsolete"]
                })
                .to_string(),
            );
            let mut rows = vec![
                json!({"role":"assistant", "tool_calls":[{"id":"x","function":{"name":"memory","arguments":{"target":"user"}}}]}),
                json!({"role":"tool","tool_call_id":"x","content":result}),
            ];
            let live = serde_json::from_value(json!({"day":"x", "memory":[], "user":[]})).unwrap();
            project_tools(&mut rows, &live, &mut Removed::default());
            result = rows[1]["content"].clone();
            let kept: Value = serde_json::from_str(result.as_str().unwrap()).unwrap();
            assert_eq!(kept, json!({"success":success, "target":"user", "entry_count":1}));
        }
    }

    // Synthetic histories from the 0.23.1 / 0.23.6 guardrail controllers.
    fn hermes_suffixes() -> Value {
        serde_json::from_str(include_str!("../../tests/golden/hermes_memory_suffixes.json")).unwrap()
    }

    #[test]
    fn memory_forget_suffixes_project_only_the_object_and_keep_the_next_prefix() {
        let live = serde_json::from_value(json!({"day":"x","user":["actuel"],"memory":[]})).unwrap();
        for (case, value) in hermes_suffixes().as_object().unwrap() {
            let suffix = value.as_str().unwrap();
            if case == "success_notice" {
                let staged = json!({"success":true,"staged":true,"pending_id":"abc"});
                let text = json!(format!("{staged}{suffix}"));
                assert_eq!(decoded_result(&text), (staged, suffix));
                continue;
            }
            let args = json!({"target":"user","action":"remove","old_text":"ancien"});
            let error = "No entry matched 'ancien'. Retry. Déjà cité }\n\n[Tool loop warning: incomplete]";
            let body = json!({"success":false,"error":error,"current_entries":["ancien","actuel"],"usage":"12%"});
            let pretty = serde_json::to_string_pretty(&body).unwrap();
            let raw = format!(" \t{pretty}{suffix}");
            let mut rows = vec![
                json!({"role":"user","content":raw}),
                json!({"role":"assistant","content":raw,"tool_calls":[{"id":"x","function":{"name":"memory","arguments":args.to_string()}}]}),
                json!({"role":"tool","tool_call_id":"x","content":raw}),
                json!({"role":"assistant","tool_calls":[{"id":"x","function":{"name":"read_file","arguments":args}}]}),
                json!({"role":"tool","tool_call_id":"x","content":raw}),
            ];
            let mut expected = rows.clone();
            let kept = json!({"success":false,"error":error.replace(" 'ancien'", ""),"current_entries":["actuel"],"usage":"12%"});
            expected[1]["tool_calls"][0]["function"]["arguments"] =
                json!(json!({"target":"user","action":"remove"}).to_string());
            expected[2]["content"] = json!(format!("{kept}{suffix}"));
            let mut removed = Removed::default();
            project_tools(&mut rows, &live, &mut removed);
            assert_eq!(rows, expected, "{case}");
            if case != "warning" {
                let padded = format!(" \r\n{suffix}\t\n");
                let text = json!(format!("{pretty}{padded}"));
                assert_eq!(decoded_result(&text), (body, padded.as_str()));
            }
            rows.push(json!({"role":"user","content":"Suite"}));
            project_tools(&mut rows, &live, &mut removed);
            assert_eq!(&rows[..expected.len()], expected.as_slice(), "{case}");
        }
    }

    #[test]
    fn memory_forget_suffixes_reject_the_whole_untrusted_tail() {
        let samples = hermes_suffixes();
        let warning = samples["warning"].as_str().unwrap();
        let notice = samples["notice"].as_str().unwrap();
        let cycle = samples["cycle"].as_str().unwrap();
        let steer = samples["steer"].as_str().unwrap();
        let body = json!({"success":false,"matches":["ancien"]});
        for raw in [
            format!("{body}\n\n[Tool loop warning: incomplete]"),
            format!("{body}{warning}\n\n[other]"),
            format!("{body}{warning} prose]"),
            format!("{body}{warning}{warning}"),
            format!("{body}{}{}", samples["stop"].as_str().unwrap(), samples["halt_cycle"].as_str().unwrap()),
            format!("{body}{warning}{}", samples["success_notice"].as_str().unwrap()),
            format!("{body}{}", warning.replace("arguments.", "arguments. prose")),
            format!("{body}{}", warning.replace("count=2", "count=02")),
            format!("{body}{}", warning.replace("\n\n", "\n")),
            format!("{body}{}", cycle.replace("of 2 tool", "of 7 tool")),
            format!("{body}{notice}{cycle}"),
            format!("{body}{steer}{notice}"),
            format!("{body} []{warning}"),
            format!("{body}{}", warning.replace("count=2", "count=two")),
            format!("{body}{}", warning.replace("count=2", "count=1")),
            format!("{body}{}", warning.replace("memory", "read_file")),
            format!("{body}{}", warning.replace("repeated_exact_failure_warning", "unknown")),
            format!("{body}{}", notice.replace("3rd", "3th")),
            format!("{body}{}", cycle.replace("ending with memory", "ending with read_file")),
            format!("{body}{}", samples["halt_cycle"].as_str().unwrap().replace("period 2", "period 3")),
            format!("{body}{warning}{}", &notice[..notice.len() - 1]),
            format!("{body}{warning}\nCurrent entries in USER.md:\nancien]"),
            format!("[]{warning}"),
            format!("{{{warning}"),
            format!("prose {body}{warning}"),
        ] {
            let text = Value::String(raw);
            assert_eq!(decoded_result(&text), (text.clone(), ""));
            let mut rows = vec![
                json!({"role":"assistant","tool_calls":[{"id":"x","function":{"name":"memory","arguments":{"target":"user"}}}]}),
                json!({"role":"tool","tool_call_id":"x","content":text}),
            ];
            let live = serde_json::from_value(json!({"day":"x","user":[],"memory":[]})).unwrap();
            let mut removed = Removed::default();
            let before = rows.clone();
            project_tools(&mut rows, &live, &mut removed);
            assert_eq!(rows, before);
            assert!(removed.0.iter().all(HashSet::is_empty));
        }
    }

    #[test]
    fn memory_forget_suffixes_require_unambiguous_assistant_provenance() {
        let live = serde_json::from_value(json!({"day":"x","user":[],"memory":[]})).unwrap();
        let args = json!({"target":"user","action":"remove","old_text":"ancien"});
        let memory = json!({"id":"x","function":{"name":"memory","arguments":args}});
        let other = json!({"id":"x","function":{"name":"read_file","arguments":args}});
        let raw = format!("{}{}", json!({"removed_entry":"ancien"}), hermes_suffixes()["warning"].as_str().unwrap());
        for call in [
            json!({"role":"user","tool_calls":[memory]}),
            json!({"role":"assistant","tool_calls":[memory,other]}),
            json!({"role":"assistant","tool_calls":[other]}),
        ] {
            let mut rows = vec![call, json!({"role":"tool","tool_call_id":"x","content":raw})];
            let before = rows.clone();
            project_tools(&mut rows, &live, &mut Removed::default());
            assert_eq!(rows, before);
        }
    }

    #[test]
    fn memory_forget_warned_result_proves_only_its_own_entries() {
        let live = serde_json::from_value(json!({"day":"x","user":["Canada 10"],"memory":[]})).unwrap();
        let samples = hermes_suffixes();
        let warning = samples["warning"].as_str().unwrap();
        let error = "Memory at 1/100 chars; cannot add. Retry after consolidation.";
        for old in ["a", "1", "retiré\nsuite"] {
            let args = json!({"action":"add","target":"user","content":"autre"});
            let response = json!({"success":false,"error":error,"current_entries":[old,"Canada 10"]});
            let raw = format!("{response}{warning}");
            let mut rows = vec![
                json!({"role":"user","content":raw}),
                json!({"role":"assistant","content":old,"tool_calls":[{"id":"x","function":{"name":"memory","arguments":args}}]}),
                json!({"role":"tool","name":"memory","tool_call_id":"x","content":raw}),
                json!({"role":"assistant","tool_calls":[{"id":"x","function":{"name":"read_file","arguments":args}}]}),
                json!({"role":"tool","tool_call_id":"x","content":raw}),
            ];
            let mut expected = rows.clone();
            let kept = json!({"success":false,"error":error,"current_entries":["Canada 10"]});
            expected[2]["content"] = json!(format!("{kept}{warning}"));
            project_tools(&mut rows, &live, &mut Removed::default());
            assert_eq!(rows, expected);
        }
    }

    #[test]
    fn memory_forget_keeps_unrelated_warned_failures_and_opaque_tails_identical() {
        let live = serde_json::from_value(json!({"day":"x","user":["Canada 10"],"memory":[]})).unwrap();
        let mut removed = Removed::default();
        removed.observe(&live, true, "Canada 11", false);
        for selector in ["a", "1", "inconnu"] {
            let args = json!({"action":"remove","target":"user","old_text":selector});
            let error = format!("No entry matched '{selector}'. Retry the remove.");
            let response = json!({"success":false,"error":error,"current_entries":["Canada 10"]});
            let pretty = serde_json::to_string_pretty(&response).unwrap();
            for text in [
                format!("{pretty}{}", hermes_suffixes()["different"].as_str().unwrap()),
                r#"{"current_entries":["Canada 11"]} trailing text"#.to_string(),
            ] {
                let mut rows = vec![
                    json!({"role":"assistant","tool_calls":[{"id":"x","function":{"name":"memory","arguments":args.to_string()}}]}),
                    json!({"role":"tool","tool_call_id":"x","content":text}),
                ];
                let original = rows.clone();
                project_tools(&mut rows, &live, &mut removed);
                assert_eq!(rows, original);
            }
        }
    }

    #[test]
    fn memory_forget_keeps_failed_calls_and_existing_warnings_byte_for_byte() {
        let live = serde_json::from_value(json!({"day":"x", "memory":[], "user":["Lilas"]})).unwrap();
        for error in [
            "No entry matched 'Lille'. Retry the remove with old_text copied verbatim.",
            "Memory at 44/200 chars; adding this entry would exceed the limit by 37 chars.",
            "Memory consolidation failed 6 times this turn. Stop retrying memory calls.",
            "[BLOCKED: unsafe entry]",
        ] {
            let args = r#"{ "target": "user", "action": "add", "content": "Lille" }"#;
            let response = json!({"success": false, "error": error, "entry_count":1, "usage":"22%", "current_entries":["Lilas","[BLOCKED: unsafe entry]"]});
            let mut rows = vec![
                json!({"role":"assistant", "tool_calls":[{"id":"id","function":{"name":"memory","arguments":args}}]}),
                json!({"role":"tool","tool_call_id":"id","content":serde_json::to_string_pretty(&response).unwrap()}),
            ];
            let before = rows.clone();
            project_tools(&mut rows, &live, &mut Removed::default());
            assert_eq!(rows, before);
        }
    }

    #[test]
    fn memory_forget_old_automatic_note_marks_exact_values_without_damaging_neighbors() {
        let live = serde_json::from_value(json!({"day":"x", "memory":["a"], "user":["Canada 10"]})).unwrap();
        for old in ["a", "1", "retiré\nsuite"] {
            let note = format!("{MEMORY_NOTE_PREFIX}\nNow in your memory too:\n- USER PROFILE: {old}\n- USER PROFILE: Canada 10\n{MEMORY_NOTE_END}");
            let mut removed = Removed::default();
            let mut user = json!(format!("Phrase.\n\n{note}"));
            project_user(&mut user, "Phrase.", &live, &mut removed);
            assert_eq!(user, "Phrase.");
            let args = json!({"target":"user", "action":"remove","old_text":old});
            let good = json!({"target":"memory", "action":"add","content":"a"});
            let error =
                json!({"success":false,"error":"Memory at 1/100 chars; cannot add.", "current_entries":["Canada 10"]});
            let mut rows = vec![
                json!({"role":"assistant","tool_calls":[{"id":"same","function":{"name":"memory","arguments":args}}]}),
                json!({"role":"tool","tool_call_id":"same","content":error.to_string()}),
                json!({"role":"assistant","tool_calls":[{"id":"same","function":{"name":"memory","arguments":good}}]}),
                json!({"role":"tool","tool_call_id":"same","content":"Updated MEMORY.md (1 op(s) applied, 1 entries, 1/100 chars)."}),
            ];
            project_tools(&mut rows, &live, &mut removed);
            assert!(rows[0]["tool_calls"][0]["function"]["arguments"].get("old_text").is_none());
            assert_eq!(rows[1]["content"], error.to_string());
            assert_eq!(rows[2]["tool_calls"][0]["function"]["arguments"], good);
        }
    }

    #[test]
    fn memory_forget_does_not_infer_a_write_from_staging_or_an_ambiguous_id() {
        let live = serde_json::from_value(json!({"day":"x", "memory":[], "user":[]})).unwrap();
        let pending = json!({"role":"assistant","tool_calls":[{"id":"id","function":{"name":"memory","arguments":{"action":"add","content":"Lille"}}}]});
        let done = json!({"role":"tool","tool_call_id":"id","content":{"success":true,"current_entries":["Lille"]}});
        for mut rows in [
            vec![pending.clone(), json!({"role":"tool","tool_call_id":"id","content":{"success":true,"staged":true}})],
            vec![pending.clone(), done.clone(), done.clone()],
            vec![pending, json!({"role":"tool","name":"read_file","tool_call_id":"id","content":done["content"]})],
        ] {
            let before = rows.clone();
            project_tools(&mut rows, &live, &mut Removed::default());
            assert_eq!(rows, before);
        }
    }

    #[test]
    fn memory_forget_ambiguous_matches_keep_the_live_preview_and_the_error() {
        let start = "é".repeat(80);
        let live = serde_json::from_value(json!({"day":"x", "memory":[format!("{start} fin")], "user":[]})).unwrap();
        let preview = format!("{start}...");
        let error = "Multiple entries matched 'é'. Be more specific.";
        let mut rows = vec![
            json!({"role":"assistant","tool_calls":[{"id":"x","function":{"name":"memory","arguments":{"target":"memory","action":"remove","old_text":"é"}}}]}),
            json!({"role":"tool","tool_call_id":"x","content":{"success":false,"error":error,"matches":[preview,"retiré"]}}),
        ];
        project_tools(&mut rows, &live, &mut Removed::default());
        assert_eq!(rows[1]["content"], json!({"success": false, "error": error, "matches":[preview]}));
    }

    #[test]
    fn memory_forget_compaction_uses_only_visible_words() {
        use crate::agent_runtime::{compact_history_if_needed, state_db::StateDb};
        let home = tempfile::tempdir().unwrap();
        let db = StateDb::open(home.path()).unwrap();
        let sid = db.create_session_for("Bot Chat", "bip", None, false).unwrap();
        let extras = format!("Texte humain\n\n{MEMORY_NOTE_PREFIX}\nNow in your memory too:\n- MEMORY: secret-automatique\n{MEMORY_NOTE_END}");
        for i in 0..5 {
            let api = (i == 0).then_some(extras.as_str());
            db.append_message(&sid, "user", Some("Texte humain"), api, None, None, None, None, None, None).unwrap();
            db.append_message(&sid, "assistant", Some("Une réponse."), None, None, None, None, None, None, None)
                .unwrap();
        }
        let history = db.load_active_messages(&sid).unwrap();
        let compact = compact_history_if_needed(&db, &sid, history, 10, 2);
        let summary =
            compact.iter().filter_map(|m| m.content.as_deref()).find(|s| s.contains("Résumé automatique")).unwrap();
        assert!(summary.contains("Texte humain") && summary.contains("Une réponse."));
        assert!(!summary.contains("secret-automatique"));
    }
}
