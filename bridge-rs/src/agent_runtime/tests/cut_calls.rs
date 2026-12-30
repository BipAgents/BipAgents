//! A tool call that arrives cut or malformed: nothing of it runs, the model is asked again, the turn goes on.
use super::*;

const FAILED: &str = "incomplete tool call in model stream";
const USAGE: &str = r#"{"prompt_tokens":100,"completion_tokens":10}"#;

/// One streamed reply: text, then calls as (name, raw arguments).
fn reply(text: &str, calls: &[(&str, &str)], finish: &str) -> String {
    let calls: Vec<_> = calls.iter().enumerate().map(|(i, (name, args))| {
        json!({"index":i,"id":format!("call_{i}"),"type":"function","function":{"name":name,"arguments":args}})
    }).collect();
    let mut delta = json!({"content": text});
    if !calls.is_empty() {
        delta["tool_calls"] = json!(calls);
    }
    let frame = json!({"choices":[{"delta":delta,"finish_reason":finish}]});
    format!("data: {frame}\n\ndata: {{\"choices\":[],\"usage\":{USAGE}}}\n\ndata: [DONE]\n\n")
}

fn write(name: &str) -> String {
    json!({"path": name, "content": "page"}).to_string()
}

struct Turn {
    _tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
    db: StateDb,
    session: String,
    runtime: Arc<RustAgentRuntime>,
    run: String,
    requests: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

struct End {
    status: String,
    shown: String,
    usage: Vec<Value>,
    estimates: usize,
    tools: usize,
}

impl Turn {
    /// `replies` in order; "stall" keeps the request open.
    async fn start(replies: Vec<String>, options: Option<Value>) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let app = Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
            let (log, replies) = (log.clone(), replies.clone());
            async move {
                let n = {
                    let mut log = log.lock().unwrap();
                    log.push(body);
                    log.len() - 1
                };
                let text = replies.get(n).cloned().unwrap_or_else(|| reply("Trop de demandes.", &[], "stop"));
                if text == "stall" {
                    std::future::pending::<()>().await;
                }
                Response::builder().header(header::CONTENT_TYPE, "text/event-stream").body(Body::from(text)).unwrap()
            }
        }));
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, agent) = make_test_place(&tmp, &url, "glm-5.3-flash");
        let dir = profile::resolve_profile_dir(&cfg, &agent).0;
        let settings = dir.join("config.yaml");
        let files = std::fs::read_to_string(&settings).unwrap() + "\nplatform_toolsets:\n  api_server:\n    - file\n    - skills\n";
        std::fs::write(&settings, files).unwrap();
        let db = StateDb::open(&dir).unwrap();
        let session = db.create_session_for("Page", "bip", None, false).unwrap();
        db.set_llm_title(&session, "Page").unwrap();
        let runtime = Arc::new(RustAgentRuntime::new(reqwest::Client::new(), SharedConfig::new(cfg)));
        let run = runtime.start_run(&agent, json!("Fais la page"), &session, None, options, None).unwrap();
        Self { _tmp: tmp, dir, db, session, runtime, run, requests, server }
    }

    async fn end(&self) -> End {
        let mut events = self.runtime.run_events(&self.run).unwrap();
        let mut end = End { status: String::new(), shown: String::new(), usage: vec![], estimates: 0, tools: 0 };
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(Ok(event)) = events.next().await {
                match event.r#type.as_str() {
                    "message.delta" => end.shown.push_str(event.data["delta"].as_str().unwrap()),
                    "model.usage" => end.usage.push(Value::Object(event.data)),
                    "model.interrupted_estimate" => end.estimates += 1,
                    "tool.started" => end.tools += 1,
                    "run.completed" | "run.failed" | "run.cancelled" => {
                        end.status = event.r#type;
                        return;
                    }
                    _ => {}
                }
            }
        }).await.unwrap();
        end
    }

    fn written(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.dir.join("workspace")).unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".html")).collect();
        names.sort();
        names
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    fn replies_kept(&self) -> Vec<String> {
        self.db.session_messages_page(&self.session, 0, 50, true).unwrap().iter()
            .filter(|r| r["role"] == "assistant").map(|r| r["content"].as_str().unwrap_or_default().to_owned()).collect()
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[tokio::test]
async fn a_cut_or_malformed_batch_never_runs_and_is_asked_again() {
    let good = write("a.html");
    for (label, calls, finish) in [
        ("cut arguments", vec![("write_file", r#"{"path":"a.html","content":"pa"#)], "tool_calls"),
        ("cut by the length limit", vec![("write_file", good.as_str())], "length"),
        ("a list", vec![("write_file", r#"["a.html","page"]"#)], "tool_calls"),
        ("a string", vec![("write_file", r#""a.html""#)], "tool_calls"),
        ("no name", vec![("write_file", good.as_str()), ("", "{}")], "tool_calls"),
        ("one bad of two", vec![("write_file", good.as_str()), ("write_file", r#"{"path":"b.html""#)], "tool_calls"),
    ] {
        let turn = Turn::start(vec![reply("", &calls, finish), reply("C'est fait.", &[], "stop")], None).await;
        let end = turn.end().await;
        assert_eq!(end.status, "run.completed", "{label}");
        assert_eq!((end.shown.as_str(), end.tools, end.usage.len()), ("C'est fait.", 0, 2), "{label}");
        assert!(turn.written().is_empty(), "{label}");
        assert_eq!(turn.replies_kept(), ["C'est fait."], "{label}");
    }
}

#[tokio::test]
async fn the_new_try_runs_once_behind_the_same_start_of_prompt() {
    let turn = Turn::start(vec![
        reply("", &[("write_file", r#"{"path":"a.html","#)], "tool_calls"),
        reply("", &[("write_file", &write("a.html"))], "tool_calls"),
        reply("C'est fait.", &[], "stop"),
    ], None).await;
    let end = turn.end().await;
    assert_eq!((end.status.as_str(), end.tools), ("run.completed", 1));
    assert_eq!(turn.written(), ["a.html"]);
    let requests = turn.requests();
    assert_eq!(requests.len(), 3);
    let first = requests[0]["messages"].as_array().unwrap();
    for later in &requests[1..] {
        assert_eq!(later["tools"], requests[0]["tools"]);
        assert_eq!(&later["messages"].as_array().unwrap()[..first.len()], first);
    }
    assert_eq!(requests[1]["messages"].as_array().unwrap().len(), first.len() + 1);
    assert!(!requests[2].to_string().contains("arrived incomplete"), "the request to send it again is not kept");
}

#[tokio::test]
async fn text_already_shown_is_kept_once_and_the_model_knows_its_call_was_cut() {
    let turn = Turn::start(vec![
        reply("Je crée la page.", &[("write_file", r#"{"path":"a.html","#)], "tool_calls"),
        reply("", &[("write_file", &write("a.html"))], "tool_calls"),
        reply("C'est fait.", &[], "stop"),
    ], None).await;
    let end = turn.end().await;
    assert_eq!(end.status, "run.completed");
    assert_eq!(turn.written(), ["a.html"]);
    assert_eq!(end.shown.matches("Je crée la page.").count(), 1);
    assert_eq!(turn.replies_kept(), ["Je crée la page.", "C'est fait."]);
    let again = turn.requests()[1]["messages"].as_array().unwrap().clone();
    let [.., said, note] = again.as_slice() else { panic!() };
    assert_eq!((&said["role"], &said["content"]), (&json!("assistant"), &json!("Je crée la page.")));
    assert!(note["content"].as_str().unwrap().contains("arrived incomplete"));

    // an answer in words after the cut call follows the shown text, live and in the history
    let turn = Turn::start(vec![
        reply("Je crée la page.", &[("write_file", "{")], "tool_calls"),
        reply("Finalement, pas besoin.", &[], "stop"),
    ], None).await;
    let end = turn.end().await;
    assert_eq!(end.shown, "Je crée la page.\n\nFinalement, pas besoin.");
    assert_eq!(turn.replies_kept(), [end.shown]);
}

#[tokio::test]
async fn three_cut_calls_fail_clearly_and_every_one_is_counted() {
    for options in [None, Some(json!({"bip_task": true}))] {
        let bad = reply("", &[("write_file", r#"{"path":"a.html","#)], "tool_calls");
        let turn = Turn::start(vec![bad; 5], options).await;
        let end = turn.end().await;
        assert_eq!(end.status, "run.failed");
        assert_eq!(turn.requests().len(), 3);
        assert_eq!(turn.runtime.get_run(&turn.run).unwrap()["error"], FAILED);
        assert!(turn.written().is_empty());
        // what the money limit follows: each paid request, cumulative
        let paid: Vec<_> = end.usage.iter().map(|u| u["totals"]["input_tokens"].as_i64().unwrap()).collect();
        assert_eq!(paid, [100, 200, 300]);
        assert_eq!(turn.db.get_session(&turn.session).unwrap().unwrap()["api_call_count"], 3);
    }
}

#[tokio::test]
async fn a_cut_call_without_its_count_is_estimated() {
    let cut = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"write_file","arguments":"{\"pa"}}]}}]}"#;
    let turn = Turn::start(vec![format!("{cut}\n\n"), reply("C'est fait.", &[], "stop")], None).await;
    let end = turn.end().await;
    assert_eq!((end.status.as_str(), end.estimates), ("run.completed", 1));
}

#[tokio::test]
async fn a_task_goes_on_after_a_cut_call() {
    let turn = Turn::start(vec![
        reply("", &[("write_file", "{")], "length"),
        reply("", &[("write_file", &write("a.html"))], "tool_calls"),
        reply("C'est fait.", &[], "stop"),
    ], Some(json!({"bip_task": true}))).await;
    assert_eq!(turn.end().await.status, "run.completed");
    assert_eq!(turn.written(), ["a.html"]);
}

#[tokio::test]
async fn stop_during_the_new_try_ends_the_turn_and_keeps_the_shown_text() {
    let turn = Turn::start(vec![
        reply("Je crée la page.", &[("write_file", "{")], "tool_calls"),
        "stall".into(),
    ], None).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while turn.requests().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    turn.runtime.stop_run(&turn.run).unwrap();
    assert_eq!(turn.end().await.status, "run.cancelled");
    assert_eq!(turn.requests().len(), 2);
    assert_eq!(turn.replies_kept(), ["Je crée la page."]);
    assert!(turn.written().is_empty());
}

#[tokio::test]
async fn a_batch_wrapped_in_tool_call_runs_only_with_arguments_as_objects() {
    let batch = json!({"calls":[
        {"name":"write_file","arguments":{"path":"a.html","content":"page"}},
        {"name":"write_file","arguments":"{\"path\":\"b.ht"},
    ]}).to_string();
    let single = json!({"name":"skills_list","arguments":["x"]}).to_string();
    for args in [batch, single] {
        let turn = Turn::start(vec![
            reply("", &[("tool_call", &args)], "tool_calls"), reply("C'est fait.", &[], "stop"),
        ], None).await;
        assert_eq!(turn.end().await.status, "run.completed");
        assert!(turn.written().is_empty());
        let last = turn.requests()[1]["messages"].as_array().unwrap().iter().rev()
            .find(|m| m["role"] == "tool").unwrap()["content"].as_str().unwrap().to_owned();
        assert!(last.starts_with("Retry") && last.contains("object"), "{last}");
    }
}

#[tokio::test]
async fn an_answer_cut_refused_or_lost_never_passes_for_a_whole_one() {
    // words cut by the length limit or a full context: kept, and said to be cut
    for finish in ["length", "model_context_window_exceeded"] {
        let turn = Turn::start(vec![reply("Voici la liste des", &[], finish)], None).await;
        let end = turn.end().await;
        assert_eq!(end.status, "run.completed", "{finish}");
        assert_eq!(end.shown, "Voici la liste des\n\n(Réponse coupée ici.)", "{finish}");
        assert_eq!(turn.replies_kept(), [end.shown], "{finish}");
        assert_eq!(turn.requests().len(), 1, "{finish}");
    }
    // the safety filter, in GLM's word
    let turn = Turn::start(vec![reply("", &[], "sensitive")], None).await;
    assert_eq!(turn.end().await.status, "run.completed");
    assert_eq!((turn.requests().len(), turn.replies_kept()), (1, vec!["Ce message a été refusé par le filtre de sécurité du modèle.".into()]));
    // lost on the provider's side: words already shown are never written twice, nothing shown is asked again
    let shown = r#"data: {"choices":[{"delta":{"content":"Je regarde"}}]}"#;
    let turn = Turn::start(vec![format!("{shown}\n\n{}", reply("", &[], "network_error"))], None).await;
    assert_eq!((turn.end().await.status.as_str(), turn.requests().len()), ("run.failed", 1));
    let turn = Turn::start(vec![reply("", &[], "network_error"), reply("Oui.", &[], "stop")], None).await;
    let end = turn.end().await;
    assert_eq!((end.status.as_str(), end.shown.as_str(), turn.requests().len()), ("run.completed", "Oui.", 2));
    // what ran before the loss stays done once
    let turn = Turn::start(vec![
        reply("", &[("write_file", &write("a.html"))], "tool_calls"), reply("", &[], "network_error"), reply("Fait.", &[], "stop"),
    ], None).await;
    let end = turn.end().await;
    assert_eq!((end.status.as_str(), end.tools, turn.requests().len()), ("run.completed", 1, 3));
}

#[tokio::test]
async fn a_tool_without_parameters_called_with_null_runs_once() {
    let turn = Turn::start(vec![reply("", &[("skills_list", "null")], "tool_calls"), reply("Voilà.", &[], "stop")], None).await;
    let end = turn.end().await;
    assert_eq!((end.status.as_str(), end.tools, turn.requests().len()), ("run.completed", 1, 2));
    let sent = turn.requests()[1]["messages"].as_array().unwrap().iter().find_map(|m| m["tool_calls"][0]["function"]["arguments"].as_str().map(str::to_owned));
    assert_eq!(sent.as_deref(), Some("{}"));
}
