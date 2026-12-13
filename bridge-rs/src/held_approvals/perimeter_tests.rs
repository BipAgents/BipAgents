//! Run each flag in its own process. Axum in memory, no workers, model or provider.
use super::*;
use axum::{body::Body, http::Request};
use rusqlite::Connection;
use std::{fs, sync::Arc};
use tower::ServiceExt;

struct Fixture {
    home: tempfile::TempDir,
    config: Config,
    agent: AgentConfig,
}

impl Fixture {
    fn new(native: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("owner");
        config.outbox.db_path = home.path().join("bridge.db").to_string_lossy().into_owned();
        config.hermes.home = home.path().join("profiles").to_string_lossy().into_owned();
        config.hermes.rust_agent = native;
        let agent = AgentConfig { name: "vie".into(), ..Default::default() };
        for name in ["vie", "other"] {
            config.agents.insert(name.into(), AgentConfig { name: name.into(), ..Default::default() });
        }
        crate::store::Store::open(&config.outbox.db_path).unwrap();
        Self { home, config, agent }
    }

    fn state(&self) -> AppState {
        AppState(Arc::new(crate::app::Services::new(self.config.clone()).unwrap()))
    }

    fn write(&self, file: &str, data: Value) {
        fs::write(self.home.path().join(file), data.to_string()).unwrap();
    }

    fn family(&self) {
        self.write("family-agent.json", json!({"agent":"vie"}));
    }

    fn hold(&self) -> Held {
        hold(&self.config, "vie", "run_source", Some("s"), &ask(), None, py::time_time() + 3600.).0
    }

    fn phase(&self, phase: &str, generation: i64) {
        Connection::open(&self.config.outbox.db_path)
            .unwrap()
            .execute("UPDATE lab_migration SET phase=?1,generation=?2", rusqlite::params![phase, generation])
            .unwrap();
    }
}

fn ask() -> Dict {
    json!({"command":"calendar_delete event","bip_summary":"event","bip_kind":"calendar_delete"})
        .as_object()
        .unwrap()
        .clone()
}

async fn issue(state: &AppState, agent: &AgentConfig, run: &str) -> Option<Held> {
    defer(
        state,
        agent,
        run,
        Some("s".into()),
        ask(),
        None,
        py::time_time() + 3600.,
        Some("calendar_delete"),
        origin(&state.config(), agent),
    )
    .await
    .map(|p| p.0)
}

async fn post(state: &AppState, agent: &str, id: &str, choice: &str) -> u16 {
    let request = Request::post("/approve")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"agent":agent,"run_id":format!("{RUN_PREFIX}{id}"),
           "request_id":id,"choice":choice})
            .to_string(),
        ))
        .unwrap();
    crate::app::build_router().with_state(state.clone()).oneshot(request).await.unwrap().status().as_u16()
}

async fn visible(state: &AppState, id: &str) -> bool {
    let get = Request::get("/approvals?agent=vie").body(Body::empty()).unwrap();
    let response = crate::app::build_router().with_state(state.clone()).oneshot(get).await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let data: Value = serde_json::from_slice(&bytes).unwrap();
    data["items"].as_array().unwrap().iter().any(|item| item["request_id"] == id && item["session_id"] == "s")
}

fn take(c: &Config, h: &Held) -> bool {
    take_grant(c, &h.agent, &h.command, &h.args_sha).is_some()
}

#[tokio::test]
async fn hermes_family_and_shared_http_reopen_and_consume_once() {
    for mode in ["hermes", "family", "shared"] {
        let f = Fixture::new(mode != "hermes");
        if mode == "family" {
            f.family();
        } else if mode == "shared" {
            f.write("households.json", json!({"households":{"link":{"name":"A"}}}));
            f.write("agent-shares.json", json!({"shared":{"vie":["link"]}}));
        }
        let state = f.state();
        assert_eq!(state.hermes.is_rust_agent(&f.agent), mode != "hermes");
        let h = issue(&state, &f.agent, "run_source").await.unwrap();
        assert_eq!(f.hold().id, h.id);
        let run = format!("{RUN_PREFIX}{}", h.id);
        // Keep answered_via local, even for an external Hermes configuration.
        f.write(
            "card-places.json",
            json!({(run):{"agent":"vie","session":"s","report":"s","run":"run_source","at":py::time_time()}}),
        );
        drop(state);
        let reopened = f.state();
        assert_eq!(pending_items(&reopened.config(), None).len(), 1);
        assert!(visible(&reopened, &h.id).await);
        assert_ne!(post(&reopened, "other", &h.id, "once").await, 200);
        if lab::enabled() {
            for phase in ["checking", "maintenance"] {
                f.phase(phase, 0);
                assert_eq!(post(&reopened, "vie", &h.id, "once").await, 423);
                assert!(issue(&reopened, &f.agent, "run_again").await.is_none());
            }
            f.phase("active", 0);
        }
        let (a, b) = tokio::join!(post(&reopened, "vie", &h.id, "once"), post(&reopened, "vie", &h.id, "once"));
        let mut codes = [a, b];
        codes.sort();
        assert_eq!(codes, [200, 404]);
        assert!(!visible(&reopened, &h.id).await);
        drop(reopened);
        let state = f.state();
        assert!(book_resume(&state.config(), "vie", &h.id, true));
        if lab::enabled() {
            f.phase("maintenance", 0);
            assert!(!take(&state.config(), &h));
            f.phase("active", 0);
        }
        let card = crate::person_ok::Card {
            kind: "calendar_delete",
            tool: "calendar_delete",
            command: h.command.clone(),
            summary: h.summary.clone(),
            detail: String::new(),
        };
        let answer =
            tokio::time::timeout(std::time::Duration::from_secs(3), crate::person_ok::ask(&state, &f.agent, card))
                .await
                .unwrap();
        assert_eq!(answer, crate::person_ok::Answer::Once);
        drop(state);
        let state = f.state();
        assert!(!take(&state.config(), &h) && !book_resume(&state.config(), "vie", &h.id, true));
        assert_ne!(post(&state, "vie", &h.id, "once").await, 200);
        let refused = issue(&state, &f.agent, "run_refused").await.unwrap();
        assert_ne!(refused.id, h.id);
        let run = format!("{RUN_PREFIX}{}", refused.id);
        f.write(
            "card-places.json",
            json!({(run):{"agent":"vie","session":"s","report":"s","run":"run_refused","at":py::time_time()}}),
        );
        assert_eq!(post(&state, "vie", &refused.id, "deny").await, 200);
        assert_ne!(post(&state, "vie", &refused.id, "once").await, 200);
        assert!(book_resume(&f.config, "vie", &refused.id, false));
        assert!(!book_resume(&f.config, "vie", &refused.id, true));
        assert!(!take(&f.config, &refused));
    }
}

#[tokio::test]
async fn missing_proof_or_wrong_owner_never_selects_the_book() {
    let f = Fixture::new(true);
    let state = f.state();
    let mut stale = f.agent.clone();
    stale.hermes_key = "another".into();
    assert!(issue(&state, &stale, "run_source").await.is_none());
    assert!(issue(&state, &f.agent, "run_held13_h13_dead").await.is_none());
    if lab::enabled() {
        assert!(f.hold().id.is_empty());
        assert!(issue(&state, &f.agent, "run_not_live").await.is_none());
        let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&f.config, &f.agent);
        crate::agent_runtime::state_db::StateDb::open(&root).unwrap();
        assert!(issue(&state, &f.agent, "run_not_live").await.is_none());
        assert!(!path(&f.config).exists());
    }
    let queued = origin(&state.config(), &f.agent);
    f.family();
    assert!(defer(
        &state,
        &f.agent,
        "run_source",
        Some("s".into()),
        ask(),
        None,
        py::time_time() + 3600.,
        None,
        queued
    )
    .await
    .is_none());
    f.write("agent-shares.json", json!({"conversations":{"x":{"agent":"vie","run":{"id":"run_source"}}}}));
    assert!(issue(&state, &f.agent, "run_source").await.is_none());
    assert!(f.hold().id.is_empty());
    fs::write(f.home.path().join("agent-shares.json"), "{").unwrap();
    assert!(issue(&state, &f.agent, "run_source").await.is_none());
    assert!(!path(&f.config).exists());
}

#[test]
fn book_is_bound_to_account_and_route_even_if_the_file_survives() {
    let f = Fixture::new(true);
    f.family();
    let h = f.hold();
    assert!(!h.id.is_empty());
    let mut changed = f.config.clone();
    changed.bridge_key = "different owner".into();
    assert!(get(&changed, &h.id).is_none());
    assert!(answer(&changed, "vie", &h.id, true).is_none());
    fs::remove_file(f.home.path().join("family-agent.json")).unwrap();
    assert!(answer(&f.config, "vie", &h.id, true).is_none());
    assert!(pending_items(&f.config, None).is_empty());
    f.family();
    assert!(answer(&f.config, "vie", &h.id, true).is_some());
    assert!(!take(&changed, &h));
    changed = f.config.clone();
    changed.agents.clear();
    assert!(!take(&changed, &h));
    fs::remove_file(f.home.path().join("family-agent.json")).unwrap();
    assert!(!take(&f.config, &h));
    f.family();
    if lab::enabled() {
        f.phase("active", 1);
        assert!(!take(&f.config, &h));
        f.phase("active", 0);
    }
    let compete = || take(&f.config, &h);
    std::thread::scope(|s| {
        let left = s.spawn(compete);
        let right = s.spawn(compete);
        assert_ne!(left.join().unwrap(), right.join().unwrap());
    });
    assert!(!take(&f.config, &h));
}

#[test]
fn historical_pending_and_grant_require_matching_records_and_successful_storage() {
    let f = Fixture::new(false);
    let h = presentation("vie", "run_source", None, &ask(), None, py::time_time() + 3600., py::time_time());
    let file = path(&f.config);
    f.write(FILE, json!({"held":[h]}));
    assert_eq!(pending_items(&f.config, None).len(), 1);
    let temp = file.with_extension("tmp");
    fs::create_dir(&temp).unwrap();
    assert!(answer(&f.config, "vie", &h.id, true).is_none());
    assert!(!take(&f.config, &h));
    fs::remove_dir(&temp).unwrap();
    answer(&f.config, "vie", &h.id, true).unwrap();
    let saved = fs::read(&file).unwrap();
    let mut wrong = f.config.clone();
    wrong.bridge_key = "new owner".into();
    assert!(!take(&wrong, &h));
    fs::create_dir(&temp).unwrap();
    assert!(!take(&f.config, &h));
    assert_eq!(fs::read(&file).unwrap(), saved);
    fs::remove_dir(&temp).unwrap();
    let mut corrupt: Value = serde_json::from_slice(&saved).unwrap();
    corrupt["held"][0]["answered"][0] = json!("deny");
    f.write(FILE, corrupt);
    assert!(!take(&f.config, &h));
    fs::write(&file, &saved).unwrap();
    assert!(take(&f.config, &h));
    assert!(!take(&f.config, &h));
    // A real old grant has no authentication tag. It must still be backed
    // by the matching answered card in this account's private directory.
    let mut old: Value = serde_json::from_slice(&saved).unwrap();
    old["grants"][0].as_object_mut().unwrap().remove("proof");
    old["held"][0]["id"] = json!("1234abcdef56");
    old["grants"][0]["card"] = json!("1234abcdef56");
    f.write(FILE, old);
    assert!(take(&f.config, &h));
    assert!(!take(&f.config, &h));
    let mut collision: Value = serde_json::from_slice(&saved).unwrap();
    collision["held"][0]["id"] = json!("h13_fake");
    collision["grants"][0]["card"] = json!("h13_fake");
    f.write(FILE, collision);
    assert!(!take(&f.config, &h) && get(&f.config, "h13_fake").is_none());
    fs::write(&file, "{").unwrap();
    assert!(f.hold().id.is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
}
