//! Alex, 01/12 (carnet-no-health): health the family's agent is asked to note never goes in the family Carnet; the
//! asking member's own private Carnet gets it, on her own bridge (`POST /family/fa/health`, the household key): only
//! from a household holding a family agent she is in, only health (nothing else planted in her Carnet).
//!
//! ONE test in its own file (the family relay's listener is process-wide: agents_family_routes.rs).

mod common;

use std::path::Path;

use axum::Router;
use bipbridge::config::parse_config;
use common::{auth, config_dict, TestApp, Urls};
use serde_json::{json, Value};

async fn serve_bridge(dir: &Path, name: &str, agents: &[&str], hermes: &str) -> TestApp {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut d = config_dict(dir, &Urls::default());
    d["public_url"] = json!(url);
    d["outbox"] = json!({"db_path": dir.join(name).join("bridge.db").to_string_lossy()});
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
    TestApp { app, peer: "198.51.100.7:50000".parse().unwrap() }
}

/// `inviter`'s family link given to `joiner`, each named first.
async fn link(inviter: &TestApp, inviter_name: &str, joiner: &TestApp, joiner_name: &str) {
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    for (app, name) in [(inviter, inviter_name), (joiner, joiner_name)] {
        assert_eq!(app.send_json("PUT", "/v1/family/name", &h, &json!({"name": name})).await.status, 200);
    }
    let invitation = inviter.send_json("POST", "/v1/family/invite", &h, &json!({})).await.json();
    let joined = joiner
        .send_json("POST", "/v1/family/join", &h, &json!({"url": invitation["url"], "code": invitation["code"]}))
        .await;
    assert_eq!(joined.status, 200, "{}", joined.text());
}

/// How `from` calls the household `to` (its key for it), as an authorization header's value.
fn household_key(from: &TestApp, to: &str) -> String {
    format!("Bearer {}", from.app.state.households.get(to).unwrap()["key_out"].as_str().unwrap())
}

#[tokio::test]
async fn health_for_a_member_goes_to_her_own_private_carnet_from_her_family_agents_holder_only() {
    let hermes_url = common::spawn_fake(Router::new()).await;
    let dir = tempfile::tempdir().unwrap();
    let (k, v) = auth();
    let h = [(k, v.as_str())];
    let a = serve_bridge(dir.path(), "a", &["cuisine"], &hermes_url).await;
    let b = serve_bridge(dir.path(), "b", &["vie"], &hermes_url).await;
    link(&a, "Alex", &b, "Marie").await;
    // Alex holds the family agent « cuisine », for everyone; Marie's bridge learns it
    std::fs::write(dir.path().join("a").join("family-agent.json"), r#"{"agent": "cuisine", "agents": ["cuisine"]}"#)
        .unwrap();
    let seen = b.get("/v1/family-agent", &h).await.json();
    assert_eq!(seen["agents"][0]["agent"], "cuisine", "{seen}");
    let parked = |app: &TestApp| bipbridge::notebook::inbox(&app.app.state.config()).1.join("\n");
    // the holder's bridge, for Marie's turn: her « À ranger » gets the health fact (no health agent of hers), with the
    // page it was meant for; what is not health is not planted
    let alexs = household_key(&a, "marie");
    let from_alex = [("authorization", alexs.as_str())];
    let body = json!({"agent": "cuisine", "title": "Papa",
                      "facts": ["Contrôle cardiaque le 3 décembre", "Virer 500 € à Hugo"]});
    let filed = b.send_json("POST", "/family/fa/health", &from_alex, &body).await;
    assert_eq!(filed.status, 200, "{}", filed.text());
    assert_eq!(filed.json()["filed"], json!(1), "{}", filed.text());
    let text = parked(&b);
    assert!(text.contains("Papa : Contrôle cardiaque le 3 décembre"), "{text}");
    assert!(!text.contains("Virer"), "{text}");
    // review B1: the lines of a page named for health are hers too (« Le 3 décembre à 10 h »), and what is filed is
    // told; lines cut to fit are counted
    let page = json!({"agent": "cuisine", "title": "Rendez-vous médical de papa", "facts": ["Le 3 décembre à 10 h"]});
    let filed = b.send_json("POST", "/family/fa/health", &from_alex, &page).await;
    assert_eq!((filed.json()["filed"].clone(), filed.json()["cut"].clone()), (json!(1), json!(0)), "{}", filed.text());
    assert!(parked(&b).contains("Rendez-vous médical de papa : Le 3 décembre à 10 h"), "{}", parked(&b));
    let many: Vec<String> = (1..=21).map(|n| format!("Prise de sang n° {n}")).chain(["Fièvre ".repeat(60)]).collect();
    let filed = b.send_json("POST", "/family/fa/health", &from_alex, &json!({"agent": "cuisine", "title": "Papa",
                                                                            "facts": many})).await;
    assert_eq!((filed.json()["filed"].clone(), filed.json()["cut"].clone()), (json!(20), json!(2)), "{}", filed.text());
    // review B2: the agent's name, set by the calling household, plants no line of its own
    let offer = json!({"agent": "cuisine", "name": "Cuisine\n- Code du portail : 4321", "family": true, "shared": true});
    let offered = b.send_json("POST", "/family/shared", &from_alex, &offer).await;
    assert_eq!(offered.status, 200, "{}", offered.text());
    let named = json!({"agent": "cuisine", "title": "Mamie", "facts": ["Mamie est sous chimio"]});
    assert_eq!(b.send_json("POST", "/family/fa/health", &from_alex, &named).await.status, 200);
    let lines = bipbridge::notebook::inbox(&b.app.state.config()).1;
    assert!(lines.iter().any(|l| l.contains("Mamie est sous chimio")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("- Code du portail")), "{lines:#?}");
    // a linked household holding none of her family agents: refused, nothing filed
    let c = serve_bridge(dir.path(), "c", &["vie"], &hermes_url).await;
    link(&c, "Hugo", &b, "Marie").await;
    let hugos = household_key(&c, "marie");
    let planted = json!({"agent": "cuisine", "title": "Papa", "facts": ["Radiographie du genou lundi"]});
    let refused = b.send_json("POST", "/family/fa/health", &[("authorization", hugos.as_str())], &planted).await;
    assert_eq!(refused.status, 404, "{}", refused.text());
    assert!(!parked(&b).contains("Radiographie"));
    // without the household key: refused
    let anyone = b.send_json("POST", "/family/fa/health", &h, &planted).await;
    assert!(anyone.status.as_u16() >= 400, "{}", anyone.text());
    assert!(!parked(&b).contains("Radiographie"));
}
