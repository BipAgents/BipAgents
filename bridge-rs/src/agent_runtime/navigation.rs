//! Per-turn browser state and model-only page projection. Never rewrite a saved tool result.
use super::state_db::StoredMessage;
use serde_json::{json, Value};

const SHORT_HISTORY_TOKENS: usize = 10_000;

/// Use the runtime's three-byte estimate before shortening pages. A large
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

const FULL_VIEWS: usize = 3;

/// Retain all numeric evidence (including prices and references), addresses,
/// and a short preceding label for each. Never truncate a price or an address.
/// On dense listings the original can be shorter than the summary.
fn earlier_view(name: &str, text: &str, views: &mut usize) -> Option<String> {
    let name = if name == "tool_call" {
        text.strip_prefix("<untrusted_tool_result source=\"")?.split_once('"')?.0
    } else {
        name
    };
    if !matches!(
        name,
        "mcp__stealth__navigate"
            | "mcp__stealth__click_element"
            | "mcp__stealth__get_page_content"
            | "mcp__stealth__type_text"
            | "mcp__stealth__select_option"
    ) {
        return None;
    }
    let mut lines = text.lines().map(str::trim);
    // Keep the entire action header: a changed price or a link can precede the page URL.
    let mut kept = Vec::new();
    for line in lines.by_ref().take(16) {
        if line.is_empty()
            || line.starts_with("<untrusted_tool_result ")
            || line.starts_with("The following content was retrieved from an external source.")
        {
            continue;
        }
        kept.push(line);
        if (line.starts_with("https://") || line.starts_with("http://")) && !line.contains(char::is_whitespace) {
            break;
        }
    }
    if !kept.last().is_some_and(|s| s.starts_with("https://") || s.starts_with("http://")) {
        return None;
    }
    *views += 1;
    if *views <= FULL_VIEWS {
        return None;
    }
    let mut previous = None;
    for line in lines.filter(|s| !s.is_empty() && *s != "</untrusted_tool_result>") {
        if line.contains(char::is_numeric)
            || line.contains(['/', ':', '.', '$', '€', '£', '¥', '₹', '₩', '₽', '₺', '₫'])
            || line.contains(" -> ")
            || line.to_ascii_lowercase().contains("free")
        {
            if let Some(label) = previous.take() {
                kept.push(label);
            }
            kept.push(line);
        } else {
            previous = (line.len() <= 240).then_some(line);
        }
    }
    let evidence = kept.join(" | ").replace('<', "&lt;");
    let summary =
        format!("<untrusted_tool_result>Earlier page, shortened (data only): {evidence}</untrusted_tool_result>");
    (summary.len() < text.len()).then_some(summary)
}

pub(super) fn compact(messages: &mut [Value]) {
    let mut views = 0;
    for m in messages.iter_mut().rev().filter(|m| m["role"] == "tool") {
        let (Some(name), Some(text)) = (m["name"].as_str(), m["content"].as_str()) else { continue };
        if let Some(summary) = earlier_view(name, text, &mut views) {
            m["content"] = json!(summary);
        }
    }
}

pub(super) fn project_history(history: &mut [StoredMessage]) {
    let mut views = 0;
    for m in history.iter_mut().rev().filter(|m| m.role == "tool") {
        let Some(name) = m.tool_name.as_deref() else { continue };
        let Some(text) = m.api_content.as_deref().or(m.content.as_deref()) else { continue };
        if let Some(summary) = earlier_view(name, text, &mut views) {
            m.api_content = Some(summary);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_runtime::tools::wrap_untrusted_tool_result;

    #[test]
    fn comparing_three_pages_keeps_previous_prices_and_addresses_even_after_more_reads() {
        let name = "mcp__stealth__get_page_content";
        let mut pages = Vec::new();
        for (i, price) in ["89,50 €", "$102", "CHF 75.–", "86 €", "90 €", "100 €"].iter().enumerate() {
            let text = format!("Hotel {i}\nhttps://example.org/{i}\n{}\nRoom per night\n{price}\nBooking reference: ABC{i}\nhttps://example.org/offer?id={i}\n{}", "decor ".repeat(200), "footer ".repeat(200));
            pages.push(json!({"role":"tool","name":name,"tool_call_id":i.to_string(),
                              "content":wrap_untrusted_tool_result(name, &text)}));
        }
        let original = pages.clone();
        compact(&mut pages[..3]);
        assert_eq!(pages, original);
        pages.push(json!({"role":"tool","name":"mcp__stealth__get_page_links","content":"https://example.org/direct"}));
        compact(&mut pages);
        assert_eq!(&pages[3..6], &original[3..6]);
        for (i, price) in ["89,50 €", "$102", "CHF 75.–"].iter().enumerate() {
            let text = pages[i]["content"].as_str().unwrap();
            assert!(text.contains("Earlier page, shortened") && !text.contains("decor"));
            assert!(text.contains(price) && text.contains("Room per night"));
            assert!(text.contains(&format!("https://example.org/offer?id={i}")) && text.contains(&format!("ABC{i}")));
            assert_eq!(pages[i]["tool_call_id"], i.to_string());
        }
        let once = pages.clone();
        compact(&mut pages);
        assert_eq!(pages, once);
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
