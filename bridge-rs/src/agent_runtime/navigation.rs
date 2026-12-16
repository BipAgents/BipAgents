//! Per-turn browser hints. Keep page results intact so later reads reuse the cached prefix.
use super::state_db::StoredMessage;
use serde_json::Value;

const SHORT_HISTORY_TOKENS: usize = 10_000;

/// Use the runtime's three-byte estimate for the original history. A large
/// conversation already has a cached prefix that a different tool list would invalidate.
pub(super) fn short_history(history: &[StoredMessage]) -> bool {
    let mut bytes = 0;
    for m in history {
        bytes += m.api_content.as_ref().or(m.content.as_ref()).map_or(0, String::len)
            + m.reasoning.as_ref().map_or(0, String::len)
            + m.tool_calls.as_ref().map_or(0, |calls| calls.to_string().len());
        if bytes.div_ceil(3) >= SHORT_HISTORY_TOKENS {
            return false;
        }
    }
    true
}

pub(super) fn starts_browsing(words: &str, history: &[StoredMessage]) -> bool {
    let words = words.split("<!--bip:task-rules").next().unwrap_or_default();
    if crate::browsers::wants_browser(words) {
        return true;
    }
    let lower = words.to_lowercase();
    lower.split(|c: char| !c.is_alphabetic()).any(|s| matches!(s, "link" | "links" | "lien" | "liens" | "url" | "urls"))
        && (lower.contains("https://")
            || lower.contains("http://")
            || history.iter().rev().take_while(|m| m.role != "user").any(|m| {
                m.role == "tool" && m.tool_name.as_deref().is_some_and(|name| name.starts_with("mcp__stealth__"))
            }))
}

/// Reasoning follows actual gestures. Skip a whole bookkeeping batch, including
/// the assistant row between it and the preceding tools, but never a new user turn.
pub(super) fn browser_step(current: &[Value], initial: bool) -> bool {
    for m in current.iter().rev() {
        match m["role"].as_str() {
            Some("assistant") if m["tool_calls"].is_array() => continue,
            Some("tool") => {
                let name = m["name"].as_str().unwrap_or_default();
                if matches!(name, "todo_list" | "tool_search" | "tool_describe") {
                    continue;
                }
                return name.starts_with("mcp__stealth__")
                    || (name == "tool_call"
                        && m["content"]
                            .as_str()
                            .is_some_and(|s| s.starts_with("<untrusted_tool_result source=\"mcp__stealth__")));
            }
            _ => return false,
        }
    }
    initial
}

pub(super) fn step_reasoning<'a>(
    browsing: &mut bool, step: bool, options: Option<&'a Value>, base: Option<&'a Value>,
) -> Option<&'a Value> {
    *browsing |= step;
    if *browsing { options.and_then(|o| o.get("browser_reasoning")).or(base) } else { base }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_reasoning_survives_other_tools_until_the_end_of_the_run() {
        let opts = json!({"browser_reasoning":{"effort":"high"}});
        let base = json!({"enabled":false});
        let mut active = false;
        for (step, expected) in [(false, &base), (true, &opts["browser_reasoning"]), (false, &opts["browser_reasoning"])] {
            assert_eq!(step_reasoning(&mut active, step, Some(&opts), Some(&base)), Some(expected));
        }
        assert_eq!(step_reasoning(&mut active, true, None, Some(&base)), Some(&base));
    }

    #[test]
    fn bookkeeping_only_batches_keep_the_previous_browser_step() {
        let mut messages = vec![json!({"role":"tool","name":"mcp__stealth__navigate"})];
        for name in ["todo_list", "todo_list", "tool_search"] {
            messages.push(json!({"role":"assistant","tool_calls":[{"function":{"name":name}}]}));
            messages.push(json!({"role":"tool","name":name}));
            assert!(browser_step(&messages, false));
        }
        messages.push(json!({"role":"tool","name":"read_file"}));
        assert!(!browser_step(&messages, true));
    }
}
