//! What the person allowed for good, in ONE list (1.2, Alex 29/11, inventaire question 3: « Toujours autorisé », « Sites
//! autorisés » and « Sites refusés » were three screens, and on a place of the offer a site allowed could not be taken
//! back). Readable and removable from the apps, the offer's places included:
//!
//! - `always`: a « Toujours » given before 1.2 (approval_level.rs). « Toujours autoriser » is no longer offered on the
//!   cards (nor Hermes' « Oui, pour cette conversation »): those already given are kept (Alex 29/11) and listed here.
//!
//! The routes (bridge key; `id`: the host, or the « Toujours »'s key):
//!
//!     GET    /v1/accords                        {items: [{kind, agent, agent_name, host?, key?, label, at}]}
//!     DELETE /v1/accords/{kind}/{agent}/{id}    the same listing; 404 when there is no such accord
//!
//! The sites allowed and refused for good (`site`, `refused`) are gone since 09/12/2026: no site needs the person's OK
//! any more (send_check.rs).
//!
//! No Python counterpart.

use axum::extract::{Path as UrlPath, State};
use axum::response::Response;
use axum::routing::{delete, get};
use axum::Router;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::Config;
use crate::web::{self, ApiResult, HttpError};

fn name_of(config: &Config, agent: &str) -> String {
    config.agent(Some(agent)).map(|a| crate::agent_files::shown(a).to_string()).unwrap_or_else(|| agent.to_string())
}

/// Every accord of this place's agents, by agent (the « Toujours » given before 1.2).
pub fn listing(config: &Config) -> Value {
    let mut items = Vec::new();
    let level = crate::approval_level::view(config);
    for agent in config.agents.keys() {
        let shown = name_of(config, agent);
        for given in level["always"].get(agent).and_then(Value::as_array).into_iter().flatten() {
            items.push(json!({"kind": "always", "agent": agent, "agent_name": shown, "key": given["kind"],
                              "label": given["label"], "at": given["at"]}));
        }
    }
    json!({"items": items})
}

async fn get_listing(State(state): State<AppState>) -> ApiResult<Response> {
    let config = state.config();
    let out = tokio::task::spawn_blocking(move || listing(&config)).await.map_err(anyhow::Error::from)?;
    Ok(web::ok(out))
}

/// One accord taken back: the « Toujours » gone (asked each time again, or as the person's level says).
async fn remove(
    State(state): State<AppState>,
    UrlPath((kind, agent, id)): UrlPath<(String, String, String)>,
) -> ApiResult<Response> {
    let config = state.config();
    let Some(agent) = config.agent(Some(&agent)).map(|a| a.name.clone()) else {
        return Err(HttpError::not_found());
    };
    let done = match kind.as_str() {
        "always" => {
            let gone = crate::approval_level::revoke_always(&config, &agent, &id);
            if gone {
                crate::approval_level::granted_now(&config, &agent).await;
            }
            gone
        }
        _ => return Err(HttpError::new(400, "kind: always")),
    };
    if !done {
        return Err(HttpError::not_found());
    }
    tracing::info!(agent = %agent, kind = %kind, "an accord taken back");
    Ok(web::ok(listing(&config)))
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    Router::new().route("/accords", get(get_listing)).route("/accords/{kind}/{agent}/{id}", delete(remove))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentConfig;

    /// 1.2: the « Toujours » of before, in one list, each removable (no site since 09/12); since the one rule (10/12)
    /// only those that still change something (a calendar's), not one for what goes through anyway.
    #[test]
    fn one_list_of_what_was_allowed_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config
            .agents
            .insert("vie".into(), AgentConfig { name: "vie".into(), display_name: "Vie".into(), ..Default::default() });
        crate::approval_level::grant_always(&config, "vie", "mail_move").unwrap();
        crate::approval_level::grant_always(&config, "vie", "calendar_write").unwrap();
        let items = listing(&config)["items"].as_array().unwrap().clone();
        let kinds: Vec<(&str, &str)> = items
            .iter()
            .map(|i| (i["kind"].as_str().unwrap(), i["host"].as_str().or(i["key"].as_str()).unwrap()))
            .collect();
        assert_eq!(kinds, [("always", "calendar_write")], "mail_move goes through anyway: not listed");
        assert!(items.iter().all(|i| i["agent_name"] == "Vie" && !i["label"].as_str().unwrap().is_empty()));
        assert!(crate::approval_level::revoke_always(&config, "vie", "calendar_write"));
        assert!(listing(&config)["items"].as_array().unwrap().is_empty());
    }
}
