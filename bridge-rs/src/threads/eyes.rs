//! The Bip's 👀 on a message sent while it works (Alex 21/12: « ok for 👀 when I add a message while it works »), for an
//! app that draws reactions, instead of the sentence said at once (instant_reply.rs, which an older app keeps). No model
//! call, no hidden note for the agent.
//!
//! The app says so with each message it sends (`reply_react: 1`, as on its reads): the message then has the 👀 or the
//! sentence, never both, whichever app shows it.
//!
//! **Never kept as a reaction.** It is a sign of work: added to the owner's own page as it is served, on the messages the
//! agent has in hand right now (`AgentQueue::with_eyes`: steered into a turn going on, waiting behind one, or the turn
//! that took them after waiting), in whatever form they have (`s_…`, then the stored row). The turn over, whatever its
//! end, or the bridge restarted: nothing says so any more, and nothing is left to clean. So it is no bubble sign: never
//! pushed, searched, exported, told to the model, nor in a shared page. The agent's own sign on the message takes its
//! place, the person's stays beside it. Rooms do the same from their own turns (rooms.rs `Turn::takes`).

use serde_json::{json, Value};

use super::timeline::Item;
use crate::app::AppState;
use crate::config::Config;

pub(super) const EYES: &str = "👀";

/// The 👀 of `agent` first among an item's signs, unless it reacted itself.
pub(crate) fn show(config: &Config, agent: &str, item: &mut Item) {
    let author = format!("agent:{agent}");
    let signs = item.body.entry("reactions").or_insert_with(|| json!([]));
    if let Some(signs) = signs.as_array_mut().filter(|s| s.iter().all(|r| r["author"] != author.as_str())) {
        signs.insert(0, super::bubbles::sign(config, &author, EYES));
    }
}

/// The 👀 on the page's messages the agent has in hand. Call it with the owner's own page only, its signs decorated.
pub(super) fn put(state: &AppState, agent: &str, tip: &str, items: &mut [Item]) {
    let live = state.hub.session_runs(agent, tip);
    let ids = crate::msg_queue::queues_of(state).get(agent).with_eyes(tip, &live);
    if ids.is_empty() {
        return;
    }
    let config = state.config();
    let holds = |v: &Value| v.as_str().is_some_and(|c| ids.iter().any(|id| id == c));
    for item in items.iter_mut().filter(|i| i.body.get("role") == Some(&json!("person"))) {
        // a stored row can hold several messages the turn read at once (`joined`)
        let joined = item.body.get("joined").and_then(Value::as_array).is_some_and(|j| j.iter().any(holds));
        if joined || item.body.get("client_id").is_some_and(holds) {
            show(&config, agent, item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_own_sign_takes_the_place_and_the_persons_stays() {
        let config = Config::with_key("k");
        let item = |signs: Value| {
            let body = json!({"kind": "message", "role": "person", "reactions": signs}).as_object().cloned().unwrap();
            Item { id: "m_1".into(), pos: (0, 1, 0), at: 1.0, turn: String::new(), segment: String::new(), row: 0, body }
        };
        let mut waiting = item(json!([{"author": "person", "name": "Moi", "emoji": "👍"}]));
        show(&config, "vie", &mut waiting);
        assert_eq!(waiting.body["reactions"][0], json!({"author": "agent:vie", "name": "vie", "emoji": EYES}));
        assert_eq!(waiting.body["reactions"][1]["emoji"], "👍");
        let own = json!([{"author": "agent:vie", "name": "Vie", "emoji": "❤️"}]);
        let mut answered = item(own.clone());
        show(&config, "vie", &mut answered);
        assert_eq!(answered.body["reactions"], own);
    }
}
