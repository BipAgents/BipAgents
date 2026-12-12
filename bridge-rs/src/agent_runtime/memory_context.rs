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
    let (_, details) = text.split_once("\nCurrent entries in ")?;
    let (_, entries) = details.split_once(":\n")?;
    Some((&text[..text.len() - entries.len()], entries))
}

/// Resolve IDs within the current assistant round. A later turn can reuse a
/// provider ID. Never parse unrelated tools as memory or re-encode unchanged JSON.
fn visit_memory(messages: &mut [Value], mut visit: impl FnMut(&mut Value, &mut Value)) {
    for index in 0..messages.len() {
        let (before, after) = messages.split_at_mut(index + 1);
        let Some(calls) = before[index].get_mut("tool_calls").and_then(Value::as_array_mut) else { continue };
        for call in calls {
            let Some(id) = call["id"].as_str() else { continue };
            let Some(f) = call.get("function") else { continue };
            let wrapped = match f["name"].as_str() {
                Some("memory") => false,
                Some("tool_call") => true,
                _ => continue,
            };
            let mut args = decoded(&f["arguments"]);
            if wrapped
                && args["name"] != "memory"
                && !args["calls"].as_array().is_some_and(|calls| calls.iter().any(|c| c["name"] == "memory"))
            {
                continue;
            }
            let mut matching = after.iter_mut().take_while(|r| r["role"] == "tool").filter(|r| r["tool_call_id"] == id);
            let Some(row) = matching.next() else { continue };
            if id.is_empty() || matching.next().is_some() || row["name"].as_str().is_some_and(|name| f["name"] != name)
            {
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
                call["function"]["arguments"] = encoded(&f["arguments"], args, "");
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

// Hermes appends toolguard guidance outside the JSON. Only split a complete
// result object at that boundary, never arguments or arbitrary trailing text.
fn decoded_result(value: &Value) -> (Value, &str) {
    if let Some(text) = value.as_str().filter(|s| s.ends_with(']')) {
        if let Some((head, _)) = text.split_once("\n\n[Tool loop warning: ") {
            if let Ok(object @ Value::Object(_)) = serde_json::from_str(head) {
                return (object, &text[head.len()..]);
            }
        }
    }
    (decoded(value), "")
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

    #[test]
    fn memory_forget_warned_result_proves_only_its_own_entries() {
        let live = serde_json::from_value(json!({"day":"x","user":["Canada 10"],"memory":[]})).unwrap();
        let warning = "\n\n[Tool loop warning: repeated_exact_failure_warning; count=2; déjà essayé 1 fois.]";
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
                format!("{pretty}\n\n[Tool loop warning: same_tool_failure_warning; count=3; stop.]"),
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
        let sid = db.create_session("Bot Chat", "bip", None).unwrap();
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
