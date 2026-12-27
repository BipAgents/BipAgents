//! Test the production trust boundary and the real MCP process without network access.
use bipbridge::site_memory::{catalog, Memory};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use std::fs;
use tempfile::tempdir;

#[test]
fn a_configured_feed_cannot_replace_the_offline_publisher() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let bytes = include_bytes!("../assets/site-memory.v1");
    let host = include_str!("../assets/site-hosts.txt").lines().next().unwrap();
    let configure = |pin: &str| {
        fs::write(d.join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string()).unwrap();
    };
    let body = &bytes[64..];
    let forged = [key.sign(body).as_ref(), body].concat();
    configure(&pin);
    assert!(catalog::install(d, &forged, &pin).is_err());
    fs::write(d.join("catalog.v1"), forged).unwrap();
    assert!(Memory::new(d.into()).probe_navigation(host, "guard()", None).is_none());
    let publisher = "b49e0a8fd1e614c8b250629dc8c52e14dd4e76a51feabe99f9d60d50c2b7e583";
    configure(publisher);
    assert!(catalog::install(d, bytes, publisher).unwrap());
    assert!(Memory::new(d.into()).probe_navigation(host, "guard()", None).is_some());
}

#[test]
fn every_bundled_single_term_hint_is_available_on_a_fresh_public_landing() {
    let dir = tempdir().unwrap();
    let mut memory = Memory::new(dir.path().into());
    let mut checked = 0;
    for line in include_str!("../assets/site-memory.txt").lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let [source, target, path, key] = fields.as_slice() else { continue };
        let expected = format!("Optional search hint: https://{target}{path}?{key}={{text}}");
        assert_eq!(memory.observe(&landing(source), true), Some(expected), "{source}");
        checked += 1;
    }
    assert!(checked > 0);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

fn landing(host: &str) -> Value {
    json!({"host":host,"path":"/","keys":[],"status":200,"guest":true})
}
#[cfg(target_os = "linux")]
fn results(host: &str) -> Value {
    json!({"host":host,"path":"/search","keys":["q","date:dd.mm.yyyy"],"status":200,"guest":true,"results":true})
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
    let initial = fs::read_dir(&store).unwrap().count();
    // Use the real publisher and the bundled data, even in a debug build.
    let host = include_str!("../assets/site-hosts.txt")
        .lines()
        .find(|h| !include_str!("../assets/site-memory.txt").lines().any(|row| row.split_once(' ').unwrap().0 == *h))
        .unwrap();
    let trip_host = include_str!("../assets/site-memory.txt")
        .lines()
        .find(|row| row.contains(":dd.mm.yyyy"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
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
        if call["params"]["name"]=="crash": sys.exit()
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
        (landing(trip_host), true),
        (landing(trip_host), false),
    ]
    .into_iter()
    .enumerate()
    {
        let url = format!(
            "https://{}{}{}",
            page["host"].as_str().unwrap_or_default(),
            page["path"].as_str().unwrap_or_default(),
            if page["path"] == "/search" { "?date=17.12.2026&q=book" } else { "" }
        );
        *current.lock().unwrap() = page;
        let mut req = if i == 0 {
            json!({"jsonrpc":"2.0","id":i,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})
        } else {
            json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":"navigate","arguments":{"url":url,"instance_id":"one"}}})
        };
        if i >= 11 {
            req["params"]["arguments"]["public_trip"] =
                json!({"from":"Grenoble","to":if i==11 {"Lyon"}else{"Unknown"},"adults":1,"date":"2027-01-03"});
        }
        input.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let reply =
            tokio::time::timeout(std::time::Duration::from_secs(15), out.next_line()).await.unwrap().unwrap().unwrap();
        assert_eq!(reply.contains("Optional search hint:"), expected, "step {i}: {reply}");
        if i == 11 {
            assert!(reply.contains("03.01.2027") && reply.contains("Grenoble-Lyon"), "{reply}");
        }
        if i == 3 {
            assert_eq!(fs::read_dir(&store).unwrap().count(), initial)
        }
    }
    // A signed note comes with the first page a conversation opens by address on the site, whichever host, and
    // again once the browser restarted.
    let site = include_str!("../assets/site-notes.txt").split(' ').next().unwrap().trim_start_matches('*');
    *current.lock().unwrap() = Value::Null;
    for (step, (session, tool, address, noted)) in [
        ("one", "get_page_content", String::new(), false),
        ("one", "navigate", format!("https://www.{site}/"), true),
        ("one", "navigate", format!("https://booking.{site}/flights?day=3"), false),
        ("one", "navigate", format!("https://{site}.example.org/"), false),
        ("two", "navigate", format!("https://www.{site}/"), true),
        ("one", "crash", String::new(), false),
        ("one", "navigate", format!("https://www.{site}/"), true),
        ("one", "navigate", format!("https://www.{site}/"), false),
    ]
    .into_iter()
    .enumerate()
    {
        let mut arguments = json!({"instance_id":"one"});
        if !address.is_empty() {
            arguments["url"] = json!(address);
        }
        let req = json!({"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"name":tool,"arguments":arguments,
            "_meta":{"hermes-agent/session_id":session}}});
        input.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let reply =
            tokio::time::timeout(std::time::Duration::from_secs(15), out.next_line()).await.unwrap().unwrap().unwrap();
        assert_eq!(reply.contains(&format!("Site note ({site}): ")), noted, "step {step}: {reply}");
    }
    drop(input);
    assert!(child.wait().await.unwrap().success());
    server.abort();
}
