//! Mistral 5 (Nano answers, Flash browses): what its prompt cache needs, what it refuses, and its own API's shapes.
use super::super::{llm::{build_payload, CallOptions}, profile::ModelEndpoint};
use super::*;

const EU: &str = "https://api.eurouter.ai/api/v1";
const DIRECT: &str = "https://api.mistral.ai/v1";

fn endpoint(base: &str, model: &str, level: Option<&str>) -> ModelEndpoint {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, base, model);
    let mut endpoint = profile::load_profile(&cfg, &agent).model;
    endpoint.default_reasoning_effort = level.map(str::to_owned);
    endpoint.provider_order = vec!["entrim".into(), "greenpt".into()];
    endpoint
}

fn thread() -> Vec<Value> {
    vec![
        json!({"role":"system","content":"You are Bip."}),
        json!({"role":"user","content":"Un hôtel à Annecy ?"}),
        json!({"role":"assistant","content":null,"reasoning_content":"private","tool_calls":[
            {"id":"call_0a1b2c3d4e5f0a1b2c3d4e5f0a1b2c3d","type":"function","function":{"name":"web_search","arguments":"{}"}}]}),
        json!({"role":"tool","tool_call_id":"call_0a1b2c3d4e5f0a1b2c3d4e5f0a1b2c3d","name":"web_search","content":"Trois hôtels."}),
        json!({"role":"assistant","content":"Trois hôtels."}),
        json!({"role":"user","content":"Le moins cher ?"}),
    ]
}

fn every_option() -> Vec<CallOptions> {
    let mut all = vec![];
    for reasoning in [None, Some(json!({"enabled":false})), Some(json!({"enabled":true,"effort":"low"})),
                      Some(json!({"enabled":true,"effort":"medium"})), Some(json!({"enabled":true,"effort":"high"}))] {
        for stream in [true, false] {
            for recovery in [true, false] {
                all.push(CallOptions {
                    reasoning: reasoning.clone(), stream, disable_thinking_for_recovery: recovery,
                    extra_user_hint: stream.then(|| "Il est 12 h.".into()),
                    dump_sessions_dir: Some("/place/profiles/bip/sessions".into()), dump_session_id: Some("s1".into()),
                    ..Default::default()
                });
            }
        }
    }
    all
}

/// The other models' requests, byte for byte: the offer's router (its hash made on int-132 5ab3fbc24, before home servers
/// got the flat `reasoning_effort`), then everyone else's.
#[test]
fn glm_and_deepseek_receive_the_same_bytes() {
    use sha2::{Digest, Sha256};
    let tools = [json!({"type":"function","function":{"name":"web_search","parameters":{"type":"object"}}})];
    let mut hashes = [Sha256::new(), Sha256::new()];
    let mut count = 0;
    for base in [EU, "https://openrouter.ai/api/v1", "https://api.deepseek.com/v1", "http://gpu:8000/v1"] {
        let hash = &mut hashes[usize::from(base != EU)];
        for model in ["glm-5.3-flash", "z-ai/glm-5.3-flash", "deepseek-v4.1-flash", "deepseek-v4", "gemma-4"] {
            for level in [None, Some("none"), Some("medium"), Some("high")] {
                let ep = endpoint(base, model, level);
                for opts in every_option() {
                    for tools in [&tools[..], &[]] {
                        hash.update(build_payload(&ep, &thread(), tools, &opts).to_string());
                        count += 1;
                    }
                }
            }
            for limit in [400, 800] {
                let mut body = json!({"model":model,"max_tokens":limit,"messages":[]});
                crate::model_route::no_thinking(base, &mut body);
                crate::model_route::add_to_body(&["entrim".into(), "greenpt".into()], base, &mut body);
                hash.update(body.to_string());
            }
        }
    }
    assert_eq!(count, 3200);
    assert_eq!(hashes.map(|hash| hex::encode(hash.finalize())), ["7ab17e5361f2604e43f957aac25426dddd5c48aac1b54ed2ff7b3fc229c2b4ad",
        "a3c6a758358b42d7a94b78fe19fd554642f867449f009970268dafd44b46d7a5"]);
}

/// Only `low` and `high` exist: the rest is HTTP 400 at EUrouter, and that was the end of the turn.
#[test]
fn mistral5_is_only_asked_for_levels_it_takes() {
    for base in [EU, "https://openrouter.ai/api/v1", DIRECT] {
        for level in [None, Some("none"), Some("medium"), Some("high")] {
            for opts in every_option() {
                let body = build_payload(&endpoint(base, "mistralai/mistral-5-nano", level), &thread(), &[], &opts);
                let asked = opts.reasoning.as_ref().map_or(level, |r| r["effort"].as_str());
                let high = asked == Some("high") && !opts.disable_thinking_for_recovery;
                assert_eq!(body["reasoning_effort"], if high { "high" } else { "low" }, "{base} {level:?} {opts:?}");
                assert!(body.get("reasoning").is_none());
            }
        }
        let mut short = json!({"model":"mistral-5-nano","max_tokens":400,"temperature":0});
        crate::model_route::no_thinking(base, &mut short);
        // its thinking counts in the limit: at 400, one waiting sentence in three was empty
        assert_eq!((&short["reasoning_effort"], &short["max_tokens"]), (&json!("low"), &json!(1600)));
        assert!(short.get("temperature").is_none());
    }
}

/// Mistral's own API: flat level, no router's field, ids of nine characters, one cache key per conversation and model.
#[test]
fn mistrals_own_api_gets_only_what_it_documents() {
    let opts = CallOptions { stream: true, reasoning: Some(json!({"effort":"high"})),
        dump_sessions_dir: Some("/place/profiles/bip/sessions".into()), dump_session_id: Some("s1".into()), ..Default::default() };
    let known = ["model", "messages", "stream", "tools", "tool_choice", "reasoning_effort", "prompt_cache_key"];
    let body = build_payload(&endpoint(DIRECT, "mistral-5-nano", None), &thread(), &[], &opts);
    for field in body.as_object().unwrap().keys() {
        assert!(known.contains(&field.as_str()), "{field}");
    }
    let id = body["messages"][2]["tool_calls"][0]["id"].as_str().unwrap();
    assert!(id.len() == 9 && id.bytes().all(|b| b.is_ascii_alphanumeric()), "{id}");
    assert_eq!(body["messages"][3]["tool_call_id"], id);
    assert!(body["messages"][2].get("reasoning_content").is_none());
    let key = |model: &str, session: &str| {
        let opts = CallOptions { dump_session_id: Some(session.into()), ..opts.clone() };
        build_payload(&endpoint(DIRECT, model, None), &[], &[], &opts)["prompt_cache_key"].as_str().unwrap().to_owned()
    };
    assert_eq!(key("mistral-5-nano", "s1"), body["prompt_cache_key"].as_str().unwrap());
    assert_ne!(key("mistral-5-nano", "s1"), key("mistral-5-nano", "s2"));
    assert_ne!(key("mistral-5-nano", "s1"), key("mistral-5-flash", "s1"));
    assert!(!key("mistral-5-nano", "s1").contains("s1"));
    assert!(build_payload(&endpoint(EU, "mistral-5-nano", None), &[], &[], &opts).get("prompt_cache_key").is_none());
    // each of its other models with its own levels, one without any gets none
    for (model, asked, sent) in [("mistral-large-4", "medium", json!("medium")), ("mistral-large-4-0", "none", json!("low")),
                                 ("mistral-medium-3-5", "medium", json!("none")), ("mistral-small-2603", "xhigh", json!("high")),
                                 ("codestral-latest", "high", Value::Null)] {
        let opts = CallOptions { reasoning: Some(json!({"effort":asked})), ..Default::default() };
        assert_eq!(build_payload(&endpoint(DIRECT, model, None), &[], &[], &opts)["reasoning_effort"], sent, "{model}");
    }
}

/// A server answering as Mistral documents: a list of chunks, whole or streamed, 422 on a field it doesn't know.
#[tokio::test]
async fn a_list_of_chunks_is_read_as_words_and_thinking() {
    let think = |t: &str, more: Option<&str>| {
        let mut list = vec![json!({"type":"thinking","thinking":[{"type":"text","text":t}]})];
        list.extend(more.map(|words| json!({"type":"text","text":words})));
        json!(list)
    };
    let app = Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| async move {
        if ["provider", "reasoning", "stream_options", "chat_template_kwargs"].iter().any(|f| body.get(*f).is_some()) {
            return Response::builder().status(422).body(Body::from("Extra inputs are not permitted")).unwrap();
        }
        let usage = json!({"prompt_tokens":10,"completion_tokens":5,"total_tokens":15});
        if body["stream"] != true {
            let message = json!({"role":"assistant","content":think("Je réfléchis.", Some("Bonjour."))});
            return Response::new(Body::from(json!({"choices":[{"message":message,"finish_reason":"stop"}],"usage":usage}).to_string()));
        }
        let deltas = [think("Je ", None), think("réfléchis.", Some("Bon")), json!("jour.")];
        let mut sse: String = deltas.iter().map(|c| format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"content":c}}]}))).collect();
        sse.push_str(&format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"index":0,"delta":{"content":""},"finish_reason":"stop"}],"usage":usage})));
        Response::builder().header(header::CONTENT_TYPE, "text/event-stream").body(Body::from(sse)).unwrap()
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().resolve("api.mistral.ai", addr).build().unwrap();
    let base = format!("http://api.mistral.ai:{}/v1", addr.port());
    let ep = endpoint(&base, "mistral-5-nano", None);
    for stream in [true, false] {
        let mut seen = String::new();
        let reply = super::super::llm::chat_once(&http, &ep, &thread(), &[], &CallOptions { stream, no_retry: true, ..Default::default() },
            &HashSet::new(), |text| seen.push_str(text)).await.unwrap();
        assert_eq!((reply.content.as_str(), seen.as_str(), reply.reasoning.as_str()), ("Bonjour.", "Bonjour.", "Je réfléchis."), "stream {stream}");
        assert_eq!(reply.usage.input_tokens, 10);
    }
    // the bridge's short calls too
    let call = crate::instant_reply::Call { base_url: base, key: "k".into(), model: "mistral-5-nano".into() };
    let body = crate::instant_reply::body(&call, "s", "u", &["entrim".into()]);
    assert_eq!(crate::instant_reply::ask_raw(&http, &call, &body).await.unwrap().0, "Bonjour.");
    srv.abort();
}

/// The bridge decides nothing turn by turn for Mistral 5: its level is GLM's floor, always the same.
#[test]
fn mistral5_keeps_one_level_from_turn_to_turn() {
    use crate::agents_admin::{auto_thinking_of, pyyaml, thinking_floor, with_thinking_floor};
    for base in [EU, DIRECT] {
        let yaml = format!("model:\n  provider: custom\n  default: mistral-5-nano\n  base_url: {base}\nagent:\n  reasoning_effort: medium\n");
        let data = pyyaml::load(&yaml).unwrap();
        assert!(thinking_floor(&data));
        assert!(auto_thinking_of(&data, None).unwrap().floor);
        assert!(pyyaml::dump(&with_thinking_floor(&data, None).unwrap()).contains("reasoning_effort: low"));
    }
    assert!(!crate::agents_admin::keeps_thinking_on("mistral-large-4", EU));
    assert!(!crate::agents_admin::keeps_thinking_on("mistral-5-nano", "http://gpu:8000/v1"));
}
