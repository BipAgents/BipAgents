//! Pick a writer only at issue time. A stored id selects its reader forever.
//! Neither a failed owner check nor an unavailable native runtime means Hermes.
use super::{deferred, Held};
use crate::{
    app::AppState,
    config::{AgentConfig, Config},
    threads::lab,
    Dict,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

#[derive(PartialEq)]
pub(super) enum Route {
    Native(String),
    Book(BookScope),
}

#[derive(PartialEq)]
pub(super) struct BookScope {
    principal: String,
    generation: i64,
}

// The ordinary listing helpers interpret unreadable JSON as an empty list.
// Never use that convention as evidence of ownership.
fn record(config: &Config, file: &str, objects: &[&str]) -> Result<Dict> {
    let path = std::path::Path::new(&config.data_dir()).join(file);
    let data: Dict = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Dict::new()),
        Err(e) => return Err(e.into()),
    };
    for key in objects {
        ensure!(data.get(*key).is_none_or(Value::is_object), "invalid ownership record");
    }
    Ok(data)
}

#[derive(serde::Serialize)]
struct Audience {
    family: bool,
    shared: Vec<String>,
    project: bool,
    exposed: bool,
}

fn audience(config: &Config, name: &str) -> Result<Audience> {
    let family = record(config, "family-agent.json", &["members"])?;
    ensure!(family.get("agents").is_none_or(|v| v.as_array().is_some_and(|a| a.iter().all(Value::is_string))));
    ensure!(family.get("agent").is_none_or(|v| v.is_null() || v.is_string()));
    let shares = record(config, "agent-shares.json", &["shared", "conversations"])?;
    let projects = record(config, "project-agents.json", &["projects"])?;
    if let Some(project) = projects.get("projects").and_then(|v| v.get(name)) {
        ensure!(project.is_object(), "invalid project");
    }
    record(config, "households.json", &["households"])?;
    if crate::rules::path(config).try_exists()? {
        let rules = record(config, crate::rules::FILE, &[])?;
        let version = rules.get("version").and_then(Value::as_u64).context("missing rules version")?;
        if version != 1 {
            ensure!(version == u64::from(crate::rules::VERSION), "unknown rules version");
            serde_json::from_value::<crate::rules::Rules>(Value::Object(rules))?;
        }
    }
    record(config, "rooms-guest.json", &["runs"])?;
    record(config, "read-shares.json", &["shares"])?;
    ensure!(!crate::agent_shares::is_shared_with_me(config, name));
    ensure!(
        !crate::agent_shares::relative_turn(config, name)
            && !crate::rooms_remote::guest_turn_going(config, name)
            && !crate::peers::household_turn(name),
        "another person's turn"
    );
    let family_agent = crate::family_thread::is_common(config, name);
    let mut shared = crate::agent_shares::shared_with(config, name);
    shared.sort();
    if !family_agent {
        if let Some(list) = shares.get("shared").and_then(|v| v.get(name)) {
            let ids = list.as_array().context("invalid sharing list")?;
            ensure!(ids.len() == shared.len() && ids.iter().all(Value::is_string), "unresolved share");
        }
    }
    let project = crate::project_agent::is_project(config, name);
    let exposed = crate::vault::others_facing(config, name);
    // Also covers the bridge's household receiver policy.
    ensure!(exposed || (!family_agent && shared.is_empty() && !project), "inconsistent ownership");
    Ok(Audience { family: family_agent, shared, project, exposed })
}

pub(super) fn route(config: &Config, name: &str) -> Result<Route> {
    let agent = config.agent(Some(name)).context("agent removed")?;
    ensure!(!config.bridge_key.is_empty() && !name.is_empty() && agent.name == name);
    let native = crate::agent_runtime::is_enabled(Some(config), name);
    let audience = audience(config, name)?;
    let generation = if lab::enabled() {
        let db = Connection::open_with_flags(&config.outbox.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.query_row(
            "SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0",
            [],
            |r| r.get::<_, i64>(0),
        )?
    } else {
        0
    };
    let principal = deferred::mac(
        config,
        json!([
            "held-owner",
            config.outbox.db_path,
            name,
            agent.hermes_key,
            agent.hermes_url,
            agent.host_home,
            agent.space,
            agent.hermes_home,
            config.hermes.home,
            native,
            audience,
            generation
        ]),
    );
    if lab::enabled() && native && !audience.exposed {
        Ok(Route::Native(principal))
    } else {
        Ok(Route::Book(BookScope { principal, generation }))
    }
}

impl Route {
    pub(super) fn stamp(&self) -> String {
        match self {
            Self::Native(owner) => format!("native-{owner}"),
            Self::Book(scope) => format!("book-{}", scope.principal),
        }
    }
}

pub(super) fn book(config: &Config, name: &str) -> Option<BookScope> {
    match route(config, name).ok()? {
        Route::Book(scope) => Some(scope),
        Route::Native(_) => None,
    }
}

pub(super) fn current(state: &AppState, agent: &AgentConfig) -> Result<Route> {
    let config = state.config();
    ensure!(config.agent(Some(&agent.name)) == Some(agent) && config.outbox.db_path == state.store.path());
    ensure!(state.hermes.is_rust_agent(agent) == crate::agent_runtime::is_enabled(Some(&config), &agent.name));
    // A guest or an ambiguous caller cannot turn a missing right into a
    // reason to use the book.
    ensure!(matches!(crate::shared_pages::who(state, &agent.name, ""), crate::shared_pages::Who::Owner));
    route(&config, &agent.name)
}

pub(super) fn owner(config: &Config, held: &Held) -> bool {
    if held.run.is_empty() || deferred::resumed(&held.run) || crate::agent_shares::relative_run(config, &held.run) {
        return false;
    }
    held.routine.as_ref().is_none_or(|id| {
        crate::routines::get(config, id)
            .is_some_and(|r| r.agent == held.agent && r.enabled && r.by.is_none() && r.asker.is_none())
    })
}

impl BookScope {
    // The nonce stays stable when the same pending request joins a later run.
    fn id(&self, config: &Config, h: &Held, nonce: &str) -> String {
        let tag = deferred::mac(config, json!(["json", self.principal, nonce, h.agent, h.command, h.args_sha]));
        format!("j13_{nonce}_{tag}")
    }

    // Also bind a new answer to a pre-upgrade, unsigned card.
    pub(super) fn proof(&self, config: &Config, h: &Held) -> String {
        deferred::mac(config, json!(["once", self.principal, h.id, h.run, h.session, h.routine, h.command, h.args_sha]))
    }

    pub(super) fn stamp(&self, config: &Config, h: &mut Held) {
        h.id = self.id(config, h, &h.id);
    }

    pub(super) fn accepts(&self, config: &Config, h: &Held) -> bool {
        if !owner(config, h) || h.command.is_empty() || h.args_sha.is_empty() {
            return false;
        }
        if let Some((nonce, _)) = h.id.strip_prefix("j13_").and_then(|v| v.split_once('_')) {
            return h.id == self.id(config, h, nonce);
        }
        // Historical JSON ids are six random bytes. Never import an h13_ id,
        // even with the pilot disabled or after a change of engine.
        self.generation == 0 && h.id.len() == 12 && h.id.bytes().all(|c| c.is_ascii_hexdigit())
    }

    // Mark the account before an effect, and serialize the rename with freeze.
    pub(super) fn guard(&self, config: &Config) -> Result<Option<Connection>> {
        if !lab::enabled() {
            return Ok(None);
        }
        let db = Connection::open_with_flags(&config.outbox.db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        crate::store::durable_writer(&db)?;
        ensure!(
            db.execute(
                "UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND phase='active' AND generation=?",
                [self.generation]
            )? == 1
        );
        db.execute_batch("BEGIN IMMEDIATE")?;
        deferred::active(&db, self.generation)?;
        Ok(Some(db))
    }
}

#[test]
fn durability_guard_uses_its_own_full_writer() {
    if crate::test_process::lab() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::with_key("test");
    cfg.outbox.db_path = dir.path().join("bridge.db").display().to_string();
    let owner = crate::store::Store::open(&cfg.outbox.db_path).unwrap();
    let scope = BookScope { principal: "owner".into(), generation: 0 };
    for _ in 0..2 {
        let db = scope.guard(&cfg).unwrap().unwrap();
        assert_eq!(db.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0)).unwrap(), 2);
        assert!(db.query_row("SELECT dirty FROM lab_migration", [], |row| row.get::<_, bool>(0)).unwrap());
    }
    owner.close();
}
