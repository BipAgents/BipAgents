// Only the registry is real. The two futures stand for a fresh source check
// and one DELETE with confirmation. No gateway, credentials or scheduler.
use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use crate::profile_files::{FAIL_FILE_SYNC, FAIL_FOLDER_SYNC};

fn fixture() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::with_key("test");
    c.outbox.db_path = dir.path().join("bridge.db").display().to_string();
    c.source_path = Some(dir.path().join("bridge.toml").display().to_string());
    (dir, c)
}

fn job(id: &str) -> HermesTransfer {
    let routine = serde_json::from_value(json!({
        "id":id, "agent":"a", "name":"clock", "prompt":"same",
        "schedule":{"kind":"once","at":100.0}, "next_run":100.0, "muted":true
    })).unwrap();
    HermesTransfer { routine, source: format!("source-{id}"), deleting: false, scope: None, acknowledged: false }
}

async fn forbidden() -> bool {
    panic!("unexpected source operation")
}

#[tokio::test]
async fn visible_preparation_is_inert_and_can_resume_after_a_fresh_check() {
    let (_dir, c) = fixture();
    DIET_CALLS.set(0);
    FAIL_FOLDER_SYNC.set(true);
    let error = transfer_job(&c, job("one"), forbidden(), forbidden()).await.unwrap_err();
    assert!(unconfirmed_rename(&error));
    let book = existing(&c).unwrap();
    assert_eq!(book.transfers, [job("one")]);
    assert!(book.routines.is_empty() && book.migrated.is_empty());
    assert!(get(&c, "one").is_none() && list(&c, Some("a")).is_empty());
    assert_eq!(DIET_CALLS.get(), 0);
    assert_eq!(fs::metadata(path(&c)).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!finish_migration(&c, "a").unwrap());

    // Even when preparation is byte-identical the claim must actually save.
    FAIL_FILE_SYNC.set(true);
    assert!(transfer_job(&c, job("one"), async { true }, forbidden()).await.is_err());
    assert_eq!(existing(&c).unwrap(), book);
    assert!(transfer_job(&c, job("one"), async { true }, async {
        let saved = existing(&c).unwrap();
        assert!(saved.transfers[0].deleting);
        assert_eq!(saved.transfers[0].routine, job("one").routine);
        assert!(saved.routines.is_empty() && saved.migrated.is_empty());
        true
    }).await.unwrap());
    assert_eq!(DIET_CALLS.get(), 1);
    assert!(finish_migration(&c, "a").unwrap());
    assert_eq!(existing(&c).unwrap().migrated, ["a"]);
    assert_eq!(list(&c, None), [job("one").routine]);
    assert!(!transfer_job(&c, job("two"), forbidden(), forbidden()).await.unwrap());
}

#[tokio::test]
async fn uncertain_claim_or_delete_never_retries_or_activates_on_an_empty_listing() {
    for fail_claim in [true, false] {
        let (_dir, c) = fixture();
        let result = transfer_job(&c, job("one"), async {
            FAIL_FOLDER_SYNC.set(fail_claim);
            true
        }, async {
            assert!(!fail_claim);
            false
        }).await;
        if fail_claim {
            assert!(unconfirmed_rename(&result.unwrap_err()));
        } else {
            assert!(!result.unwrap());
        }
        let book = existing(&c).unwrap();
        assert!(book.transfers[0].deleting);
        assert!(book.routines.is_empty() && book.migrated.is_empty());
        assert!(!finish_migration(&c, "a").unwrap());
        assert!(!transfer_job(&c, job("one"), forbidden(), forbidden()).await.unwrap());
        assert_eq!(existing(&c).unwrap(), book);
    }
}

#[tokio::test]
async fn failure_after_source_removal_keeps_the_copy_without_a_second_delete() {
    for visible in [false, true] {
        let (_dir, c) = fixture();
        let error = transfer_job(&c, job("one"), async { true }, async {
            if visible { FAIL_FOLDER_SYNC.set(true) } else { FAIL_FILE_SYNC.set(true) }
            true
        }).await.unwrap_err();
        assert_eq!(unconfirmed_rename(&error), visible);
        let b = existing(&c).unwrap();
        assert_eq!(b.transfers.len() + b.routines.len(), 1);
        assert_eq!(get(&c, "one").is_some(), visible);
        assert_eq!(finish_migration(&c, "a").unwrap(), visible);
        assert!(!transfer_job(&c, job("one"), forbidden(), forbidden()).await.unwrap());
    }
}

#[tokio::test]
async fn a_changed_source_or_a_new_local_owner_cannot_be_overwritten() {
    let (_dir, c) = fixture();
    assert!(!transfer_job(&c, job("one"), async { false }, forbidden()).await.unwrap());
    let mut other = job("one");
    other.source = "reused".into();
    assert!(!transfer_job(&c, other, forbidden(), forbidden()).await.unwrap());
    assert_eq!(existing(&c).unwrap().transfers, [job("one")]);
    let mut old = job("one").routine;
    old.agent = "another".into();
    old.awaits_start = true;
    old.enabled = false;
    assert!(!transfer_job(&c, job("one"), async {
        insert(&c, vec![old.clone()]).unwrap();
        true
    }, forbidden()).await.unwrap());
    assert_eq!(get(&c, "one"), Some(old));
}

#[tokio::test]
async fn old_routines_and_receipts_keep_their_ids_and_permissions() {
    let (_dir, c) = fixture();
    let before = json!({
        "routines":[{"id":"old","agent":"a","name":"prior","prompt":"keep","notify":false,
                     "schedule":{"kind":"interval","minutes":1},"next_run":100.0}],
        "attempts":{"owned":{"run":"r","session":"s","thread":"t","generation":7,"scope":"p"}},
        "migrated":["other"]
    }).to_string();
    fs::write(path(&c), &before).unwrap();
    for id in ["old", "owned"] {
        assert!(!transfer_job(&c, job(id), forbidden(), forbidden()).await.unwrap());
    }
    assert_eq!(fs::read_to_string(path(&c)).unwrap(), before);
    let old = existing(&c).unwrap();
    for id in ["one", "two"] {
        assert!(transfer_job(&c, job(id), async { true }, async { true }).await.unwrap());
    }
    let b = existing(&c).unwrap();
    assert_eq!(b.attempts, old.attempts);
    assert_eq!(b.migrated, old.migrated);
    assert_eq!(b.routines[0], old.routines[0]);
    assert!(b.routines[0].muted);
    assert_eq!(after_catch_up(&b.routines[0], 350.0, Tz::UTC), Some(400.0));
    assert_eq!(b.routines.len(), 3);
    assert_eq!(b.routines[1..], [job("one").routine, job("two").routine]);
    assert!(b.routines[1..].iter().all(|r| clock_start(r, 350.0) == Some(Via::Schedule)));
    assert!(serde_json::to_value(&b).unwrap().get("transfers").is_none());
}

#[test]
fn only_an_exact_unique_path_segment_and_the_same_source_can_transfer() {
    let row = |id: &str| json!({"id":id,"prompt":"first"}).as_object().unwrap().clone();
    for id in ["", " a", "a ", ".", "..", "a/b", "a?b", "a#b", "%2f"] {
        assert!(unique_job(&[row(id)], id).is_none());
    }
    assert!(unique_job(&[row("a"), row("a")], "a").is_none());
    assert!(unique_job(&[row("a"), row(" a ")], "a").is_none());
    let jobs = [row("job_1-x"), row("b")];
    let one = unique_job(&jobs, "job_1-x").unwrap();
    let mut agent = AgentConfig { name: "a".into(), ..Default::default() };
    let stamp = source_stamp(&agent, one).unwrap();
    let mut changed = one.clone();
    changed.insert("prompt".into(), json!("other"));
    assert_ne!(stamp, source_stamp(&agent, &changed).unwrap());
    agent.hermes_url = "different".into();
    assert_ne!(stamp, source_stamp(&agent, one).unwrap());
}

#[test]
fn malformed_lists_and_personal_or_uncertain_homes_are_never_confirmation() {
    for data in [json!({}), json!({"jobs":null}), json!([{}]), json!({"items":[{"id":""}]})] {
        assert!(!job_absent(&data, "a"));
    }
    assert!(!job_absent(&json!({"jobs":[],"items":[{"id":"a"}]}), "a"));
    assert!(!job_absent(&json!({"jobs":[{"id":"a","enabled":false}]}), "a"));
    assert!(job_absent(&json!({"jobs":[]}), "a"));
    assert!(job_absent(&json!([{"id":"b"}]), "a"));
    let (dir, mut c) = fixture();
    assert!(migrates_jobs(&c));
    c.hermes.coexist_hermes = true;
    assert!(!migrates_jobs(&c));
    c.hermes.coexist_hermes = false;
    for record in ["{", "{}", r#"{"preexisting":true}"#] {
        fs::write(dir.path().join("existing-hermes.json"), record).unwrap();
        assert!(!migrates_jobs(&c));
    }
}

#[test]
fn every_transfer_read_requires_one_explicit_list_of_identifiable_jobs() {
    use crate::hermes::HermesClient;
    for data in [
        json!([]), json!({"jobs": []}), json!({"items": []}), json!({"data": [], "object": "list"}),
    ] {
        assert!(HermesClient::routine_rows(&data).is_some_and(|rows| rows.is_empty()));
        assert!(job_absent(&data, "j1"));
    }
    for data in [
        json!({"error":"not ready"}), json!({"data":null}), json!({"jobs":[],"data":null}),
        json!({"items":[], "jobs":[{"id":"j1"}]}), json!({"jobs":[{"id":"j2"},null]}),
        json!([{"id":"j2"},{}]), json!([{"id":1}]), json!([{"id":"j2 "},{"id":"j3"}]),
        json!([{"id":"j2"},{"id":"j2"}]),
    ] {
        assert!(HermesClient::routine_rows(&data).is_none());
        assert!(!job_absent(&data, "j1"));
    }
    let data = json!({"jobs":[{"id":"j1","enabled":false},{"id":"j2"}]});
    assert_eq!(HermesClient::routine_rows(&data).unwrap().len(), 2);
    assert!(!job_absent(&data, "j1"));
}

#[test]
fn an_error_or_partial_inventory_never_confirms_removal() {
    use crate::hermes::HermesClient;
    for data in [
        json!({"jobs": [], "error": "not ready"}), json!({"jobs": [], "has_more": true}),
        json!({"jobs": [], "has_more": 0}), json!({"jobs": [], "total": 1}),
        json!({"jobs": [], "count": -1}), json!({"jobs": [], "ok": false}),
        json!({"jobs": [], "page": 2}), json!({"jobs": [], "next_cursor": "more"}),
        json!({"items": [], "partial": true}), json!({"data": [], "object": "error"}),
        json!({"jobs": [{"id":"other"}], "total": 2}),
    ] {
        assert!(HermesClient::routine_rows(&data).is_none());
        assert!(!job_absent(&data, "j1"));
    }
    let complete = json!({"jobs":[{"id":"other"}], "total":1, "has_more":false, "ok":true});
    assert!(job_absent(&complete, "j1"));
    assert!(!job_absent(&complete, "other"));
}

#[test]
fn removal_receipt_has_one_unambiguous_named_boolean() {
    use crate::hermes::HermesClient;
    assert!(HermesClient::confirmed_removal(br#" { "ok": true } "#));
    for raw in [
        "", "true", "[true]", "null", "{}", r#"{"ok":1}"#, r#"{"ok":false}"#,
        r#"{"ok":false,"ok":true}"#, r#"{"ok":true,"error":"busy"}"#, r#"{"ok":true} {}"#,
    ] {
        assert!(!HermesClient::confirmed_removal(raw.as_bytes()));
    }
}
