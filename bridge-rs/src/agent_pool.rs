//! Spare agents (2026-10-30, Alex: « créer un agent devrait prendre ~2 s, comme Grok »).
//!
//! A place keeps a few blank profiles already made in its hub (`hermes profile create`, their own key, the bridge's
//! tools' entry, their browser and uploads), served by the gateway and with their tools listed: the slow part of a
//! creation (the `hermes` commands, the gateway's pick-up, a restart for the tools) is done ahead, while nobody waits.
//! Creating an agent (the app, a guide card, a team, a project agent) then takes one and writes files only: its
//! personality, its description, Bot Mode, its section in bridge.toml, its tools' entry (agents_admin.rs
//! `from_spare`). The pool is refilled in the background once the hub is calm (one batch, one restart at most), each
//! step of it after the takes running and a few seconds more ([`yield_to_takes`]): a creation never waits for the
//! next spare.
//!
//! Spares live in `spare-agents.json` next to bridge.toml, never in `[agents]`: they are not in the apps' list, the
//! place's agents at most, the shared memory's circle, the Carnet's news, nor the backups (installer moving.py)
//! until one is taken. Their ids are `agent_<8 hex>`: `souls::profile_name` never makes an `_`, so an agent named by
//! the person never gets one.
//!
//! Hermes reads a routed profile's `.env` and config.yaml at each turn (multiplex gateway, `_profile_runtime_scope`;
//! internal/notes/instant-agents.md): the model and key a spare was cloned with are brought in line with the hub's
//! when it is taken (`follow_hub_model`), without a restart.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::agents_admin::pyyaml::Yaml;
use crate::agents_admin::Run;
use crate::config::{AgentConfig, Config, SharedConfig};

/// Spares kept on a place of the all-included offer when bridge.toml says nothing (`[place] spare_agents`).
pub const OFFER_SPARES: usize = 3;
pub const POOL_FILE: &str = "spare-agents.json";
pub const SPARE_PREFIX: &str = "agent_";

/// A pool is for future Hermes profiles. An allowlist covering today's agents
/// does not cover a new name (or a random spare id). Never maintain the person's
/// own Hermes as a pool, even with an old explicit spare count.
pub fn inactive(config: &Config) -> bool {
    config.hermes.coexist_hermes || crate::agent_runtime::is_enabled(Some(config), "")
}

/// How many spares the place keeps: `[place] spare_agents` when written, else `OFFER_SPARES` on a place of the
/// offer (a server the app created) and none on a self-install.
pub fn wanted(config: &Config) -> usize {
    if !config.hermes.enabled() || inactive(config) {
        return 0;
    }
    match config.place_spare_agents {
        Some(n) => n,
        None if config.cloud => OFFER_SPARES,
        None => 0,
    }
}

/// A spare's id (`agent_` and 8 lowercase hex digits).
pub fn is_spare_id(id: &str) -> bool {
    id.strip_prefix(SPARE_PREFIX)
        .is_some_and(|rest| rest.len() == 8 && rest.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
}

pub fn new_id() -> String {
    format!("{SPARE_PREFIX}{}", crate::py::token_hex(4))
}

/// One spare, as kept in the pool file: what `agents_admin::hub_agent` can't make again (its key, its browser's and
/// uploads' settings).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Spare {
    pub id: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_vnc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_vnc_password_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_dir_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_dir_container: Option<String>,
    #[serde(default)]
    pub sandboxed: bool,
}

impl Spare {
    pub fn of(agent: &AgentConfig) -> Self {
        Spare {
            id: agent.name.clone(),
            key: agent.hermes_key.clone(),
            desktop_vnc: agent.desktop_vnc.clone(),
            desktop_vnc_password_file: agent.desktop_vnc_password_file.clone(),
            upload_dir_host: agent.upload_dir_host.clone(),
            upload_dir_container: agent.upload_dir_container.clone(),
            sandboxed: agent.sandboxed,
        }
    }

    /// The agent it becomes, named `display_name`.
    pub fn agent(&self, config: &Config, display_name: &str) -> AgentConfig {
        let mut agent = crate::agents_admin::hub_agent(config, &self.id, display_name, &self.key);
        if self.upload_dir_host.is_some() {
            agent.upload_dir_host = self.upload_dir_host.clone();
        }
        if self.upload_dir_container.is_some() {
            agent.upload_dir_container = self.upload_dir_container.clone();
        }
        agent.desktop_vnc = self.desktop_vnc.clone();
        agent.desktop_vnc_password_file = self.desktop_vnc_password_file.clone();
        agent.sandboxed = self.sandboxed;
        agent
    }
}

/// One reader/writer of the pool file at a time.
static FILE_LOCK: Mutex<()> = Mutex::new(());

/// Spares this bridge is making or has taken: their profile is in neither list for a while (made, not yet in the
/// pool; taken, not yet in `[agents]`), and is never [`abandoned`].
static HELD: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

fn held() -> std::sync::MutexGuard<'static, HashSet<String>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

// -- a refill yields to the takes ----------------------------------------------------------------------------------

/// Spares being taken now (agents_admin.rs `from_spare`).
static TAKING: AtomicUsize = AtomicUsize::new(0);
/// When the last take ended.
static LAST_TAKE: Mutex<Option<Instant>> = Mutex::new(None);
/// How long after a take a refill waits before its next step: another creation often follows (a team, the guide's
/// cards, the app's « + »). 1/12 lab (Hermes 0.23.5): the 2nd creation took 19 s, its commands sharing the machine
/// with the next spare being made.
pub const AFTER_TAKE: Duration = Duration::from_secs(10);
/// A refill waits at most this long at each step, so it always ends.
const YIELD_AT_MOST: Duration = Duration::from_secs(120);

/// A take running, for as long as this lives.
pub struct Taking(());

impl Taking {
    pub fn start() -> Self {
        TAKING.fetch_add(1, Ordering::SeqCst);
        Taking(())
    }
}

impl Drop for Taking {
    fn drop(&mut self) {
        *LAST_TAKE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        TAKING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether a refill should wait at `now`: a take running, or one ended less than [`AFTER_TAKE`] ago.
pub fn takes_busy(now: Instant) -> bool {
    TAKING.load(Ordering::SeqCst) > 0
        || crate::agent_prepare::busy()
        || LAST_TAKE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|last| now.saturating_duration_since(last) < AFTER_TAKE)
}

/// Before each step of a refill (agents_admin.rs `make_spares`): waits while [`takes_busy`], at most
/// [`YIELD_AT_MOST`]. Not when the restart loop isn't running (tests, a bridge starting), as [`calm`].
pub async fn yield_to_takes() {
    if !crate::agent_restart::loop_running() {
        return;
    }
    let started = Instant::now();
    while takes_busy(Instant::now()) && started.elapsed() < YIELD_AT_MOST {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Whether this bridge is making or taking the spare `id` now ([`hold`]).
pub fn is_held(id: &str) -> bool {
    held().contains(id)
}

/// A spare being made (agents_admin.rs `make_spares`): not [`abandoned`] until [`release`]d.
pub fn hold(id: &str) {
    held().insert(id.to_string());
}

pub fn release(ids: &[String]) {
    let mut held = held();
    for id in ids {
        held.remove(id);
    }
}

fn pool_path(config: &Config) -> Option<PathBuf> {
    let source = config.source_path.as_deref().filter(|p| !p.is_empty())?;
    Some(Path::new(source).parent()?.join(POOL_FILE))
}

fn read_raw(config: &Config) -> Vec<Spare> {
    let Some(path) = pool_path(config) else { return Vec::new() };
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write_raw(config: &Config, spares: &[Spare]) -> anyhow::Result<()> {
    let Some(path) = pool_path(config) else { return Ok(()) };
    let tmp = path.with_extension("tmp");
    crate::py::write_with_mode(&tmp.to_string_lossy(), serde_json::to_string(spares)?.as_bytes(), 0o600)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

fn profile_folder(config: &Config, id: &str) -> PathBuf {
    PathBuf::from(crate::agents_admin::install_home(config)).join("profiles").join(id)
}

/// Whether a kept spare can still be taken: its profile is there and no agent has its id.
fn usable(config: &Config, spare: &Spare) -> bool {
    is_spare_id(&spare.id)
        && !config.agents.contains_key(&spare.id)
        && profile_folder(config, &spare.id).join("config.yaml").is_file()
}

/// The spares ready to be taken.
pub fn spares(config: &Config) -> Vec<Spare> {
    if inactive(config) {
        return Vec::new();
    }
    let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_raw(config).into_iter().filter(|s| usable(config, s)).collect()
}

/// A spare of the pool (the bridge's MCP endpoint knows its token: its Hermes lists the tools before it is taken).
pub fn spare(config: &Config, id: &str) -> Option<Spare> {
    if !is_spare_id(id) {
        return None;
    }
    spares(config).into_iter().find(|s| s.id == id)
}

/// The agent a spare is served as before it is taken (no name).
pub fn agent(config: &Config, id: &str) -> Option<AgentConfig> {
    spare(config, id).map(|s| s.agent(config, ""))
}

/// A spare this bridge is making (held, in no list yet), as its Hermes is served meanwhile: the bridge's MCP endpoint
/// knows it (agent_tools.rs `agent_for`), so it lists the tools while it is made. 2/12 lab: refused as an « unknown
/// agent » until it reached the pool, its Hermes parked the bridge's servers; every batch then restarted the whole
/// gateway, and a spare taken on Hermes 0.23.1 waited 20 s more for another restart.
pub fn being_made(config: &Config, id: &str) -> Option<AgentConfig> {
    (is_spare_id(id) && !config.agents.contains_key(id) && held().contains(id))
        .then(|| crate::agents_admin::hub_agent(config, id, "", ""))
}

/// The first spare, out of the pool (None: none left). The file is rewritten without it (and without those that
/// can't be used any more).
pub fn take(config: &Config) -> Option<Spare> {
    if wanted(config) == 0 {
        return None;
    }
    let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut kept: Vec<Spare> = read_raw(config).into_iter().filter(|s| usable(config, s)).collect();
    if kept.is_empty() {
        return None;
    }
    // A spare pinned to Rust in a mixed install stays in the file.
    let index = kept.iter().position(|s| !crate::agent_runtime::is_enabled(Some(config), &s.id))?;
    let taken = kept.remove(index);
    held().insert(taken.id.clone()); // in no list until `[agents]` has it: never abandoned meanwhile
    if let Err(exc) = write_raw(config, &kept) {
        tracing::warn!(error = %exc, "spare agents' file not written: the spare is not taken");
        return None;
    }
    Some(taken)
}

/// The hub's spare profiles (`agent_<8 hex>`) that no list has: not in the pool, not in `[agents]`, not being made or
/// taken by this bridge. A batch cut short leaves them: 12/11 lab, the installer restarted the bridge 3 s after
/// `agent_06161a63`'s browser was set up; the gateway still served that profile (its tools refused, « unknown agent »)
/// and its browser proxy stayed the public release's after the wave, as no update looked at it.
pub fn abandoned(config: &Config) -> Vec<String> {
    if !config.hermes.enabled() || inactive(config) {
        return Vec::new();
    }
    let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pooled: HashSet<String> = read_raw(config).into_iter().map(|s| s.id).collect();
    let held = held();
    let root = PathBuf::from(crate::agents_admin::install_home(config)).join("profiles");
    let mut out: Vec<String> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|id| {
            is_spare_id(id)
                && !config.agents.contains_key(id)
                && !pooled.contains(id)
                && !held.contains(id)
                && !root.join(".deleted").join(id).exists()
        })
        .collect();
    out.sort();
    out
}

/// The [`abandoned`] spares removed as a deleted agent is (agents_admin.rs `delete_agent`: its profile, browser,
/// volumes, tools' token). Returns their ids.
pub async fn discard_abandoned(config: &Config, run: &Run) -> Vec<String> {
    let ids = abandoned(config);
    for id in &ids {
        if discard_profile(config, id, run).await {
            tracing::info!(agent = %id, "abandoned spare agent removed");
        }
    }
    ids
}

/// A profile no agent of this bridge has removed as a deleted agent is (agents_admin.rs `delete_agent`): its profile,
/// browser, volumes, tools' token (an abandoned spare, a creation that failed for good). Whether its profile went.
pub async fn discard_profile(config: &Config, id: &str, run: &Run) -> bool {
    if config.hermes.rust_agent {
        if let Err(exc) = crate::profile_files::delete_profile_native(
            std::path::Path::new(&crate::agents_admin::install_home(config)),
            id,
        ) {
            tracing::warn!(agent = %id, error = %format!("{exc:#}"), "agent's profile not removed");
            return false;
        }
    } else {
        let mut env = std::collections::BTreeMap::new();
        if !config.hermes.home.is_empty() {
            env.insert("HERMES_HOME".to_string(), config.hermes.home.clone());
        }
        let command = vec![config.hermes.bin.clone(), "profile".into(), "delete".into(), id.to_string(), "--yes".into()];
        if let Err(exc) = run(command, env).await {
            // a folder cut short before Hermes made it a profile: ours alone (never a profile the person made)
            let folder = profile_folder(config, id);
            if folder.exists() {
                if let Err(removed) = std::fs::remove_dir_all(&folder) {
                    tracing::warn!(agent = %id, error = %format!("{exc:#}; {removed}"), "agent's profile not removed");
                    return false;
                }
            }
        }
    }
    if crate::browsers::folder(config, id).exists() {
        if let Err(exc) = crate::browsers::remove(config, id, run).await {
            tracing::warn!(agent = %id, error = %format!("{exc:#}"), "agent's browser not removed");
        }
    }
    crate::sandbox::forget(config, id, run).await;
    crate::agent_tools::forget(config, id);
    true
}

/// Spares made ready, added to the pool.
pub fn add(config: &Config, made: &[Spare]) -> anyhow::Result<()> {
    let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut kept: Vec<Spare> = read_raw(config).into_iter().filter(|s| usable(config, s)).collect();
    for spare in made {
        // made: no longer « a creation cut short » (agents_admin.rs MAKING_MARK, removed at the next start)
        let _ = std::fs::remove_file(profile_folder(config, &spare.id).join(crate::agents_admin::MAKING_MARK));
        if !kept.iter().any(|s| s.id == spare.id) {
            kept.push(spare.clone());
        }
    }
    write_raw(config, &kept)
}

/// Every id the pool file lists (usable or not).
pub fn pooled(config: &Config) -> HashSet<String> {
    let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_raw(config).into_iter().map(|s| s.id).collect()
}

/// The variables a model's key may be kept in (cloud_setup.rs `MODEL_KEYS`, and Hermes' other providers).
const KEY_VARIABLES: [&str; 5] =
    ["CUSTOM_MODEL_API_KEY", "OPENROUTER_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_API_KEY", "LM_API_KEY"];

fn env_value(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        let name = name.trim();
        let name = name.strip_prefix("export ").map(str::trim).unwrap_or(name);
        (name == key && !line.trim_start().starts_with('#')).then(|| value.trim().to_string())
    })
}

/// The spare's model and its key as the hub's now (the claim wrote them there after the spare was cloned, or a key
/// changed since): config.yaml's `model` and the key's `.env` line. Files only; Hermes reads them at the next turn.
pub fn follow_hub_model(config: &Config, folder: &Path) -> anyhow::Result<bool> {
    let home = PathBuf::from(crate::agents_admin::install_home(config));
    let hub = crate::agents_admin::load_or_empty(&home.join("config.yaml"))?;
    let Some(model) = hub.get("model").filter(|m| m.is_map()).cloned() else { return Ok(false) };
    // what the bridge sets per agent (thinking floor, routing) is set again by `agent_tools::register`
    let mut changed = crate::profile_files::edit(&folder.join("config.yaml"), |data| {
        let Some(section) = data.section("model") else { return };
        for key in ["provider", "default", "base_url", "key_env", "supports_vision"] {
            match model.get(key).cloned() {
                Some(value) => section.insert(key, value),
                None => {
                    section.remove(key);
                }
            }
        }
    })?;
    let mut names: Vec<String> = KEY_VARIABLES.iter().map(|s| s.to_string()).collect();
    if let Some(own) = model.get("key_env").and_then(Yaml::as_str) {
        names.push(own.to_string());
    }
    for name in names {
        let Some(value) = env_value(&home.join(".env"), &name) else { continue };
        if env_value(&folder.join(".env"), &name).as_deref() != Some(value.as_str()) {
            crate::agent_runtime::profile::check_stdio_env(config, folder, &[&name])?;
            crate::cloud_setup::set_env(&folder.join(".env"), &name, &value)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// The places whose pool is being refilled now, by pool file: one refill at a time for a place. One flag for the whole
/// process stopped the refill of every other place a process runs (7/12 public CI: another test's refill, running or
/// cut short with its runtime, left `a_start_cleans_up_then_makes_the_pool_up`'s pool unfilled).
static REFILLING: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// A refill of the place's pool running, for as long as this lives: released when it ends, panics or is dropped cut
/// short, so the next refill is never refused for good.
struct Refilling(PathBuf);

impl Refilling {
    /// None: one runs already for this place.
    fn start(config: &Config) -> Option<Self> {
        let key = pool_path(config).unwrap_or_default();
        REFILLING.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone()).then(|| Refilling(key))
    }
}

impl Drop for Refilling {
    fn drop(&mut self) {
        REFILLING.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// How long a refill waits for the hub to be calm before making its profiles anyway (its restart, if one is needed,
/// still waits for calm).
const CALM_WAIT: std::time::Duration = std::time::Duration::from_secs(600);
const CALM_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// At start: the profiles a stop left half made removed (agents_admin.rs `discard_all_unfinished`), THEN the spares
/// missing made again: the other way round, the refill saw a pool the clean-up then emptied (2/12 lab).
pub async fn clean_then_refill(shared: SharedConfig, http: reqwest::Client, run: Run) {
    crate::agents_admin::discard_all_unfinished(shared.clone(), run.clone()).await;
    let config = shared.get();
    if wanted(&config) > 0 && !config.agents.is_empty() {
        refill_soon(&shared, &http, &run);
    }
}

/// The pool refilled in the background when spares are missing, once the hub's agents are all idle.
pub fn refill_soon(shared: &SharedConfig, http: &reqwest::Client, run: &Run) {
    let config = shared.get();
    if inactive(&config) || (wanted(&config) <= spares(&config).len() && abandoned(&config).is_empty()) {
        return;
    }
    let Some(refilling) = Refilling::start(&config) else { return };
    let (shared, http, run) = (shared.clone(), http.clone(), run.clone());
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        while started.elapsed() < CALM_WAIT && !calm(&shared.get()).await {
            tokio::time::sleep(CALM_CHECK).await;
        }
        discard_abandoned(&shared.get(), &run).await;
        let made = refill(&shared, &http, &run).await;
        drop(refilling);
        if !made.is_empty() {
            tracing::info!(spares = %made.join(","), "spare agents ready");
            // spares taken while it ran found it running (2/12 lab: three creations in 25 s, one spare left): the
            // next batch now, when some are still missing (none when this one made nothing: no loop on a failure)
            refill_soon(&shared, &http, &run);
        }
    });
}

/// Every agent of the hub idle (or the restart loop not running: tests, a bridge starting).
async fn calm(config: &Config) -> bool {
    let Some(first) = config.agents.values().find(|a| a.space.as_deref().is_none_or(str::is_empty)) else {
        return true;
    };
    if !crate::agent_restart::loop_running() {
        return true;
    }
    crate::agent_restart::group_calm(config, first).await.is_some()
}

/// Spares made now up to `wanted` (one batch). Returns their ids.
pub async fn refill(shared: &SharedConfig, http: &reqwest::Client, run: &Run) -> Vec<String> {
    let config = shared.get();
    let missing = wanted(&config).saturating_sub(spares(&config).len());
    if missing == 0 {
        return Vec::new();
    }
    let (made, tried) = crate::agents_admin::make_spares(shared, missing, http, run).await;
    let ids: Vec<String> = made.iter().map(|s| s.id.clone()).collect();
    let added = add(&shared.get(), &made);
    release(&tried); // in the pool now; a failed one is abandoned, removed at the next refill
    if let Err(exc) = added {
        tracing::warn!(error = %exc, "spare agents' file not written");
        return Vec::new();
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spare_being_made_is_known_while_it_is_made() {
        let config = Config::with_key("k".repeat(32));
        let id = new_id();
        assert!(being_made(&config, &id).is_none());
        hold(&id);
        assert_eq!(being_made(&config, &id).map(|a| a.name), Some(id.clone()));
        assert!(being_made(&config, "lea").is_none(), "never an agent named by the person");
        release(std::slice::from_ref(&id));
        assert!(being_made(&config, &id).is_none());
    }

    /// A refill waits while a spare is being taken and a few seconds after (2nd creation of the 1/12 lab: 19 s, the
    /// next spare being made beside it).
    #[test]
    fn a_refill_waits_for_the_takes() {
        let taking = Taking::start();
        assert!(takes_busy(Instant::now()));
        drop(taking);
        assert!(takes_busy(Instant::now()), "just after a take");
        assert!(!takes_busy(Instant::now() + AFTER_TAKE + Duration::from_secs(1)));
        let (one, two) = (Taking::start(), Taking::start());
        drop(one);
        assert!(takes_busy(Instant::now() + AFTER_TAKE * 2), "another take still running");
        drop(two);
    }

    #[test]
    fn spare_ids_never_clash_with_named_agents() {
        assert!(is_spare_id("agent_0a1b2c3d"));
        assert!(is_spare_id(&new_id()));
        for name in ["agent", "agent-2", "agent_xyz", "agent_0A1B2C3D", "agent_0a1b2c3", "lea"] {
            assert!(!is_spare_id(name), "{name}");
        }
        assert!(!is_spare_id(&crate::souls::profile_name("Agent 0a1b2c3d", &[])));
        assert!(!is_spare_id(&crate::souls::profile_name("agent_0a1b2c3d", &[])));
    }
}
