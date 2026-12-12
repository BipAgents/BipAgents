// Run in a separate process with BIPAGENTS_LAB_REFONTE=1. Never mutate the
// environment of concurrently running tests.
#[tokio::test]
#[ignore = "requires the isolated lab bridge"]
async fn lab_delivery_concurrent_refusal_then_late_retry() {
    use crate::{background_turn::Delivery, outbox::OutboxService, tts::TtsService};
    assert_eq!(std::env::var("BIPAGENTS_LAB_REFONTE").as_deref(), Ok("1"));
    let place = ReplyPlace::new().await;
    place.config.update(|cfg| cfg.outbox.audio_max_chars = 0);
    let (run, _) = place.turn().await;
    let (mut pipe, store, _threads) = place.delivery().await;
    let tts = TtsService::new(reqwest::Client::new(), "", Default::default());
    pipe.outbox = Some(Arc::new(OutboxService::new(
        place.config.clone(), store.clone(), Arc::new(tts), pipe.push.clone().unwrap(),
    )));
    let work = Delivery {
        agent: place.agent.clone(), session: "api_uid".into(), key: "handback:t123456789abc".into(),
        title: "Test".into(), text: "Voici le résultat.".into(), as_written: true,
        seen: false, run_id: Some(run), notify: true, files: vec!["first.txt".into()],
    };
    store.run("CREATE TRIGGER reject_files BEFORE INSERT ON thread_files BEGIN SELECT RAISE(FAIL,'offline'); END", vec![]).await.unwrap();
    let (one, two) = tokio::join!(pipe.deliver(&work), pipe.deliver(&work));
    assert!(one && two);
    store.run("DROP TRIGGER reject_files", vec![]).await.unwrap();
    // A replay after the storage outage must not switch from o_ back to m_.
    assert!(pipe.deliver(&work).await);
    // Another producer rediscovers the native answer, well after the fallback.
    pipe.push.as_ref().unwrap().notify_reply_at("bip", "session:api_uid", &work.text, Some("api_uid"),
        Some(format!("m_{}", place.uid()))).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    let rows = store.run("SELECT message_id, thread_id FROM notifications", vec![]).await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["thread_id"], "t_uid");
    let items = store.run("SELECT id, attachments FROM outbox", vec![]).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(rows[0]["message_id"], format!("o_{}", items[0]["id"].as_str().unwrap()));
    assert_eq!(serde_json::from_str::<Value>(items[0]["attachments"].as_str().unwrap()).unwrap()[0]["path"], "first.txt");
    assert!(store.run("SELECT * FROM thread_files", vec![]).await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires the isolated lab bridge"]
async fn lab_delivery_routine_atomic_journal_and_scope() {
    use crate::{background_turn::Delivery, outbox::OutboxService, tts::TtsService};
    assert_eq!(std::env::var("BIPAGENTS_LAB_REFONTE").as_deref(), Ok("1"));
    let place = ReplyPlace::new().await;
    place.config.update(|cfg| cfg.outbox.audio_max_chars = 0);
    let (mut pipe, store, _threads) = place.delivery().await;
    let tts = TtsService::new(reqwest::Client::new(), "", Default::default());
    pipe.outbox = Some(Arc::new(OutboxService::new(
        place.config.clone(), store.clone(), Arc::new(tts), pipe.push.clone().unwrap(),
    )));
    let one = Delivery {
        agent: place.agent.clone(), session: "api_uid".into(), key: "routine:r1:run_a".into(),
        title: "Test".into(), text: "Voici le résultat.".into(), as_written: false,
        seen: false, run_id: Some("run_a".into()), notify: true, files: vec!["first.txt".into()],
    };
    let two = Delivery {
        key: "routine:r1:run_b".into(), run_id: Some("run_b".into()), files: vec!["second.txt".into()], ..one.clone()
    };
    store.run("CREATE TRIGGER refuse BEFORE INSERT ON notifications BEGIN SELECT RAISE(FAIL,'offline'); END", vec![]).await.unwrap();
    assert!(!pipe.deliver(&one).await);
    assert!(store.run("SELECT * FROM outbox", vec![]).await.unwrap().is_empty());
    store.run("DROP TRIGGER refuse", vec![]).await.unwrap();
    let results = tokio::join!(pipe.deliver(&one), pipe.deliver(&two), pipe.deliver(&one));
    assert_eq!(results, (true, true, true));
    let rows = store.run("SELECT o.ntfy_id,o.attachments FROM outbox o JOIN notifications n ON n.message_id='o_'||o.id
        AND n.agent=o.agent AND n.thread_id='t_uid' AND n.session_id=o.session_id ORDER BY o.ntfy_id", vec![]).await.unwrap();
    assert_eq!(rows.len(), 2);
    for (row, work) in rows.iter().zip([&one, &two]) {
        assert_eq!(row["ntfy_id"], work.key);
        assert_eq!(serde_json::from_str::<Value>(row["attachments"].as_str().unwrap()).unwrap()[0]["path"], work.files[0]);
    }
    let third = Delivery { key: "routine:r1:run_c".into(), run_id: Some("run_c".into()), ..one };
    store.run("UPDATE lab_migration SET phase='repair'", vec![]).await.unwrap();
    assert!(!pipe.deliver(&third).await);
    store.run("UPDATE lab_migration SET phase='active'", vec![]).await.unwrap();
    store.run("INSERT INTO threads(id,agent,kind,created_at,updated_at) VALUES('t_other','other','main','x','x')", vec![]).await.unwrap();
    store.run("INSERT INTO thread_segments VALUES('other','other_session','t_other',0,'root','x')", vec![]).await.unwrap();
    let foreign = Delivery { session: "other_session".into(), ..third.clone() };
    assert!(!pipe.deliver(&foreign).await);
    // A formerly private destination is now shared. Do not retry via the old path.
    store.run("CREATE TRIGGER refuse BEFORE INSERT ON notifications BEGIN SELECT RAISE(FAIL,'offline'); END", vec![]).await.unwrap();
    assert!(!pipe.deliver(&third).await);
    store.run("DROP TRIGGER refuse", vec![]).await.unwrap();
    let family = std::path::PathBuf::from(place.config.get().data_dir()).join("family-agent.json");
    std::fs::write(&family, r#"{"agent":"bip","agents":["bip"]}"#).unwrap();
    assert!(!pipe.deliver(&third).await);
    assert_eq!(store.run("SELECT * FROM notifications", vec![]).await.unwrap().len(), 2);
    std::fs::remove_file(family).unwrap();
    store.run("UPDATE lab_migration SET generation=1", vec![]).await.unwrap();
    assert!(!pipe.deliver(&third).await);
    assert_eq!(store.run("SELECT * FROM outbox", vec![]).await.unwrap().len(), 2);
}

// Abort the first write AFTER publication, before either transport can start.
// An audit trigger counts the winners even with no configured test phone.
async fn interrupted_alert(
    place: &ReplyPlace, native: bool, notify: bool,
) -> (crate::background_turn::Pipeline, crate::store::Store, Arc<crate::threads::Threads>) {
    use crate::{background_turn::Delivery, outbox::OutboxService, tts::TtsService};
    assert_eq!(std::env::var("BIPAGENTS_LAB_REFONTE").as_deref(), Ok("1"));
    place.config.update(|cfg| cfg.outbox.audio_max_chars = 0);
    let run = if native { Some(place.turn().await.0) } else { None };
    let (mut pipe, store, threads) = place.delivery().await;
    let tts = TtsService::new(reqwest::Client::new(), "", Default::default());
    pipe.outbox = Some(Arc::new(OutboxService::new(
        place.config.clone(), store.clone(), Arc::new(tts), pipe.push.clone().unwrap(),
    )));
    let job = json!({"agent":"bip","id":"t123456789abc","runs":1,"state":"done"});
    crate::jobs::save(&place.config.get(), job.as_object().unwrap()).unwrap();
    let work = Delivery {
        agent: place.agent.clone(), session: "api_uid".into(), key: "handback:t123456789abc".into(),
        title: "Test".into(), text: "Voici le résultat.".into(), as_written: native,
        seen: false, run_id: run, notify, files: vec![],
    };
    for sql in [
        "CREATE TABLE attempts(n TEXT)",
        "CREATE TRIGGER audit AFTER UPDATE OF push ON notifications WHEN NEW.push='lab:attempted'
         BEGIN INSERT INTO attempts VALUES(NEW.id); END",
        "CREATE TRIGGER interrupt BEFORE UPDATE OF push ON notifications
         BEGIN SELECT RAISE(ABORT,'interrupted'); END",
    ] {
        store.run(sql, vec![]).await.unwrap();
    }
    assert!(pipe.deliver(&work).await);
    store.run("DROP TRIGGER interrupt", vec![]).await.unwrap();
    let row = store.run("SELECT d.message_id,n.push FROM lab_deliveries d JOIN notifications n
        ON d.notification_id=n.id WHERE phase='published' AND pending IS NULL", vec![]).await.unwrap();
    assert_eq!(row.len(), 1);
    assert!(row[0]["message_id"].as_str().unwrap().starts_with(if native { "m_" } else { "o_" }));
    assert_eq!(row[0]["push"], if notify { "lab:ready" } else { "skipped:muted" });
    (pipe, store, threads)
}

#[tokio::test]
#[ignore = "requires the isolated lab bridge"]
async fn lab_delivery_alert_two_resumers_one_claim() {
    use crate::background_turn::lab_delivery::resume;
    for native in [true, false] {
        let place = ReplyPlace::new().await;
        let (pipe, store, _threads) = interrupted_alert(&place, native, true).await;
        let (a, b) = tokio::join!(resume(&pipe, &place.agent), resume(&pipe, &place.agent));
        a.unwrap();
        b.unwrap();
        resume(&pipe, &place.agent).await.unwrap();
        let rows = store.run("SELECT n.id,a.n,t.version FROM notifications n LEFT JOIN attempts a ON a.n=n.id
            JOIN threads t ON t.id=n.thread_id", vec![]).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], rows[0]["n"]);
        assert_eq!(rows[0]["version"], 1);
    }
}

#[tokio::test]
#[ignore = "requires the isolated lab bridge"]
async fn lab_delivery_alert_rechecks_access_and_target() {
    use crate::background_turn::lab_delivery::resume;
    for change in ["family", "owner", "screen", "muted", "deleted", "box", "native", "segment", "generation", "repair"] {
        let place = ReplyPlace::new().await;
        let (pipe, store, threads) = interrupted_alert(&place, change == "native", change != "muted").await;
        let screen = (change == "screen").then(|| threads.show("t_uid"));
        match change {
            "family" => {
                let file = std::path::PathBuf::from(place.config.get().data_dir()).join("family-agent.json");
                std::fs::write(file, r#"{"agent":"bip","agents":["bip"]}"#).unwrap();
            }
            "owner" => {
                let job = json!({"agent":"other","id":"t123456789abc","runs":1,"state":"done"});
                crate::jobs::save(&place.config.get(), job.as_object().unwrap()).unwrap();
            }
            "native" => place.db.cancel_reply("api_uid", &place.uid()).unwrap(),
            "screen" | "muted" => {}
            _ => {
                let sql = match change {
                    "deleted" => "INSERT INTO lab_deletions SELECT agent,thread_id,message_id,2 FROM notifications",
                    "box" => "DELETE FROM outbox",
                    "segment" => "DELETE FROM thread_segments",
                    "generation" => "UPDATE lab_migration SET generation=1",
                    "repair" => "UPDATE lab_migration SET phase='repair'",
                    _ => unreachable!(),
                };
                store.run(sql, vec![]).await.unwrap();
            }
        }
        resume(&pipe, &place.agent).await.unwrap();
        drop(screen);
        resume(&pipe, &place.agent).await.unwrap();
        assert!(store.run("SELECT * FROM attempts", vec![]).await.unwrap().is_empty(), "{change}");
        let rows = store.run("SELECT push,read_at FROM notifications", vec![]).await.unwrap();
        assert_eq!(rows.len(), 1);
        match change {
            "screen" => {
                assert_eq!(rows[0]["push"], "skipped:on_screen");
                assert!(rows[0]["read_at"].is_string());
            }
            "muted" => assert_eq!(rows[0]["push"], "skipped:muted"),
            "repair" | "generation" => assert_eq!(rows[0]["push"], "lab:ready"),
            _ => assert_eq!(rows[0]["push"], "skipped:invalid"),
        }
    }
}

#[tokio::test]
#[ignore = "requires the isolated lab bridge"]
async fn lab_delivery_alert_silent_handback_interrupted_before_ready() {
    use crate::{background_turn::lab_delivery, outbox::OutboxService, tts::TtsService};
    assert_eq!(std::env::var("BIPAGENTS_LAB_REFONTE").as_deref(), Ok("1"));
    let place = ReplyPlace::new().await;
    place.config.update(|cfg| cfg.outbox.audio_max_chars = 0);
    let (mut pipe, store, _threads) = place.delivery().await;
    let tts = TtsService::new(reqwest::Client::new(), "", Default::default());
    pipe.outbox = Some(Arc::new(OutboxService::new(
        place.config.clone(), store.clone(), Arc::new(tts), pipe.push.clone().unwrap(),
    )));
    let job = json!({"agent":"bip","id":"t123456789abc","runs":1,"state":"done"});
    crate::jobs::save(&place.config.get(), job.as_object().unwrap()).unwrap();
    let mut request = crate::handback::Request::new(&place.agent, "api_uid", "t123456789abc", "Train", String::new());
    request.fallback = "Full private report".into();
    request.links.push("train.txt".into());
    let key = lab_delivery::reserve_task(&pipe, &request, "").await.unwrap();
    let uid = StateDb::reply_uid("bip", "api_uid", "run_quiet");
    place.db.append_reply("api_uid", uid.clone(), "[SILENT] private reason", None, None, None).unwrap();
    store.run("UPDATE lab_deliveries SET run_id='run_quiet',reply_id=? WHERE work_key=?",
        vec![format!("m_{uid}").into(), key.into()]).await.unwrap();
    lab_delivery::resume(&pipe, &place.agent).await.unwrap();
    lab_delivery::resume(&pipe, &place.agent).await.unwrap();
    let rows = store.run("SELECT o.text,o.attachments,n.push FROM notifications n
        JOIN outbox o ON n.message_id='o_'||o.id", vec![]).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["push"], "skipped:muted");
    assert_eq!(rows[0]["text"], "Train");
    assert!(rows[0]["attachments"].as_str().unwrap().contains("train.txt"));
}
