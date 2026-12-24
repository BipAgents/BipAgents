//! Permanent regression tests for the independent security review of `bridge-pages-1-2` (D1-D12).

mod common;

use std::path::Path;

use axum::http::HeaderMap;
use axum::Router;
use bipbridge::{config::parse_config, page_store, pages, read_shares, web};
use common::{auth, config, config_dict, TestApp, Urls};
use serde_json::{json, Map, Value};

const AGENT: &str = "wellness";

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn d1_a_setting_changed_by_both_is_not_their_sum() {
    let base = json!({
        "target": 100,
        "updatedAt": 1_700_000_000_000_i64,
        "updatedSec": 1_700_000_000_i64
    });
    let mine = json!({
        "target": 150,
        "updatedAt": 1_700_000_000_005_i64,
        "updatedSec": 1_700_000_001_i64
    });
    let theirs = json!({
        "target": 120,
        "updatedAt": 1_700_000_000_003_i64,
        "updatedSec": 1_700_000_002_i64
    });
    let out = page_store::merge3(Some(&base), Some(&mine), Some(&theirs)).unwrap();
    assert!(
        [json!(150), json!(120)].contains(&out["target"]),
        "invented setting value: {}",
        out["target"]
    );
    assert!(
        out["updatedAt"].as_i64().unwrap() <= 1_700_000_000_005,
        "ms timestamp pushed into the future: {}",
        out["updatedAt"]
    );
    assert!(
        out["updatedSec"].as_i64().unwrap() <= 1_700_000_002,
        "sec timestamp pushed into the future: {}",
        out["updatedSec"]
    );
}

#[test]
fn d1_two_lines_added_with_the_same_next_id_both_stay() {
    // Numeric nextId++ collision
    let base = json!({"items": [{"id": 1, "t": "a"}], "nextId": 2});
    let mine = json!({"items": [{"id": 1, "t": "a"}, {"id": 2, "t": "pain"}], "nextId": 3});
    let theirs = json!({"items": [{"id": 1, "t": "a"}, {"id": 2, "t": "lait"}], "nextId": 3});
    let out = page_store::merge3(Some(&base), Some(&mine), Some(&theirs)).unwrap();
    let items = out["items"].as_array().unwrap();
    let texts: Vec<&str> = items.iter().filter_map(|i| i["t"].as_str()).collect();
    assert!(texts.contains(&"pain") && texts.contains(&"lait"), "lost a line: {texts:?}");
    let ids: std::collections::HashSet<String> = items.iter().map(|i| i["id"].to_string()).collect();
    assert_eq!(ids.len(), items.len(), "duplicate ids after collision merge: {items:?}");

    // String id collision
    let base_s = json!([]);
    let mine_s = json!([{"id": "row-1", "t": "pain"}]);
    let theirs_s = json!([{"id": "row-1", "t": "lait"}]);
    let out_s = page_store::merge3(Some(&base_s), Some(&mine_s), Some(&theirs_s)).unwrap();
    let items_s = out_s.as_array().unwrap();
    let texts_s: Vec<&str> = items_s.iter().filter_map(|i| i["t"].as_str()).collect();
    assert!(texts_s.contains(&"pain") && texts_s.contains(&"lait"), "lost string-id line: {texts_s:?}");
    let ids_s: std::collections::HashSet<&str> = items_s.iter().filter_map(|i| i["id"].as_str()).collect();
    assert_eq!(ids_s.len(), 2, "duplicate string ids: {items_s:?}");

    // Truly identical addition with same id still deduplicates
    let dup = page_store::merge3(
        Some(&json!([])),
        Some(&json!([{"id": 2, "t": "lait"}])),
        Some(&json!([{"id": 2, "t": "lait"}])),
    )
    .unwrap();
    assert_eq!(dup, json!([{"id": 2, "t": "lait"}]));
}

#[test]
fn d2_the_seed_goes_after_the_policy_whatever_the_doctype_holds() {
    let (kept, _) = pages::lock_with(
        "<!doctype html <style id=\"bip-kit\">><html lang=\"fr\"><p id=n>x</p><script>localStorage.x</script></html>",
        "t",
        None,
    );
    let out = pages::seeded(&kept, &json!({"rev": 1, "keys": {}}));
    let policy = out.find("Content-Security-Policy").unwrap();
    let seed = out.find("id=\"bip-store-seed\"").unwrap();
    assert!(seed > policy, "the seed landed before the policy: {}", &out[..220.min(out.len())]);
}

#[test]
fn d3_a_friends_seeded_page_item_never_exceeds_guichet_limit() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), &Urls::default());
    let mark = pages::Mark { group: true, asked_by: None, lang: "fr".into() };
    let filler = "a".repeat(970_000);
    let html = format!("<p>{filler}</p><script src=\"chart.js\"></script><script>localStorage.setItem('k','1')</script>");
    let made = pages::save_marked(&cfg, AGENT, &html, "Grande", None, Some(&mark)).unwrap();
    let page = made["page"].as_str().unwrap().to_string();
    for i in 0..8 {
        let op = page_store::Op::Set { key: format!("k{i}"), value: json!("<".repeat(30_000)) };
        page_store::apply(&cfg, AGENT, &page, &op, Some(&format!("a{i}")), "Léa").unwrap();
    }
    let item_id = format!("p-{AGENT}-{page}");
    let sent: Map<String, Value> = [(item_id.clone(), json!("old"))].into_iter().collect();
    let rebuilt = read_shares::pages_beyond(&cfg, AGENT, &sent, &[], true);
    let (_, item) = rebuilt.into_iter().find(|(id, _)| id == &item_id).expect("page item");
    let key = [7u8; 32];
    let sealed = read_shares::seal_item(&key, &item).unwrap();
    let guichet_max = 4_000_000_usize;
    assert!(
        sealed.len() <= guichet_max,
        "sealed friend page item is {} bytes (> {} budget); html field is {} bytes",
        sealed.len(),
        guichet_max,
        item["html"].as_str().unwrap_or("").len()
    );
    // Friend app still receives the full store via item["store"]
    assert_eq!(item["store"]["keys"]["k0"]["value"], json!("<".repeat(30_000)));
}

#[test]
fn d4_content_response_does_not_return_304_for_changed_content_on_same_second_ims() {
    let mut headers = HeaderMap::new();
    let first = web::content_response("<body>rev1</body>".into(), 1_700_000_000.1, "text/html", None, &[], &headers);
    let etag = first.headers().get("etag").expect("etag").to_str().unwrap().to_string();
    if let Some(lm) = first.headers().get("last-modified").and_then(|v| v.to_str().ok()) {
        headers.insert("if-modified-since", lm.parse().unwrap());
    }
    let second = web::content_response("<body>rev2</body>".into(), 1_700_000_000.9, "text/html", None, &[], &headers);
    assert_eq!(second.status().as_u16(), 200, "got stale 304 for changed body in same second");
    // Matching ETag still returns 304
    let mut inm = HeaderMap::new();
    inm.insert("if-none-match", etag.parse().unwrap());
    let third = web::content_response("<body>rev1</body>".into(), 1_700_000_000.1, "text/html", None, &[], &inm);
    assert_eq!(third.status().as_u16(), 304);
}

#[tokio::test]
async fn d7_private_page_store_never_leaves_the_place_via_agent_feed() {
    let future_ts = bipbridge::py::time_time() + 3600.0;
    let fake_hermes = common::spawn_fake(Router::new().fallback(move |req: axum::extract::Request| async move {
        let path = req.uri().path().to_string();
        let out = if path.ends_with("/api/sessions") {
            json!({"sessions": [{"id": "s-priv", "title": "Perso", "source": "api_server", "last_active": future_ts}]})
        } else if path.ends_with("/api/sessions/s-priv") {
            json!({"session": {"id": "s-priv", "title": "Perso", "source": "api_server"}})
        } else if path.ends_with("/messages") {
            json!({"data": [
                {"id": 1, "role": "user", "content": "Mon budget perso", "created_at": future_ts},
                {"id": 2, "role": "assistant", "content": "Voilà.\nMEDIA:/bipagents/pages/cuisine/perso.html", "created_at": future_ts + 1.0}
            ]})
        } else {
            json!({"ok": true})
        };
        axum::Json(out)
    }))
    .await;

    let dir = tempfile::tempdir().unwrap();
    let make_bridge = |name: &str, agents: &[&str]| {
        let dir = dir.path().to_path_buf();
        let name = name.to_string();
        let fake_hermes = fake_hermes.clone();
        let agents: Vec<String> = agents.iter().map(|a| a.to_string()).collect();
        async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let mut d = config_dict(&dir, &Urls::default());
            d["public_url"] = json!(url);
            d["outbox"] = json!({"db_path": s(&dir.join(&name).join("bridge.db"))});
            let mut table = serde_json::Map::new();
            for a in agents {
                let title = format!("{}{}", a[..1].to_uppercase(), &a[1..]);
                table.insert(
                    title,
                    json!({"hermes_url": format!("{fake_hermes}/{name}/p/{a}"), "hermes_key": format!("{a}-key-{}", "x".repeat(24))}),
                );
            }
            d["agents"] = Value::Object(table);
            let app = bipbridge::app::create_app(
                parse_config(&d, None).unwrap(),
                bipbridge::app::AppOptions { start_background: false },
            )
            .unwrap();
            let router = app.router.clone();
            tokio::spawn(async move {
                let _ = axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
            });
            TestApp { app, peer: "198.51.100.7:50000".parse().unwrap() }
        }
    };

    let alex = make_bridge("alex", &["cuisine"]).await;
    let marie = make_bridge("marie", &["vie"]).await;
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    assert_eq!(alex.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Alex"})).await.status, 200);
    assert_eq!(marie.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Marie"})).await.status, 200);
    let inv = alex.send_json("POST", "/v1/family/invite", &h, &json!({})).await.json();
    assert_eq!(
        marie.send_json("POST", "/v1/family/join", &h, &json!({"url": inv["url"], "code": inv["code"]})).await.status,
        200
    );
    let sh = alex
        .send_json("PUT", "/v1/agents/cuisine/shares", &h, &json!({"households": ["marie"], "confirmed": true}))
        .await;
    assert_eq!(sh.status, 200, "{}", sh.text());
    assert_eq!(marie.request("POST", "/v1/shared-agents/cuisine__alex/add", &h, None).await.status, 200);

    let alex_cfg = alex.app.state.config();
    pages::save(
        &alex_cfg,
        "cuisine",
        "<h1>Budget perso</h1><script>localStorage.getItem('secret')</script>",
        "Perso",
        Some("perso"),
    )
    .unwrap();
    let secret = "SECRET-PRIVATE-STORE-4242";
    page_store::apply(
        &alex_cfg,
        "cuisine",
        "perso",
        &page_store::Op::Set { key: "secret".into(), value: json!(secret) },
        Some("priv-1"),
        "Alex",
    )
    .unwrap();

    let threads = marie.get("/v1/threads?agent=cuisine__alex", &h).await.json();
    let tid = threads["threads"][0]["id"].as_str().expect("shared thread id").to_string();
    let tl = marie.get(&format!("/v1/threads/{tid}/timeline?agent=cuisine__alex"), &h).await.json();
    let att_url = tl["items"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|i| i["attachments"].as_array().into_iter().flatten())
        .find_map(|a| a["url"].as_str().map(str::to_string))
        .expect("page attachment url");
    let resp = marie.get(&att_url, &h).await;
    assert_eq!(resp.status, 200, "{}", resp.text());
    let html = resp.text();
    assert!(
        !html.contains("id=\"bip-store-seed\"") && !html.contains(secret),
        "PRIVATE page store leaked to read-only relative via agent_feed! Contains secret={}, contains seed tag={}",
        html.contains(secret),
        html.contains("id=\"bip-store-seed\"")
    );
    // Owner still receives seeded store on /v1/media
    let owner = alex.get("/v1/media?path=/bipagents/pages/cuisine/perso.html", &h).await;
    assert_eq!(owner.status, 200);
    assert!(owner.text().contains("id=\"bip-store-seed\"") && owner.text().contains(secret));
}

#[test]
fn d8_shared_fields_page_is_refused_when_it_builds_html_from_strings() {
    for (page, expected) in [
        ("<input id=\"note\" placeholder=\"Note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<textarea id=\"note\"></textarea><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<div contenteditable id=\"note\"></div><div id=\"out\"></div><script>out.href = note.innerText;</script>", pages::TYPED_AS_LINK),
        ("<input id=\"u\"><a id=\"a\"></a><script>a.href = u.value;</script>", pages::TYPED_AS_LINK),
        ("<input placeholder=\"type=range\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\"text\" type=\"range\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
    ] {
        assert!(pages::uses_store(page), "bridge injects store.js for {page}");
        assert_eq!(
            pages::draws_typed_link(page),
            Some(expected),
            "fields-only page bypassed draws_typed_link: {page}"
        );
    }
    // Non-text what-if sliders/checkboxes/radios without localStorage/Bip.store remain allowed
    for allowed in [
        "<input type=\"range\" id=\"b\" min=\"0\" max=\"10\"><div id=\"o\"></div><script>o.innerHTML = '<b>' + b.value + '</b>';</script>",
        "<input type=\"checkbox\" id=\"c\"><div id=\"o\"></div><script>o.innerHTML = c.checked ? '<b>Oui</b>' : '<b>Non</b>';</script>",
        "<input type=\"radio\" name=\"r\" value=\"1\"><div id=\"o\"></div><script>o.innerHTML = '<b>1</b>';</script>",
        "<input id=\"what\"><ul id=\"l\"></ul><script>function draw(){ l.innerHTML = ''; }</script>",
    ] {
        assert_eq!(pages::draws_typed_link(allowed), None, "false positive on {allowed}");
    }
}

#[test]
fn d8a_input_type_with_whitespace_or_non_fixed_is_text_and_refused() {
    for (page, expected) in [
        ("<input type=\" range \" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\"range \" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\" range\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\"\trange\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\" checkbox \" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\" radio \" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\"unknown\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\"hidden\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\"button\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=range/ id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input =type=\"range\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input disabled= type=\"range\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\"range\" type=\"text\" id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>", pages::TYPED_AS_LINK),
        ("<input type=\" range \" id=\"u\"><a id=\"a\"></a><script>a.href = u.value;</script>", pages::TYPED_AS_LINK),
    ] {
        assert_eq!(
            pages::draws_typed_link(page),
            Some(expected),
            "D8-A bypass: {page}"
        );
    }
    // Exact ASCII case-insensitive range|checkbox|radio without whitespace remain allowed
    for allowed in [
        "<input type=\"RANGE\" id=\"b\" min=\"0\" max=\"10\"><div id=\"o\"></div><script>o.innerHTML = '<b>' + b.value + '</b>';</script>",
        "<input type=CheckBox id=\"c\"><div id=\"o\"></div><script>o.innerHTML = c.checked ? '<b>Oui</b>' : '<b>Non</b>';</script>",
        "<input type='Radio' name=\"r\" value=\"1\"><div id=\"o\"></div><script>o.innerHTML = '<b>1</b>';</script>",
    ] {
        assert_eq!(pages::draws_typed_link(allowed), None, "false positive on {allowed}");
    }
}

#[test]
fn d8b_comments_and_rawtext_cannot_hide_a_real_text_input() {
    for page in [
        "<!-- <input type=\"range\" a=\" --><input id=\"note\"><div id=\"out\"></div><!-- \"> --><script>out.href = note.value;</script>",
        "<!--><input id=\"note\"><div id=\"out\"></div><!-- --><script>out.href = note.value;</script>",
        "<!---><input id=\"note\"><div id=\"out\"></div><!-- --><script>out.href = note.value;</script>",
        "<!-- comment --!><input id=\"note\"><div id=\"out\"></div><!-- --><script>out.href = note.value;</script>",
        "<! <input type=\"range\" a=\"><input id=\"note\"><div id=\"out\"></div><!-- \"><script>out.href = note.value;</script>",
        "<? <input type=\"range\" a=\"><input id=\"note\"><div id=\"out\"></div><!-- \"><script>out.href = note.value;</script>",
        "<div title=\"<input type='range' a='\"><input id=\"note\"><div id=\"out\"></div><div title=\"'\"></div><script>out.href = note.value;</script>",
        "<div title=\"<!--\"><input id=\"note\"><div id=\"out\"></div><div title=\"-->\"></div><script>out.href = note.value;</script>",
        "<style>/* <input type=\"range\" a=\" */</style><input id=\"note\"><div id=\"out\"></div><style>/* \"> */</style><script>out.href = note.value;</script>",
        "<style>/* <!-- */</style><input id=\"note\"><div id=\"out\"></div><style>/* --> */</style><script>out.href = note.value;</script>",
        "<script>var s = '<input type=\"range\" a=\"';</script><input id=\"note\"><div id=\"out\"></div><script>var t = '\">'; out.href = note.value;</script>",
        "<script><!-- <script> var a = \"</script><div title='\"; --></script><input id=\"note\"><div id=\"out\"></div><div title=\"'\"></div><script>out.href = note.value;</script>",
        "<select><style><input id=\"note\"></select></style><div id=\"out\"></div><script>out.href = note.value;</script>",
        "<svg><style><div><input id=\"note\"></div></style></svg><div id=\"out\"></div><script>out.href = note.value;</script>",
        "<svg><style/></svg><input id=\"note\"><div id=\"out\"></div><style></style><script>out.href = note.value;</script>",
        "<svg><![CDATA[ > <div a=\" ]]></svg><input id=\"note\"><div id=\"out\"></div><div b=\" \"></div><script>out.href = note.value;</script>",
    ] {
        assert_eq!(
            pages::draws_typed_link(page),
            Some(pages::TYPED_AS_LINK),
            "D8-B bypass: {page}"
        );
    }
    let benign = "<!-- TODO: maybe <input> later --><style>input { width: 100%; }</style><input type=\"range\" id=\"b\" min=\"0\" max=\"10\"><div id=\"o\"></div><script>o.innerHTML = '<b>' + b.value + '</b>';</script>";
    assert_eq!(pages::draws_typed_link(benign), None, "false positive on benign comment/style");
}

#[test]
fn d8b2_select_plaintext_and_foreign_content_attr_desync_cannot_hide_text_input() {
    let select_plaintext = "<html lang=\"fr\"><select><plaintext><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script>";
    assert!(pages::uses_store(select_plaintext));
    assert_eq!(
        pages::draws_typed_link(select_plaintext),
        Some(pages::TYPED_AS_LINK),
        "D8-B2 bypass: <select><plaintext> hid real <input id=note> from draws_typed_link"
    );

    let cases = [
        ("select+style", "<html lang=\"fr\"><select><style><div title=\"</style><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
        ("select+title", "<html lang=\"fr\"><select><title><div title=\"</title><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
        ("select+noscript", "<html lang=\"fr\"><select><noscript><div title=\"</noscript><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
        ("svg+style", "<html lang=\"fr\"><svg><style><div title=\"</style><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
        ("svg+title", "<html lang=\"fr\"><svg><title><div title=\"</title><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
        ("svg+script", "<html lang=\"fr\"><svg><script><div title=\"</script><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
        ("svg+script-selfclose", "<html lang=\"fr\"><svg><script/><div title=\"</script><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
        ("math+style", "<html lang=\"fr\"><math><style><div title=\"</style><!-- \"><input id=\"note\"><div id=\"out\"></div><script>out.href = note.value;</script><div title=\"-->\">"),
    ];
    let mut bypassed = Vec::new();
    for (label, page) in cases {
        if pages::draws_typed_link(page) != Some(pages::TYPED_AS_LINK) {
            bypassed.push(label);
        }
    }
    assert!(bypassed.is_empty(), "D8-B2 bypassed draws_typed_link on cases: {bypassed:?}");

    // Legitimate controls-only simulators with <svg>, <select>, or <template> + range input remain allowed
    for allowed in [
        "<html lang=\"fr\"><svg viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\"/></svg><input type=\"range\" id=\"b\" min=\"0\" max=\"10\"><div id=\"o\"></div><script>o.innerHTML = '<b>' + b.value + '</b>';</script>",
        "<html lang=\"fr\"><select id=\"s\"><option value=\"1\">1</option></select><input type=\"range\" id=\"b\" min=\"0\" max=\"10\"><div id=\"o\"></div><script>o.innerHTML = '<b>' + s.value + b.value + '</b>';</script>",
        "<html lang=\"fr\"><template id=\"t\"><input type=\"range\" id=\"r\" value=\"50\"></template><div id=\"o\"></div><script>o.innerHTML = '<b>ok</b>';</script>",
    ] {
        assert_eq!(pages::draws_typed_link(allowed), None, "false positive on legitimate simulator: {allowed}");
        let (locked, _) = pages::lock_with(allowed, "Sim", None);
        assert!(locked.contains(pages::CONTROLS_META), "controls-only page missing CONTROLS_META: {allowed}");
        assert!(
            locked.find("Content-Security-Policy").unwrap() < locked.find(pages::CONTROLS_META).unwrap()
                && locked.find(pages::CONTROLS_META).unwrap() < locked.find("<script id=\"bip-kit-js\">").unwrap(),
            "CONTROLS_META must appear after CSP and before bip-kit-js"
        );
    }
    // Pages with genuine static free-text fields do NOT get CONTROLS_META
    let (free_text, _) = pages::lock_with("<html lang=\"fr\"><input id=\"nom\"></html>", "Nom", None);
    assert!(!free_text.contains(pages::CONTROLS_META), "free-text page must not get CONTROLS_META");
}

#[test]
fn d8c_html_insertion_sinks_are_no_refusal_any_more_the_guard_cleans_them() {
    // 03/12 (Alex: pages are free): document.write, parseHTMLUnsafe and execCommand go through the kit's guard.js
    // (fields inserted by execCommand dropped, the others marked script-made by store.js): checked in Chromium,
    // bridge/tests_blackbox/test_page_guard_chrome.py
    for page in [
        "<input type=\"range\" id=\"r\"><script>document.write('<in'+'put id=\"note\">');</script>",
        "<input type=\"range\" id=\"r\"><script>var d = document; d.writeln('<in'+'put id=\"note\">');</script>",
        "<input type=\"range\" id=\"r\"><script>const { write } = document; write('<in'+'put id=\"note\">');</script>",
        "<input type=\"range\" id=\"r\"><script>Document.parseHTMLUnsafe('<in'+'put id=\"note\">');</script>",
        "<input type=\"range\" id=\"r\"><script>document.execCommand('insertHTML', false, '<in'+'put id=\"note\">');</script>",
        "<input type=\"checkbox\" id=\"c\"><script>document.write('<in'+'put id=\"note\">');</script>",
    ] {
        assert_eq!(pages::draws_typed_link(page), None, "{page}");
    }
}

#[tokio::test]
async fn d12_6_media_accepts_long_relayed_agent_query_param() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (k, v) = auth();
    let long_agent = format!("{}__{}", "a".repeat(36), "h".repeat(36)); // 74 chars (> 64, <= 200)
    let path = format!("/bipagents/pages/{long_agent}/budget.html");
    let resp = app.get(&format!("/v1/media?path={path}&agent={long_agent}"), &[(k, v.as_str())]).await;
    assert_ne!(
        resp.status, 422,
        "agent query param of {} chars was rejected with 422 before relay_page: {}",
        long_agent.len(),
        resp.text()
    );
}
