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
/// What stays of a page reading once its turn is over (bytes, its frame's opening included): about 600 tokens, which
/// half the pages fit in. Less saves little more, and the person's next question then opens the page again.
const PAGE_KEPT: usize = 2_500;
/// The last pages of a turn, kept whole: the two offers compared, a booking's summary behind its thank-you page.
const PAGES_WHOLE: usize = 2;
const PAGE_CUT: &str = "[The rest of this page is left out here: open it again with the browser if you need it.]\n</untrusted_tool_result>";

/// Where one model browses and another answers, each reads the prompt from a cache of its own, and only when the whole
/// earlier request is the start of the new one. The pages one of them read are new to the other, at the full price, and
/// stay in every later call. So once their turn is over they are replayed short. The last [`PAGES_WHOLE`] of a turn stay:
/// what the person asks next, and a purchase going on, are about them. `words`, this turn's: when they only go on with
/// the turn before ([`goes_on`]), it isn't over and all its pages stay. The words of both sides, the calls with their
/// addresses and the short results (a click, a form, a refusal) are never touched, nor what is stored. Each row gives
/// the same text at every turn: the prompt's cached start doesn't move.
pub(super) fn shorten_pages(history: &mut [StoredMessage], words: &str) {
    // read from the end: the first pages met in a turn are its last
    let mut whole = if goes_on(words) { usize::MAX } else { PAGES_WHOLE };
    for row in history.iter_mut().rev() {
        if row.role == "user" && !goes_on(row.content.as_deref().unwrap_or_default()) {
            whole = PAGES_WHOLE;
        }
        let Some(page) = row.api_content.as_deref().or(row.content.as_deref())
            .filter(|text| row.role == "tool" && text.starts_with(PAGE) && text.len() > PAGE_KEPT + PAGE_CUT.len()) else { continue };
        if whole > 0 {
            whole -= 1;
        } else {
            let short = format!("{}\n{PAGE_CUT}", &page[..page.floor_char_boundary(PAGE_KEPT)]);
            row.api_content = None;
            row.content = Some(short);
        }
    }
}

/// Whether a user row only goes on with the turn before it: words added while it worked, the turn started again with new
/// words, or the bridge's own row (a card answered later, a promise to keep).
fn goes_on(words: &str) -> bool {
    use crate::threads::timeline::{person_text, STEER_OPEN};
    words.starts_with(STEER_OPEN) || crate::turn_restart::restarted(words) || person_text(words).is_none()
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
        let page = |n: usize| row("tool", format!("{PAGE}navigate\">\n{}{n}\n</untrusted_tool_result>", "é".repeat(2000)));
        let turn = |from: usize| vec![
            row("user", "Un hôtel, 90 € au plus, ne paie pas".into()), page(from),
            // words added while it worked: the same turn
            row("user", format!("{} — x]\nprès de la gare", crate::threads::timeline::STEER_OPEN)), page(from + 1), page(from + 2),
            row("tool", format!("{PAGE}click_element\">\nDone\n</untrusted_tool_result>")),
            row("tool", "un fichier ".repeat(500)), row("assistant", "Trouvé.".into()),
        ];
        let words = |rows: &[StoredMessage]| rows.iter().map(|r| r.content.clone().unwrap()).collect::<Vec<_>>();
        let (first, mut one) = (turn(1), turn(1));
        for going_on in ["<!--bip:card\nNot from the person: they answered\n-->", crate::turn_restart::NOTE, crate::go_on::MARK] {
            shorten_pages(&mut one, &format!("<!--bip:now 9 h-->\n{going_on}"));
            assert_eq!(words(&first), words(&one), "{going_on}");
        }
        shorten_pages(&mut one, "Et le parking ?");
        for (i, (before, after)) in words(&first).iter().zip(words(&one)).enumerate() {
            if i == 1 {
                assert!(after.len() < PAGE_KEPT + 200 && after.ends_with(PAGE_CUT) && before.starts_with(&after[..PAGE_KEPT - 2]));
            } else {
                assert_eq!(*before, after, "row {i}");
            }
        }
        let mut two = [turn(1), turn(3)].concat();
        shorten_pages(&mut two, "Merci");
        assert_eq!(words(&two)[..one.len()], words(&one)[..]);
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
