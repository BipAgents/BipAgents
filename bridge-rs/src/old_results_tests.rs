use super::*;
use crate::threads::source::Source;
use serde_json::json;
use std::path::PathBuf;

const DAY: f64 = 86_400.0;
const NOW: f64 = 1_800_000_000.0;

/// What Hermes 0.23.6 does on its own stores when a content changes (persistence/sqlite/_schema_ddl.py): the word index
/// follows, and the row and its copies lose their place.
const HERMES: &str = "
CREATE INDEX idx_messages_display_identity ON messages(session_id, display_identity, display_order)
  WHERE display_identity IS NOT NULL AND (active = 1 OR compacted = 1);
CREATE TRIGGER messages_fts_update AFTER UPDATE OF content, tool_name, tool_calls, role ON messages BEGIN
  INSERT INTO messages_fts(messages_fts, rowid, content, tool_name, tool_calls) VALUES('delete', old.id,
    CASE WHEN old.role='tool' THEN substr(COALESCE(old.content,''),1,8192) ELSE old.content END, old.tool_name, old.tool_calls);
  INSERT INTO messages_fts(rowid, content, tool_name, tool_calls) VALUES(new.id,
    CASE WHEN new.role='tool' THEN substr(COALESCE(new.content,''),1,8192) ELSE new.content END, new.tool_name, new.tool_calls);
END;
CREATE TRIGGER messages_display_identity_update AFTER UPDATE OF role, content, timestamp, tool_call_id, tool_calls, tool_name,
  display_kind ON messages WHEN new.content IS NOT old.content BEGIN
  UPDATE messages SET display_identity=NULL, display_order=NULL WHERE id=new.id
    OR (session_id=old.session_id AND display_identity=old.display_identity AND (active=1 OR compacted=1));
END;";

struct Store {
    _home: tempfile::TempDir,
    path: PathBuf,
    db: StateDb,
    /// Fills it, without waiting for the disk.
    fill: Connection,
}

fn store(hermes: bool) -> Store {
    let home = tempfile::tempdir().unwrap();
    let db = StateDb::open(home.path()).unwrap();
    db.write(|c| {
        c.execute("INSERT INTO sessions(id, source, started_at) VALUES('s', 'api_server', 1)", [])?;
        if hermes { c.execute_batch(HERMES) } else { Ok(()) }
    })
    .unwrap();
    let path = home.path().join("state.db");
    let fill = Connection::open(&path).unwrap();
    fill.pragma_update(None, "synchronous", "OFF").unwrap();
    Store { path, _home: home, db, fill }
}

impl Store {
    /// A row `age` days old, at a place that is not its number.
    fn row(&self, age: f64, role: &str, content: Option<&str>, call: Option<(&str, &str, &str)>, answers: Option<(&str, &str)>) -> i64 {
        let calls = call.map(|(id, name, args)| json!([{"id": id, "type": "function", "function": {"name": name, "arguments": args}}]).to_string());
        let next = self.fill.last_insert_rowid() + 1;
        self.fill
            .prepare_cached(
                "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, timestamp, active, compacted, display_order, display_identity, message_uid)
                 VALUES('s', ?1, ?2, ?3, ?4, ?5, ?6, 1, 0, ?7, randomblob(8), ?8)",
            )
            .unwrap()
            .insert(params![role, content, calls, answers.map(|a| a.0), answers.map(|a| a.1), NOW - age * DAY, 500 + 3 * next, format!("u{next}")])
            .unwrap()
    }

    /// A question, one call of `tool` and its answer, then a reply.
    fn turn(&self, age: f64, tool: &str, args: &str, result: &str) -> i64 {
        let id = format!("c{age}{tool}{}", result.len());
        self.row(age, "user", Some("Tu peux regarder ?"), None, None);
        self.row(age, "assistant", None, Some((&id, tool, args)), None);
        let row = self.row(age, "tool", Some(result), None, Some((&id, tool)));
        self.row(age, "assistant", Some("Voilà.\nMEDIA:/envoi/rapport.pdf"), None, None);
        row
    }

    fn content(&self, id: i64) -> String {
        self.db.write(|c| c.query_row("SELECT content FROM messages WHERE id = ?1", [id], |r| r.get(0))).unwrap()
    }

    fn erase(&self) -> Vec<Step> {
        let mut steps = Vec::new();
        loop {
            steps.push(self.db.write(|c| step(c, NOW - DAYS * DAY, NOW)).unwrap());
            if steps.last().unwrap().over {
                return steps;
            }
        }
    }

    async fn thread(&self) -> Vec<Value> {
        let rows = Source::Db(self.path.clone()).rows("s", true).await.unwrap();
        crate::threads::timeline::segment_items("bip", 0, "s", &rows, &Default::default(), &mut String::new())
            .iter()
            .map(|i| i.to_json("t", true))
            .collect()
    }
}

fn long(words: &str) -> String {
    format!("{words} ").repeat(400)
}

#[tokio::test]
async fn the_conversation_stays_as_it_was_but_for_the_detail_of_old_steps() {
    for hermes in [false, true] {
        let store = store(hermes);
        let mut gone = Vec::new();
        let mut kept = Vec::new();
        gone.push(store.turn(60.0, "web_extract", "{}", &long("quetsche")));
        gone.push(store.turn(59.0, "terminal", "{}", &format!("{{\"error\": \"{}\"}}", long("panne"))));
        gone.push(store.turn(58.0, "mcp__bipagents__mail_read", "{}", &format!("{{\"result\": \"Not {}\"}}", long("envoyé"))));
        let batch = |tool: &str| json!([{"name": tool, "is_error": false, "result": long("lot")}]).to_string();
        let asked = |tool: &str| json!({"calls": [{"name": tool, "arguments": {}}]}).to_string();
        gone.push(store.turn(57.0, "tool_call", &asked("web_search"), &batch("web_search")));
        kept.push(store.turn(56.0, "tool_call", &asked("memory"), &batch("memory")));
        kept.push(store.turn(56.0, "tool_call", "{}", &long("pas un lot")));
        let todos: Vec<Value> = (0..40).map(|n| json!({"id": n, "content": format!("étape {n}"), "status": "completed"})).collect();
        kept.push(store.turn(55.0, "todo_list", "{}", &json!({"todos": todos, "revision": 1}).to_string()));
        kept.push(store.turn(54.0, "browser_vault", "{\"action\":\"fill\"}", &long("coffre")));
        kept.push(store.turn(53.0, "clarify", "{}", &long("réponse de la personne")));
        kept.push(store.turn(52.0, "mcp__bipagents__create_podcast", "{}", &format!("MEDIA:/audio/un.m4a {}", long("podcast"))));
        kept.push(store.turn(51.0, "web_extract", "{}", "ok"));
        kept.push(store.turn(29.0, "web_extract", "{}", &long("récent")));

        let before = store.thread().await;
        let words: Vec<String> = kept.iter().map(|id| store.content(*id)).collect();
        store.erase();
        let after = store.thread().await;
        for id in &gone {
            assert!(is_gone(&store.content(*id)), "{}", store.content(*id));
        }
        assert_eq!(words, kept.iter().map(|id| store.content(*id)).collect::<Vec<_>>());

        assert_eq!(before.len(), after.len());
        let mut changed = 0;
        for (mut was, is) in before.into_iter().zip(after) {
            if is["tool"]["result"].is_null() && was["tool"]["result"].is_string() {
                changed += 1;
                was["tool"]["result"] = Value::Null;
            }
            assert_eq!(was, is, "hermes: {hermes}");
        }
        assert_eq!(changed, gone.len());
        // each call keeps its answer: the model's own context
        for m in store.db.load_active_messages("s").unwrap().iter().filter(|m| m.role == "tool") {
            assert!(!m.content.as_deref().unwrap_or("").is_empty() && m.tool_call_id.is_some());
        }
        // the word index follows, and is sound
        store
            .db
            .write(|c| {
                let found = |word: &str| c.query_row("SELECT count(*) FROM messages_fts WHERE messages_fts MATCH ?1", [word], |r| r.get::<_, i64>(0));
                assert_eq!((found("quetsche")?, found("erased")?), (0, 4));
                c.execute("INSERT INTO messages_fts(messages_fts) VALUES('integrity-check')", [])
            })
            .unwrap();
    }
}

/// A tool that acted (review 22/12): its answer said not to do it again, what stays never invites to.
#[test]
fn what_stays_never_asks_to_act_again() {
    for (tool, answer) in [
        ("mcp__bipagents_pay__pay_with_card", format!("{{\"result\": \"Not done: {}\"}}", crate::jobs::payment::REPEAT)),
        ("mcp__bipagents__start_task", "Started preparing the purchase. Say only that you are working on it, then stop. No approval has been \
             sent by this call. The app alone asks for payment. Do not start another purchase.".into()),
    ] {
        let left = erased(tool, &answer).unwrap();
        assert!(is_gone(left) && left.contains("already made: never redo") && !left.contains("again"), "{tool}: {left}");
    }
}

/// The hour's pass has the agents of its start: one deleted meanwhile (erase.rs) stays deleted.
#[test]
fn a_deleted_agents_folder_does_not_come_back() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("profiles").join("bip");
    let agent = AgentConfig { name: "bip".into(), ..AgentConfig::default() };
    let config = crate::config::parse_config(&json!({"bridge_key": "k".repeat(32), "data_dir": home.path().to_string_lossy()}), None).unwrap();
    assert!(one_step(&config, &agent, &dir).unwrap().over && store_of(&config, &agent, &dir).unwrap().is_none());
    assert!(!dir.exists());
}

#[test]
fn a_pass_goes_on_from_where_it_stopped() {
    let store = store(false);
    let old: Vec<i64> = (0..250).map(|n| store.turn(80.0 - n as f64 / 10.0, "web_extract", "{}", &long("vieux"))).collect();
    let recent = store.turn(2.0, "web_extract", "{}", &long("neuf"));
    let first = store.db.write(|c| step(c, NOW - DAYS * DAY, NOW)).unwrap();
    assert_eq!((first.rows, first.over), (100, false));
    assert!(!is_gone(&store.content(old[100])));
    let rest = store.erase(); // a new pass, as after a restart
    assert_eq!(rest.iter().map(|s| s.rows).sum::<usize>(), 150);
    assert!(old.iter().all(|id| is_gone(&store.content(*id))) && !is_gone(&store.content(recent)));
    assert_eq!(store.erase(), vec![Step { over: true, ..Default::default() }], "nothing twice");
    // thirty days later, the recent one
    let later = store.db.write(|c| step(c, NOW, NOW + 30.0 * DAY)).unwrap();
    assert_eq!(later.rows, 1);
}

/// A page first read 31 days ago, given back since: its copy goes with it, the other results of that day stay.
#[test]
fn a_page_given_back_goes_with_its_first_reading() {
    for hermes in [false, true] {
        let store = store(hermes);
        let copy = |age: f64, words: &str| store.turn(age, "mcp__stealth__navigate", "{}", &format!("404\n{}mardi]\n{}", crate::agent_runtime::NO_LONGER, long(words)));
        let late = copy(35.0, "cerise"); // old enough itself: once
        let first = store.turn(31.0, "mcp__stealth__get_page_content", "{}", &long("quetsche"));
        let same_day = store.turn(3.0, "web_extract", "{}", &long("neuf"));
        let (old, recent, other) = (copy(3.0, "quetsche"), copy(2.0, "mirabelle"), store.turn(1.0, "web_extract", "{}", &long("autre")));
        for (row, age) in [(old, 31.0), (recent, 20.0), (other, 31.0), (late, 40.0)] {
            store.db.write(|c| given_back(c, row, NOW - age * DAY)).unwrap();
        }
        assert_eq!(store.erase().iter().map(|s| s.rows).sum::<usize>(), 3);
        store.db.write(|c| c.execute("INSERT INTO messages_fts(messages_fts) VALUES('integrity-check')", [])).unwrap();
        assert!(is_gone(&store.content(first)) && is_gone(&store.content(old)));
        assert!([same_day, recent, other].iter().all(|id| !is_gone(&store.content(*id))));
        assert_eq!(store.erase(), vec![Step { over: true, ..Default::default() }], "nothing twice");
        // the pass had nothing else to erase: the copy goes all the same, ten days later
        assert_eq!(store.db.write(|c| step(c, NOW - 20.0 * DAY + 1.0, NOW)).unwrap().rows, 1);
        assert!(is_gone(&store.content(recent)));
    }
}

#[test]
fn the_file_gets_smaller_when_the_disk_has_the_room() {
    let store = store(true);
    let text = long("lourd").repeat(20);
    for n in 0..800 {
        store.turn(80.0 - n as f64 / 100.0, "web_extract", "{}", &text);
    }
    let checkpoint = |c: &Connection| c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    store.db.write(checkpoint).unwrap();
    let size = || std::fs::metadata(&store.path).unwrap().len();
    let full = size();
    assert!(!store.db.write(|c| shrink(c, u64::MAX)).unwrap(), "nothing empty yet");
    store.erase();
    assert!(!store.db.write(|c| shrink(c, SPARE)).unwrap(), "no room");
    assert!(store.db.write(|c| shrink(c, u64::MAX)).unwrap());
    assert!(size() < full / 5, "{full} then {}", size());
    assert_eq!(std::fs::metadata(store.path.with_file_name("state.db-wal")).map_or(0, |m| m.len()), 0);
    let count: i64 = store.db.write(|c| c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))).unwrap();
    assert_eq!(count, 3200);
}

/// Small results leave pages half full, none empty: the file gets smaller all the same, once.
#[test]
fn small_results_make_the_file_smaller_too() {
    let store = store(true);
    for n in 0..9000 {
        store.turn(80.0 - n as f64 / 1000.0, "web_extract", "{}", &format!("petit{n} ").repeat(320));
    }
    store.db.write(|c| c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))).unwrap();
    let size = || std::fs::metadata(&store.path).unwrap().len();
    let full = size();
    store.erase();
    assert!(store.db.write(|c| shrink(c, u64::MAX)).unwrap());
    assert!(size() < full / 2, "{full} then {}", size());
    assert!(!store.db.write(|c| shrink(c, u64::MAX)).unwrap(), "not every night");
}

/// A clock once wrong dated a result years ahead: the ones after it are erased all the same, it stays.
#[test]
fn a_result_from_the_future_stops_nothing() {
    let store = store(false);
    let odd = store.turn(-2000.0, "web_extract", "{}", &long("demain"));
    let old = store.turn(60.0, "web_extract", "{}", &long("vieux"));
    store.erase();
    assert!(is_gone(&store.content(old)) && !is_gone(&store.content(odd)));
}

/// A content that is not a text stays, and the pass goes on.
#[test]
fn an_unreadable_result_stops_nothing() {
    let store = store(true);
    let odd = store.turn(61.0, "web_extract", "{}", &long("binaire"));
    store.db.write(|c| c.execute("UPDATE messages SET content = zeroblob(500) WHERE id = ?1", [odd])).unwrap();
    let old = store.turn(60.0, "web_extract", "{}", &long("vieux"));
    store.erase();
    assert!(is_gone(&store.content(old)));
}

/// Each row's copies are found by Hermes' index on the identities, never by reading the session.
#[test]
fn the_copies_are_found_by_their_index() {
    let store = store(true);
    store
        .db
        .write(|c| {
            let mut plan = c.prepare(&format!("EXPLAIN QUERY PLAN {PLACES}"))?;
            let plan: Vec<String> = plan.query_map([1], |r| r.get(3))?.collect::<Result<_, _>>()?;
            assert!(plan.iter().any(|l| l.contains("idx_messages_display_identity")), "{plan:?}");
            assert!(!plan.iter().any(|l| l.starts_with("SCAN m")), "{plan:?}");
            Ok(())
        })
        .unwrap();
}

/// A turn stops it on the way: the store is as it was, and the next hour does it.
#[test]
fn making_the_file_smaller_stops_for_a_turn() {
    let store = store(true);
    let text = long("lourd").repeat(20);
    (0..800).for_each(|n| {
        store.turn(80.0 - n as f64 / 100.0, "web_extract", "{}", &text);
    });
    store.erase();
    let count = |c: &Connection| c.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0));
    store
        .db
        .write(|c| {
            let turn = c.get_interrupt_handle();
            let over = std::sync::atomic::AtomicBool::new(false);
            let stopped = std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !over.load(std::sync::atomic::Ordering::Relaxed) {
                        turn.interrupt();
                    }
                });
                let stopped = shrink(c, u64::MAX);
                over.store(true, std::sync::atomic::Ordering::Relaxed);
                stopped
            });
            assert_eq!(stopped.unwrap_err().sqlite_error_code(), Some(rusqlite::ErrorCode::OperationInterrupted));
            assert_eq!(count(c)?, 3200);
            assert!(shrink(c, u64::MAX)?);
            assert_eq!(count(c)?, 3200);
            assert_eq!(c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?, "ok");
            Ok(())
        })
        .unwrap();
}
