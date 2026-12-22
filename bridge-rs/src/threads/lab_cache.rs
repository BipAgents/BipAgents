//! One bounded, private projection per thread, owned by this bridge instance.
//! No request, cursor, file bytes or authorization decision is memoized.
use super::{lab, lab_clock::Stamp, timeline::Item, Segment, Thread, Threads};
use crate::{app::AppState, config::AgentConfig};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
pub(super) struct Cache(Mutex<VecDeque<Arc<View>>>);

pub(super) struct View {
    thread: Thread,
    config: Weak<crate::config::Config>,
    stamp: Stamp,
    pub language: String,
    documents: Vec<(super::DocumentPath, u64)>,
    at: i64,
    pub segments: Vec<Segment>,
    pub items: Vec<Item>,
    pub window: Option<Arc<lab::Window>>,
}

impl Cache {
    pub fn find(&self, threads: &Threads, thread: &Thread, stamp: &Stamp) -> Option<Arc<View>> {
        let config = threads.config.get();
        let cache = self.0.lock().ok()?;
        let view = cache.iter().find(|v| v.thread == *thread && &v.stamp == stamp)?;
        Arc::ptr_eq(&view.config.upgrade()?, &config).then(|| view.clone())
    }

    pub fn remember(&self, view: View) {
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|v| v.thread.id != view.thread.id || v.thread.agent != view.thread.agent);
        if cache.len() >= 32 {
            cache.pop_front();
        }
        cache.push_back(Arc::new(view));
    }

    pub fn forget(&self, thread: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|v| v.thread.id != thread);
    }

    pub fn forget_agent(&self, agent: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|v| v.thread.agent != agent);
    }
}

pub(super) fn idle(p: &Value) -> bool {
    p["run"].is_null() && otherwise_idle(p)
}

pub(super) fn otherwise_idle(p: &Value) -> bool {
    p["tasks"] == 0
        && p["queue"]["running"].is_null()
        && p["queue"]["paused"] != true
        && !p["queue"]["items"].as_array().is_some_and(|items| !items.is_empty())
        && ["background", "approvals", "questions"].iter().all(|k| p[*k].as_array().is_some_and(Vec::is_empty))
}

impl View {
    pub fn candidate(
        threads: &Threads,
        agent: &AgentConfig,
        thread: &Thread,
        stamp: &Stamp,
        segments: &[Segment],
        items: &[Item],
        language: Option<String>,
    ) -> Option<Self> {
        let language = language?;
        if !stamp.reusable() || segments.is_empty() || segments.len() > 32 || items.len() > 256 {
            return None;
        }
        // Exclude provisional sends (lost/expiry deadlines), non-message
        // decorations and large histories. Never keep raw images or tool output.
        let mut bytes = 0;
        for item in items {
            if item.kind() != "message" || item.body.contains_key("sending") {
                return None;
            }
            bytes += serde_json::to_vec(&item.body).ok()?.len();
            if bytes > 256 * 1024 {
                return None;
            }
        }
        let documents = super::document_paths(agent, items)
            .into_iter()
            .map(|(i, n, path)| Some((path, items[i].body["attachments"][n]["size"].as_u64()?)))
            .collect::<Option<_>>()?;
        Some(Self {
            thread: thread.clone(),
            config: Arc::downgrade(&threads.config.get()),
            stamp: stamp.clone(),
            language,
            documents,
            at: crate::store::utcnow().timestamp(),
            segments: segments.to_vec(),
            items: items.to_vec(),
            window: None,
        })
    }

    // Dependencies outside the SQLite clocks must be observed again. A new
    // approval, Live call, task, file-size change or queue transition is a miss.
    pub async fn current(&self, state: &AppState, threads: &Threads, agent: &AgentConfig) -> bool {
        let name = &agent.name;
        let config = state.config();
        if !lab::scope(state, agent, &self.thread)
            || crate::agent_shares::is_shared_with_me(&config, name)
            || !state.hub.pending_approvals(Some(name)).is_empty()
            || !state.hub.pending_questions(name).is_empty()
        {
            return false;
        }
        let Some(tip) = self.segments.last() else { return false };
        let queue = crate::msg_queue::queues_of(state).get(name);
        if !queue.items.is_empty() || state.hub.session_run(name, &tip.session_id).is_some() {
            return false;
        }
        if let Some(window) = &self.window {
            if window.pending()["queue"] != json!(queue.snapshot_of(name, &tip.session_id)) {
                return false;
            }
        }
        let sessions: Vec<_> = self.segments.iter().map(|s| s.session_id.clone()).collect();
        let here: HashSet<_> = sessions.iter().map(String::as_str).collect();
        if !crate::card_place::cards_in(state, name, &here, true).is_empty() {
            return false;
        }
        let files = self.documents.clone();
        let owner = agent.clone();
        let language = self.language.clone();
        let external = tokio::task::spawn_blocking(move || {
            crate::handback::language_of(&config, &owner) == language
                && crate::jobs::launched_all(&config, &owner.name, &sessions, true).is_empty()
                && files.iter().all(|(path, size)| path.size(&config, &owner.name) == Some(*size))
        });
        // An owner-only follow-up can appear without advancing either SQLite clock.
        let local = Some((self.thread.kind == "main", self.language.clone()));
        let kept = threads.kept(agent, &self.segments, local).await;
        external.await.unwrap_or(false) && kept.is_ok_and(|rows| rows.is_empty())
    }

    pub fn for_zone(&self, zone: &str) -> Option<Arc<lab::Window>> {
        let window = self.window.as_ref().filter(|w| w.zone == zone)?;
        // Page::replaced ages out old client IDs even in an idle database.
        let now = crate::store::utcnow().timestamp();
        let recent = |item: &Item, t: i64| item.at >= t as f64 - super::timeline::REPLACED_SECONDS;
        if self.items.iter().any(|i| recent(i, now) != recent(i, self.at)) {
            return None;
        }
        Some(window.clone())
    }
}
