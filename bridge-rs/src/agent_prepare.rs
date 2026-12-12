//! Agents made at once, prepared right after (Alex, 2/12: « créer l'agent instantanément et après mettre à jour
//! pendant que la personne commence à taper ou à parler à l'agent »; « Bip peut en créer 5, 6 ou même 10 à la fois »).
//!
//! A creation (agents_admin.rs `create_agent`, `create_agents`, a claim's agents) answers as soon as the agent is listed
//! and, when a spare was taken (agent_pool.rs), served by its gateway: well under a second. The rest is done here, in
//! the background, one agent after the other in the order they came:
//!
//! 1. what lets agents write to each other first (contacts, and the tools of the agents whose links changed:
//!    rules_live.rs `agents_changed`), so Bip's instructions to the agents it just made reach them;
//! 2. the « pour tous » tools (tool_access.rs), then each new agent's own tools, its Hermes asked to list them now
//!    (`reload-plugins`, hermes_control.rs) and waited for (agents_admin.rs `tools_loaded`);
//! 3. an agent no spare was left for on a place that keeps spares (the offer: a burst past its pool): its profile made
//!    (`make_profiles`, a few side by side), as before; a place without spares makes it before answering, as before;
//! 4. then it is ready: the turns it held go (mcp_sessions.rs `prepared`: its person's message, another agent's —
//!    kept, never refused; a request to an agent whose profile is still being made waits as after a claim,
//!    cloud_setup.rs `READINESS`).
//!
//! The shared folders' mounts of every agent (shares.rs `sync`) wait for the end of the queue: one pass for a whole
//! burst, its writes in the files only (shares.rs, profile_files.rs `set_terminal`). What is still to prepare is kept
//! in `agents-preparing.json` next to bridge.toml: a bridge stopped meanwhile finishes it at its next start (`resume`).
//! « Isoler » applies from the creation on: who may write to whom is the rules' (rules.rs), read at each message.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::agents_admin::{PlannedAgent, Run};
use crate::config::{AgentConfig, Config, SharedConfig};
use crate::mcp_sessions::SESSIONS;

/// What is still to prepare, next to bridge.toml.
pub const FILE: &str = "agents-preparing.json";

/// One agent still being prepared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// Its profile, still to make: no spare was left for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub make: Option<PlannedAgent>,
    /// Whether each agent wrote to another one just before it came (rules_live.rs `offered_now`).
    #[serde(default)]
    pub before: Vec<(String, bool)>,
    /// What its creator left to do once it is made (`then_kept`), done again at the next start after a stop.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<After>,
    /// Runs of the bridge in which its profile could not be made (`made_failed`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failed: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// Its profile could not be made in this many runs of the bridge: the creation is undone, as before the instant
/// creation (review n2: it stayed listed without a profile, tried again at every start).
const FAILED_RUNS_MAX: u32 = 2;

/// `id`'s profile not made in this run (tried twice): one more failed run noted; the count.
fn made_failed(config: &Config, id: &str) -> u32 {
    let mut count = 0;
    change(config, |entries| {
        if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
            entry.failed += 1;
            count = entry.failed;
        }
    });
    count
}

/// What a Bip card or a team leaves to do with a new agent once it is made (files of its profile, its first turn).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum After {
    /// A « Créer X » card: its look, the tiles that need nothing, what Bip hands over (guide.rs).
    Card { kind: String, tools: Vec<String>, handover: String, by: String, lang: String },
    /// A team member: its look, first tiles and mission (guide_team.rs `finish`).
    Member { member: serde_json::Value, by: String, lang: String },
    /// Its launch: its creator's brief in its conversation, its first turn (launch.rs).
    Launch { from: String, brief: crate::launch::Brief, lang: String },
    /// Settings an app changed while it was made (its recommended tools: agents_admin.rs `patch_settings`, review n4).
    Settings { settings: crate::agents_admin::AgentSettings },
    /// Messages sent while it was made, waiting in its queue (threads/send.rs `queue_while_made`, review n5).
    Queued,
}

/// What `after` does, for the agent `id` (a task that reads the configuration when it runs).
fn run_after(state: crate::app::AppState, id: String, after: After, journalled: bool) -> Hook {
    Box::pin(async move {
        let config = state.config();
        let Some(agent) = config.agents.get(&id).cloned() else { return };
        // out of its entry once done: a bridge stopped while the hooks run does again only the one under way and those
        // not begun (review f1: all of them again, a 2nd brief and first turn, a handover kept twice). Never before it
        // runs: a team member's mission can take a while, and a stop then lost it (test_creation_instant, team stopped)
        let record = journalled.then(|| (after.clone(), state.config.clone(), id.clone()));
        match after {
            After::Card { kind, tools, handover, by, lang } => {
                crate::guide_team::look_and_tools(&state, &agent, &kind, None, &tools).await;
                let config = state.config();
                let agent = config.agents.get(&id).cloned().unwrap_or(agent);
                if let Err(exc) = crate::guide::hand_over(&config, &agent, &by, &handover, &lang) {
                    tracing::warn!(target: "bipbridge::guide", agent = %agent.name, error = %exc, "new agent's handover not kept");
                }
            }
            After::Member { member, by, lang } => {
                crate::guide_team::finish(&state, &agent, &member, &by, &lang).await;
            }
            After::Launch { from, brief, lang } => match config.agents.get(&from).cloned() {
                Some(from) => crate::launch::spawn(&state, &from, vec![(agent, brief)], &lang),
                None => tracing::info!(target: "bipbridge::guide", agent = %id, "launch skipped: its creator is gone"),
            },
            // in a task of its own: its conversation is asked of Hermes, which answers once the agent is released,
            // after these hooks
            After::Queued => {
                tokio::spawn(async move { crate::threads::send::start_made(&state, &agent).await });
            }
            // under the settings' lock as any change (review g2), in a task of its own: a caller holding that lock
            // while it waits for this agent never holds its release back
            After::Settings { settings } => {
                tokio::spawn(async move {
                    let _guard = crate::agents_admin::LOCK.lock().await;
                    let run = crate::agents_admin::default_run();
                    match crate::agents_admin::write_settings(&state.config, &agent, &settings, &run).await {
                        Ok(()) => tracing::info!(target: "bipbridge::agents", agent = %id, "settings asked while it was made: set"),
                        Err(exc) => tracing::warn!(target: "bipbridge::agents", agent = %id, error = %crate::agents_admin::tail(&format!("{exc:#}"), 200), "settings asked while it was made: not set"),
                    }
                });
            }
        }
        if let Some((kept, shared, kept_id)) = record {
            done(&shared.get(), &kept_id, &kept);
        }
    })
}

/// `after` done for `id`: out of its entry (the first one equal to it).
fn done(config: &Config, id: &str, after: &After) {
    change(config, |entries| {
        if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
            if let Some(at) = entry.after.iter().position(|a| a == after) {
                entry.after.remove(at);
            }
        }
    });
}

/// [`then`] for what a card or a team leaves to do (`after`), kept in the agent's entry so that a bridge stopped
/// before the agent is ready does it at its next start (review n1, 2/12: a team's missions and launches were lost).
pub async fn then_kept(state: &crate::app::AppState, id: &str, after: After) {
    {
        let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        if SESSIONS.preparing(id) {
            hooks.entry(id.to_string()).or_default().push(run_after(state.clone(), id.to_string(), after.clone(), true));
            change(&state.config(), |entries| {
                if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
                    entry.after.push(after);
                }
            });
            return;
        }
    }
    // Direct creation: no pending entry to rewrite or remove.
    run_after(state.clone(), id.to_string(), after, false).await;
}

/// At start, before [`resume`]: what the entries left to do once made, set again (their creator's card or team).
pub fn resume_afters(state: &crate::app::AppState) {
    let config = state.config();
    let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
    for entry in read(&config).into_iter().filter(|e| config.agents.contains_key(&e.id)) {
        for after in entry.after {
            hooks.entry(entry.id.clone()).or_default().push(run_after(state.clone(), entry.id.clone(), after, true));
        }
    }
}

/// The two queues of a place: spares taken (quick: a second or two each) and profiles still to make (tens of
/// seconds), worked side by side so a slow profile never holds the quick ones back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    Taken,
    Made,
}

/// A queue: what waits, and whether its task runs.
#[derive(Default)]
struct Queued {
    entries: VecDeque<Entry>,
    running: bool,
}

/// The queues by place (one bridge per process, but tests run several) and lane.
static LANES: std::sync::LazyLock<Mutex<std::collections::HashMap<(usize, Lane), Queued>>> =
    std::sync::LazyLock::new(Default::default);
/// Queues being worked through now.
static WORKING: AtomicUsize = AtomicUsize::new(0);
/// When the last agent was held (`hold`): the profiles to make wait for a burst to end (`quiet`).
static LAST_HOLD: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// How long without a new creation before the profiles of a burst are made (2/12 lab: made while the creations still
/// came, their `hermes` commands took the place's processors and each creation answered a second later than the last).
const QUIET: std::time::Duration = std::time::Duration::from_millis(1500);
/// A burst's profiles wait at most this long for it to end.
const QUIET_AT_MOST: std::time::Duration = std::time::Duration::from_secs(15);

/// Until no agent was held for [`QUIET`] (at most [`QUIET_AT_MOST`]).
async fn quiet() {
    let started = std::time::Instant::now();
    while started.elapsed() < QUIET_AT_MOST
        && LAST_HOLD.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < QUIET)
    {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// What a caller does with a new agent once it is made (its look, its first tools, what Bip handed over: guide.rs,
/// guide_team.rs), run just before the agent is released (`then`).
type Hook = futures::future::BoxFuture<'static, ()>;
static HOOKS: std::sync::LazyLock<Mutex<std::collections::HashMap<String, Vec<Hook>>>> =
    std::sync::LazyLock::new(Default::default);

/// Profiles that could not be made, with why, for a caller waiting for them (`ready`).
static FAILED: std::sync::LazyLock<Mutex<std::collections::HashMap<String, anyhow::Error>>> =
    std::sync::LazyLock::new(Default::default);

static FILE_LOCK: Mutex<()> = Mutex::new(());
/// While the queue is worked through, the shared folders' mounts wait for its end (rules_live.rs `agents_changed`).
static DEFERRING: AtomicUsize = AtomicUsize::new(0);
/// The queues of each place being worked through: the last one to end mounts the shared folders, once for all of
/// them (2/12 lab: the spares' queue ended first and wrote every agent's config while the burst's profiles were still
/// made; each config written makes Hermes rebuild that profile, ~2 s each, one at a time, and the new profiles were
/// served only after all of them: 61 s with 40 agents).
static ACTIVE: std::sync::LazyLock<Mutex<std::collections::HashMap<usize, usize>>> =
    std::sync::LazyLock::new(Default::default);

/// One more queue of place `place` worked through ([`ACTIVE`]).
fn enter(place: usize) {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).entry(place).or_default() += 1;
}

/// A queue of place `place` worked through: whether it was the last one ([`ACTIVE`]).
fn leave(place: usize) -> bool {
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    let left = active.get_mut(&place).map(|n| {
        *n = n.saturating_sub(1);
        *n
    });
    if left == Some(0) {
        active.remove(&place);
    }
    left.unwrap_or(0) == 0
}

fn path(config: &Config) -> Option<PathBuf> {
    let source = config.source_path.as_deref().filter(|p| !p.is_empty())?;
    Some(PathBuf::from(source).parent()?.join(FILE))
}

pub fn read(config: &Config) -> Vec<Entry> {
    let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_raw(config)
}

fn read_raw(config: &Config) -> Vec<Entry> {
    let Some(path) = path(config) else { return Vec::new() };
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn change(config: &Config, edit: impl FnOnce(&mut Vec<Entry>)) {
    let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = path(config) else { return };
    let mut entries = read_raw(config);
    edit(&mut entries);
    let written = if entries.is_empty() {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    } else {
        serde_json::to_vec(&entries)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| Ok(crate::profile_files::write_atomic_with(&path, &bytes, 0o600)?))
    };
    if let Err(exc) = written {
        tracing::warn!(target: "bipbridge::agents", error = %exc, "agents-preparing.json not written");
    }
}

/// Whether the shared folders' mounts wait for the end of the preparations (rules_live.rs `agents_changed`).
pub fn deferring() -> bool {
    DEFERRING.load(Ordering::SeqCst) > 0
}

/// Whether agents are being prepared now (agent_pool.rs: a refill waits for them).
pub fn busy() -> bool {
    WORKING.load(Ordering::SeqCst) > 0
}

/// `entry`'s agent held: its turns wait for its preparation (and, its profile still to make, every request to it, as
/// a claim's agents do), and it is noted for the next start. Before it is listed, so no message slips in first.
pub fn hold(config: &Config, entry: &Entry) {
    *LAST_HOLD.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    SESSIONS.hold_preparing(&entry.id);
    if entry.make.is_some() {
        crate::cloud_setup::READINESS.hold(&entry.id);
    }
    let kept = entry.clone();
    change(config, |entries| {
        entries.retain(|e| e.id != kept.id);
        entries.push(kept);
    });
}

/// `id` ready: what its creator left to do once it is made (`then`) done first, then the turns it held go, and it is
/// no longer noted.
async fn release(config: &Config, id: &str) {
    loop {
        let hooks = {
            let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
            match hooks.remove(id) {
                Some(found) if !found.is_empty() => found,
                // none left: released under the same lock `then` looks at, so none is ever left behind
                _ => {
                    SESSIONS.release_preparing(id);
                    break;
                }
            }
        };
        for hook in hooks {
            hook.await;
        }
    }
    change(config, |entries| entries.retain(|e| e.id != id));
    crate::cloud_setup::READINESS.release(id);
}

/// What to do with the new agent `id` once it is made (its look, its first tools, a handover: files of its profile):
/// right after its preparation and before it is released when it is still being prepared, so the creation's answer
/// never waits for it; at once otherwise.
pub async fn then(id: &str, hook: impl std::future::Future<Output = ()> + Send + 'static) {
    let hook: Hook = Box::pin(hook);
    let hook = {
        let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        if SESSIONS.preparing(id) {
            hooks.entry(id.to_string()).or_default().push(hook);
            return;
        }
        hook
    };
    hook.await;
}

/// Waits until the new agent `id` is ready (a caller that writes in its profile at once: a model's settings, the
/// family's agent's personality…), at most `mcp_sessions::PREPARE_WAIT`. Err: its profile could not be made.
pub async fn ready(id: &str) -> anyhow::Result<()> {
    SESSIONS.prepared(id, crate::mcp_sessions::PREPARE_WAIT).await;
    match FAILED.lock().unwrap_or_else(|e| e.into_inner()).remove(id) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// `id` no longer to prepare, now or at the next start (a creation undone).
pub fn forget(config: &Config, id: &str) {
    change(config, |entries| entries.retain(|e| e.id != id));
    FAILED.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
}

/// `entry` prepared in the background, after the ones of its lane before it.
pub fn queue(shared: &SharedConfig, http: &reqwest::Client, run: &Run, entry: Entry) {
    let lane = if entry.make.is_some() { Lane::Made } else { Lane::Taken };
    let key = (shared.key(), lane);
    let start = {
        let mut lanes = LANES.lock().unwrap_or_else(|e| e.into_inner());
        let queued = lanes.entry(key).or_default();
        queued.entries.push_back(entry);
        !std::mem::replace(&mut queued.running, true)
    };
    if start {
        WORKING.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(work(key, shared.clone(), http.clone(), run.clone()));
    }
}

fn drain(key: (usize, Lane)) -> Vec<Entry> {
    let mut lanes = LANES.lock().unwrap_or_else(|e| e.into_inner());
    lanes.get_mut(&key).map(|q| q.entries.drain(..).collect()).unwrap_or_default()
}

/// A lane worked through (what came meanwhile too), then every agent's shared folders mounted once for all of it.
async fn work(key: (usize, Lane), shared: SharedConfig, http: reqwest::Client, run: Run) {
    loop {
        let started = std::time::Instant::now();
        let mut prepared = 0;
        let last = {
            DEFERRING.fetch_add(1, Ordering::SeqCst);
            enter(key.0);
            // a refill of the spares waits meanwhile (agent_pool.rs `yield_to_takes`)
            let _taking = crate::agent_pool::Taking::start();
            loop {
                if key.1 == Lane::Made && !crate::agent_pool::inactive(&shared.get()) {
                    // the creations of a burst answered first, its profiles then made as one batch
                    quiet().await;
                }
                let entries = drain(key);
                if entries.is_empty() {
                    break;
                }
                prepared += entries.len();
                match key.1 {
                    Lane::Taken => prepare_taken(&shared, &http, &run, entries).await,
                    Lane::Made => prepare_made(&shared, &http, &run, entries).await,
                }
            }
            DEFERRING.fetch_sub(1, Ordering::SeqCst);
            leave(key.0)
        };
        // every agent's mounts at once (the new ones read and share like the others), from the configuration as it is
        // once the lock is taken; by the last queue of the place to end (the other one still at work does it)
        if last {
            if let Err(exc) = crate::shares::sync_shared(&shared, &run).await {
                tracing::warn!(target: "bipbridge::agents", error = %crate::agents_admin::tail(&exc.to_string(), 200), "new agents: shared folders not mounted");
            }
        }
        tracing::info!(target: "bipbridge::agents", agents = prepared, ms = started.elapsed().as_millis() as u64, "new agents prepared");
        // stopped unless more came meanwhile (they found it running and started none)
        let more = {
            let mut lanes = LANES.lock().unwrap_or_else(|e| e.into_inner());
            let queued = lanes.entry(key).or_default();
            if queued.entries.is_empty() {
                queued.running = false;
            }
            queued.running
        };
        if !more {
            WORKING.fetch_sub(1, Ordering::SeqCst);
            return;
        }
    }
}

/// Spares taken: the links between agents first, then the « pour tous » tools and each one's own tools listed by
/// its Hermes; each released once ready.
async fn prepare_taken(shared: &SharedConfig, http: &reqwest::Client, run: &Run, entries: Vec<Entry>) {
    let config = shared.get();
    let (taken, gone): (Vec<Entry>, Vec<Entry>) = entries.into_iter().partition(|e| config.agents.contains_key(&e.id));
    for entry in gone {
        release(&config, &entry.id).await; // deleted meanwhile (review n6)
    }
    let Some(first) = taken.first() else { return };
    let started = std::time::Instant::now();
    // 1. agents writing to each other first: the links as before the first of them came
    crate::rules_live::agents_changed(&config, run, &first.before).await;
    let linked = started.elapsed();
    // 2. the « pour tous » tools, then each one's own, listed by its Hermes now
    crate::tool_access::sync(&config, run).await;
    let config = shared.get();
    let agents: Vec<AgentConfig> = taken.iter().filter_map(|e| config.agents.get(&e.id).cloned()).collect();
    for agent in &agents {
        if let Err(exc) = crate::agents_admin::give_tools(&config, agent, run).await {
            tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %crate::agents_admin::tail(&format!("{exc:#}"), 200), "new agent's tools not given");
        }
        if !crate::agent_runtime::is_enabled(Some(&config), &agent.name) {
            crate::hermes_control::reload_mcp(&config, agent).await;
        }
    }
    let hermes_agents: Vec<AgentConfig> =
        agents.iter().filter(|a| !crate::agent_runtime::is_enabled(Some(&config), &a.name)).cloned().collect();
    if !hermes_agents.is_empty() {
        crate::agents_admin::tools_loaded(shared, &hermes_agents, http, run).await;
    }
    for entry in &taken {
        release(&shared.get(), &entry.id).await;
    }
    tracing::info!(target: "bipbridge::agents", agents = %agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(","),
                   ms = started.elapsed().as_millis() as u64, links_ms = linked.as_millis() as u64, "new agents ready");
}

/// Profiles no spare was left for, as before (a few side by side, one restart at most for their tools); one already
/// begun (a stop) resumed; each released once made, its « pour tous » tools given.
async fn prepare_made(shared: &SharedConfig, http: &reqwest::Client, run: &Run, entries: Vec<Entry>) {
    let config = shared.get();
    let home = PathBuf::from(crate::agents_admin::install_home(&config)).join("profiles");
    let mut fresh: Vec<(PlannedAgent, AgentConfig)> = Vec::new();
    let mut begun: Vec<(PlannedAgent, AgentConfig)> = Vec::new();
    for entry in &entries {
        let (Some(planned), Some(agent)) = (entry.make.clone(), config.agents.get(&entry.id).cloned()) else {
            release(&config, &entry.id).await; // removed meanwhile
            continue;
        };
        if home.join(&entry.id).join("config.yaml").is_file() {
            begun.push((planned, agent));
        } else {
            fresh.push((planned, agent));
        }
    }
    let mut results: Vec<(String, anyhow::Result<AgentConfig>)> = Vec::new();
    if !fresh.is_empty() {
        let ids: Vec<String> = fresh.iter().map(|(p, _)| p.profile.clone()).collect();
        let _making = crate::agents_admin::Making::hold(&ids);
        let made = crate::agents_admin::make_profiles(shared, fresh.clone(), http, run).await;
        for ((planned, agent), made) in fresh.into_iter().zip(made) {
            let made = match made {
                Err(exc) if crate::agents_admin::retryable(&exc) => {
                    tracing::warn!(target: "bipbridge::agents", agent = %planned.profile, error = %crate::agents_admin::tail(&format!("{exc:#}"), 200), "agent creation failed once: tried again");
                    crate::agents_admin::make_profile(shared, &planned, agent, http, run, true).await
                }
                other => other,
            };
            results.push((planned.profile.clone(), made));
        }
    }
    for (planned, agent) in begun {
        let made = crate::agents_admin::make_profile(shared, &planned, agent, http, run, true).await;
        results.push((planned.profile.clone(), made));
    }
    if results.iter().any(|(_, made)| made.is_ok()) {
        // their « pour tous » tools before they are ready (rules_live.rs leaves them to here meanwhile)
        crate::tool_access::sync(&shared.get(), run).await;
    }
    for (id, made) in results {
        match made {
            Ok(_) => {
                tracing::info!(target: "bipbridge::agents", agent = %id, "agent made after its creation answered");
                release(&shared.get(), &id).await;
            }
            Err(exc) => {
                // kept for the next start; its requests go meanwhile, and fail as they would; what its creator left
                // for it is dropped (nothing written into a profile that isn't there)
                tracing::warn!(target: "bipbridge::agents", agent = %id, error = %crate::agents_admin::tail(&format!("{exc:#}"), 300), "agent not made after its creation: tried again at the next start");
                let failed_runs = made_failed(&shared.get(), &id);
                FAILED.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), exc);
                {
                    let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
                    hooks.remove(&id);
                    SESSIONS.release_preparing(&id);
                }
                crate::cloud_setup::READINESS.release(&id);
                if failed_runs >= FAILED_RUNS_MAX {
                    tracing::warn!(target: "bipbridge::agents", agent = %id, runs = failed_runs, "agent never made: its creation undone");
                    if let Err(exc) = crate::agents_admin::undo_creation(shared, &id, run).await {
                        tracing::warn!(target: "bipbridge::agents", agent = %id, error = %exc, "agent never made: not undone");
                    }
                }
            }
        }
    }
}

/// At start: what a stopped bridge left to prepare, held and prepared again (an entry whose agent is gone dropped).
pub fn resume(shared: &SharedConfig, http: &reqwest::Client, run: &Run) {
    let config = shared.get();
    let entries = read(&config);
    if entries.is_empty() {
        return;
    }
    let (kept, gone): (Vec<Entry>, Vec<Entry>) = entries.into_iter().partition(|e| config.agents.contains_key(&e.id));
    if !gone.is_empty() {
        change(&config, |entries| entries.retain(|e| !gone.iter().any(|g| g.id == e.id)));
    }
    tracing::info!(target: "bipbridge::agents", agents = %kept.iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join(","), "new agents prepared again after a stop");
    for entry in kept {
        hold(&config, &entry);
        queue(shared, http, run, entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    #[tokio::test]
    async fn what_is_left_to_prepare_is_kept_next_to_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.source_path = Some(dir.path().join("bridge.toml").to_string_lossy().into_owned());
        let planned = PlannedAgent { profile: "cuisine".into(), name: "Cuisine".into(), soul: "s".into(), description: "d".into() };
        let entry = Entry { id: "cuisine".into(), make: Some(planned), before: vec![("bip".into(), true)], after: vec![], failed: 0 };
        hold(&config, &entry);
        assert!(SESSIONS.preparing("cuisine"));
        assert_eq!(read(&config), vec![entry.clone()]);
        assert_eq!(std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        hold(&config, &entry); // once
        assert_eq!(read(&config).len(), 1);
        // what its creator left to do once it is made runs before it is released
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let seen = done.clone();
        then("cuisine", async move { seen.store(true, Ordering::SeqCst) }).await;
        assert!(!done.load(Ordering::SeqCst), "kept for later");
        release(&config, "cuisine").await;
        assert!(done.load(Ordering::SeqCst));
        assert!(!SESSIONS.preparing("cuisine") && read(&config).is_empty() && !dir.path().join(FILE).exists());
        // ready: at once
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let seen = done.clone();
        then("cuisine", async move { seen.store(true, Ordering::SeqCst) }).await;
        assert!(done.load(Ordering::SeqCst));
    }

    #[test]
    fn what_a_creator_left_leaves_the_entry_once_done() {
        // review f1: a bridge stopped while the hooks ran did them all again at its next start
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.source_path = Some(dir.path().join("bridge.toml").to_string_lossy().into_owned());
        let card = After::Card { kind: "daily".into(), tools: vec![], handover: "h".into(), by: "bip".into(), lang: "fr".into() };
        let entry = Entry { id: "menu".into(), make: None, before: vec![], after: vec![card.clone(), After::Queued, card.clone()], failed: 0 };
        hold(&config, &entry);
        done(&config, "menu", &card);
        assert_eq!(read(&config)[0].after, vec![After::Queued, card.clone()], "only the one done");
        done(&config, "menu", &After::Queued);
        done(&config, "other", &card); // no entry: nothing
        assert_eq!(read(&config)[0].after, vec![card]);
        forget(&config, "menu");
        SESSIONS.release_preparing("menu");
    }

    #[test]
    fn the_runs_an_agent_could_not_be_made_in_are_counted_across_starts() {
        // review n2: undone after FAILED_RUNS_MAX runs instead of tried at every start for good
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.source_path = Some(dir.path().join("bridge.toml").to_string_lossy().into_owned());
        let planned = PlannedAgent { profile: "potager".into(), name: "Potager".into(), soul: "s".into(), description: "d".into() };
        let entry = Entry { id: "potager".into(), make: Some(planned), before: vec![], after: vec![], failed: 0 };
        hold(&config, &entry);
        assert_eq!(made_failed(&config, "potager"), 1);
        let kept = read(&config);
        assert_eq!(kept[0].failed, 1);
        hold(&config, &kept[0]); // the next start holds it again as it was read
        assert_eq!(made_failed(&config, "potager"), FAILED_RUNS_MAX);
        assert_eq!(made_failed(&config, "elsewhere"), 0);
        forget(&config, "potager");
        SESSIONS.release_preparing("potager");
        crate::cloud_setup::READINESS.release("potager");
    }
}
