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
    store.run("UPDATE lab_migration SET phase='repair'", vec![]).await.unwrap();
    let third = Delivery { key: "routine:r1:run_c".into(), run_id: Some("run_c".into()), ..one };
    assert!(!pipe.deliver(&third).await);
    assert_eq!(store.run("SELECT * FROM outbox", vec![]).await.unwrap().len(), 2);
}
