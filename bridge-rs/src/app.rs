//! FastAPI application factory: routes, services and background tasks.
//!
//! [`Services`] is Python's `Services` (everything the routes share), reached through [`AppState`] (a cheap
//! handle every handler gets with `State(state): State<AppState>`). [`create_app`] builds the services (Python
//! does it in the lifespan), heals what earlier bridges left, starts the background tasks and assembles the
//! router exactly as Python's `create_app` mounts each module: the same prefixes, the same routers behind the
//! bridge key.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::Router;
use futures::StreamExt;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;
use tokio::task::JoinHandle;

use crate::agent_tools::AudioMaker;
use crate::apns::ApnsClient;
use crate::auth::require_bridge_key;
use crate::config::{AgentConfig, Config, SharedConfig};
use crate::cronwatch::{CronWatcher, Presence};
use crate::desktop::Tickets;
use crate::fcm::FcmClient;
use crate::guard::Guard;
use crate::hermes::HermesClient;
use crate::households::Households;
use crate::jobs::{jobs_of, Jobs};
use crate::lan::lan_info;
use crate::live_brief::Briefs;
use crate::logs::{redact6, J};
use crate::mail_scan::Scans;
use crate::outbox::OutboxService;
use crate::peers::Links;
use crate::push::{PushService, Sender};
use crate::relay::RelayClient;
use crate::runs::RunHub;
use crate::sleep::Sleep;
use crate::store::{iso, Row, Store};
use crate::tts::{SynthOptions, TtsError, TtsOptions, TtsService, INTERACTIVE};
use crate::vault::Vault;
use crate::voices::{relay_for, voice_for};
use crate::web::{self, check_max_len, ApiResult, FieldError, HttpError, Json, QueryMap, Validate};
use crate::{agents_admin, py, VERSION};

pub static RUN_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.:\-]{1,256}$").expect("valid regex"));
pub static DEVICE_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{32,512}$").expect("valid regex"));
pub static SESSION_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.:-]{1,200}$").expect("valid regex"));
/// The apps' event streams' keepalive comment (thread events, a run's events, a shared agent's relayed streams). 25 s
/// since 16/11 (10 s before: on 4G/5G the radio never slept while a conversation was open, Alex's battery, D1); under
/// the presence's 45 s, the apps' read timeouts (Android 45 s, iOS 60 s) and the relayed streams' touch.
pub const SSE_KEEPALIVE_SECONDS: f64 = 25.0;
pub const MESSAGE_MAX_CHARS: usize = 8000;

/// Everything that needs a running event loop (created in the lifespan).
pub struct Services {
    pub config: SharedConfig,
    /// The shared HTTP client (Hermes, TTS engines, relays): no total timeout, 30 s to connect; set
    /// `.timeout(…)` on each request as Python's per-request timeouts (its default is 30 s per phase).
    pub http: reqwest::Client,
    /// APNs' client (HTTP/2), 15 s.
    pub apns_http: reqwest::Client,
    pub store: Store,
    pub tts: Arc<TtsService>,
    pub hermes: HermesClient,
    pub briefs: Arc<Briefs>,
    pub sleep: Arc<Sleep>,
    pub audio_maker: Arc<AudioMaker>,
    pub apns: Option<Arc<ApnsClient>>,
    /// "apns", "relay" or None.
    pub push_mode: Option<&'static str>,
    pub fcm: Option<Arc<FcmClient>>,
    /// The publisher's relay, for the apps that registered there (any install without an Apple key of its own).
    pub push_service: Option<Arc<RelayClient>>,
    pub push: Arc<PushService>,
    pub hub: Arc<RunHub>,
    pub(crate) family_replies: tokio::sync::broadcast::Sender<(String, String, String)>,
    pub outbox: Arc<OutboxService>,
    pub presence: Arc<Presence>,
    pub vault: Arc<Vault>,
    pub links: Arc<Links>,
    pub households: Arc<Households>,
    pub desktop_tickets: Tickets,
    /// Desktops set up by hand: the person took over (input passes).
    pub desktop_control: Mutex<HashMap<String, bool>>,
    /// Mail scans and background jobs, made at first use (mail_scan::scans_of, jobs::jobs_of).
    pub scans: OnceLock<Arc<Scans>>,
    pub jobs: OnceLock<Arc<Jobs>>,
    /// Group discussions between the person's agents (rooms::rooms_of).
    pub rooms: OnceLock<Arc<crate::rooms::Rooms>>,
    /// The agents' waiting messages (msg_queue::queues_of, made with the app: the hub tells them each run's end).
    pub queues: OnceLock<Arc<crate::msg_queue::Queues>>,
    /// The conversations the bridge owns (threads::threads_of, made with the app: the hub and the push service
    /// reach them).
    pub threads: OnceLock<Arc<crate::threads::Threads>>,
    /// Wrong keys counted by address (guard.py): Python's `app.state.guard`.
    pub guard: Guard,
    /// The guichet's doorbell rate limiter (`seat_nudge.rs`), scoped per bridge instance.
    pub bell: crate::seat_nudge::Bell,
    /// Every SOUL.md as it was before the start rewrote any (agents_admin::souls_now), taken by the first pass of
    /// dates::run_forever: what the start changed reaches the agents' ongoing conversations.
    pub start_souls: Mutex<Option<std::collections::BTreeMap<String, String>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

/// The handle every route gets (`State(state): State<AppState>`); derefs to [`Services`].
#[derive(Clone)]
pub struct AppState(pub Arc<Services>);

impl Deref for AppState {
    type Target = Services;
    fn deref(&self) -> &Services {
        &self.0
    }
}

impl Services {
    pub fn new(config: Config) -> anyhow::Result<Services> {
        let data_dir = config.data_dir();
        let shared = SharedConfig::new(config.clone());
        let http =
            reqwest::Client::builder().connect_timeout(Duration::from_secs(30)).pool_max_idle_per_host(20).build()?;
        let apns_http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?;
        let store = Store::open(&config.outbox.db_path)?;
        // Before the first listing or turn can consume the manual form's welcome.
        agents_admin::initial_settings::at_start(&config);
        let tts = Arc::new(TtsService::new(
            http.clone(),
            &config.default_voice,
            TtsOptions {
                cache_entries: config.limits.tts_cache_entries,
                max_chars: config.limits.tts_max_chars,
                sentence_max_chars: config.limits.sentence_max_chars,
                pocket_url: config.pocket_url.clone(),
                pocket_on_demand: config.pocket_on_demand,
                voice_server: config.voice_server.clone(),
                words: config.pronunciations.clone(),
                ..Default::default()
            },
        ));
        let hermes = HermesClient::of_place(http.clone(), shared.clone());
        let briefs = Arc::new(Briefs::new(&py::join(&data_dir, "briefs"), hermes.clone(), shared.clone()));
        // when each routine last ran (sleep.rs: a place with routines stays up)
        let routines_config = shared.clone();
        let routines: crate::sleep::Routines = Arc::new(move || {
            let config = routines_config.get();
            Box::pin(async move { crate::routines::last_runs(&config) })
        });
        let (up_config, up_hermes) = (shared.clone(), hermes.clone());
        let hermes_up: crate::sleep::HermesUp = Arc::new(move || {
            let (config, hermes) = (up_config.get(), up_hermes.clone());
            Box::pin(async move { hermes_up(&config, &hermes).await })
        });
        let sleep = Arc::new(Sleep::new(shared.clone(), routines, hermes_up));
        let audio_maker = Arc::new(AudioMaker::new(shared.clone(), tts.clone()));
        let mut apns = None;
        if config.apns.enabled() {
            if std::path::Path::new(&config.apns.p8_path).exists() {
                apns = Some(Arc::new(ApnsClient::new(config.apns.clone(), apns_http.clone())));
            } else {
                tracing::warn!(path = %config.apns.p8_path, "APNs key file missing");
            }
        }
        // Without an APNs key of its own, an install's apps register with the publisher's relay (push_service below).
        let sender = apns.clone().map(Sender::Apns);
        // « apns » tells the apps to give their APNs token itself: only without the publisher's relay. With it (every
        // install since 2026-11-12, Alex's own too) they register there; a phone still known by its APNs token is
        // sent to directly until its next launch moves it (no notification lost in between).
        let relay_set = config.push_service_url.as_deref().is_some_and(|u| !u.is_empty());
        let push_mode = (apns.is_some() && !relay_set).then_some("apns");
        // Android: FCM with the Firebase project's key, else the publisher's relay.
        let mut fcm = None;
        if let Some(account) = config.fcm_service_account.as_deref() {
            if std::path::Path::new(account).exists() {
                fcm = Some(Arc::new(FcmClient::new(
                    account,
                    http.clone(),
                    &config.fcm_base_url,
                    config.fcm_token_url.as_deref(),
                )?));
            } else {
                tracing::warn!(path = %account, "FCM service account missing");
            }
        }
        let android = fcm.clone().map(Sender::Fcm);
        // The publisher's relay, for the apps that registered there (any install without an Apple key of its own).
        let push_service = config
            .push_service_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(|url| Arc::new(RelayClient::new(url, "", http.clone())));
        if push_service.is_none() && (apns.is_none() || fcm.is_none()) {
            // 2026-11-12: the offer's places and the installs from before 2026-11-04 had none: no phone was told
            tracing::warn!("no push relay ([push] service_url): the phones this bridge has no key for get no notification");
        }
        let push = Arc::new(PushService::new(shared.clone(), store.clone(), sender, android, push_service.clone()));
        let hub = Arc::new(
            RunHub::new(hermes.clone(), Some(push.clone()), config.limits.watch_max_seconds, Some(store.clone()))
                .with_config(shared.clone()),
        );
        let outbox = Arc::new(OutboxService::new(shared.clone(), store.clone(), tts.clone(), push.clone()));
        Ok(Services {
            config: shared,
            http,
            apns_http,
            store,
            tts,
            hermes,
            briefs,
            sleep,
            audio_maker,
            apns,
            push_mode,
            fcm,
            push_service,
            push,
            hub,
            family_replies: tokio::sync::broadcast::channel(32).0,
            outbox,
            presence: Arc::new(Presence::new(45.0)),
            vault: Arc::new(Vault::new(&py::join(&data_dir, "vault"))),
            links: Arc::new(Links::new(&py::join(&data_dir, "peers.json"))),
            households: Arc::new(Households::new(&crate::households::path_for(&config))),
            desktop_tickets: Tickets::new(),
            desktop_control: Mutex::new(HashMap::new()),
            scans: OnceLock::new(),
            jobs: OnceLock::new(),
            rooms: OnceLock::new(),
            queues: OnceLock::new(),
            threads: OnceLock::new(),
            guard: Guard::default(),
            bell: crate::seat_nudge::Bell::default(),
            start_souls: Mutex::new(None),
            tasks: Mutex::new(Vec::new()),
        })
    }

    /// The configuration as it is now (a snapshot).
    pub fn config(&self) -> Arc<Config> {
        self.config.get()
    }

    /// A background task, stopped with the bridge.
    pub fn spawn<F>(&self, future: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let handle = tokio::spawn(future);
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
    }

    /// Python's `stop()`: background tasks cancelled, the hub and the outbox closed, the database closed.
    pub async fn stop(&self) {
        if let Some(jobs) = self.jobs.get() {
            jobs.stop_followers();
        }
        if let Some(rooms) = self.rooms.get() {
            rooms.stop_workers();
        }
        let tasks: Vec<JoinHandle<()>> = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ = task.await;
        }
        self.hub.close().await;
        self.outbox.close().await;
        self.store.close();
    }
}

async fn hermes_up(config: &Config, hermes: &HermesClient) -> bool {
    match config.agents.values().next() {
        None => true,
        Some(agent) => hermes.capabilities(agent).await.is_ok(),
    }
}

impl AppState {
    /// Python's `start_background()`.
    pub fn start_background(&self) {
        let config = self.config();
        crate::start_over::empty(&config);
        crate::beta_measures::start(&config);
        if config.cron_watch {
            // the agents' turns no run of ours carries: Bot Chat replies, sub-agents' reports (cronwatch.rs)
            let mut watcher = CronWatcher::new(
                self.config.clone(),
                self.hermes.clone(),
                self.outbox.clone(),
                config.cron_interval_seconds,
                Some(self.hub.clone()),
                Some(self.push.clone()),
                Some(self.presence.clone()),
            );
            // a task's sub-agent the agent could not tell: its recap kept for the next message (handback.rs)
            watcher.briefs = Some(self.briefs.clone());
            self.spawn(Arc::new(watcher).run());
        }
        let settings = self.config.clone();
        self.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || crate::agent_runtime::state_db::update_stores(&settings.get())).await;
        });
        self.spawn(purge_loop(self.clone()));
        self.spawn(crate::freed_memory::run_forever());
        self.spawn(crate::erase::run_forever(self.clone())); // a deletion a stop cut short; what the ones of before left
        self.spawn(crate::old_results::run_forever(self.clone())); // what the tools answered, 30 days
        self.spawn(crate::home_link::poll(self.clone()));
        if crate::handover::on_offer() {
            self.config.update(crate::offer_model::restore);
        }
        self.spawn(crate::task_cost::sync(self.config.clone()));
        self.spawn(crate::site_memory::catalog::sync(crate::site_memory::directory(&config)));
        // the browsers set up before: their guard given the DevTools secret (browsers.rs, card-guards' second review)
        let settings = self.config.clone();
        self.spawn(async move { crate::browsers::refresh_all_proxy_settings(&settings.get()) });
        // the family agents' one common conversation (family_thread.rs): the queue's turns reach it; the conversations
        // of before (one per member) cleared once
        crate::family_thread::init(self);
        crate::agent_pairs::init(self); // a pair's new message: its agents' main conversations told (agent_pairs.rs `told`)
        crate::space_heal::init(&self.config); // a space's Hermes whose epoch went stale: restarted once (space_heal.rs)
        let me = self.clone();
        self.spawn(async move { crate::family_thread::migrate(&me).await });
        // what takes the place's space, measured; the 80/95 % cards, the pause when full (storage_watch.rs)
        self.spawn(crate::storage_watch::run_forever(self.clone()));
        // the agents' drafts, finished tasks' folders, old downloads and package caches removed by themselves
        self.spawn(crate::space_tidy::run_forever(self.clone()));
        self.spawn(crate::mail_tidy::run_forever(self.clone())); // mail tidy jobs a restart left behind
        self.spawn(crate::mail_rules::run_forever(self.clone())); // standing mail rules: resumes, weekly line
        crate::held_approvals::start(self); // what turns nobody follows ask: kept as cards, never waited for
        self.spawn(crate::door_tls::announce_forever(self.clone())); // our door's certificate to linked households
        self.spawn(crate::family_cards::run_forever(self.clone())); // what the family asked: cut by a restart, unanswered, told
        self.spawn(crate::rules_live::run_forever(self.clone())); // our side of « Entre tes agents » to them
        // « le socle » (1.2): the 1.1 switches dropped, web search and memory back on in each profile, once; then the
        // connected tools « pour tous », every minute
        let base = self.config.clone();
        let me = self.clone();
        self.spawn(async move {
            if base.get().hermes.enabled() {
                crate::tool_access::at_start(&base.get(), &crate::agents_admin::default_run()).await;
            }
            crate::tool_access::run_forever(me).await;
        });
        // a household that can't be reached (a home) and one that can (a place): the calls kept for it, fetched by it
        self.spawn(crate::family_relay::serve_loopback(self.clone()));
        self.spawn(crate::family_relay::pull_forever(self.clone()));
        // two households that can't reach each other: their calls through Kerfy Studio's relay (family_rendezvous.rs)
        self.spawn(crate::family_rendezvous::poll_forever(self.clone()));
        self.spawn(crate::notebook::tidy::scheduler(self.clone()));
        self.spawn(crate::pages::expire_forever(self.clone())); // 7 days, no signet: gone (1.2)
        self.spawn(crate::dates::run_forever(self.clone()));
        self.spawn(crate::read_shares::run_forever(self.clone())); // shared conversations' encrypted copies
        self.spawn(crate::project_agent::run_forever(self.clone())); // projects past their end: archived
        self.spawn(crate::connections::run_forever(self.clone())); // renews the services' access tokens
        self.spawn(crate::drives::end_when_off(self.clone())); // the switch off: drives still connected ended
        self.spawn(crate::obsidian::scheduler(self.clone())); // the Obsidian vault's copy synced (obsidian.rs)
        self.spawn(crate::google_calendar::end_when_off(self.clone())); // the same for Google Calendar
        self.spawn(crate::outlook::end_when_off(self.clone())); // and for Outlook
        self.spawn(crate::drives::ask_place_web_at_start(self.clone())); // a place of the offer: its Google Web client
        self.spawn(crate::connectors_run::scheduler(self.clone())); // the connectors' mechanical schedules
        self.spawn(crate::watchers::scheduler(self.clone())); // the watchers: checks with no model call
        self.spawn(crate::routines::scheduler(self.clone())); // routines on a clock (Hermes' cron runs none)
        self.spawn(crate::triggers::scheduler(self.clone())); // routines started by an e-mail or a link
        self.spawn(crate::plans::watch(self.clone())); // plans: their end, their phone event moved or cancelled
        self.spawn(crate::offer_ideas::scheduler(self.clone())); // the smart « Initiative »'s passes of the day
        self.spawn(crate::triggers_mail::supervisor(self.clone())); // their mailboxes, by IMAP IDLE
        self.spawn(crate::outlook_watch::run_forever(self.clone())); // and the Outlook ones, by Graph (outlook_watch.rs)
        self.spawn(crate::archives::scheduler(self.config.clone()));
        crate::agent_email::start(self);
        self.spawn(self.briefs.clone().run());
        self.spawn(self.briefs.clone().sweep_forever());
        self.spawn(crate::live_calls::run_forever(self.clone())); // Live calls the app never ended (live_calls.rs)
        // the plan's AI credit used (a server of the offer): routines, the browser and background tasks pause
        self.spawn(crate::credit::run_forever(self.clone()));
        // an agent's Hermes restarted when there is a reason, once idle (agent_restart.rs)
        self.spawn(crate::agent_restart::run_forever(self.clone()));
        self.spawn(crate::own_space::tidy_at_start(self.clone())); // others-facing agents left in the hub: out, once
        self.spawn(crate::own_space_back::at_start(self.clone())); // agents out only because others talk to them: back
        self.spawn(crate::agent_shares::drop_relative_conversations(self.clone())); // personal shares read-only (12/11)
        self.spawn(crate::phone_exit::serve(self.clone())); // the phone exit's socket for the agents' proxy (off by default)
        self.spawn(crate::challenge_hand::run_forever(self.clone())); // a bot check that still blocks: the person told
        if self.sleep.enabled() {
            // a server of the offer: the guichet's seat agent reads whether a run goes on (runs.rs BUSY_MARKER)
            self.spawn(self.hub.clone().mark_busy_forever(self.sleep.home.clone(), 60.0));
            self.spawn(self.sleep.clone().run_forever());
        }
        self.vault.warn_hub_holders(&config); // own_space.rs: credentials kept in a hub that is no longer private
        crate::sealed_keys::start(self); // a sealed vault closed since the server started: reopened in the background
        let hub = self.hub.clone();
        let agents = config.agents.clone();
        self.spawn(async move {
            hub.resume(agents).await;
        });
        let rooms = crate::rooms::rooms_of(self);
        self.spawn(async move {
            rooms.resume();
        });
        // the rows of cards gone that nothing read: read, the badges count what the Boîte shows (card_place.rs)
        self.spawn(crate::card_place::sweep(self.clone()));
        // the agents' browsers that stopped answering, or burn CPU with nothing going on, restarted
        self.spawn(crate::browser_watchdog::watch_forever(self.config.clone(), self.hub.clone()));
        // « Navigateur rapide » on: an agent of the person's own Hermes shown since gets it too
        self.spawn(crate::fast_browser::follow(self.config.clone()));
        let jobs = jobs_of(self);
        self.spawn(async move {
            if crate::threads::lab::enabled() {
                if let Some(outbox) = jobs.handback.as_ref().and_then(|p| p.outbox.as_ref()) {
                    while crate::threads::lab::writable(&outbox.store).await.is_err() {
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                }
            }
            jobs.clone().resume_following().await;
            crate::archives::records_fill::resume_all(jobs.config.get(), jobs.tell.clone());
            crate::notebook::fill::follow(&jobs);
            if crate::threads::lab::enabled() {
                jobs.recover_deliveries().await;
            }
        });
        if config.hermes.enabled() {
            self.spawn(crate::sandbox::isolate_all(self.config.clone(), agents_admin::default_run()));
            // the agents' commands boxed under the place's ceiling, the running containers too (command_box.rs)
            self.spawn(crate::command_box::watch(self.config.clone(), agents_admin::default_run()));
            self.spawn(crate::sandbox_sites::watch(self.clone()));
            // a sandbox container started, died or removed: its address known to the proxy at once (review 1 R5)
            self.spawn(crate::sandbox_sites::follow_sandbox_events(self.clone()));
            // a card made while a tool call runs, in its turn's conversation; one answered elsewhere, gone (card_place.rs)
            self.spawn(crate::card_place::watch(self.clone()));
            // a tool card whose tool got turned on some other way closes by itself; one past its time expires
            self.spawn(crate::tool_asks::sweep(self.clone()));
            self.spawn(crate::send_guard::watch(self.clone()));
            // « what my agents know about me » common to the person's own agents (shared_memory.rs)
            self.spawn(crate::shared_memory::run_forever(self.clone()));
            self.spawn(crate::shares::mirror_forever(self.config.clone()));
            self.spawn(crate::shares::holders_forever(self.config.clone(), crate::agents_admin::default_run()));
            self.spawn(crate::agent_tools::register_all(self.config.clone(), agents_admin::default_run()));
            // a creation cut short by the bridge's stop: its half-made profile removed, never offered to link; then
            // the spares missing (taken before a stop, or their profiles gone), made once the hub is calm
            self.spawn(crate::agent_pool::clean_then_refill(self.config.clone(), self.http.clone(), agents_admin::default_run()));
            // agents created that a stop left half prepared (agent_prepare.rs): their turns held, prepared again, and
            // what their creator left to do once made (a card's look and handover, a team's missions, launches)
            crate::agent_prepare::resume_afters(self);
            crate::agent_hops::prune_firsts(&self.config.get());
            crate::agent_prepare::resume(&self.config, &self.http, &agents_admin::default_run());
            // messages that waited for an agent made before a stop, their conversation not reached then
            crate::threads::send::start_made_left(self);
            // an agent's thread that an unpatched Hermes v0.22.5 moved aside, put back (welcome.rs)
            self.spawn(crate::welcome::restore_moved_aside_all(self.clone()));
            let shared = self.config.clone();
            self.spawn(async move { crate::browsers::vault_only_all(&shared.get()).await });
            // a card payment's hold left by this bridge's previous run (or cut off since): tabs left, lifted (card_pay.rs)
            self.spawn(crate::card_pay::end_stale_holds_forever(self.config.clone()));
            // Kerfy Studio's remote switch for the agents' card payments (cards.rs): payments under way stopped
            self.spawn(crate::cards::follow_remote_switch(self.config.clone()));
            if config.hermes.isolated {
                // « Coordonnées » in an agent's Hermes vault only while its browser is on (vault.rs)
                let (shared, vault) = (self.config.clone(), self.vault.clone());
                self.spawn(async move {
                    let config = shared.get();
                    vault.retry_removals(&config).await;
                    if vault.follow_browsers(&config).await {
                        crate::profile_files::reconcile_all(&config);
                    }
                });
            }
            if config.cloud {
                // a place of the reserve: its first agent made before its claim; what a claim left, finished
                self.spawn(crate::cloud_setup::prepare_when_installed(self.config.clone(), self.http.clone()));
                if crate::cloud_setup::has_pending(&config) {
                    let (shared, http) = (self.config.clone(), self.http.clone());
                    self.spawn(async move {
                        crate::cloud_setup::finish_pending(&shared, &http, &agents_admin::default_run()).await;
                    });
                }
            }
        }
    }
}

async fn purge_loop(state: AppState) {
    tokio::time::sleep(Duration::from_secs(5)).await;
    loop {
        let config = state.config();
        let result: anyhow::Result<()> = async {
            let mut cited = std::collections::HashMap::new();
            for agent in config.agents.values() {
                if let Some(root) = agent.upload_dir_host.clone().filter(|r| !r.is_empty()) {
                    // the files its routines or the Carnet name stay as long as they do (files_kept.rs)
                    let mut kept = match crate::files_kept::cited(&state, agent).await {
                        Ok(files) => files,
                        Err(exc) => {
                            tracing::warn!(agent = %agent.name, exc = %format!("{exc:#}"), "its routines not read: its uploads not purged this time");
                            continue;
                        }
                    };
                    cited.insert(agent.name.clone(), kept.clone());
                    let days = crate::files_kept::kept_days(&config);
                    if days <= 0 {
                        continue; // kept always: the person's choice
                    }
                    // the long texts' files live with their conversation (threads/long_texts.rs)
                    kept.extend(crate::threads::long_texts::kept(&state.store, &agent.name).await?);
                    let removed =
                        tokio::task::spawn_blocking(move || crate::files::purge_uploads(&root, days, None, &kept)).await?;
                    if removed > 0 {
                        tracing::info!(agent = %agent.name, removed = removed, "uploads purged");
                        // and from its sandbox's copy (sandbox.rs)
                        let (c, name) = (config.clone(), agent.name.clone());
                        tokio::task::spawn_blocking(move || crate::sandbox::sync_agent(&c, &name)).await??;
                    }
                }
            }
            // the photos sent in a conversation, never filed nor read by a routine: 30 days, whatever the choice (Carnet v2)
            let c = config.clone();
            let (removed, agents) =
                tokio::task::spawn_blocking(move || crate::files_kept::purge_photos(&c, &cited, crate::py::time_time())).await?;
            if removed > 0 {
                tracing::info!(removed = removed, "sent photos never filed purged");
                for name in agents {
                    let c = config.clone();
                    tokio::task::spawn_blocking(move || crate::sandbox::sync_agent(&c, &name)).await??;
                }
            }
            let days = crate::files_kept::kept_days(&config);
            if days > 0 {
                let c = config.clone();
                let removed = tokio::task::spawn_blocking(move || crate::sent_files::purge(&c, days, None)).await?;
                if removed > 0 {
                    tracing::info!(removed = removed, "files the agents sent purged");
                }
            }
            // the files relatives sent to the shared agents, and the ones held here for a relative's agent
            let c = config.clone();
            let removed =
                tokio::task::spawn_blocking(move || crate::shared_files::purge(&c, crate::py::time_time())).await?;
            if removed > 0 {
                tracing::info!(removed = removed, "files sent to shared agents purged");
            }
            let (c, days) = (config.clone(), config.outbox.retention_days);
            let removed = tokio::task::spawn_blocking(move || crate::agent_tools::purge_audio(&c, days, None)).await?;
            if removed > 0 {
                tracing::info!(removed = removed, "agent audio purged");
            }
            let c = config.clone();
            let removed = tokio::task::spawn_blocking(move || crate::storage_watch::apply_rules(&c)).await?;
            if removed > 0 {
                tracing::info!(removed = removed, "files past the space rules purged");
            }
            let removed = state.outbox.purge().await?;
            if removed > 0 {
                tracing::info!(removed = removed, "outbox purged");
            }
            // where long turns' time went (turn_status.rs `took`: sites too), kept as long as the outbox (review R1)
            let removed = state.store.purge_turn_times(config.outbox.retention_days).await?;
            if removed > 0 {
                tracing::info!(removed = removed, "turn times purged");
            }
            Ok(())
        }
        .await;
        if let Err(exc) = result {
            tracing::error!(exc = %format!("{exc:#}"), "purge failed");
        }
        tokio::time::sleep(Duration::from_secs(config.limits.purge_interval_seconds)).await;
    }
}

// -- request models ----------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct TtsRequest {
    pub text: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default)]
    pub agent: Option<String>,
    /// What it is for (`live`, `replies`, `reading`): with no `voice`, the agent's voice for that use.
    #[serde(default, rename = "use")]
    pub use_: Option<String>,
}

fn default_format() -> String {
    "pcm16".into()
}

impl Validate for TtsRequest {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_max_len(errors, "text", Some(&self.text), 20000);
        check_max_len(errors, "voice", self.voice.as_deref(), 300);
        check_max_len(errors, "use", self.use_.as_deref(), 20);
    }
}

#[derive(Debug, Deserialize)]
pub struct DeviceRequest {
    pub token: String,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    /// the token this phone registered before (the OS rotated it, or the relay's was renewed): its row dropped at
    /// once, in the same environment, so the phone isn't notified twice (audit 2026-10-27, 20). Older apps omit it.
    #[serde(default)]
    pub previous: Option<String>,
    /// the phone's public key for sealed notifications (push.rs seal.rs: P-256, uncompressed, base64): its pushes then
    /// carry the words in `enc`, a neutral line in clear. Each registration gives it again; without it, none is kept.
    #[serde(default)]
    pub push_key: Option<String>,
}
impl Validate for DeviceRequest {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_max_len(errors, "previous", self.previous.as_deref(), 600);
        check_max_len(errors, "push_key", self.push_key.as_deref(), 200);
    }
}

#[derive(Debug, Deserialize)]
pub struct WatchRequest {
    pub agent: String,
    pub run_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
}
impl Validate for WatchRequest {}

#[derive(Debug, Deserialize)]
pub struct ApproveRequest {
    pub agent: String,
    pub run_id: String,
    #[serde(default)]
    pub choice: String,
    #[serde(default)]
    pub request_id: Option<String>,
    /// A question's answer (Hermes' clarify: its words; empty skips it) instead of a choice.
    #[serde(default)]
    pub answer: Option<String>,
    /// A plan's « Prévoir » (plans.rs): the moments the person unticked (an app 1.0 sends none: the whole plan).
    #[serde(default)]
    pub skip: Option<Vec<String>>,
    /// A « Trouver une date » card's « Oui » (meet.rs `approve`): the slots the person ticked (one to keep a date).
    #[serde(default)]
    pub slots: Option<Vec<String>>,
}

impl Validate for ApproveRequest {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_max_len(errors, "choice", Some(&self.choice), 32);
        crate::web::check_max_items(errors, "skip", self.skip.as_deref(), crate::plans::MAX_MOMENTS);
        crate::web::check_max_items(errors, "slots", self.slots.as_deref(), crate::meet::SLOTS_MAX);
        check_max_len(errors, "answer", self.answer.as_deref(), 20_000);
        check_max_len(errors, "request_id", self.request_id.as_deref(), 256);
    }
}

/// `_agent_or_404`.
pub fn agent_or_404(config: &Config, name: Option<&str>) -> ApiResult<AgentConfig> {
    config.agent(name).cloned().ok_or_else(|| HttpError::new(404, "unknown agent"))
}

fn check_run_id(run_id: &str) -> ApiResult<String> {
    if !RUN_ID.is_match(run_id) {
        return Err(HttpError::new(400, "invalid run_id"));
    }
    Ok(run_id.to_string())
}

/// `body.agent`'s agent (404 when named and unknown).
fn body_agent(config: &Config, name: Option<&str>) -> ApiResult<Option<AgentConfig>> {
    match name.filter(|n| !n.is_empty()) {
        None => Ok(None),
        Some(n) => config.agent(Some(n)).cloned().map(Some).ok_or_else(|| HttpError::new(404, "unknown agent")),
    }
}

fn tts_error(exc: TtsError) -> HttpError {
    HttpError::new(exc.status, exc.message)
}

pub(crate) fn outbox_item(row: &Row, state: &AppState) -> Value {
    let id = py::py_str(&row["id"]);
    let has_audio = std::path::Path::new(&state.outbox.audio_file(&id)).exists();
    let get = |k: &str| row.get(k).cloned().unwrap_or(Value::Null);
    json!({
        "id": get("id"), "agent": get("agent"), "title": get("title"), "text": get("text"),
        "created_at": get("created_at"), "sent_at": get("sent_at"), "session_id": get("session_id"),
        "has_audio": has_audio, "audio_url": format!("/v1/outbox/{id}/audio"),
        "attachments": row.get("attachments").and_then(Value::as_str).and_then(|a| serde_json::from_str::<Value>(a).ok())
            .unwrap_or(json!([])),
    })
}

fn with_headers(mut response: Response, headers: &[(&'static str, String)]) -> Response {
    for (name, value) in headers {
        if let Ok(v) = HeaderValue::from_str(value) {
            response.headers_mut().insert(*name, v);
        }
    }
    response
}

fn bytes_response(data: bytes::Bytes, content_type: &str, headers: &[(&'static str, String)]) -> Response {
    let mut response = Response::new(Body::from(data));
    let content_type = if content_type.starts_with("text/") && !content_type.contains("charset") {
        format!("{content_type}; charset=utf-8")
    } else {
        content_type.to_string()
    };
    if let Ok(v) = HeaderValue::from_str(&content_type) {
        response.headers_mut().insert("content-type", v);
    }
    with_headers(response, headers)
}

// -- the core routes (Python's build_router: /v1, bridge key) ----------------------------------------

async fn list_agents(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    let config = state.config();
    // made on the person's request (a card accepted): their apps add these at once, in this order
    let guide = crate::guide::load(&config);
    let receipts = agents_admin::initial_settings::listed_receipts(&config, &guide, &headers);
    let mut agents: Vec<Value> = config
        .agents
        .values()
        .map(|a| {
            let mut row = json!({
                "id": a.name, "name": a.display_name,
                "voice": crate::voices::voice_for(&config, Some(a), None),
                "server_voice": a.server_voice, "category": a.category, "color": a.color,
                "outfit": a.outfit.clone().unwrap_or_default(), "costumes": a.costumes.unwrap_or(true),
                // the language it writes first in, from its record (the apps keep no copy of it)
                "language": crate::profile_files::settings(&agents_admin::profile_folder(&config, a)).language,
                "url": a.public_url,
                "family": crate::family_agent::is_family(&config, &a.name),
                "project": crate::project_agent::listing_mark(&config, &a.name),
                "requested": guide.requested.get(&a.name),
            });
            // Clients may only use this for the visible, private main
            // thread. Missing or unreadable sharing state never opts in.
            if crate::threads::activation::serving() {
                if crate::threads::activation::read_only(&a.name) {
                    row["conversation_read_only"] = json!(true);
                }
                row["conversation_changes"] = json!(
                    crate::threads::lab::managed_profile(&config, a)
                    && state.hermes.is_rust_agent(a)
                    && matches!(crate::family_agent::family_for_delivery(&config, &a.name), Ok(false))
                    && matches!(crate::project_agent::project_for_delivery(&config, &a.name), Ok(false))
                    && matches!(crate::agent_shares::shared_for_delivery(&config, &a.name), Ok(false))
                    && matches!(crate::read_shares::shared_for_delivery(&config, &a.name), Ok(false))
                );
            }
            if let Some(receipt) = receipts.get(&a.name) {
                row["lab_form_receipt"] = json!(receipt);
            }
            row
        })
        .collect();
    let unclaimed = agents_admin::unclaimed_profiles(&config);
    crate::agent_groups::arrange(&config, &mut agents);
    let mut response = web::ok(
        json!({"bridge": {"url": config.public_url, "lan": lan_info(&config)}, "agents": agents, "unclaimed": unclaimed}),
    );
    if !receipts.is_empty() {
        response.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
    }
    Ok(response)
}

async fn tts_sentence(State(state): State<AppState>, Json(body): Json<TtsRequest>) -> ApiResult<Response> {
    let config = state.config();
    let agent = body_agent(&config, body.agent.as_deref())?;
    if !["pcm16", "opus", "wav"].contains(&body.format.as_str()) {
        return Err(HttpError::new(400, "format must be pcm16, opus or wav"));
    }
    let voice = body
        .voice
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| voice_for(&config, agent.as_ref(), body.use_.as_deref()));
    let audio = state
        .tts
        .synthesize(
            &body.text,
            Some(&voice),
            &body.format,
            INTERACTIVE,
            SynthOptions { relay: relay_for(&config, agent.as_ref()), ..Default::default() },
        )
        .await
        .map_err(tts_error)?;
    let mut headers = vec![
        ("x-sample-rate", audio.sample_rate.to_string()),
        ("x-channels", audio.channels.to_string()),
        ("x-cache", if audio.cached { "hit" } else { "miss" }.to_string()),
        ("cache-control", "no-store".to_string()),
    ];
    if audio.format == "pcm16" {
        headers.push(("x-sample-format", "s16le".into()));
    }
    Ok(bytes_response(audio.data, &audio.content_type, &headers))
}

/// The text a Bip says, prepared as this bridge would for Pocket (numbers in words, respellings, pauses), for a
/// phone that speaks with the Bips' voices itself (voices/onnx/). `local: false`: not a Bip's voice, the phone
/// asks for the audio as before.
async fn tts_prepare(State(state): State<AppState>, Json(body): Json<TtsRequest>) -> ApiResult<Response> {
    let config = state.config();
    let agent = body_agent(&config, body.agent.as_deref())?;
    let voice = body
        .voice
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| voice_for(&config, agent.as_ref(), body.use_.as_deref()));
    let prepared = state
        .tts
        .for_phone(&body.text, Some(&voice), Some(MESSAGE_MAX_CHARS))
        .map_err(tts_error)?;
    Ok(web::ok(match prepared {
        None => json!({"local": false, "voice": voice}),
        Some((text, language, bip)) => {
            json!({"local": true, "voice": voice, "text": text, "language": language, "bip": bip})
        }
    }))
}

/// A whole reply as one audio file (voice-message mode). The engine gets the full text at once, so it batches the
/// sentences on the GPU: far faster per second of audio than sentence by sentence.
async fn tts_message(State(state): State<AppState>, Json(body): Json<TtsRequest>) -> ApiResult<Response> {
    let config = state.config();
    let agent = body_agent(&config, body.agent.as_deref())?;
    if agent.is_some() {
        // a reply read aloud: a use of the voice (feature_tips.rs)
        let c = config.clone();
        tokio::task::spawn_blocking(move || {
            let _ = crate::feature_tips::used(&c, "voice", py::time_time());
        });
    }
    let fmt = if body.format != "pcm16" { body.format.clone() } else { "mp3".to_string() }; // default to a compressed file here
    if !["mp3", "opus", "wav"].contains(&fmt.as_str()) {
        return Err(HttpError::new(400, "format must be mp3, opus or wav"));
    }
    let voice = body
        .voice
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| voice_for(&config, agent.as_ref(), body.use_.as_deref()));
    let audio = state
        .tts
        .synthesize(
            &body.text,
            Some(&voice),
            &fmt,
            INTERACTIVE,
            SynthOptions { max_chars: Some(MESSAGE_MAX_CHARS), relay: relay_for(&config, agent.as_ref()), ..Default::default() },
        )
        .await
        .map_err(tts_error)?;
    Ok(bytes_response(
        audio.data,
        &audio.content_type,
        &[("x-cache", if audio.cached { "hit" } else { "miss" }.to_string()), ("cache-control", "no-store".into())],
    ))
}

/// Raw PCM16 (s16le, mono, 24 kHz) streamed as the engine produces it: first audio in ~0.1 s with Pocket.
/// Errors before the first chunk are plain HTTP errors; the body is chunked audio only.
async fn tts_stream(State(state): State<AppState>, Json(body): Json<TtsRequest>) -> ApiResult<Response> {
    let config = state.config();
    let agent = body_agent(&config, body.agent.as_deref())?;
    let voice = body
        .voice
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| voice_for(&config, agent.as_ref(), body.use_.as_deref()));
    let relay = relay_for(&config, agent.as_ref());
    let mut chunks = state.tts.stream(&body.text, Some(&voice), INTERACTIVE, Some(MESSAGE_MAX_CHARS), relay.as_deref());
    let first = match chunks.next().await {
        None => bytes::Bytes::new(),
        Some(Err(exc)) => return Err(tts_error(exc)),
        Some(Ok(chunk)) => chunk,
    };
    let rest = chunks.map(|c| c.map_err(|e| std::io::Error::other(e.message)));
    let stream = futures::stream::iter((!first.is_empty()).then(|| Ok::<_, std::io::Error>(first))).chain(rest);
    let response = Response::new(Body::from_stream(stream));
    Ok(with_headers(
        response,
        &[
            ("content-type", "application/octet-stream".into()),
            ("x-sample-rate", "24000".into()),
            ("x-channels", "1".into()),
            ("x-sample-format", "s16le".into()),
            ("cache-control", "no-store".into()),
        ],
    ))
}

async fn upload_file(State(state): State<AppState>, request: Request) -> ApiResult<Response> {
    Ok(web::ok(crate::files::handle_upload(state, request).await?))
}

async fn register_device(
    State(state): State<AppState>,
    caller: crate::auth::Caller,
    headers: HeaderMap,
    Json(body): Json<DeviceRequest>,
) -> ApiResult<Response> {
    let config = state.config();
    let mut token = body.token.trim().replace([' ', '<', '>'], "");
    let environment =
        body.environment.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| config.apns.environment.clone());
    if environment == "relay" {
        // a relay token from the publisher's relay: kept as it is (case-sensitive)
        if state.push_service.is_none() {
            return Err(HttpError::new(409, "this bridge has no push relay set up"));
        }
        if !crate::relay::relay_token_taken(&token, crate::relay::unix_now()) {
            return Err(HttpError::new(400, "invalid relay token"));
        }
    } else if environment == "fcm" {
        // the Android app (Firebase Cloud Messaging); its tokens are case-sensitive
        if !crate::fcm::FCM_TOKEN.is_match(&token) {
            return Err(HttpError::new(400, "invalid FCM token"));
        }
    } else {
        if !DEVICE_TOKEN.is_match(&token) {
            return Err(HttpError::new(400, "invalid device token (hex expected)"));
        }
        if environment != "sandbox" && environment != "production" {
            return Err(HttpError::new(400, "environment must be sandbox, production or fcm"));
        }
        token = token.to_lowercase();
    }
    let agent_ids: Vec<String> =
        body.agent_ids.iter().map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect();
    let unknown: Vec<&String> = agent_ids.iter().filter(|a| !config.agents.contains_key(*a)).collect();
    if !unknown.is_empty() {
        return Err(HttpError::json(400, json!({"error": "unknown agent_ids", "agent_ids": unknown})));
    }
    let push_key = match body.push_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        Some(given) => {
            use base64::Engine as _;
            let raw = crate::push::seal::push_key(given).map_err(|e| HttpError::new(400, e))?;
            Some(base64::engine::general_purpose::STANDARD.encode(raw))
        }
        None => None,
    };
    let mut device = {
        let (state, token, environment) = (state.clone(), token.clone(), environment.clone());
        let (push_key, agent_ids) = (push_key.clone(), agent_ids.clone());
        tokio::task::spawn_blocking(move || -> ApiResult<Row> {
            let _guard = crate::device_keys::registration_guard(&state, &caller, &headers)?;
            let owner = caller.device.as_deref().unwrap_or_default();
            Ok(state.store.register_device(&token, &environment, &agent_ids, push_key.as_deref(), Some(owner))?)
        })
        .await
        .map_err(anyhow::Error::from)??
    };
    if let Some(key) = push_key.as_deref() {
        // the same phone under another token (its APNs or Firebase one before the relay's): one row, one notification
        for other in state.store.delete_same_phone(&token, key).await? {
            tracing::info!(token = %redact6(&other), now = %environment, "same phone's other token dropped");
        }
    }
    // the key is the phone's own business: the answer only says its pushes are sealed now
    if device.remove("push_key").is_some() {
        device.insert("sealed".into(), Value::Bool(true));
    }
    device.remove("device_id");
    tracing::info!(token = %redact6(&token), env = %environment, agents = ?J(&agent_ids), "device registered");
    let reachable = match environment.as_str() {
        "relay" => state.push_service.is_some(),
        "fcm" => state.fcm.is_some(),
        _ => state.apns.is_some(),
    };
    if !reachable {
        tracing::warn!(token = %redact6(&token), env = %environment,
            "device registered, but this bridge has no way to send to it (no key of its own, no [push] service_url)");
    }
    if let Some(previous) = previous_token(body.previous.as_deref(), &environment).filter(|p| *p != token) {
        // the same phone's former token: forgotten now rather than told too until its push fails
        if state.store.delete_device_in(&previous, &environment).await? {
            tracing::info!(token = %redact6(&previous), env = %environment, "previous device token dropped");
        }
    }
    if environment == "relay" && crate::relay::is_first_format(&token) {
        // the relay's first format, until its end: used, and the app asked for a new one at its next refresh
        tracing::warn!(token = %redact6(&token), "first-format relay token (r1): the app is asked for a new one");
        device.insert("renew".into(), Value::Bool(true));
    }
    Ok(web::ok(Value::Object(device)))
}

/// The former token a registration names, written the way its environment keeps tokens (APNs' in lowercase hex).
fn previous_token(given: Option<&str>, environment: &str) -> Option<String> {
    let token = given?.trim().replace([' ', '<', '>'], "");
    if token.is_empty() {
        return None;
    }
    Some(if environment == "sandbox" || environment == "production" { token.to_lowercase() } else { token })
}

async fn delete_device(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Response> {
    let token = token.trim().to_string();
    if state.store.delete_device(&token).await? || state.store.delete_device(&token.to_lowercase()).await? {
        tracing::info!(token = %redact6(&token), "device removed");
    }
    Ok(web::no_content())
}

async fn get_outbox_audio(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let row = state.store.get_outbox(&item_id).await?.ok_or_else(HttpError::not_found)?;
    let path = state.outbox.audio_file(&item_id);
    if !std::path::Path::new(&path).exists() {
        let Some(task) = state.outbox.ensure_audio(&row, None) else {
            return Err(HttpError::new(404, "no audio for this message"));
        };
        if tokio::time::timeout(Duration::from_secs(20), task).await.is_err() {
            let mut response = web::json_response(202, &json!({"status": "pending"}));
            response.headers_mut().insert("retry-after", HeaderValue::from_static("3"));
            return Ok(response);
        }
        if !std::path::Path::new(&path).exists() {
            return Err(HttpError::new(503, "audio synthesis failed"));
        }
    }
    Ok(web::file_response(&path, "audio/mpeg", Some(&format!("{item_id}.mp3")), &[], &headers).await)
}

/// A file an agent pointed to with « MEDIA:<path> »: under `[media] roots` (and the bridge's audio and pages), or in
/// the places of the agent `agent` names (sent_files.rs: its sandbox's /envoi, its workspace…), from the bridge's
/// copy. An app that names no agent (before 2026-10-22) gets such a copy only when a single agent has that path.
async fn get_media(State(state): State<AppState>, q: QueryMap, headers: HeaderMap) -> ApiResult<Response> {
    let path = web::query_str(&q, "path", true, Some(1024))?.unwrap_or_default();
    let agent = web::query_str(&q, "agent", false, Some(200))?.filter(|a| !a.is_empty());
    // a page of a relative's family agent: from its owner's bridge (agent_shares.rs)
    let response = match crate::agent_shares::relay_page(&state, &path).await {
        Some(answer) => answer?,
        None => media_file(&state, &path, agent, &headers, true).await?,
    };
    if response.status().is_success() {
        if crate::page_store::page_of_path(&path).is_some() {
            crate::beta_measures::note(&state.config(), |f| f.agent_page = true);
        } else if !path.starts_with(crate::agent_tools::MEDIA_PREFIX) && !path.starts_with(crate::maps::PREFIX) {
            crate::beta_measures::note(&state.config(), |f| f.file = true);
        }
    }
    Ok(response)
}

/// The file `/v1/media` serves for `path` (of agent `agent`): also what a relative opens of a personal agent shared
/// with her, once agent_feed.rs found it in a message she may read (`seed` is false there: a private page's store
/// never leaves the place).
pub async fn media_file(
    state: &AppState,
    path: &str,
    agent: Option<String>,
    headers: &HeaderMap,
    seed: bool,
) -> ApiResult<Response> {
    let path = path.to_string();
    let config = state.config();
    let host = match crate::agent_tools::served_media(&config, &path) {
        Some(host) => host,
        None => {
            let agent_cfg = match agent.as_deref() {
                Some(name) => match config.agent(Some(name)) {
                    Some(agent) => Some(agent.clone()),
                    None => {
                        tracing::warn!(
                            target: "bipbridge::media",
                            agent = %name,
                            path = %path,
                            why = "unknown agent",
                            "media file asked for and not found"
                        );
                        return Err(HttpError::not_found());
                    }
                },
                None => None,
            };
            let (c, p) = (config.clone(), path.clone());
            let found = tokio::task::spawn_blocking(move || match &agent_cfg {
                Some(agent) => crate::sent_files::for_media(&c, agent, &p),
                None => crate::sent_files::find_unique(&c, &p).ok_or_else(|| "no agent named, no single copy".into()),
            })
            .await
            .map_err(anyhow::Error::from)?;
            match found {
                Ok(copy) => copy.to_string_lossy().into_owned(),
                Err(why) => {
                    tracing::warn!(
                        target: "bipbridge::media",
                        agent = agent.as_deref().unwrap_or("-"),
                        path = %path,
                        why = %why,
                        "media file asked for and not found"
                    );
                    return Err(HttpError::not_found());
                }
            }
        }
    };
    let mut extra = vec![("x-content-type-options", "nosniff".to_string())];
    if host.to_lowercase().ends_with(".html") {
        // A page an agent made (or an .html file from its sandbox): never a document of this origin, even opened by
        // hand; kept by the app but asked again each time (its ETag: a new version shows, the same one is a 304).
        extra.push(("content-security-policy", format!("sandbox allow-scripts; {}", crate::pages::POLICY)));
        extra.push((crate::pages::DNS_PREFETCH.0, crate::pages::DNS_PREFETCH.1.into()));
        extra.push(("cache-control", "no-cache".into()));
    } else if crate::media::is_document(&host) {
        extra.push(("content-security-policy", "sandbox; default-src 'none'".into()));
    }
    let media_type = crate::media::content_type(&host);
    // one of this bridge's pages for its owner: with its store as it stands (page_store.rs `served`: a read when it
    // opens answers at once, before its first read through the door). Never for a read-only shared agent (`seed == false`).
    if seed {
        let (c, p, h) = (config.clone(), path.clone(), host.clone());
        let seeded = tokio::task::spawn_blocking(move || crate::page_store::served(&c, &p, &h))
            .await
            .map_err(anyhow::Error::from)?;
        if let Some((page, modified)) = seeded {
            return Ok(web::content_response(page, modified, &media_type, Some(&py::basename(&host)), &extra, headers));
        }
    }
    Ok(web::file_response(&host, &media_type, Some(&py::basename(&host)), &extra, headers).await)
}

/// The pages an agent made (each one's `path` is for `/v1/media`), the last changed first.
async fn list_pages(State(state): State<AppState>, q: QueryMap) -> ApiResult<Response> {
    let agent = web::query_required(&q, "agent")?;
    let config = state.config();
    let agent_cfg = agent_or_404(&config, Some(&agent))?;
    let (c, name) = (config.clone(), agent_cfg.name.clone());
    let found = tokio::task::spawn_blocking(move || crate::pages::list_pages(&c, &name))
        .await
        .map_err(anyhow::Error::from)?;
    let pages: Vec<Value> = found
        .iter()
        .map(|p| {
            let mut out = Map::new();
            for k in ["page", "path", "title", "created", "updated", "version", "bytes"] {
                out.insert(k.into(), p.get(k).cloned().unwrap_or(Value::Null));
            }
            // its place in the Carnet, when it has one; made in a shared conversation, at whose request (shared_pages.rs)
            for k in ["notebook", "private", "group", "asked_by"] {
                if let Some(v) = p.get(k) {
                    out.insert(k.into(), v.clone());
                }
            }
            // 1.2: a page goes by itself 7 days after its last change unless it stays (pages.rs `stays`): its signet,
            // why it stays, and when it goes
            let page = crate::tools_knowledge::str_or_empty(p.get("page"));
            out.insert("kept".into(), json!(p.get("kept").map(crate::py::truthy).unwrap_or(false)));
            out.insert("kept_by".into(), p.get("kept_by").cloned().unwrap_or(Value::Null));
            out.insert("stays".into(), json!(crate::pages::stays(&config, &agent_cfg.name, &page, p)));
            out.insert("expires_at".into(), json!(crate::pages::expires_at(&config, &agent_cfg.name, &page, p)));
            Value::Object(out)
        })
        .collect();
    Ok(web::ok(json!({"pages": pages})))
}

/// The signet of a page (1.2, `{kept: bool}`): kept, it never goes by itself; taken off, it goes 7 days after its last
/// change unless something else keeps it (pages.rs `stays`).
async fn keep_page(
    State(state): State<AppState>,
    Path(page): Path<String>,
    q: QueryMap,
    crate::web::JsonObject(body): crate::web::JsonObject,
) -> ApiResult<Response> {
    let agent = web::query_required(&q, "agent")?;
    let config = state.config();
    let agent_cfg = agent_or_404(&config, Some(&agent))?;
    let kept = body.get("kept").and_then(Value::as_bool).ok_or_else(|| HttpError::new(400, "kept: true or false"))?;
    let (c, name, p) = (config.clone(), agent_cfg.name.clone(), page.clone());
    let done = tokio::task::spawn_blocking(move || crate::pages::set_kept(&c, &name, &p, kept.then_some("person")))
        .await
        .map_err(anyhow::Error::from)?;
    if done.is_err() {
        return Err(HttpError::not_found());
    }
    tracing::info!(agent = %agent_cfg.name, page = %page, kept, "agent page: signet");
    Ok(web::ok(json!({"page": page, "kept": kept})))
}

async fn delete_page(State(state): State<AppState>, Path(page): Path<String>, q: QueryMap) -> ApiResult<Response> {
    let agent = web::query_required(&q, "agent")?;
    let config = state.config();
    let agent_cfg = agent_or_404(&config, Some(&agent))?;
    let (c, name, p) = (config.clone(), agent_cfg.name.clone(), page.clone());
    let deleted =
        tokio::task::spawn_blocking(move || crate::pages::delete(&c, &name, &p)).await.map_err(anyhow::Error::from)?;
    if !deleted {
        return Err(HttpError::not_found());
    }
    tracing::info!(agent = %agent_cfg.name, page = %page, "agent page deleted");
    Ok(web::ok(json!({"deleted": page})))
}

/// What `/v1/status` reports when an agent's `/v1/capabilities` probe times out after 5 s:
/// if the agent has an active turn or tool call running (e.g. a long podcast on a 2-vCPU server),
/// it is busy, NOT down (`ok: true, busy: true`) so apps never flash « Hors ligne ».
fn hermes_timeout_status(busy: bool) -> Value {
    if busy {
        json!({"ok": true, "busy": true})
    } else {
        json!({"ok": false, "error": "TimeoutError"})
    }
}

/// Is each agent's Hermes up, and does the model answer? Lets the app tell « server down » from « model
/// down » (its machine off, an expired API key).
/// `?agent=<name>`: that agent's Hermes only (the app refreshes one agent at a time).
async fn status(State(state): State<AppState>, headers: HeaderMap, q: QueryMap) -> ApiResult<Response> {
    let config = state.config();
    let only = match q.get("agent").filter(|a| !a.is_empty()) {
        Some(a) => Some(agent_or_404(&config, Some(a))?.name),
        None => None,
    };
    let wanted = |name: &String| only.as_ref().is_none_or(|o| o == name);
    let hermes_ok = |agent: AgentConfig| {
        let state = state.clone();
        async move {
            match tokio::time::timeout(Duration::from_secs(5), state.hermes.capabilities(&agent)).await {
                Ok(Ok(_)) => json!({"ok": true}),
                Ok(Err(exc)) => json!({"ok": false, "error": exc.type_name()}),
                Err(_) => hermes_timeout_status(state.hub.agent_running(&agent.name)),
            }
        }
    };
    let model_ok = async {
        let url = config.model_health_url.clone().filter(|u| !u.is_empty())?;
        let mut request = state.http.get(&url).timeout(Duration::from_secs(5));
        if let Some(key) = config.model_health_key.as_deref().filter(|k| !k.is_empty()) {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        Some(match request.send().await {
            Ok(resp) => json!({"ok": resp.status().as_u16() < 400, "status": resp.status().as_u16()}),
            Err(exc) => json!({"ok": false, "error": crate::hermes::httpx_error_name(&exc)}),
        })
    };
    let names: Vec<String> = config.agents.keys().filter(|n| wanted(n)).cloned().collect();
    let checks =
        futures::future::join_all(config.agents.iter().filter(|(n, _)| wanted(n)).map(|(_, a)| hermes_ok(a.clone())));
    let (results, model) = tokio::join!(checks, model_ok);
    let restarts = crate::agent_restart::status_fields(&config);
    // work going on in the background, for the home's row (bg_work.rs): its tasks and the sub-agents last seen at work
    let at_work = {
        let c = config.clone();
        tokio::task::spawn_blocking(move || crate::jobs::at_work(&c)).await.unwrap_or_default()
    };
    let now = crate::py::time_time();
    let agents: Map<String, Value> = names
        .into_iter()
        .zip(results)
        .map(|(name, mut result)| {
            if let Some(last) = restarts.get(&name) {
                result["last_restart"] = last.clone(); // {at, reason}: diagnostics (agent_restart.rs)
            }
            let background = at_work.get(&name).copied().unwrap_or(0) + crate::bg_work::seen_subagents(&name, now);
            if background > 0 {
                result["background"] = json!(background);
            }
            (name, result)
        })
        .collect();
    let mut body = json!({"agents": agents, "model": model, "protected": config.hermes.isolated});
    // the oldest app builds this bridge works with (app_floor.rs): only to an app that says its build (1.1 and later)
    if let Some(floor) = crate::app_floor::for_request(&config.app_floor, &headers) {
        body["app_floor"] = floor;
    }
    Ok(crate::app_floor::vary(web::ok(body)))
}

/// The LAN door as it is now (address, certificate): the app refreshes it while the tailnet works.
async fn pairing(State(state): State<AppState>) -> ApiResult<Response> {
    Ok(web::ok(json!({"lan": lan_info(&state.config())})))
}

async fn watch_run(State(state): State<AppState>, Json(body): Json<WatchRequest>) -> ApiResult<Response> {
    let agent = agent_or_404(&state.config(), Some(&body.agent))?;
    let run_id = check_run_id(&body.run_id)?;
    let session_id = body.session_id.as_deref().filter(|s| !s.is_empty() && SESSION_ID.is_match(s));
    let sub = state.hub.watch(&agent, &run_id, session_id, true);
    Ok(web::ok(
        json!({"watching": true, "agent": agent.name, "run_id": run_id, "followers": sub.followers(), "finished": sub.finished()}),
    ))
}

/// The app follows a run through the bridge (SSE): the bridge holds the single Hermes subscription,
/// replays the run from its start (re-attaching after a disconnect is exact), and knows whether
/// someone is watching, so approvals and « reply ready » are pushed only when nobody is.
async fn run_events(State(state): State<AppState>, Path(run_id): Path<String>, q: QueryMap) -> ApiResult<Response> {
    let agent = web::query_required(&q, "agent")?;
    // a shared agent's turn: its words from the owner's bridge (`thread`: her conversation, agent_shares.rs)
    if let (true, Some(cid)) = (agent.contains(crate::households::SEPARATOR), q.get("thread")) {
        let run_id = check_run_id(&run_id)?;
        // what the agent does now, reduced on the owner's side, for an app that asks for it (turn_status.rs)
        let asked = if q.get("status").is_some_and(|v| v == "1") { "?status=1" } else { "" };
        return crate::agent_shares::relay_stream(&state, &agent, cid, &format!("runs/{run_id}/events{asked}")).await;
    }
    let session_id = web::query_str(&q, "session_id", false, Some(200))?;
    let agent_cfg = agent_or_404(&state.config(), Some(&agent))?;
    let run_id = check_run_id(&run_id)?;
    if let Some(s) = session_id.as_deref() {
        if !SESSION_ID.is_match(s) {
            return Err(HttpError::new(400, "invalid session_id"));
        }
    }
    let listener = state.hub.subscribe(&agent_cfg, &run_id, "app", true);
    if let Some(s) = session_id.filter(|s| !s.is_empty()) {
        listener.sub.set_session_id(Some(s));
    }
    // a family agent's common conversation: its cards say whose turn they are (family_thread.rs)
    let config = state.config();
    let by = crate::family_thread::is_common(&config, &agent_cfg.name).then(|| {
        crate::family_thread::author_of(&config, &agent_cfg.name, &run_id, &state.households.name())
            .by_of(crate::family_thread::CREATOR)
    });
    // what the agent does now (turn_status.rs): only for an app that reads it
    let status = q.get("status").is_some_and(|v| v == "1");
    Ok(listener_events_with(listener, by, status))
}

#[derive(Deserialize)]
struct BrakeRequest {
    action: String,
}

impl Validate for BrakeRequest {}

/// « Je tourne en rond » answered (turn_status.rs `looping`, runs.rs `brake_action`): `continue` (this turn's limits
/// raised once) or `stop` (the brake's stop at once, with its rescue turn).
async fn run_brake(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
    q: QueryMap,
    Json(body): Json<BrakeRequest>,
) -> ApiResult<Response> {
    let agent = web::query_required(&q, "agent")?;
    let agent_cfg = agent_or_404(&state.config(), Some(&agent))?;
    let run_id = check_run_id(&run_id)?;
    match state.hub.brake_action(&agent_cfg.name, &run_id, &body.action) {
        Ok(answer) => Ok(web::ok(answer)),
        Err((status, code)) => Err(HttpError::new(status, code)),
    }
}

/// A listener of the run hub as the SSE the app reads (`event: <type>`, `data: <json>`, a keepalive comment every
/// 25 s): the bridge's `GET /v1/runs/{id}/events`. Each text comes whole, once written (runs.rs `WholeWords`). `by` on
/// its cards (`approval.request`, `clarify.request`): whose turn it is; `status`: with the run's `turn.status` events
/// (turn_status.rs), which an app asks for (`status=1`): an iPhone app from before them takes an unknown event for
/// « not words » and drops its working line during a pause in the reply.
pub fn listener_events_with(mut listener: crate::runs::Listener, by: Option<Value>, status: bool) -> Response {
    let events = async_stream::stream! {
        // the keepalive 25 s after the last bytes written, whatever the stream left out meanwhile (a status for an app
        // that doesn't read them: review B2, 17/11; R3 of 16/11)
        let every = Duration::from_secs_f64(SSE_KEEPALIVE_SECONDS);
        let mut due = tokio::time::Instant::now() + every;
        // each text whole, once written (runs.rs `WholeWords`)
        let mut whole = crate::runs::WholeWords::of_run(&listener.sub);
        loop {
            let (events, end) = match tokio::time::timeout_at(due, listener.queue.recv()).await {
                Err(_) => {
                    due = tokio::time::Instant::now() + every;
                    yield Ok::<_, std::io::Error>(bytes::Bytes::from_static(b": keepalive\n\n"));
                    continue;
                }
                Ok(None) | Ok(Some(None)) => (whole.rest(), true),
                Ok(Some(Some(event))) => (whole.pass(event), false),
            };
            for event in events.into_iter().filter(|e| crate::turn_status::crosses(&e.r#type, status)) {
                due = tokio::time::Instant::now() + every;
                let card = ["approval.request", "clarify.request"].contains(&event.r#type.as_str());
                let data = match (&by, card) {
                    (Some(by), true) => {
                        let mut data = event.data.clone();
                        data.insert("by".into(), by.clone());
                        py::Dumps::new().unicode().dumps(&Value::Object(data))
                    }
                    _ if event.raw.is_empty() => py::Dumps::new().unicode().dumps(&Value::Object(event.data.clone())),
                    _ => event.raw.clone(),
                };
                let data = data.replace('\n', "\ndata: ");
                yield Ok(bytes::Bytes::from(format!("event: {}\ndata: {}\n\n", event.r#type, data)));
            }
            if end {
                break;
            }
        }
        listener.close();
    };
    let response = Response::new(Body::from_stream(events));
    with_headers(
        response,
        &[
            ("content-type", "text/event-stream; charset=utf-8".into()),
            ("cache-control", "no-store".into()),
            ("x-accel-buffering", "no".into()),
        ],
    )
}

/// `POST /v1/approve` for a card of the bridge's own (`bip-…`): its module answers it. None: not one of them.
async fn bridge_card(
    state: &AppState,
    agent: &AgentConfig,
    run_id: &str,
    body: &ApproveRequest,
) -> ApiResult<Option<Response>> {
    // a form to a site not allowed yet, an event deleted or a Google Calendar write (person_ok.rs): « Oui »,
    // « Toujours autoriser » where offered, « Non »
    if let Some(id) = run_id.strip_prefix(crate::person_ok::RUN_PREFIX) {
        return Ok(Some(match crate::person_ok::answer(&state.config(), &agent.name, id, &body.choice, "notification") {
            Some((choice, done)) => {
                if done {
                    // an owner's « Oui » asked her phone to delete an event: woken to do it now
                    let (push, to) = (state.push.clone(), agent.name.clone());
                    tokio::spawn(async move { push.notify_silent(&to, "calendar", crate::Dict::new()).await });
                }
                Ok(web::ok(json!({"ok": true, "choice": choice})))
            }
            None => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // a tool asked in the conversation (tool_asks.rs): an older app's « Oui, vas-y » turns on what the bridge can alone
    if let Some(id) = run_id.strip_prefix(crate::tool_asks::RUN_PREFIX) {
        return Ok(Some(crate::tool_asks::approve(state, id, &body.choice).await?));
    }
    // a secret card (secrets.rs): refused here; the value only comes through the app's secure field
    if let Some(id) = run_id.strip_prefix(crate::secrets::RUN_PREFIX) {
        if body.choice.trim().to_lowercase() != "deny" {
            return Err(HttpError::json(409, json!({"code": "needs_secure_field"})));
        }
        return Ok(Some(if crate::secrets::deny(&state.config(), Some(&agent.name), id, "notification") {
            Ok(web::ok(json!({"ok": true, "choice": "deny"})))
        } else {
            Err(HttpError::new(404, "no such request (answered already?)"))
        }?));
    }
    // a connector's approval card (connectors.rs)
    if let Some(id) = run_id.strip_prefix(crate::connectors::RUN_PREFIX) {
        let allow = crate::card_place::allowed(&body.choice); // an unknown word: refused
        return Ok(Some(crate::connectors::answered_response(
            crate::connectors::answer(state, id, allow, "notification").await,
            allow,
        )?));
    }
    // the routines' time zone after a trip (dates/mod.rs, 1.2: a card in the main conversation, the Boîte's before)
    if let Some(id) = run_id.strip_prefix(crate::dates::RUN_PREFIX) {
        return Ok(Some(crate::dates::approve(state, id, &body.choice).await?));
    }
    // « Trouver une date » (meet.rs, 1.2: a card in the main conversation, the Boîte's before): its step with the
    // slots ticked, or « Non merci »
    if let Some(id) = run_id.strip_prefix(crate::meet::RUN_PREFIX) {
        return Ok(Some(crate::meet::approve(state, id, &body.choice, body.slots.as_deref().unwrap_or_default()).await?));
    }
    // a household's proposal of « Entre tes agents » (rules_live.rs): « D'accord » or « Non merci »
    if let Some(id) = run_id.strip_prefix(crate::rules_live::RUN_PREFIX) {
        return Ok(Some(crate::rules_live::approve(state, id, &body.choice).await?));
    }
    // a tip card (a feature to discover, feature_tips.rs), answered here
    if let Some(id) = run_id.strip_prefix(crate::feature_tips::RUN_PREFIX) {
        return Ok(Some(crate::feature_tips::approve(state, &agent.name, id, &body.choice).await?));
    }
    // a standing mail rule's card (mail_rules.rs): on with « Oui », the mails already there filed by the bridge
    if let Some(id) = run_id.strip_prefix(crate::mail_rules::RUN_PREFIX) {
        let allow = crate::card_place::allowed(&body.choice); // an unknown word: refused
        if allow {
            crate::threads::lab::automation::check(state, agent).await?;
        }
        let (config, name, id) = (state.config(), agent.name.clone(), id.to_string());
        let rule = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<crate::mail_rules::Rule>> {
            let rule = crate::mail_rules::answer(&config, &name, &id, allow, "app")?;
            if let Some(rule) = rule.as_ref().filter(|r| allow && !r.existing_done) {
                crate::mail_rules::start(&config, &rule.id, crate::mailbox::default_connect());
            }
            Ok(rule)
        })
        .await
        .map_err(anyhow::Error::from)??;
        return Ok(Some(match rule {
            Some(rule) => Ok(web::ok(
                json!({"ok": true, "choice": if allow { "once" } else { "deny" }, "count": rule.existing}),
            )),
            None => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // a mail tidy card (archive, mark read, move or trash many e-mails, mail_tidy.rs): done by the bridge on « Oui »
    if let Some(id) = run_id.strip_prefix(crate::mail_tidy::RUN_PREFIX) {
        let allow = crate::card_place::allowed(&body.choice); // an unknown word: refused
        if allow {
            crate::threads::lab::automation::check(state, agent).await?;
        }
        let (config, name, id) = (state.config(), agent.name.clone(), id.to_string());
        let job = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<crate::mail_tidy::Job>> {
            let job = crate::mail_tidy::answer(&config, &name, &id, allow, "app")?;
            if let Some(job) = job.as_ref().filter(|_| allow) {
                crate::mail_tidy::start(&config, &job.id, crate::mailbox::default_connect());
            }
            Ok(job)
        })
        .await
        .map_err(anyhow::Error::from)??;
        return Ok(Some(match job {
            Some(job) => {
                Ok(web::ok(json!({"ok": true, "choice": if allow { "once" } else { "deny" }, "count": job.uids.len()})))
            }
            None => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // a routine an agent proposed, started by an e-mail or a link (triggers.rs): on with « Oui », forgotten with « Non »,
    // as a routine's card (routines.rs): any other word (empty, unknown, another card's) changes nothing
    if let Some(id) = run_id.strip_prefix(crate::triggers::RUN_PREFIX) {
        let choice = body.choice.trim().to_lowercase();
        let allow = matches!(choice.as_str(), "once" | "session" | "always");
        if !allow && !crate::routines::refuses(&choice) {
            return Err(HttpError::new(422, "choice: once or deny"));
        }
        let (config, name, id) = (state.config(), agent.name.clone(), id.to_string());
        let answered = tokio::task::spawn_blocking(move || crate::triggers::try_answer(&config, &name, &id, allow))
            .await
            .map_err(anyhow::Error::from)??;
        return Ok(Some(match answered {
            Some(_) => Ok(web::ok(json!({"ok": true, "choice": if allow { "once" } else { "deny" }}))),
            None => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // « Passer par mon téléphone pour <site> ? » (phone_exit): the session the phone now carries, in the answer
    if let Some(id) = run_id.strip_prefix(crate::phone_exit::store::RUN_PREFIX) {
        let (config, name, id, choice) = (state.config(), agent.name.clone(), id.to_string(), body.choice.clone());
        let answered = tokio::task::spawn_blocking(move || {
            crate::phone_exit::agent::answer(&config, &name, &id, &choice, "notification")
        })
        .await
        .map_err(anyhow::Error::from)??;
        return Ok(Some(match answered {
            // (1.2: an older app's « Toujours » is a plain « Oui », phone_exit/agent.rs `answer`)
            Some(Some(session)) => Ok(web::ok(json!({"ok": true, "choice": "once",
                "exit": {"session": session.json(), "tunnel": "/v1/exit/tunnel"}}))),
            Some(None) => Ok(web::ok(json!({"ok": true, "choice": "deny"}))),
            None => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // « Réparer / Arrêter » or « Garder ? » (task_frame.rs): « Réparer » starts ONE turn of its agent
    if let Some(id) = run_id.strip_prefix(crate::task_frame::RUN_PREFIX) {
        if crate::task_frame::fix_by(&state.config(), &agent.name, id).is_some() {
            // a routine a family member asked for: hers to answer, from her bridge (review C7)
            return Err(HttpError::new(403, "this card is a family member's: they answer it"));
        }
        return Ok(Some(crate::task_frame::approve(state, agent, id, &body.choice).await?));
    }
    // an offer to act its agent made (plans/offers.rs): « Oui » done by the bridge or one turn of the agent
    if let Some(id) = run_id.strip_prefix(crate::plans::offers::RUN_PREFIX) {
        return Ok(Some(crate::plans::offers::approve(state, agent, id, &body.choice).await?));
    }
    // a plan its agent proposed (plans.rs): « Prévoir » sets its moments (but those unticked), « Non merci » forgets it
    if let Some(id) = run_id.strip_prefix(crate::plans::RUN_PREFIX) {
        let skip = body.skip.clone().unwrap_or_default();
        return Ok(Some(crate::plans::approve(state, agent, id, &body.choice, &skip).await?));
    }
    // the cards of a routine its agent made or wants changed (routines.rs `try_answer`): only a « Oui » starts it or applies
    // the change; only a « Non » deletes one that never started or drops the change; any other answer changes nothing
    if let Some(id) = run_id.strip_prefix(crate::routines::RUN_PREFIX) {
        if crate::routines::card_by(&state.config(), &agent.name, id).is_some() {
            // a family member asked for it: hers to answer, from her bridge (family_thread.rs)
            return Err(HttpError::new(403, "this card is a family member's: they answer it"));
        }
        return Ok(Some(routine_card(state, agent, id, &body.choice).await?));
    }
    // someone of the family has this agent act (family_cards.rs): « Oui » does it, once
    if let Some(id) = run_id.strip_prefix(crate::family_cards::RUN_PREFIX) {
        return Ok(Some(crate::family_cards::approve(state, &agent.name, id, &body.choice).await?));
    }
    // agents at their cap of messages between them (agent_hops.rs): « Oui » is « Continuer », the chain starts over
    if let Some(id) = run_id.strip_prefix(crate::agent_hops::RUN_PREFIX) {
        let allow = crate::card_place::allowed(&body.choice.trim().to_lowercase());
        let (config, name, id) = (state.config(), agent.name.clone(), id.to_string());
        let answered = tokio::task::spawn_blocking(move || crate::agent_hops::answer(&config, &name, &id, allow))
            .await
            .map_err(anyhow::Error::from)?;
        return Ok(Some(match answered {
            Some(_) => Ok(web::ok(json!({"ok": true, "choice": if allow { "once" } else { "deny" }}))),
            None => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // a card payment waiting for the person while nobody followed its turn (card_pay.rs `urgent`): its code came
    // first (`/v1/vault/payments/<id>/approve`); « Non » refuses it
    if let Some(id) = run_id.strip_prefix(crate::card_pay::URGENT_PREFIX) {
        let allow = crate::card_place::allowed(&body.choice);
        return Ok(Some(match crate::card_pay::answer_card(&agent.name, id, allow) {
            Ok(()) => Ok(web::ok(json!({"ok": true, "choice": if allow { "once" } else { "deny" }}))),
            Err((status, why)) => Err(HttpError::new(status, why)),
        }?));
    }
    // the « Panier prêt » of a payment come too late (urgent_pay.rs): answered, gone (the app opened the shop itself)
    if let Some(id) = run_id.strip_prefix(crate::urgent_pay::CART_PREFIX) {
        let allow = crate::card_place::allowed(&body.choice);
        let (config, name, id) = (state.config(), agent.name.clone(), id.to_string());
        let answered = tokio::task::spawn_blocking(move || crate::urgent_pay::answer(&config, &name, &id))
            .await
            .map_err(anyhow::Error::from)?;
        return Ok(Some(match answered {
            true => Ok(web::ok(json!({"ok": true, "choice": if allow { "once" } else { "deny" }}))),
            false => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // what a turn nobody followed asked (held_approvals.rs): « Oui » lets the agent do exactly that once, as it goes on
    if let Some(id) = run_id.strip_prefix(crate::held_approvals::RUN_PREFIX) {
        if crate::held_approvals::durable(run_id) {
            if !crate::threads::lab::enabled() {
                return Err(HttpError::new(423, "Unavailable approval"));
            }
            let choice = body.choice.trim().to_lowercase();
            let allow = matches!(choice.as_str(), "once" | "session" | "always");
            if !allow && !crate::routines::refuses(&choice) {
                return Err(HttpError::new(422, "choice: once or deny"));
            }
            let resume = crate::held_approvals::deferred::answer(state, agent, id, allow).await?;
            return Ok(Some(web::ok(json!({"ok":true, "choice":if allow {"once"} else {"deny"},
                "verification_required": allow && !resume}))));
        }
        if !crate::held_approvals::book_available(state, agent) {
            return Err(HttpError::new(423, "Unavailable approval"));
        }
        let allow = crate::card_place::allowed(&body.choice); // an unknown word: refused
        let (config, name, id) = (state.config.clone(), agent.name.clone(), id.to_string());
        let answered = tokio::task::spawn_blocking(move || crate::held_approvals::answer(&config.get(), &name, &id, allow))
            .await
            .map_err(anyhow::Error::from)?;
        return Ok(Some(match answered {
            Some(_) => Ok(web::ok(json!({"ok": true, "choice": if allow { "once" } else { "deny" }}))),
            None => Err(HttpError::new(404, "no such request (answered already?)")),
        }?));
    }
    // a space card (what to keep when the place fills up, storage_watch.rs), answered here
    if let Some(id) = run_id.strip_prefix(crate::storage_watch::RUN_PREFIX) {
        return Ok(Some(crate::storage_watch::approve(state, agent, id, &body.choice).await?));
    }
    Ok(None)
}

/// The card of a routine its agent made or wants changed (`bip-rout-<id>`), answered by whoever it is for: this place's
/// person (`/v1/approve`), or the family member who asked for it (agent_shares.rs, family_thread.rs).
pub(crate) async fn routine_card(state: &AppState, agent: &AgentConfig, id: &str, choice: &str) -> ApiResult<Response> {
    let choice = choice.trim().to_lowercase();
    if !crate::routines::known_choice(&choice) {
        return Err(HttpError::new(422, "choice: once or deny"));
    }
    let (config, name, id, given) = (state.config(), agent.name.clone(), id.to_string(), choice.clone());
    let answered = tokio::task::spawn_blocking(move || crate::routines::try_answer(&config, &name, &id, &given))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(crate::routines::storage_http)?;
    if let Some(r) = answered.as_ref().filter(|r| crate::routines::lapsed(r)) {
        // a one-time routine started after its time: not run, one line in the Boîte (O-5)
        crate::routines::tell_done(state, agent, r, crate::routines::Done::Lapsed, None).await;
    }
    match answered {
        Some(r) => Ok(web::ok(json!({"ok": true, "choice": choice, "muted": r.muted}))),
        None => Err(HttpError::new(404, "no such request (answered already?)")),
    }
}

/// A card of the bridge's own answered by the bridge itself, as `/v1/approve` would (approval_level.rs: a
/// non-critical card, the one rule). True when it was answered.
pub(crate) async fn answer_bridge_card(state: &AppState, agent: &AgentConfig, run_id: &str, choice: &str) -> bool {
    if crate::held_approvals::durable(run_id) {
        return false; // a deferred decision requires the authenticated owner
    }
    let body = ApproveRequest {
        agent: agent.name.clone(),
        run_id: run_id.to_string(),
        choice: choice.to_string(),
        request_id: None,
        answer: None,
        skip: None,
        slots: None,
    };
    let config = state.config();
    let cards = crate::card_place::bridge_cards(state, &config, Some(&agent.name));
    let shown = cards.iter().find(|c| c.get("run_id").and_then(Value::as_str) == Some(run_id));
    match bridge_card(state, agent, run_id, &body).await {
        Ok(Some(r)) if r.status().is_success() => {
            crate::card_place::answered_via(state, agent, run_id, choice, Some("auto"), shown).await;
            true
        }
        Ok(_) => false,
        Err(err) => {
            tracing::warn!(agent = %agent.name, run_id, error = ?err, "card not answered by the approval level");
            false
        }
    }
}

async fn approve(State(state): State<AppState>, Json(body): Json<ApproveRequest>) -> ApiResult<Response> {
    let config = state.config();
    if config.agent(Some(&body.agent)).is_none() && crate::agent_shares::is_shared_with_me(&config, &body.agent) {
        // an agent a relative shares with this person: her answer goes to their bridge (agent_shares.rs)
        let run_id = check_run_id(&body.run_id)?;
        let mut choice = body.choice.trim().to_lowercase();
        if body.answer.is_none() && (choice == "session" || choice == "always") {
            choice = "once".into();
        }
        let (answer, request) = (body.answer.as_deref(), body.request_id.as_deref());
        return crate::agent_shares::approve_mine(&state, &body.agent, &run_id, &choice, answer, request).await;
    }
    let agent = agent_or_404(&config, Some(&body.agent))?;
    let run_id = check_run_id(&body.run_id)?;
    if crate::agent_shares::relative_run(&config, &run_id) {
        return Err(HttpError::new(403, "a relative's turn: they answer its approvals"));
    }
    // a card of the bridge's own, answered here; then gone from the Boîte and the conversation on every device
    // (a card that folds several requests of the same kind: each of them, card_place.rs `fold`)
    if run_id.starts_with("bip-") {
        // Check the presented leader before expanding a historical group.
        if let Some(id) = run_id.strip_prefix(crate::held_approvals::RUN_PREFIX) {
            if body.request_id.as_deref().is_some_and(|r| r != id) || body.answer.is_some() {
                return Err(HttpError::new(409, "Approval identity mismatch"));
            }
        }
        let members = crate::card_place::members(&state, &agent.name, &run_id);
        let choice = body.choice.trim().to_lowercase();
        // the cards as shown, before the answer takes them away: what each asked is kept with its decision
        let cards = crate::card_place::bridge_cards(&state, &config, Some(&agent.name));
        // (1.2: no card offers « Toujours » any more, Alex 29/11: an older app's `always` is a plain « Oui » there,
        // nothing kept for good)
        let mut first: Option<ApiResult<Option<Response>>> = None;
        for member in &members {
            let shown = cards.iter().find(|c| c.get("run_id").and_then(Value::as_str) == Some(member.as_str()));
            let answered = bridge_card(&state, &agent, member, &body).await;
            if matches!(&answered, Ok(Some(r)) if r.status().is_success()) {
                crate::card_place::answered_via(&state, &agent, member, &choice, None, shown).await;
                if first.as_ref().is_none_or(|f| !matches!(f, Ok(Some(r)) if r.status().is_success())) {
                    first = Some(answered); // the answer of the first request done stands for the card
                }
            } else if first.is_none() {
                first = Some(answered);
            }
        }
        if let Some(response) = first.transpose()?.flatten() {
            return Ok(response);
        }
    }
    let request_id = body.request_id.as_deref();
    let (kind, mut value) = match &body.answer {
        Some(answer) => ("clarify", answer.trim().to_string()),
        None => ("approval", body.choice.trim().to_lowercase()),
    };
    // 1.2 (Alex 29/11): no « Oui, pour cette conversation » nor « Toujours » any more: an older app's `session` or
    // `always` is a plain « Oui », nothing kept for good, neither by Hermes nor here (runs.rs `offered_choices`,
    // `without_always`)
    if kind == "approval" && (value == "session" || value == "always") {
        value = "once".into();
    }
    let waiting = |p: &Map<String, Value>| {
        p.get("run_id").and_then(Value::as_str) == Some(run_id.as_str())
            && (request_id.is_none() || p.get("request_id").and_then(Value::as_str) == request_id)
    };
    let asked = state.hub.pending_questions(&agent.name).into_iter().find(waiting);
    let answered = match kind {
        "clarify" => state.hub.answer_question(&agent, &run_id, request_id, &value).await,
        _ => state.hermes.answer_prompt(&agent, &run_id, kind, &value, request_id).await,
    };
    let (status, payload) = match answered {
        Ok(r) => r,
        Err(exc) if exc.is_transport() => return Err(HttpError::new(502, "your agent isn't answering right now: try again in a moment")),
        Err(exc) => return Err(anyhow::anyhow!(exc).into()),
    };
    if ((200..300).contains(&status) || (status == 409 && request_id.is_some())) && kind == "clarify" {
        // answered on one device: gone from the others' (the thread's `pending.questions`)
        let session = asked.and_then(|q| q.get("session_id").and_then(Value::as_str).map(str::to_string));
        crate::threads::threads_of(&state).touch(&agent.name, session.as_deref(), "answered").await;
        // A15 (#33): a hidden task/routine question also showed where it reports (usually main): touch it too
        if let Some(s) = session.as_deref() {
            let report = crate::card_place::report_of(&state, &agent, s).await;
            if report.as_deref() != Some(s) {
                crate::threads::threads_of(&state).touch(&agent.name, report.as_deref(), "answered").await;
            }
        }
    } else if (200..300).contains(&status) {
        // kept for the conversation, with the request as it was shown (approvals_log.rs)
        let shown = state.hub.pending_approvals(Some(&agent.name)).into_iter().find(waiting);
        let session = shown.as_ref().and_then(|p| p.get("session_id").and_then(Value::as_str).map(str::to_string));
        let mut fields = shown.unwrap_or_default();
        fields.insert("run_id".into(), json!(run_id));
        fields.insert("request_id".into(), json!(request_id));
        fields.insert("choice".into(), json!(body.choice));
        fields.insert("via".into(), json!("notification"));
        fields.remove("created_at");
        if let Err(err) = crate::approvals_log::record(&state.config(), &agent.name, &fields) {
            tracing::warn!(agent = %agent.name, error = %err, "approval decision not kept");
        }
        // a background task's (its conversation hidden): kept where it reports too, whose « Accordé / Refusé » line the
        // person reads (review of 11/12)
        if let Some(s) = session.as_deref() {
            let report = crate::card_place::report_of(&state, &agent, s).await;
            let report = match report {
                Some(r) => Some(r),
                None => {
                    let threads = crate::threads::threads_of(&state);
                    match threads.thread_of(&agent, s).await {
                        Some(t) if t.hidden && t.kind != "main" => match threads.main(&agent).await {
                            Ok(main) => threads.line(&agent, &main).await.ok().and_then(|l| l.last().map(|x| x.session_id.clone())),
                            Err(_) => None,
                        },
                        _ => None,
                    }
                }
            };
            if let Some(report) = report.filter(|r| r != s) {
                let mut there = fields.clone();
                there.insert("session_id".into(), json!(report));
                if let Err(err) = crate::approvals_log::record(&state.config(), &agent.name, &there) {
                    tracing::warn!(agent = %agent.name, error = %err, "approval decision not kept where it reports");
                }
            }
        }
        state.hub.forget_approval(&agent.name, &run_id, request_id);
        // its notification read on every device: the badges count only what the Boîte shows (5/11)
        crate::notifications::read_card(&state, &agent.name, request_id.unwrap_or(&run_id), &run_id).await;
        // the answered item in the conversation on every device (the timeline's approvals log)
        crate::threads::threads_of(&state).touch(&agent.name, session.as_deref(), "answered").await;
        // a background task's: also the conversation it reports to, which showed it too (card_place.rs)
        if let Some(s) = session.as_deref() {
            let report = crate::card_place::report_of(&state, &agent, s).await;
            if report.as_deref() != Some(s) {
                crate::threads::threads_of(&state).touch(&agent.name, report.as_deref(), "answered").await;
            }
        }
    }
    tracing::info!(agent = %agent.name, run_id = %run_id, status = status, kind = kind, "answer forwarded");
    Ok(web::json_response(status, &payload))
}

async fn approvals(State(state): State<AppState>, q: QueryMap) -> ApiResult<Response> {
    let config = state.config();
    let shared = q.get("agent").filter(|a| crate::agent_shares::is_shared_with_me(&config, a)).map(str::to_string);
    let name = match q.get("agent").filter(|a| !a.is_empty() && shared.is_none()) {
        Some(a) => Some(agent_or_404(&config, Some(a))?.name),
        None => None,
    };
    let mut raw_items = if shared.is_some() { Vec::new() } else { state.hub.pending_approvals(name.as_deref()) };
    // a relative's turn with one of this person's agents: theirs to answer, not in this Boîte (agent_shares.rs)
    raw_items
        .retain(|i| !crate::agent_shares::relative_run(&config, i.get("run_id").and_then(Value::as_str).unwrap_or("")));
    // A15 (#28.2): Hermes approvals of hidden tasks/routines report to main/from_session, never exposing hidden session
    let mut items = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        items.push(crate::card_place::with_session(&state, &config, item).await);
    }
    // the approvals of this person's own turns with agents relatives share with her
    if name.is_none() {
        items.extend(crate::agent_shares::pending_mine(shared.as_deref()));
    }
    // the bridge's own cards too (a site for an agent's programs, sandbox_sites.rs)
    if shared.is_none() {
        // each with the conversation it shows in (card_place.rs)
        let cards = crate::card_place::fold(&config, crate::card_place::bridge_cards(&state, &config, name.as_deref()));
        for card in cards {
            items.push(crate::card_place::with_session(&state, &config, card).await);
        }
    }
    // the agents' questions waiting (a run's `clarify.request`, runs.rs `keep_question`): listed in the Boîte beside the
    // approvals, each opening its conversation, gone once answered, skipped or expired (13/11, Alex: a question was never
    // in the Boîte). A relative's turn's are theirs. Their own list: an app from before reads `items` as approvals.
    let mut raw_questions = if shared.is_some() { Vec::new() } else { state.hub.pending_questions_of(name.as_deref()) };
    raw_questions
        .retain(|i| !crate::agent_shares::relative_run(&config, i.get("run_id").and_then(Value::as_str).unwrap_or("")));
    let mut questions = Vec::with_capacity(raw_questions.len());
    for question in raw_questions {
        questions.push(crate::card_place::with_session(&state, &config, question).await);
    }
    // hers in the turns she asked with agents relatives share with her (the family conversation: hers to answer)
    if name.is_none() {
        questions.extend(crate::agent_shares::pending_questions_mine(shared.as_deref()));
    }
    for question in questions.iter_mut() {
        let id = crate::threads::answered_id(
            question.get("run_id").and_then(Value::as_str),
            question.get("request_id").and_then(Value::as_str),
        );
        question.entry("id").or_insert(json!(id));
    }
    for item in items.iter_mut().chain(questions.iter_mut()) {
        if item.get("created_at").is_some_and(Value::is_string) {
            continue; // ISO already (a relayed card)
        }
        let created = item.get("created_at").and_then(Value::as_f64).unwrap_or(0.0);
        let micros = (created * 1_000_000.0).round() as i64;
        let when = chrono::DateTime::<chrono::Utc>::from_timestamp_micros(micros).unwrap_or_default();
        item.insert("created_at".into(), json!(iso(when)));
    }
    if items.iter().any(|i| i.contains_key("bip_offer")) {
        crate::beta_measures::note(&config, |f| f.proposal_shown = true);
    }
    Ok(web::ok(json!({"items": items, "questions": questions})))
}

/// Python's `build_router()`: the core routes, mounted under /v1 behind the bridge key.
pub fn build_router() -> Router<AppState> {
    Router::new()
        .route("/agents", get(list_agents))
        .route("/tts/sentence", post(tts_sentence))
        .route("/tts/prepare", post(tts_prepare))
        .route("/tts/message", post(tts_message))
        .route("/tts/stream", post(tts_stream))
        .route("/files", post(upload_file))
        .route("/devices", post(register_device))
        .route("/devices/{token}", delete(delete_device))
        .route("/outbox/{item_id}/audio", get(get_outbox_audio))
        .route("/media", get(get_media))
        .route("/pages", get(list_pages))
        .route("/pages/{page}", delete(delete_page))
        .route("/pages/{page}/kept", put(keep_page))
        .route("/status", get(status))
        .route("/pairing", get(pairing))
        .route("/watch", post(watch_run))
        .route("/runs/{run_id}/events", get(run_events))
        .route("/runs/{run_id}/brake", post(run_brake))
        .route("/approve", post(approve))
        .route("/approvals", get(approvals))
}

/// What `/health` last learnt of the voice servers (None: never asked yet).
static VOICES_SEEN: std::sync::Mutex<Option<(Option<bool>, Option<bool>)>> = std::sync::Mutex::new(None);
/// How long `/health` waits for the voice servers once it has an answer of before (lab 09/12: a place held at its
/// MemoryHigh slowed the shared Pocket, and every `/health` took its 2 s timeout; the door itself answered at once).
pub const HEALTH_VOICES_WAIT: std::time::Duration = std::time::Duration::from_millis(400);

async fn health(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    let probe = {
        let state = state.clone();
        tokio::spawn(async move {
            let tts = &state.tts;
            let seen = tokio::join!(
                async { tts.pocket_reachable().await },
                async {
                    match tts.server.as_ref() {
                        Some(engine) => tts.reachable(Some(engine)).await,
                        None => None,
                    }
                },
            );
            *VOICES_SEEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(seen);
            seen
        })
    };
    let before = *VOICES_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    // the first time, the answer waits for them (at most their 2 s); then never more than HEALTH_VOICES_WAIT: the
    // last answer stands in, the probe going on to update it
    let (pocket_ok, server_ok) = match before {
        None => probe.await.unwrap_or((None, None)),
        Some(seen) => match tokio::time::timeout(HEALTH_VOICES_WAIT, probe).await {
            Ok(Ok(now)) => now,
            _ => seen,
        },
    };
    let tts = &state.tts;
    let cfg = state.config();
    let rust_on = crate::agent_runtime::all_agents_enabled(&cfg);
    let (engine_ready, engine_checked_at, last_turn) = if rust_on {
        match state.hermes.rust_runtime() {
            Some(rt) => {
                let (ok, checked_at, lt) = rt.health_lightweight().await;
                (ok, Some(checked_at), lt)
            }
            None => (false, Some(crate::py::time_time()), None),
        }
    } else {
        // N11: omit `engine_checked_at` on Hermes seats so `/health` stays byte-deterministic
        // (verified by `tests/app_floor.rs` and unused by seat-agent on Hermes seats).
        (true, None, None)
    };
    // « voice_server »: the person's own voice model (null: none; false: set up, down for now).
    let mut body = json!({
        "ok": true, "version": VERSION, "pocket": pocket_ok,
        "engine": if rust_on { "rust" } else { "hermes" },
        "engine_ready": engine_ready,
        "voice_server": server_ok,
        "apns": state.apns.is_some(), "push": state.push_mode,
        // The app registers with the publisher's relay and sends the relay token (environment « relay »).
        "push_relay": state.push_service.is_some(), "fcm": state.fcm.is_some(),
        "tts_queue": tts.pocket.as_ref().map(|p| p.scheduler.depth()).unwrap_or(0),
        // The space encrypted at rest (space.rs): « on » or « off » (a locked bridge answers « locked » itself).
        "space": crate::space::health_state(),
        // What this bridge offers that the Python one doesn't (the apps hide the rest).
        "features": ["agent_groups", "files_kept", "calendar", "health_categories", "contacts", "time_zone", "message_search", "agent_templates", "agent_create_bip", "agent_catalogue", "agent_notify", "agent_queue", "threads", "notifications", "push_seal"],
    });
    if let Some(checked_at) = engine_checked_at {
        body["engine_checked_at"] = json!(checked_at);
    }
    if let Some((at, ok)) = last_turn {
        body["last_turn_at"] = json!(at);
        body["last_turn_ok"] = json!(ok);
    }
    // The config was broken at start and its last good copy put back (config.rs): {at, broken}, for the app and the
    // seat agent to tell.
    if let Some(restored) = crate::config::restored() {
        body["config_restored"] = restored;
    }
    // A vault with sealed keys (sealed_keys.rs): « vault »: « open » or « locked » and why; nothing when not enrolled.
    if let Value::Object(map) = &mut body {
        map.extend(crate::sealed_keys::health_fields(&state.config()));
    }
    // « Mets à jour l'app » (app_floor.rs): for an app that says its build only, so an older one reads today's answer
    if let Some(floor) = crate::app_floor::for_request(&state.config().app_floor, &headers) {
        if let Some(features) = body["features"].as_array_mut() {
            features.push(json!("app_floor"));
        }
        body["app_floor"] = floor;
    }
    Ok(crate::app_floor::vary(web::ok(body)))
}

/// Live in-process engine probe (`GET /v1/engine/probe`, authenticated with `bridge_key`):
/// executes a fresh short turn inside the running Rust agent engine, verifies live vault access and tool
/// registries, and returns HTTP 503 if the running bridge is still on Hermes or fails the probe (B3 + D1).
async fn engine_probe(State(state): State<AppState>) -> ApiResult<Response> {
    let cfg = state.config();
    if !crate::agent_runtime::all_agents_enabled(&cfg) {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"ok": false, "engine": "hermes", "error": "running bridge is not in rust_agent mode"})),
        )
            .into_response());
    }
    let Some(rt) = state.hermes.rust_runtime() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"ok": false, "engine": "rust", "error": "rust runtime not initialized"})),
        )
            .into_response());
    };
    let mut report = match rt.probe_live_turn().await {
        Ok(v) => v,
        Err(err) => {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({"ok": false, "engine": "rust", "error": err})),
            )
                .into_response());
        }
    };
    let vault_non_card = match state.vault.try_items() {
        Ok(items) => items.iter().filter(|it| it.kind != "payment").count() as u64,
        Err(err) => {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({"ok": false, "engine": "rust", "error": format!("live vault unreadable: {err}")})),
            )
                .into_response());
        }
    };
    if let Value::Object(map) = &mut report {
        map.insert("vault_non_card".into(), json!(vault_non_card));
    }
    Ok(web::ok(report))
}

/// A request that only asks whether a route matches its path (see `redirect_slashes`): answered before any handler.
#[derive(Clone, Copy)]
struct Probe;

async fn probe(request: Request, next: Next) -> Response {
    if request.extensions().get::<Probe>().is_some() {
        let mut response = StatusCode::NO_CONTENT.into_response();
        response.headers_mut().insert("x-bip-probe", HeaderValue::from_static("1"));
        return response;
    }
    next.run(request).await
}

/// FastAPI's answer to an unknown path: Starlette's `redirect_slashes` first (the same path with or without its
/// trailing slash matches a route: 307 there), else 404 `{"detail": "Not Found"}`.
async fn not_found(routes: Router, state: AppState, request: Request) -> Response {
    let path = request.uri().path().to_string();
    // a path retired for old apps (`[app_floor] gone`): 426 « update the app » instead of 404
    if let Some(gone) = crate::app_floor::gone_answer(&state.config().app_floor, &path) {
        return gone;
    }
    let websocket = request
        .headers()
        .get("upgrade")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false);
    if path != "/" && !websocket {
        let other = if path.ends_with('/') { path.trim_end_matches('/').to_string() } else { format!("{path}/") };
        let other = if other.is_empty() { "/".to_string() } else { other };
        let query = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
        let mut probe_request =
            Request::builder().method(request.method().clone()).uri(format!("{other}{query}")).body(Body::empty());
        if let Ok(probe_request) = probe_request.as_mut() {
            probe_request.extensions_mut().insert(Probe);
        }
        if let Ok(probe_request) = probe_request {
            use tower::ServiceExt;
            let answer = match routes.oneshot(probe_request).await {
                Ok(answer) => answer,
                Err(never) => match never {},
            };
            {
                if answer.headers().contains_key("x-bip-probe") {
                    let (parts, _) = request.into_parts();
                    let scheme = crate::auth::scheme_of(&parts);
                    let host = parts.headers.get("host").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    let location = format!("{scheme}://{host}{other}{query}");
                    let mut response = StatusCode::TEMPORARY_REDIRECT.into_response();
                    if let Ok(v) = HeaderValue::from_str(&location) {
                        response.headers_mut().insert("location", v);
                    }
                    response.headers_mut().insert("content-length", HeaderValue::from_static("0"));
                    return response;
                }
            }
        }
    }
    HttpError::new(404, "Not Found").into_response()
}

/// axum answers a known path with a wrong method by an empty 405: ours says it in JSON, as every other error, with
/// axum's `Allow`.
async fn method_not_allowed_detail(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if response.status() != StatusCode::METHOD_NOT_ALLOWED {
        // axum's method fallbacks add `Allow` to what they answer (DELETE /v1/family/name → the unlink's 404)
        response.headers_mut().remove("allow");
        return response;
    }
    if !response.headers().contains_key("content-type") {
        let allow = response.headers().get("allow").cloned();
        let mut json = HttpError::new(405, "Method Not Allowed").into_response();
        if let Some(allow) = allow {
            json.headers_mut().insert("allow", allow);
        }
        return json;
    }
    response
}

/// What `create_app` takes besides the configuration.
#[derive(Debug, Clone)]
pub struct AppOptions {
    /// The cron watcher, the purge loop… (tests turn them off, as Python's `start_background`).
    pub start_background: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        AppOptions { start_background: true }
    }
}

/// The application: its router (ready to serve) and its state (to stop it).
pub struct App {
    pub router: Router,
    pub state: AppState,
}

impl App {
    /// Python's lifespan end: `services.stop()`.
    pub async fn shutdown(&self) {
        self.state.stop().await;
    }
}

/// Python's `create_app(config)`, with its lifespan's start.
pub fn create_app(config: Config, options: AppOptions) -> anyhow::Result<App> {
    let services = Services::new(config)?;
    let state = AppState(Arc::new(services));
    let queues = crate::msg_queue::queues_of(&state); // before any run ends: the hub tells it each end
    crate::threads::threads_of(&state); // the same: the hub and the push service point at the threads
    let config = state.config();
    // An existing Hermes the person brought: its profiles left as they are, but for the bridge's tools' entry
    // (and in 1.3 cohabitation mode, ZERO writes at all into their `~/.hermes/config.yaml`).
    if config.hermes.coexist_hermes {
        crate::profile_files::set_coexist_hermes(crate::profile_files::hands_off_home(&config));
        crate::agent_runtime::profile::seed_all_coexist_memory_baselines(&config);
    } else {
        crate::profile_files::set_hands_off(crate::profile_files::hands_off_home(&config));
    }
    crate::fast_browser::at_start(&config); // but for the browser's entry « Navigateur rapide » added (fast_browser.rs)
    // before anything reads the vault: the data folder held (no sealing meanwhile), the place key from memory if sealed
    crate::sealed_keys::at_start(&config)?;
    // a place of the offer: no SSH key left in its account (no SSH there since 26/11), whatever put one there, a
    // reopen that could not remove them included (ssh_keys.rs)
    crate::ssh_keys::at_start(&config);
    // the web console is gone (1.1): its sessions' file deleted, every browser it let in revoked; the phone's and the
    // devices' keys untouched (console_removed.rs)
    crate::console_removed::at_start(&config);
    crate::family_agent::drop_stale_temporaries(&config); // what a hard stop left of the family Carnet's writes
    // the souls as this start finds them, before it rewrites any (dates::run_forever tells the conversations)
    *state.start_souls.lock().unwrap_or_else(|e| e.into_inner()) = Some(crate::agents_admin::souls_now(&config));
    crate::profile_files::reconcile_all(&config); // what the bridge decides in each profile, as this bridge renders it
    crate::voices::heal_defaults(&state.config); // after the souls: their language says the Bip's
    let config = state.config();
    crate::guide::refresh(&config); // the guide's list of agents and the setup blocks, as this bridge writes them
                                    // The skills about other agents as this bridge writes them (an update may have changed their words).
    // « Entre tes agents » as rules: made once from the pairs of before (rules.rs), then what they give (Bot Mode only
    // towards other households, the contacts)
    if let Err(exc) = crate::rules::at_start(&config) {
        tracing::warn!(error = %exc, "agent rules not made from the pairs (every link closed until they are)");
    }
    // « Isoler », one switch (Alex 30/11), once: out of isolation only an agent that had everything (a model that is
    // not outside, or the person's yes for its outside provider), every other one isolated (fail-closed).
    let migrated_isolation = crate::agent_shared_memory::migrate_isolation(&config);
    // « Isoler cet agent ? » once for the agents that had « Santé » or a share before 05/12 (the apps ask)
    crate::agent_shared_memory::ask_after_update(&config);
    crate::peers::drop_bot_mode(&config, &state.links); // Hermes' Bot Mode off everywhere (Alex 21/11)
    if let Err(exc) = crate::peers::refresh(&config, &state.links, Some(&state.households)) {
        tracing::warn!(error = %exc, "agent contacts not written");
    }
    crate::shares::heal_skills(&config);
    crate::jobs::repair_titles(&config); // tasks titled with Hermes' wrapper of a steer (21/11), before any task runs
    crate::jobs::repair_reports(&config); // reports kept with their hidden spoken version (25/11)
    crate::jobs::forget_shown_tasks(&config); // 1.2: no proposal, no budget pause left (sub-tasks hidden)
    // 1.3.3: nothing reads them any more
    let browsers = std::fs::read_dir(&config.browser.root).into_iter().flatten().flatten().map(|e| e.path());
    for dir in browsers.chain([config.data_dir().into()]) {
        for gone in ["drive-undo.json", "contact-sites.json", "mounted-outputs", "authored-shares", "contact-given.json",
                     "contact-asked.json", "cart-sites.json", "seen-links.json", "scripts.jsonl"] {
            let at = dir.join(gone);
            let _ = std::fs::remove_file(&at).or_else(|_| std::fs::remove_dir_all(at));
        }
    }
    if options.start_background {
        if let Err(error) = state.outbox.resume() {
            tracing::warn!(%error, "outbox replay skipped");
        }
        // 09/12 (one conversation per agent): the tasks' conversations adopted visible before are hidden, once
        let threads = crate::threads::threads_of(&state);
        state.spawn(async move {
            if let Err(exc) = threads.hide_task_threads().await {
                tracing::warn!(error = %format!("{exc:#}"), "the tasks' conversations not hidden");
            }
        });
        state.start_background();
        state.spawn(queues.run_forever()); // the queues kept before a restart, and looked at again every 10 s
        if !migrated_isolation.is_empty() {
            state.spawn(crate::agent_shared_memory::follow_migrated(state.clone(), migrated_isolation));
        }
    }
    let mut agent_names: Vec<&String> = config.agents.keys().collect();
    agent_names.sort();
    tracing::info!(version = VERSION, agents = ?J(&agent_names), apns = state.apns.is_some(), "bridge started");
    let router = assemble(&state);
    crate::family_relay::set_router(router.clone()); // the calls a linked household keeps for us, run here
    Ok(App { router, state })
}

pub(crate) fn assemble(state: &AppState) -> Router {
    let auth = || middleware::from_fn_with_state(state.clone(), require_bridge_key);
    let (import_admin, import_open) = crate::place_import::place_import_routers(None);
    // Everything Python mounts under /v1 with Depends(require_bridge_key), in its order.
    let mut authed = Router::new()
        .merge(build_router())
        .merge(agents_admin::router())
        .merge(crate::agent_groups::router())
        .merge(crate::offer_ideas::router())
        .merge(crate::msg_queue::router())
        .merge(crate::threads::router())
        .merge(crate::used::router())
        .merge(crate::notifications::router())
        .merge(crate::model_choice::router())
        .merge(crate::agent_runtime::provider_auth::router())
        .merge(crate::files_kept::router())
        .merge(crate::storage_watch::router())
        .merge(crate::feature_tips::router())
        .merge(crate::dates::router())
        .merge(crate::vault::router())
        .merge(crate::card_pay::app_router())
        .merge(crate::urgent_pay::app_router())
        .merge(crate::secrets::app_router())
        .merge(crate::connectors::app_router())
        .merge(crate::tool_asks::app_router())
        .merge(crate::templates::router())
        .merge(crate::autonomous::router())
        .merge(crate::triggers::router())
        .merge(crate::plans::sources::router())
        .merge(crate::routines::router())
        .merge(crate::approval_level::router())
        .merge(crate::fast_browser::router())
        .merge(crate::site_memory::settings::router())
        .merge(crate::handover::app_router())
        .merge(crate::link_wallet::app_router())
        .merge(crate::place_backup::router())
        .merge(crate::place_move::router())
        .merge(crate::data_export::router())
        .merge(crate::update_drain::router())
        .merge(import_admin)
        .merge(crate::send_to_place::router())
        .merge(crate::ssh_keys::router())
        .merge(crate::device_keys::router())
        .merge(crate::home_link::router())
        .merge(crate::memory_edit::router())
        .merge(crate::mailbox::router())
        .merge(crate::agent_email::router())
        .merge(crate::mail_scan::router())
        .merge(crate::mail_rules::router())
        .merge(crate::notes_import::router())
        .merge(crate::assistant_import::router())
        .merge(crate::guide::router())
        .merge(crate::agent_create::router())
        .merge(crate::rooms::router())
        .merge(crate::agent_pairs::router())
        .merge(crate::meet::router())
        .merge(crate::reminders::router())
        .merge(crate::notebook::api::router())
        .merge(crate::calendar::router())
        .merge(crate::contacts::router())
        .merge(crate::archives::router())
        .merge(crate::archives::records_fill::router())
        .merge(crate::whatsapp_import::router())
        .merge(crate::health::router())
        .merge(crate::voices::router())
        .merge(crate::live_brief::router())
        .merge(crate::live_turns::router())
        .merge(crate::voice_escalate::router())
        .merge(crate::favicons::router())
        .merge(crate::map_tiles::router())
        .merge(crate::page_store::router()) // the pages' stores, through the apps' door (15/11)
        .merge(crate::message_search::router())
        .merge(crate::connections::router())
        .merge(crate::drives::router()) // « Documents en ligne », 404 while `[drives]` is off
        // `GET /v1/jobs` for the apps before 1.2 (Boîte's tasks, « Validé pour toi »): the tasks are invisible since 1.2, so an
        // empty list, never a 404 an old app reads as an error (compat of the 1.1 apps, release battery 1/12)
        .route("/jobs", axum::routing::get(|| async { axum::Json(serde_json::json!({"jobs": []})) }))
        .merge(crate::obsidian::router()) // Obsidian, 404 while `[obsidian]` is off
        .merge(crate::google_calendar::router()) // « Google Calendar », 404 while `[google_calendar]` is off
        .merge(crate::outlook::router()) // « Outlook », 404 while `[outlook]` is off
        .merge(crate::live_activities::router())
        .merge(crate::skill_library::router())
        .merge(crate::tool_access::router()) // « pour tous » or « Limiter » (1.2)
        .merge(crate::accords::router()); // what was allowed for good, one list (1.2)
    authed = authed
        .merge(crate::peers::household_admin_router())
        .merge(crate::rules_live::router())
        .merge(crate::family_news::router())
        .merge(crate::agent_shares::router())
        .merge(crate::family_agent::router())
        .merge(crate::read_shares::router())
        .merge(crate::project_agent::router())
        .merge(crate::friends_cards::router())
        .merge(crate::shared_expenses::router())
        .merge(crate::desktop::desktop_admin_router())
        .merge(crate::phone_exit::admin_router());
    // Under /v1 without the bridge key: a computer sending its agents (the app's one-time code instead), and a
    // server the app created until the app claims it (its own proofs).
    // The phone exit's tunnel (prototype): the phone's own token.
    // The guichet's doorbell (seat_nudge.rs): its signature instead of the bridge key, on a place of the offer only.
    let open = Router::new()
        .merge(import_open)
        .merge(crate::cloud_setup::router())
        .merge(crate::seat_nudge::router())
        .merge(crate::phone_exit::open_router());

    // Attach the 7 internal bridge MCP routers lazily via `Weak` (zero reference cycle, zero sockets when ON).
    let weak_state = Arc::downgrade(&state.0);
    if let Some(rt) = state.hermes.rust_runtime() {
        let _ = rt.bridge.set(weak_state.clone());
    }
    state.hermes.attach_mcp_router_factory(Arc::new(move || {
        let st = weak_state.upgrade()?;
        Some(
            Router::new()
                .merge(crate::sandbox::router())
                .merge(crate::card_pay::router())
                .merge(crate::vault_logins::router())
                .merge(crate::connectors::router())
                .merge(crate::handover::router())
                .merge(crate::link_wallet::router())
                .merge(crate::agent_tools::router())
                .with_state(AppState(st)),
        )
    }));

    let mut app = Router::new()
        .route("/health", get(health))
        .merge(Router::new().nest("/v1", authed.route("/engine/probe", get(engine_probe)).route_layer(auth())));
    app = app
        .merge(Router::new().nest("/v1", open))
        // The agents' Hermes through the bridge: on the LAN door, and for agents in their own space (their gateway
        // listens on a local port only). Hermes checks each agent's own key.
        .merge(crate::sandbox::router()) // the agents' file tools (shared folders), same tokens
        .merge(crate::card_pay::router()) // the agents' card payment tools, same tokens
        .merge(crate::vault_logins::router()) // the agents' vault tools (accounts with a vault password), same tokens
        .merge(crate::connectors::router()) // the connectors agents make, and each one's own MCP entry, same tokens
        .merge(crate::handover::router()) // « l'agent prépare, tu paies »: the payment handed to the person
        .merge(crate::link_wallet::router()) // Link Agent Wallet (US/CA), behind its flag
        .merge(crate::agent_tools::router()) // the agents' MCP tools (create_audio), each agent with its own token
        .merge(crate::connections::callback_router()) // a service's sign-in coming back (its single-use state)
        .merge(crate::triggers::hook_router()) // a routine's link: its secret token is the key (POST only)
        .merge(crate::peers::family_router()) // the linked households' bridges, with the key each was given
        .merge(crate::family_news::household_router()) // their family news, the same key
        .merge(crate::family_relay::household_router()) // a home's bridge fetching our calls for it, the same key
        .merge(crate::agent_shares::household_router()) // the agents shared with them, the same key
        .merge(crate::family_agent::household_router()) // the family's agent and its Carnet, the same key
        .merge(crate::family_thread::household_router()) // the family conversation changed: this person told
        .merge(crate::rooms_remote::household_router()) // their agents in this person's discussions, the same key
        .merge(crate::meet::household_router()) // a date to find together, the same key
        .merge(crate::rules_live::household_router()) // their side of « Entre tes agents », the same key
        .merge(crate::household_asks::household_router()) // their agents asking ours, the same key
        .nest("/desktop/static/novnc", crate::desktop::static_files())
        .merge(crate::desktop::desktop_router()); // the page and its stream: a short-lived ticket from the route above
    // The same routes, answering « matched » without running anything: what `redirect_slashes` asks.
    let routes: Router = app.clone().route_layer(middleware::from_fn(probe)).with_state(state.clone());
    let floor_state = state.clone();
    let inner: Router = app
        .fallback(move |request: Request| not_found(routes.clone(), floor_state.clone(), request))
        .with_state(state.clone());
    // Python's middlewares wrap the whole app (before routing): here around the routed app, as one service.
    // Bodies: one limit for the whole app, before routing (body_limit.rs: 4 MB, raised on the few routes that take
    // large bodies), so axum's own per-extractor limit is off. An exception in a route is a plain-text 500, logged as
    // uvicorn does.
    Router::new()
        .fallback_service(inner)
        .layer(middleware::from_fn(method_not_allowed_detail))
        // a person's action that succeeded: the place is used (used.rs, freed beta places)
        .layer(middleware::from_fn_with_state(state.clone(), crate::used::note))
        // a request that may have changed an agent's tools: its open MCP streams look now (mcp_sessions.rs)
        .layer(middleware::from_fn(crate::mcp_sessions::poke_after_change))
        .layer(middleware::from_fn_with_state(state.clone(), crate::place_move::guard))
        .layer(middleware::from_fn_with_state(state.clone(), crate::files::upload_size_limit))
        .layer(middleware::from_fn(crate::body_limit::body_limit))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(internal_error))
        // a person's message carried out whole even when the phone goes away meanwhile: outside every other layer
        .layer(middleware::from_fn(crate::threads::send_whole))
}

/// A route that panicked (a bug, or a `todo!()` not ported yet): Starlette's 500, uvicorn's log line.
fn internal_error(panic: Box<dyn std::any::Any + Send + 'static>) -> Response {
    let message = panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "panic".to_string());
    tracing::error!(target: "uvicorn.error", exc = %message, "Exception in ASGI application\n");
    HttpError::internal().into_response()
}

#[cfg(test)]
mod device_tests {
    use super::{hermes_timeout_status, previous_token};
    use serde_json::json;

    #[test]
    fn a_previous_token_is_written_as_its_environment_keeps_tokens() {
        assert_eq!(previous_token(Some(" <AB CD> "), "production").as_deref(), Some("abcd"));
        assert_eq!(previous_token(Some("Fcm:Token"), "fcm").as_deref(), Some("Fcm:Token"));
        assert_eq!(previous_token(Some("r2.AbC"), "relay").as_deref(), Some("r2.AbC"));
        assert_eq!(previous_token(Some("  "), "fcm"), None);
        assert_eq!(previous_token(None, "fcm"), None);
    }

    #[test]
    fn a_capabilities_timeout_during_an_active_run_reports_busy_not_offline() {
        assert_eq!(hermes_timeout_status(true), json!({"ok": true, "busy": true}));
        assert_eq!(hermes_timeout_status(false), json!({"ok": false, "error": "TimeoutError"}));
    }
}
