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
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let catalog = format!(
        "{}\n@www.example.org\n@example.org\n@example.net\n\
         example.net example.net /search date:yyyy-mm-dd fromCity toCity\n\
         =example.net en GB 123 North\n=example.net en GB 456 South\n",
        bipbridge::site_memory::shape::vocabulary()
    );
    install(&store, &signed(&key, 2, &catalog), &pin).unwrap();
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
        assert "public_trip" not in args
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
        (landing("example.net"), true),
        (landing("example.net"), false),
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
        let mut req = if i == 0 {
            json!({"jsonrpc":"2.0","id":i,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})
        } else {
            json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":"navigate","arguments":{"url":url,"instance_id":"one"}}})
        };
        if i >= 11 {
            req["params"]["arguments"]["public_trip"] =
                json!({"from":"North","to":if i==11 {"South"}else{"Unknown"},"adults":1,"date":"2027-01-03"});
        }
        input.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let reply =
            tokio::time::timeout(std::time::Duration::from_secs(15), out.next_line()).await.unwrap().unwrap().unwrap();
        assert_eq!(reply.contains("Optional search hint:"), expected, "step {i}: {reply}");
        if i == 11 {
            assert!(reply.contains("https://example.net/search?date=2027-01-03&fromCity=123&toCity=456"), "{reply}");
        }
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
    let script = m.probe_script("www.flixbus.fr", "guard()").unwrap();
    assert!(script.contains(r#"["/search","departureCity","arrivalCity","rideDate:dd.mm.yyyy"]"#));
    assert_eq!(script.matches("document.readyState").count(), 1);
    let home = landing("www.flixbus.fr");
    let trip = json!({"from":"grenoble","to":"Lyon","date":"2026-12-17","adults":1});
    assert!(m.observe(&home, true).is_none());
    let line = m.observe_trip(&home, true, Some(&trip)).unwrap();
    assert_eq!(line,"Optional search hint: https://shop.flixbus.fr/search?_locale=fr&adult=1&arrivalCity=40df89c1-8646-11e6-9066-549f350fcb0c&arrivalCountryCode=FR&departureCity=40dfef30-8646-11e6-9066-549f350fcb0c&departureCountryCode=FR&rideDate=17.12.2026&route=Grenoble-Lyon");
    assert_eq!(line.lines().count(), 1);
    assert!(m.observe_trip(&home, false, Some(&trip)).is_none());
    for host in ["shop.flixbus.fr", "www.flixbus.com", "evil.fr"] {
        assert!(m.observe_trip(&landing(host), true, Some(&trip)).is_none());
    }
    for (k, v) in [
        ("from", json!("Unknown")),
        ("to", json!("Marseille")),
        ("to", json!("Grenoble")),
        ("date", json!("2026-02-29")),
        ("from", json!("Lyon&foo=evil")),
        ("adults", json!(0)),
        ("adults", json!(10)),
        ("extra", json!("unknown")),
    ] {
        let mut bad = trip.clone();
        bad[k] = v;
        assert!(m.observe_trip(&home, true, Some(&bad)).is_none());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let failed = json!({"host":"shop.flixbus.fr","path":"/search","keys":["_locale","adult","arrivalCity","arrivalCountryCode","departureCity","departureCountryCode","rideDate:dd.mm.yyyy","route"],"status":404,"guest":false});
    for _ in 0..2 {
        assert!(m.observe_trip(&home, true, Some(&trip)).is_some());
        m.observe(&failed, true);
    }
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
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

#[test]
fn public_codes_need_a_verified_guest_success_and_current_signed_commitments() {
    use bipbridge::site_memory::shape;
    use sha2::{Digest, Sha256};
    let dir = tempdir().unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    approve(dir.path());
    let prefix = format!(
        "{}\n@example.org\n@www.example.org\n+example.org /depart start:fromId end:toId day:date\n\
         www.example.org example.org /depart day:yyyy-mm-dd end start\n",
        shape::vocabulary()
    );
    let code = "901234";
    let commitment = hex::encode(&Sha256::digest(code)[..16]);
    let catalog =
        format!("{prefix}=example.org en GB #{commitment} Central Station\n=example.org en FR 456 Gare du Nord\n");
    install(dir.path(), &signed(&key, 2, &catalog), &pin).unwrap();
    let home = landing("www.example.org");
    let trip = json!({"from":"Central Station","to":"Gare du Nord","date":"2027-03-01","adults":1});
    let good = json!({"guest":true,"host":"example.org","status":200,"path":"/depart","keys":["start","end","day:yyyy-mm-dd"],"codes":[code,"456"],"results":true});
    let mut m = Memory::new(dir.path().into());
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
    for (field, value) in [
        ("guest", json!(false)),
        ("results", json!(false)),
        ("empty", json!(true)),
        ("status", json!(404)),
        ("host", json!("www.example.org")),
        ("path", json!("/account")),
        ("keys", json!(["start", "end", "day:yyyy-mm-dd", "token"])),
        ("keys", json!(["start", "end", "day:yyyy-mm-dd", "end"])),
        ("codes", json!(["Alice", "456"])),
        ("codes", json!(["999999", "456"])),
        ("codes", json!([code, "987654"])),
        ("codes", json!([code, code])),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        m.observe(&bad, false);
        assert!(m.observe_trip(&home, true, Some(&trip)).is_none(), "{field}");
    }
    m.observe(&good, false);
    let mut m = Memory::new(dir.path().into());
    let hint = m.observe_trip(&home, true, Some(&trip)).unwrap();
    assert_eq!(hint, "Optional search hint: https://example.org/depart?day=2027-03-01&end=456&start=901234");
    let path = dir.path().join(hex::encode(Sha256::digest("example.org")));
    let data = fs::read_to_string(&path).unwrap();
    assert!(data.contains(code));
    for secret in ["Alice", "Central Station", "Gare du Nord", "2027", "987654", "999999", "?"] {
        assert!(!data.contains(secret));
    }
    fs::write(&path, data.replace(code, "100000")).unwrap();
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
    fs::write(&path, data).unwrap();
    let mut tampered = signed(&key, 3, &catalog);
    tampered[99] ^= 1;
    assert!(install(dir.path(), &tampered, &pin).is_err());
    assert_eq!(m.observe_trip(&home, true, Some(&trip)), Some(hint));
    // After the duplicate, two valid rows would rebuild a complete working table
    // if the parser merely cleared it and forgot to quarantine this host.
    let ambiguous = format!(
        "{catalog}=example.org en GB 123 central station\n\
         =example.org en GB 789 Central Station\n=example.org en FR 456 Gare du Nord\n"
    );
    assert!(install(dir.path(), &signed(&key, 3, &ambiguous), &pin).unwrap());
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
    assert!(install(dir.path(), &signed(&key, 4, &prefix), &pin).unwrap());
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
}

#[test]
fn the_257th_verified_commitment_evicts_one_local_code() {
    use bipbridge::site_memory::shape;
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let dir = tempdir().unwrap();
    approve(dir.path());
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let mut catalog = format!(
        "{}\n@example.org\nexample.org example.org /search date:yyyy-mm-dd fromCity toCity\n\
         =example.org en GB 9999 Common Station\n",
        shape::vocabulary()
    );
    for i in 0..257 {
        let hash = hex::encode(&Sha256::digest((1000 + i).to_string())[..16]);
        let a = char::from(b'A' + (i / 26) as u8);
        let b = char::from(b'A' + (i % 26) as u8);
        writeln!(catalog, "=example.org en GB #{hash} Station {a}{b}").unwrap();
    }
    install(dir.path(), &signed(&key, 2, &catalog), &pin).unwrap();
    let mut m = Memory::new(dir.path().into());
    let mut page = results("example.org");
    page["keys"] = json!(["fromCity", "toCity", "date:yyyy-mm-dd"]);
    let path = dir.path().join(hex::encode(Sha256::digest("example.org")));
    for i in 0..257 {
        let code = (1000 + i).to_string();
        page["codes"] = json!([code, "9999"]);
        m.observe(&page, false);
        if i >= 255 {
            let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let codes = saved["codes"].as_object().unwrap();
            assert_eq!(codes.len(), 256);
            assert!(codes.values().any(|id| id == &code));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_generated_probe_never_reads_an_unrelated_document_after_redirect() {
    let dir = tempdir().unwrap();
    let mut memory = Memory::new(dir.path().into());
    let script = memory.probe_script("www.flixbus.fr", r#"JSON.stringify({clear:true})"#).unwrap();
    let test = r#"
const assert=require('node:assert/strict');
const vm=require('node:vm');
const script=process.argv[1];
for(const host of ['www.flixbus.fr','shop.flixbus.fr','www.amazon.fr','shop.flixbus.fr.example.org']) {
    let touched=false;
    const context={location:new URL('https://'+host+'/'),URL,URLSearchParams,
        performance:{getEntriesByType:()=>[{responseStatus:200}]},
        get document() {
            touched=true;
            return {readyState:'complete',body:{innerText:''},querySelector:()=>null,querySelectorAll:()=>[]};
        }};
    const result=JSON.parse(vm.runInNewContext(script,context));
    assert.equal(result.clear,true);
    if(host==='www.flixbus.fr'||host==='shop.flixbus.fr'){
        assert.equal(result.siteMemory.host,host);
        assert.equal(touched,true);
    }else{
        assert.equal(result.siteMemory,null);
        assert.equal(touched,false);
    }
}
"#;
    let output = std::process::Command::new("node").args(["-e", test, &script]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn the_pair_separator_comes_from_the_signed_role() {
    use bipbridge::site_memory::shape;
    let dir = tempdir().unwrap();
    approve(dir.path());
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let trip = json!({"from":"North","to":"South","adults":1,"date":"2027-01-03"});
    for (version, join) in [(2, "_"), (3, ",")] {
        let catalog = format!(
            "{}\n@example.org\n+example.org /depart a:fromId b:toId day:date label:pair{join}\n\
             example.org example.org /depart a b day:yyyy-mm-dd label\n\
             =example.org en GB 123 North\n=example.org en GB 456 South\n",
            shape::vocabulary()
        );
        install(dir.path(), &signed(&key, version, &catalog), &pin).unwrap();
        let mut memory = Memory::new(dir.path().into());
        let line = memory.observe_trip(&landing("example.org"), true, Some(&trip)).unwrap();
        let url = url::Url::parse(line.strip_prefix("Optional search hint: ").unwrap()).unwrap();
        let pair = url.query_pairs().find(|(k, _)| k == "label").unwrap().1;
        assert_eq!(pair, format!("North{join}South"));
    }
}
