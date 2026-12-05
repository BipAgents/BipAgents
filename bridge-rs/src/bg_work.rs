//! Work going on in the background, shown where it was asked (Alex 04/12 on 1.2: « même si c'est en arrière-plan, il
//! faudrait au moins montrer qu'il travaille », then: « ça ne doit pas être différent d'une réflexion normale ; 1 ou 3
//! agents, on s'en fiche »). 1.2 had made the tasks invisible (jobs.rs); now the conversation the work was launched
//! from shows its agent working, exactly as during one of its turns (the apps' usual working line), until the agent's
//! message about it lands. Brief: passation-pro/briefs/bg-work-inline-pages.md.
//!
//! - `pending.background` of a conversation's page (threads/mod.rs): one entry per work launched from it at work now —
//!   a task (jobs.rs `launched_all` / `at_work_now`: the agent's own, one it started in another agent, what those
//!   started; under way, or over until its message is written), or a sub-agent Hermes runs in the background
//!   (`delegate_task`: its call answered « dispatched » with its `delegation_id`, and no « [ASYNC DELEGATION … <id>] »
//!   report after it in the conversation's rows). `started`: the working line's clock (the oldest's). The apps draw
//!   their working line while the list is not empty, as while a turn runs (one line, whatever the count).
//! - `/v1/status`'s `background` for each agent: its tasks at work, and the sub-agents the last read of each of its
//!   conversations found at work (`Seen`, two hours at most: nothing else watches Hermes' sub-agents between two
//!   reads); the home's Bip thinks as during a turn.
//! - A task's end (jobs.rs `ended`) bumps the conversation it was launched from, so the apps read it again.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Value};

use crate::threads::source::Row;
use crate::tools_knowledge as tk;
use crate::Dict;

/// A sub-agent's dispatch older than this is over, whatever the rows say (Hermes' child timeout is far below).
pub const SUBAGENT_MAX: f64 = 2.0 * 3600.0;
/// A title's longest on the line.
pub const TITLE_CHARS: usize = 80;

/// A sub-agent at work, from a conversation's rows.
#[derive(Debug, Clone, PartialEq)]
pub struct Subagent {
    pub id: String,
    pub title: String,
    pub started: f64,
}

/// The `delegate_task` dispatches in `rows` (display order) whose report has not come yet, dispatched within
/// `SUBAGENT_MAX` of `now`. A report naming no id closes every dispatch before it.
pub fn subagents(rows: &[Row], now: f64) -> Vec<Subagent> {
    let mut open: Vec<Subagent> = Vec::new();
    for row in rows {
        match row.role.as_str() {
            "tool" => {
                if let Some(found) = dispatched(row) {
                    open.push(found);
                }
            }
            "user" => {
                let text = row_text(&row.content);
                // one report, or several behind Hermes' batch header (hermes_rows.rs `report`): each report's first
                // line names its sub-agent
                if let Some(report) = crate::hermes_rows::report_row(&text, row.display_kind.as_deref()) {
                    let heads: Vec<&str> = report
                        .lines()
                        .filter(|l| crate::cronwatch::REPORT_PREFIXES.iter().any(|p| l.starts_with(p)))
                        .collect();
                    let named = |s: &Subagent| heads.iter().any(|h| h.contains(&s.id));
                    if open.iter().any(named) {
                        open.retain(|s| !named(s));
                    } else {
                        open.retain(|s| s.started > row.timestamp);
                    }
                }
            }
            _ => {}
        }
    }
    open.retain(|s| now - s.started < SUBAGENT_MAX);
    open
}

fn row_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A `delegate_task` result sent to the background: `{"status": "dispatched", "delegation_id": …, "goals": […]}`.
fn dispatched(row: &Row) -> Option<Subagent> {
    if row.tool_name.as_deref().is_some_and(|n| !crate::runs::delegate_tool(n)) {
        return None;
    }
    let result: Value = serde_json::from_str(row_text(&row.content).trim()).ok()?;
    if result.get("status").and_then(Value::as_str) != Some("dispatched") {
        return None;
    }
    let id = result.get("delegation_id").and_then(Value::as_str).filter(|i| !i.is_empty())?.to_string();
    let goals: Vec<&str> = result
        .get("goals")
        .and_then(Value::as_array)
        .map(|g| g.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let title = goals.first().map(|g| title_of(g)).unwrap_or_default();
    Some(Subagent { id, title, started: row.timestamp })
}

/// A title on one line, cut at a word before `TITLE_CHARS`.
pub fn title_of(text: &str) -> String {
    let line = tk::squeeze(text.lines().find(|l| !l.trim().is_empty()).unwrap_or(""));
    if line.chars().count() <= TITLE_CHARS {
        return line;
    }
    let head: String = line.chars().take(TITLE_CHARS - 1).collect();
    let cut = head.rfind(' ').filter(|i| *i > TITLE_CHARS / 2).map_or(head.as_str(), |i| &head[..i]);
    format!("{}…", cut.trim_end_matches([',', ';', ':', ' ']))
}

/// A work's line on the working line (Alex 04/12: « que le Bip montre qu'il travaille sur ce sujet en particulier »):
/// its title or goal in plain words (handback.rs `plain_point`: no ids, paths, codes, tool names; dates as people say
/// them), one short line cut on a word, then « … » — « Analyse tes dépenses de novembre… ». None when nothing plain is
/// left (the apps then say their usual « Je réfléchis… »).
pub fn line_of(title: &str, lang: &str, today: chrono::NaiveDate) -> Option<String> {
    let first = text_line(title);
    let plain = crate::handback::plain_point(&first, lang, today)?;
    let words = plain.trim().trim_end_matches(['.', '…', '!', ';', ':', ',']).trim_end();
    if !words.chars().any(char::is_alphanumeric) {
        return None;
    }
    let shown = cut_on_word(words, LINE_CHARS);
    Some(format!("{}…", shown.trim_end_matches('…')))
}

/// A line's longest (its words; the apps' working line holds two lines at most).
pub const LINE_CHARS: usize = 60;

fn text_line(text: &str) -> String {
    tk::squeeze(text.lines().find(|l| !l.trim().is_empty()).unwrap_or(""))
}

fn cut_on_word(text: &str, n: usize) -> String {
    if text.chars().count() <= n {
        return text.to_string();
    }
    let head: String = text.chars().take(n).collect();
    let cut = head.rfind(' ').filter(|i| *i > n / 2).map_or(head.as_str(), |i| &head[..i]);
    cut.trim_end_matches([',', ';', ':', ' ', '-']).to_string()
}

/// The conversation's `pending.background`: its tasks at work (from jobs.rs `launched_all`), then its sub-agents;
/// oldest first. `line`: the work's subject for the working line (`line_of`, in `lang`), when it has a plain one; the
/// raw title never goes on the wire (review 04/12).
pub fn entries(tasks: &[Dict], subagents: &[Subagent], agent: &str, lang: &str, today: chrono::NaiveDate, now: f64) -> Vec<Value> {
    let mut out: Vec<(f64, Value)> = Vec::new();
    for job in tasks.iter().filter(|j| crate::jobs::at_work_now(j, now)) {
        let started = ["started", "created"].iter().find_map(|k| job.get(*k).and_then(Value::as_f64)).unwrap_or(now);
        let title = tk::str_or_empty(job.get("title"));
        out.push((
            started,
            json!({"id": tk::str_or_empty(job.get("id")), "kind": "task", "agent": tk::str_or_empty(job.get("agent")),
                   "started": started, "line": line_of(&title, lang, today)}),
        ));
    }
    for sub in subagents {
        out.push((
            sub.started,
            json!({"id": sub.id, "kind": "subagent", "agent": agent, "started": sub.started,
                   "line": line_of(&sub.title, lang, today)}),
        ));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().map(|(_, v)| v).collect()
}

/// Sub-agents at work found by the last read of each conversation: (agent, thread) → (how many, when read).
type Seen = HashMap<(String, String), (usize, f64)>;
static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Default::default);

/// What a conversation's read found (`count` sub-agents at work).
pub fn saw(agent: &str, thread: &str, count: usize, now: f64) {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if count == 0 {
        seen.remove(&(agent.to_string(), thread.to_string()));
    } else {
        seen.insert((agent.to_string(), thread.to_string()), (count, now));
    }
}

/// Sub-agents of `agent` at work, as its conversations' last reads found them (two hours at most).
pub fn seen_subagents(agent: &str, now: f64) -> usize {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.retain(|_, (_, at)| now - *at < SUBAGENT_MAX);
    seen.iter().filter(|((a, _), _)| a == agent).map(|(_, (n, _))| n).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: &str, content: &str, at: f64, tool: Option<&str>) -> Row {
        Row {
            row: 0,
            order: 0,
            uid: None,
            role: role.into(),
            content: json!(content),
            tool_calls: None,
            tool_call_id: None,
            tool_name: tool.map(str::to_string),
            timestamp: at,
            display_kind: None,
            reasoning: None,
            shown: true,
            summary: false,
        }
    }

    const DISPATCH: &str = r#"{"status": "dispatched", "mode": "background", "count": 1, "delegation_id": "deleg_ab12", "goals": ["Compare les trois devis de toiture"]}"#;

    #[test]
    fn a_sub_agent_works_until_its_report_comes() {
        let mut rows = vec![
            row("user", "Compare les devis", 10.0, None),
            row("tool", DISPATCH, 11.0, Some("delegate_task")),
            row("assistant", "Je lance la comparaison.", 12.0, None),
        ];
        let found = subagents(&rows, 100.0);
        assert_eq!(found, vec![Subagent { id: "deleg_ab12".into(), title: "Compare les trois devis de toiture".into(), started: 11.0 }]);
        // another call's result, a synchronous one, a non-JSON one: nothing
        rows.push(row("tool", r#"{"status": "completed", "results": []}"#, 13.0, Some("delegate_task")));
        rows.push(row("tool", r#"{"status": "dispatched", "delegation_id": "x"}"#, 13.5, Some("web_search")));
        rows.push(row("tool", "plain words", 14.0, Some("delegate_task")));
        assert_eq!(subagents(&rows, 100.0).len(), 1);
        // its report: over
        rows.push(row("user", "[ASYNC DELEGATION COMPLETE — deleg_ab12]\n\nDone.", 50.0, None));
        assert!(subagents(&rows, 100.0).is_empty());
    }

    #[test]
    fn a_report_without_id_closes_what_came_before_and_old_ones_are_over() {
        let rows = vec![
            row("tool", DISPATCH, 11.0, None),
            row("user", "[ASYNC DELEGATION RESULT] trois vestes", 20.0, None),
            row("tool", &DISPATCH.replace("deleg_ab12", "deleg_cd34"), 30.0, None),
        ];
        let found = subagents(&rows, 100.0);
        assert_eq!(found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["deleg_cd34"]);
        assert!(subagents(&rows, 30.0 + SUBAGENT_MAX + 1.0).is_empty());
    }

    /// 05/12: two sub-agents finishing together report in one row behind Hermes' batch header: both are over.
    #[test]
    fn a_batch_of_reports_closes_each_sub_agent_it_names() {
        let batch = "[IMPORTANT: 2 background subagent delegations completed for this session. Treat these results as one \
            completion batch and send at most one consolidated user-facing response.]\n\n\
            [ASYNC DELEGATION COMPLETE — deleg_ab12]\n--- RESULT ---\nDevis A : 9 800 €\n\n\
            [ASYNC DELEGATION COMPLETE — deleg_cd34]\n--- RESULT ---\nDevis B : 11 200 €";
        let mut rows = vec![
            row("tool", DISPATCH, 11.0, None),
            row("tool", &DISPATCH.replace("deleg_ab12", "deleg_cd34"), 12.0, None),
            row("tool", &DISPATCH.replace("deleg_ab12", "deleg_ef56"), 13.0, None),
        ];
        assert_eq!(subagents(&rows, 100.0).len(), 3);
        rows.push(row("user", batch, 50.0, None));
        let found = subagents(&rows, 100.0);
        assert_eq!(found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["deleg_ef56"]);
        // as Hermes records it for an API conversation: its kind, the header the same
        rows.pop();
        let mut kept = row("user", batch, 50.0, None);
        kept.display_kind = Some(crate::hermes_rows::DELEGATION_KIND.into());
        rows.push(kept);
        assert_eq!(subagents(&rows, 100.0).len(), 1);
    }

    #[test]
    fn titles_on_one_line_cut_at_a_word() {
        assert_eq!(title_of("  Trier\nles mails"), "Trier");
        let long = "Comparer les offres de mutuelle des cinq grandes compagnies pour une famille de quatre avec deux enfants";
        let t = title_of(long);
        assert!(t.ends_with('…') && t.chars().count() <= TITLE_CHARS && long.starts_with(t.trim_end_matches('…')));
    }

    fn day() -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
    }

    #[test]
    fn the_subject_of_a_work_in_plain_words_on_one_short_line() {
        let l = |t: &str, lang: &str| line_of(t, lang, day());
        assert_eq!(l("Comparer les mutuelles", "fr").as_deref(), Some("Comparer les mutuelles…"));
        assert_eq!(l("Analyse tes dépenses de novembre.", "fr").as_deref(), Some("Analyse tes dépenses de novembre…"));
        assert_eq!(l("Compare health insurers", "en").as_deref(), Some("Compare health insurers…"));
        assert_eq!(l("Krankenkassen vergleichen", "de").as_deref(), Some("Krankenkassen vergleichen…"));
        assert_eq!(l("Comparar seguros médicos", "es").as_deref(), Some("Comparar seguros médicos…"));
        assert_eq!(l("Zorgverzekeringen vergelijken", "nl").as_deref(), Some("Zorgverzekeringen vergelijken…"));
        // the first line only, dates as people say them, no id nor path
        assert_eq!(l("Rappels du 2026-12-05\ndétails", "fr").as_deref(), Some("Rappels de demain…"));
        assert_eq!(l("Trier les mails (id 98765432)", "fr").as_deref(), Some("Trier les mails…"));
        // machine words only: nothing (the usual « Je réfléchis… »)
        assert_eq!(l("run notebook_fill on /home/x/data.json", "en"), None);
        assert_eq!(l("", "fr"), None);
        // cut on a word
        let long = l("Comparer les offres de mutuelle des cinq grandes compagnies pour une famille de quatre", "fr").unwrap();
        assert!(long.ends_with('…') && long.chars().count() <= LINE_CHARS + 1 && !long.contains("quatre"), "{long}");
        // in the page's entries
        let e = entries(&[job("running", json!({}))], &[], "vie", "fr", day(), 400.0);
        assert_eq!(e[0]["line"], "Comparer les mutuelles…");
    }

    fn job(state: &str, extra: Value) -> Dict {
        let mut j = json!({"id": "t1", "kind": "task", "agent": "vie", "title": "Comparer les mutuelles", "state": state,
                           "created": 100.0, "started": 110.0, "session_id": "api_task"});
        if let (Value::Object(m), Value::Object(e)) = (&mut j, extra) {
            m.extend(e);
        }
        j.as_object().cloned().unwrap()
    }

    #[test]
    fn a_task_at_work_until_its_message_is_written() {
        let running = job("running", json!({}));
        let e = entries(&[running], &[], "vie", "fr", day(), 400.0);
        assert_eq!(e.len(), 1);
        assert_eq!((e[0]["kind"].as_str(), e[0]["agent"].as_str()), (Some("task"), Some("vie")));
        assert_eq!(e[0]["started"], 110.0);
        // over, its message not written yet: still at work; written: no more
        let over = job("done", json!({"finished": 300.0}));
        assert_eq!(entries(std::slice::from_ref(&over), &[], "vie", "fr", day(), 400.0).len(), 1);
        assert!(entries(&[over], &[], "vie", "fr", day(), 300.0 + crate::jobs::LINE_HANDBACK_MAX + 1.0).is_empty());
        let told = job("done", json!({"finished": 300.0, "handed_back": {"by_agent": true}}));
        assert!(entries(&[told], &[], "vie", "fr", day(), 400.0).is_empty());
        // over without a result (it failed, the person's stop): no more either
        let failed = job("failed", json!({"finished": 300.0}));
        let stopped = job("done", json!({"finished": 300.0, "reason": "stopped"}));
        assert!(entries(&[failed, stopped], &[], "vie", "fr", day(), 400.0).is_empty());
        // waiting its turn (room): at work
        assert_eq!(entries(&[job("paused", json!({"reason": "memory"}))], &[], "vie", "fr", day(), 400.0).len(), 1);
        assert!(e[0].get("title").is_none(), "no raw title on the wire");
    }

    /// Review 04/12: a wait without an end never keeps the line spinning: the credit (a pack, the next month) never;
    /// room only until the person is told it goes once there is room (`WAIT_TOLD_AFTER`); a move while it lasts.
    #[test]
    fn a_long_wait_does_not_keep_the_line_spinning() {
        let at = |extra: Value, now: f64| entries(&[job("paused", extra)], &[], "vie", "fr", day(), now).len();
        assert_eq!(at(json!({"reason": "credit"}), 400.0), 0, "the credit's wait has no end");
        assert_eq!(at(json!({"reason": "space", "waiting_since": 300.0}), 400.0), 1, "a short wait for room");
        assert_eq!(at(json!({"reason": "memory", "waiting_since": 300.0, "wait_told": true}), 400.0), 0, "told: no more");
        assert_eq!(at(json!({"reason": "memory", "waiting_since": 300.0}), 300.0 + crate::jobs::WAIT_TOLD_AFTER + 1.0), 0);
        assert_eq!(at(json!({"reason": "moving"}), 400.0 + 86_400.0), 1, "a move");
        assert_eq!(at(json!({"reason": "budget"}), 400.0), 0, "waits for the person");
    }

    #[test]
    fn sub_agents_after_tasks_oldest_first_and_counted_for_the_home() {
        let sub = Subagent { id: "deleg_1".into(), title: "Lire".into(), started: 50.0 };
        let e = entries(&[job("running", json!({}))], &[sub], "vie", "fr", day(), 400.0);
        assert_eq!(e[0]["kind"], "subagent");
        assert_eq!(e[1]["kind"], "task");
        saw("bgtest", "t_a", 2, 1000.0);
        saw("bgtest", "t_b", 1, 1000.0);
        assert_eq!(seen_subagents("bgtest", 1001.0), 3);
        saw("bgtest", "t_a", 0, 1002.0);
        assert_eq!(seen_subagents("bgtest", 1003.0), 1);
        assert_eq!(seen_subagents("bgtest", 1000.0 + SUBAGENT_MAX + 1.0), 0);
    }
}
