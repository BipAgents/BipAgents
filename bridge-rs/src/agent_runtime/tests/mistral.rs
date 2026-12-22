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

/// The other models' requests, byte for byte as before Mistral's own rules (their hash, made on int-132 22b00a7db).
#[test]
fn glm_and_deepseek_receive_the_same_bytes() {
    use sha2::{Digest, Sha256};
    let tools = [json!({"type":"function","function":{"name":"web_search","parameters":{"type":"object"}}})];
    let mut hash = Sha256::new();
    let mut count = 0;
    for base in [EU, "https://openrouter.ai/api/v1", "https://api.deepseek.com/v1", "http://gpu:8000/v1"] {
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
    assert_eq!(hex::encode(hash.finalize()), "abd99014847d345790a5df43b5b30b7de4ef190af41f6ced976d2593f75cccde");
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

/// One thread, Nano answering and Flash browsing: each keeps its tool list and its level, and what it already read
/// stays at the start of its next request. A browsing turn's pages come back short once it is over, but its last.
#[cfg(unix)]
#[tokio::test]
async fn nano_and_flash_each_keep_their_cached_start() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let server = Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
        let log = log.clone();
        async move {
            if body["tools"].is_null() {
                return Response::new(Body::from(json!({"choices":[{"message":{"content":"Title"}}]}).to_string()));
            }
            let step = {
                let mut requests = log.lock().unwrap();
                requests.push(body);
                requests.len()
            };
            // turn 1: Nano opens a page, Flash reads two more and answers; 2: Nano; 3: Flash at once, one page; 4: Nano
            let (delta, finish) = if matches!(step, 1 | 2 | 3 | 6) {
                (json!({"tool_calls":[{"index":0,"id":format!("page0000{step}"),"type":"function",
                    "function":{"name":"mcp__stealth__get_page_content","arguments":"{}"}}]}), "tool_calls")
            } else {
                (json!({"content":format!("Réponse {step}.")}), "stop")
            };
            let data = json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}],"usage":{"prompt_tokens":100,"completion_tokens":9}});
            Response::builder().header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(format!("data: {data}\n\ndata: [DONE]\n\n"))).unwrap()
        }
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(socket, server).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let (mut cfg, agent) = make_test_place(&tmp, &format!("http://eurouter.test:{}/v1", addr.port()), "mistral-5-nano");
    let (dir, _) = profile::resolve_profile_dir(&cfg, &agent);
    cfg.jobs.catalogue = Some((1.0, json!({"offer_model":{
        "id":"mistral-5-nano","vision":true,"input_eur_per_mtok":0.1,"output_eur_per_mtok":0.3,"navigation_model":{
        "id":"mistral-5-flash","input_eur_per_mtok":0.2,"cached_eur_per_mtok":0.04,"output_eur_per_mtok":0.6}}})));
    fake_price_browser(&dir);
    let proxy = dir.join("fake-browser");
    let script = std::fs::read_to_string(&proxy).unwrap();
    std::fs::write(&proxy, script.replace("17 h 40 875 €\"", &format!("{} FIN DE PAGE\"", "mot ".repeat(1000)))).unwrap();
    let db = StateDb::open(&dir).unwrap();
    let sid = db.create_session("Prices", "bip", Some("mistral-5-nano")).unwrap();
    // a conversation already long: the browser's list was only for short ones
    for i in 0..20 {
        for role in ["user", "assistant"] {
            db.append_message(&sid, role, Some(&format!("{i} {}", "mot ".repeat(400))), None, None, None, None, None, None, None).unwrap();
        }
    }
    let http = reqwest::Client::builder().no_proxy().resolve("eurouter.test", addr).build().unwrap();
    let rt = Arc::new(RustAgentRuntime::new(http, SharedConfig::new(cfg)));
    let browser = json!({"effort":"high"});
    for (text, reasoning) in [("What is the price?", json!({"effort":"low"})), ("Thanks", json!({"effort":"medium"})),
                              ("Open the browser", json!({"enabled":false})), ("Thanks", json!({"enabled":false}))] {
        let options = json!({"reasoning":reasoning,"browser_reasoning":browser});
        let id = rt.start_run(&agent, json!(text), &sid, None, Some(options), None).unwrap();
        let mut events = rt.run_events(&id).unwrap();
        while let Some(Ok(ev)) = events.next().await {
            if ev.r#type == "run.completed" { break; }
            assert_ne!(ev.r#type, "run.failed", "{:?}", ev.data);
        }
    }
    srv.abort();
    let requests = seen.lock().unwrap();
    let models: Vec<_> = requests.iter().map(|r| r["model"].as_str().unwrap().rsplit('-').next().unwrap()).collect();
    assert_eq!(models, ["nano", "flash", "flash", "flash", "nano", "flash", "flash", "nano"]);
    let words = |m: &Value| m["content"].as_str().unwrap_or_default().to_owned();
    let page = |request: &Value, step: usize| {
        let id = format!("page0000{step}");
        words(request["messages"].as_array().unwrap().iter().find(|m| m["tool_call_id"] == id).unwrap())
    };
    for (model, level) in [("nano", "low"), ("flash", "high")] {
        let own: Vec<_> = requests.iter().zip(&models).filter(|(_, m)| **m == model).map(|(r, _)| r).collect();
        for pair in own.windows(2) {
            assert!(pair[0]["tools"] == pair[1]["tools"], "{model}: one list");
        }
        for request in &own {
            assert_eq!(request["reasoning_effort"], level);
        }
    }
    assert!(requests[1]["tools"].to_string().len() < requests[0]["tools"].to_string().len());
    // whole during its turn; after it, the last two only
    for (request, steps) in [(3, vec![1, 2, 3]), (4, vec![2, 3]), (5, vec![2, 3]), (6, vec![2, 3, 6]), (7, vec![2, 3, 6])] {
        for step in steps {
            assert!(page(&requests[request], step).contains("FIN DE PAGE"), "request {request}, page {step}: {}", page(&requests[request], step).chars().take(900).collect::<String>());
        }
    }
    for request in 4..8 {
        let short = page(&requests[request], 1);
        assert!(short.len() < 2700 && short.contains("721 €") && !short.contains("FIN DE PAGE"), "{short}");
        assert!(short.ends_with("</untrusted_tool_result>"));
        assert_eq!(short, page(&requests[4], 1));
    }
    // Nano's later request starts with all it had read before: only what is new is paid in full
    let (before, after) = (requests[4]["messages"].as_array().unwrap(), requests[7]["messages"].as_array().unwrap());
    assert_eq!(before[..], after[..before.len()]);
    // nothing is lost in the conversation itself
    let kept = db.load_active_messages(&sid).unwrap();
    assert_eq!(kept.iter().filter(|m| m.content.as_deref().is_some_and(|c| c.contains("FIN DE PAGE"))).count(), 4);
}

/// Three pages read, then the first answers 404: Mistral, whose request holds it cut, reads again what it said, with
/// its time, in the answer of that opening. GLM's requests hold each result as it was stored, and nothing else.
#[cfg(unix)]
#[tokio::test]
async fn a_page_that_is_gone_is_read_again_from_the_conversation() {
    for model in ["mistral-5-nano", "glm-5.3-flash"] {
        let mistral = model.starts_with("mistral");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let server = Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
            let log = log.clone();
            async move {
                if body["tools"].is_null() {
                    return Response::new(Body::from(json!({"choices":[{"message":{"content":"Title"}}]}).to_string()));
                }
                let step = {
                    let mut requests = log.lock().unwrap();
                    requests.push(body);
                    requests.len()
                };
                // turn 1: three pages; 2: the first again, gone; 3: nothing
                let page = [Some("billet"), Some("parking"), Some("table"), None, Some("billet"), None, None][step - 1];
                let (delta, finish) = match page {
                    Some(page) => (json!({"tool_calls":[{"index":0,"id":format!("page0000{step}"),"type":"function","function":{
                        "name":"mcp__stealth__navigate","arguments":json!({"url":format!("https://fete.example/{page}")}).to_string()}}]}), "tool_calls"),
                    None => (json!({"content":format!("Réponse {step}.")}), "stop"),
                };
                let data = json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}],"usage":{"prompt_tokens":100,"completion_tokens":9}});
                Response::builder().header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(format!("data: {data}\n\ndata: [DONE]\n\n"))).unwrap()
            }
        }));
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let srv = tokio::spawn(async move { axum::serve(socket, server).await.unwrap() });
        let tmp = tempfile::tempdir().unwrap();
        let (mut cfg, agent) = make_test_place(&tmp, &format!("http://eurouter.test:{}/v1", addr.port()), model);
        let (dir, _) = profile::resolve_profile_dir(&cfg, &agent);
        let mut offer = json!({"id":model,"vision":true,"input_eur_per_mtok":0.1,"output_eur_per_mtok":0.3});
        if mistral {
            offer["navigation_model"] = json!({"id":"mistral-5-flash","input_eur_per_mtok":0.2,"cached_eur_per_mtok":0.04,"output_eur_per_mtok":0.6});
        }
        cfg.jobs.catalogue = Some((1.0, json!({"offer_model":offer})));
        fake_price_browser(&dir);
        std::fs::write(dir.join("fake-browser"), r#"#!/usr/bin/env python3
import sys, json
opened = set()
for line in sys.stdin:
    call = json.loads(line)
    if "id" in call:
        url = call.get("params", {}).get("arguments", {}).get("url", "")
        words = "".join(f"{url[21:]} phrase {i} : les portes ouvrent une heure avant le concert.\n\n" for i in range(50)) + "Code 5817"
        title, words = ("Page introuvable", "Erreur 404") if url in opened else ("Fête", words)
        opened.add(url)
        result = {"content":[{"type":"text","text":f"The page is loaded. Its readable text:\n{title}\n{url}\n\n{words}"}]}
        print(json.dumps({"jsonrpc":"2.0","id":call["id"],"result":result}),flush=True)
"#).unwrap();
        let db = StateDb::open(&dir).unwrap();
        let sid = db.create_session("Fête", "bip", Some(model)).unwrap();
        let http = reqwest::Client::builder().no_proxy().resolve("eurouter.test", addr).build().unwrap();
        let rt = Arc::new(RustAgentRuntime::new(http, SharedConfig::new(cfg)));
        for text in ["Ouvre ces trois pages", "Le code du vestiaire ?", "Merci"] {
            let id = rt.start_run(&agent, json!(text), &sid, None, None, None).unwrap();
            let mut events = rt.run_events(&id).unwrap();
            while let Some(Ok(ev)) = events.next().await {
                if ev.r#type == "run.completed" { break; }
                assert_ne!(ev.r#type, "run.failed", "{:?}", ev.data);
                assert!(!format!("{:?}", ev.data).contains("no longer opens"), "the steps shown don't change");
            }
        }
        srv.abort();
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 7, "{model}");
        let result = |request: usize, step: usize| {
            let id = format!("page0000{step}");
            let rows = requests[request]["messages"].as_array().unwrap();
            rows.iter().find(|m| m["tool_call_id"] == id).unwrap()["content"].as_str().unwrap().to_owned()
        };
        let stored: Vec<_> = db.load_active_messages(&sid).unwrap().into_iter().filter(|m| m.role == "tool").map(|m| m.content.unwrap()).collect();
        assert_eq!(result(5, 5), stored[3], "what is replayed later is what was read");
        assert_eq!(result(6, 5), stored[3]);
        // erased with the first reading (old_results.rs)
        let copies: i64 = db.write(|c| c.query_row("SELECT count(*) FROM state_meta WHERE key GLOB 'bip_given_back:*'", [], |r| r.get(0))).unwrap();
        assert_eq!(copies, i64::from(mistral));
        if mistral {
            assert!(!result(4, 1).contains("5817"), "cut once its turn is over");
            let (now, then) = stored[3].split_once("\n[This address no longer opens the page you read on ").unwrap();
            assert!(now.contains("Erreur 404") && now.ends_with("</untrusted_tool_result>"));
            let (when, page) = then.split_once(". What it said then (if you use it, tell your person the page no longer opens):]\n").unwrap();
            assert!(when.contains("(UTC") && !when.contains("bip:now"), "{when}");
            assert_eq!(page, stored[0]);
            // nothing earlier in the request moved
            let (before, after) = (requests[4]["messages"].as_array().unwrap(), requests[5]["messages"].as_array().unwrap());
            assert_eq!(before[..], after[..before.len()]);
        } else {
            for (i, step) in [1, 2, 3, 5].into_iter().enumerate() {
                assert_eq!(result(6, step), stored[i]);
            }
            assert!(stored[3].contains("Erreur 404") && !requests[6].to_string().contains("no longer opens"));
        }
    }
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
