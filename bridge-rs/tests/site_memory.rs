//! Exercise the same public interface the browser and the background updater use, with no network.
use bipbridge::site_memory::{catalog::install, Memory};
use flate2::{write::GzEncoder, Compression};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use std::{fs, io::Write};
use tempfile::tempdir;

fn approve(dir: &std::path::Path) -> usize {
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string()).unwrap();
    let text = format!("{}\n@www.example.org\n@example.org\n", bipbridge::site_memory::shape::vocabulary());
    install(dir, &signed(&key, 1, &text), &pin).unwrap();
    fs::read_dir(dir).unwrap().count()
}

fn landing(host: &str) -> Value {
    json!({"host":host,"path":"/","keys":[],"status":200,"guest":true})
}
fn results(host: &str) -> Value {
    json!({"host":host,"path":"/search","keys":["q","date:dd.mm.yyyy"],"status":200,"guest":true,"results":true})
}

#[test]
fn public_results_survive_restart_only_for_the_exact_host_and_disappear_after_two_misses() {
    let dir = tempdir().unwrap();
    let initial = approve(dir.path());
    let host = "www.example.org";
    let mut memory = Memory::new(dir.path().into());
    let mut failed = results(host);
    failed["status"] = json!(404);
    failed["results"] = json!(false);
    memory.observe(&failed, true);
    assert!(memory.observe(&landing(host), true).is_none());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), initial);
    memory.observe(&results(host), false);
    let mut memory = Memory::new(dir.path().into());
    for name in ["example.org", "shop.example.org", "www.example.org.evil.com"] {
        assert!(memory.observe(&landing(name), true).is_none());
    }
    assert!(memory.observe(&landing(host), false).is_none());
    let line = memory.observe(&landing(host), true).unwrap();
    assert_eq!(line, "Optional search hint: https://www.example.org/search?date={dd.mm.yyyy}&q={text}");
    for file in fs::read_dir(dir.path()).unwrap().flatten() {
        if file.file_name().len() != 64 {
            continue;
        }
        let text = fs::read_to_string(file.path()).unwrap();
        for secret in ["Alice", "2026", "tracking", "user_id", "email", "www.example.org"] {
            assert!(!text.contains(secret))
        }
    }
    let mut empty = results(host);
    empty["empty"] = json!(true);
    for status in [200, 404, 404] {
        empty["status"] = json!(status);
        memory.observe(&empty, true);
        assert_eq!(memory.observe(&landing(host), true), Some(line.clone()));
    }
    let mut redirected = results(host);
    redirected["keys"] = json!(["query"]);
    memory.observe(&redirected, true);
    memory.observe(&redirected, false);
    assert_eq!(memory.observe(&landing(host), true), Some(line.clone()));
    memory.observe(&failed, true);
    memory.observe(&failed, false); // a read of the same error is not another attempt
    let mut memory = Memory::new(dir.path().into());
    assert_eq!(memory.observe(&landing(host), true), Some(line));
    memory.observe(&failed, true);
    assert!(Memory::new(dir.path().into()).observe(&landing(host), true).is_none());
}

#[test]
fn absent_or_private_evidence_never_learns() {
    let dir = tempdir().unwrap();
    let initial = approve(dir.path());
    let mut memory = Memory::new(dir.path().into());
    memory.observe(&results("shop.alexdupont.fr"), true);
    for (field, value) in [
        ("guest", json!(false)),
        ("guest", Value::Null),
        ("path", json!("/account")),
        ("results", json!(false)),
        ("status", json!(503)),
        ("empty", json!(true)),
        ("path", json!("/payment")),
    ] {
        let mut page = results("example.org");
        page[field] = value;
        memory.observe(&page, true);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), initial);
}

fn signed(key: &Ed25519KeyPair, v: u64, text: &str) -> Vec<u8> {
    let mut body = b"BSM1".to_vec();
    body.extend(v.to_be_bytes());
    let mut gzip = GzEncoder::new(body, Compression::fast());
    gzip.write_all(text.as_bytes()).unwrap();
    let body = gzip.finish().unwrap();
    [key.sign(&body).as_ref(), &body].concat()
}

#[test]
fn updates_are_whole_signed_monotonic_and_suppressed_after_two_failures() {
    let dir = tempdir().unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.path().join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
        .unwrap();
    let mut memory = Memory::new(dir.path().into());
    let text = "@www.example.org\n@shop.example.org\n@example.net\nwww.example.org shop.example.org /search q\nexample.net example.net /s term\n";
    let mut bytes = signed(&key, 2, text);
    assert!(install(dir.path(), &bytes, &pin).unwrap());
    assert!(!install(dir.path(), &signed(&key, 1, ""), &pin).unwrap());
    bytes[3] ^= 1;
    assert!(install(dir.path(), &bytes, &pin).is_err());
    assert!(install(dir.path(), &signed(&key, 3, "example.net evil.org /search q"), &pin).is_err());
    let home = landing("www.example.org");
    assert!(memory.observe(&landing("example.net"), true).unwrap().ends_with("/s?term={text}"));
    for _ in 0..2 {
        assert!(memory.observe(&home, true).unwrap().ends_with("shop.example.org/search?q={text}"));
        memory
            .observe(&json!({"host":"shop.example.org","path":"/search","keys":["q"],"status":410,"guest":true}), true);
    }
    assert!(Memory::new(dir.path().into()).observe(&home, true).is_none());
}

/// Linux black box. The real MCP process sees a synthetic browser over its ordinary stdio and CDP ports.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn site_memory_in_navigate_output() {
    use axum::{
        extract::ws::{Message, WebSocketUpgrade},
        routing::get,
        Json, Router,
    };
    use std::{
        process::Stdio,
        sync::{Arc, Mutex},
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        process::Command,
    };

    let dir = tempdir().unwrap();
    let root = dir.path();
    let store = root.join("memory");
    fs::create_dir(&store).unwrap();
    let initial = approve(&store);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let current = Arc::new(Mutex::new(Value::Null));
    let state = current.clone();
    let version = move || async move {
        Json(json!({"webSocketDebuggerUrl":format!("ws://127.0.0.1:{port}/devtools/browser/test")}))
    };
    let debugger = move |ws: WebSocketUpgrade| async move {
        ws.on_upgrade(move |mut socket| async move {
            while let Some(Ok(Message::Text(msg))) = socket.recv().await {
                let call: Value = serde_json::from_str(&msg).unwrap();
                let result = match call["method"].as_str().unwrap() {
                    "Target.getTargets" => json!({"targetInfos":[{
                        "type":"page","targetId":"tab","url":"https://www.example.org/"
                    }]}),
                    "Target.attachToTarget" => json!({"sessionId":"test"}),
                    "Page.getFrameTree" => json!({"frameTree":{"frame":{"id":"main"}}}),
                    "Page.createIsolatedWorld" => json!({"executionContextId":2}),
                    "Runtime.evaluate"
                        if call["params"]["expression"].as_str().unwrap().contains("check.siteMemory") =>
                    {
                        let snapshot = json!({"marks":[],"widgets":[],"siteMemory":state.lock().unwrap().clone()});
                        json!({"result":{"value":snapshot.to_string()}})
                    }
                    "Runtime.evaluate" => json!({"result":{"value":false}}),
                    _ => json!({}),
                };
                let reply = json!({"id":call["id"],"result":result});
                if socket.send(Message::Text(reply.to_string().into())).await.is_err() {
                    break;
                }
            }
        })
    };
    let app = Router::new().route("/json/version", get(version)).route("/devtools/browser/test", get(debugger));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let stub = r#"
import json,sys
for line in sys.stdin:
    call=json.loads(line)
    if "id" not in call:continue
    method=call["method"]
    if method=="initialize": r={"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"stub","version":"1"}}
    elif method=="tools/list":r={"tools":[]}
    else:
        args=call["params"]["arguments"]
        value="complete" if args.get("script")=="document.readyState" else False
        r={"content":[{"type":"text","text":"ok"}],"structuredContent":{"success":True,"result":value,"tab_id":"tab"}}
    print(json.dumps({"jsonrpc":"2.0","id":call["id"],"result":r}),flush=True)
"#;
    let config = json!({"start":["true"],"stop":["true"],"active":["true"],"ready":["true"],
        "server":["python3","-u","-c",stub],"cdp_port":port,"cache":root.join("cache.json"),"busy":root.join("busy"),"site_memory":store});
    fs::write(root.join("config.json"), config.to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_bip-browser-mcp"))
        .arg(root.join("config.json"))
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
    let host = "www.example.org";
    let mut failed = results(host);
    failed["status"] = json!(404);
    failed["results"] = json!(false);
    let mut private = results(host);
    private["guest"] = json!(false);
    for (i, (page, expected)) in [
        (Value::Null, false),
        (failed.clone(), false),
        (private, false),
        (landing(host), false),
        (results(host), false),
        (landing("example.org"), false),
        (landing(host), true),
        (failed.clone(), false),
        (landing(host), true),
        (failed, false),
        (landing(host), false),
    ]
    .into_iter()
    .enumerate()
    {
        let url = format!(
            "https://{}{}",
            page["host"].as_str().unwrap_or_default(),
            page["path"].as_str().unwrap_or_default()
        );
        *current.lock().unwrap() = page;
        let req = if i == 0 {
            json!({"jsonrpc":"2.0","id":i,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})
        } else {
            json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":"navigate","arguments":{"url":url,"instance_id":"one"}}})
        };
        input.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let reply =
            tokio::time::timeout(std::time::Duration::from_secs(15), out.next_line()).await.unwrap().unwrap().unwrap();
        assert_eq!(reply.contains("Optional search hint:"), expected, "step {i}: {reply}");
        if i == 3 {
            assert_eq!(fs::read_dir(&store).unwrap().count(), initial)
        }
    }
    drop(input);
    assert!(child.wait().await.unwrap().success());
    server.abort();
}

#[test]
fn signed_vocabulary_only_on_public_landings_and_existing_hints_even_when_signed_in() {
    let dir = tempdir().unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.path().join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
        .unwrap();
    install(dir.path(), &signed(&key, 1, "@example.org\n"), &pin).unwrap();
    let mut m = Memory::new(dir.path().into());
    let mut home = landing("example.org");
    home["declared"] = json!(["/search", "q"]);
    assert!(m.observe(&home, true).is_none());
    m.observe(&results("example.org"), true);
    assert!(m.observe(&home, true).is_none());
    let text = format!("{}\n@example.org\n", bipbridge::site_memory::shape::vocabulary());
    install(dir.path(), &signed(&key, 2, &text), &hex::encode(key.public_key().as_ref())).unwrap();
    assert!(m.observe(&home, true).unwrap().ends_with("/search?q={text}"));
    home["declared"] = json!(["/search", "q=Alice"]);
    assert!(m.observe(&home, true).is_none());
    home["declared"] = json!(["/orders", "q"]);
    assert!(m.observe(&home, true).is_none());
    m.observe(&results("example.org"), false);
    let mut m = Memory::new(dir.path().into());
    home["guest"] = json!(false);
    assert!(m.observe(&home, true).unwrap().ends_with("q={text}"));
}

#[test]
fn unknown_fields_never_create_a_partial_route_and_unapproved_sites_get_no_probe() {
    let dir = tempdir().unwrap();
    let initial = approve(dir.path());
    let mut m = Memory::new(dir.path().into());
    assert!(m.probe_script("other.example.org", "guard()").is_none());
    let probe = m.probe_script("example.org", "guard()").unwrap();
    assert!(probe.contains(r#"location.hostname==="example.org"?"#));
    let mut page = results("example.org");
    page["keys"] = json!(["q", "Alice", "user_id", "email", "next", "17.12.2026", "tracking"]);
    m.observe(&page, true);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), initial);
    assert!(m.observe(&landing("example.org"), true).is_none());
}

mod review {
    use super::*;
    use bipbridge::site_memory::shape;
    fn setup(dir: &std::path::Path, text: &str) -> (Ed25519KeyPair, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
        let pin = hex::encode(key.public_key().as_ref());
        fs::write(dir.join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
            .unwrap();
        install(dir, &signed(&key, 1, text), &pin).unwrap();
        (key, pin)
    }
    fn landing(host: &str, guest: bool) -> Value {
        json!({"host":host,"path":"/","keys":[],"status":200,"guest":guest})
    }
    fn failed(host: &str, guest: bool) -> Value {
        json!({"host":host,"path":"/search","keys":["q"],"status":404,"guest":guest})
    }

    #[test]
    fn a_declared_search_that_fails_twice_is_no_longer_offered() {
        let dir = tempdir().unwrap();
        setup(dir.path(), &format!("{}\n@example.org\n", shape::vocabulary()));
        let mut m = Memory::new(dir.path().into());
        let mut home = landing("example.org", true);
        home["declared"] = json!(["/search", "q"]);
        for _ in 0..2 {
            assert!(m.observe(&home, true).is_some());
            m.observe(&failed("example.org", true), true);
        }
        let mut m = Memory::new(dir.path().into());
        assert!(m.observe(&home, true).is_none(), "declared route still offered after two 404");
        home["declared"] = json!(["/find", "q"]);
        assert!(m.observe(&home, true).unwrap().ends_with("/find?q={text}"));
    }

    #[test]
    fn a_hint_that_fails_twice_while_signed_in_is_dropped() {
        let dir = tempdir().unwrap();
        setup(dir.path(), "@example.org\nexample.org example.org /search q\n");
        let mut m = Memory::new(dir.path().into());
        for _ in 0..2 {
            assert!(m.observe(&landing("example.org", false), true).is_some());
            m.observe(&failed("example.org", false), true);
        }
        assert!(m.observe(&landing("example.org", false), true).is_none(), "signed-in failures never counted");
    }

    #[test]
    fn a_flipped_signature_byte_is_refused_and_the_previous_list_kept() {
        let dir = tempdir().unwrap();
        let (key, pin) = setup(dir.path(), "@example.org\nexample.org example.org /search q\n");
        let mut bad = signed(&key, 5, "@example.org\nexample.org example.org /s q\n");
        bad[3] ^= 1;
        assert!(install(dir.path(), &bad, &pin).is_err());
        let mut m = Memory::new(dir.path().into());
        assert!(m.observe(&landing("example.org", true), true).unwrap().ends_with("/search?q={text}"));
    }

    #[test]
    fn an_unknown_dictionary_keeps_hosts_and_plain_rows() {
        let dir = tempdir().unwrap();
        setup(
            dir.path(),
            "!2 future dictionary\n@example.org\n~0000000000\nexample.org example.org /search q\nfuture line\n",
        );
        let mut m = Memory::new(dir.path().into());
        assert!(m.observe(&landing("example.org", true), true).unwrap().ends_with("/search?q={text}"));
    }
}

#[test]
fn signed_seed_restores_the_verified_cross_host_template_and_scoped_declarations() {
    let dir = tempdir().unwrap();
    let mut m = Memory::new(dir.path().into());
    let line = m.observe(&landing("www.flixbus.fr"), true).unwrap();
    assert_eq!(line, "Optional search hint: https://shop.flixbus.fr/search?_locale={locale}&adult={n}&arrivalCity={id}&arrivalCountryCode={country}&departureCity={id}&departureCountryCode={country}&rideDate={dd.mm.yyyy}&route={text}");
    assert!(line.len() <= 240);
    assert!(m.observe(&landing("shop.flixbus.fr"), true).is_none());
    assert!(m.observe(&landing("www.flixbus.com"), true).is_none());
    for (host, path, key) in [
        ("www.marmiton.org", "/recettes/recherche.aspx", "aqt"),
        ("www.backmarket.fr", "/fr-fr/search", "q"),
        ("fr.wikipedia.org", "/w/index.php", "search"),
    ] {
        let mut home = landing(host);
        assert!(m.observe(&home, true).is_none());
        home["declared"] = json!([path, key]);
        assert_eq!(
            m.observe(&home, true).unwrap(),
            format!("Optional search hint: https://{host}{path}?{key}={{text}}")
        );
        home["host"] = json!("www.amazon.fr");
        assert!(m.observe(&home, true).is_none());
    }
}

#[test]
fn only_signed_updates_change_words_and_withdrawals_invalidate_local_copies() {
    use bipbridge::site_memory::shape;
    let dir = tempdir().unwrap();
    approve(dir.path());
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let base = format!("{}\n@example.org\n@www.example.org\n", shape::vocabulary());
    let update = format!("{base}+example.org /catalog/list.aspx needle:term travelDay:date\n");
    let mut home = landing("example.org");
    home["declared"] = json!(["/catalog/list.aspx", "needle"]);
    let mut m = Memory::new(dir.path().into());
    assert!(m.observe(&home, true).is_none());
    let mut corrupt = signed(&key, 2, &update);
    corrupt[7] ^= 1;
    assert!(install(dir.path(), &corrupt, &pin).is_err());
    assert!(m.observe(&home, true).is_none());
    assert!(install(dir.path(), &signed(&key, 2, &update), &pin).unwrap());
    assert!(m.observe(&home, true).unwrap().ends_with("/catalog/list.aspx?needle={text}"));
    let mut wrong = home.clone();
    wrong["host"] = json!("www.example.org");
    assert!(m.observe(&wrong, true).is_none());
    let mut page = results("example.org");
    page["path"] = json!("/catalog/list.aspx");
    page["keys"] = json!(["needle", "travelDay:yyyy-mm-dd"]);
    m.observe(&page, true);
    let mut m = Memory::new(dir.path().into());
    assert!(m.observe(&landing("example.org"), true).unwrap().ends_with("needle={text}&travelDay={yyyy-mm-dd}"));
    assert!(install(dir.path(), &signed(&key, 3, &base), &pin).unwrap());
    assert!(m.observe(&home, true).is_none());
    assert!(Memory::new(dir.path().into()).observe(&home, true).is_none());
}
