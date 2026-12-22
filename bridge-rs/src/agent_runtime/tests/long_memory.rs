//! One conversation per agent: what leaves the model's context stays in the summary, or is found by its search.
use super::*;
use crate::agent_runtime::{builtin_tools::exec_session_search, compact_history_if_needed};

const IDLE: &str = "On en reparle plus tard, rien ne presse ici. ";

fn say(db: &StateDb, session: &str, role: &str, text: &str) -> i64 {
    db.append_message(session, role, Some(text), None, None, None, None, None, None, None).unwrap()
}

fn search(db: &StateDb, session: &str, query: &str) -> Vec<Value> {
    let args = json!({"query": query});
    let found = exec_session_search(db, session, args.as_object().unwrap()).unwrap();
    serde_json::from_str::<Value>(&found).unwrap()["results"].as_array().unwrap().clone()
}

/// Exchanges long enough for 200 of them to pass the default limit (200,000 characters).
fn facts(db: &StateDb, session: &str, range: std::ops::Range<usize>) {
    for i in range {
        say(db, session, "user", &format!("FAIT{i:03} : le casier {i} a le code {}. {}", 4000 + i, IDLE.repeat(13)));
        say(db, session, "assistant", &format!("Je le retiens. {}", IDLE.repeat(13)));
    }
}

fn compacted(db: &StateDb, session: &str) -> String {
    let rows = compact_history_if_needed(db, session, db.load_active_messages(session).unwrap(), 200_000, 4);
    rows.iter().filter_map(|r| r.content.as_deref()).collect::<Vec<_>>().join("\n")
}

fn kept(context: &str, range: std::ops::Range<usize>) -> usize {
    range.filter(|i| context.contains(&format!("le code {}.", 4000 + i))).count()
}

#[test]
fn messages_out_of_the_context_are_found_in_the_same_conversation() {
    let home = tempfile::tempdir().unwrap();
    let db = StateDb::open(home.path()).unwrap();
    let sid = db.create_session("Discussion", "bip", None).unwrap();
    facts(&db, &sid, 0..200);
    compacted(&db, &sid);
    assert_eq!(search(&db, &sid, "FAIT120").len(), 1);
    // in front of the model already, and the summary itself
    assert!(search(&db, &sid, "FAIT199").is_empty());
    assert!(search(&db, &sid, "Résumé automatique").is_empty());
}

#[test]
fn words_are_found_in_any_order_without_accents_and_around_the_hit() {
    let home = tempfile::tempdir().unwrap();
    let db = StateDb::open(home.path()).unwrap();
    let old = db.create_session("Vacances", "bip", None).unwrap();
    let now = db.create_session("Discussion", "bip", None).unwrap();
    say(&db, &old, "user", &format!("{}L'hôtel Miramar à Étretat, chambre avec vue. {}", IDLE.repeat(40), IDLE.repeat(40)));
    let hits = search(&db, &now, "etretat hotel");
    assert_eq!(hits.len(), 1);
    assert!(hits[0]["excerpt"].as_str().unwrap().contains("Miramar à Étretat"), "{hits:?}");
    assert!(search(&db, &now, "etretat camping").is_empty());
}

#[test]
fn summaries_keep_the_middle_and_what_an_earlier_one_held() {
    let home = tempfile::tempdir().unwrap();
    let db = StateDb::open(home.path()).unwrap();
    let sid = db.create_session("Discussion", "bip", None).unwrap();
    facts(&db, &sid, 0..200);
    let mut counts = vec![kept(&compacted(&db, &sid), 0..200)];
    for round in 0..2 {
        for i in 0..200 {
            say(&db, &sid, "user", &format!("Et la suite {round} {i} ? {}", IDLE.repeat(13)));
            say(&db, &sid, "assistant", &format!("Voilà la suite {round} {i}. {}", IDLE.repeat(13)));
        }
        counts.push(kept(&compacted(&db, &sid), 0..200));
    }
    println!("facts kept out of 200 after 1, 2 and 3 summaries: {counts:?}");
    assert_eq!(counts, [200, 200, 200]);
}
