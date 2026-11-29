//! What the person allowed for good, in ONE list (1.2, Alex 29/11, inventaire question 3: « Toujours autorisé », « Sites
//! autorisés » and « Sites refusés » were three screens, and on a place of the offer a site allowed could not be taken
//! back). Readable and removable from the apps, the offer's places included:
//!
//! - `site`: a site an agent may send data to (sandbox_sites.rs: « Autoriser » on a card, or added before), by agent;
//! - `refused`: a site refused for good (« Refuser toujours »), by agent;
//! - `always`: a « Toujours » given before 1.2 (approval_level.rs). « Toujours autoriser » is no longer offered on the
//!   cards (nor Hermes' « Oui, pour cette conversation »): those already given are kept (Alex 29/11) and listed here.
//!
//! The routes (bridge key; `id`: the host, or the « Toujours »'s key):
//!
//!     GET    /v1/accords                        {items: [{kind, agent, agent_name, host?, key?, label, at}]}
//!     DELETE /v1/accords/{kind}/{agent}/{id}    the same listing; 404 when there is no such accord
//!
//! A site's « Autoriser » card stays (sending to a new site is asked each time it is new); the per-agent routes of the
//! sites stay for the agent's « Avancé » (for who hosts) and older tools.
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

/// Every accord of this place's agents, by agent then kind (sites, refused sites, « Toujours »).
pub fn listing(config: &Config) -> Value {
    let mut items = Vec::new();
    let sites = crate::sandbox_sites::load(config);
    let level = crate::approval_level::view(config);
    for agent in config.agents.keys() {
        let shown = name_of(config, agent);
        if let Some(entry) = sites.agents.get(agent) {
            for site in &entry.sites {
                items.push(json!({"kind": "site", "agent": agent, "agent_name": shown, "host": site.host,
                                  "label": site.host, "at": site.at, "by": site.by}));
            }
            for (host, at) in &entry.refused_always {
                let at = chrono::DateTime::<chrono::Utc>::from_timestamp(*at as i64, 0)
                    .map(|d| d.format("%Y-%m-%dT%H:%M:%S+00:00").to_string())
                    .unwrap_or_default();
                items.push(json!({"kind": "refused", "agent": agent, "agent_name": shown, "host": host,
                                  "label": host, "at": at}));
            }
        }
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

/// One accord taken back: the site no longer allowed (asked again on a card), the refusal undone (asked again), the
/// « Toujours » gone (asked each time again, or as the person's level says).
async fn remove(State(state): State<AppState>, UrlPath((kind, agent, id)): UrlPath<(String, String, String)>) -> ApiResult<Response> {
    let config = state.config();
    let Some(agent) = config.agent(Some(&agent)).map(|a| a.name.clone()) else {
        return Err(HttpError::not_found());
    };
    let done = match kind.as_str() {
        "site" => crate::sandbox_sites::remove(&config, &agent, &id).map_err(anyhow::Error::from)?,
        "refused" => crate::sandbox_sites::unrefuse(&config, &agent, &id).map_err(anyhow::Error::from)?,
        "always" => {
            let gone = crate::approval_level::revoke_always(&config, &agent, &id);
            if gone {
                crate::approval_level::granted_now(&config, &agent).await;
            }
            gone
        }
        _ => return Err(HttpError::new(400, "kind: site, refused or always")),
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

    /// 1.2: the sites allowed and refused for good and the « Toujours » of before, in one list, each removable.
    #[test]
    fn one_list_of_what_was_allowed_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert("vie".into(), AgentConfig { name: "vie".into(), display_name: "Vie".into(), ..Default::default() });
        crate::sandbox_sites::add(&config, "vie", "api.meteo.fr", "request").unwrap();
        crate::sandbox_sites::change(&config, |s| {
            s.agents.entry("vie".into()).or_default().refused_always.insert("pub.example".into(), 1.0);
        })
        .unwrap();
        crate::approval_level::grant_always(&config, "vie", "mail_move").unwrap();
        let items = listing(&config)["items"].as_array().unwrap().clone();
        let kinds: Vec<(&str, &str)> = items
            .iter()
            .map(|i| (i["kind"].as_str().unwrap(), i["host"].as_str().or(i["key"].as_str()).unwrap()))
            .collect();
        assert_eq!(kinds, [("site", "api.meteo.fr"), ("refused", "pub.example"), ("always", "mail_move")]);
        assert!(items.iter().all(|i| i["agent_name"] == "Vie" && !i["label"].as_str().unwrap().is_empty()));
        assert!(crate::sandbox_sites::remove(&config, "vie", "api.meteo.fr").unwrap());
        assert!(crate::approval_level::revoke_always(&config, "vie", "mail_move"));
        let left = listing(&config)["items"].as_array().unwrap().len();
        assert_eq!(left, 1);
    }
}
