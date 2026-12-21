//! Optional end-of-turn action. Numbers exist only in this request, and only
//! refer to recent visible messages in this session.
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
    ids: Vec<String>,
    session: String,
    locations: Vec<store::Location>,
    note: String,
}

// Do not replay internal client identifiers to the model.
fn remove_marker(content: &mut Value) {
    match content {
        Value::Array(parts) => {
            for part in parts {
                if let Some(s) = part.get_mut("text") {
                    remove_marker(s)
                }
            }
        }
        Value::String(s) if s.contains("<!--bip:quote ") => {
            static MARKER: std::sync::LazyLock<regex::Regex> =
                std::sync::LazyLock::new(|| regex::Regex::new(r"<!--bip:quote [a-zA-Z0-9_-]{8,64}-->\n?").unwrap());
            *s = MARKER.replace_all(s, "").into_owned();
        }
        _ => {}
    }
}

fn prefix(content: &mut Value, note: &str) {
    match content {
        Value::String(s) => {
            // Keep the bridge's clock as the first line, including on replay.
            let at = s.strip_prefix("<!--bip:now ").and_then(|_| s.find("-->\n")).map_or(0, |i| i + 4);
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
                ids: vec![crate::rooms::item_id(turn.cause)],
                session: session.to_owned(),
                locations: Vec::new(),
                note: String::new(),
            });
        }
        let t = store::current(&state, agent, session).await?;
        let mut ids = Vec::new();
        let mut locations = Vec::new();
        for m in history
            .iter()
            .rev()
            .take(32)
            .filter(|m| {
                m.session_id == session
                    && !m.is_summary
                    && m.message_uid.is_some()
                    && (m.role == "user"
                        && m.content.as_deref().and_then(crate::threads::timeline::person_text).is_some()
                        || m.role == "assistant"
                            && m.tool_calls.is_none()
                            && m.content.as_ref().is_some_and(|s| !s.trim().is_empty()))
            })
            .take(6)
        {
            ids.push(format!("m_{}", m.message_uid.as_ref()?));
            locations.push(store::Location {
                row: m.id,
                person: m.role == "user",
                voice: m.content.as_ref().is_some_and(|s| s.contains("<!--bip:voice-->")),
                at: m.timestamp,
            });
        }
        ids.reverse();
        locations.reverse();
        ids.push(format!("m_{uid}"));
        let mut notes = Vec::new();
        if let Some(client) = words.split("<!--bip:quote ").nth(1).and_then(|v| v.split("-->").next()) {
            if let Some(note) = store::note_for(&state, &t, client, &ids).await {
                notes.push(note)
            }
        }
        if let Ok(Some(note)) = store::pending(&state, &t, &ids).await {
            notes.push(note)
        }
        let current = store::Location {
            row,
            person: true,
            voice: words.contains("<!--bip:voice-->"),
            at: crate::py::time_time(),
        };
        store::remember(&state, &t, session, ids.last()?, &current).await.ok()?;
        Some(Self { state, thread: Some(t), ids, session: session.to_owned(), locations, note: notes.join("\n") })
    }

    pub fn install(&self, tools: &mut ResolvedToolset) {
        let s = json!({"type":"function","function":{"name":TOOL,
            "description":"End turn. Quote by number or react to latest user. Emoji only for warmth or instead of words. Never approve.",
            "parameters":{"type":"object","properties":{"quote":{"type":"integer"},"emoji":{"type":"string"},"text":{"type":"string"}}}}});
        tools.direct_schemas.push(s.clone());
        tools.expanded_schemas.push(s);
        tools.all_names.insert(TOOL.into());
    }

    pub fn mark(&self, m: &StoredMessage, content: &mut Value) {
        if m.role == "user" {
            remove_marker(content)
        }
        if let Some(n) = m
            .message_uid
            .as_ref()
            .and_then(|u| self.ids.iter().position(|id| id.strip_prefix("m_") == Some(u.as_str())))
        {
            prefix(content, &format!("[{}] ", n + 1));
        }
    }

    pub fn prompt(&self, user: &mut Value) {
        remove_marker(user);
        prefix(
            user,
            &format!(
                "{}[{}] ",
                if self.note.is_empty() { String::new() } else { format!("{}\n", self.note) },
                self.ids.len()
            ),
        );
    }

    pub async fn publish(&self, args: &Value, reply: Option<&str>) -> Option<Value> {
        let quote = args["quote"].as_u64().and_then(|v| v.checked_sub(1)).and_then(|n| self.ids.get(n as usize));
        let emoji = args["emoji"].as_str().filter(|s| store::emoji(s));
        let target = self.ids.last()?;
        if let Some(t) = &self.thread {
            if let (Some(q), Some(uid)) = (quote, reply) {
                if let Some(location) = self.ids.iter().position(|id| id == q).and_then(|i| self.locations.get(i)) {
                    let _ = store::remember(&self.state, t, &self.session, q, location).await;
                }
                let _ = store::link(&self.state, t, &format!("m_{uid}"), q).await;
            }
            if let Some(s) = emoji {
                let (_, first) = store::set(&self.state, t, target, &format!("agent:{}", t.agent), s).await.ok()?;
                if first && reply.is_none() {
                    store::notify(&self.state, &t.agent, &t.id, target).await;
                }
            }
        }
        Some(json!({"quote":quote.is_some(),"emoji":emoji}))
    }
}
