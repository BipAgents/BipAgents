//! tests/test_desktop.py: the routes (the protocol pieces are unit tests in src/desktop.rs).

mod common;

use common::{auth, config, TestApp, Urls};

#[tokio::test]
async fn routes() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (name, key) = auth();
    let headers = [(name, key.as_str())];
    // set up by hand, no viewer page
    assert_eq!(app.request("POST", "/v1/agents/wellness/desktop", &headers, None).await.status, 409);
    assert_eq!(app.request("POST", "/v1/agents/nobody/desktop", &headers, None).await.status, 404);
    assert_eq!(app.request("POST", "/v1/agents/wellness/desktop", &[], None).await.status, 401);
    assert_eq!(app.get("/desktop/nope/", &[]).await.status, 404);
    assert_eq!(app.get("/desktop/static/novnc/core/rfb.js", &[]).await.status, 200);
}

/// Review of 09/12 (« Prendre la main » on a background task's browser): one browser for a view's picture and its
/// hold, named by its ticket. Opened plainly (a card's take-over, the Bureau): the agent's own, even while a task
/// browses; opened by the conversation's « Voir » for work in the background (`follow`): the task's own. Taking over
/// with a view's ticket holds THAT browser — never the agent's (its secrets' and payments' waits read the agent's) —
/// and a task gone meanwhile is nothing to take; its hold is forgotten.
#[tokio::test]
async fn a_view_holds_the_browser_its_ticket_shows_and_a_card_the_agents_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("browsers");
    let mut data = common::config_dict(dir.path(), &Urls::default());
    // always on (no wake to wait for); no such container: what the engine is asked fails at once, the holds are the
    // bridge's to tell
    data["browser"] = serde_json::json!({"enabled": true, "runtime": "podman", "idle_minutes": 0,
                                         "root": root.to_string_lossy()});
    data["agents"]["Wellness"]["desktop_vnc"] = serde_json::json!("tcp://127.0.0.1:1");
    let config = bipbridge::config::parse_config(&data, None).unwrap();
    let task = "wellness--t00000000000a";
    for (name, cdp) in [("wellness", 47001), (task, 47003)] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("ports.json"), format!("{{\"cdp\": {cdp}, \"vnc\": {}}}\n", cdp + 1)).unwrap();
    }
    std::fs::write(root.join(task).join("busy"), "").unwrap(); // the task browses now
    let app = TestApp::new(config);
    let (name, key) = auth();
    let h = [(name, key.as_str())];
    let ticket_of = |v: &serde_json::Value| {
        v["page_path"].as_str().unwrap().trim_start_matches("desktop/").trim_end_matches("/page/").to_string()
    };
    let held = |app: &TestApp, browser: &str| {
        app.app.state.desktop_control.lock().unwrap().get(browser).copied().unwrap_or(false)
    };
    // plainly: the agent's own; following: the task's
    let own = app.send_json("POST", "/v1/agents/wellness/desktop", &h, &serde_json::json!({})).await.json();
    assert_eq!(own["task"], false, "{own}");
    let follow = app.send_json("POST", "/v1/agents/wellness/desktop", &h, &serde_json::json!({"follow": true})).await.json();
    assert_eq!(follow["task"], true, "{follow}");
    assert_eq!(follow["path"].as_str().unwrap(), format!("desktop/{}/", ticket_of(&follow)), "one browser for both");
    assert_eq!(app.get("/v1/agents/wellness/desktop/state?follow=1", &h).await.json()["task"], true);
    assert_eq!(app.get("/v1/agents/wellness/desktop/state", &h).await.json()["task"], false);
    // the task's view takes over: the task's browser held, not the agent's
    let take = serde_json::json!({"take": true, "ticket": ticket_of(&follow)});
    assert_eq!(app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &take).await.json()["you_hold"], true);
    assert!(held(&app, task) && !held(&app, "wellness"));
    assert_eq!(app.get("/v1/agents/wellness/desktop/state?follow=1", &h).await.json()["you_hold"], true);
    assert_eq!(app.get("/v1/agents/wellness/desktop/state", &h).await.json()["you_hold"], false);
    // the view's page and its reader reach the task's browser (no Chrome here: « not running », never « no page view »)
    let t = ticket_of(&follow);
    assert_eq!(app.get(&format!("/desktop/{t}/"), &[]).await.status, 200);
    let read = app.get(&format!("/desktop/{t}/page/reader"), &[]).await;
    assert_eq!(read.json()["detail"]["code"], "not_running", "{}", read.text());
    // the main agent starting to browse meanwhile changes nothing: handed back through the same ticket
    std::fs::write(root.join("wellness").join("busy"), "").unwrap();
    let give = serde_json::json!({"take": false, "ticket": t});
    assert_eq!(app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &give).await.json()["you_hold"], false);
    assert!(!held(&app, task) && !held(&app, "wellness"));
    // Final review of 09/12: handed back more than ten minutes after the view opened (its page's TICKET_SECONDS past,
    // the stream never refreshing it): still the browser that view shows, never the agent's in its place
    app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": true, "ticket": t})).await;
    assert!(held(&app, task));
    {
        let mut items = app.app.state.desktop_tickets.items.lock().unwrap();
        let entry = items.get_mut(&t).unwrap();
        entry.1 -= 3600.0; // its page's time long past
        entry.2 -= 3600.0;
    }
    assert!(app.app.state.desktop_tickets.agent(&t).is_none(), "no page opens with it any more");
    let late = app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &give).await;
    assert_eq!(late.json()["you_hold"], false, "{}", late.text());
    assert!(!held(&app, task) && !held(&app, "wellness"));
    // past the view's whole life (or unknown): refused in plain terms, nothing released in its place
    app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": true})).await;
    assert!(held(&app, "wellness"));
    app.app.state.desktop_tickets.items.lock().unwrap().get_mut(&t).unwrap().2 -=
        bipbridge::desktop::TICKET_MAX_SECONDS;
    let gone = app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &give).await;
    assert_eq!((gone.status.as_u16(), gone.json()["detail"]["code"].clone()), (409, serde_json::json!("view_expired")));
    let unknown = serde_json::json!({"take": false, "ticket": "nope"});
    assert_eq!(app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &unknown).await.status, 409);
    assert!(held(&app, "wellness"), "the agent's own never released in its place");
    app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": false})).await;
    // a card's take-over (no ticket, or the plain view's): the agent's own
    let card = serde_json::json!({"take": true, "ticket": ticket_of(&own)});
    app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &card).await;
    assert!(held(&app, "wellness") && !held(&app, task));
    app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": false})).await;
    assert!(!held(&app, "wellness"));
    // another agent's ticket is never this agent's browser
    assert!(bipbridge::desktop::ticket_browser(&app.app.state, &t, "wellnes").is_none());
    // the task ends while held: its hold forgotten, nothing left to take
    std::fs::write(root.join(task).join("busy"), "").unwrap();
    std::fs::remove_file(root.join("wellness").join("busy")).unwrap();
    let again = app.send_json("POST", "/v1/agents/wellness/desktop", &h, &serde_json::json!({"follow": true})).await.json();
    assert_eq!(again["task"], true, "{again}");
    let take = serde_json::json!({"take": true, "ticket": ticket_of(&again)});
    app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &take).await;
    assert!(held(&app, task));
    std::fs::remove_dir_all(root.join(task)).unwrap();
    assert_eq!(app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &take).await.status, 409);
    app.get("/v1/agents/wellness/desktop/state?follow=1", &h).await;
    assert!(!app.app.state.desktop_control.lock().unwrap().contains_key(task));
}

/// B1 (Bloquant, regression #25.1): while a task waits on a CAPTCHA (`hand.wait`), a card take-over
/// (« Je le taperai moi-même » / « Payer dans le navigateur de l'agent ») requesting `own: true` MUST open the
/// agent's own browser (`task: false`), NEVER the task's ephemeral browser, and handing back via that ticket MUST
/// fire `secrets::hand_given_back` and release `card_pay::person_holds`!
#[tokio::test]
async fn c2_b1_own_takeover_never_opens_a_waiting_tasks_browser_and_wakes_secrets_on_handback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("browsers");
    let mut data = common::config_dict(dir.path(), &Urls::default());
    data["browser"] = serde_json::json!({"enabled": true, "runtime": "podman", "idle_minutes": 0,
                                         "root": root.to_string_lossy()});
    data["agents"]["Wellness"]["desktop_vnc"] = serde_json::json!("tcp://127.0.0.1:1");
    let config = bipbridge::config::parse_config(&data, None).unwrap();
    let task = "wellness--t00000000000b";
    for (name, cdp) in [("wellness", 47011), (task, 47013)] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("ports.json"), format!("{{\"cdp\": {cdp}, \"vnc\": {}}}\n", cdp + 1)).unwrap();
    }
    // Task waits on a CAPTCHA
    std::fs::write(root.join(task).join(bipbridge::browser_mcp::HAND_WAIT_FILE), "vinted.fr").unwrap();
    let app = TestApp::new(config);
    let (name, key) = auth();
    let h = [(name, key.as_str())];
    let ticket_of = |v: &serde_json::Value| {
        v["page_path"].as_str().unwrap().trim_start_matches("desktop/").trim_end_matches("/page/").to_string()
    };

    // Top Bureau button (`follow: false, own: false`): still opens the waiting task (#25.1)
    let bureau = app.send_json("POST", "/v1/agents/wellness/desktop", &h, &serde_json::json!({"follow": false})).await.json();
    assert_eq!(bureau["task"], true, "top Bureau should still show the waiting task: {bureau}");

    // Card take-over (« Je le taperai moi-même » / payment): `own: true` MUST open agent's own browser (`task: false`)
    let card_view = app
        .send_json("POST", "/v1/agents/wellness/desktop", &h, &serde_json::json!({"follow": false, "own": true}))
        .await
        .json();
    assert_eq!(card_view["task"], false, "B1 regression: card take-over opened task's ephemeral browser! {card_view}");
    let state_own = app.get("/v1/agents/wellness/desktop/state?own=1", &h).await.json();
    assert_eq!(state_own["task"], false, "GET /desktop/state?own=1 must report agent's own browser: {state_own}");

    // Take over and hand back using that ticket: MUST trigger `secrets::hand_given_back("wellness")`
    let ticket = ticket_of(&card_view);
    let since = bipbridge::py::time_time() + 0.001;
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(
        app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": true, "ticket": ticket}))
            .await
            .json()["you_hold"],
        true
    );
    assert_eq!(
        app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": false, "ticket": ticket}))
            .await
            .json()["you_hold"],
        false
    );
    assert!(
        bipbridge::secrets::given_back_since("wellness", since),
        "B1 regression: handing back from own-browser ticket never woke secrets::hand_given_back!"
    );
}

/// N4 + D4: a hold taken from the conversation (`follow=1`) NEVER hijacks the top Bureau (`/desktop/state` without
/// `follow` keeps showing the agent's own browser with `you_hold: false`), while a hold taken from the top Bureau
/// (`follow=false` while `hand.wait` is active) stays on the task browser even after `hand.wait` clears, until handed back.
#[tokio::test]
async fn c3_n4_bureau_hold_kept_after_captcha_while_follow_hold_stays_out_of_bureau() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("browsers");
    let fake_rt = dir.path().join("fake-podman");
    std::fs::write(&fake_rt, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&fake_rt, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut data = common::config_dict(dir.path(), &Urls::default());
    data["browser"] = serde_json::json!({"enabled": true, "runtime": "podman", "idle_minutes": 0,
                                         "root": root.to_string_lossy()});
    data["agents"]["Wellness"]["desktop_vnc"] = serde_json::json!("tcp://127.0.0.1:1");
    let mut config = bipbridge::config::parse_config(&data, None).unwrap();
    config.browser.runtime = fake_rt.to_string_lossy().into_owned();
    let task = "wellness--t0000000000c3";
    for (name, cdp) in [("wellness", 47021), (task, 47023)] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("ports.json"), format!("{{\"cdp\": {cdp}, \"vnc\": {}}}\n", cdp + 1)).unwrap();
    }
    std::fs::write(root.join(task).join("busy"), "").unwrap();
    let app = TestApp::new(config);
    let (name, key) = auth();
    let h = [(name, key.as_str())];
    let ticket_of = |v: &serde_json::Value| {
        v["page_path"].as_str().unwrap().trim_start_matches("desktop/").trim_end_matches("/page/").to_string()
    };

    // 1. Follow hold from conversation: top Bureau MUST still show agent's own (`task: false, you_hold: false`)
    let follow = app.send_json("POST", "/v1/agents/wellness/desktop", &h, &serde_json::json!({"follow": true})).await.json();
    assert_eq!(follow["task"], true, "{follow}");
    let follow_ticket = ticket_of(&follow);
    assert_eq!(
        app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": true, "ticket": follow_ticket}))
            .await
            .json()["you_hold"],
        true
    );
    assert_eq!(app.get("/v1/agents/wellness/desktop/state?follow=1", &h).await.json()["you_hold"], true);
    let top_while_follow_held = app.get("/v1/agents/wellness/desktop/state", &h).await.json();
    assert_eq!(top_while_follow_held["task"], false, "follow hold hijacked top Bureau: {top_while_follow_held}");
    assert_eq!(top_while_follow_held["you_hold"], false, "follow hold hijacked top Bureau: {top_while_follow_held}");
    app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": false, "ticket": follow_ticket})).await;

    // 2. Top Bureau opens task on CAPTCHA (`hand.wait`), takes over, then CAPTCHA clears (`hand.wait` removed):
    // top Bureau MUST keep returning that held task browser until handed back!
    std::fs::write(root.join(task).join(bipbridge::browser_mcp::HAND_WAIT_FILE), "vinted.fr").unwrap();
    let bureau = app.send_json("POST", "/v1/agents/wellness/desktop", &h, &serde_json::json!({"follow": false})).await.json();
    assert_eq!(bureau["task"], true, "{bureau}");
    let bureau_ticket = ticket_of(&bureau);
    assert_eq!(
        app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": true, "ticket": bureau_ticket}))
            .await
            .json()["you_hold"],
        true
    );
    std::fs::remove_file(root.join(task).join(bipbridge::browser_mcp::HAND_WAIT_FILE)).unwrap();
    let top_after_captcha = app.get("/v1/agents/wellness/desktop/state", &h).await.json();
    assert_eq!(top_after_captcha["task"], true, "top Bureau dropped held task after CAPTCHA cleared: {top_after_captcha}");
    assert_eq!(top_after_captcha["you_hold"], true, "top Bureau dropped hold after CAPTCHA cleared: {top_after_captcha}");

    // Hand back: top Bureau returns to agent's own browser
    assert_eq!(
        app.send_json("POST", "/v1/agents/wellness/desktop/control", &h, &serde_json::json!({"take": false, "ticket": bureau_ticket}))
            .await
            .json()["you_hold"],
        false
    );
    let top_after_handback = app.get("/v1/agents/wellness/desktop/state", &h).await.json();
    assert_eq!(top_after_handback["task"], false, "{top_after_handback}");
    assert_eq!(top_after_handback["you_hold"], false, "{top_after_handback}");
}
