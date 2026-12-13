use super::*;
use crate::{connections, drives, drives_write::TOOL, store::Store};
use rusqlite::TransactionBehavior;
use tempfile::TempDir;

const COMMAND: &str = "drive_write onedrive:folder private-file abc";
const SESSION: &str = "session-a";
const HASH: &str = "synthetic-fingerprint";

struct Fixture {
    _home: TempDir,
    config: Config,
    scope: Scope,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("synthetic-owner");
        config.outbox.db_path = home.path().join("bridge.db").to_string_lossy().into_owned();
        config.hermes.home = home.path().join("profiles").to_string_lossy().into_owned();
        config.hermes.rust_agent = true;
        std::fs::create_dir_all(&config.hermes.home).unwrap();
        std::fs::write(home.path().join("profiles/config.yaml"), "model:\n  provider: ollama\n  default: qwen3:32b\n")
            .unwrap();
        config.drives.enabled = Some(true);
        let agent = AgentConfig { name: "vie".into(), ..Default::default() };
        config.agents.insert(agent.name.clone(), agent.clone());
        let mut links = connections::Stored::default();
        links.drives.insert(
            "onedrive".into(),
            drives::Link {
                account: Some("synthetic".into()),
                state: "connected".into(),
                connected_at: 1.,
                folders: vec![drives::Folder {
                    id: "folder".into(),
                    agents: vec!["vie".into()],
                    writers: vec!["vie".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        connections::store_of(&config).write(&links).unwrap();
        let db = Connection::open(&config.outbox.db_path).unwrap();
        db.execute_batch(include_str!("../threads/lab.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO lab_migration VALUES(1,'active',0,0);
            CREATE TABLE lab_agent_clock(agent TEXT PRIMARY KEY, tick INTEGER NOT NULL)",
        )
        .unwrap();
        Self { _home: home, config, scope: Scope { agent, generation: 0 } }
    }

    fn db(&self) -> Connection {
        Connection::open(&self.config.outbox.db_path).unwrap()
    }

    // Reopen for every transaction, including each retry.
    fn tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    fn card(&self, nonce: &str, native: bool) -> String {
        let a = Action {
            held: Held {
                id: nonce.into(),
                agent: "vie".into(),
                run: "run_original".into(),
                session: Some(SESSION.into()),
                command: COMMAND.into(),
                kind: "drive_write".into(),
                summary: "synthetic-private".into(),
                at: 1.,
                until: 4_102_444_800.,
                ..Default::default()
            },
            tool: native.then(|| TOOL.to_owned()),
            origin_generation: 3,
            hash: HASH.into(),
            outside: true,
            rights: rights(&self.config, &self.scope.agent, TOOL, COMMAND).unwrap(),
        };
        self.tx(|tx| insert(tx, &self.config, 0, a, 1.)).unwrap().id
    }

    fn answer(&self, id: &str, yes: bool) -> Result<bool> {
        self.tx(|tx| decide(tx, &self.scope, &self.config, id, yes, 2.))
    }

    fn bind(&self, id: &str) -> Result<Action> {
        self.tx(|tx| bind(tx, &self.scope, &self.config, id, SESSION, 3.))
    }

    fn take(&self, run: &str) -> Result<Ticket> {
        self.tx(|tx| consume(tx, &self.scope, &self.config, attempt(run), 4.))
    }
}

fn attempt(run: &str) -> Attempt<'_> {
    Attempt { run, session: SESSION, generation: 1, tool: TOOL, hash: HASH }
}

#[tokio::test]
async fn two_connections_race_once_and_deny() {
    let f = Fixture::new();
    let id = f.card("a", true);
    let device = |allow| {
        let store = Store::open(&f.config.outbox.db_path).unwrap();
        let (config, scope, id) = (f.config.clone(), f.scope.clone(), id.clone());
        async move { store.lab_transaction(move |tx| decide(tx, &scope, &config, &id, allow, 2.)).await }
    };
    let (a, b) = tokio::join!(device(true), device(false));
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(f.bind(&id).is_ok(), a.is_ok());
    assert!(f.answer(&id, true).is_err());
    assert!(f.answer(&id, false).is_err());
    let run = format!("{RUN}{id}");
    assert_eq!(f.take(&run).is_ok(), a.is_ok());
    assert!(f.take(&run).is_err());
}

#[test]
fn crash_boundaries_never_reissue_an_effect() {
    let f = Fixture::new();
    let mut effects = Vec::new();
    for nonce in ["confirmed", "unknown", "before-effect"] {
        let id = f.card(nonce, true);
        assert!(f.answer(&id, true).unwrap());
        assert!(f.answer(&id, true).is_err());
        assert!(f.bind(&id).unwrap().outside);
        assert!(f.bind(&id).is_err());
        let run = format!("{RUN}{id}");
        let ticket = f.take(&run).unwrap();
        if nonce != "before-effect" {
            effects.push(nonce);
        }
        let proof = mac(&f.config, json!([id, "fake receipt"]));
        if nonce == "confirmed" {
            f.tx(|tx| confirm(tx, "vie", &ticket, &proof)).unwrap();
            assert!(f.tx(|tx| confirm(tx, "vie", &ticket, &proof)).is_err());
        }
        assert!(f.take(&run).is_err());
        assert!(f.bind(&id).is_err());
        assert!(f.answer(&id, true).is_err());
        let (snapshot, receipt): (Option<String>, Option<String>) = f
            .db()
            .query_row(
                "SELECT snapshot,receipt_hash FROM lab_held_cards WHERE id=? AND consumed IS NOT NULL",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(snapshot, None);
        assert_eq!(receipt, (nonce == "confirmed").then_some(proof));
    }
    assert_eq!(effects, ["confirmed", "unknown"]);
    let denied = f.card("denied", true);
    assert!(!f.answer(&denied, false).unwrap());
    assert!(f.bind(&denied).is_err());
    let preview = f.card("preview", false);
    assert!(!f.answer(&preview, true).unwrap());
    assert!(f.bind(&preview).is_err());
    assert!(!super::super::path(&f.config).exists());
}

#[test]
fn no_transfer_between_accounts_cards_arguments_or_generations() {
    let f = Fixture::new();
    let id = f.card("a", true);
    let other = f.card("b", true);
    let mut wrong = f.config.clone();
    wrong.bridge_key = "other-account".into();
    assert!(f.tx(|tx| decide(tx, &f.scope, &wrong, &id, true, 2.)).is_err());
    wrong = f.config.clone();
    wrong.agents.clear();
    assert!(f.tx(|tx| decide(tx, &f.scope, &wrong, &id, true, 2.)).is_err());
    let mut wrong_agent = f.scope.clone();
    wrong_agent.agent.name = "coach".into();
    assert!(f.tx(|tx| decide(tx, &wrong_agent, &f.config, &id, true, 2.)).is_err());
    assert!(f.tx(|tx| decide(tx, &f.scope, &f.config, &id, true, 4_102_444_800.)).is_err());
    f.answer(&id, true).unwrap();
    assert!(f.tx(|tx| bind(tx, &f.scope, &f.config, &id, "other", 3.)).is_err());
    f.bind(&id).unwrap();
    let run = format!("{RUN}{id}");
    assert!(f.take(&format!("{RUN}{other}")).is_err());
    for invalid in [
        attempt("other"),
        Attempt { hash: "changed", ..attempt(&run) },
        Attempt { session: "other", ..attempt(&run) },
        Attempt { generation: 2, ..attempt(&run) },
        Attempt { tool: "other", ..attempt(&run) },
    ] {
        assert!(f.tx(|tx| consume(tx, &f.scope, &f.config, invalid, 4.)).is_err());
    }
    assert!(f.tx(|tx| consume(tx, &f.scope, &f.config, attempt(&run), 2. + GRANT_SECONDS)).is_err());
    f.db().execute("UPDATE lab_migration SET phase='checking'", []).unwrap();
    assert!(f.take(&run).is_err());
    assert!(f.answer(&other, true).is_err());
    f.db().execute("UPDATE lab_migration SET phase='active',generation=1", []).unwrap();
    assert!(f.take(&run).is_err());
    assert!(f.answer(&other, true).is_err());
    let moved = Scope { generation: 1, ..f.scope.clone() };
    assert!(f.tx(|tx| consume(tx, &moved, &f.config, attempt(&run), 4.)).is_err());
}

#[test]
fn rollback_revocation_and_tampering_fail_closed() {
    let f = Fixture::new();
    let id = f.card("a", true);
    let other = f.card("b", true);
    f.db()
        .execute("UPDATE lab_held_cards SET snapshot=replace(snapshot,'private-file','other') WHERE id=?", [&other])
        .unwrap();
    assert!(f.answer(&other, true).is_err());
    f.answer(&id, true).unwrap();
    f.bind(&id).unwrap();
    let run = format!("{RUN}{id}");
    f.db().execute_batch("CREATE TRIGGER broken BEFORE UPDATE OF tick ON lab_agent_clock BEGIN SELECT RAISE(ABORT,'disk error'); END;").unwrap();
    assert!(f.take(&run).is_err());
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM lab_held_cards WHERE consumed IS NOT NULL", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    f.db().execute_batch("DROP TRIGGER broken").unwrap();
    let store = connections::store_of(&f.config);
    let mut links = store.read().unwrap();
    links.drives.get_mut("onedrive").unwrap().folders[0].writers.clear();
    store.write(&links).unwrap();
    assert!(f.take(&run).is_err());
}

#[test]
fn preview_or_session_metadata_is_not_a_native_call() {
    let config = Config::with_key("synthetic");
    let shown = Dict::new();
    let hash = || fingerprint(&config, "vie", SESSION, TOOL, &shown);
    assert!(hash().is_err());
    let key = |args| CALL.sync_scope(Call::new("vie", SESSION, "bipagents", TOOL, &args), hash).unwrap();
    let first = key(json!({"first":"same preview","last":1}));
    assert_eq!(first, key(json!({"last":1,"first":"same preview"})));
    assert_ne!(first, key(json!({"first":"same preview","last":2})));
    assert!(CALL.sync_scope(Call::new("vie", "another", "bipagents", TOOL, &json!({})), hash).is_err());
}

// Run once with each flag setting in separate test processes. No background
// workers, HTTP server, model, credentials, device registration or provider.
#[tokio::test]
async fn approve_route_and_legacy_book_are_mutually_exclusive() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let f = Fixture::new();
    let first = f.card("first", true);
    let second = f.card("second", true);
    let legacy = super::super::path(&f.config);
    let book = json!({"held":[],"grants":[{"agent":"vie","command":"old","card":"old",
        "args_sha":"old","until":4102444800.0}]})
    .to_string();
    std::fs::write(&legacy, &book).unwrap();
    let old = super::super::take_grant(&f.config, "vie", "old", "old");
    let pending = || super::super::pending_items(&f.config, Some("vie"));
    if !lab::enabled() {
        assert!(old.is_some() && pending().is_empty());
        return;
    }
    assert!(old.is_none());
    assert_eq!(crate::card_place::fold(&f.config, pending()).len(), 2);
    let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&f.config, &f.scope.agent);
    crate::agent_runtime::state_db::StateDb::open(&root).unwrap();
    let state = AppState(std::sync::Arc::new(crate::app::Services::new(f.config.clone()).unwrap()));
    let router = crate::app::build_router().with_state(state.clone());
    let card = format!("{}{first}", super::super::RUN_PREFIX);
    assert!(!crate::app::answer_bridge_card(&state, &f.scope.agent, &card, "once").await);
    let device = |id: &str, choice: &str| {
        let request = Request::post("/approve")
            .header("content-type", "application/json")
            .body(Body::from(json!({"agent":"vie","run_id":card,"request_id":id,"choice":choice}).to_string()))
            .unwrap();
        router.clone().oneshot(request)
    };
    assert_eq!(device(&second, "once").await.unwrap().status(), 409);
    assert_eq!(device(&first, "send").await.unwrap().status(), 422);
    f.db().execute("UPDATE lab_migration SET phase='checking'", []).unwrap();
    assert_eq!(device(&first, "once").await.unwrap().status(), 423);
    f.db().execute("UPDATE lab_migration SET phase='active'", []).unwrap();
    let (a, b) = tokio::join!(device(&first, "always"), device(&first, "deny"));
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 409]);
    let remaining = pending();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["request_id"], second);
    assert_eq!(std::fs::read_to_string(legacy).unwrap(), book);
}

#[test]
fn relative_cannot_decide_and_parallel_consumers_get_one_ticket() {
    let f = Fixture::new();
    let id = f.card("a", true);
    let path = crate::agent_shares::owner_path(&f.config);
    crate::agent_shares::update(&path, |data| {
        data.insert("conversations".into(), json!({"relative":{"run":{"id":"run_original"}}}));
    })
    .unwrap();
    assert!(f.answer(&id, true).is_err());
    crate::agent_shares::update(&path, |data| {
        data.remove("conversations");
    })
    .unwrap();
    f.answer(&id, true).unwrap();
    f.bind(&id).unwrap();
    let run = format!("{RUN}{id}");
    let barrier = std::sync::Barrier::new(2);
    let compete = || {
        barrier.wait();
        f.take(&run).is_ok()
    };
    std::thread::scope(|s| {
        let a = s.spawn(compete);
        let b = s.spawn(compete);
        assert_ne!(a.join().unwrap(), b.join().unwrap());
    });
}

#[test]
fn changing_scope_cannot_transfer_or_reopen_either_decision() {
    use crate::held_approvals as cards;
    let f = Fixture::new();
    let pending = f.card("pending", true);
    let consumed = f.card("consumed", true);
    let run = format!("{RUN}{consumed}");
    f.answer(&consumed, true).unwrap();
    f.bind(&consumed).unwrap();
    f.take(&run).unwrap();
    let family = f._home.path().join("family-agent.json");
    std::fs::write(&family, r#"{"agent":"vie"}"#).unwrap();
    let ask = json!({"command": COMMAND}).as_object().unwrap().clone();
    let (book, _) = cards::hold(&f.config, "vie", "run_source", Some(SESSION), &ask, None, py::time_time() + 3600.);
    assert!(!book.id.is_empty());
    assert_eq!(cards::pending_items(&f.config, None).len(), 1);
    assert!(cards::get(&f.config, &pending).is_none());
    assert!(cards::answer(&f.config, "vie", &pending, true).is_none());
    assert!(f.answer(&pending, true).is_err());
    cards::answer(&f.config, "vie", &book.id, true).unwrap();
    let bytes = std::fs::read(cards::path(&f.config)).unwrap();
    std::fs::remove_file(family).unwrap();
    if lab::enabled() {
        assert_eq!(cards::pending_items(&f.config, None)[0]["request_id"], pending);
        f.db().execute_batch("CREATE TRIGGER broken BEFORE UPDATE OF choice ON lab_held_cards BEGIN SELECT RAISE(ABORT,'disk error'); END;").unwrap();
        assert!(f.answer(&pending, true).is_err());
        assert!(cards::hold(&f.config, "vie", "run_source", Some(SESSION), &ask, None, py::time_time() + 3600.)
            .0
            .id
            .is_empty());
        f.db().execute_batch("DROP TRIGGER broken").unwrap();
    }
    assert!(cards::get(&f.config, &book.id).is_none());
    assert!(cards::take_grant(&f.config, "vie", COMMAND, &book.args_sha).is_none());
    assert_eq!(std::fs::read(cards::path(&f.config)).unwrap(), bytes);
    assert!(cards::get(&f.config, &consumed).is_none());
    assert!(f.take(&run).is_err());
    assert!(f.answer(&consumed, true).is_err());
    assert!(f.bind(&consumed).is_err());
}
