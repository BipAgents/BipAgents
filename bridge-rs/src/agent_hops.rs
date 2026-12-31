//! The hop cap between agents (Hermes 0.23 study §4.4-3, Alex's yes 6/11): agents writing to each other with
//! `message_agent` (agent_messages.rs) stop after `MAX_HOPS` messages since their person last spoke, and the person
//! decides whether they go on.
//!
//! Upstream Hermes caps bot-to-bot hops at 4 since 0.23 (`gateway.bot_loop_guard.max_hops`, PR #148903, after two
//! gateways relaunched each other for 17 h). Our `message_agent` is the bridge's own (Hermes patch 0016 leaves Hermes'
//! out), so upstream's guard never sees it: this module is ours.
//!
//! - **A chain** is everything agents write to each other from one turn nobody of them started: the person's message
//!   (any conversation), a room's turn, a routine's, a background task the person asked for. Its id is that turn's run
//!   (the run the hub follows, runs.rs `turn_of`); a turn the hub doesn't follow counts per agent (`untracked`), until
//!   it stays quiet `UNTRACKED_IDLE` seconds.
//! - **A hop** is one message from an agent to another one (one `message_agent` call; the answer comes back in that
//!   call). The turn the target answers in is a run started for the chain (agent_pairs.rs): its own messages are hops
//!   of the same chain, so A → B → A → B… counts up, as do A asking B again and again in one turn. A background task an
//!   agent of a chain starts (jobs.rs `start_task`, agent_messages.rs `start`) carries the chain on, and so do the
//!   turns that tell its end (its report in its agent's conversation, the report sent back to the agent that started
//!   it: jobs.rs `hand_back`, `report_back`): what an agent starts again from them counts in the same chain (review of
//!   bridge-work-1-2, 29/11: A started B with `back`, B's report came back in a new turn of A, which started B again,
//!   from zero hops each time).
//! - **A task keeps its chain** (`Link`, in its file: jobs.rs `chain`): the chain's key, its own mark (`uid`, new for
//!   each chain), its hops then, its root. The task's runs and its report turns rejoin it (`rejoin`), after a restart
//!   too (the chain is made again from the task's file). The tasks agents start among themselves in a chain (from a
//!   turn started for it, `Link::by_agents`) share one money limit (jobs.rs `chain_left`), at home too.
//! - **At the cap** the call is refused at once, with a clear error for the agent (« Limite d'échanges entre agents
//!   atteinte… »: answer your person, or ask them whether to go on), and the person gets ONE card in the conversation
//!   the chain started from (a bridge card, `bip-hops-<id>`: « Quotidien et Coach ont échangé 4 messages entre eux.
//!   Continuer l'échange ? »). « Oui » resets the chain (its turns still going may write again) and the agent goes on
//!   (card_place.rs `settle`: a turn of its own with the answer, a new chain); « Non » leaves it there.
//!
//! The chains live in memory (a restart ends their turns too; a task's runs and report turns make theirs again from
//! the task's `Link`); the cards in `<data>/agent-hops.json` (0600), the last `CARDS_KEPT`, until answered or
//! `CARD_DAYS` old.
//!
//! No Python counterpart.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::Config;
use crate::{py, Dict};

/// Messages between agents per chain (upstream's `max_hops`).
pub const MAX_HOPS: u32 = 4;
/// The person's card (`/v1/approvals`, `/v1/approve`).
pub const RUN_PREFIX: &str = "bip-hops-";
/// A turn the hub doesn't follow: its agent's messages count together until it is quiet this long (seconds).
pub const UNTRACKED_IDLE: f64 = 600.0;
/// A chain is forgotten after this long without a message (seconds).
const CHAIN_KEEP: f64 = 6.0 * 3600.0;
/// Cards kept, at most, and for how long.
const CARDS_KEPT: usize = 50;
const CARD_DAYS: f64 = 3.0;
/// A chain's card the person answered « Non »: no other card for it (its agents are told the cap, nothing more).
const DENIED: &str = "denied";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chain {
    pub id: String,
    /// This chain's own mark, new for each chain (an agent's untracked chain gets another when it starts again): its
    /// tasks carry it (`Link`), their money counted together (jobs.rs `chain_left`).
    pub uid: String,
    /// Messages between agents since the person last spoke (or tapped « Continuer »).
    pub hops: u32,
    /// The agent whose turn started it, and that turn (None: one the hub doesn't follow).
    pub root_agent: String,
    pub root_run: Option<String>,
    /// The agents that wrote or were written to, in order (the card names them).
    pub agents: Vec<String>,
    /// Its card waiting for the person, if any.
    pub card: Option<String>,
    pub last: f64,
    /// Set once « Continuer » (`reset`) has reset `hops` on this chain, so subsequent untracked hops still
    /// count as `by_agents: true` (money limit stays shared across « Continuer »).
    pub continued: bool,
}

#[derive(Default)]
struct Book {
    chains: HashMap<String, Chain>,
    /// Runs started for a chain (a target's answering turn, a task) -> the chain.
    runs: HashMap<String, String>,
}

static BOOK: LazyLock<Mutex<Book>> = LazyLock::new(|| Mutex::new(Book::default()));

fn book() -> std::sync::MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The chain id of a turn: the chain a run was started for, else the run itself (a root), else the agent's untracked
/// one.
fn key_of(book: &Book, agent: &str, run: Option<&str>) -> String {
    match run {
        Some(run) => book.runs.get(run).cloned().unwrap_or_else(|| run.to_string()),
        None => untracked(agent),
    }
}

fn untracked(agent: &str) -> String {
    format!("agent:{agent}")
}

fn new_uid() -> String {
    format!("c{}", &py::uuid4_hex()[..16])
}

/// A new chain for `agent`'s turn `run`, keyed `id`, at `now`.
fn new_chain(id: &str, agent: &str, run: Option<&str>, now: f64) -> Chain {
    Chain {
        id: id.to_string(),
        uid: new_uid(),
        root_agent: agent.to_string(),
        root_run: run.map(str::to_string),
        last: now,
        ..Chain::default()
    }
}

/// The chains not written in for `CHAIN_KEEP` forgotten, and the runs started for them.
fn prune(book: &mut Book, now: f64) {
    book.chains.retain(|_, c| now - c.last < CHAIN_KEEP);
    let live: std::collections::HashSet<String> = book.chains.keys().cloned().collect();
    book.runs.retain(|_, chain| live.contains(chain));
}

/// What `step` decided.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// The message may go: its chain, and its hop (1 for the first).
    Go { chain: String, hop: u32 },
    /// The cap is reached: the chain as it is (its card made by the caller when it has none yet).
    Capped(Chain),
}

/// `agent`, in its turn `run` (None: one the hub doesn't follow), writes to `target` at `now`: counted, or refused at
/// the cap.
pub fn step(agent: &str, run: Option<&str>, target: &str, now: f64) -> Step {
    let mut book = book();
    prune(&mut book, now);
    let id = key_of(&book, agent, run);
    let chain = book.chains.entry(id.clone()).or_insert_with(|| new_chain(&id, agent, run, now));
    if run.is_none() && chain.root_run.is_none() && now - chain.last >= UNTRACKED_IDLE {
        // an untracked turn: quiet long enough, the person spoke in between (a new chain: its tasks' money apart)
        chain.hops = 0;
        chain.agents.clear();
        chain.uid = new_uid();
        chain.continued = false;
    }
    chain.last = now;
    if chain.hops >= MAX_HOPS {
        if chain.agents.is_empty() {
            for name in [agent, target] {
                if !chain.agents.iter().any(|a| a == name) {
                    chain.agents.push(name.to_string());
                }
            }
        }
        return Step::Capped(chain.clone());
    }
    chain.hops += 1;
    for name in [agent, target] {
        if !chain.agents.iter().any(|a| a == name) {
            chain.agents.push(name.to_string());
        }
    }
    Step::Go { chain: id, hop: chain.hops }
}

// -- the creator's first message (Alex 2/12) -------------------------------------------------------------------------
//
// An agent that makes others (Bip's cards and teams, guide.rs, guide_team.rs) gives each its instructions: its FIRST
// message to an agent it has just made is not counted, once per new agent, only from that agent's creator, only to
// it. Every later message counts, and so does any other agent's (« Bip peut en créer 5, 6 ou même 10 », 10 first
// instructions went past the cap of 4 on the 2/12 lab). Kept in `<data>/agent-firsts.json` (0600): {new agent: its
// creator}, until used or the new agent is deleted.

const FIRSTS_FILE: &str = "agent-firsts.json";
static FIRSTS: Mutex<()> = Mutex::new(());

fn firsts_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(FIRSTS_FILE)
}

fn firsts_change<R>(config: &Config, change: impl FnOnce(&mut std::collections::BTreeMap<String, String>) -> R) -> R {
    let _one = FIRSTS.lock().unwrap_or_else(|e| e.into_inner());
    let path = firsts_path(config);
    let mut firsts: std::collections::BTreeMap<String, String> =
        std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let before = firsts.clone();
    let out = change(&mut firsts);
    if firsts != before {
        let written = match serde_json::to_vec(&firsts) {
            Ok(bytes) => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                crate::profile_files::write_atomic_with(&path, &bytes, 0o600).map_err(anyhow::Error::from)
            }
            Err(e) => Err(e.into()),
        };
        if let Err(exc) = written {
            tracing::warn!(error = %exc, "agent-firsts.json not written");
        }
    }
    out
}

/// `creator` just made `target`: its first message to it is not counted.
pub fn grant_first(config: &Config, target: &str, creator: &str) {
    firsts_change(config, |f| {
        f.insert(target.to_string(), creator.to_string());
    });
}

/// Whether `agent` writing to `target` is its creator's first message (taken: the next one counts).
pub fn take_first(config: &Config, agent: &str, target: &str) -> bool {
    firsts_change(config, |f| {
        if f.get(target).is_some_and(|c| c == agent) {
            f.remove(target);
            true
        } else {
            false
        }
    })
}

/// A deleted agent: no first message kept for it, nor any it was given as a creator (an agent made later under its
/// name never inherits one, review f3).
pub fn forget_first(config: &Config, target: &str) {
    firsts_change(config, |f| f.retain(|new, creator| new != target && creator != target));
}

/// At start: the first messages of agents no longer there, or whose creator is gone, dropped (an agent that went
/// without a deletion: a profile never made, review f3).
pub fn prune_firsts(config: &Config) {
    firsts_change(config, |f| f.retain(|new, creator| config.agents.contains_key(new) && config.agents.contains_key(creator)));
}

/// The chain of `agent`'s turn `run` for a message that is not counted (its creator's first): its agents noted, its
/// hops as they were, never refused.
pub fn step_first(agent: &str, run: Option<&str>, target: &str, now: f64) -> String {
    let mut book = book();
    prune(&mut book, now);
    let id = key_of(&book, agent, run);
    let chain = book.chains.entry(id.clone()).or_insert_with(|| new_chain(&id, agent, run, now));
    chain.last = now;
    for name in [agent, target] {
        if !chain.agents.iter().any(|a| a == name) {
            chain.agents.push(name.to_string());
        }
    }
    id
}

/// Run `run_id` was started for chain `chain` (the target's answering turn, a task started in the chain).
pub fn follow(run_id: &str, chain: &str) {
    let mut book = book();
    if book.chains.contains_key(chain) {
        book.runs.insert(run_id.to_string(), chain.to_string());
    }
}

/// A family message can wait behind another member. Transfer its hop count when its turn actually starts.
pub(crate) fn start_message(client_id: &str, run_id: &str) {
    let mut book = book();
    if let Some(chain) = book.runs.remove(&format!("send:{client_id}")) {
        book.runs.insert(run_id.into(), chain);
    }
}

/// Run `run_id` is over: what it writes next can't be its chain's any more.
pub fn forget_run(run_id: &str) {
    book().runs.remove(run_id);
}

/// Whether `run_id` is currently followed as a run started for an active chain (a pair turn, task run, or report turn).
pub fn is_followed(run_id: &str) -> bool {
    !run_id.is_empty() && book().runs.contains_key(run_id)
}

/// The agent whose turn started the chain run `run_id` answers in.
pub fn root_of(run_id: &str) -> Option<String> {
    let book = book();
    book.runs.get(run_id).and_then(|id| book.chains.get(id)).map(|c| c.root_agent.clone())
}

/// What a task keeps of the chain it was started in (jobs.rs `chain`): enough to rejoin it, after a restart too.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Link {
    /// The chain's key (a root run, an agent's untracked turns, or its `uid` when made again).
    pub key: String,
    pub uid: String,
    /// Its hops when the task started (a chain made again starts there).
    pub hops: u32,
    pub root_agent: String,
    pub root_run: Option<String>,
    /// Started by agents among themselves: from a turn started for the chain (a target's answering turn, a task's run,
    /// a report's turn), not from the turn of the person that began it. The chain's money limit counts these.
    pub by_agents: bool,
    /// The agents that have already exchanged in this chain (preserved across restarts for the cap card's sentence).
    pub agents: Vec<String>,
}

impl Link {
    pub fn to_value(&self) -> Value {
        json!({"key": self.key, "uid": self.uid, "hops": self.hops, "root_agent": self.root_agent,
               "root_run": self.root_run, "by_agents": self.by_agents, "agents": self.agents})
    }

    pub fn of(value: &Value) -> Option<Link> {
        let text = |k: &str| value.get(k).and_then(Value::as_str).map(str::to_string);
        let (key, uid) = (text("key").filter(|k| !k.is_empty())?, text("uid").filter(|u| !u.is_empty())?);
        let agents = value
            .get("agents")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        Some(Link {
            key,
            uid,
            hops: value.get("hops").and_then(Value::as_u64).unwrap_or(0).min(u64::from(u32::MAX)) as u32,
            root_agent: text("root_agent").unwrap_or_default(),
            root_run: text("root_run"),
            by_agents: value.get("by_agents").and_then(Value::as_bool).unwrap_or(false),
            agents,
        })
    }
}

/// The chain a task started now from `agent`'s turn `run` carries on (made when the turn has none yet: a task the
/// person's turn starts begins one, so what its report turns start again counts in it).
pub fn link_for_task(agent: &str, run: Option<&str>, now: f64) -> Link {
    let mut book = book();
    prune(&mut book, now);
    let id = key_of(&book, agent, run);
    let tracked_by_agents = run.is_some_and(|r| book.runs.contains_key(r));
    let chain = book.chains.entry(id.clone()).or_insert_with(|| new_chain(&id, agent, run, now));
    if run.is_none() && chain.root_run.is_none() && now - chain.last >= UNTRACKED_IDLE {
        chain.hops = 0;
        chain.agents.clear();
        chain.uid = new_uid();
        chain.continued = false;
    }
    chain.last = now;
    // Tracked turns started for the chain (`book.runs`), or untracked chains past hop 1 (or continued after reset):
    // direct person tasks (`hops == 0`, no agent exchange) stay `by_agents = false`.
    let by_agents = tracked_by_agents || (run.is_none() && (chain.hops > 1 || (chain.hops >= 1 && chain.continued)));
    Link {
        key: chain.id.clone(),
        uid: chain.uid.clone(),
        hops: chain.hops,
        root_agent: chain.root_agent.clone(),
        root_run: chain.root_run.clone(),
        by_agents,
        agents: chain.agents.clone(),
    }
}

/// A chain of its own for a task started by nobody's turn (the safety net, the Carnet's fill, a test).
pub fn link_alone(agent: &str, now: f64) -> Link {
    let mut book = book();
    prune(&mut book, now);
    let uid = new_uid();
    book.chains.insert(uid.clone(), Chain { uid: uid.clone(), ..new_chain(&uid, agent, None, now) });
    Link { key: uid.clone(), uid, root_agent: agent.to_string(), ..Link::default() }
}

/// Run `run_id` (a task's run, a turn telling its end) belongs to the chain of `link`: made again from it when it is
/// gone (a restart, six hours quiet), apart under its own mark when its key is another chain's now (an agent's
/// untracked turns started again).
pub fn rejoin(run_id: &str, link: &Link, now: f64) {
    if run_id.is_empty() || link.uid.is_empty() {
        return;
    }
    let mut book = book();
    prune(&mut book, now);
    let key = match book.chains.get(&link.key) {
        Some(chain) if chain.uid != link.uid => link.uid.clone(),
        _ => link.key.clone(),
    };
    let chain = book.chains.entry(key.clone()).or_insert_with(|| Chain {
        id: key.clone(),
        uid: link.uid.clone(),
        hops: link.hops,
        root_agent: link.root_agent.clone(),
        root_run: link.root_run.clone(),
        agents: link.agents.clone(),
        last: now,
        ..Chain::default()
    });
    for name in &link.agents {
        if !chain.agents.iter().any(|a| a == name) {
            chain.agents.push(name.clone());
        }
    }
    chain.last = now;
    book.runs.insert(run_id.to_string(), key);
}

/// The person said go on: the chain counts from zero again.
pub fn reset(id: &str) {
    if let Some(chain) = book().chains.get_mut(id) {
        chain.hops = 0;
        chain.card = None;
        chain.continued = true;
    }
}

fn set_card(id: &str, card: &str) {
    if let Some(chain) = book().chains.get_mut(id) {
        chain.card = Some(card.to_string());
    }
}

// -- the person's card -----------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Card {
    pub id: String,
    /// The agent whose conversation shows it (the chain's root).
    pub agent: String,
    pub chain: String,
    pub agents: Vec<String>,
    pub hops: u32,
    pub at: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cards {
    #[serde(default)]
    cards: Vec<Card>,
}

static FILE_LOCK: Mutex<()> = Mutex::new(());

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("agent-hops.json")
}

/// A deleted agent's cards « Continuer ? » go with it (erase.rs).
pub(crate) fn erase(config: &Config, gone: &crate::erase::Gone) -> std::io::Result<()> {
    let _guard = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::erase::book(&path(config), gone, &["cards"], &[])
}

fn load(config: &Config) -> Cards {
    std::fs::read(path(config)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn change<T>(config: &Config, edit: impl FnOnce(&mut Cards) -> T) -> T {
    let _held = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut cards = load(config);
    let now = py::time_time();
    cards.cards.retain(|c| now - c.at < CARD_DAYS * 86400.0);
    let out = edit(&mut cards);
    if cards.cards.len() > CARDS_KEPT {
        let extra = cards.cards.len() - CARDS_KEPT;
        cards.cards.drain(..extra);
    }
    let file = path(config);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(body) = serde_json::to_vec(&cards) {
        let tmp = file.with_extension("part");
        if py::write_with_mode(&tmp.to_string_lossy(), &body, 0o600).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }
    out
}

/// The card for a chain at its cap: made once (None: it has one waiting already). Its run id.
pub fn card_for(config: &Config, chain: &Chain) -> Option<String> {
    if chain.card.as_deref().is_some_and(|c| c == DENIED || waiting(config, c)) {
        return None;
    }
    let id = py::uuid4_hex()[..16].to_string();
    let card = Card {
        id: id.clone(),
        agent: chain.root_agent.clone(),
        chain: chain.id.clone(),
        agents: chain.agents.clone(),
        hops: chain.hops,
        at: py::time_time(),
    };
    change(config, |cards| cards.cards.push(card));
    let run_id = format!("{RUN_PREFIX}{id}");
    set_card(&chain.id, &run_id);
    Some(run_id)
}

fn waiting(config: &Config, run_id: &str) -> bool {
    let id = run_id.strip_prefix(RUN_PREFIX).unwrap_or(run_id);
    load(config).cards.iter().any(|c| c.id == id)
}

fn names(config: &Config, agents: &[String]) -> Vec<String> {
    agents.iter().map(|a| crate::mail_tidy::shown_agent(config, a)).collect()
}

/// « Quotidien et Coach », « Quotidien, Coach et Budget ».
fn joined(lang: &str, names: &[String]) -> String {
    let and = match lang {
        "fr" => "et",
        "de" => "und",
        "es" => "y",
        _ => "and",
    };
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} {and} {last}", head.join(", ")),
    }
}

/// The card's sentence, in the agent's language.
pub fn sentence(lang: &str, names: &[String], hops: u32) -> String {
    let who = joined(lang, names);
    match lang {
        "fr" => format!("{who} ont échangé {hops} messages entre eux sans toi. Continuer l'échange ?"),
        "de" => format!("{who} haben {hops} Nachrichten untereinander ausgetauscht. Weitermachen lassen?"),
        "es" => format!("{who} han intercambiado {hops} mensajes entre ellos. ¿Seguir con el intercambio?"),
        _ => format!("{who} have exchanged {hops} messages between themselves. Let them go on?"),
    }
}

pub fn card_item(config: &Config, card: &Card) -> Dict {
    let lang = crate::mail_tidy::language(config, &card.agent);
    let summary = sentence(&lang, &names(config, &card.agents), card.hops);
    let item = json!({
        "agent": card.agent, "run_id": format!("{RUN_PREFIX}{}", card.id), "request_id": card.id,
        "command": format!("message_agent · {} hops · {}", card.hops, card.agents.join(" ⇄ ")),
        "description": summary, "choices": ["once", "deny"], "created_at": card.at, "session_id": null,
        "bip_summary": summary,
        "bip_hops": {"agents": card.agents, "hops": card.hops, "max": MAX_HOPS},
    });
    match item {
        Value::Object(map) => map,
        _ => Dict::new(),
    }
}

pub fn pending_items(config: &Config, agent: Option<&str>) -> Vec<Dict> {
    let mut cards: Vec<Card> = load(config).cards.into_iter().filter(|c| agent.is_none_or(|a| a == c.agent)).collect();
    cards.sort_by(|a, b| a.at.total_cmp(&b.at));
    cards.iter().map(|c| card_item(config, c)).collect()
}

/// The person answered card `card_id`: « Oui » resets its chain (« Continuer »), « Non » leaves it at its cap. None:
/// no such card.
pub fn answer(config: &Config, agent: &str, card_id: &str, allow: bool) -> Option<bool> {
    let card = change(config, |cards| {
        let i = cards.cards.iter().position(|c| c.agent == agent && c.id == card_id)?;
        Some(cards.cards.remove(i))
    })?;
    if allow {
        reset(&card.chain);
    } else if let Some(chain) = book().chains.get_mut(&card.chain) {
        chain.card = Some(DENIED.to_string());
    }
    tracing::info!(agent, card = card_id, allow, "agent hops card answered");
    Some(allow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_queued_family_message_keeps_its_chain_once() {
        let (root, client) = fresh("family");
        let (first, next) = fresh("reply");
        let Step::Go { chain, .. } = step("bip", Some(&root), "famille", 5.0) else { panic!() };
        follow(&format!("send:{client}"), &chain);
        start_message(&client, &first);
        start_message(&client, &next);
        assert!(matches!(step("famille", Some(&first), "vie", 6.0), Step::Go { hop: 2, .. }));
        assert!(!is_followed(&next));
    }

    fn fresh(tag: &str) -> (String, String) {
        (format!("a-{tag}-{}", py::uuid4_hex()), format!("b-{tag}-{}", py::uuid4_hex()))
    }

    /// Alex 2/12: Bip makes ten agents and gives each its instructions: its first message to each is not counted;
    /// its next ones are, any other agent's are, and a second « first » is.
    #[test]
    fn the_creators_first_message_to_each_new_agent_is_not_counted() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/outbox.db").to_string_lossy().into_owned();
        let bip = format!("bip-{}", py::uuid4_hex());
        let root = format!("run-{}", py::uuid4_hex());
        let made: Vec<String> = (0..10).map(|i| format!("new{i}-{}", py::uuid4_hex())).collect();
        for agent in &made {
            grant_first(&config, agent, &bip);
        }
        // (a clock of its own, as the other tests here: a real one would prune their chains, BOOK is the process')
        let now = 5.0;
        // a non-creator writing to a new agent: counted, and Bip's first to it stays
        let coach = format!("coach-{}", py::uuid4_hex());
        assert!(!take_first(&config, &coach, &made[0]));
        assert!(matches!(step(&coach, None, &made[0], now), Step::Go { hop: 1, .. }));
        // the ten first instructions, in one of Bip's turns: none counted
        for agent in &made {
            assert!(take_first(&config, &bip, agent), "{agent}");
            step_first(&bip, Some(&root), agent, now);
        }
        assert_eq!(book().chains.get(&root).cloned().map(|c| c.hops), Some(0));
        // a second « first » to one of them, then more: counted, up to the cap
        for hop in 1..=MAX_HOPS {
            assert!(!take_first(&config, &bip, &made[1]));
            assert!(matches!(step(&bip, Some(&root), &made[1], now), Step::Go { hop: h, .. } if h == hop));
        }
        assert!(matches!(step(&bip, Some(&root), &made[2], now), Step::Capped(_)), "past the cap");
        // a deleted agent: nothing kept
        grant_first(&config, "gone", &bip);
        forget_first(&config, "gone");
        assert!(!take_first(&config, &bip, "gone"));
        assert_eq!(std::fs::metadata(firsts_path(&config)).unwrap().permissions().mode() & 0o777, 0o600);
    }

    /// Review f3: a first message kept for an agent that went without a deletion, or given by a creator that is gone,
    /// never outlives them (an agent later made under the creator's name inherited it).
    #[test]
    fn first_messages_never_outlive_their_agents() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/outbox.db").to_string_lossy().into_owned();
        for name in ["bip", "menu", "jardin"] {
            config.agents.insert(name.into(), crate::config::AgentConfig { name: name.into(), ..Default::default() });
        }
        grant_first(&config, "menu", "bip");
        grant_first(&config, "jardin", "bip");
        grant_first(&config, "never-made", "bip");
        grant_first(&config, "jardin2", "old-creator");
        prune_firsts(&config);
        assert!(!take_first(&config, "bip", "never-made") && !take_first(&config, "old-creator", "jardin2"));
        assert!(take_first(&config, "bip", "menu"), "both still there: kept");
        // its creator deleted: none of the firsts it gave stays
        forget_first(&config, "bip");
        assert!(!take_first(&config, "bip", "jardin"));
    }

    #[test]
    fn a_ping_pong_stops_at_the_cap_and_continuer_resets_it() {
        let (a, b) = fresh("pp");
        let root = format!("run-{}", py::uuid4_hex());
        // A's turn asks B (hop 1); B answers in a run started for the chain and writes back to A (hop 2)…
        let Step::Go { chain, hop } = step(&a, Some(&root), &b, 100.0) else { panic!("refused") };
        assert_eq!((chain.as_str(), hop), (root.as_str(), 1));
        follow("run-b-1", &chain);
        assert_eq!(step(&b, Some("run-b-1"), &a, 101.0), Step::Go { chain: root.clone(), hop: 2 });
        follow("run-a-2", &chain);
        assert_eq!(step(&a, Some("run-a-2"), &b, 102.0), Step::Go { chain: root.clone(), hop: 3 });
        assert_eq!(step(&a, Some(&root), &b, 103.0), Step::Go { chain: root.clone(), hop: 4 });
        // the fifth: refused, from any turn of the chain
        let Step::Capped(capped) = step(&b, Some("run-b-1"), &a, 104.0) else { panic!("not capped") };
        assert_eq!((capped.hops, capped.root_agent.as_str(), capped.root_run.as_deref()), (MAX_HOPS, a.as_str(), Some(root.as_str())));
        assert_eq!(capped.agents, vec![a.clone(), b.clone()]);
        assert!(matches!(step(&a, Some(&root), &b, 105.0), Step::Capped(_)));
        // another turn of the person: a chain of its own
        assert!(matches!(step(&a, Some("another-root"), &b, 106.0), Step::Go { hop: 1, .. }));
        // « Continuer »
        reset(&root);
        assert_eq!(step(&b, Some("run-b-1"), &a, 107.0), Step::Go { chain: root.clone(), hop: 1 });
        // a run over is its chain's no more
        forget_run("run-b-1");
        assert!(matches!(step(&b, Some("run-b-1"), &a, 108.0), Step::Go { hop: 1, .. }));
    }

    #[test]
    fn an_untracked_turn_counts_per_agent_until_it_is_quiet() {
        let (a, b) = fresh("un");
        for hop in 1..=MAX_HOPS {
            assert!(matches!(step(&a, None, &b, 10.0 + hop as f64), Step::Go { hop: h, .. } if h == hop));
        }
        assert!(matches!(step(&a, None, &b, 20.0), Step::Capped(_)));
        assert!(matches!(step(&a, None, &b, 20.0 + UNTRACKED_IDLE), Step::Go { hop: 1, .. }));
    }

    /// Review of bridge-work-1-2 (29/11): A starts B with `back`; B's report comes back in a new turn of A, which
    /// starts B again. That turn rejoins the task's chain (`rejoin`): its start is a hop of the same chain, by agents
    /// among themselves, and the cap comes. A chain gone (a restart) is made again from the task's link.
    #[test]
    fn a_report_turn_carries_the_tasks_chain() {
        let (a, b) = fresh("rb");
        let root = format!("run-{}", py::uuid4_hex());
        assert!(matches!(step(&a, Some(&root), &b, 1.0), Step::Go { hop: 1, .. }));
        let link = link_for_task(&a, Some(&root), 1.0);
        assert_eq!((link.key.as_str(), link.hops, link.by_agents), (root.as_str(), 1, false), "the person's own turn");
        // the task's run, then A's report turn
        rejoin("task-run-1", &link, 2.0);
        let report = format!("report-{}", py::uuid4_hex());
        rejoin(&report, &link, 3.0);
        assert_eq!(step(&a, Some(&report), &b, 4.0), Step::Go { chain: root.clone(), hop: 2 });
        let again = link_for_task(&a, Some(&report), 4.0);
        assert!(again.by_agents && again.uid == link.uid, "started among agents, in the same chain");
        assert_eq!(Link::of(&again.to_value()), Some(again.clone()));
        for hop in 3..=MAX_HOPS {
            assert!(matches!(step(&a, Some(&report), &b, 4.0 + hop as f64), Step::Go { hop: h, .. } if h == hop));
        }
        assert!(matches!(step(&a, Some(&report), &b, 10.0), Step::Capped(_)), "the cap counts the report turns");
        // the chain forgotten (a restart): made again from the link, its hops then
        book().chains.remove(&root);
        let later = format!("report-{}", py::uuid4_hex());
        rejoin(&later, &again, 11.0);
        let made = book().chains.get(&root).cloned().expect("made again");
        assert_eq!((made.uid.as_str(), made.hops), (link.uid.as_str(), again.hops));
        // an agent's untracked chain started again: a new mark, the old link rejoins apart under its own
        let (c, d) = fresh("ut");
        step(&c, None, &d, 100.0);
        let old = link_for_task(&c, None, 100.0);
        step(&c, None, &d, 100.0 + UNTRACKED_IDLE);
        assert_ne!(book().chains.get(&untracked(&c)).cloned().unwrap().uid, old.uid);
        let run = format!("report-{}", py::uuid4_hex());
        rejoin(&run, &old, 101.0 + UNTRACKED_IDLE);
        assert_eq!(book().chains.get(&old.uid).cloned().map(|ch| ch.uid), Some(old.uid.clone()));
        // a task nobody's turn started: a chain of its own
        let alone = link_alone(&c, 200.0);
        assert!(alone.key == alone.uid && !alone.by_agents && book().chains.get(&alone.key).cloned().is_some());
    }

    #[test]
    fn the_card_names_the_agents_in_the_persons_language() {
        let names = vec!["Quotidien".to_string(), "Coach".to_string()];
        assert_eq!(sentence("fr", &names, 4), "Quotidien et Coach ont échangé 4 messages entre eux sans toi. Continuer l'échange ?");
        let three = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        assert_eq!(joined("en", &three), "A, B and C");
    }

    #[test]
    fn one_card_per_chain_until_answered() {
        let dir = tempfile::tempdir().unwrap();
        let d = json!({"bridge_key": "k".repeat(40), "outbox": {"db_path": dir.path().join("bridge.db").to_string_lossy()},
                       "agents": {"Quotidien": {"hermes_url": "http://127.0.0.1:9", "hermes_key": "k".repeat(32)},
                                  "Coach": {"hermes_url": "http://127.0.0.1:9", "hermes_key": "k".repeat(32)}}});
        let config = crate::config::parse_config(&d, None).unwrap();
        let root = format!("run-{}", py::uuid4_hex());
        for n in 0..MAX_HOPS {
            step("quotidien", Some(&root), "coach", 1.0 + n as f64);
        }
        let Step::Capped(chain) = step("quotidien", Some(&root), "coach", 9.0) else { panic!("not capped") };
        let card = card_for(&config, &chain).expect("a card");
        assert!(card.starts_with(RUN_PREFIX));
        let Step::Capped(again) = step("quotidien", Some(&root), "coach", 10.0) else { panic!("not capped") };
        assert_eq!(card_for(&config, &again), None, "one card per chain");
        let items = pending_items(&config, Some("quotidien"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["run_id"], json!(card));
        assert_eq!(items[0]["choices"], json!(["once", "deny"]));
        let lang = crate::mail_tidy::language(&config, "quotidien");
        let expected = sentence(&lang, &["Quotidien".to_string(), "Coach".to_string()], MAX_HOPS);
        assert_eq!(items[0]["bip_summary"], json!(expected));
        assert!(pending_items(&config, Some("coach")).is_empty());
        let id = card.strip_prefix(RUN_PREFIX).unwrap();
        assert_eq!(answer(&config, "coach", id, true), None, "another agent's card");
        assert_eq!(answer(&config, "quotidien", id, true), Some(true));
        assert!(pending_items(&config, None).is_empty());
        assert!(matches!(step("quotidien", Some(&root), "coach", 11.0), Step::Go { hop: 1, .. }));
        assert_eq!(answer(&config, "quotidien", id, true), None, "answered already");
        // « Non »: at the cap it stays, without another card
        for n in 0..MAX_HOPS {
            step("quotidien", Some(&root), "coach", 12.0 + n as f64);
        }
        let Step::Capped(chain) = step("quotidien", Some(&root), "coach", 20.0) else { panic!("not capped") };
        let card = card_for(&config, &chain).expect("a card");
        assert_eq!(answer(&config, "quotidien", card.strip_prefix(RUN_PREFIX).unwrap(), false), Some(false));
        let Step::Capped(chain) = step("quotidien", Some(&root), "coach", 21.0) else { panic!("not capped") };
        assert_eq!(card_for(&config, &chain), None);
    }
}
