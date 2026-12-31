//! Port of bridge/tests/test_pages.py: the agents' pages, locked before they are kept, versioned, served to the app.

mod common;

use bipbridge::{agent_tools, pages};
use common::{auth, config, TestApp, Urls};
use indexmap::IndexMap;
use serde_json::{json, Value};

const TOKEN: &str = "agent-token-for-wellness-0123456789";

const DASHBOARD: &str = r#"<!DOCTYPE html>
<html lang="fr"><head><title>Prises de sang</title>
<script src="https://cdn.jsdelivr.net/npm/chart.js@4.4.1/dist/chart.umd.min.js"></script>
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Inter">
</head><body><canvas id="c"></canvas>
<script>const data = {"ferritine": [["2026-03-02", 41], ["2026-09-15", 58]]};</script></body></html>"#;

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

#[test]
fn a_page_is_locked_before_it_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &Urls::default());
    let made = pages::save(&config, "wellness", DASHBOARD, "Prises de sang", None).unwrap();
    let kept =
        std::fs::read_to_string(pages::root(&config).join("wellness").join(format!("{}.html", s(&made["page"]))))
            .unwrap();
    // The policy comes before anything the agent wrote, the doctype stays first.
    assert!(kept.starts_with("<!DOCTYPE html>\n<meta http-equiv=\"Content-Security-Policy\""));
    let at = |t: &str| kept.find(t).unwrap();
    assert!(at("Content-Security-Policy") < at("<html") && at("<html") < at("<canvas"));
    // the network only through the maps' door, which the apps answer themselves (map_tiles.rs)
    assert!(kept.contains("connect-src bipmap: https://bipmap.invalid bipstore: https://bipstore.invalid;") && kept.contains("form-action 'none'"));
    assert!(!kept[..600].contains("unsafe-eval") && kept.contains("worker-src blob:;"));
    // Chart.js from the bridge, inline, instead of the CDN's; what else it asks from the network is reported.
    assert!(!kept.contains("cdn.jsdelivr.net") && kept.contains("Chart.js v4") && !kept[..200].contains("<\\/script"));
    assert_eq!(made["outside"], json!(["https://fonts.googleapis.com/css2?family=Inter"]));
    // The agent's own source is kept beside it, never served.
    assert_eq!(pages::source(&config, "wellness", s(&made["page"])).unwrap(), DASHBOARD.trim());
    assert_eq!((s(&made["page"]), &made["version"]), ("prises-de-sang", &json!(1)));
}

#[test]
fn a_fragment_becomes_a_whole_locked_document() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &Urls::default());
    let made = pages::save(
        &config,
        "wellness",
        "<h1>Hello</h1><script>document.body.append('x')</script>",
        "Mon <b>titre</b>",
        None,
    )
    .unwrap();
    let kept = std::fs::read_to_string(pages::root(&config).join("wellness/mon-b-titre-b.html")).unwrap();
    assert!(kept.starts_with("<!doctype html>\n<meta http-equiv=\"Content-Security-Policy\""));
    assert!(kept.contains("</script><title>Mon &lt;b&gt;titre&lt;/b&gt;</title>\n<body><h1>Hello</h1>"));
    assert_eq!(made["outside"], json!([]));
}

#[test]
fn an_update_keeps_the_path_and_a_new_page_never_takes_another_s() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &Urls::default());
    let first = pages::save(&config, "wellness", "<p>v1</p>", "Suivi", None).unwrap();
    let second = pages::save(&config, "wellness", "<p>autre</p>", "Suivi", None).unwrap();
    assert_eq!((s(&first["page"]), s(&second["page"])), ("suivi", "suivi-2"));
    let updated = pages::save(&config, "wellness", "<p>v2</p>", "", Some("suivi")).unwrap();
    assert_eq!(updated["path"], first["path"]);
    assert_eq!((&updated["version"], s(&updated["title"])), (&json!(2), "Suivi"));
    assert_eq!(updated["created"], first["created"]);
    assert_eq!(pages::source(&config, "wellness", "suivi").unwrap(), "<p>v2</p>");
    assert!(["suivi", "suivi-2"].contains(&s(&pages::list_pages(&config, "wellness")[0]["page"])));
    for bad in ["../x", "A B", &"x".repeat(61)] {
        let err = pages::save(&config, "wellness", "<p>x</p>", "x", Some(bad)).unwrap_err();
        assert!(err.downcast_ref::<pages::ValueError>().is_some(), "{bad}");
    }
    let big = pages::save(&config, "wellness", &"x".repeat(pages::MAX_BYTES + 1), "big", None).unwrap_err();
    assert!(big.to_string().contains("too big"));
    assert!(pages::delete(&config, "wellness", "suivi-2") && !pages::delete(&config, "wellness", "suivi-2"));
    pages::forget(&config, "wellness");
    assert!(pages::list_pages(&config, "wellness").is_empty());
}

async fn call(app: &TestApp, name: &str, arguments: Value) -> Value {
    let bearer = format!("Bearer {TOKEN}");
    let body =
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    app.send_json("POST", "/v1/agent-tools/mcp", &[("authorization", &bearer)], &body).await.json()["result"].clone()
}

#[tokio::test]
async fn an_agent_makes_a_page_and_the_app_gets_it_locked() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &Urls::default());
    let mut tokens = IndexMap::new();
    tokens.insert("wellness".to_string(), agent_tools::digest(TOKEN));
    agent_tools::save_tokens(&config, &tokens).unwrap();
    let app = TestApp::new(config);
    let (k, v) = auth();
    let result = call(&app, "create_page", json!({"html": DASHBOARD, "title": "Prises de sang"})).await;
    let text = s(&result["content"][0]["text"]).to_string();
    assert!(
        result["isError"] == false && text.contains("id prises-de-sang") && text.contains("fonts.googleapis.com"),
        "{text}"
    );
    let media = text.split("MEDIA:").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    assert_eq!(media, "/bipagents/pages/wellness/prises-de-sang.html");
    let page = app.get(&format!("/v1/media?path={media}"), &[(k, &v)]).await;
    assert_eq!(page.status, 200);
    assert!(page.header("content-type").unwrap().starts_with("text/html"));
    assert!(page.header("content-security-policy").unwrap().starts_with("sandbox allow-scripts; default-src 'none'"));
    // No WebRTC (Chromium honours the directive) and no DNS look-ups ahead, as a header and in the page itself.
    assert!(page.header("content-security-policy").unwrap().ends_with("; object-src 'none'; webrtc 'block'"));
    assert_eq!(page.header("x-dns-prefetch-control").as_deref(), Some("off"));
    let text = page.text();
    let policy = text.find("<meta http-equiv=\"Content-Security-Policy\"").unwrap();
    assert!(text[policy..].starts_with(&format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{}\"><meta http-equiv=\"x-dns-prefetch-control\" content=\"off\">", bipbridge::pages::POLICY)));
    assert!(bipbridge::pages::POLICY.contains("frame-src 'none'") && bipbridge::pages::POLICY.contains("webrtc 'block'"));
    assert_eq!(page.header("cache-control").as_deref(), Some("no-cache"));
    // Kept by the app and asked again with its ETag: unchanged, a 304 without the body (policy still on it).
    let etag = page.header("etag").unwrap();
    let again = app.get(&format!("/v1/media?path={media}"), &[(k, &v), ("if-none-match", &etag)]).await;
    assert_eq!(again.status, 304);
    assert!(again.text().is_empty() && again.header("etag").as_deref() == Some(etag.as_str()));
    assert!(again.header("content-security-policy").unwrap().starts_with("sandbox allow-scripts"));
    let other = app.get(&format!("/v1/media?path={media}"), &[(k, &v), ("if-none-match", "\"old\"")]).await;
    assert_eq!(other.status, 200);
    assert_eq!(page.header("x-content-type-options").as_deref(), Some("nosniff"));
    assert!(page.text().contains("Chart.js v4"));
    // Its source and its record are not served.
    for other in ["prises-de-sang.source", "prises-de-sang.json"] {
        assert_eq!(app.get(&format!("/v1/media?path=/bipagents/pages/wellness/{other}"), &[(k, &v)]).await.status, 404);
    }
    // Updated with its id; listed, read back, deleted, by the agent or from the app.
    call(&app, "create_page", json!({"html": "<p>v2</p>", "title": "Prises de sang", "page": "prises-de-sang"})).await;
    let listed = call(&app, "list_pages", json!({})).await;
    // (1.2: when it goes by itself, 7 days after its last change unless it stays)
    assert!(s(&listed["content"][0]["text"]).starts_with("prises-de-sang: Prises de sang (changed now ago, version 2, goes 7 days after its last change)"));
    assert_eq!(call(&app, "read_page", json!({"page": "prises-de-sang"})).await["content"][0]["text"], "<p>v2</p>");
    assert!(common::refused(&call(&app, "read_page", json!({"page": "nope"})).await));
    let app_list = app.get("/v1/pages?agent=wellness", &[(k, &v)]).await.json()["pages"].clone();
    let rows: Vec<(String, String, i64)> = app_list
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (s(&p["page"]).to_string(), s(&p["path"]).to_string(), p["version"].as_i64().unwrap()))
        .collect();
    assert_eq!(rows, vec![("prises-de-sang".to_string(), media.clone(), 2)]);
    assert_eq!(app.get("/v1/pages?agent=nobody", &[(k, &v)]).await.status, 404);
    assert_eq!(app.request("DELETE", "/v1/pages/prises-de-sang?agent=wellness", &[(k, &v)], None).await.status, 200);
    assert_eq!(app.request("DELETE", "/v1/pages/prises-de-sang?agent=wellness", &[(k, &v)], None).await.status, 404);
    assert_eq!(call(&app, "list_pages", json!({})).await["content"][0]["text"], "No page yet.");
}

#[test]
fn every_page_carries_the_kit_after_the_policy() {
    let (kept, outside) = pages::lock_with(
        "<!doctype html><html lang=\"fr\"><head><title>Sorties</title><script src=\"chart.js\"></script></head>\
<body><div class=\"kpi\"><span class=\"v\">86</span></div><div id=\"w\"></div>\
<script>Bip.bars('#w', {labels: ['S1'], values: [18]})</script></body></html>",
        "Sorties",
        Some("wellness"),
    );
    assert!(outside.is_empty());
    let at = |t: &str| kept.find(t).unwrap_or_else(|| panic!("{t} missing"));
    // The policy first, then the kit (its look and its script), then what the agent wrote.
    assert!(at("Content-Security-Policy") < at("<style id=\"bip-kit\">"));
    assert!(at("<style id=\"bip-kit\">") < at("<script id=\"bip-kit-js\">"));
    assert!(at("<script id=\"bip-kit-js\">") < at("<html lang=\"fr\">"));
    assert!(kept.contains(".kpi .v") && kept.contains("window.Bip = {") && kept.contains("var TINT = \"wellness\";"));
    // Chart.js inline, then the app's colours for it before the page draws.
    assert!(at("Chart.js v4") < at(";window.Bip&&Bip._chart&&Bip._chart();"));
    assert!(at("Bip._chart();") < at("Bip.bars('#w'"));
    // An unknown kind gets the app's colours; nothing of it reaches the page.
    let (plain, _) = pages::lock_with("<p>x</p>", "x", Some("<script>"));
    assert!(plain.contains("var TINT = \"\";") && !plain.contains("TINT = \"<script>"));
    assert_eq!(plain.matches("</script>").count(), 1);
    assert_eq!(plain.matches("</style>").count(), 1);
}

#[test]
fn the_kit_never_outranks_the_agents_own_css() {
    // Every rule of the kit is inside :where() (no weight), except the tokens on :root.
    let css = pages::kit_css();
    let without_comments = regex::Regex::new(r"(?s)/\*.*?\*/").unwrap().replace_all(css, "");
    for block in without_comments.split('}') {
        let selector = block.rsplit_once('{').map(|(s, _)| s).unwrap_or("");
        let selector = selector.rsplit('{').next().unwrap_or(selector).trim();
        if selector.is_empty() || selector.starts_with(":root") {
            continue;
        }
        // the selector's own commas, not those inside :where(…)
        let (mut depth, mut start, mut parts) = (0, 0, Vec::new());
        for (i, c) in selector.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&selector[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(&selector[start..]);
        for part in parts.into_iter().map(str::trim) {
            assert!(part.starts_with(":where("), "a kit rule with weight: {part}");
        }
    }
    // (31 000 since 5/11: a map's one link for the whole trip; 34 000 since 15/11: what people typed drawn as text
    // only, Bip.rows, and amounts read as whole cents, Bip.cents; 35 000 since 27/11: a table of 4 columns or more
    // as cards on a phone, A-page rules of internal/next/conversation-pages-bips.md)
    assert!(pages::kit_js().contains("__BIP_TINT__") && pages::kit_js().len() < 35_000 && css.len() < 20_000);
}

#[test]
fn only_a_page_that_remembers_carries_the_kit_s_store() {
    // page_store.rs (15/11): Bip.store comes inline after the kit, only in a page that uses it (as Chart.js)
    let (plain, _) = pages::lock_with("<p>x</p>", "x", None);
    assert!(!plain.contains("window.Bip.store = store") && !plain.contains("bipstore://store/"));
    let (kept, _) = pages::lock_with("<ul id=\"l\"></ul><script>Bip.store.onChange(draw)</script>", "x", None);
    assert!(kept.contains("window.Bip.store = store") && kept.contains("bipstore://store/") && kept.contains("https://bipstore.invalid/"));
    let at = |t: &str| kept.find(t).unwrap_or_else(|| panic!("{t} missing"));
    assert!(at("window.Bip = {") < at("window.Bip.store = store"));
    assert!(at("window.Bip.store = store") < at("Bip.store.onChange(draw)"));
    assert_eq!(kept.matches("</script>").count(), 2, "the kit's and the agent's");
    // the door is in the policy, connect-src only
    assert!(kept.contains("connect-src bipmap: https://bipmap.invalid bipstore: https://bipstore.invalid;"));
    assert!(!pages::POLICY.split(';').any(|d| d.trim().starts_with("script-src") && d.contains("bipstore")));
    // any page that uses the kit (review of 15/11: `const {store} = Bip`, `Bip?.store`, an alias)
    for uses in ["Bip.store.add(", "Bip . store", "Bip['store']", "Bip[\"store\"]", "const { store } = Bip", "Bip?.store", "Bip.bars("] {
        assert!(pages::uses_store(uses), "{uses}");
    }
    for not in ["myBip.store", "Bipper", "<p>x</p>"] {
        assert!(!pages::uses_store(not), "{not}");
    }
    // (18 000 since the review of 15/11: refusals, waiting, a new store generation, the person's touch; 40 000 since
    // 1.2, 29/11, without its comment lines: localStorage, the merge of whole values, the fields kept by themselves;
    // 41 000 since 31/12: a field the page is cut in the middle of)
    assert!(pages::store_js().len() < 41_000 && pages::kit_js().contains("esc: esc"));
}

#[test]
fn a_page_that_remembers_may_build_html_from_strings_but_never_links() {
    // Alex 03/12: pages are free; HTML a page inserts is cleaned by the kit's guard.js, no refusal any more (these
    // were refused from 15/11 to 03/12)
    for kept in [
        "<div id=t></div><script>Bip.store.onChange(function(){ t.innerHTML = Bip.store.items('l').map(function(r){ return '<p>' + r.value + '</p>' }).join('') })</script>",
        "<script>const { store } = Bip; store.onChange(() => el.insertAdjacentHTML('beforeend', x))</script>",
        "<script>Bip?.store.items('l'); document.write(s)</script>",
        "<script>var s = Bip.store; s.items('l'); el.outerHTML = s</script>",
        "<script>var doc = document; Bip.store.onChange(function(){ doc.write('<p>' + Bip.store.get('n') + '</p>') })</script>",
        "<a href=\"https://www.sncf-connect.com\">Billets</a><table id=t></table><script>Bip.rows('#t', Bip.store.items('l'), r => [r.value])</script>",
        "<script>Bip.store.onChange(() => { if (a.href == Bip.store.get('url')) a.textContent = 'ok' })</script>",
    ] {
        assert!(pages::draws_typed_link(kept).is_none(), "{kept}");
    }
    // re-check of 15/11 (R3-2): a link (or a place to go) set from a string, out of the guard's reach: a friend's
    // « javascript:… » would run when someone taps it
    for refused in [
        "<script>Bip.store.onChange(function(){ Bip.store.items('r').forEach(function(r){ var a = document.createElement('a'); a.href = r.value.lien; l.appendChild(a) }) })</script>",
        "<script>Bip.store.onChange(() => { a.setAttribute('href', Bip.store.get('url')) })</script>",
        "<script>Bip.store.onChange(() => { a['href'] = Bip.store.get('url') })</script>",
        "<script>go.onclick = () => { location = Bip.store.get('url') }</script>",
        "<script>go.onclick = () => window.location.assign(Bip.store.get('url'))</script>",
        "<script>Bip.store.onChange(() => { f.action = Bip.store.get('url') })</script>",
        "<script>a.href = localStorage.getItem('u')</script>",
    ] {
        assert_eq!(pages::draws_typed_link(refused), Some(pages::TYPED_AS_LINK), "{refused}");
    }
    // nothing in the kit's script reads as a tag the bridge looks for in a page (03/12: a literal body tag in kit.js
    // put the « asked by » mark inside the script), nor closes it
    for (name, js) in [("kit.js", pages::kit_js()), ("store.js", pages::store_js()), ("guard.js", pages::guard_js()), ("exo.js", &bipbridge::exercises::kit_js())] {
        let low = js.to_ascii_lowercase();
        for tag in ["<body", "</body", "<head", "</head", "<html", "</script", "<!--"] {
            assert!(!low.contains(tag), "{name} holds {tag}");
        }
    }
    assert!(pages::guard_js().len() > 1000);
    // the guard goes last in every page's kit, after store.js (it wraps what store.js wraps)
    for source in ["<p>x</p>", "<input id=nom><script>localStorage.setItem('n', 1)</script>"] {
        let (kept, _) = pages::lock_with(source, "x", None);
        let at = |t: &str| kept.find(t).unwrap_or_else(|| panic!("{t} missing"));
        assert!(at("id=\"bip-kit-js\"") < at("__bipGuard") && at("__bipGuard") < at(source));
        if source.contains("input") {
            assert!(at("window.Bip.store = store") < at("__bipGuard"));
        }
    }
}

#[test]
fn a_page_with_exercises_carries_them_and_only_it() {
    // exercises.rs (28/12): the names an agent writes, in its HTML or in its script's data, found before the kit runs
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &Urls::default());
    let kept = |html: &str| {
        let made = pages::save(&config, "wellness", html, "Séance", Some("seance")).unwrap();
        std::fs::read_to_string(pages::root(&config).join("wellness").join(format!("{}.html", s(&made["page"])))).unwrap()
    };
    let page = kept("<div data-exo=\"Front  plank\"></div><script>const S=[{n:'Pompes',exo:'push-ups'}];S.map(e=>`<div data-exo=\"${e.exo}\"></div>`)</script>");
    let at = |t: &str| page.find(t).unwrap_or_else(|| panic!("{t} missing"));
    assert!(at("id=\"bip-exo-seed\"") < at("<style id=\"bip-kit\">") && at("tiles/exo/0/") < at("__bipGuard"));
    assert!(page.contains("\"front plank\":[\"Front Plank on Elbows\"") && page.contains("\"push-ups\":[\"Push Up\""));
    assert!(!page.contains("Pompes\":") && !page.contains("__BIP_EXO_PLAYER__"));
    assert_eq!(pages::refresh_kit(&page), page, "served as kept");
    let plain = kept("<p>Une planche</p>");
    assert!(!plain.contains("bip-exo") && !plain.contains("tiles/exo"));
    // the policy is every page's
    assert_eq!(page.matches(pages::POLICY).count(), 1);
}

#[test]
fn any_page_that_may_keep_something_carries_the_store_and_its_snapshot_goes_first() {
    // 1.2 (29/11): localStorage and the fields are kept by default: the store's kit comes with them too
    for keeps in ["<script>localStorage.setItem('n', 1)</script>", "<script>window.sessionStorage.x = 1</script>",
                  "<input id=nom>", "<TEXTAREA></TEXTAREA>", "<select><option>a</select>", "<div contenteditable>x</div>"] {
        assert!(pages::uses_store(keeps), "{keeps}");
        let (kept, _) = pages::lock_with(keeps, "x", None);
        assert!(kept.contains("window.Bip.store = store"), "{keeps}");
    }
    for not in ["<p>input</p>", "<h1>Mon stockage local</h1>", "<p>x</p>"] {
        assert!(!pages::uses_store(not), "{not}");
    }
    // its comment lines and indentation left out of the page (a third of it)
    assert!(!pages::store_js().lines().any(|l| l.starts_with("//") || l.starts_with(' ')));
    assert!(pages::store_js().len() < 41_000, "{}", pages::store_js().len());
    // the snapshot of the store before the kit, its text unable to close its element
    let (kept, _) = pages::lock_with("<input id=nom><script>Bip.fmt(1)</script>", "x", None);
    let seeded = pages::seeded(&kept, &json!({"rev": 2, "keys": {"k": {"value": "</script><b>&</b>"}}, "write": true}));
    let at = |t: &str| seeded.find(t).unwrap_or_else(|| panic!("{t} missing"));
    assert!(at("Content-Security-Policy") < at("bip-store-seed") && at("bip-store-seed") < at("<style id=\"bip-kit\">"));
    assert!(seeded.contains("\\u003c/script\\u003e\\u003cb\\u003e\\u0026\\u003c/b\\u003e"), "{seeded}");
    assert_eq!(seeded.matches("</script>").count(), 3);
    // a page without the store's kit (made before it): as it is
    let (plain, _) = pages::lock_with("<p>x</p>", "x", None);
    assert_eq!(pages::seeded(&plain, &json!({"rev": 1, "keys": {}})), plain);
}


#[test]
fn a_page_is_served_with_the_current_kit_not_the_copy_made_with_it() {
    // review 2 of fix-page-raw-html (03/12): the page's safety is the kit's guard; a page keeps a copy of the kit made
    // when it was, so the bridge puts its current kit in at display (colours and store as they were)
    let (kept, _) = pages::lock_with("<input id=nom><script>localStorage.setItem('n', 1)</script>", "x", Some("wellness"));
    let old = kept.replace("__bipGuard", "__oldGuard").replace("var TINT = \"wellness\";", "var TINT = \"wellness\"; /* 1.2 */");
    assert_ne!(old, kept);
    assert_eq!(pages::refresh_kit(&old), kept);
    let served = pages::seeded(&old, &json!({"rev": 1, "keys": {}, "write": true}));
    assert!(served.contains("__bipGuard") && !served.contains("__oldGuard") && served.contains("bip-store-seed"));
    assert!(served.contains("var TINT = \"wellness\";") && served.contains("window.Bip.store = store"));
    // without the store, without a tint, and a page not of ours: as they are
    let (plain, _) = pages::lock_with("<p>x</p>", "x", None);
    assert_eq!(pages::refresh_kit(&plain), plain);
    assert!(!pages::refresh_kit(&plain.replace("__bipGuard", "__x")).contains("window.Bip.store = store"));
    assert_eq!(pages::refresh_kit("<p>pas une page à nous</p>"), "<p>pas une page à nous</p>");
}
