//! A device taken off loses the keys it made itself (Alex 04/12, choice (b): « Le pont note quel appareil a fait chaque
//! clé. Quand un appareil est retiré, les clés qu'il a faites partent avec lui. »). The Mac got its key at the home
//! from the phone (the account's box); with it, it made one for itself under another name, and that one made another.
//! The phone removes the Mac's key (`DELETE /v1/device-keys/{id}`, as each app does for a device taken off the
//! account): the keys the Mac made go with it, the others stay, a key of before (no maker noted) too.
//!
//! Only HTTP and files here (no call into the new code): the same file runs against the bridge of before, where it
//! fails (the spare keys stay valid).

mod common;

use common::{auth, config, TestApp, Urls};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

async fn mint(app: &TestApp, bearer: &str, name: &str) -> (String, String) {
    let made = app.send_json("POST", "/v1/device-keys", &[("authorization", bearer)], &json!({"name": name})).await;
    assert_eq!(made.status, 200, "{name}: {}", made.text());
    let made = made.json();
    (made["id"].as_str().unwrap().to_string(), format!("Bearer {}", made["key"].as_str().unwrap()))
}

async fn status(app: &TestApp, bearer: &str) -> u16 {
    app.get("/v1/device-keys", &[("authorization", bearer)]).await.status.as_u16()
}

fn names(listed: &Value) -> Vec<&str> {
    listed["devices"].as_array().unwrap().iter().filter_map(|d| d["name"].as_str()).collect()
}

#[tokio::test]
async fn a_device_taken_off_loses_the_keys_it_made_itself() {
    let dir = tempfile::tempdir().unwrap();
    let data = std::path::PathBuf::from(config(dir.path(), &Urls::default()).data_dir());
    // a key of before 1.2.1 (device-keys.json as the bridge of before wrote it: no maker)
    let old_key = "a-key-made-before-the-cascade-0123456789abc";
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("device-keys.json"),
        json!([{"id": "0a1b2c3d4e5f", "name": "Pixel de Léa", "hash": hex::encode(Sha256::digest(old_key)),
                "created": 1.0, "seen": null}])
        .to_string(),
    )
    .unwrap();
    let mut setup = config(dir.path(), &Urls::default());
    setup.agents.get_mut("wellness").unwrap().desktop_vnc = Some("tcp://127.0.0.1:1".into());
    let app = TestApp::new(setup);
    let (k, v) = auth();
    let phone = v.as_str();
    let old = format!("Bearer {old_key}");

    // the phone (the bridge key) makes the Mac's key and the iPad's; the Mac makes one for itself with its own, and
    // that one another; the old key makes one too
    let (mac_id, mac) = mint(&app, phone, "Mac de Camille [device-2]").await;
    let (_, ipad) = mint(&app, phone, "iPad [device-3]").await;
    let (_, spare) = mint(&app, &mac, "iPhone").await;
    let (_, spare2) = mint(&app, &spare, "iPad [device-3]").await;
    let (_, by_old) = mint(&app, &old, "Tablette").await;
    for bearer in [&mac, &ipad, &spare, &spare2, &old, &by_old] {
        assert_eq!(status(&app, bearer).await, 200);
    }

    let state = &app.app.state;
    let active = "ab".repeat(32);
    let retired = "cd".repeat(32);
    let child = "ef".repeat(32);
    let mut tickets = Vec::new();
    for (key, token) in [(&ipad, &active), (&mac, &retired), (&spare2, &child)] {
        let headers = [(k, key.as_str())];
        let body = json!({"token": token, "environment": "sandbox"});
        assert_eq!(app.send_json("POST", "/v1/devices", &headers, &body).await.status, 200);
        let live = json!({"token": token, "environment": "sandbox", "agent": "wellness", "run_id": "r1"});
        assert_eq!(app.send_json("POST", "/v1/live-activities", &headers, &live).await.status, 200);
        let view = app.send_json("POST", "/v1/agents/wellness/desktop", &headers, &json!({})).await.json();
        let ticket = view["path"].as_str().unwrap().split('/').nth(1).unwrap().to_owned();
        assert!(state.desktop_tickets.holder(&ticket).is_some());
        tickets.push(ticket);
    }
    assert_eq!(state.push.live.len(), 3);
    assert_eq!(state.store.devices_for_agent("wellness").await.unwrap().len(), 3);

    // the Mac taken off the account: the phone removes its key
    let removed = app.request("DELETE", &format!("/v1/device-keys/{mac_id}"), &[(k, phone)], None).await;
    assert_eq!((removed.status.as_u16(), removed.json()), (200, json!({"ok": true})));
    assert_eq!(status(&app, &mac).await, 401, "the Mac's own key stays");
    assert_eq!(status(&app, &spare).await, 401, "the key the Mac made itself stays");
    assert_eq!(status(&app, &spare2).await, 401, "the key made with the Mac's spare stays");
    let devices = state.store.devices_for_agent("wellness").await.unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["token"], active);
    assert_eq!(state.push.live.len(), 1);
    assert_eq!(state.push.live.snapshot()[0].token, active);
    assert!(state.desktop_tickets.holder(&tickets[0]).is_some());
    assert!(tickets[1..].iter().all(|ticket| state.desktop_tickets.holder(ticket).is_none()));
    // the others keep working
    for bearer in [phone, ipad.as_str(), old.as_str(), by_old.as_str()] {
        assert_eq!(status(&app, bearer).await, 200);
    }
    let listed = app.get("/v1/device-keys", &[(k, phone)]).await.json();
    assert_eq!(names(&listed), ["Pixel de Léa", "iPad [device-3]", "Tablette"]);
    // removed already: the 404 of no such device
    let again = app.request("DELETE", &format!("/v1/device-keys/{mac_id}"), &[(k, phone)], None).await;
    assert_eq!(again.status, 404);
    app.shutdown().await;
}

#[tokio::test]
async fn removing_an_unregistered_mac_preserves_legacy_and_active_phones() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (k, v) = auth();
    let headers = [(k, v.as_str())];
    let store = &app.app.state.store;
    let legacy = "aa".repeat(32);
    let active = "bb".repeat(32);
    store.upsert_device(&legacy, "production", &["wellness".into()]).await.unwrap();
    let body = json!({"token": active, "environment": "sandbox"});
    assert_eq!(app.send_json("POST", "/v1/devices", &headers, &body).await.status, 200);
    let (id, _) = mint(&app, &v, "Old Mac").await;
    for expected in [200, 404] {
        let removed = app.request("DELETE", &format!("/v1/device-keys/{id}"), &headers, None).await;
        assert_eq!(removed.status.as_u16(), expected);
        let devices = store.devices_for_agent("wellness").await.unwrap();
        for token in [&legacy, &active] {
            assert!(devices.iter().any(|row| row["token"] == *token));
        }
    }
    app.shutdown().await;
}

/// The file can't be written (a full disk, a read-only one; here a folder where its temporary file goes): removing
/// the Mac is a 500, never `{"ok": true}`, and its key, and the one it made, still work (the app tries again). A new
/// key is a 500 too. Once the disk is back, the same DELETE takes them.
#[tokio::test]
async fn a_removal_not_written_is_never_answered_ok() {
    let dir = tempfile::tempdir().unwrap();
    let data = std::path::PathBuf::from(config(dir.path(), &Urls::default()).data_dir());
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (k, v) = auth();
    let phone = v.as_str();
    let (mac_id, mac) = mint(&app, phone, "Mac de Camille [device-2]").await;
    let (_, spare) = mint(&app, &mac, "iPhone").await;

    let blocked = data.join("device-keys.tmp");
    std::fs::create_dir(&blocked).unwrap();
    let removed = app.request("DELETE", &format!("/v1/device-keys/{mac_id}"), &[(k, phone)], None).await;
    assert_eq!(removed.status, 500, "{}", removed.text());
    assert_eq!(status(&app, &mac).await, 200, "the Mac's key still works: the app must not think it gone");
    assert_eq!(status(&app, &spare).await, 200);
    let made = app.send_json("POST", "/v1/device-keys", &[(k, phone)], &json!({"name": "iPad"})).await;
    assert_eq!(made.status, 500, "{}", made.text());

    std::fs::remove_dir(&blocked).unwrap();
    let removed = app.request("DELETE", &format!("/v1/device-keys/{mac_id}"), &[(k, phone)], None).await;
    assert_eq!((removed.status.as_u16(), removed.json()), (200, json!({"ok": true})));
    assert_eq!(status(&app, &mac).await, 401);
    assert_eq!(status(&app, &spare).await, 401);
    app.shutdown().await;
}

/// Review 17/12 of eeeb370e0: a device taken off the account (removed, or unused for 90 days: the guichet's reopen
/// drops every key) keeps knocking from the home's network. Its key, and the ones it made, are answered 401 « key
/// withdrawn », never counted as wrong keys: 25 tries and the phone behind the same address still gets in. A key
/// never made still counts (20 block the address).
#[tokio::test]
async fn a_withdrawn_key_never_blocks_the_home_s_address() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (k, v) = auth();
    let phone = v.as_str();
    let (ipad_id, ipad) = mint(&app, phone, "iPad").await;
    let (_, spare) = mint(&app, &ipad, "iPad bis").await;
    let removed = app.request("DELETE", &format!("/v1/device-keys/{ipad_id}"), &[(k, phone)], None).await;
    assert_eq!(removed.status, 200);
    for _ in 0..25 {
        for bearer in [&ipad, &spare] {
            let refused = app.get("/v1/agents", &[("authorization", bearer)]).await;
            assert_eq!(refused.status, 401);
            assert_eq!(refused.json(), json!({"detail": "key withdrawn"}));
            assert_eq!(refused.header("www-authenticate").as_deref(), Some("Bearer"));
        }
    }
    assert_eq!(status(&app, phone).await, 200, "the phone behind the same address is never blocked");
    for _ in 0..20 {
        let wrong = app.get("/v1/agents", &[("authorization", "Bearer never-made-by-this-bridge")]).await;
        assert_eq!((wrong.status.as_u16(), wrong.json()), (401, json!({"detail": "unauthorized"})));
    }
    assert_eq!(status(&app, phone).await, 429, "keys never made still count");
    app.shutdown().await;
}
