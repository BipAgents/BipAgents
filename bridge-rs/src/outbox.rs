//! The Boîte's messages (`outbox` table): stored, their audio pre-synthesized (background priority, so a Live is
//! never delayed), then pushed (`MESSAGE`) to the agent's devices. The bridge's own producers hand them in:
//! background turns, routines' reports, imports, the credit's and the mail rules' notes, a space's files.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::{BoxFuture, Shared};
use futures::FutureExt;
use serde_json::Value;
use tokio::task::{AbortHandle, JoinHandle};

use crate::config::{AgentConfig, SharedConfig};
use crate::media::extract_media;
use crate::notifications::BoiteFrom;
use crate::push::pyx;
use crate::push::notices::{Notice, Pointer};
use crate::push::{Event, PushService};
use crate::store::{NewOutbox, Row, Store};
use crate::tts::{SynthOptions, TtsService, BACKGROUND};

/// Whether a `MEDIA:` path is an audio file (by its extension).
fn is_audio(path: &str) -> bool {
    crate::media::content_type_of(path).is_some_and(|t| t.starts_with("audio/"))
}

/// The paths of a stored message's attachments (its `attachments` column, a JSON list of `{path, …}`).
fn attachment_paths(item: &Row) -> Vec<String> {
    let Some(Value::Array(list)) = item.get("attachments").and_then(Value::as_str).and_then(|a| serde_json::from_str(a).ok())
    else {
        return Vec::new();
    };
    list.iter().filter_map(|a| a.get("path").and_then(Value::as_str).map(str::to_string)).collect()
}

/// A message's audio being made (`ensure_audio`): the mp3's path once done, None when it failed. Clones await the
/// same work; it goes on when every waiter gave up.
pub type AudioTask = Shared<BoxFuture<'static, Option<String>>>;

/// A message for the Boîte. `id`: the producer's key, stored once (a second one with the same id is dropped).
#[derive(Debug, Clone, Default)]
pub struct BoiteMessage {
    pub id: Option<String>,
    pub text: String,
    pub title: Option<String>,
    pub session_id: Option<String>,
    /// Files given besides the text's `MEDIA:` lines (paths as the agent sees them).
    pub files: Vec<String>,
    /// Pushed at the system's urgent level (a watcher's URGENT message: push_runs/notices.rs `Message`).
    pub urgent: bool,
}

impl BoiteMessage {
    pub fn new(text: impl Into<String>) -> Self {
        BoiteMessage { text: text.into(), ..Default::default() }
    }
}

/// Stores messages, synthesizes their audio and sends the push.
pub struct OutboxService {
    pub config: SharedConfig,
    pub store: Store,
    pub tts: Arc<TtsService>,
    pub push: Arc<PushService>,
    audio_tasks: Mutex<HashMap<String, (AudioTask, AbortHandle)>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    closing: tokio::sync::watch::Sender<bool>,
    /// The hidden spoken version of a message just stored (spoken.rs), read for its audio instead of its words; never
    /// stored with it (its text is what the person reads). A reading made again later reads the words.
    spoken: Mutex<HashMap<String, String>>,
}

impl OutboxService {
    pub fn new(config: SharedConfig, store: Store, tts: Arc<TtsService>, push: Arc<PushService>) -> Self {
        OutboxService {
            config,
            store,
            tts,
            push,
            audio_tasks: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Vec::new()),
            closing: tokio::sync::watch::Sender::new(false),
            spoken: Mutex::new(HashMap::new()),
        }
    }

    pub fn audio_file(&self, item_id: &str) -> String {
        crate::py::join(&self.config.get().outbox.audio_dir, &format!("{item_id}.mp3"))
    }

    pub(crate) fn prepare(&self, message: &BoiteMessage) -> Option<(String, Option<String>, Option<String>)> {
        let (text, said) = crate::spoken::split(pyx::strip(&message.text));
        let (spoken, media_paths) = extract_media(&text);
        if spoken.is_empty() && media_paths.is_empty() {
            return None;
        }
        // The files the apps show are the message's attachments (2026-11-03: items, no `MEDIA:` line left in its
        // text; `offset` keeps a page's place in it), and those `files` the sender gives. Its own audio (a podcast,
        // whatever its format) is one of them, a file the app plays: the message's audio (`audio_path`, « Écouter »)
        // is only ever the reading of its words, and none is made when it brings its own (`ensure_audio`). Until 9/11
        // an mp3 the bridge served became that audio, so the apps drew a podcast as the reading's « Écouter ».
        let (mut text, mut files) = crate::threads::timeline::visible(&text, "", 0);
        for path in &message.files {
            if !files.iter().any(|f| f["path"] == path.as_str()) {
                files.push(crate::threads::timeline::file_attachment(path, None));
            }
        }
        // a page of the bridge that isn't here (a name the model made up): never offered, it would open on a 404
        let config = self.config.get();
        files.retain(|f| !f["path"].as_str().is_some_and(|p| crate::pages::missing(&config, p)));
        if text.is_empty() && files.is_empty() {
            return None;
        }
        for file in files.iter_mut() {
            file.as_object_mut().map(|f| f.remove("id"));
        }
        if text.is_empty() && files.iter().all(|f| f["kind"] == "audio") {
            text = "🎧".into();
        }
        let attachments = (!files.is_empty()).then(|| Value::Array(files).to_string());
        Some((text, attachments, said))
    }

    pub(crate) fn keep_spoken(&self, item: &Row, said: Option<String>) {
        if let Some(said) = said {
            let mut kept = self.spoken.lock().unwrap_or_else(|e| e.into_inner());
            if kept.len() >= 64 {
                kept.clear(); // read within seconds of being stored: a few at most wait
            }
            kept.insert(crate::py::py_str(&item["id"]), said);
        }
    }

    /// Stores a message and pushes it (`notify=false`: stored silently, still in the Boîte).
    pub async fn ingest(
        self: &Arc<Self>,
        agent: &AgentConfig,
        message: BoiteMessage,
        notify: bool,
    ) -> anyhow::Result<Option<Row>> {
        let Some((text, attachments, said)) = self.prepare(&message) else { return Ok(None) };
        let id = crate::py::uuid4_hex();
        let key = message.id.as_deref().unwrap_or("");
        let mut event = self.event(agent, &id, &text, message.session_id.as_deref(), key, message.urgent);
        event.quiet = !notify;
        let pointer = self.push.resolve_pointer(&mut event).await;
        event.at = Some(crate::store::outbox_stamp());
        let prepared = self.push.prepare_for_storage(&event, &pointer, false);
        let row = prepared.row(&event, &pointer);
        let extra =
            NewOutbox { title: message.title, ntfy_id: message.id, session_id: message.session_id, attachments };
        let Some(item) = self.store.store_message(&agent.name, &text, extra, Some((&row, message.urgent))).await? else {
            return Ok(None);
        };
        self.keep_spoken(&item, said);
        tracing::info!(agent = %agent.name, %id, chars = pyx::len(&text), "outbox message stored");
        self.schedule(item.clone(), event, pointer, false);
        Ok(Some(item))
    }

    fn event(&self, agent: &AgentConfig, id: &str, text: &str, session: Option<&str>, key: &str, urgent: bool) -> Event {
        let body = if key.starts_with("daily:") {
            crate::plans::offers::daily::notice(&crate::handback::language_of(&self.config.get(), agent)).to_owned()
        } else {
            extract_media(text).0
        };
        let notice = Notice::Message {
            outbox_id: id.into(), text: body, session_id: session.map(str::to_owned), urgent,
        };
        let mut event = notice.event(&agent.name, &self.push.context(&agent.name)).expect("message event");
        event.from = Some(if key.starts_with("handback:") {
            BoiteFrom::Task
        } else if key.starts_with("hermes-session:") || key.starts_with("routine:") {
            BoiteFrom::Routine
        } else {
            BoiteFrom::Other
        });
        event.collapse = Some(format!("boite:{id}"));
        event
    }

    pub(crate) fn resume(self: &Arc<Self>) -> anyhow::Result<()> {
        let config = self.config.get();
        for item in self.store.pending_messages()? {
            let Some(agent) = config.agent(item["agent"].as_str()) else { continue };
            let event = self.event(
                agent, &crate::py::py_str(&item["id"]), item["text"].as_str().unwrap_or(""),
                item["session_id"].as_str(), item["ntfy_id"].as_str().unwrap_or(""), item["alert_urgent"] == 1,
            );
            let pointer = Pointer {
                n: crate::py::py_str(&item["notification"]),
                thread: item["thread_id"].as_str().map(str::to_owned),
                ..Default::default()
            };
            self.schedule(item, event, pointer, true);
        }
        Ok(())
    }

    fn schedule(self: &Arc<Self>, item: Row, event: Event, pointer: Pointer, replay: bool) {
        let this = self.clone();
        let mut closing = self.closing.subscribe();
        let handle = tokio::spawn(async move {
            if !replay && !*closing.borrow() {
                if let Some(task) = this.ensure_audio(&item, None) {
                    let wait = this.config.get().outbox.audio_wait_seconds.max(0.0);
                    tokio::select! {
                        _ = closing.changed() => {}
                        _ = tokio::time::timeout(Duration::from_secs_f64(wait), task) => {}
                    }
                }
            }
            // Refresh the conversation independently: a slow session lookup cannot hold up the push.
            let touch = async {
                if let Some(threads) = crate::threads::upgrade(&this.push.threads) {
                    threads.touch(&event.agent, event.session.as_deref(), "boite").await;
                }
            };
            let key = item["ntfy_id"].as_str().unwrap_or("");
            let muted = key.strip_prefix("routine:").and_then(|s| s.split(':').next()).is_some_and(|id| {
                // An unreadable registry cannot establish that the routine still allows a push.
                crate::routines::try_load(&this.config.get()).map_or(true, |book| {
                    book.is_some_and(|b| b.routines.iter().any(|r| r.id == id && r.muted))
                })
            });
            let (_, result) = tokio::join!(touch, this.push.send_pending(&event, &pointer, muted, replay));
            if let Err(error) = result {
                tracing::warn!(%error, id = %pointer.n, "outbox alert pending");
            }
            if !replay {
                crate::notifications::prune_sometimes(&this.store).await;
            }
        });
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.retain(|t| !t.is_finished());
        tasks.push(handle);
    }

    pub async fn close(&self) {
        self.closing.send_replace(true);
        let mut tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        // Share the one-second service deadline. Leave 250 ms for the other shutdown work.
        let budget = crate::main_cli::STOP_SERVICES.saturating_sub(Duration::from_millis(250));
        if tokio::time::timeout(budget, futures::future::join_all(&mut tasks)).await.is_err() {
            for task in tasks {
                task.abort();
            }
        }
        let audio: Vec<_> = self.audio_tasks.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for (_, abort) in &audio {
            abort.abort();
        }
        for (task, _) in audio {
            let _ = task.await;
        }
    }

    /// The message's audio, being made (started now if needed); None when it has none to make.
    pub fn ensure_audio(self: &Arc<Self>, item: &Row, agent: Option<&AgentConfig>) -> Option<AudioTask> {
        if let Some(path) = item.get("audio_path").filter(|p| crate::py::truthy(p)) {
            if std::path::Path::new(&crate::py::py_str(path)).exists() {
                return None;
            }
        }
        let config = self.config.get();
        // its words read, not its files' lines
        let (text, mut files) = extract_media(item.get("text").and_then(Value::as_str).unwrap_or(""));
        let kept = self.spoken.lock().unwrap_or_else(|e| e.into_inner()).get(&crate::py::py_str(&item["id"])).cloned();
        let text = kept.unwrap_or(text);
        if text.is_empty() || pyx::len(&text) > config.outbox.audio_max_chars {
            return None;
        }
        // since 4/11 its files are its attachments, no `MEDIA:` line left in its text (a541193ca): read there too
        files.extend(attachment_paths(item));
        if files.iter().any(|f| is_audio(f)) {
            // a message that brings its own audio (a routine's podcast in .m4a) is never read aloud on top: the
            // iPhone took the reading for the message's audio and left the podcast out (aibox 2026-10-30: the
            // routine's text arrived, its podcast didn't)
            return None;
        }
        let id = crate::py::py_str(&item["id"]);
        let mut audio_tasks = self.audio_tasks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((task, _)) = audio_tasks.get(&id) {
            return Some(task.clone());
        }
        let owner = item.get("agent").and_then(Value::as_str);
        let agent = agent.cloned().or_else(|| config.agent(owner).cloned());
        let voice = crate::voices::voice_for(&config, agent.as_ref(), Some("reading"));
        let this = self.clone();
        let task_id = id.clone();
        let handle = tokio::spawn(async move {
            let path = this.synthesize(&task_id, &text, &voice).await;
            this.audio_tasks.lock().unwrap_or_else(|e| e.into_inner()).remove(&task_id);
            path
        });
        let abort = handle.abort_handle();
        let task: AudioTask = async move { handle.await.ok().flatten() }.boxed().shared();
        audio_tasks.insert(id, (task.clone(), abort));
        Some(task)
    }

    async fn synthesize(&self, item_id: &str, text: &str, voice: &str) -> Option<String> {
        let options = SynthOptions { max_chars: Some(0), ..Default::default() };
        let audio = match self.tts.synthesize(text, Some(voice), "mp3", BACKGROUND, options).await {
            Ok(audio) => audio,
            Err(exc) => {
                tracing::warn!(id = %item_id, error = %exc.message, "outbox audio failed");
                return None;
            }
        };
        let path = self.audio_file(item_id);
        let written: anyhow::Result<()> = async {
            crate::py::makedirs(&crate::py::dirname(&path), 0o700)?;
            let tmp = format!("{path}.part");
            let (t, p, data) = (tmp.clone(), path.clone(), audio.data.clone());
            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                std::fs::write(&t, &data)?;
                std::fs::rename(&t, &p)
            })
            .await??;
            self.store.set_outbox_audio(item_id, &path).await?;
            Ok(())
        }
        .await;
        match written {
            Ok(()) => Some(path),
            Err(exc) => {
                tracing::error!(exc = %format!("{exc:#}"), id = %item_id, "Task exception was never retrieved");
                None
            }
        }
    }

    pub async fn purge(&self) -> anyhow::Result<usize> {
        let removed = self.store.purge_outbox(self.config.get().outbox.retention_days).await?;
        for row in &removed {
            if let Some(path) = row.get("audio_path").filter(|p| crate::py::truthy(p)) {
                let _ = std::fs::remove_file(crate::py::py_str(path));
            }
        }
        Ok(removed.len())
    }
}
