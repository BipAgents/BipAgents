//! Projection for model requests only. Never edit the original conversation or a personal Hermes profile.
use serde_json::{json, Value};

use super::prompt::{DailyPromptSnapshot, INSTRUCTIONS_NOTE_PREFIX, MEMORY_NOTE_END, MEMORY_NOTE_PREFIX};

/// The only evidence of provenance is the extra material appended to the API copy.
/// A marker in the displayed text, a legacy row without separate copies, an assistant
/// answer or a summary is not evidence that the bridge added a memory.
pub(super) fn project_user(content: &mut Value, original: &str, live: &DailyPromptSnapshot) {
    match content {
        Value::String(api) => {
            let Some(notes) = api.strip_prefix(original).and_then(|s| s.strip_prefix("\n\n")) else { return };
            if let Some(clean) = without_obsolete_note(notes, live) {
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
            if let Some(clean) = without_obsolete_note(notes, live) {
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

fn without_obsolete_note(notes: &str, live: &DailyPromptSnapshot) -> Option<String> {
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
    Some([before, after].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"))
}

/// Hermes stores previous entries even on success and echoes the search text
/// in some failures. Rust's count-only response is plain text and can be replayed.
pub(super) fn project_memory_result(content: &mut Value) {
    let Some(text) = content.as_str() else { return };
    if !text.trim_start().starts_with('{') {
        return;
    }
    let mut result = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!({}));
    if let Some(fields) = result.as_object_mut() {
        fields.retain(|key, _| matches!(key.as_str(), "success" | "done" | "target" | "entry_count" | "staged"));
        *content = Value::String(result.to_string());
    }
}

/// The model needs call IDs, operations and outcomes, not a second copy of the memory.
/// Project only the model copy, including delegated, single and batched calls. No string
/// search on the content of any other tool or on the assistant's reply.
pub(super) fn project_calls(mut calls: Value) -> Value {
    for call in calls.as_array_mut().into_iter().flatten() {
        let Some(f) = call.get_mut("function") else { continue };
        let wrapped = match f["name"].as_str() {
            Some("memory") => false,
            Some("tool_call") => true,
            _ => continue,
        };
        let encoded = f["arguments"].is_string();
        let mut args = if let Some(raw) = f["arguments"].as_str() {
            let Ok(value) = serde_json::from_str::<Value>(raw) else { continue };
            value
        } else {
            f["arguments"].clone()
        };
        if !wrapped {
            retain_operation(&mut args);
        } else if let Some(inner) = args.get_mut("calls").and_then(Value::as_array_mut) {
            let mut changed = false;
            for item in inner {
                if item["name"] == "memory" {
                    retain_operation(&mut item["arguments"]);
                    changed = true;
                }
            }
            if !changed {
                continue;
            }
        } else if args["name"] == "memory" {
            retain_operation(&mut args["arguments"]);
        } else {
            continue;
        }
        f["arguments"] = if encoded { Value::String(args.to_string()) } else { args };
    }
    calls
}

fn retain_operation(args: &mut Value) {
    let action = |op: &Value| json!({"action": op["action"]});
    let target = args["target"].as_str().unwrap_or("memory");
    *args = if let Some(ops) = args["operations"].as_array() {
        json!({"target": target, "operations": ops.iter().map(action).collect::<Vec<_>>()})
    } else {
        json!({"target": target, "action": args["action"]})
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_runtime::{format_user_input, prompt::INSTRUCTIONS_NOTE_END};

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
                project_user(&mut projection, &original, &live);
                assert_eq!(projection, format_user_input(&input, std::slice::from_ref(&instructions)).1);
            }
            let (original, mut projection) = format_user_input(&input, std::slice::from_ref(&stale));
            project_user(&mut projection, &original, &live);
            assert_eq!(projection, input);
            for notes in [vec![], vec![valid.clone()]] {
                let (original, mut projection) = format_user_input(&input, &notes);
                let before = projection.clone();
                project_user(&mut projection, &original, &live);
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
        let model = project_calls(calls.clone());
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
            project_memory_result(&mut result);
            let kept: Value = serde_json::from_str(result.as_str().unwrap()).unwrap();
            assert_eq!(kept, json!({"success":success, "target":"user", "entry_count":1}));
        }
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
