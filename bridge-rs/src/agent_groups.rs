//! The person's groups of agents (« Perso », « Pro », « Famille » or a name of their own), for the apps' home screen:
//! a free-text name per agent, empty for none. The apps gather the groups by name across places. And the order the
//! person gave their agents, the same in every app.
//!
//!     PUT  /v1/agents/{agent_id}/group     {group} → {id, group}   ("" removes it; 404 for an unknown agent)
//!     PUT  /v1/agent-order                 {agents: [ids]} → {agents: [ids]}   (not under /agents/: an id there)
//!     data_dir/agent_groups.json           {"agents": {"<agent id>": "<group>"}, "order": ["<agent id>"]}
//!
//! `GET /v1/agents` lists the agents in that order, those not in it last, each saying whether it is in it (`ordered`:
//! none is while the person gave no order; an app without the key keeps its own).
//!
//! `GET /v1/agents` lists each agent's `group` (the apps offer « Déplacer vers… » only when the key is there), and
//! `POST /v1/agents` takes one for the new agent.
//!
//! No Python counterpart.

use std::path::PathBuf;
use std::sync::Mutex;

use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::put;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::Config;
use crate::web::{self, check_max_len, ApiResult, FieldError, HttpError, Json, Validate};
use crate::{py, Dict};

static LOCK: Mutex<()> = Mutex::new(());
pub const MAX_LEN: usize = 40;

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("agent_groups.json")
}

fn read_file(config: &Config) -> (Dict, Vec<String>) {
    let text = std::fs::read_to_string(path(config)).unwrap_or_default();
    let mut kept: Value = serde_json::from_str(&text).unwrap_or_default();
    let mut take = |key: &str| kept.get_mut(key).map(Value::take).unwrap_or_default();
    let groups = if let Value::Object(map) = take("agents") { map } else { Dict::new() };
    (groups, serde_json::from_value(take("order")).unwrap_or_default())
}

fn read_all(config: &Config) -> Dict {
    read_file(config).0
}

fn write_file(config: &Config, groups: &Dict, order: &[String]) -> std::io::Result<()> {
    let file = path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = file.with_extension("tmp");
    let text = py::dumps(&json!({"agents": groups, "order": order}));
    py::write_with_mode(&temporary.to_string_lossy(), text.as_bytes(), 0o600)?;
    std::fs::rename(&temporary, &file)
}

/// A group name as kept: trimmed, its runs of spaces and control characters made one space.
pub fn normalize(group: &str) -> String {
    group.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The group of `agent` ("" for none).
pub fn group_of(config: &Config, agent: &str) -> String {
    read_all(config).get(agent).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// Puts `agent` in `group` ("" takes it out of its group). Returns the name kept.
pub fn set_group(config: &Config, agent: &str, group: &str) -> std::io::Result<String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let group = normalize(group);
    let (mut groups, order) = read_file(config);
    if group.is_empty() {
        if groups.remove(agent).is_none() {
            return Ok(group);
        }
    } else {
        groups.insert(agent.to_string(), json!(group));
    }
    write_file(config, &groups, &order)?;
    Ok(group)
}

/// Keeps the person's order: this install's agents only, those `agents` leaves out (not on that phone yet) after them.
fn set_order(config: &Config, agents: Vec<String>) -> std::io::Result<Vec<String>> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (groups, before) = read_file(config);
    let mut order: Vec<String> = Vec::new();
    for id in agents.into_iter().map(|id| id.trim().to_lowercase()).chain(before) {
        if config.agents.contains_key(&id) && !order.contains(&id) {
            order.push(id);
        }
    }
    write_file(config, &groups, &order)?;
    Ok(order)
}

/// The listing's rows in the person's order, each with its `group` and `ordered`.
pub fn arrange(config: &Config, rows: &mut [Value]) {
    let (groups, order) = read_file(config);
    let place = |row: &Value| order.iter().position(|id| row["id"] == id.as_str());
    rows.sort_by_key(|row| place(row).unwrap_or(usize::MAX));
    for row in rows {
        row["group"] = row["id"].as_str().and_then(|id| groups.get(id)).cloned().unwrap_or_else(|| json!(""));
        row["ordered"] = json!(place(row).is_some());
    }
}

/// An agent deleted: out of its group and of the order.
pub fn forget(config: &Config, agent: &str) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut groups, mut order) = read_file(config);
    let before = (groups.len(), order.len());
    groups.remove(agent);
    order.retain(|id| id != agent);
    if before == (groups.len(), order.len()) {
        return Ok(());
    }
    write_file(config, &groups, &order)
}

#[derive(Debug, Clone, Deserialize)]
pub struct AgentGroup {
    #[serde(default)]
    pub group: String,
}

impl Validate for AgentGroup {
    fn validate(&self, errors: &mut Vec<FieldError>) {
        check_max_len(errors, "group", Some(self.group.trim()), MAX_LEN);
    }
}

async fn put_group(
    State(state): State<AppState>,
    UrlPath(agent_id): UrlPath<String>,
    Json(body): Json<AgentGroup>,
) -> ApiResult<Response> {
    let config = state.config();
    if !config.agents.contains_key(&agent_id) {
        return Err(HttpError::not_found());
    }
    let group = tokio::task::spawn_blocking(move || set_group(&config, &agent_id, &body.group).map(|g| (agent_id, g)))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(anyhow::Error::from)?;
    tracing::info!(agent = %group.0, group = %group.1, "agent group changed");
    Ok(web::ok(json!({"id": group.0, "group": group.1})))
}

#[derive(Debug, Clone, Deserialize)]
pub struct AgentOrder {
    pub agents: Vec<String>,
}

impl Validate for AgentOrder {}

async fn put_order(State(state): State<AppState>, Json(body): Json<AgentOrder>) -> ApiResult<Response> {
    let config = state.config();
    let order = tokio::task::spawn_blocking(move || set_order(&config, body.agents))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(anyhow::Error::from)?;
    Ok(web::ok(json!({"agents": order})))
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    Router::new().route("/agents/{agent_id}/group", put(put_group)).route("/agent-order", put(put_order))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_in(dir: &std::path::Path) -> Config {
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.join("bridge.db").to_string_lossy().into_owned();
        config
    }

    #[test]
    fn names_kept_tidy_and_removed() {
        assert_eq!(normalize("  Pro   perso\t\n"), "Pro perso");
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        assert_eq!(group_of(&config, "maison"), "");
        assert_eq!(set_group(&config, "maison", " Famille ").unwrap(), "Famille");
        set_group(&config, "travail", "Pro").unwrap();
        assert_eq!(group_of(&config, "maison"), "Famille");
        assert_eq!(set_group(&config, "maison", "  ").unwrap(), "");
        assert_eq!(group_of(&config, "maison"), "");
        assert_eq!(Value::Object(read_all(&config)), json!({"travail": "Pro"}));
    }

    #[test]
    fn one_order_kept_beside_the_groups() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config_in(dir.path());
        for name in ["a", "b", "c"] {
            config.agents.insert(name.into(), Default::default());
        }
        let listed = |config: &Config| {
            let mut rows: Vec<Value> = config.agents.keys().map(|id| json!({"id": id})).collect();
            arrange(config, &mut rows);
            rows.iter().map(|r| (r["id"].as_str().unwrap().to_string(), r["ordered"] == true)).collect::<Vec<_>>()
        };
        let is = |rows: &[(&str, bool)]| rows.iter().map(|(id, on)| (id.to_string(), *on)).collect::<Vec<_>>();
        // a file from before the order: the install's own, none chosen
        std::fs::write(dir.path().join("agent_groups.json"), r#"{"agents": {"a": "Pro"}}"#).unwrap();
        assert_eq!(listed(&config), is(&[("a", false), ("b", false), ("c", false)]));
        // an agent gone, one twice: dropped; one that phone doesn't have yet: last
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(set_order(&config, ids(&["c", "gone", "C", "a"])).unwrap(), ["c", "a"]);
        assert_eq!(listed(&config), is(&[("c", true), ("a", true), ("b", false)]));
        // a group changed leaves the order, an order the groups
        set_group(&config, "a", "").unwrap();
        set_group(&config, "b", "Perso").unwrap();
        assert_eq!(set_order(&config, ids(&["b", "a"])).unwrap(), ["b", "a", "c"]);
        assert_eq!(group_of(&config, "b"), "Perso");
        // deleted: out of both, the same name made again comes last
        forget(&config, "b").unwrap();
        assert_eq!((group_of(&config, "b"), listed(&config)), (String::new(), is(&[("a", true), ("c", true), ("b", false)])));
    }
}
