// interrupted_alert publishes once, aborts the first push update and audits claims.
#[tokio::test]
async fn lab_task_alert_waits_for_readable_job() {
    if crate::test_process::lab() {
        return;
    }
    use crate::{background_turn::lab_delivery::resume, jobs};
    use std::fs;

    for native in [false, true] {
        let place = ReplyPlace::new().await;
        let (mut pipe, store, _threads) = interrupted_alert(&place, native, true).await;
        pipe.hermes = place.restarted().hermes;
        let snapshot = "SELECT n.id,n.message_id,n.read_at,n.push,d.work_key,d.generation,t.version,
                        (SELECT count(*) FROM attempts WHERE attempts.n=n.id) AS claimed
                        FROM notifications n JOIN lab_deliveries d ON d.notification_id=n.id
                        JOIN threads t ON t.id=d.thread_id
                        WHERE d.phase='published' AND d.pending IS NULL";
        let mut expected = store.run(snapshot, vec![]).await.unwrap();
        assert_eq!(expected.len(), 1);
        assert_eq!(expected[0]["claimed"], 0);
        let path = jobs::folder(&place.config.get()).join("t123456789abc.json");
        let saved = path.with_extension("saved");
        fs::rename(&path, &saved).unwrap();
        for damage in [b"{".as_slice(), b"\xff", b"[]", b"null"] {
            fs::write(&path, damage).unwrap();
            resume(&pipe, &place.agent).await.unwrap();
            assert_eq!(store.run(snapshot, vec![]).await.unwrap(), expected);
            assert_eq!(fs::read(&path).unwrap(), damage);
        }
        fs::remove_file(&path).unwrap();
        resume(&pipe, &place.agent).await.unwrap();
        assert_eq!(store.run(snapshot, vec![]).await.unwrap(), expected);
        assert!(!path.exists());
        fs::rename(&saved, &path).unwrap();
        // Lose the acknowledgement after the durable claim. Even a further
        // outage and recovery must never put this alert back on the wire.
        if native {
            store.run("CREATE TRIGGER lose_ack BEFORE UPDATE OF push ON notifications
                WHEN OLD.push='lab:attempted' BEGIN SELECT RAISE(ABORT,'lost'); END", vec![]).await.unwrap();
        }
        let (one, two) = tokio::join!(resume(&pipe, &place.agent), resume(&pipe, &place.agent));
        one.unwrap();
        two.unwrap();
        if native {
            store.run("DROP TRIGGER lose_ack", vec![]).await.unwrap();
        }
        fs::rename(&path, &saved).unwrap();
        resume(&pipe, &place.agent).await.unwrap();
        fs::rename(&saved, &path).unwrap();
        resume(&pipe, &place.agent).await.unwrap();
        expected[0].insert("claimed".into(), json!(1));
        expected[0].insert("push".into(), json!(if native { "lab:attempted" } else { "skipped:no_device" }));
        assert_eq!(store.run(snapshot, vec![]).await.unwrap(), expected);
    }
}

#[tokio::test]
async fn lab_task_alert_rechecks_job_after_repair() {
    if crate::test_process::lab() {
        return;
    }
    use crate::{background_turn::lab_delivery::resume, jobs};
    use std::fs;

    for case in ["id", "owner", "generation", "runs", "zero", "running", "stopping", "stopped",
                 "parent", "bad_parent", "cycle", "deleted"] {
        let place = ReplyPlace::new().await;
        let (pipe, store, _threads) = interrupted_alert(&place, false, true).await;
        let cfg = place.config.get();
        let path = jobs::folder(&cfg).join("t123456789abc.json");
        let original = fs::read(&path).unwrap();
        let mut job: Value = serde_json::from_slice(&original).unwrap();
        fs::write(&path, b"{").unwrap();
        let status = "SELECT push,(SELECT count(*) FROM attempts) AS claims FROM notifications";
        resume(&pipe, &place.agent).await.unwrap();
        assert_eq!(store.run(status, vec![]).await.unwrap()[0]["push"], "lab:ready", "{case}");
        match case {
            "id" => job["id"] = json!("tffffffffffff"),
            "owner" => job["agent"] = json!("other"),
            "generation" => job["lab_generation"] = json!(1),
            "runs" => job["runs"] = json!(2),
            "zero" => job["runs"] = json!(0),
            "running" => job["state"] = json!("running"),
            "stopping" => job["stopping"] = json!("stopped"),
            "stopped" => job["reason"] = json!("stopped"),
            "cycle" => job["launched"] = json!({"job":"t123456789abc"}),
            "bad_parent" => job["launched"] = json!({"job":"../bad"}),
            "parent" => {
                job["launched"] = json!({"job":"tffffffffffff"});
                jobs::save(&cfg, job.as_object().unwrap()).unwrap();
                resume(&pipe, &place.agent).await.unwrap();
                assert_eq!(store.run(status, vec![]).await.unwrap()[0]["push"], "lab:ready");
                let parent = json!({"id":"tffffffffffff","agent":"bip","state":"done","reason":"stopped"});
                jobs::save(&cfg, parent.as_object().unwrap()).unwrap();
            }
            "deleted" => {
                store.run("INSERT INTO lab_deletions SELECT agent,thread_id,message_id,2 FROM notifications",
                    vec![]).await.unwrap();
            }
            _ => unreachable!(),
        }
        // A tombstone wins even while the job is still unreadable.
        if case != "deleted" {
            fs::write(&path, serde_json::to_vec(&job).unwrap()).unwrap();
        }
        resume(&pipe, &place.agent).await.unwrap();
        fs::write(&path, original).unwrap();
        resume(&pipe, &place.agent).await.unwrap();
        let rows = store.run(status, vec![]).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["push"], "skipped:invalid", "{case}");
        assert_eq!(rows[0]["claims"], 0, "{case}");
    }
}

#[tokio::test]
async fn lab_task_alert_rejects_malformed_keys_before_io() {
    if crate::test_process::lab() {
        return;
    }
    use crate::{background_turn::lab_delivery::resume, jobs};

    for task in ["", "../bad", "t123456789abc:", "t123456789abc:1", "t123456789abc:02",
                 "t123456789abc:2:3", "t123456789abc:9223372036854775808", "t123456789abc:2"] {
        let place = ReplyPlace::new().await;
        let (pipe, store, _threads) = interrupted_alert(&place, false, true).await;
        let cfg = place.config.get();
        std::fs::remove_file(jobs::folder(&cfg).join("t123456789abc.json")).unwrap();
        let key = format!("handback:{task}");
        for sql in ["UPDATE lab_deliveries SET work_key=?", "UPDATE outbox SET ntfy_id=?"] {
            store.run(sql, vec![key.clone().into()]).await.unwrap();
        }
        resume(&pipe, &place.agent).await.unwrap();
        let status = "SELECT push FROM notifications";
        let valid = task == "t123456789abc:2";
        let expected = if valid { "lab:ready" } else { "skipped:invalid" };
        assert_eq!(store.run(status, vec![]).await.unwrap()[0]["push"], expected, "{task}");
        let job = json!({"id":"t123456789abc","runs":2,"agent":"bip","state":"failed","lab_generation":0});
        jobs::save(&cfg, job.as_object().unwrap()).unwrap();
        resume(&pipe, &place.agent).await.unwrap();
        assert_eq!(store.run("SELECT * FROM attempts", vec![]).await.unwrap().len(), usize::from(valid), "{task}");
    }
}
