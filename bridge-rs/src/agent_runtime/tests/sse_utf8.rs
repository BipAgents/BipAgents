use super::*;

const ANSWER: &str = "Ça va frérot, merci ! Et toi ? Prêt pour ta sortie longue de demain ?";

#[tokio::test]
async fn one_live_reply_and_one_history_row_after_local_compaction() {
    let tmp = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let model = Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
        log.lock().unwrap().push(body);
        async move {
            let frame = json!({"choices":[{"delta":{"content":ANSWER}}]});
            let sse = format!("data: {frame}\n\n");
            let chunks = futures::stream::iter(sse.into_bytes().into_iter().map(|b| {
                Ok::<_, std::io::Error>(bytes::Bytes::from(vec![b]))
            }));
            Response::builder().header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(chunks)).unwrap()
        }
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, model).await.unwrap() });

    let (cfg, agent) = make_test_place(&tmp, &url, "mistral");
    let dir = profile::resolve_profile_dir(&cfg, &agent).0;
    let path = dir.join("config.yaml");
    let yaml = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, format!("{yaml}\ncompression:\n  threshold_tokens: 100000\n")).unwrap();
    let db = StateDb::open(&dir).unwrap();
    let sid = db.create_session_for("", "bip", None, false).unwrap();
    db.set_llm_title(&sid, "Running").unwrap();

    // 100 messages x 150 repetitions x 9 Tekken tokens = 135,000 text tokens.
    let text = " Je vais courir demain matin près du canal.".repeat(150);
    for _ in 0..50 {
        for role in ["user", "assistant"] {
            db.append_message(&sid, role, Some(&text), None, None, None, None, None, None, None).unwrap();
        }
    }
    let rt = Arc::new(RustAgentRuntime::new(reqwest::Client::new(), SharedConfig::new(cfg)));
    *rt.test_time.lock().unwrap() = Some("2026-12-19T16:01:00Z".parse().unwrap());
    let mut live = rt.chat_stream_bytes(&agent, &sid, json!({"message":"Ca va sinon frérot ?"})).unwrap();
    let mut spoken = String::new();
    let mut completed = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(chunk) = live.next().await {
            let chunk = chunk.unwrap();
            let (event, data) = std::str::from_utf8(&chunk).unwrap().split_once("\ndata: ").unwrap();
            let data: Value = serde_json::from_str(data).unwrap();
            match event {
                "event: assistant.delta" => spoken.push_str(data["delta"].as_str().unwrap()),
                "event: assistant.completed" => completed.push(data["content"].clone()),
                "event: run.failed" => panic!("{data}"),
                _ => {}
            }
        }
    }).await.unwrap();
    server.abort();
    assert_eq!(spoken, ANSWER);
    assert_eq!(completed, [json!(ANSWER)]);
    let rows = db.session_messages_page(&sid, 0, 200, true).unwrap();
    assert_eq!(rows.iter().filter(|r| r["role"] == "assistant" && r["content"] == ANSWER).count(), 1);
    assert_eq!(rows.iter().filter(|r| r["compacted"] == true).count(), 92);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "no model summary or replay");
    let body = &requests[0];
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 11); // system, summary, eight preserved messages, user
    assert!(messages[1]["content"].as_str().unwrap().starts_with("[Résumé automatique des 92 messages"));
    assert!(messages[2..10].iter().all(|m| m["content"] == text));
    assert!(messages[10].to_string().contains("Ca va sinon frérot ?"));
}
