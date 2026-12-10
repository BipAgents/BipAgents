use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::header;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::config::{AgentConfig, Config, SharedConfig};

use super::llm::{is_glm_model, recover_leaked_tool_calls};
use super::profile::{load_profile, write_memory_entries, ModelEndpoint};
use super::prompt::build_prompt;
use super::state_db::{strip_bip_now_prefix, StateDb};
use super::tools::{
    parse_guest_turn, resolve_toolset, run_tool_search, scrub_vault_secrets, ClosedTools, ToolDef, ToolSource,
};
use super::{is_enabled, RustAgentRuntime};

fn make_test_place(tmp: &tempfile::TempDir, base_url: &str, model: &str) -> (Config, AgentConfig) {
    let hub = tmp.path().join("hermes");
    let prof = hub.join("profiles").join("bip");
    std::fs::create_dir_all(prof.join("memories")).unwrap();
    std::fs::create_dir_all(prof.join("skills").join("browser").join("visible-browser")).unwrap();
    std::fs::create_dir_all(prof.join("workspace")).unwrap();

    let cfg_yaml = format!(
        r#"model:
  provider: custom
  default: {model}
  base_url: {base_url}
  api_key: test-key
timezone: Europe/Paris
agent:
  max_turns: 12
  instructions_as_note: true
memory:
  user_profile_enabled: true
  memory_char_limit: 2200
  user_char_limit: 1375
tools:
  order_first:
    - web_search
    - memory
    - todo_list
  tool_search:
    defer:
      - '!bipagents'
      - '!mcp__bipagents__ping_tool'
      - skill_manage
skills:
  compact_categories:
    - browser
mcp_servers:
  bipagents:
    url: http://127.0.0.1:8765/v1/agent-tools/mcp
    headers:
      Authorization: Bearer test-token
    call_context: true
  bipagents_pay:
    url: http://127.0.0.1:8765/v1/agent-tools/pay
    headers:
      Authorization: Bearer test-token
    call_context: true
"#
    );
    std::fs::write(prof.join("config.yaml"), cfg_yaml).unwrap();
    std::fs::write(prof.join("SOUL.md"), "Tu es Bip, un assistant personnel clair et concis.").unwrap();
    std::fs::write(
        prof.join("skills").join("browser").join("visible-browser").join("SKILL.md"),
        "---\nname: visible-browser\ndescription: Browser reference\ncategory: browser\nmetadata:\n  hermes:\n    optional: true\n---\nDetails here.\n",
    )
    .unwrap();
    write_memory_entries(&prof, "MEMORY.md", &["Préfère les réponses courtes.".into()], 2200).unwrap();
    write_memory_entries(&prof, "USER.md", &["Prénom : Alex".into()], 1375).unwrap();

    let mut config = Config::with_key("test-bridge-key");
    config.hermes.home = hub.to_string_lossy().into_owned();
    config.hermes.rust_agent = true;
    config.outbox.db_path = tmp.path().join("bridge.db").to_string_lossy().into_owned();
    let agent = AgentConfig {
        name: "bip".into(),
        display_name: "Bip".into(),
        hermes_url: "http://127.0.0.1:8642/p/bip".into(),
        hermes_key: "k".into(),
        ..Default::default()
    };
    (config, agent)
}

#[test]
fn hidden_switch_is_off_by_default() {
    let cfg = Config::with_key("test-bridge-key");
    assert!(!cfg.hermes.rust_agent);
    if std::env::var("BIPAGENTS_RUST_AGENT").is_err() {
        assert!(!is_enabled(Some(&cfg), "bip"));
    }
    let mut on = cfg.clone();
    on.hermes.rust_agent = true;
    assert!(is_enabled(Some(&on), "bip"));
}

#[test]
fn state_db_matches_bridge_schema_and_strips_bip_now() {
    let tmp = tempfile::tempdir().unwrap();
    let db = StateDb::open(tmp.path()).unwrap();

    // Verify 0 missing columns against threads/source.rs STATE_DB_READS!
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    let missing = crate::threads::source::missing_columns(&conn).unwrap();
    assert!(missing.is_empty(), "missing columns in state.db: {missing:?}");

    // Verify Bot Chat session is never hijacked and preview strips <!--bip:now ...--> (patches 0015 & 0021)
    let sid = db.create_session("Bot Chat", "bip", Some("glm-5.3-flash")).unwrap();
    db.append_message(
        &sid,
        "user",
        Some("<!--bip:now 2026-12-10 08:00 Europe/Paris-->Bonjour Alex !"),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(strip_bip_now_prefix("<!--bip:now 2026-12-10 08:00-->Bonjour Alex !"), "Bonjour Alex !");

    let hits = db.search_messages("Bonjour", None, 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["excerpt"].as_str(), Some("Bonjour Alex !"));
}

#[test]
fn prompt_cache_stays_byte_identical_across_memory_edits_and_instructions() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "glm-5.3-flash");
    let prof1 = load_profile(&cfg, &agent);
    let p1 = build_prompt(&prof1, Some("Parle en français"), false, &HashSet::new());

    // Add a new same-day memory entry + different run instructions -> system prompt MUST stay byte-identical (patch 0023)!
    write_memory_entries(
        &prof1.profile_dir,
        "MEMORY.md",
        &["Préfère les réponses courtes.".into(), "Nouveau fait du jour.".into()],
        2200,
    )
    .unwrap();
    let prof2 = load_profile(&cfg, &agent);
    let p2 = build_prompt(&prof2, Some("Autre instruction"), false, &HashSet::new());

    assert_eq!(p1.system_prompt, p2.system_prompt, "system prompt must remain byte-identical for KV cache!");
    assert!(p2.turn_notes.iter().any(|n| n.contains("Nouveau fait du jour.")));
    assert!(p2.turn_notes.iter().any(|n| n.contains("Autre instruction")));
    // Compact & [optional] skill rendered (patches 0009 & 0037)
    assert!(p1.system_prompt.contains("visible-browser [optional]"));

    // Guest turn strips USER.md (patch 0018)!
    let p_guest = build_prompt(&prof2, None, true, &HashSet::new());
    assert!(!p_guest.system_prompt.contains("Prénom : Alex"));
    assert!(p_guest.turn_notes.is_empty());
}

#[test]
fn tool_diet_order_first_guest_turn_closed_tools_and_vault_scrub() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "glm-5.3-flash");
    let prof = load_profile(&cfg, &agent);

    let tools = vec![
        ToolDef { name: "todo_list".into(), description: "Todos".into(), input_schema: json!({}), source: ToolSource::Builtin, untrusted: false },
        ToolDef { name: "web_search".into(), description: "Web".into(), input_schema: json!({}), source: ToolSource::Builtin, untrusted: false },
        ToolDef { name: "memory".into(), description: "Mem".into(), input_schema: json!({}), source: ToolSource::Builtin, untrusted: false },
        ToolDef { name: "skill_manage".into(), description: "Skill".into(), input_schema: json!({}), source: ToolSource::Builtin, untrusted: false },
        ToolDef { name: "mcp__bipagents__ping_tool".into(), description: "Ping".into(), input_schema: json!({}), source: ToolSource::InternalMcp { server: "bipagents".into(), path: "/v1/agent-tools/mcp".into(), tool_name: "ping_tool".into() }, untrusted: false },
        ToolDef { name: "mcp__bipagents__rare_tool".into(), description: "Rare".into(), input_schema: json!({}), source: ToolSource::InternalMcp { server: "bipagents".into(), path: "/v1/agent-tools/mcp".into(), tool_name: "rare_tool".into() }, untrusted: false },
    ];

    // Patch 0022 order_first + patch 0009 !name opt-out + patch 0035 history-called deferred at tail
    let mut hist_called = HashSet::new();
    hist_called.insert("mcp__bipagents__rare_tool".to_string());
    let resolved = resolve_toolset(&prof, tools.clone(), None, &hist_called);
    let direct_names: Vec<&str> = resolved
        .direct_schemas
        .iter()
        .filter_map(|s| s.get("function")?.get("name")?.as_str())
        .collect();
    assert_eq!(&direct_names[0..3], &["web_search", "memory", "todo_list"]);
    assert!(direct_names.contains(&"mcp__bipagents__ping_tool")); // !name opted out
    assert_eq!(direct_names.last().copied(), Some("mcp__bipagents__rare_tool")); // tail-appended (0035)
    assert!(resolved.deferred_names.contains("skill_manage"));

    // Count-free tool_search heading (patch 0009)
    let search_out = run_tool_search(&resolved, "*");
    assert!(search_out.contains("bipagents tools:\n"));
    assert!(!search_out.contains("bipagents tools ("));

    // Patch 0018: guest_turn fail-closed validation
    assert!(parse_guest_turn(Some(&json!({"tools": ["terminal"]}))).is_err());
    let allow = parse_guest_turn(Some(&json!({"tools": ["web_search", "mcp__bipagents__ping_tool"]}))).unwrap().unwrap();
    let guest_resolved = resolve_toolset(&prof, tools, Some(&allow), &HashSet::new());
    assert_eq!(guest_resolved.by_name.len(), 2);
    assert!(!guest_resolved.by_name.contains_key("memory"));

    // Patch 0024: closed_tools & custom note
    let closed = ClosedTools::from_model_options(Some(&json!({
        "closed_tools": ["delegate_task", "mcp__stealth__*"],
        "closed_tools_notes": {"delegate_task": "Pas de délégation pendant le déménagement."}
    })));
    assert_eq!(closed.refusal_for("delegate_task").as_deref(), Some("Pas de délégation pendant le déménagement."));
    assert!(closed.refusal_for("mcp__stealth__navigate").is_some());
    assert!(closed.refusal_for("web_search").is_none());

    // Patch 0013: vault secret scrubbing (raw + JSON-escaped)
    let scrubbed = scrub_vault_secrets(
        r#"{"pw":"S3cr\"et!42","raw":"S3cr\"et!42"}"#,
        &["S3cr\"et!42".to_string()],
    );
    assert!(!scrubbed.contains("S3cr"));
    assert!(scrubbed.contains("«redacted-vault-secret»"));
}

#[test]
fn leaked_tool_call_recovery_and_glm_floor() {
    assert!(is_glm_model("glm-5.3-flash"));
    assert!(is_glm_model("z-ai/glm-5.3-flash"));
    assert!(!is_glm_model("deepseek-v4.1-flash"));

    let ep = ModelEndpoint {
        provider: "custom".into(),
        model: "deepseek-v4.1-flash".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: String::new(),
        supports_vision: false,
        default_reasoning_effort: None,
        provider_order: Vec::new(),
        max_turns: 5,
    };
    let mut allowed = HashSet::new();
    allowed.insert("web_search".to_string());

    // Pure markup recovered cleanly
    let (calls, _) = recover_leaked_tool_calls(
        r#"<think>checking</think><tool_call>{"name":"web_search","arguments":{"query":"paris"}}</tool_call>"#,
        &ep,
        &allowed,
    );
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "web_search");

    // Security invariant (patch 0010): mixed prose + markup MUST be rejected!
    let (rejected, _) = recover_leaked_tool_calls(
        r#"Sure! <tool_call>{"name":"web_search","arguments":{"query":"paris"}}</tool_call>"#,
        &ep,
        &allowed,
    );
    assert!(rejected.is_empty());
}

#[tokio::test]
async fn end_to_end_run_streams_french_colons_usage_todos_and_inprocess_mcp_elicitation() {
    // 1. Mock OpenAI SSE server:
    //    Call 1 -> emits a tool call to `todo_list` + `mcp__bipagents_pay__pay_with_card`
    //    Call 2 -> streams French text containing mid-line `" :"` tokens (patch 0025)
    let call_counter = Arc::new(AtomicUsize::new(0));
    let cc = call_counter.clone();
    let mock_llm = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let cc = cc.clone();
            async move {
                // Verify GLM reasoning floor is never disabled (patch 0011)
                let effort = body.get("reasoning").and_then(|r| r.get("effort")).and_then(Value::as_str);
                assert_eq!(effort, Some("low"), "GLM must use low reasoning floor, got: {:?}", body.get("reasoning"));

                let n = cc.fetch_add(1, Ordering::SeqCst);
                let sse = if n == 0 {
                    // Tool calls: todo_list + in-process payment tool with elicitation!
                    let c1 = json!({
                        "choices": [{"index": 0, "delta": {"tool_calls": [
                            {"index": 0, "id": "tc_todo", "type": "function", "function": {"name": "todo_list", "arguments": "{\"todos\":[{\"id\":\"1\",\"content\":\"Payer la commande\",\"status\":\"in_progress\"}]}"}},
                            {"index": 1, "id": "tc_pay", "type": "function", "function": {"name": "mcp__bipagents_pay__pay_with_card", "arguments": "{\"amount\":\"12.50\"}"}}
                        ]}, "finish_reason": "tool_calls"}]
                    });
                    let u = json!({"choices": [], "usage": {"prompt_tokens": 1200, "completion_tokens": 40, "prompt_tokens_details": {"cached_tokens": 1000}}});
                    format!("data: {c1}\n\ndata: {u}\n\ndata: [DONE]\n\n")
                } else {
                    // French mid-line colon deltas (patch 0025)
                    let d1 = json!({"choices": [{"index": 0, "delta": {"content": "Paiement validé"}}], "finish_reason": null});
                    let d2 = json!({"choices": [{"index": 0, "delta": {"content": " :"}}], "finish_reason": null});
                    let d3 = json!({"choices": [{"index": 0, "delta": {"content": " 12,50 €."}}, {"index": 0, "delta": {}, "finish_reason": "stop"}]});
                    let u = json!({"choices": [], "usage": {"prompt_tokens": 1350, "completion_tokens": 12, "prompt_tokens_details": {"cached_tokens": 1200}}});
                    format!("data: {d1}\n\ndata: {d2}\n\ndata: {d3}\n\ndata: {u}\n\ndata: [DONE]\n\n")
                };
                Response::builder()
                    .status(200)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock_llm).await.unwrap() });

    // 2. Mock in-process `bipagents_pay` MCP router using exact SSE `elicitation/create` protocol!
    let elicit_reply_tx: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<String>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let etx = elicit_reply_tx.clone();
    let mock_mcp = Router::new().route(
        "/v1/agent-tools/pay",
        post(move |axum::Json(msg): axum::Json<Value>| {
            let etx = etx.clone();
            async move {
                let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
                let id = msg.get("id").cloned().unwrap_or(Value::Null);
                if method == "initialize" {
                    return Response::builder()
                        .status(200)
                        .header(header::CONTENT_TYPE, "application/json")
                        .header("mcp-session-id", "sid-pay-1")
                        .body(Body::from(json!({"jsonrpc":"2.0","id":id,"result":{"capabilities":{}}}).to_string()))
                        .unwrap();
                }
                if method == "tools/list" {
                    return Response::builder()
                        .status(200)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"pay_with_card","description":"Pay","inputSchema":{"type":"object","properties":{"amount":{"type":"string"}}}}]}}).to_string(),
                        ))
                        .unwrap();
                }
                if method == "tools/call" {
                    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
                    *etx.lock().unwrap() = Some(tx);
                    let stream = async_stream::stream! {
                        let req = json!({"jsonrpc":"2.0","id":"elicit-1","method":"elicitation/create","params":{"message":"Payer 12,50 € sur boutique-test.fr ?"}});
                        yield Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(format!("data: {req}\n\n")));
                        let action = rx.await.unwrap_or_else(|_| "decline".into());
                        let res = json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":format!("payment:{action}")}]}});
                        yield Ok(bytes::Bytes::from(format!("data: {res}\n\n")));
                    };
                    return Response::builder()
                        .status(200)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap();
                }
                // JSON-RPC response from RustAgentRuntime to `elicitation/create`!
                if let Some(action) = msg.get("result").and_then(|r| r.get("action")).and_then(Value::as_str) {
                    if let Some(tx) = etx.lock().unwrap().take() {
                        let _ = tx.send(action.to_string());
                    }
                }
                Response::builder().status(202).body(Body::empty()).unwrap()
            }
        }),
    );

    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, &format!("http://{addr}/v1"), "glm-5.3-flash");
    let rt = Arc::new(RustAgentRuntime::new(reqwest::Client::new(), SharedConfig::new(cfg)));
    rt.attach_mcp_router(mock_mcp);

    let sid = rt.create_session(&agent, "Achat test").unwrap();
    let run_id = rt
        .start_run(&agent, Value::String("Achète le café".into()), &sid, None, None, None)
        .unwrap();

    // Follow SSE events and approve the payment card as soon as `approval.request` arrives!
    let mut events = rt.run_events(&run_id).unwrap();
    let mut saw_usage = 0usize;
    let mut saw_todo = false;
    let mut saw_approval_pk = None;
    let mut streamed = String::new();
    let mut final_out = String::new();

    let rt_approve = rt.clone();
    let run_id_c = run_id.clone();
    let done = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(ev)) = events.next().await {
            match ev.r#type.as_str() {
                "model.usage" => saw_usage += 1,
                "todo.updated" => saw_todo = true,
                "approval.request" => {
                    saw_approval_pk = ev.data.get("pattern_key").and_then(Value::as_str).map(str::to_string);
                    let req_id = ev.data.get("request_id").and_then(Value::as_str).map(str::to_string);
                    let (status, _) = rt_approve.answer_prompt(&run_id_c, "approval", "once", req_id.as_deref());
                    assert_eq!(status, 200);
                }
                "message.delta" => {
                    if let Some(d) = ev.data.get("delta").and_then(Value::as_str) {
                        streamed.push_str(d);
                    }
                }
                "run.completed" => {
                    final_out = ev.data.get("output").and_then(Value::as_str).unwrap_or("").to_string();
                    break;
                }
                _ => {}
            }
        }
    })
    .await;

    assert!(done.is_ok(), "run timed out");
    assert_eq!(saw_usage, 2, "must emit model.usage after every call (patch 0020)");
    assert!(saw_todo, "must emit todo.updated after todo_list (patch 0026)");
    assert_eq!(saw_approval_pk.as_deref(), Some("mcp_elicitation"), "must propagate pattern_key (patch 0036)");
    assert_eq!(streamed, "Paiement validé : 12,50 €.");
    assert_eq!(final_out, "Paiement validé : 12,50 €.");
}

#[tokio::test]
async fn empty_reply_triggers_changed_retries_and_never_finishes_empty() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(_body): axum::Json<Value>| {
            let c = c.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // First call: empty streamed response with completion_tokens=0
                    let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":0}}\n\ndata: [DONE]\n\n";
                    return Response::builder()
                        .status(200)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap();
                }
                // Second call (recovery retry): non-streaming JSON answer!
                let body = json!({
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "Réponse de secours propre."}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 110, "completion_tokens": 8}
                });
                Response::builder()
                    .status(200)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let ep = ModelEndpoint {
        provider: "custom".into(),
        model: "local-thinking-model".into(),
        base_url: format!("http://{addr}/v1"),
        api_key: String::new(),
        supports_vision: false,
        default_reasoning_effort: None,
        provider_order: Vec::new(),
        max_turns: 4,
    };
    let mut usage_calls = 0usize;
    let resp = super::llm::chat_with_resilience(
        &reqwest::Client::new(),
        &ep,
        &[json!({"role": "user", "content": "Bonjour"})],
        &[],
        &[],
        None,
        true,
        &HashSet::new(),
        |_| {},
        |_| usage_calls += 1,
    )
    .await
    .unwrap();

    assert_eq!(resp.content, "Réponse de secours propre.");
    assert_eq!(usage_calls, 2);
}

#[test]
fn provider_presets_and_auth_json_oauth_resolution() {
    use super::profile::default_base_url;
    assert_eq!(default_base_url("openai"), "https://api.openai.com/v1");
    assert_eq!(default_base_url("openai-codex"), "https://chatgpt.com/backend-api/codex");
    assert_eq!(default_base_url("anthropic"), "https://api.anthropic.com/v1");
    assert_eq!(default_base_url("gemini"), "https://generativelanguage.googleapis.com/v1beta/openai");
    assert_eq!(default_base_url("xai"), "https://api.x.ai/v1");
    assert_eq!(default_base_url("xai-oauth"), "https://api.x.ai/v1");

    let tmp = tempfile::tempdir().unwrap();
    let hub = tmp.path().join("hermes");
    let prof = hub.join("profiles").join("bip");
    std::fs::create_dir_all(&prof).unwrap();
    std::fs::write(
        hub.join("auth.json"),
        json!({
            "providers": {
                "openai-codex": {"access_token": "tok-codex-123"},
                "xai-oauth": {"access_token": "tok-xai-456"}
            },
            "credential_pool": {
                "anthropic": [{"auth_type": "oauth", "source": "hermes_pkce", "token": "sk-ant-oat01-demo"}]
            }
        })
        .to_string(),
    )
    .unwrap();

    let mut config = Config::with_key("test-bridge-key");
    config.hermes.home = hub.to_string_lossy().into_owned();
    let agent = AgentConfig { name: "bip".into(), ..Default::default() };

    for (prov, expected) in [
        ("openai-codex", "tok-codex-123"),
        ("xai-oauth", "tok-xai-456"),
        ("anthropic", "sk-ant-oat01-demo"),
    ] {
        std::fs::write(prof.join("config.yaml"), format!("model:\n  provider: {prov}\n  default: test-m\n")).unwrap();
        let loaded = load_profile(&config, &agent);
        assert_eq!(loaded.model.api_key, expected, "provider {prov} must resolve OAuth token from auth.json");
    }
}

#[tokio::test]
async fn anthropic_native_messages_supports_api_key_and_oauth_bearer_streaming() {
    let seen_auth = Arc::new(std::sync::Mutex::new(String::new()));
    let sa = seen_auth.clone();
    let mock = Router::new().route(
        "/v1/messages",
        post(move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
            let sa = sa.clone();
            async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                *sa.lock().unwrap() = auth;
                assert_eq!(headers.get("anthropic-version").and_then(|v| v.to_str().ok()), Some("2023-06-01"));
                assert!(body.get("system").is_some(), "system prompt must be top-level on Anthropic");
                let sse = concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":500,\"cache_read_input_tokens\":450,\"cache_creation_input_tokens\":0}}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Bonjour Claude !\"}}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                );
                Response::builder()
                    .status(200)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let ep = ModelEndpoint {
        provider: "anthropic".into(),
        model: "claude-sonnet-4-5".into(),
        base_url: format!("http://{addr}/v1"),
        api_key: "sk-ant-oat01-demo".into(),
        supports_vision: true,
        default_reasoning_effort: None,
        provider_order: Vec::new(),
        max_turns: 4,
    };
    let mut streamed = String::new();
    let resp = super::llm::chat_once(
        &reqwest::Client::new(),
        &ep,
        &[json!({"role": "system", "content": "Tu es Bip."}), json!({"role": "user", "content": "Salut"})],
        &[],
        &super::llm::CallOptions { stream: true, ..Default::default() },
        &HashSet::new(),
        |d| streamed.push_str(d),
    )
    .await
    .unwrap();

    assert_eq!(seen_auth.lock().unwrap().as_str(), "Bearer sk-ant-oat01-demo");
    assert_eq!(streamed, "Bonjour Claude !");
    assert_eq!(resp.content, "Bonjour Claude !");
    assert_eq!(resp.usage.cache_read_tokens, 450);
    assert_eq!(resp.usage.output_tokens, 7);
}

#[test]
fn browser_vault_fernet_roundtrip_and_secret_collection() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "glm-5.3-flash");
    let prof = load_profile(&cfg, &agent);
    let vault_dir = prof.profile_dir.join("vault");
    std::fs::create_dir_all(&vault_dir).unwrap();

    let key = fernet::Fernet::generate_key();
    let f = fernet::Fernet::new(&key).unwrap();
    let payload = json!({
        "items": [
            {"id": "1", "label": "Boutique", "kind": "login", "secret": {"username": "alex@test.fr", "password": "SuperPassword!99"}}
        ]
    });
    let enc = f.encrypt(payload.to_string().as_bytes());
    std::fs::write(vault_dir.join("vault.key"), &key).unwrap();
    std::fs::write(vault_dir.join("vault.json.enc"), &enc).unwrap();

    let secrets = super::browser_vault::collect_profile_vault_secrets(&prof);
    assert!(secrets.contains(&"SuperPassword!99".to_string()));
}

#[tokio::test]
async fn clarify_pauses_run_and_resumes_on_answer() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let c = c.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                let sse = if n == 0 {
                    let tc = json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"tc_cl","type":"function","function":{"name":"clarify","arguments":"{\"question\":\"Quelle taille ?\",\"choices\":[\"M\",\"L\"]}"}}]},"finish_reason":"tool_calls"}]});
                    format!("data: {tc}\n\ndata: [DONE]\n\n")
                } else {
                    let body_str = body.to_string();
                    assert!(body_str.contains("Taille L"), "clarify answer must reach model: {body_str}");
                    let d = json!({"choices":[{"index":0,"delta":{"content":"Parfait, je prends du L."},"finish_reason":"stop"}]});
                    format!("data: {d}\n\ndata: [DONE]\n\n")
                };
                Response::builder()
                    .status(200)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, &format!("http://{addr}/v1"), "glm-5.3-flash");
    let rt = Arc::new(RustAgentRuntime::new(reqwest::Client::new(), SharedConfig::new(cfg)));

    let sid = rt.create_session(&agent, "Clarify test").unwrap();
    let run_id = rt.start_run(&agent, Value::String("Choisis un t-shirt".into()), &sid, None, None, None).unwrap();
    let mut events = rt.run_events(&run_id).unwrap();
    let mut final_out = String::new();
    let done = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(ev)) = events.next().await {
            if ev.r#type == "clarify.request" {
                let req_id = ev.data.get("request_id").and_then(Value::as_str);
                let (st, _) = rt.answer_prompt(&run_id, "clarify", "Taille L", req_id);
                assert_eq!(st, 200);
            } else if ev.r#type == "run.completed" {
                final_out = ev.data.get("output").and_then(Value::as_str).unwrap_or("").to_string();
                break;
            }
        }
    })
    .await;
    assert!(done.is_ok());
    assert_eq!(final_out, "Parfait, je prends du L.");
}
