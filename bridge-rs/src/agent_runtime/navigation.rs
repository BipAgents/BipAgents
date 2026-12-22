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

/// A browser reading as the runtime frames it, straight from its tool or through `tool_call`.
const PAGE: &str = "<untrusted_tool_result source=\"mcp__stealth__";
/// What stays of a page reading once its turn is over (bytes, its frame's opening included).
const PAGE_KEPT: usize = 1_400;
const PAGE_CUT: &str = "[The rest of this page is left out here: open it again with the browser if you need it.]\n</untrusted_tool_result>";

/// How long the provider keeps a prompt it read (seconds; measured 22/12 at EUrouter: there at 15 minutes, gone at 30).
const CACHE_LIFE: f64 = 15.0 * 60.0;

/// A page the browsing model still has in its cache, whole, where the answering one reads it short.
pub(super) struct WarmPage {
    call: Option<String>,
    short: String,
    whole: String,
}

/// Where one model browses and another answers, each reads the prompt from a cache of its own, and only when the whole
/// earlier request is the start of the new one. The pages one of them read are new to the other, at the full price, and
/// stay in every later call. So once their turn is over they are replayed short. The last page of a turn stays whole:
/// what the person asks next is about it. The words of both sides, the calls with their addresses and the short results
/// (a click, a form, a refusal) are never touched, nor what is stored. Each row gives the same text at every turn: the
/// prompt's cached start doesn't move.
///
/// Given back: the pages of the browsing turns that follow each other closely enough for the browsing model to still
/// have them, for its own requests ([`warm`]). A search or a purchase that goes on over several messages loses nothing.
pub(super) fn shorten_pages(history: &mut [StoredMessage], now: f64) -> Vec<WarmPage> {
    let mut kept = Vec::new();
    // what follows the row being read, from the end: this turn's last page, and the start of the next browsing turn
    let (mut last_seen, mut next) = (false, now);
    let mut warm = true;
    for row in history.iter_mut().rev() {
        if row.role == "user" && !row.content.as_deref().unwrap_or_default().starts_with(crate::threads::timeline::STEER_OPEN) {
            if last_seen {
                next = row.timestamp;
            }
            last_seen = false;
        }
        let Some(page) = row.api_content.as_deref().or(row.content.as_deref())
            .filter(|text| row.role == "tool" && text.starts_with(PAGE) && text.len() > PAGE_KEPT + PAGE_CUT.len()) else { continue };
        if !std::mem::replace(&mut last_seen, true) {
            warm = warm && next - row.timestamp < CACHE_LIFE;
            continue;
        }
        let short = format!("{}\n{PAGE_CUT}", &page[..page.floor_char_boundary(PAGE_KEPT)]);
        if warm {
            kept.push(WarmPage { call: row.tool_call_id.clone(), short: short.clone(), whole: page.to_owned() });
        }
        row.api_content = None;
        row.content = Some(short);
    }
    kept
}

/// The history as the browsing model last read it: the pages it still has, whole again.
pub(super) fn warm(messages: &mut [Value], pages: &[WarmPage]) {
    // both from the end, in the same order: two calls can carry one id, and two pages start alike
    let mut left = pages.iter();
    for message in messages.iter_mut().rev().filter(|m| m["role"] == "tool") {
        let mut rest = left.clone();
        if let Some(page) = rest
            .find(|page| message["tool_call_id"].as_str() == page.call.as_deref() && message["content"] == page.short.as_str())
        {
            message["content"] = Value::from(page.whole.as_str());
            left = rest;
        }
    }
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
    fn only_the_pages_of_past_turns_are_cut_the_same_way_each_time() {
        let row = |role: &str, content: String| StoredMessage {
            id: 0, session_id: String::new(), role: role.into(), content: Some(content), api_content: None,
            tool_call_id: None, tool_calls: None, tool_name: None, timestamp: 0.0, finish_reason: None, reasoning: None,
            active: true, compacted: false, is_summary: false, display_kind: None, message_uid: None,
        };
        let page = |n: usize| row("tool", format!("{PAGE}navigate\">\n{}{n}\n</untrusted_tool_result>", "é".repeat(1000)));
        let turn = |from: usize| vec![
            row("user", "Un hôtel, 90 € au plus, ne paie pas".into()), page(from),
            // words added while it worked: the same turn
            row("user", format!("{} — x]\nprès de la gare", crate::threads::timeline::STEER_OPEN)), page(from + 1),
            row("tool", format!("{PAGE}click_element\">\nDone\n</untrusted_tool_result>")),
            row("tool", "un fichier ".repeat(500)), row("assistant", "Trouvé.".into()),
        ];
        let words = |rows: &[StoredMessage]| rows.iter().map(|r| r.content.clone().unwrap()).collect::<Vec<_>>();
        let (first, mut one) = (turn(1), turn(1));
        assert!(shorten_pages(&mut one, 1e6).is_empty());
        for (i, (before, after)) in words(&first).iter().zip(words(&one)).enumerate() {
            if i == 1 {
                assert!(after.len() < 1_600 && after.ends_with(PAGE_CUT) && before.starts_with(&after[..PAGE_KEPT - 2]));
            } else {
                assert_eq!(*before, after, "row {i}");
            }
        }
        let mut two = [turn(1), turn(3)].concat();
        assert!(shorten_pages(&mut two, 1e6).is_empty());
        assert_eq!(words(&two)[..one.len()], words(&one)[..]);

        // three browsing turns, the last two ten minutes apart, then ten minutes: Flash still has those two, not the first
        let at = |minutes: f64, from: usize| {
            let mut rows = turn(from);
            for row in &mut rows {
                row.timestamp = minutes * 60.0;
                row.tool_call_id = (row.role == "tool").then(|| "the-same-id".into());
            }
            rows
        };
        let whole = [at(0.0, 1), at(40.0, 3), at(50.0, 5)].concat();
        let mut three = whole.clone();
        let pages = shorten_pages(&mut three, 60.0 * 60.0);
        let mut sent: Vec<Value> = three.iter()
            .map(|r| json!({"role": r.role, "content": r.content, "tool_call_id": r.tool_call_id})).collect();
        warm(&mut sent, &pages);
        for (i, row) in sent.iter().enumerate() {
            assert_eq!(row["content"] == whole[i].content.as_deref().unwrap(), i != 1, "row {i}");
        }
        assert!(shorten_pages(&mut whole.clone(), 70.0 * 60.0).is_empty());
    }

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
