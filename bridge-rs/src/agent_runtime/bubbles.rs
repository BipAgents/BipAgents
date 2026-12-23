//! Optional end-of-turn action. The person's messages of this session carry a number the model can quote: their row's,
//! so a message reads the same at each turn and stays in the provider's cache (22/12: numbers counted from the end sent
//! the last six back changed, with the tool results between them). The agent's own have none: it would copy it.
use super::{state_db::StoredMessage, tools::ResolvedToolset};
use crate::{
    app::AppState,
    config::AgentConfig,
    threads::{bubbles as store, Thread},
};
use serde_json::{json, Value};

pub(super) const TOOL: &str = "respond";

pub(super) struct Context {
    state: AppState,
    thread: Option<Thread>,
    /// The person's messages, the current one last.
    marks: Vec<Mark>,
    session: String,
    note: String,
    /// Its app shows a reaction (`REACTS`, a room settles it itself): else an emoji alone is the answer's words.
    pub reacts: bool,
}

struct Mark {
    id: String,
    location: store::Location,
}

/// On a message whose app draws reactions (threads/send.rs `reply_react`), kept with its row; never read by the model.
pub(crate) const REACTS: &str = "<!--bip:reacts-->";

// Do not replay internal client identifiers to the model.
pub(super) fn remove_marker(content: &mut Value) {
    match content {
        Value::Array(parts) => {
            for part in parts {
                if let Some(s) = part.get_mut("text") {
                    remove_marker(s)
                }
            }
        }
        Value::String(s) if s.contains("<!--bip:quote ") || s.contains(REACTS) => {
            static MARKER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                regex::Regex::new(r"<!--bip:(?:quote [a-zA-Z0-9_-]{8,64}|reacts)-->\n?").unwrap()
            });
            *s = MARKER.replace_all(s, "").into_owned();
        }
        _ => {}
    }
}

fn prefix(content: &mut Value, note: &str) {
    match content {
        Value::String(s) => {
            // Keep the bridge's clock as the first line, including on replay. Its last note, on every message
            // (spoken.rs), stays before the number, which is right before the words.
            let clock = s.strip_prefix("<!--bip:now ").and_then(|_| s.find("-->\n")).map_or(0, |i| i + 4);
            let last = crate::spoken::REMINDER;
            let at = s.find(last).map(|i| i + last.len()).filter(|i| clock > 0 && s[*i..].starts_with('\n')).map_or(clock, |i| i + 1);
            s.insert_str(at, note);
        }
        Value::Array(a) => {
            if let Some(text) = a.first_mut().and_then(|part| part.get_mut("text")) {
                prefix(text, note);
            } else {
                a.insert(0, json!({"type":"text","text":note}));
            }
        }
        _ => {}
    }
}

pub(super) struct Input<'a> {
    pub agent: &'a AgentConfig,
    pub session: &'a str,
    pub history: &'a [StoredMessage],
    pub words: &'a str,
    pub uid: &'a str,
    pub row: i64,
    pub instructions: Option<&'a str>,
}

impl Context {
    pub async fn new(state: AppState, input: Input<'_>) -> Option<Self> {
        let Input { agent, session, history, words, uid, row, instructions } = input;
        if let Some(rules) = instructions.filter(|s| s.starts_with("You are in a group discussion")) {
            let id = rules.split("salons/").nth(1)?.split('/').next()?;
            let room = crate::rooms::load(&state.config(), id)?;
            let turn = room.current.as_ref()?;
            if turn.agent != agent.name
                || turn.hop != 0
                || turn.cause == 0
                || room.sessions.get(&agent.name).map(String::as_str) != Some(session)
            {
                return None;
            }
            return Some(Self {
                state,
                thread: None,
                marks: Vec::new(),
                session: session.to_owned(),
                note: String::new(),
                reacts: true,
            });
        }
        let t = store::current(&state, agent, session).await?;
        let mark = |id: &str, row: i64, words: &str, at: f64| Mark {
            id: format!("m_{id}"),
            location: store::Location { row, person: true, voice: words.contains("<!--bip:voice-->"), at },
        };
        let mut marks: Vec<Mark> = history
            .iter()
            .filter(|m| m.role == "user" && m.session_id == session && !m.is_summary)
            .filter_map(|m| {
                let (id, words) = (m.message_uid.as_deref()?, m.content.as_deref()?);
                crate::threads::timeline::person_text(words)?;
                Some(mark(id, m.id, words, m.timestamp))
            })
            .collect();
        marks.push(mark(uid, row, words, crate::py::time_time()));
        let refs: Vec<(String, i64)> = marks.iter().map(|m| (m.id.clone(), m.location.row)).collect();
        let mut notes = Vec::new();
        if let Some(client) = words.split("<!--bip:quote ").nth(1).and_then(|v| v.split("-->").next()) {
            if let Some(note) = store::note_for(&state, &t, client, &refs).await {
                notes.push(note)
            }
        }
        if let Ok(Some(note)) = store::pending(&state, &t, &refs).await {
            notes.push(note)
        }
        let current = marks.last()?;
        store::remember(&state, &t, session, &current.id, &current.location).await.ok()?;
        Some(Self {
            state,
            thread: Some(t),
            marks,
            session: session.to_owned(),
            note: notes.join("\n"),
            reacts: words.contains(REACTS),
        })
    }

    pub fn install(&self, tools: &mut ResolvedToolset) {
        // a room's only quotable message is the one it answers: nothing to number
        let (quote, how) = if self.thread.is_some() { ("integer", "Quote by number") } else { ("boolean", "Quote") };
        let s = json!({"type":"function","function":{"name":TOOL,
            "description":format!("End turn. {how} or react to latest user. Emoji only for warmth or instead of words. Never approve."),
            "parameters":{"type":"object","properties":{"quote":{"type":quote},"emoji":{"type":"string"},"text":{"type":"string"}}}}});
        tools.direct_schemas.push(s.clone());
        tools.expanded_schemas.push(s);
        tools.all_names.insert(TOOL.into());
    }

    pub fn mark(&self, m: &StoredMessage, content: &mut Value) {
        if self.marks.iter().any(|mark| mark.location.row == m.id) {
            prefix(content, &format!("[{}] ", m.id));
        }
    }

    pub fn prompt(&self, user: &mut Value) {
        let Some(current) = self.marks.last() else { return };
        let note = if self.note.is_empty() { String::new() } else { format!("{}\n", self.note) };
        prefix(user, &format!("{note}[{}] ", current.location.row));
    }

    pub async fn publish(&self, args: &Value, reply: Option<&str>) -> Option<Value> {
        let emoji = args["emoji"].as_str().filter(|s| store::emoji(s));
        let Some(t) = &self.thread else { return Some(json!({"quote":args["quote"] == true,"emoji":emoji})) };
        let quote = args["quote"].as_i64().and_then(|n| self.marks.iter().find(|m| m.location.row == n));
        if let (Some(q), Some(uid)) = (quote, reply) {
            let _ = store::remember(&self.state, t, &self.session, &q.id, &q.location).await;
            let _ = store::link(&self.state, t, &format!("m_{uid}"), &q.id).await;
        }
        if let Some(s) = emoji {
            let target = &self.marks.last()?.id;
            let (_, first) = store::set(&self.state, t, target, &format!("agent:{}", t.agent), s).await.ok()?;
            if first && reply.is_none() {
                store::notify(&self.state, &t.agent, &t.id, target).await;
            }
        }
        Some(json!({"quote":quote.is_some(),"emoji":emoji}))
    }
}
