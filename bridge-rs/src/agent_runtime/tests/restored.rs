//! Hermes patches of ours lost in part on the way to the Rust engine (30/12), each on the wire of the provider it was for.
use super::*;

/// One streamed call to `provider` at `path`, answered with `frames`: what came of it, and the body it sent.
async fn called(provider: &str, path: &str, frames: &str, messages: &[Value]) -> (Result<super::super::llm::LlmResponse, String>, Value) {
    let seen = Arc::new(Mutex::new(Value::Null));
    let (log, frames) = (seen.clone(), frames.to_owned());
    let app = Router::new().route(path, post(move |axum::Json(body): axum::Json<Value>| {
        *log.lock().unwrap() = body;
        async move { ([(header::CONTENT_TYPE, "text/event-stream")], frames) }
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}{}", socket.local_addr().unwrap(), path.rsplit_once('/').unwrap().0);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, &base, "a-model");
    let endpoint = ModelEndpoint { provider: provider.into(), ..load_profile(&cfg, &agent).model };
    let opts = super::super::llm::CallOptions { stream: true, ..Default::default() };
    let said = super::super::llm::chat_once(&reqwest::Client::new(), &endpoint, messages, &[], &opts, &HashSet::new(), |_| {}).await;
    server.abort();
    let body = seen.lock().unwrap().clone();
    (said, body)
}

const CLAUDE: (&str, &str) = ("anthropic", "/v1/messages");
const CHATGPT: (&str, &str) = ("openai-codex", "/codex/responses");

fn claude(text: &str, stop: &str) -> String {
    let delta = json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}});
    let end = json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 7}});
    format!("data: {delta}\n\ndata: {end}\n\ndata: {{\"type\":\"message_stop\"}}\n\n")
}

#[tokio::test]
async fn a_photo_goes_to_claude_and_chatgpt_in_their_own_form() {
    let messages = [json!({"role": "user", "content": [
        {"type": "text", "text": "Que vois-tu ?"}, {"type": "text", "text": ""},
        {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,QUJD"}},
        {"type": "image_url", "image_url": {"url": "https://example.org/a.png"}}]}),
        json!({"role": "user", "content": [{"type": "text", "text": "Et"}, {"type": "text", "text": "là ?"}]})];
    let (said, body) = called(CLAUDE.0, CLAUDE.1, &claude("Un chat.", "end_turn"), &messages).await;
    assert_eq!(said.unwrap().content, "Un chat.");
    assert_eq!(body["messages"][0]["content"], json!([
        {"type": "text", "text": "Que vois-tu ?"},
        {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "QUJD"}},
        {"type": "image", "source": {"type": "url", "url": "https://example.org/a.png"}}]));
    assert_eq!(body["messages"][1]["content"], "Et\nlà ?");
    let done = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Un chat.\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\n";
    let (said, body) = called(CHATGPT.0, CHATGPT.1, done, &messages).await;
    assert_eq!(said.unwrap().content, "Un chat.");
    assert_eq!(body["input"][0]["content"], json!([
        {"type": "input_text", "text": "Que vois-tu ?"},
        {"type": "input_image", "image_url": "data:image/jpeg;base64,QUJD"},
        {"type": "input_image", "image_url": "https://example.org/a.png"}]));
    assert_eq!(body["input"][1]["content"], json!([{"type": "input_text", "text": "Et\nlà ?"}]));
}

/// An agent on a model that says (`Some`) or not (`None`) whether it sees; a model that does not see refuses photos.
async fn with_vision(vision: Option<bool>) -> (Vec<String>, String) {
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let log = bodies.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
        let blind = body["messages"].to_string().contains("image_url") && vision == Some(false);
        log.lock().unwrap().push(body["messages"].clone());
        async move {
            let frame = json!({"choices": [{"index": 0, "delta": {"content": "Vu."}, "finish_reason": "stop"}]});
            Response::builder().status(if blind { 400 } else { 200 }).header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(format!("data: {frame}\n\ndata: [DONE]\n\n"))).unwrap()
        }
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, &url, "test-model");
    let settings = load_profile(&cfg, &agent).profile_dir.join("config.yaml");
    if let Some(sees) = vision {
        let text = std::fs::read_to_string(&settings).unwrap();
        std::fs::write(&settings, text.replacen("  provider: custom\n", &format!("  provider: custom\n  supports_vision: {sees}\n"), 1)).unwrap();
    }
    let runtime = Arc::new(RustAgentRuntime::new(reqwest::Client::new(), SharedConfig::new(cfg)));
    let photo = json!([{"role": "user", "content": [{"type": "text", "text": "Que vois-tu ?"},
        {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,QUJD"}}]}]);
    let mut ended = Vec::new();
    for input in [photo, json!("Laisse tomber, quel temps fait-il ?")] {
        let run = runtime.start_run(&agent, input, "sess_photo", None, None, None).unwrap();
        let mut events = runtime.run_events(&run).unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(Ok(event)) = events.next().await {
                if crate::hermes::is_terminal(&event.r#type) {
                    return ended.push(event.r#type);
                }
            }
        }).await.unwrap();
    }
    server.abort();
    let last = bodies.lock().unwrap().last().unwrap().to_string();
    (ended, last)
}

#[tokio::test]
async fn a_photo_never_blocks_the_conversation_of_a_model_that_does_not_see() {
    let done = ["run.completed", "run.completed"];
    let (ended, sent) = with_vision(Some(false)).await;
    assert_eq!(ended, done);
    assert!(!sent.contains("QUJD") && sent.contains("can't see images") && sent.contains("Que vois-tu ?"), "{sent}");
    for vision in [None, Some(true)] {   // nobody said it does not see: sent, as before
        let (ended, sent) = with_vision(vision).await;
        assert_eq!(ended, done);
        assert!(sent.contains("QUJD") && !sent.contains("can't see images"), "{sent}");
    }
}

fn chatgpt(text: &str, end: Value) -> String {
    let delta = json!({"type": "response.output_text.delta", "delta": text});
    let words = if text.is_empty() { String::new() } else { format!("data: {delta}\n\n") };
    format!("{words}data: {end}\n\n")
}

#[tokio::test]
async fn a_message_refused_by_claude_is_read_as_refused() {
    let asked = [json!({"role": "user", "content": "Bonjour"})];
    let (said, _) = called(CLAUDE.0, CLAUDE.1, &claude("", "refusal"), &asked).await;
    assert!(said.unwrap().content_filtered);
    let (said, _) = called(CLAUDE.0, CLAUDE.1, &claude("Bonjour.", "end_turn"), &asked).await;
    assert!(!said.unwrap().content_filtered);
}

#[tokio::test]
async fn an_answer_chatgpt_refused_cut_or_lost_is_read_so() {
    let asked = [json!({"role": "user", "content": "Bonjour"})];
    let stopped = |reason: &str| json!({"type": "response.incomplete", "response": {"status": "incomplete",
        "incomplete_details": {"reason": reason}, "usage": {"input_tokens": 30, "output_tokens": 5}}});
    let (said, _) = called(CHATGPT.0, CHATGPT.1, &chatgpt("", stopped("content_filter")), &asked).await;
    let said = said.unwrap();
    assert!(said.content_filtered && said.usage.input_tokens == 30);
    // cut by the length: not a refusal, and not a whole answer
    let (said, _) = called(CHATGPT.0, CHATGPT.1, &chatgpt("Voici la", stopped("max_output_tokens")), &asked).await;
    let said = said.unwrap();
    assert!(!said.content_filtered && said.cut_short(), "{said:?}");
    let failed = json!({"type": "response.failed", "response": {"status": "failed", "error": {"code": "invalid_prompt", "message": "No."}}});
    let (said, _) = called(CHATGPT.0, CHATGPT.1, &chatgpt("Voici la", failed), &asked).await;
    assert!(said.as_ref().is_err_and(|e| e.contains("invalid_prompt")), "{said:?}");
}

#[tokio::test]
async fn a_conversation_goes_on_after_a_message_claude_refused() {
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let log = bodies.clone();
    let app = Router::new().route("/v1/messages", post(move |axum::Json(body): axum::Json<Value>| {
        let held = body["messages"].to_string().contains("REFUSE-MOI");
        log.lock().unwrap().push(body);
        async move {
            Response::builder().status(if held { 400 } else { 200 }).header(header::CONTENT_TYPE, "text/event-stream").body(Body::from(if held {
                json!({"type": "error", "error": {"type": "invalid_request_error", "message": "Output blocked by content filtering policy"}}).to_string()
            } else { claude("Il fait beau.", "end_turn") })).unwrap()
        }
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, &url, "claude-test");
    let settings = load_profile(&cfg, &agent).profile_dir.join("config.yaml");
    std::fs::write(&settings, std::fs::read_to_string(&settings).unwrap().replacen("provider: custom", "provider: anthropic", 1)).unwrap();
    let runtime = Arc::new(RustAgentRuntime::new(reqwest::Client::new(), SharedConfig::new(cfg)));
    let mut said = Vec::new();
    for words in ["REFUSE-MOI", "Quel temps fait-il ?"] {
        let run = runtime.start_run(&agent, json!(words), "sess_refused", None, None, None).unwrap();
        let mut events = runtime.run_events(&run).unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(Ok(event)) = events.next().await {
                if crate::hermes::is_terminal(&event.r#type) {
                    return said.push((event.r#type.clone(), event.data["output"].as_str().unwrap_or_default().to_owned()));
                }
            }
        }).await.unwrap();
    }
    server.abort();
    assert_eq!(said[0], ("run.completed".into(), "Ce message a été refusé par le filtre de sécurité du modèle.".into()));
    assert_eq!(said[1], ("run.completed".into(), "Il fait beau.".into()));
}

/// An agent whose sandbox is a script answering as Podman does: each command ends with 137, `oom` is the container's
/// count of processes killed for memory. What the agent reads, what the engine was asked.
#[cfg(unix)]
async fn killed_with_137(oom: &str) -> (String, String) {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "test-model");
    let mut p = load_profile(&cfg, &agent);
    let (engine, log) = (tmp.path().join("podman"), tmp.path().join("log"));
    std::fs::write(&engine, format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\ncase \"$*\" in\n  'container inspect'*) exit 1;;\n  \
        run*) echo id;;\n  *memory.events*) {oom};;\n  exec*) exit 137;;\nesac\n", log.display())).unwrap();
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o700)).unwrap();
    p.terminal.backend = "podman".into();
    p.terminal.docker_binary = engine.display().to_string();
    let call = json!({"command": "pkill -9 -f serveur"});
    let said = crate::agent_runtime::sandbox_exec::exec_sandboxed_terminal(&cfg, &p, call.as_object().unwrap(), None).await.unwrap();
    (said, std::fs::read_to_string(&log).unwrap())
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_killed_is_out_of_memory_only_when_the_container_says_so() {
    for quiet in ["printf 'oom 0\\noom_kill 0\\noom_group_kill 0\\n'", "exit 1"] {
        let (said, asked) = killed_with_137(quiet).await;
        assert!(said.starts_with("exit_code: 137") && !said.contains("memory"), "{said}");
        assert!(!asked.contains("\nrm -f"), "its sandbox stays: {asked}");
    }
    let (said, asked) = killed_with_137("printf 'oom 2\\noom_kill 1\\n'").await;
    assert!(said.contains("ran out of memory") && asked.contains("\nrm -f"), "{said}\n{asked}");
}

/// The same with a real engine: a command over the sandbox's memory, then one killed by itself.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires rootless Podman and tests/guard/image.sh in an isolated temporary HOME"]
async fn out_of_memory_is_told_apart_from_a_kill_in_a_real_container() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "test-model");
    let mut p = load_profile(&cfg, &agent);
    p.terminal.backend = "podman".into();
    p.terminal.docker_binary = "podman".into();
    p.terminal.docker_image = "localhost/bip-guard:test".into();
    p.terminal.docker_network = Some("none".into());
    p.terminal.docker_memory = Some("96m".into());
    let run = |command: &'static str| {
        let (cfg, p) = (&cfg, &p);
        async move {
            let call = json!({"command": command});
            crate::agent_runtime::sandbox_exec::exec_sandboxed_terminal(cfg, p, call.as_object().unwrap(), None).await.unwrap()
        }
    };
    let heavy = "exec python3 -c 'b = bytearray(400 * 1024 * 1024); print(len(b))'";
    assert!(run("sh -c 'kill -9 $$'").await.starts_with("exit_code: 137\n"));
    assert!(!run("sh -c 'kill -9 $$'").await.contains("memory"));
    let said = run(heavy).await;
    assert!(said.contains("ran out of memory"), "{said}");
    assert!(!run("sh -c 'kill -9 $$'").await.contains("memory"), "a new container counts from zero");
    let _ = crate::agent_runtime::sandbox_exec::remove_container(&p, None).await;
}

#[test]
fn deepseek_v3_s_calls_written_as_text_are_read_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "deepseek-v3");
    let endpoint = load_profile(&cfg, &agent).model;
    let allowed: HashSet<String> = ["web_search".to_owned(), "read_file".to_owned()].into();
    let read = |text: &str| recover_leaked_tool_calls(text, &endpoint, &allowed).0.into_iter()
        .map(|c| (c.name, serde_json::from_str::<Value>(&c.arguments).unwrap())).collect::<Vec<_>>();
    let (one, two) = (json!({"query": "météo {Lyon}"}), json!({"path": "a.txt", "range": {"from": 1}}));
    let wanted = vec![("web_search".to_owned(), one.clone()), ("read_file".to_owned(), two.clone())];
    let v3 = |name: &str, args: &Value| format!("<｜tool▁call▁begin｜>function<｜tool▁sep｜>{name}\n```json\n{args}\n```<｜tool▁call▁end｜>");
    let v31 = |name: &str, args: &Value| format!("<｜tool▁call▁begin｜>{name}<｜tool▁sep｜>{args}<｜tool▁call▁end｜>");
    for calls in [v3("web_search", &one) + "\n" + &v3("read_file", &two), v31("web_search", &one) + &v31("read_file", &two)] {
        assert_eq!(read(&calls), wanted, "{calls}");
        let whole = format!("<｜tool▁calls▁begin｜>{calls}<｜tool▁calls▁end｜>");
        assert_eq!(read(&whole), wanted, "{whole}");
        // words around it: an explanation, never run
        assert!(read(&format!("Voici un exemple : {whole}")).is_empty());
    }
    assert!(read(&format!("<｜tool▁calls▁begin｜>{}<｜tool▁calls▁end｜>", v31("autre_outil", &one))).is_empty());
}
