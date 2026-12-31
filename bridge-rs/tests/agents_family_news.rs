//! Agents can only list the directory. Test delivery, history and expiry with pending cards from 1.3.2.

mod common;

use std::path::Path;

use axum::routing::any;
use axum::Router;
use bipbridge::config::parse_config;
use bipbridge::{agent_tools, family_news};
use common::{auth, config_dict, TestApp, Urls};
use indexmap::IndexMap;
use serde_json::{json, Value};

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

async fn serve_bridge(dir: &Path, name: &str, agents: &[&str], hermes: &str) -> (String, TestApp) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut d = config_dict(dir, &Urls::default());
    d["public_url"] = json!(url);
    d["outbox"] = json!({"db_path": s(&dir.join(name).join("bridge.db"))});
    let mut table = serde_json::Map::new();
    for a in agents {
        let title = format!("{}{}", a[..1].to_uppercase(), &a[1..]);
        table.insert(
            title,
            json!({"hermes_url": format!("{hermes}/{name}/p/{a}"), "hermes_key": format!("{a}-key-{}", "x".repeat(24))}),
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
    (url, TestApp { app, peer: "198.51.100.7:50000".parse().unwrap() })
}

/// The agent's own MCP token (as `agent_tools::register` would have given it).
fn give_token(app: &TestApp, agent: &str, token: &str) {
    let config = app.app.state.config();
    let mut tokens: IndexMap<String, String> = agent_tools::load_tokens(&config);
    tokens.insert(agent.into(), agent_tools::digest(token));
    agent_tools::save_tokens(&config, &tokens).unwrap();
}

async fn mcp(app: &TestApp, token: &str, method: &str, params: Value) -> Value {
    let bearer = format!("Bearer {token}");
    let answer = app
        .send_json(
            "POST",
            "/v1/agent-tools/mcp",
            &[("authorization", &bearer)],
            &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    answer.json()["result"].clone()
}

fn tool_names(result: &Value) -> Vec<String> {
    result["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

fn text_of(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap_or("").to_string()
}

/// A card already on disk at upgrade, leaving any earlier history and notes intact.
fn pending(app: &TestApp, to: Value, text: &str, created: f64) -> Value {
    let path = Path::new(&app.app.state.config().data_dir()).join("family-news.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut data: Value = std::fs::read(&path).ok().map(|b| serde_json::from_slice(&b).unwrap())
        .unwrap_or_else(|| json!({"proposals": []}));
    let card = json!({"id": bipbridge::py::token_hex(6), "agent": "vie", "to": [to], "text": text, "created": created});
    data["proposals"].as_array_mut().unwrap().push(card.clone());
    std::fs::write(path, data.to_string()).unwrap();
    card
}

#[tokio::test]
async fn told_only_after_the_person_says_so() {
    let hermes = common::spawn_fake(Router::new().fallback(any(|| async { axum::Json(json!({"ok": true})) }))).await;
    let dir = tempfile::tempdir().unwrap();
    let (_, a) = serve_bridge(dir.path(), "a", &["vie"], &hermes).await;
    let (_, b) = serve_bridge(dir.path(), "b", &["cuisine", "budget"], &hermes).await;
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    give_token(&a, "vie", "vie-token");

    // No household linked: no family tools, and the tool says so if called anyway.
    assert!(!tool_names(&mcp(&a, "vie-token", "tools/list", json!({})).await).contains(&"tell_family".to_string()));
    let alone = mcp(
        &a,
        "vie-token",
        "tools/call",
        json!({"name": "tell_family", "arguments": {"to": ["lea"], "message": "x"}}),
    )
    .await;
    assert!(common::refused(&alone) || alone["isError"] == true, "{alone}");
    let before = agent_tools::tools_url(&a.app.state.config());

    // Linked (Alex invites, Léa joins).
    assert_eq!(a.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Alex"})).await.status, 200);
    assert_eq!(b.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Léa"})).await.status, 200);
    let invitation = a.send_json("POST", "/v1/family/invite", &h, &json!({"days": 7})).await.json();
    let joined = b
        .send_json("POST", "/v1/family/join", &h, &json!({"url": invitation["url"], "code": invitation["code"]}))
        .await;
    assert_eq!(joined.status, 200, "{}", joined.text());
    let names = tool_names(&mcp(&a, "vie-token", "tools/list", json!({})).await);
    assert!(!names.contains(&"tell_family".to_string()) && names.contains(&"family_members".to_string()));
    assert_ne!(agent_tools::tools_url(&a.app.state.config()), before); // Hermes fetches the new list
    let listed = text_of(&mcp(&a, "vie-token", "tools/call", json!({"name": "family_members", "arguments": {}})).await);
    // no link on either side: the person only, none of her agents offered
    assert!(listed.contains("Léa (`lea`)") && !listed.contains("cuisine__lea"), "{listed}");

    // Even a direct call with a live token and a linked household cannot make a card.
    let proposed = mcp(
        &a,
        "vie-token",
        "tools/call",
        json!({"name": "tell_family", "arguments": {"to": ["lea"], "message": "Je commande à manger ce midi, tu veux quelque chose ?"}}),
    )
    .await;
    assert!(common::refused(&proposed) || proposed["isError"] == true, "{proposed}");
    assert_eq!(a.get("/v1/family/news", &h).await.json()["proposals"], json!([]));
    let linked = &a.app.state.households.public()[0];
    let person = json!({"id": linked["id"], "name": linked["name"]});
    pending(&a, person.clone(), "Déjeuner ?", bipbridge::py::time_time());
    let news = a.get("/v1/family/news?agent=vie", &h).await.json();
    assert_eq!(news["linked"], true);
    let proposal = news["proposals"][0].clone();
    assert_eq!(proposal["to"], json!([{"id": "lea", "name": "Léa"}]));
    assert_eq!(b.get("/v1/family/news", &h).await.json()["received"], json!([]));
    // « Envoyer », the words changed: Léa gets it (a card in her first agent's conversation, a push); no link from
    // Vie to any of her agents, so none of them reads it (option B, 19/11).
    let id = proposal["id"].as_str().unwrap();
    let sent = a
        .send_json(
            "POST",
            &format!("/v1/family/proposals/{id}/send"),
            &h,
            &json!({"text": "Je commande des pizzas ce midi !"}),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.text());
    assert_eq!(sent.json(), json!({"sent": ["Léa"], "failed": []}));
    assert_eq!(a.get("/v1/family/news?agent=vie", &h).await.json()["proposals"], json!([]));
    let received = b.get("/v1/family/news?agent=cuisine", &h).await.json()["received"].clone();
    assert_eq!(received[0]["from"], "Alex");
    assert_eq!(received[0]["from_agent"], "Vie");
    assert_eq!(received[0]["text"], "Je commande des pizzas ce midi !");
    assert_eq!(received[0]["told"], false);
    let (now, note) = common::split_now(&common::notes(&b, "cuisine", "s1", "").await);
    assert!(now.is_some(), "the current time first");
    assert_eq!(note, "", "Cuisine reads nothing of it");
    // the sender's agent knows it went
    assert!(common::notes(&a, "vie", "s2", "").await.contains("passed on to Léa"));
    // closed by Léa
    let rid = received[0]["id"].as_str().unwrap();
    assert_eq!(b.request("POST", &format!("/v1/family/received/{rid}/seen"), &h, None).await.status, 200);
    assert_eq!(b.get("/v1/family/news?agent=cuisine", &h).await.json()["received"], json!([]));

    // A second old proposal can still be dismissed.
    pending(&a, person, "Loyer payé", bipbridge::py::time_time());
    let second = a.get("/v1/family/news", &h).await.json()["proposals"][0].clone();
    assert_eq!(second["to"], json!([{"id": "lea", "name": "Léa"}]));
    let sid = second["id"].as_str().unwrap();
    assert_eq!(a.request("DELETE", &format!("/v1/family/proposals/{sid}"), &h, None).await.status, 200);
    assert_eq!(a.get("/v1/family/news", &h).await.json()["proposals"], json!([]));
    assert_eq!(b.get("/v1/family/news?agent=budget", &h).await.json()["received"], json!([]));
    assert!(common::notes(&a, "vie", "s2", "").await.contains("chose not to pass on"));
    assert_eq!(a.request("DELETE", &format!("/v1/family/proposals/{sid}"), &h, None).await.status, 404);

    // The receiving route wants the household's own key.
    let bad = b.send_json("POST", "/family/tell", &[("authorization", "Bearer nope")], &json!({"text": "hi"})).await;
    assert_eq!(bad.status, 401);
    let none = b.send_json("POST", "/family/tell", &[], &json!({"text": "hi"})).await;
    assert_eq!(none.status, 401);
    assert_eq!(b.get("/v1/family/news", &h).await.json()["received"].as_array().unwrap().len(), 0);

    // « Nouvelles passées »: what went, what was refused (Alex's side), what came in (Léa's), the newest first.
    let past = a.get("/v1/family/history", &h).await.json();
    assert_eq!(past["more"], false);
    let items = past["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{past}");
    assert_eq!(items[0]["state"], "refused");
    assert_eq!(items[0]["household_name"], "Léa");
    assert_eq!(items[0]["other_agent"], Value::Null);
    assert_eq!(items[0]["text"], "Loyer payé");
    assert_eq!(items[1]["state"], "sent");
    assert_eq!(items[1]["direction"], "sent");
    assert_eq!(items[1]["agent"], "vie");
    assert_eq!(items[1]["agent_name"], "Vie");
    assert_eq!(items[1]["household"], "lea");
    assert_eq!(items[1]["other_agent"], Value::Null);
    assert_eq!(items[1]["text"], "Je commande des pizzas ce midi !");
    let page = a.get("/v1/family/history?limit=1", &h).await.json();
    assert_eq!((page["items"].as_array().unwrap().len(), page["more"].clone()), (1, json!(true)));
    let before = page["items"][0]["at"].as_f64().unwrap();
    let next = a.get(&format!("/v1/family/history?limit=1&before={before}"), &h).await.json();
    assert_eq!(next["items"][0]["state"], "sent");
    let theirs = b.get("/v1/family/history?direction=received", &h).await.json();
    assert_eq!(theirs["items"][0]["household_name"], "Alex");
    assert_eq!(theirs["items"][0]["other_agent"], "Vie");
    assert_eq!(theirs["items"][0]["agent"], "cuisine");
    assert_eq!(theirs["items"][0]["state"], "received");
    assert_eq!(b.get("/v1/family/history?direction=sent", &h).await.json()["items"], json!([]));
    assert_eq!(b.get("/v1/family/history?direction=x", &h).await.status, 422);

    // Unlinked: the directory goes.
    assert_eq!(b.request("DELETE", "/v1/family/alex", &h, None).await.status, 204);
    assert_eq!(a.request("DELETE", "/v1/family/lea", &h, None).await.status, 204);
    assert!(!tool_names(&mcp(&a, "vie-token", "tools/list", json!({})).await).contains(&"family_members".to_string()));
}

#[tokio::test]
async fn a_households_message_reaches_an_agent_only_along_its_persons_link() {
    // Audit 11/11, PI-11: a linked household's key put up to 1,000 characters into the next turn of ANY agent it
    // named here. Option B (Alex 19/11): the person always gets the card; an agent reads it only along her link from
    // the sending agent (`sender__household` → agent), whatever the sender names.
    let hermes = common::spawn_fake(Router::new().fallback(any(|| async { axum::Json(json!({"ok": true})) }))).await;
    let dir = tempfile::tempdir().unwrap();
    let (_, a) = serve_bridge(dir.path(), "a", &["vie"], &hermes).await;
    let (_, b) = serve_bridge(dir.path(), "b", &["cuisine", "budget"], &hermes).await;
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    assert_eq!(a.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Alex"})).await.status, 200);
    assert_eq!(b.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Léa"})).await.status, 200);
    let invitation = a.send_json("POST", "/v1/family/invite", &h, &json!({"days": 7})).await.json();
    let joined = b
        .send_json("POST", "/v1/family/join", &h, &json!({"url": invitation["url"], "code": invitation["code"]}))
        .await;
    assert_eq!(joined.status, 200, "{}", joined.text());
    let key = a.app.state.households.get("lea").unwrap()["key_out"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {key}");
    let theirs = [("authorization", bearer.as_str())];
    let received = |agent: &'static str| {
        let b = &b;
        async move { b.get(&format!("/v1/family/news?agent={agent}"), &h).await.json()["received"].clone() }
    };
    let note = |agent: &'static str| {
        let b = &b;
        async move { common::without_now(&common::notes(b, agent, "s1", "").await) }
    };
    let tell = |body: Value| {
        let (b, theirs) = (&b, &theirs);
        async move {
            let told = b.send_json("POST", "/family/tell", theirs, &body).await;
            assert_eq!(told.status, 200, "{}", told.text());
            told.json()
        }
    };

    // no link: to the household, or naming any agent (the first, another, one that isn't there), the same answer:
    // a card in her first agent's conversation, no agent reads it
    for wanted in [Value::Null, json!("cuisine"), json!("budget"), json!("personne")] {
        let answer = tell(json!({"agent": wanted, "sender": "vie", "text": format!("Pas de lien ({wanted})")})).await;
        assert_eq!(answer, json!({"ok": true, "told": false}), "{wanted}");
    }
    let cards = received("cuisine").await;
    assert_eq!(cards.as_array().unwrap().len(), 4);
    assert!(cards.as_array().unwrap().iter().all(|c| c["told"] == false));
    assert_eq!(received("budget").await, json!([]));
    assert_eq!(note("cuisine").await, "", "nothing noted for its turn");
    assert_eq!(note("budget").await, "");

    // Alex's agents may write to Budget, and Léa agrees (rules.rs: both sides, per household): Budget reads their
    // news, only when named
    let out = json!({"way": "out", "mode": "only", "agents": ["budget"]});
    assert_eq!(a.send_json("PUT", "/v1/agent-rules/households/lea", &h, &out).await.status, 200);
    assert_eq!(common::set_links(&b, &h, &[("vie__alex", "budget")]).await, 200);
    let listed = b.get("/family/agents", &theirs).await.json();
    let told_by: Vec<(String, Value)> = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["id"].as_str().unwrap().into(), a["told_by"].clone()))
        .collect();
    assert_eq!(told_by, [("cuisine".to_string(), json!([])), ("budget".to_string(), json!(["*"]))]);
    let answer = tell(json!({"agent": "budget", "sender": "vie", "text": "Loyer payé"})).await;
    assert_eq!(answer, json!({"ok": true, "told": true}));
    assert_eq!(received("budget").await[0]["text"], "Loyer payé");
    assert_eq!(received("budget").await[0]["told"], true);
    let budget = note("budget").await;
    assert!(budget.contains("Alex: « Loyer payé »"), "{budget}");
    // another sender of that household reads it too (the rule is per household); no sender, or Budget not named:
    // the card only
    assert_eq!(tell(json!({"agent": "budget", "sender": "jardin", "text": "Autre agent"})).await["told"], true);
    assert!(note("budget").await.contains("Alex: « Autre agent »"));
    for body in [
        json!({"agent": "budget", "text": "Sans signataire"}),
        json!({"agent": null, "sender": "vie", "text": "Au foyer"}),
    ] {
        assert_eq!(tell(body.clone()).await["told"], false, "{body}");
    }
    assert_eq!(received("budget").await.as_array().unwrap().len(), 2);
    assert_eq!(note("budget").await, "");

    // shared with Alex's household but not linked: still the card only
    let body = json!({"households": ["alex"], "confirmed": true});
    let shared = b.send_json("PUT", "/v1/agents/cuisine/shares", &h, &body).await;
    assert_eq!(shared.status, 200, "{}", shared.text());
    assert_eq!(tell(json!({"agent": "cuisine", "sender": "vie", "text": "Partagé"})).await["told"], false);
    assert_eq!(note("cuisine").await, "");

    // Older bridges still see the same allowed links.
    let members = family_news::members(&reqwest::Client::new(), &a.app.state.config()).await;
    assert!(members[0].takes("budget", "vie") && !members[0].takes("cuisine", "vie"));
}

#[tokio::test]
async fn a_proposal_waits_a_day_and_an_unreachable_family_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_, a) = serve_bridge(dir.path(), "a", &["vie"], "http://127.0.0.1:9").await;
    let config = a.app.state.config();
    // A household whose bridge does not answer.
    let households = bipbridge::households::Households::new(&bipbridge::households::path_for(&config));
    households.set_name("Alex").unwrap();
    households.joined("Léa", "http://127.0.0.1:9", &"o".repeat(40), &"i".repeat(40), None).unwrap();
    let linked = &a.app.state.households.public()[0];
    let person = json!({"id": linked["id"], "name": linked["name"]});
    let now = bipbridge::py::time_time();
    let old = pending(&a, person.clone(), "hier", now - 25.0 * 3600.0);
    let fresh = pending(&a, person, "aujourd'hui", now);
    let news = family_news::news(&config, None, now);
    let ids: Vec<&str> = news["proposals"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [fresh["id"].as_str().unwrap()]); // the day-old one is gone
    assert!(ids.iter().all(|i| *i != old["id"].as_str().unwrap()));
    // Nobody reached: 502, the proposal stays for « Envoyer » again.
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let id = fresh["id"].as_str().unwrap();
    assert_eq!(a.request("POST", &format!("/v1/family/proposals/{id}/send"), &h, None).await.status, 502);
    assert_eq!(family_news::news(&config, None, now)["proposals"].as_array().unwrap().len(), 1);
}

/// Alex, 19/11 ~13:38: in Vie's « Peut écrire aux agents de Chi », « Tous » and « Bip » OFF (only Vie → Famille, his
/// own family agent, ON); Chi had allowed nothing either. After « Envoyer » on a pending card, Chi's Bip, her
/// first agent, got Vie's words in its next turn. Option B (Alex 19/11): Chi always gets the card, her agent reads
/// it only along both links (Vie → Bip on Alex's side, Vie (Alex) → Bip on hers).
#[tokio::test]
async fn family_news_reach_the_relatives_agent_only_along_both_links() {
    let hermes = common::spawn_fake(Router::new().fallback(any(|| async { axum::Json(json!({"ok": true})) }))).await;
    let dir = tempfile::tempdir().unwrap();
    let (_, alex) = serve_bridge(dir.path(), "a", &["vie", "famille"], &hermes).await;
    let (_, chi) = serve_bridge(dir.path(), "b", &["bip", "cuisine"], &hermes).await;
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    assert_eq!(alex.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Alex"})).await.status, 200);
    assert_eq!(chi.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Chi"})).await.status, 200);
    let invitation = alex.send_json("POST", "/v1/family/invite", &h, &json!({"days": 7})).await.json();
    let joined = chi
        .send_json("POST", "/v1/family/join", &h, &json!({"url": invitation["url"], "code": invitation["code"]}))
        .await;
    assert_eq!(joined.status, 200, "{}", joined.text());
    let links = |app: &'static str, pairs: Value| {
        let target = if app == "alex" { &alex } else { &chi };
        async move {
            let owned: Vec<(String, String)> = pairs
                .as_array()
                .unwrap()
                .iter()
                .map(|p| (p["from"].as_str().unwrap().to_string(), p["to"].as_str().unwrap().to_string()))
                .collect();
            let pairs: Vec<(&str, &str)> = owned.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            assert_eq!(common::set_links(target, &h, &pairs).await, 200);
        }
    };
    // Send an old card through the retained route.
    let tell = |to: Value, text: &'static str| {
        let alex = &alex;
        async move {
            let proposal = pending(alex, to, text, bipbridge::py::time_time());
            let id = proposal["id"].as_str().unwrap();
            let sent = alex.send_json("POST", &format!("/v1/family/proposals/{id}/send"), &h, &json!({})).await;
            assert_eq!(sent.json(), json!({"sent": ["Chi"], "failed": []}));
        }
    };
    let card = |agent: &'static str| {
        let chi = &chi;
        async move { chi.get(&format!("/v1/family/news?agent={agent}"), &h).await.json()["received"].clone() }
    };
    let note = |agent: &'static str| {
        let chi = &chi;
        async move { common::without_now(&common::notes(chi, agent, "s1", "").await) }
    };

    // 1. Alex's case: Vie → Famille only, nothing on Chi's side. Named or not, Chi only: a card in Bip's
    //    conversation (her first agent), told: false; Bip reads nothing.
    links("alex", json!([{"from": "vie", "to": "famille"}])).await;
    let person = json!({"id": "chi", "name": "Chi"});
    let both = json!({"id": "bip__chi", "name": "Chi", "agent": "Bip"});
    tell(both.clone(), "Mot de Vie pour Bip").await;
    tell(person, "Mot de Vie pour Chi").await;
    let cards = card("bip").await;
    assert_eq!(cards.as_array().unwrap().len(), 2, "{cards}");
    assert!(cards.as_array().unwrap().iter().all(|c| c["told"] == false && c["from_agent"] == "Vie"));
    assert_eq!(note("bip").await, "", "Chi's Bip got Vie's words without a link");

    // 2. Both links on: the card names Chi and Bip, Bip reads it
    links("alex", json!([{"from": "vie", "to": "famille"}, {"from": "vie", "to": "bip__chi"}])).await;
    links("chi", json!([{"from": "vie__alex", "to": "bip"}])).await;
    tell(both.clone(), "Je rentre tard").await;
    assert_eq!(card("bip").await[2]["told"], true);
    assert!(note("bip").await.contains("Alex (through their agent Vie): « Je rentre tard »"));

    // 3. Vie names Cuisine: allowed on Alex's side only. Chi only, Cuisine reads nothing
    links("alex", json!([{"from": "vie", "to": "bip__chi"}, {"from": "vie", "to": "cuisine__chi"}])).await;
    tell(json!({"id": "cuisine__chi", "name": "Chi", "agent": "Cuisine"}), "Pour Cuisine").await;
    assert_eq!(card("cuisine").await, json!([]));
    assert_eq!(note("cuisine").await, "");
    assert_eq!(card("bip").await[3]["told"], false);
    assert_eq!(note("bip").await, "", "sent to Chi, not to Bip: Bip reads nothing either");

    // 3b. Chi turns hers off after the proposal was made: sent anyway to Chi only (her side checks again)
    pending(&alex, both, "Avant le changement", bipbridge::py::time_time());
    links("chi", json!([])).await;
    let proposal = alex.get("/v1/family/news?agent=vie", &h).await.json()["proposals"][0].clone();
    assert_eq!(proposal["to"][0]["agent"], "Bip");
    let id = proposal["id"].as_str().unwrap();
    assert_eq!(alex.send_json("POST", &format!("/v1/family/proposals/{id}/send"), &h, &json!({})).await.status, 200);
    assert_eq!(card("bip").await[4]["told"], false);
    assert_eq!(note("bip").await, "");
}

/// Review 1 (19/11): Alex turns Vie → Bip (Chi) OFF on his side after Vie proposed it (« Chi et Bip » on the card),
/// Chi's side still ON: at « Envoyer » his bridge names no agent any more, so Chi gets the card only and Bip reads
/// nothing (family_news.rs `send`, `sends_to` checked again).
#[tokio::test]
async fn review_the_senders_link_turned_off_before_envoyer_tells_the_person_only() {
    let hermes = common::spawn_fake(Router::new().fallback(any(|| async { axum::Json(json!({"ok": true})) }))).await;
    let dir = tempfile::tempdir().unwrap();
    let (_, alex) = serve_bridge(dir.path(), "a", &["vie"], &hermes).await;
    let (_, chi) = serve_bridge(dir.path(), "b", &["bip", "cuisine"], &hermes).await;
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    assert_eq!(alex.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Alex"})).await.status, 200);
    assert_eq!(chi.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Chi"})).await.status, 200);
    let invitation = alex.send_json("POST", "/v1/family/invite", &h, &json!({"days": 7})).await.json();
    let joined = chi
        .send_json("POST", "/v1/family/join", &h, &json!({"url": invitation["url"], "code": invitation["code"]}))
        .await;
    assert_eq!(joined.status, 200, "{}", joined.text());
    assert_eq!(common::set_links(&alex, &h, &[("vie", "bip__chi")]).await, 200);
    assert_eq!(common::set_links(&chi, &h, &[("vie__alex", "bip")]).await, 200);
    pending(&alex, json!({"id": "bip__chi", "name": "Chi", "agent": "Bip"}), "Avant que je coupe", bipbridge::py::time_time());
    let proposal = alex.get("/v1/family/news?agent=vie", &h).await.json()["proposals"][0].clone();
    assert_eq!(proposal["to"], json!([{"id": "bip__chi", "name": "Chi", "agent": "Bip"}]));
    // Alex turns his side off, then « Envoyer »
    assert_eq!(common::set_links(&alex, &h, &[]).await, 200);
    let id = proposal["id"].as_str().unwrap();
    let sent = alex.send_json("POST", &format!("/v1/family/proposals/{id}/send"), &h, &json!({})).await;
    assert_eq!(sent.json(), json!({"sent": ["Chi"], "failed": []}));
    let cards = chi.get("/v1/family/news?agent=bip", &h).await.json()["received"].clone();
    assert_eq!(cards.as_array().unwrap().len(), 1, "{cards}");
    assert_eq!(cards[0]["told"], false);
    assert_eq!(common::without_now(&common::notes(&chi, "bip", "s1", "").await), "", "Bip read it without Alex's link");
}

/// Review 1 (19/11), finding: when Bip did not read it (a link turned off between the proposal and « Envoyer », on
/// either side), Alex's « Nouvelles passées » still says it went to « Chi (Bip) »: `send` ignores the receiver's
/// `told` and `recipient_end` takes the proposal's agent. Expected: no other agent on that line. Fails on e7776c5cf.
#[tokio::test]
async fn review_past_news_name_the_relatives_agent_only_when_it_read_it() {
    let hermes = common::spawn_fake(Router::new().fallback(any(|| async { axum::Json(json!({"ok": true})) }))).await;
    let dir = tempfile::tempdir().unwrap();
    let (_, alex) = serve_bridge(dir.path(), "a", &["vie"], &hermes).await;
    let (_, chi) = serve_bridge(dir.path(), "b", &["bip"], &hermes).await;
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    assert_eq!(alex.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Alex"})).await.status, 200);
    assert_eq!(chi.send_json("PUT", "/v1/family/name", &h, &json!({"name": "Chi"})).await.status, 200);
    let invitation = alex.send_json("POST", "/v1/family/invite", &h, &json!({"days": 7})).await.json();
    let joined = chi
        .send_json("POST", "/v1/family/join", &h, &json!({"url": invitation["url"], "code": invitation["code"]}))
        .await;
    assert_eq!(joined.status, 200, "{}", joined.text());
    assert_eq!(common::set_links(&alex, &h, &[("vie", "bip__chi")]).await, 200);
    assert_eq!(common::set_links(&chi, &h, &[("vie__alex", "bip")]).await, 200);
    pending(&alex, json!({"id": "bip__chi", "name": "Chi", "agent": "Bip"}), "Je rentre tard", bipbridge::py::time_time());
    // Chi turns hers off before Alex's « Envoyer »
    assert_eq!(common::set_links(&chi, &h, &[]).await, 200);
    let proposal = alex.get("/v1/family/news?agent=vie", &h).await.json()["proposals"][0].clone();
    let id = proposal["id"].as_str().unwrap();
    assert_eq!(alex.send_json("POST", &format!("/v1/family/proposals/{id}/send"), &h, &json!({})).await.status, 200);
    assert_eq!(chi.get("/v1/family/news?agent=bip", &h).await.json()["received"][0]["told"], false);
    let past = alex.get("/v1/family/history", &h).await.json();
    assert_eq!(past["items"][0]["other_agent"], Value::Null, "« Chi (Bip) » though Bip did not get it: {past}");
}
