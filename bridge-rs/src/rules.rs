//! « Entre tes agents » (1.2, Alex 28/11: « juste "Isoler" »). Before, « Qui peut écrire à qui » (none | some | all,
//! with pairs), « Qui peut lire quoi » (the same for the shared folders) and « À l'écart » were three screens; now:
//!
//! - **Your own agents** read each other's shared folders, write to each other and share the memory (shared_memory.rs),
//!   by default, new ones included: nothing to tick.
//! - **« Isoler »** (`isolated`): an isolated agent reads no one and no one reads it, receives no message from the
//!   others and writes to none, and is out of the shared memory (agent_shared_memory.rs keeps its `off` with it). The
//!   protection of an outside model isolates the agent (agent_shared_memory.rs `guard_full`).
//! - **No rule of its own for health or a share** (Alex 05/12: « Il faut demander si on isole l'agent ou pas, pas
//!   l'isoler par défaut »): the agent the person gave their health to (health.rs) and one shared with a relative
//!   (agent_shares.rs) are « tes agents » like the others; the apps ask « Isoler cet agent ? » when « Santé » is turned
//!   on and when an agent is shared, and « Oui » is the plain « Isoler ». (29/11 to 05/12 the health agent was closed
//!   both ways and a shared one kept apart, by rule: that cut « Vie lit Wellness » and the podcast's sleep data.)
//! - **Agents others talk to as their own stay apart**, both ways: the family's agent, a project agent (Alex 05/12:
//!   always, no switch) and one another household's agents may write to (`RECEIVERS_FACE_OTHERS`): they are not
//!   « tes agents » for these rules.
//! - **« Parle à tes agents »** (`family_talks`): the family's agent and the person's own agents may exchange messages, each person for
//!   their own (rules_live.rs; household_asks.rs for a family's agent living on a relative's place). Off by default.
//!   Made from 1.1, only for the agents its list « Peut demander à » held (`family_only`), until the person sets it.
//! - **A linked household** (`households`, by id): « ses agents écrivent aux tiens » (`in`: which of YOUR agents
//!   theirs may write to) and « les tiens écrivent aux siens » (`out`: which of THEIR agents yours may write to), each
//!   none | all | only [agents]: the agents named are always the receiving side's. A way works only when both
//!   households allow it: what works is what both rules allow (`effective`), the other side's rule as its bridge last
//!   told it (`theirs`, rules_live.rs: `POST /family/rules`, signed with the link's own key). Until it said, nothing.
//!   Every agent of the sending side writes along a way that works, but for its isolated agents and its family's
//!   agent: each bridge leaves its own out. The messages go through the two bridges (household_asks.rs),
//!   never Hermes' Bot Mode (Alex 21/11).
//!
//! Every gate asks this module (`may_write`, `may_read`, through `allows` / `reads_of` for a config): agent_files.rs
//! (`targets`, the one gate of `send_files_to_agent` and `message_agent`), agent_messages.rs and household_asks.rs
//! (another household's agents, both ways), peers.rs (the contacts skill), family_news.rs, rooms_remote.rs, vault.rs
//! and shares.rs (its `load` is `reads_of`). `effective_links` and `effective_reads` list what the rules allow.
//!
//! `<data>/agent-rules.json` (0600), version 2. Made once at start from the version 1 file (`migrate_v1`, the rule of
//! 28/11: « on garde ce qui protège, on remet le reste au défaut »): isolated, every agent that was « à l'écart », had
//! its « Mémoire partagée » off, or had no link at all with another of the person's agents (under « Aucun » or
//! « Certains »); the others open; the reads open (they were closed by default: nobody had closed them); « Parle à
//! tes agents » on only where the family's agent could ask one of them; the households as they were.
//! What it did is said in its `migrated` record and the log. A place with no file at all (before 21/11): the pairs of
//! peers.json and shares.json give the same (`migrate_v0`).
//!
//! No Python counterpart.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::households::SEPARATOR;

pub const FILE: &str = "agent-rules.json";
pub const VERSION: u32 = 2;
/// What crosses between two households (`Wire`) did not change with version 2 of the file.
pub const WIRE_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    None,
    All,
    Only,
}

impl Scope {
    pub fn parse(text: &str) -> Option<Scope> {
        match text.trim() {
            "none" => Some(Scope::None),
            "all" => Some(Scope::All),
            "only" => Some(Scope::Only),
            _ => None,
        }
    }
}

/// Which agents of the receiving side a way reaches. `except`: with `all`, the agents its side leaves out (its own
/// « à l'écart » and family's agent, as its bridge says them).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rule {
    #[serde(default)]
    pub mode: Scope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
}

fn sorted(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let set: BTreeSet<String> = items.into_iter().filter(|a| !a.trim().is_empty()).collect();
    set.into_iter().collect()
}

impl Rule {
    pub fn none() -> Rule {
        Rule::default()
    }

    pub fn all() -> Rule {
        Rule { mode: Scope::All, ..Rule::default() }
    }

    pub fn only<S: Into<String>>(agents: impl IntoIterator<Item = S>) -> Rule {
        Rule { mode: Scope::Only, agents: agents.into_iter().map(Into::into).collect(), except: Vec::new() }.tidy()
    }

    /// Sorted, no repeats, `agents` only with `only` (an empty one is `none`), `except` only with `all`: two rules that
    /// allow the same agents are equal, and sign the same.
    pub fn tidy(mut self) -> Rule {
        self.agents = sorted(std::mem::take(&mut self.agents));
        self.except = sorted(std::mem::take(&mut self.except));
        match self.mode {
            Scope::None => {
                self.agents.clear();
                self.except.clear();
            }
            Scope::All => self.agents.clear(),
            Scope::Only => {
                self.except.clear();
                if self.agents.is_empty() {
                    self.mode = Scope::None;
                }
            }
        }
        self
    }

    pub fn is_none(&self) -> bool {
        match self.mode {
            Scope::None => true,
            Scope::Only => self.agents.is_empty(),
            Scope::All => false,
        }
    }

    pub fn contains(&self, agent: &str) -> bool {
        match self.mode {
            Scope::None => false,
            Scope::All => !self.except.iter().any(|e| e == agent),
            Scope::Only => self.agents.iter().any(|a| a == agent),
        }
    }

    /// What both allow.
    pub fn and(&self, other: &Rule) -> Rule {
        match (self.mode, other.mode) {
            (Scope::None, _) | (_, Scope::None) => Rule::none(),
            (Scope::All, Scope::All) => {
                Rule { mode: Scope::All, agents: Vec::new(), except: [&self.except[..], &other.except[..]].concat() }
                    .tidy()
            }
            (Scope::All, Scope::Only) => Rule::only(other.agents.iter().filter(|a| self.contains(a)).cloned()),
            (Scope::Only, _) => Rule::only(self.agents.iter().filter(|a| other.contains(a)).cloned()),
        }
    }

    /// What either allows (« D'accord » adds what they propose to what you allowed).
    pub fn or(&self, other: &Rule) -> Rule {
        match (self.mode, other.mode) {
            (Scope::None, _) => other.clone().tidy(),
            (_, Scope::None) => self.clone().tidy(),
            (Scope::All, Scope::All) => Rule {
                mode: Scope::All,
                agents: Vec::new(),
                except: self.except.iter().filter(|e| other.except.contains(*e)).cloned().collect(),
            }
            .tidy(),
            (Scope::All, Scope::Only) => Rule {
                mode: Scope::All,
                agents: Vec::new(),
                except: self.except.iter().filter(|e| !other.agents.contains(*e)).cloned().collect(),
            }
            .tidy(),
            (Scope::Only, Scope::All) => other.or(self),
            (Scope::Only, Scope::Only) => Rule::only(self.agents.iter().chain(other.agents.iter()).cloned()),
        }
    }

    /// Whether every agent `other` allows, this one allows too. `universe`: every agent the two may name, when known
    /// (needed to compare `all` with a list).
    pub fn covers(&self, other: &Rule, universe: Option<&[String]>) -> bool {
        if other.is_none() {
            return true;
        }
        match (self.mode, other.mode) {
            (Scope::None, _) => false,
            (Scope::All, Scope::All) => self.except.iter().all(|e| other.except.contains(e)),
            (_, Scope::Only) => other.agents.iter().all(|a| self.contains(a)),
            (Scope::Only, Scope::All) => match universe {
                Some(every) => every.iter().filter(|a| other.contains(a)).all(|a| self.contains(a)),
                None => false,
            },
            (_, Scope::None) => true,
        }
    }

    /// A short mark of what it allows: a « Non merci » holds for this very proposal only.
    pub fn fingerprint(&self) -> String {
        let text = serde_json::to_string(&self.clone().tidy()).unwrap_or_default();
        hex::encode(&Sha256::digest(text.as_bytes())[..8])
    }

    /// As it is told to the other household: the agents `eligible` says take part (the others left out of a list, and
    /// named in `except` with `all`).
    fn told(&self, eligible: &[String], every: &[String]) -> Rule {
        match self.mode {
            Scope::None => Rule::none(),
            Scope::All => Rule {
                mode: Scope::All,
                agents: Vec::new(),
                except: every.iter().filter(|a| !eligible.contains(*a)).cloned().chain(self.except.clone()).collect(),
            }
            .tidy(),
            Scope::Only => Rule::only(self.agents.iter().filter(|a| eligible.contains(*a)).cloned()),
        }
    }
}

/// A way between this household and a linked one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Their agents write to yours (« ses agents écrivent aux tiens »).
    In,
    /// Yours write to theirs (« les tiens écrivent aux siens »).
    Out,
}

impl Way {
    pub fn parse(text: &str) -> Option<Way> {
        match text.trim() {
            "in" => Some(Way::In),
            "out" => Some(Way::Out),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Way::In => "in",
            Way::Out => "out",
        }
    }
}

/// The other side's rules as its bridge last told them, both ways seen from here.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Theirs {
    /// Their rule for their agents writing to yours (the agents named are yours).
    #[serde(rename = "in", default)]
    pub incoming: Rule,
    /// Their rule for yours writing to theirs (the agents named are theirs).
    #[serde(default)]
    pub out: Rule,
    /// They said « Non merci » to what you propose, by way.
    #[serde(default)]
    pub declined_in: bool,
    #[serde(default)]
    pub declined_out: bool,
    /// When their bridge said it.
    #[serde(default)]
    pub at: f64,
}

/// One linked household.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Household {
    /// « Ses agents écrivent aux tiens »: which of yours.
    #[serde(rename = "in", default)]
    pub incoming: Rule,
    /// « Les tiens écrivent aux siens »: which of theirs.
    #[serde(default)]
    pub out: Rule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theirs: Option<Theirs>,
    /// Your « Non merci » to their proposal, by way: its fingerprint (a new proposal asks again).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_in: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_out: Option<String>,
    /// Their agents (id, name) as their bridge last listed them (`/family/agents`): for the listings, never a gate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<(String, String)>,
    /// When your side last changed, and when their bridge last had it (rules_live.rs tells it again until then).
    #[serde(default)]
    pub changed: f64,
    #[serde(default)]
    pub told: f64,
    /// The proposal of theirs the person was last notified of, by way (one notification per proposal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notified_in: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notified_out: Option<String>,
}

impl Household {
    pub fn mine(&self, way: Way) -> &Rule {
        match way {
            Way::In => &self.incoming,
            Way::Out => &self.out,
        }
    }

    pub fn mine_mut(&mut self, way: Way) -> &mut Rule {
        match way {
            Way::In => &mut self.incoming,
            Way::Out => &mut self.out,
        }
    }

    /// Their rule for that way (none until their bridge said it).
    pub fn theirs_of(&self, way: Way) -> Rule {
        match (&self.theirs, way) {
            (Some(t), Way::In) => t.incoming.clone(),
            (Some(t), Way::Out) => t.out.clone(),
            (None, _) => Rule::none(),
        }
    }

    /// What works that way: what both allow.
    pub fn effective(&self, way: Way) -> Rule {
        self.mine(way).and(&self.theirs_of(way))
    }

    pub fn declined_by_me(&self, way: Way) -> Option<&String> {
        match way {
            Way::In => self.declined_in.as_ref(),
            Way::Out => self.declined_out.as_ref(),
        }
    }

    fn declined_by_me_mut(&mut self, way: Way) -> &mut Option<String> {
        match way {
            Way::In => &mut self.declined_in,
            Way::Out => &mut self.declined_out,
        }
    }

    pub fn declined_by_them(&self, way: Way) -> bool {
        match (&self.theirs, way) {
            (Some(t), Way::In) => t.declined_in,
            (Some(t), Way::Out) => t.declined_out,
            (None, _) => false,
        }
    }

    /// Their agents' ids, as last listed.
    pub fn their_agents(&self) -> Vec<String> {
        self.agents.iter().map(|(id, _)| id.clone()).collect()
    }

    fn notified_mut(&mut self, way: Way) -> &mut Option<String> {
        match way {
            Way::In => &mut self.notified_in,
            Way::Out => &mut self.notified_out,
        }
    }
}

/// The rules of `<data>/agent-rules.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    #[serde(default = "version")]
    pub version: u32,
    /// « Isoler » (« À l'écart » before 1.2, its key then `aside`).
    #[serde(default, alias = "aside", skip_serializing_if = "Vec::is_empty")]
    pub isolated: Vec<String>,
    /// « Parle à tes agents »: the family's agent may ask this person's own agents.
    #[serde(default)]
    pub family_talks: bool,
    /// « Parle à tes agents » as the migration from 1.1 made it: only the agents the family's agent could ask then, no
    /// more (the review of health-isolated-default, point 5: the health agent was never in a 1.1 list by itself). None:
    /// every one of the person's agents, the switch's own meaning (the person set it, or a new account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family_only: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub households: BTreeMap<String, Household>,
    /// The shared folders' links the sandboxes were last mounted for (shares.rs): a change of the rules mounts them
    /// again once, for the agents concerned only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_reads: Option<Vec<(String, String)>>,
    /// What the migration did (once, at the first start of this version).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrated: Option<Value>,
    /// The file could not be read: every link closed (never written: `change` refuses), until it is fixed.
    #[serde(skip)]
    pub closed: bool,
}

fn version() -> u32 {
    VERSION
}

fn wire_version() -> u32 {
    WIRE_VERSION
}

impl Default for Rules {
    /// A new account's: every agent of the person's own open to the others.
    fn default() -> Self {
        Rules {
            version: VERSION,
            isolated: Vec::new(),
            family_talks: false,
            family_only: None,
            households: BTreeMap::new(),
            applied_reads: None,
            migrated: None,
            closed: false,
        }
    }
}

impl Rules {
    /// A new account's (`Default`).
    pub fn new_account() -> Rules {
        Rules::default()
    }

    /// What a file that can't be read gives: nothing allowed.
    pub fn closed() -> Rules {
        Rules { closed: true, ..Rules::default() }
    }

    pub fn is_isolated(&self, agent: &str) -> bool {
        self.closed || self.isolated.iter().any(|a| a == agent)
    }

    /// Whether « Parle à tes agents » reaches `agent` (on, and in the 1.1 list the migration kept, if any).
    pub fn family_reaches(&self, agent: &str) -> bool {
        self.family_talks && self.family_only.as_ref().is_none_or(|only| only.iter().any(|a| a == agent))
    }

    /// Sorted lists, no repeats: two equal rules are equal files.
    pub fn tidy(mut self) -> Rules {
        self.isolated = sorted(self.isolated);
        self.family_only = self.family_only.map(sorted);
        for household in self.households.values_mut() {
            household.incoming = std::mem::take(&mut household.incoming).tidy();
            household.out = std::mem::take(&mut household.out).tidy();
            if let Some(theirs) = household.theirs.as_mut() {
                theirs.incoming = std::mem::take(&mut theirs.incoming).tidy();
                theirs.out = std::mem::take(&mut theirs.out).tidy();
            }
        }
        self
    }

    /// An agent gone (deleted): out of every list naming it as one of yours.
    pub fn forget_agent(&mut self, agent: &str) {
        self.isolated.retain(|a| a != agent);
        if let Some(only) = self.family_only.as_mut() {
            only.retain(|a| a != agent);
        }
        for household in self.households.values_mut() {
            if household.incoming.mode == Scope::Only {
                household.incoming.agents.retain(|a| a != agent);
                household.incoming = std::mem::take(&mut household.incoming).tidy();
            }
        }
    }
}

// -- what the rules allow ---------------------------------------------------------------------------------------------

/// One of this place's agents, as the rules see it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Agent {
    pub id: String,
    /// The family's agent (family_agent.rs).
    #[serde(default)]
    pub family: bool,
    /// A project agent, shown to friends (project_agent.rs).
    #[serde(default)]
    pub project: bool,
    /// Shared with a relative (agent_shares.rs): like any other of the person's agents for these rules unless isolated
    /// (Alex 05/12; the screen says it).
    #[serde(default)]
    pub shared: bool,
    /// The person's health is given to it (health.rs): like any other of the person's agents for these rules unless
    /// isolated (Alex 05/12; the screen says it).
    #[serde(default)]
    pub health: bool,
    /// It can share and read folders (shares.rs `why_not`).
    #[serde(default = "yes")]
    pub can_share: bool,
}

fn yes() -> bool {
    true
}

impl Agent {
    /// Out of the households' rules: the family's agent, a project agent.
    pub fn apart(&self) -> bool {
        self.family || self.project
    }
}

/// This place's agents and the households linked to it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct World {
    pub agents: Vec<Agent>,
    #[serde(default)]
    pub linked: BTreeSet<String>,
    /// The family's agents of other households this person is in (`agent__household`, agent_shares.rs): « Parle à
    /// tes agents » decides for them too, whatever the household's rules say.
    #[serde(default)]
    pub family_elsewhere: BTreeSet<String>,
}

impl World {
    /// `shares`: whether each agent can share (reads its profile; not needed for writing).
    pub fn of(config: &Config, shares: bool) -> World {
        let family: BTreeSet<String> = crate::family_agent::owns(config).into_iter().collect();
        let agents = config
            .agents
            .values()
            .map(|a| Agent {
                id: a.name.clone(),
                family: family.contains(&a.name),
                project: crate::project_agent::is_project(config, &a.name),
                shared: !crate::agent_shares::shared_with(config, &a.name).is_empty(),
                health: crate::health::enabled(config, &a.name),
                can_share: !shares || crate::shares::why_not(config, a).is_none(),
            })
            .collect();
        let linked = crate::households::Households::new(&crate::households::path_for(config))
            .load()
            .get("households")
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let family_elsewhere = crate::agent_shares::shared_with_me(config)
            .iter()
            .filter(|a| a.get("family").and_then(Value::as_bool).unwrap_or(false))
            .filter_map(|a| a.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        World { agents, linked, family_elsewhere }
    }

    pub fn agent(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.id == id)
    }

    /// (their agent, household) for another household's agent; None for one of ours.
    fn remote(&self, id: &str) -> Option<(String, String)> {
        if self.agent(id).is_some() {
            return None;
        }
        crate::households::split(id)
    }
}

/// Your agents that take part in the households' rules: not isolated, not the family's agent nor a project agent.
pub fn eligible(world: &World, rules: &Rules) -> Vec<String> {
    world.agents.iter().filter(|a| !a.apart() && !rules.is_isolated(&a.id)).map(|a| a.id.clone()).collect()
}

/// Whether another household's agents may write to `agent` (both sides agreeing), when that makes it one other people
/// talk to (`RECEIVERS_FACE_OTHERS`).
fn receives_from_households(world: &World, rules: &Rules, agent: &str) -> bool {
    RECEIVERS_FACE_OTHERS
        && rules
            .households
            .iter()
            .any(|(id, h)| world.linked.contains(id) && h.effective(Way::In).contains(agent))
}

/// Whether `agent` is one of the person's own agents for the rules between them: not the family's, a project agent or
/// one another household writes to, and not isolated. One shared with a relative is (Alex 05/12: asked at the share).
pub fn in_circle(world: &World, rules: &Rules, agent: &Agent) -> bool {
    !agent.apart() && !rules.is_isolated(&agent.id) && !receives_from_households(world, rules, &agent.id)
}

/// Whether `from` may write to `to` (an agent of this place by its id, another household's as `agent__household`).
pub fn may_write(world: &World, rules: &Rules, from: &str, to: &str) -> bool {
    if from == to || rules.closed {
        return false;
    }
    match (world.agent(from), world.agent(to)) {
        (Some(a), Some(b)) => {
            if rules.is_isolated(&a.id) || rules.is_isolated(&b.id) {
                return false;
            }
            if b.family {
                return rules.family_reaches(from) && in_circle(world, rules, a);
            }
            if a.family {
                // « Parle à tes agents »: the person's own agents only (those of its 1.1 list after the migration)
                return rules.family_reaches(&b.id) && in_circle(world, rules, b);
            }
            in_circle(world, rules, a) && in_circle(world, rules, b)
        }
        (Some(a), None) => {
            let Some((agent, household)) = world.remote(to) else { return false };
            if world.family_elsewhere.contains(to) {
                return world.linked.contains(&household) && rules.family_reaches(from) && in_circle(world, rules, a);
            }
            !a.apart()
                && !rules.is_isolated(&a.id)
                && world.linked.contains(&household)
                && rules.households.get(&household).is_some_and(|h| h.effective(Way::Out).contains(&agent))
        }
        (None, Some(b)) => {
            let Some((_, household)) = world.remote(from) else { return false };
            if world.family_elsewhere.contains(from) {
                // the family's agent of another household: « Parle à tes agents », the person's own agents only
                return world.linked.contains(&household)
                    && rules.family_reaches(&b.id)
                    && !rules.is_isolated(&b.id)
                    && in_circle(world, rules, b);
            }
            opens_to(world, rules, &household, &b.id)
        }
        (None, None) => false,
    }
}

/// Whether the agents of household `household` may write to your `agent` (any of theirs: their bridge checks which).
pub fn opens_to(world: &World, rules: &Rules, household: &str, agent: &str) -> bool {
    let Some(b) = world.agent(agent) else { return false };
    !rules.closed
        && !b.apart()
        && !rules.is_isolated(&b.id)
        && world.linked.contains(household)
        && rules.households.get(household).is_some_and(|h| h.effective(Way::In).contains(&b.id))
}

/// Whether `reader` may read what `source` shares (both of this place, both able to share): « Vie lit Wellness »,
/// the health agent's folder too unless it is isolated (Alex 05/12).
pub fn may_read(world: &World, rules: &Rules, reader: &str, source: &str) -> bool {
    let (Some(r), Some(s)) = (world.agent(reader), world.agent(source)) else { return false };
    r.id != s.id
        && !rules.closed
        && r.can_share
        && s.can_share
        && in_circle(world, rules, r)
        && in_circle(world, rules, s)
}

/// Whether your side of the rules lets that agent of a linked household take part (yours may write to it, or theirs
/// to one of yours): rooms_remote.rs asks it for a guest of your discussions, their bridge checks its side at each
/// turn.
pub fn my_side_with(world: &World, rules: &Rules, id: &str) -> bool {
    let Some((agent, household)) = world.remote(id) else { return false };
    world.linked.contains(&household)
        && rules.households.get(&household).is_some_and(|h| h.out.contains(&agent) || !h.incoming.is_none())
}

/// The agents of a linked household the listings can name: as its bridge last listed them, and those a rule names.
fn named_there(household: &Household) -> Vec<String> {
    let mut out: BTreeSet<String> = household.their_agents().into_iter().collect();
    out.extend(household.out.agents.iter().cloned());
    out.extend(household.theirs_of(Way::Out).agents);
    out.into_iter().collect()
}

/// Every (writer, recipient) the rules allow, sorted: this place's agents between them, and with the agents of the
/// linked households their bridges listed.
pub fn effective_links(world: &World, rules: &Rules) -> Vec<(String, String)> {
    let mut out = BTreeSet::new();
    for a in &world.agents {
        for b in &world.agents {
            if may_write(world, rules, &a.id, &b.id) {
                out.insert((a.id.clone(), b.id.clone()));
            }
        }
    }
    for remote in &world.family_elsewhere {
        for mine in &world.agents {
            if may_write(world, rules, &mine.id, remote) {
                out.insert((mine.id.clone(), remote.clone()));
            }
        }
    }
    for (id, household) in &rules.households {
        if !world.linked.contains(id) {
            continue;
        }
        for theirs in named_there(household) {
            let remote = format!("{theirs}{SEPARATOR}{id}");
            for mine in &world.agents {
                if may_write(world, rules, &mine.id, &remote) {
                    out.insert((mine.id.clone(), remote.clone()));
                }
                if household.agents.iter().any(|(a, _)| *a == theirs) && may_write(world, rules, &remote, &mine.id) {
                    out.insert((remote.clone(), mine.id.clone()));
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Every (reader, source) the rules allow, sorted.
pub fn effective_reads(world: &World, rules: &Rules) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for r in &world.agents {
        for s in &world.agents {
            if may_read(world, rules, &r.id, &s.id) {
                out.push((r.id.clone(), s.id.clone()));
            }
        }
    }
    out.sort();
    out
}

/// Whether an agent another household's agents may write to counts as one other people talk to (vault.rs: out of the
/// shared hub once idle, its vault logins and Carnet news kept from it; here, apart from your other agents). Writing
/// to another household never counts (Alex 21/11: through the bridge). Receiving: as before (review 1, B1): one line.
pub const RECEIVERS_FACE_OTHERS: bool = true;

/// Your agents another household's agents may write to (both sides agreeing): vault.rs counts them only while
/// `RECEIVERS_FACE_OTHERS`.
pub fn household_receivers(world: &World, rules: &Rules) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (id, household) in &rules.households {
        if !world.linked.contains(id) {
            continue;
        }
        let incoming = household.effective(Way::In);
        out.extend(eligible(world, rules).into_iter().filter(|a| incoming.contains(a)));
    }
    out
}

/// Whether `agent` may write to some agent of a linked household (the bridge's `message_agent` is offered then).
pub fn writes_to_households(world: &World, rules: &Rules, agent: &str) -> bool {
    let Some(a) = world.agent(agent) else { return false };
    !a.apart()
        && !rules.is_isolated(agent)
        && rules.households.iter().any(|(id, h)| world.linked.contains(id) && !h.effective(Way::Out).is_none())
}

/// The households whose agents may write to `agent`, or `agent` to theirs (vault.rs `others_names`).
pub fn households_of(world: &World, rules: &Rules, agent: &str) -> Vec<String> {
    let Some(a) = world.agent(agent) else { return Vec::new() };
    if a.apart() || rules.is_isolated(agent) {
        return Vec::new();
    }
    rules
        .households
        .iter()
        .filter(|(id, h)| {
            world.linked.contains(*id) && (!h.effective(Way::Out).is_none() || h.effective(Way::In).contains(agent))
        })
        .map(|(id, _)| id.clone())
        .collect()
}

// -- both households agreeing -----------------------------------------------------------------------------------------

/// Where one way with a household stands, for the screen (« en attente de Chi », « Chi propose », « d'accord »).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WayState {
    pub mine: Rule,
    /// Theirs as their bridge last said it (null: not yet).
    pub theirs: Option<Rule>,
    pub effective: Rule,
    /// `off` | `waiting` (what you allow waits for them) | `proposed` (they propose more than you allow: a card) |
    /// `agreed` | `declined` (they said « Non merci » to what you propose).
    pub state: &'static str,
    pub waiting: bool,
    pub proposed: bool,
    pub declined_by_them: bool,
    pub declined_by_me: bool,
}

/// Every agent a way may name: yours (way in), theirs as listed (way out; None when never listed).
fn universe(world: &World, rules: &Rules, household: &Household, way: Way) -> Option<Vec<String>> {
    match way {
        Way::In => Some(eligible(world, rules)),
        Way::Out => Some(household.their_agents()).filter(|a| !a.is_empty()),
    }
}

/// What their side proposes that a « D'accord » may take: for their agents writing to yours (`in`) with a list, only
/// the agents you have that take part (a name you don't have never opens a future agent of that name); else their
/// rule as it is.
fn offered(world: &World, rules: &Rules, household: &Household, way: Way) -> Rule {
    let theirs = household.theirs_of(way);
    match (way, theirs.mode) {
        (Way::In, Scope::Only) => {
            let mine = eligible(world, rules);
            Rule::only(theirs.agents.iter().filter(|a| mine.contains(*a)).cloned())
        }
        _ => theirs,
    }
}

pub fn way_state(world: &World, rules: &Rules, id: &str, way: Way) -> WayState {
    let household = rules.households.get(id).cloned().unwrap_or_default();
    let every = universe(world, rules, &household, way);
    let mine = household.mine(way).clone();
    let theirs = household.theirs.as_ref().map(|_| household.theirs_of(way));
    let their_rule = theirs.clone().unwrap_or_default();
    let declined_by_them = household.declined_by_them(way);
    let declined_by_me = household.declined_by_me(way).is_some_and(|fp| *fp == their_rule.fingerprint());
    // what their side leaves out on purpose (its « à l'écart ») never waits
    let wish = mine.and(&Rule { mode: Scope::All, agents: Vec::new(), except: their_rule.except.clone() });
    let waiting = !wish.is_none() && !their_rule.covers(&wish, every.as_deref()) && !declined_by_them;
    let offer = offered(world, rules, &household, way);
    let proposed = !offer.is_none() && !mine.covers(&offer, every.as_deref()) && !declined_by_me;
    let effective = mine.and(&their_rule);
    let state = if proposed {
        "proposed"
    } else if waiting {
        "waiting"
    } else if !effective.is_none() {
        "agreed"
    } else if declined_by_them && !mine.is_none() {
        "declined"
    } else {
        "off"
    };
    WayState { mine, theirs, effective, state, waiting, proposed, declined_by_them, declined_by_me }
}

/// The person sets their own rule for a way with household `id`: what they propose beyond it is answered by that
/// very choice (no card asks them again until they propose something new). True when it changed.
pub fn set_mine(world: &World, rules: &mut Rules, id: &str, way: Way, rule: Rule, now: f64) -> bool {
    let rule = rule.tidy();
    let household = rules.households.entry(id.to_string()).or_default();
    let changed = *household.mine(way) != rule;
    *household.mine_mut(way) = rule;
    if changed {
        household.changed = now;
    }
    let every = universe(world, rules, &rules.households[id], way);
    let offer = offered(world, rules, &rules.households[id], way);
    let household = rules.households.get_mut(id).expect("just made");
    let theirs = household.theirs_of(way);
    if !offer.is_none() && !household.mine(way).covers(&offer, every.as_deref()) {
        *household.declined_by_me_mut(way) = Some(theirs.fingerprint());
    }
    changed
}

/// « D'accord » to their proposal that way: what they propose added to what you allow (for their agents writing to
/// yours, only the agents you have: `offered`). False: nothing proposed.
pub fn accept(world: &World, rules: &mut Rules, id: &str, way: Way) -> bool {
    let Some(offer) = rules.households.get(id).map(|h| offered(world, rules, h, way)) else { return false };
    let Some(household) = rules.households.get_mut(id) else { return false };
    if offer.is_none() {
        return false;
    }
    let mine = household.mine(way).or(&offer);
    *household.mine_mut(way) = mine;
    *household.declined_by_me_mut(way) = None;
    true
}

/// « Non merci » to their proposal that way (this very one: a new proposal asks again). False: nothing proposed.
pub fn decline(rules: &mut Rules, id: &str, way: Way) -> bool {
    let Some(household) = rules.households.get_mut(id) else { return false };
    let theirs = household.theirs_of(way);
    if theirs.is_none() {
        return false;
    }
    *household.declined_by_me_mut(way) = Some(theirs.fingerprint());
    true
}

/// Their proposal that way, when it waits for the person (a card in the Boîte), with its fingerprint.
pub fn pending_proposal(world: &World, rules: &Rules, id: &str, way: Way) -> Option<(Rule, String)> {
    if !world.linked.contains(id) {
        return None;
    }
    let state = way_state(world, rules, id, way);
    let theirs = state.theirs.filter(|_| state.proposed)?;
    let fingerprint = theirs.fingerprint();
    let household = rules.households.get(id)?;
    Some((offered(world, rules, household, way), fingerprint))
}

/// Whether the person was told of that proposal already; marks it told. (One notification per proposal.)
pub fn first_notice(rules: &mut Rules, id: &str, way: Way, fingerprint: &str) -> bool {
    let Some(household) = rules.households.get_mut(id) else { return false };
    let slot = household.notified_mut(way);
    if slot.as_deref() == Some(fingerprint) {
        return false;
    }
    *slot = Some(fingerprint.to_string());
    true
}

// -- what two households tell each other ------------------------------------------------------------------------------

/// What this side tells a linked household (`POST /family/rules`), from this side: for each way, the rule and
/// whether you said « Non merci » to what they propose. Nothing else: no agent names, no other data.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Wire {
    #[serde(default = "wire_version")]
    pub v: u32,
    /// Your agents writing to mine: which of mine (my `in`).
    #[serde(default)]
    pub from_you: Rule,
    /// Mine writing to yours: which of yours (my `out`).
    #[serde(default)]
    pub to_you: Rule,
    /// I said « Non merci » to your agents writing to mine as you propose (your `out`).
    #[serde(default)]
    pub declined_from_you: bool,
    /// I said « Non merci » to mine writing to yours as you propose (your `in`).
    #[serde(default)]
    pub declined_to_you: bool,
    #[serde(default)]
    pub at: f64,
}

/// What this side tells household `id` now.
pub fn wire_for(world: &World, rules: &Rules, id: &str, now: f64) -> Wire {
    let household = rules.households.get(id).cloned().unwrap_or_default();
    let every: Vec<String> = world.agents.iter().map(|a| a.id.clone()).collect();
    let mine_in = household.incoming.told(&eligible(world, rules), &every);
    let declined = |way: Way| household.declined_by_me(way).is_some_and(|fp| *fp == household.theirs_of(way).fingerprint());
    Wire {
        v: WIRE_VERSION,
        from_you: mine_in,
        to_you: household.out.clone().tidy(),
        declined_from_you: declined(Way::In),
        declined_to_you: declined(Way::Out),
        at: now,
    }
}

/// Their side as their bridge told it, kept for household `id`. True when it changed anything.
pub fn heard(rules: &mut Rules, id: &str, wire: &Wire) -> bool {
    let household = rules.households.entry(id.to_string()).or_default();
    let theirs = Theirs {
        incoming: wire.to_you.clone().tidy(),
        out: wire.from_you.clone().tidy(),
        declined_in: wire.declined_to_you,
        declined_out: wire.declined_from_you,
        at: wire.at,
    };
    let changed = household.theirs.as_ref().map(|t| Theirs { at: wire.at, ..t.clone() }) != Some(theirs.clone());
    household.theirs = Some(theirs);
    changed
}

type HmacSha256 = Hmac<Sha256>;

/// A key that signs what two households send each other for `purpose` (`rules`, `ask`, `answer`): from the link's own
/// key (family_seal.rs). None: a link made before it had one.
pub fn link_key(seal: &str, purpose: &[u8]) -> Option<[u8; 32]> {
    let base = crate::family_seal::decode_key(seal)?;
    Some(crate::family_seal::hkdf(b"bip-agent-rules-v1", &base, purpose))
}

/// The key that signs what two households tell each other of their rules.
pub fn signing_key(seal: &str) -> Option<[u8; 32]> {
    link_key(seal, b"rules")
}

/// HMAC-SHA256 of `bytes`, in hex.
pub fn mac(key: &[u8; 32], bytes: &[u8]) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC takes any key");
    mac.update(bytes);
    hex::encode(mac.finalize().into_bytes())
}

/// Whether `signature` is `bytes`' HMAC with `key` (in constant time).
pub fn mac_ok(key: &[u8; 32], bytes: &[u8], signature: &str) -> bool {
    let Ok(given) = hex::decode(signature.trim()) else { return false };
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC takes any key");
    mac.update(bytes);
    mac.verify_slice(&given).is_ok()
}

pub fn sign(key: &[u8; 32], wire: &Wire) -> String {
    mac(key, &serde_json::to_vec(wire).unwrap_or_default())
}

pub fn signed_by(key: &[u8; 32], wire: &Wire, signature: &str) -> bool {
    mac_ok(key, &serde_json::to_vec(wire).unwrap_or_default(), signature)
}

// -- the migration from version 1 (and from the pairs of before 21/11) ------------------------------------------------

fn pairs_of(data: &Value, key: &str) -> Vec<(String, String)> {
    data.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|x| x.as_array().filter(|p| p.len() == 2))
                .map(|p| (crate::py::py_str(&p[0]), crate::py::py_str(&p[1])))
                .collect()
        })
        .unwrap_or_default()
}

fn strings_of(data: &Value, key: &str) -> Vec<String> {
    data.get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// The rules a version 1 file gives (pure: `at_start` writes them once), and what was done. `memory_off`: the agents
/// whose « Mémoire partagée » was off (agent_shared_memory.rs).
///
/// Isolated: « à l'écart », the shared memory off, and, under « Aucun » or « Certains », every agent of the person's
/// own (not the family's nor a project agent) that wrote to no other of them, was written to by none, read none and
/// was read by none. Under « Tous » nobody lacked a link (a new agent joined at once). The reads open (`may_read`);
/// « Parle à tes agents » on when a family's agent of this place could ask one of them.
pub fn migrate_v1(world: &World, v1: &Value, memory_off: &[String]) -> (Rules, Vec<String>) {
    let mut notes = Vec::new();
    // (a version 1 file always says both; one written by hand without them: fail-closed « Aucun »)
    let mode = |key: &str, default: &str| v1.get(key).and_then(Value::as_str).unwrap_or(default).to_string();
    let (write, read) = (mode("write", "none"), mode("read", "none"));
    let pairs = pairs_of(v1, "pairs");
    let reads = pairs_of(v1, "reads");
    let aside = strings_of(v1, "aside");
    let own: Vec<&Agent> = world.agents.iter().filter(|a| !a.apart()).collect();
    let households: BTreeMap<String, Household> =
        v1.get("households").cloned().and_then(|h| serde_json::from_value(h).ok()).unwrap_or_default();
    // used for migration notes only: a family/household link must NOT silently open own agents to each other
    let family_targets: BTreeSet<String> = v1
        .get("family")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.values())
        .flat_map(|t| t.as_array().cloned().unwrap_or_default())
        .filter_map(|t| t.as_str().map(str::to_string))
        .collect();
    let with_households = |id: &str| households.values().any(|h| h.incoming.contains(id) || !h.out.is_none());
    let linked_by = |id: &str, list: &[(String, String)]| {
        list.iter().any(|(x, y)| (x == id || y == id) && x != y && own.iter().any(|o| o.id == *x) && own.iter().any(|o| o.id == *y))
    };
    let mut isolated: BTreeSet<String> = aside.iter().cloned().collect();
    for agent in &aside {
        notes.push(format!("{agent}: « à l'écart » before, isolated"));
    }
    for agent in memory_off {
        if world.agent(agent).is_some() && isolated.insert(agent.clone()) {
            notes.push(format!("{agent}: its shared memory was off, isolated"));
        }
    }
    // Under « Certains » (including v0 peers.json migration), if no own↔own link exists and exactly ONE own agent was
    // targeted by the family agent, keeping that single agent un-isolated preserves `famille → agent` without opening
    // any pair of own agents to each other. Under explicit « Aucun » (`write == "none" && read == "none"`), or whenever
    // un-isolating would open >= 2 own agents to each other, every unlinked own agent stays isolated (fail-closed).
    let mut own_linked: BTreeSet<String> = BTreeSet::new();
    for agent in &own {
        if isolated.contains(&agent.id) {
            continue;
        }
        // under « Tous », nothing lacked: a new agent was linked at once
        let writes = match write.as_str() {
            "all" => true,
            "some" => linked_by(&agent.id, &pairs),
            _ => false,
        };
        let reads_any = match read.as_str() {
            "all" => true,
            "some" => linked_by(&agent.id, &reads),
            _ => false,
        };
        if writes || reads_any {
            own_linked.insert(agent.id.clone());
        }
    }
    let family_only: Vec<String> = if write != "none" || read != "none" {
        own.iter()
            .filter(|a| !isolated.contains(&a.id) && !own_linked.contains(&a.id) && family_targets.contains(&a.id))
            .map(|a| a.id.clone())
            .collect()
    } else {
        Vec::new()
    };
    let sole_family_target = if own_linked.is_empty() && family_only.len() == 1 {
        Some(family_only[0].clone())
    } else {
        None
    };
    for agent in &own {
        if isolated.contains(&agent.id)
            || own_linked.contains(&agent.id)
            || sole_family_target.as_deref() == Some(agent.id.as_str())
        {
            continue;
        }
        isolated.insert(agent.id.clone());
        let extra = match (family_targets.contains(&agent.id), with_households(&agent.id)) {
            (true, true) => " (kept isolated despite earlier family and household links)",
            (true, false) => " (kept isolated despite earlier family link)",
            (false, true) => " (kept isolated despite earlier household link)",
            (false, false) => "",
        };
        notes.push(format!("{}: no link with another of the person's agents, isolated{extra}", agent.id));
    }
    // « Parle à tes agents »: on where a family's agent of this place could ask some of the person's agents, for
    // exactly those (review of health-isolated-default, point 5: never wider than 1.1, the health agent included)
    let family_list: BTreeSet<String> = v1
        .get("family")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.iter())
        .filter(|(fa, _)| world.agent(fa).is_some_and(|a| a.family))
        .flat_map(|(_, targets)| targets.as_array().cloned().unwrap_or_default())
        .filter_map(|t| t.as_str().map(str::to_string))
        .collect();
    let family_talks = !family_list.is_empty();
    if family_talks {
        notes.push(format!(
            "the family's agent could ask some of the person's agents: « Parle à tes agents » on for them only ({})",
            family_list.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    let family_only = family_talks.then(|| family_list.into_iter().collect());
    let applied_reads = v1.get("applied_reads").cloned().and_then(|a| serde_json::from_value(a).ok());
    if read != "all" {
        notes.push("the shared folders: read by the person's other agents now".to_string());
    }
    let rules = Rules {
        version: VERSION,
        isolated: isolated.into_iter().collect(),
        family_talks,
        family_only,
        households,
        applied_reads,
        migrated: None,
        closed: false,
    };
    (rules.tidy(), notes)
}

/// The rules for a place that never had the file (its pairs in peers.json and shares.json, before 21/11): the same
/// as a version 1 file under « Certains » with those pairs. Neither file: a new account (every place that ran 1.1 has
/// its file; a new place starts with no agent).
pub fn migrate_v0(world: &World, links: Option<Vec<(String, String)>>, reads: Option<Vec<(String, String)>>, memory_off: &[String]) -> (Rules, Vec<String>) {
    if links.is_none() && reads.is_none() {
        return (Rules::new_account(), vec!["no rules before: a new account's".to_string()]);
    }
    let links = links.unwrap_or_default();
    let mut family: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (from, to) in &links {
        if world.agent(from).is_some_and(|a| a.family) && world.agent(to).is_some_and(|b| !b.family) {
            family.entry(from.clone()).or_default().push(to.clone());
        }
    }
    let v1 = json!({"write": "some", "pairs": links, "read": "some", "reads": reads.unwrap_or_default(), "family": family});
    let (rules, mut notes) = migrate_v1(world, &v1, memory_off);
    notes.insert(0, "made from the pairs of before (peers.json, shares.json); the households' links are asked again".to_string());
    (rules, notes)
}

// -- the file ---------------------------------------------------------------------------------------------------------

/// One read-change-write of the rules at a time in the process.
static WRITING: Mutex<()> = Mutex::new(());

pub fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(FILE)
}

/// Pairs of agents, as the files of before kept them (None: no such file).
type Pairs = Option<Vec<(String, String)>>;

/// What peers.json and shares.json held (they are never written by this version).
fn before_of(config: &Config) -> (Pairs, Pairs) {
    let read = |name: &str, key: &str| -> Option<Vec<(String, String)>> {
        let text = std::fs::read_to_string(PathBuf::from(config.data_dir()).join(name)).ok()?;
        let data: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Some(pairs_of(&data, key))
    };
    (read("peers.json", "links"), read("shares.json", "reads"))
}

/// The agents whose « Mémoire partagée » was off (agent_shared_memory.rs), for the migration.
fn memory_off(config: &Config) -> Vec<String> {
    crate::agent_shared_memory::read(config).off
}

/// Explicit integer `version` of a JSON rules object (`1` or `VERSION`); None for anything else (non-object,
/// missing `version`, non-integer `version`).
fn file_version(data: &Value) -> Option<u64> {
    data.as_object()?.get("version")?.as_u64()
}

/// The rules as the migration would make them now (no file, or a version 1 file), with its notes; None: a version 2
/// file is there. An unreadable file or an unknown/missing version returns Err so `at_start` never overwrites it open.
fn migrated(config: &Config) -> anyhow::Result<Option<(Rules, Vec<String>)>> {
    let world = World::of(config, false);
    match std::fs::read_to_string(path(config)) {
        Ok(text) => {
            let data: Value = serde_json::from_str(&text)?;
            match file_version(&data) {
                Some(1) => Ok(Some(migrate_v1(&world, &data, &memory_off(config)))),
                Some(v) if v == u64::from(VERSION) => {
                    let _: Rules = serde_json::from_value(data)?;
                    Ok(None)
                }
                other => anyhow::bail!("agent-rules.json unreadable: unsupported or missing version {other:?}"),
            }
        }
        Err(exc) if exc.kind() == std::io::ErrorKind::NotFound => {
            let (links, reads) = before_of(config);
            Ok(Some(migrate_v0(&world, links, reads, &memory_off(config))))
        }
        Err(exc) => Err(exc.into()),
    }
}

/// The rules. Not migrated yet: what `at_start` will write. A file that can't be read (or isn't a version 1 or 2
/// rules object): everything closed (said in the log), never a new account's defaults.
pub fn load(config: &Config) -> Rules {
    match std::fs::read_to_string(path(config)) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(data) if file_version(&data) == Some(1) => {
                migrate_v1(&World::of(config, false), &data, &memory_off(config)).0
            }
            Ok(data) if file_version(&data) == Some(u64::from(VERSION)) => match serde_json::from_value::<Rules>(data) {
                Ok(rules) => rules,
                Err(exc) => {
                    tracing::warn!(error = %exc, "agent-rules.json unreadable: every link closed until it is fixed");
                    Rules::closed()
                }
            },
            Ok(data) => {
                tracing::warn!(version = ?file_version(&data), "agent-rules.json unreadable (not a rules file): every link closed until it is fixed");
                Rules::closed()
            }
            Err(exc) => {
                tracing::warn!(error = %exc, "agent-rules.json unreadable: every link closed until it is fixed");
                Rules::closed()
            }
        },
        Err(exc) if exc.kind() == std::io::ErrorKind::NotFound => {
            let (links, reads) = before_of(config);
            migrate_v0(&World::of(config, false), links, reads, &memory_off(config)).0
        }
        Err(exc) => {
            tracing::warn!(error = %exc, "agent-rules.json unreadable: every link closed until it is fixed");
            Rules::closed()
        }
    }
}

fn save(config: &Config, rules: &Rules) -> anyhow::Result<()> {
    let file = path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = file.with_file_name(format!("{FILE}.{}.{n}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let text = serde_json::to_string_pretty(rules)?;
    crate::py::write_with_mode(&tmp.to_string_lossy(), format!("{text}\n").as_bytes(), 0o600)?;
    std::fs::rename(&tmp, &file)?;
    Ok(())
}

/// The rules changed by `edit`, written once (tidy). Returns (before, after). A file that can't be read is never
/// written over (it would open what it closed).
pub fn change(config: &Config, edit: impl FnOnce(&mut Rules)) -> anyhow::Result<(Rules, Rules)> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut before = load(config);
    if before.closed {
        anyhow::bail!("agent-rules.json can't be read: fix or remove it first (every link stays closed meanwhile)");
    }
    let unsaved = !path(config).exists() || migrated(config).ok().flatten().is_some();
    if !path(config).exists() && before.applied_reads.is_none() {
        // made before `at_start` ran: the folders are mounted for the reads of before
        before.applied_reads = Some(before_of(config).1.unwrap_or_default());
    }
    let mut after = before.clone();
    edit(&mut after);
    after.version = VERSION;
    let after = after.tidy();
    if after != before || unsaved {
        save(config, &after)?;
    }
    Ok((before, after))
}

/// At start, once: the version 2 rules made from what was there (`migrate_v1`, `migrate_v0`), written with what was
/// done, and said in the log. Idempotent: a place that has its version 2 rules keeps them.
pub fn at_start(config: &Config) -> anyhow::Result<bool> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let Some((mut rules, notes)) = migrated(config)? else { return Ok(false) };
    if rules.applied_reads.is_none() {
        // the folders are mounted for the reads as they were
        rules.applied_reads = Some(before_of(config).1.unwrap_or_default());
    }
    rules.migrated = Some(json!({"at": crate::py::time_time(), "to": VERSION, "notes": notes}));
    save(config, &rules)?;
    // isolated is out of the shared memory too (agent_shared_memory.rs): one choice for both from now on
    for agent in &rules.isolated {
        if crate::agent_shared_memory::has_setting(config, agent) {
            if let Err(err) = crate::agent_shared_memory::set(config, agent, false) {
                tracing::warn!(agent = %agent, error = %err, "agent rules: an isolated agent's shared memory not turned off");
            }
        }
    }
    tracing::info!(isolated = rules.isolated.len(), family_talks = rules.family_talks,
        households = rules.households.len(), "agent rules: version 2 (« Isoler »)");
    for note in &notes {
        tracing::info!(note = %note, "agent rules: migration");
    }
    Ok(true)
}

// -- for the gates of the other modules -------------------------------------------------------------------------------

/// The rules as the gates read them (review R4): `load`, plus every agent on an outside or unknown model the person
/// never took out of isolation for (agent_shared_memory::outside_restricted, read from where its model runs at each
/// call: a model changed by SSH counts at once, before the guard writes it in `isolated`). A household receiver is
/// left as it is (it is out of the circle already; `isolated` would close its household's way in).
pub fn gated(config: &Config) -> Rules {
    let mut rules = load(config);
    if rules.closed {
        return rules;
    }
    let receivers = if RECEIVERS_FACE_OTHERS {
        household_receivers(&World::of(config, false), &rules)
    } else {
        Default::default()
    };
    for agent in config.agents.values() {
        if !rules.is_isolated(&agent.name)
            && !receivers.contains(&agent.name)
            && crate::agent_shared_memory::outside_restricted(config, agent).is_some()
        {
            rules.isolated.push(agent.name.clone());
        }
    }
    rules
}

/// Whether `from` may write to `to` on this place (the one gate: `may_write`).
pub fn allows(config: &Config, from: &str, to: &str) -> bool {
    may_write(&World::of(config, false), &gated(config), from, to)
}

/// Every link the rules allow on this place (`effective_links`).
pub fn links_of(config: &Config) -> Vec<(String, String)> {
    effective_links(&World::of(config, false), &gated(config))
}

/// Every (reader, source) the rules allow on this place (`effective_reads`).
pub fn reads_of(config: &Config) -> Vec<(String, String)> {
    effective_reads(&World::of(config, true), &gated(config))
}

/// The agents of this place `agent` may write to.
pub fn local_targets(config: &Config, agent: &str) -> Vec<String> {
    let world = World::of(config, false);
    let rules = gated(config);
    world.agents.iter().filter(|b| may_write(&world, &rules, agent, &b.id)).map(|b| b.id.clone()).collect()
}

/// Whether `agent` is isolated (« Isoler »).
pub fn isolated(config: &Config, agent: &str) -> bool {
    load(config).is_isolated(agent)
}

/// Their agents as their bridge just listed them, kept for the listings (written only when they changed).
pub fn remember_agents(config: &Config, household: &str, agents: &[(String, String)]) {
    if household.is_empty() {
        return;
    }
    let current = load(config);
    if current.households.get(household).map(|h| &h.agents[..]) == Some(agents) {
        return;
    }
    let listed = agents.to_vec();
    if let Err(exc) = change(config, |rules| {
        rules.households.entry(household.to_string()).or_default().agents = listed;
    }) {
        tracing::warn!(household, error = %exc, "their agents' list not kept");
    }
}

/// A household unlinked: its rules go.
pub fn forget_household(config: &Config, household: &str) {
    if let Err(exc) = change(config, |rules| {
        rules.households.remove(household);
    }) {
        tracing::warn!(household, error = %exc, "the household's rules not removed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `famille`: the family's agent; `projet`: a project agent; `cuisine`: shared with a relative; `sante`: the
    /// health agent; `mac…`: one that can't share folders.
    fn world(ids: &[&str], linked: &[&str]) -> World {
        World {
            agents: ids
                .iter()
                .map(|id| Agent {
                    id: id.to_string(),
                    family: *id == "famille",
                    project: *id == "projet",
                    shared: *id == "cuisine",
                    health: *id == "sante",
                    can_share: !id.starts_with("mac"),
                })
                .collect(),
            linked: linked.iter().map(|s| s.to_string()).collect(),
            family_elsewhere: BTreeSet::new(),
        }
    }

    fn p(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn chi(incoming: Rule, out: Rule, theirs: Option<(Rule, Rule)>) -> Household {
        Household {
            incoming,
            out,
            theirs: theirs.map(|(i, o)| Theirs { incoming: i, out: o, ..Theirs::default() }),
            agents: vec![("bip".into(), "Bip".into()), ("sum".into(), "Summarizer".into())],
            ..Household::default()
        }
    }

    /// 1.2 (red before: « Aucun » / « Certains » closed, the reads were closed by default): the person's own agents
    /// read and write each other by default, a new one at once.
    #[test]
    fn your_own_agents_read_and_write_each_other_by_default() {
        let w = world(&["vie", "wellness", "kerfy"], &[]);
        let r = Rules::new_account();
        assert_eq!(effective_links(&w, &r).len(), 6);
        assert_eq!(effective_reads(&w, &r), p(&[("kerfy", "vie"), ("kerfy", "wellness"), ("vie", "kerfy"),
            ("vie", "wellness"), ("wellness", "kerfy"), ("wellness", "vie")]));
        assert!(!may_write(&w, &r, "vie", "vie"));
        let later = world(&["vie", "wellness", "kerfy", "jardin"], &[]);
        assert!(may_write(&later, &r, "jardin", "vie") && may_read(&later, &r, "vie", "jardin"));
        // one that can't share folders writes all the same, reads nothing
        let w = world(&["vie", "mac"], &[]);
        assert!(may_write(&w, &r, "mac", "vie") && !may_read(&w, &r, "mac", "vie") && !may_read(&w, &r, "vie", "mac"));
    }

    /// « Isoler »: it reads no one, no one reads it, it receives nothing and writes to none, here or elsewhere.
    #[test]
    fn an_isolated_agent_is_out_of_everything() {
        let w = world(&["vie", "wellness", "kerfy"], &["chi"]);
        let mut r = Rules { isolated: vec!["kerfy".into()], ..Rules::default() };
        for other in ["vie", "wellness"] {
            assert!(!may_write(&w, &r, "kerfy", other) && !may_write(&w, &r, other, "kerfy"), "{other}");
            assert!(!may_read(&w, &r, "kerfy", other) && !may_read(&w, &r, other, "kerfy"), "{other}");
        }
        assert!(may_write(&w, &r, "vie", "wellness") && may_read(&w, &r, "vie", "wellness"));
        r.isolated.clear();
        assert!(may_read(&w, &r, "kerfy", "wellness") && may_write(&w, &r, "kerfy", "vie"));
        // a household both ways: never for an isolated agent
        r.isolated.push("kerfy".into());
        r.households.insert("chi".into(), chi(Rule::all(), Rule::all(), Some((Rule::all(), Rule::all()))));
        assert!(!may_write(&w, &r, "kerfy", "bip__chi") && !may_write(&w, &r, "bip__chi", "kerfy"));
        assert!(may_write(&w, &r, "vie", "bip__chi") && may_write(&w, &r, "bip__chi", "vie"));
        assert!(!eligible(&w, &r).contains(&"kerfy".to_string()));
        assert!(!writes_to_households(&w, &r, "kerfy") && households_of(&w, &r, "kerfy").is_empty());
    }

    /// Alex 05/12 (« Il faut demander si on isole l'agent ou pas, pas l'isoler par défaut »): the health agent has no
    /// rule of its own. Not isolated, « Vie lit Wellness » and Vie asks it, both ways, as with any of the person's
    /// agents (the households and « Parle à tes agents » as for any of them); isolated by the person, it reads no one,
    /// no one reads it, no message either way, no household. Red before (53e919aee, 29/11): closed by rule, isolated
    /// or not.
    #[test]
    fn the_health_agent_is_like_any_other_unless_the_person_isolates_it() {
        let w = world(&["vie", "sante", "famille", "wellness"], &["chi"]);
        let mut r = Rules { family_talks: true, ..Rules::default() };
        assert!(may_read(&w, &r, "vie", "sante") && may_read(&w, &r, "sante", "vie"), "« Vie lit Wellness »");
        assert!(may_write(&w, &r, "vie", "sante") && may_write(&w, &r, "sante", "vie"));
        assert!(may_write(&w, &r, "famille", "sante"), "« Parle à tes agents » as for any of them");
        r.households.insert("chi".into(), chi(Rule::all(), Rule::all(), Some((Rule::all(), Rule::all()))));
        // their agents writing to it make it one other people talk to, as for any of the person's agents
        assert!(opens_to(&w, &r, "chi", "sante") && writes_to_households(&w, &r, "sante"));
        assert!(eligible(&w, &r).contains(&"sante".to_string()));
        // isolated by the person: out of everything, here and with the households
        r.isolated.push("sante".into());
        assert!(!may_read(&w, &r, "vie", "sante") && !may_read(&w, &r, "sante", "vie"));
        for other in ["vie", "wellness", "famille", "bip__chi"] {
            assert!(!may_write(&w, &r, other, "sante"), "{other} → sante");
            assert!(!may_write(&w, &r, "sante", other), "sante → {other}");
        }
        assert!(!opens_to(&w, &r, "chi", "sante") && !writes_to_households(&w, &r, "sante"));
        assert!(!eligible(&w, &r).contains(&"sante".to_string()), "never told to a household");
        assert!(!effective_links(&w, &r).iter().any(|(a, b)| a == "sante" || b == "sante"));
        assert!(!effective_reads(&w, &r).iter().any(|(a, b)| a == "sante" || b == "sante"));
        // taken out again: as before, nothing kept from the isolation (the household writing to it, it is one other
        // people talk to, apart from the person's other agents like any such agent)
        r.isolated.clear();
        assert!(opens_to(&w, &r, "chi", "sante") && may_write(&w, &r, "bip__chi", "sante"));
        assert!(!may_write(&w, &r, "vie", "sante"));
        r.households.clear();
        assert!(may_read(&w, &r, "vie", "sante") && may_write(&w, &r, "vie", "sante"));
    }

    /// Un-isolating the health agent opens nothing more than un-isolating any agent of the person's: the same links,
    /// reads and household ways as an ordinary agent in its place (Alex 05/12: « households, family and agents shared
    /// with other people keep their own rules »).
    #[test]
    fn un_isolating_the_health_agent_opens_what_un_isolating_any_agent_opens() {
        let mut w = world(&["vie", "sante", "famille", "projet"], &["chi"]);
        w.family_elsewhere.insert("famille__alex".into());
        let mut r = Rules { family_talks: false, ..Rules::default() };
        r.households.insert("chi".into(), chi(Rule::only(["vie"]), Rule::all(), Some((Rule::all(), Rule::all()))));
        let links = |w: &World, r: &Rules, id: &str| -> Vec<(String, String)> {
            effective_links(w, r).into_iter().filter(|(a, b)| a == id || b == id)
                .map(|(a, b)| (a.replace(id, "X"), b.replace(id, "X"))).collect()
        };
        let health = links(&w, &r, "sante");
        let mut plain = w.clone();
        plain.agents.iter_mut().for_each(|a| a.health = false);
        assert_eq!(health, links(&plain, &r, "sante"), "the same as an ordinary agent");
        // a household's way in names Vie only: never the health agent by itself, nor the family's or a project agent
        assert!(!may_write(&w, &r, "bip__chi", "sante") && !opens_to(&w, &r, "chi", "sante"));
        assert!(!may_write(&w, &r, "famille", "sante") && !may_write(&w, &r, "famille__alex", "sante"), "switch off");
        assert!(!may_write(&w, &r, "projet", "sante") && !may_write(&w, &r, "sante", "projet"));
    }

    /// Alex 05/12: an agent shared with a relative is one of the person's agents for these rules unless isolated (the
    /// apps ask « Isoler cet agent ? » when it is shared); a project agent always stays apart, with no switch. Red
    /// before (53e919aee): `in_circle` left every shared agent out.
    #[test]
    fn an_agent_shared_with_a_relative_is_like_any_other_unless_isolated() {
        let w = world(&["vie", "cuisine", "projet"], &[]);
        let mut r = Rules::default();
        assert!(may_write(&w, &r, "vie", "cuisine") && may_write(&w, &r, "cuisine", "vie"));
        assert!(may_read(&w, &r, "vie", "cuisine") && may_read(&w, &r, "cuisine", "vie"));
        assert!(!may_write(&w, &r, "vie", "projet") && !may_write(&w, &r, "projet", "vie"), "a project agent: apart");
        r.isolated.push("cuisine".into());
        assert!(!may_write(&w, &r, "vie", "cuisine") && !may_write(&w, &r, "cuisine", "vie"));
        assert!(!may_read(&w, &r, "vie", "cuisine") && !may_read(&w, &r, "cuisine", "vie"));
    }

    /// The agents others talk to as their own stay apart from the person's own, both ways: the family's agent (but
    /// for « Parle à tes agents »), a project agent, one another household writes to.
    #[test]
    fn agents_other_people_talk_to_stay_apart() {
        let w = world(&["vie", "wellness", "projet", "famille"], &["chi"]);
        let mut r = Rules::default();
        for apart in ["projet", "famille"] {
            for own in ["vie", "wellness"] {
                assert!(!may_write(&w, &r, own, apart) && !may_read(&w, &r, own, apart), "{own} → {apart}");
                assert!(!may_write(&w, &r, apart, own) && !may_read(&w, &r, apart, own), "{apart} → {own}");
            }
        }
        // another household writes to Wellness (both agreeing): Wellness leaves the circle
        r.households.insert("chi".into(), chi(Rule::only(["wellness"]), Rule::none(), Some((Rule::all(), Rule::none()))));
        assert!(may_write(&w, &r, "bip__chi", "wellness"));
        assert!(!may_write(&w, &r, "vie", "wellness") && !may_read(&w, &r, "wellness", "vie"));
    }

    /// « Parle à tes agents » (1.2): off, the family's agent asks no one; on, only the person's own agents (never an
    /// isolated one nor a project agent; the health agent and one shared with a relative as any other since 05/12);
    /// the same switch governs messages to the common conversation.
    #[test]
    fn the_familys_agent_talks_to_your_agents_only_when_you_say_so() {
        let w = world(&["vie", "wellness", "sante", "cuisine", "projet", "famille"], &[]);
        let mut r = Rules::default();
        assert!(!may_write(&w, &r, "famille", "vie"));
        r.family_talks = true;
        assert!(may_write(&w, &r, "famille", "vie") && may_write(&w, &r, "famille", "wellness"));
        assert!(may_write(&w, &r, "famille", "sante") && may_write(&w, &r, "famille", "cuisine"));
        assert!(!may_write(&w, &r, "famille", "projet"));
        r.isolated.push("wellness".into());
        assert!(!may_write(&w, &r, "famille", "wellness"));
        assert!(may_write(&w, &r, "vie", "famille"));
        assert!(!may_read(&w, &r, "famille", "vie") && !may_read(&w, &r, "vie", "famille"));
        assert!(!may_write(&w, &r, "wellness", "famille") && !may_write(&w, &r, "projet", "famille"));
        r.family_only = Some(vec!["sante".into()]);
        assert!(!may_write(&w, &r, "vie", "famille") && may_write(&w, &r, "sante", "famille"));
    }

    /// « Parle à tes agents » decides for the family's agent of another household too (its messages come through the
    /// household link): never by the household's rules alone, never an isolated one.
    #[test]
    fn the_familys_agent_elsewhere_follows_your_switch_not_the_households_rules() {
        let mut w = world(&["vie", "sante", "kerfy"], &["nord"]);
        w.family_elsewhere.insert("famille__nord".into());
        let mut r = Rules { isolated: vec!["kerfy".into(), "sante".into()], ..Rules::default() };
        r.households.insert("nord".into(), chi(Rule::all(), Rule::none(), Some((Rule::all(), Rule::none()))));
        assert!(may_write(&w, &r, "bip__nord", "vie"), "the household's rules for its other agents");
        assert!(!may_write(&w, &r, "famille__nord", "vie"), "its family's agent: the switch off");
        r.households.insert("nord".into(), chi(Rule::none(), Rule::all(), Some((Rule::all(), Rule::all()))));
        assert!(!may_write(&w, &r, "vie", "famille__nord"));
        r.family_talks = true;
        r.households.clear();
        assert!(effective_links(&w, &r).contains(&("vie".into(), "famille__nord".into())));
        assert!(!may_write(&w, &r, "kerfy", "famille__nord"));
        assert!(may_write(&w, &r, "famille__nord", "vie"));
        assert!(!may_write(&w, &r, "famille__nord", "sante") && !may_write(&w, &r, "famille__nord", "kerfy"));
        w.linked.clear();
        assert!(!may_write(&w, &r, "famille__nord", "vie"), "unlinked: nothing");
    }

    /// Obligatory (1.2): what protected stays after the migration (« on garde ce qui protège »): « à l'écart », the
    /// shared memory off, no link under « Certains » or « Aucun » → isolated; the others open, the reads open; « Parle à
    /// tes agents » only where the family's agent could ask; the households as they were.
    #[test]
    fn the_migration_keeps_what_protected() {
        let w = world(&["vie", "wellness", "kerfy", "jardin", "budget", "famille"], &["chi"]);
        let v1 = json!({
            "version": 1, "write": "some", "read": "none",
            "pairs": [["vie", "wellness"], ["famille", "vie"]],
            "reads": [["budget", "vie"]],
            "aside": ["kerfy"],
            "family": {"famille": ["vie"]},
            "households": {"chi": {"in": {"mode": "only", "agents": ["vie"]}, "out": {"mode": "none"}}},
            "applied_reads": [["budget", "vie"]],
        });
        let (r, notes) = migrate_v1(&w, &v1, &["budget".to_string()]);
        assert_eq!(r.isolated, ["budget", "jardin", "kerfy"], "{notes:?}");
        assert!(r.family_talks);
        assert_eq!(r.family_only, Some(vec!["vie".to_string()]), "1.1's list, no more");
        assert_eq!(r.households["chi"].incoming, Rule::only(["vie"]));
        assert_eq!(r.applied_reads, Some(p(&[("budget", "vie")])));
        assert!(may_write(&w, &r, "vie", "wellness") && may_read(&w, &r, "wellness", "vie"), "the others open");
        assert!(!may_write(&w, &r, "jardin", "vie") && !may_read(&w, &r, "kerfy", "vie"));
        // « Aucun »: no one had a link, every one of them isolated; the family's agent's list empty: off
        let (r, _) = migrate_v1(&w, &json!({"write": "none", "read": "none", "family": {"famille": []}}), &[]);
        assert_eq!(r.isolated, ["budget", "jardin", "kerfy", "vie", "wellness"]);
        assert!(!r.family_talks);
        // « Tous »: nobody lacked a link; « à l'écart » still isolated
        let (r, _) = migrate_v1(&w, &json!({"write": "all", "read": "none", "aside": ["jardin"]}), &[]);
        assert_eq!(r.isolated, ["jardin"]);
        // nothing before: a new account
        assert_eq!(migrate_v0(&w, None, None, &[]).0, Rules::new_account());
        // before 21/11: the pairs give the same
        let (r, _) = migrate_v0(&w, Some(p(&[("vie", "wellness")])), None, &[]);
        assert_eq!(r.isolated, ["budget", "jardin", "kerfy"]);
        assert!(r.households.is_empty(), "the households' links are asked again");
    }

    /// Review of health-isolated-default, point 5 (the reviewer's probe): made from 1.1, « Parle à tes agents » reaches
    /// exactly the agents the family's agent could ask then. Red before: on for one, it reached every agent of the
    /// person's, the health agent too (no rule of its own since 05/12), and the whole family read its answers. Once the
    /// person sets the switch, it means all of their agents.
    #[test]
    fn parle_a_tes_agents_from_1_1_reaches_its_1_1_list_only() {
        let w = world(&["vie", "wellness", "sante", "famille"], &[]);
        let v1 = json!({"version": 1, "write": "all", "read": "all", "family": {"famille": ["vie"]}});
        let (mut r, notes) = migrate_v1(&w, &v1, &[]);
        assert!(r.family_talks && r.family_only == Some(vec!["vie".to_string()]), "{notes:?}");
        assert!(may_write(&w, &r, "famille", "vie"));
        assert!(!may_write(&w, &r, "famille", "sante") && !may_write(&w, &r, "famille", "wellness"), "wider than 1.1");
        assert!(!effective_links(&w, &r).iter().any(|(a, b)| a == "famille" && b == "sante"));
        let mut elsewhere = w.clone();
        elsewhere.linked.insert("alex".into());
        elsewhere.family_elsewhere.insert("famille__alex".into());
        assert!(!may_write(&elsewhere, &r, "famille__alex", "sante"));
        // the person sets « Parle à tes agents » (rules_live.rs): every one of their agents
        r.family_only = None;
        assert!(may_write(&w, &r, "famille", "sante") && may_write(&w, &r, "famille", "wellness"));
        // an agent gone leaves the list
        let mut r = migrate_v1(&w, &v1, &[]).0;
        r.forget_agent("vie");
        assert_eq!(r.family_only, Some(Vec::new()));
        assert!(!may_write(&w, &r, "famille", "vie"));
    }

    #[test]
    fn a_damaged_file_closes_everything_and_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(40));
        config.outbox.db_path = dir.path().join("outbox.db").to_string_lossy().into_owned();
        std::fs::write(dir.path().join(FILE), "{not json").unwrap();
        let closed = load(&config);
        assert!(closed.closed && closed.is_isolated("anyone"));
        let w = world(&["vie", "wellness"], &[]);
        assert!(!may_write(&w, &closed, "vie", "wellness") && !may_read(&w, &closed, "vie", "wellness"));
        assert!(change(&config, |r| r.family_talks = true).is_err());
        assert_eq!(std::fs::read_to_string(dir.path().join(FILE)).unwrap(), "{not json");
        // a version 1 file: made version 2 once, said in `migrated`
        std::fs::write(dir.path().join(FILE), r#"{"version": 1, "write": "all", "read": "none", "aside": ["vie"]}"#).unwrap();
        assert!(load(&config).is_isolated("vie"), "read as version 2 before at_start");
        assert!(at_start(&config).unwrap());
        assert!(!at_start(&config).unwrap(), "once");
        let rules = load(&config);
        assert_eq!((rules.version, rules.isolated.clone()), (VERSION, vec!["vie".to_string()]));
        assert!(rules.migrated.is_some());
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!text.contains("\"write\"") && !text.contains("\"aside\""), "{text}");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_deleted_agent_leaves_every_list() {
        let mut r = Rules { isolated: vec!["jardin".into(), "vie".into()], ..Rules::default() };
        r.households.insert("chi".into(), chi(Rule::only(["jardin"]), Rule::none(), None));
        r.forget_agent("jardin");
        assert_eq!(r.isolated, ["vie"]);
        assert!(r.households["chi"].incoming.is_none());
    }

    #[test]
    fn a_household_way_works_only_when_both_agree() {
        let w = world(&["vie", "wellness"], &["chi"]);
        let mut r = Rules::default();
        // you open Vie to Chi's agents; Chi has said nothing yet
        r.households.insert("chi".into(), chi(Rule::only(["vie"]), Rule::none(), None));
        assert!(!may_write(&w, &r, "bip__chi", "vie"));
        assert_eq!(way_state(&w, &r, "chi", Way::In).state, "waiting");
        // Chi says her agents may write to all of yours: what works is Vie
        heard(&mut r, "chi", &Wire { to_you: Rule::all(), ..Wire::default() });
        assert!(may_write(&w, &r, "bip__chi", "vie") && may_write(&w, &r, "new__chi", "vie"));
        assert!(!may_write(&w, &r, "bip__chi", "wellness"));
        let state = way_state(&w, &r, "chi", Way::In);
        assert_eq!((state.state, state.effective.clone()), ("proposed", Rule::only(["vie"])), "she proposes more");
        assert!(pending_proposal(&w, &r, "chi", Way::In).is_some());
        // « Non merci »: no card any more, she is told
        assert!(decline(&mut r, "chi", Way::In));
        assert!(pending_proposal(&w, &r, "chi", Way::In).is_none());
        assert_eq!(way_state(&w, &r, "chi", Way::In).state, "agreed");
        assert!(wire_for(&w, &r, "chi", 2.0).declined_from_you);
        // the way out: Chi opens her Bip to your agents
        heard(&mut r, "chi", &Wire { to_you: Rule::all(), from_you: Rule::only(["bip"]), ..Wire::default() });
        assert_eq!(way_state(&w, &r, "chi", Way::Out).state, "proposed");
        assert!(accept(&w, &mut r, "chi", Way::Out));
        assert_eq!(way_state(&w, &r, "chi", Way::Out).state, "agreed");
        assert!(may_write(&w, &r, "vie", "bip__chi") && may_write(&w, &r, "wellness", "bip__chi"));
        assert!(!may_write(&w, &r, "vie", "sum__chi"));
        assert!(writes_to_households(&w, &r, "vie") && writes_to_households(&w, &r, "wellness"));
        // unlinked: nothing
        let unlinked = world(&["vie", "wellness"], &[]);
        assert!(!may_write(&unlinked, &r, "vie", "bip__chi") && !may_write(&unlinked, &r, "bip__chi", "vie"));
    }

    #[test]
    fn what_they_said_no_to_shows_as_declined() {
        let w = world(&["vie"], &["chi"]);
        let mut r = Rules::default();
        r.households.insert("chi".into(), chi(Rule::none(), Rule::only(["bip"]), None));
        heard(&mut r, "chi", &Wire { declined_from_you: true, ..Wire::default() });
        let state = way_state(&w, &r, "chi", Way::Out);
        assert_eq!((state.state, state.waiting, state.declined_by_them), ("declined", false, true));
    }

    #[test]
    fn a_proposal_never_opens_an_agent_you_dont_have() {
        // Chi proposes her agents write to Vie, Santé and Banque; you only have Vie (review 1, B4)
        let w = world(&["vie"], &["chi"]);
        let mut r = Rules::default();
        r.households.insert("chi".into(), chi(Rule::none(), Rule::none(), Some((Rule::only(["vie", "sante", "banque"]), Rule::none()))));
        let (offer, _) = pending_proposal(&w, &r, "chi", Way::In).unwrap();
        assert_eq!(offer, Rule::only(["vie"]), "the card names your Vie only");
        assert!(accept(&w, &mut r, "chi", Way::In));
        assert_eq!(r.households["chi"].incoming, Rule::only(["vie"]), "never « sante » or « banque » for later");
        assert_eq!(way_state(&w, &r, "chi", Way::In).state, "agreed");
        assert!(pending_proposal(&w, &r, "chi", Way::In).is_none(), "no card once Vie is open");
        // only names you don't have: no card at all
        let mut r = Rules::default();
        r.households.insert("chi".into(), chi(Rule::none(), Rule::none(), Some((Rule::only(["sante"]), Rule::none()))));
        assert!(pending_proposal(&w, &r, "chi", Way::In).is_none());
        assert!(!accept(&w, &mut r, "chi", Way::In));
        assert_eq!(way_state(&w, &r, "chi", Way::In).state, "off");
        // « all of yours » stays all: the card says so
        r.households.get_mut("chi").unwrap().theirs.as_mut().unwrap().incoming = Rule::all();
        assert_eq!(pending_proposal(&w, &r, "chi", Way::In).unwrap().0, Rule::all());
    }

    #[test]
    fn rules_combine_like_sets() {
        let every: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        let ab = Rule::only(["b", "a", "a"]);
        assert_eq!(ab.agents, ["a", "b"]);
        assert_eq!(Rule::only(Vec::<String>::new()).mode, Scope::None);
        assert_eq!(Rule::all().and(&ab), ab);
        assert_eq!(ab.and(&Rule::only(["b", "c"])), Rule::only(["b"]));
        assert_eq!(ab.or(&Rule::only(["c"])), Rule::only(["a", "b", "c"]));
        assert!(Rule::all().covers(&ab, None) && !ab.covers(&Rule::all(), None));
        assert!(Rule::only(every.clone()).covers(&Rule::all(), Some(&every)));
        let but_c = Rule { mode: Scope::All, agents: vec![], except: vec!["c".into()] };
        assert!(!but_c.contains("c") && but_c.contains("a"));
        assert_eq!(but_c.and(&Rule::only(["a", "c"])), Rule::only(["a"]));
        assert_eq!(but_c.or(&Rule::only(["c"])), Rule::all());
        assert_ne!(ab.fingerprint(), Rule::all().fingerprint());
        assert_eq!(ab.fingerprint(), Rule::only(["a", "b"]).fingerprint());
    }

    #[test]
    fn the_wire_is_signed_with_the_links_own_key() {
        let seal = crate::family_seal::encode_key(&[7u8; 32]);
        let key = signing_key(&seal).unwrap();
        let wire = Wire { v: 1, from_you: Rule::only(["vie"]), at: 12.5, ..Wire::default() };
        let signature = sign(&key, &wire);
        assert!(signed_by(&key, &wire, &signature));
        let other = Wire { from_you: Rule::all(), ..wire.clone() };
        assert!(!signed_by(&key, &other, &signature));
        assert!(!signed_by(&signing_key(&crate::family_seal::encode_key(&[8u8; 32])).unwrap(), &wire, &signature));
        // what crosses: rules only, never names
        let text = serde_json::to_string(&wire).unwrap();
        assert_eq!(text, r#"{"v":1,"from_you":{"mode":"only","agents":["vie"]},"to_you":{"mode":"none"},"declined_from_you":false,"declined_to_you":false,"at":12.5}"#);
    }


    /// The cases the apps reuse (contracts/agent-rules/cases.json): each state and what the rules allow.
    #[test]
    fn the_contract_cases() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../contracts/agent-rules/cases.json"))
            .expect("contracts/agent-rules/cases.json");
        let cases: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(cases["version"], json!(VERSION));
        let cases = cases["cases"].as_array().unwrap();
        assert!(cases.len() >= 8);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let w: World = serde_json::from_value(json!({"agents": case["agents"], "linked": case["linked"]})).unwrap();
            let r: Rules = serde_json::from_value(case["rules"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
            let pairs = |v: &Value| -> Vec<(String, String)> {
                v.as_array().unwrap().iter().map(|x| (x[0].as_str().unwrap().into(), x[1].as_str().unwrap().into())).collect()
            };
            // The apps' 1.2 fixtures describe one-way family links. The server now mirrors each of those links.
            let mut links = pairs(&case["links"]);
            let replies: Vec<_> = links.iter().filter(|(a, _)| w.agent(a).is_some_and(|x| x.family))
                .map(|(a, b)| (b.clone(), a.clone())).collect();
            links.extend(replies.clone());
            links.sort();
            links.dedup();
            assert_eq!(effective_links(&w, &r), links, "{name}: links");
            assert_eq!(effective_reads(&w, &r), pairs(&case["reads"]), "{name}: reads");
            for check in case.get("may_write").and_then(Value::as_array).into_iter().flatten() {
                let (from, to, want) = (check[0].as_str().unwrap(), check[1].as_str().unwrap(), check[2].as_bool().unwrap());
                let mirrored = replies.iter().any(|(a, b)| a == from && b == to);
                assert_eq!(may_write(&w, &r, from, to), want || mirrored, "{name}: {from} → {to}");
            }
            for (id, ways) in case.get("ways").and_then(Value::as_object).into_iter().flatten() {
                for (way, want) in ways.as_object().unwrap() {
                    let state = way_state(&w, &r, id, Way::parse(way).unwrap());
                    assert_eq!(state.state, want.as_str().unwrap(), "{name}: {id} {way}");
                }
            }
        }
    }

    #[test]
    fn red_review_a_file_that_is_not_rules_closes_everything() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(40));
        config.outbox.db_path = dir.path().join("outbox.db").to_string_lossy().into_owned();
        for text in ["null", "[]", "42", "{}", r#"{"version": "2", "isolated": ["vie"]}"#, r#"{"version": 99}"#] {
            std::fs::write(dir.path().join(FILE), text).unwrap();
            assert!(load(&config).closed, "{text}: read as an open version 1 file");
            assert!(at_start(&config).is_err() || load(&config).closed, "{text}: written over as open rules");
        }
    }

    #[test]
    fn red_review_e_aucun_with_a_household_way_keeps_your_agents_apart() {
        let w = world(&["vie", "wellness", "famille"], &["chi"]);
        let v1 = json!({"version": 1, "write": "none", "read": "none",
            "households": {"chi": {"in": {"mode": "none"}, "out": {"mode": "all"}}}});
        let (r, notes) = migrate_v1(&w, &v1, &[]);
        assert!(!may_write(&w, &r, "vie", "wellness"), "« Aucun » opened by a household way: {notes:?}");
        assert!(r.is_isolated("vie") && r.is_isolated("wellness"), "both own agents kept isolated: {notes:?}");
        // Same with family_targets under write == "none" / read == "none": own agents stay isolated from each other
        let v1_family = json!({"version": 1, "write": "none", "read": "none", "family": {"famille": ["vie", "wellness"]}});
        let (rf, fnotes) = migrate_v1(&w, &v1_family, &[]);
        assert!(!may_write(&w, &rf, "vie", "wellness"), "« Aucun » opened by family_targets: {fnotes:?}");
        assert!(rf.is_isolated("vie") && rf.is_isolated("wellness"), "both own agents kept isolated: {fnotes:?}");
    }
}
