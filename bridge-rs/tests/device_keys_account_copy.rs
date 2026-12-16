//! The installs at home kept with the account (Alex 10/12, « me connecter remet aibox ») against the cascade (Alex
//! 04/12, choice (b)). The copy's key is made with the bridge key (the phone that paired the home by its QR code), so it
//! has no maker and outlives the devices of the account; a copy's key a device key made would go with that device (the
//! apps never make one: KeptHomes.canMakeCopyKey). It changes on every new code and every device gone (review 10/12, 1):
//! the phone with the bridge key makes a new one and withdraws the old, which takes every key made with it (a stolen
//! phone that had opened the copy keeps nothing); a phone brought back with the old one makes its own again with the
//! new one (the apps' silent re-access) and gets in.
//!
//! Only HTTP and files here (no call into the code), as device_keys_cascade.rs.

mod common;

use common::{auth, config, TestApp, Urls};
use serde_json::{json, Value};

async fn mint(app: &TestApp, bearer: &str, name: &str) -> (String, String) {
    let made = app.send_json("POST", "/v1/device-keys", &[("authorization", bearer)], &json!({"name": name})).await;
    assert_eq!(made.status, 200, "{name}: {}", made.text());
    let made = made.json();
    (made["id"].as_str().unwrap().to_string(), format!("Bearer {}", made["key"].as_str().unwrap()))
}

async fn status(app: &TestApp, bearer: &str) -> u16 {
    app.get("/v1/device-keys", &[("authorization", bearer)]).await.status.as_u16()
}

/// Whether one of the keys the bridge lists is the caller's own (`me`): never for the bridge key.
async fn listed_me(app: &TestApp, bearer: &str) -> Vec<bool> {
    let listed: Value = app.get("/v1/device-keys", &[("authorization", bearer)]).await.json();
    listed["devices"].as_array().unwrap().iter().map(|d| d["me"].as_bool().unwrap_or(false)).collect()
}

#[tokio::test]
async fn the_accounts_copy_key_changes_and_takes_what_was_made_with_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (k, v) = auth();
    let phone = v.as_str();

    // the Mac's key from the phone (the account's box); the copy's key made by the phone (the bridge key: no `me`)
    let (mac_id, mac) = mint(&app, phone, "Mac de Camille [device-2]").await;
    assert!(!listed_me(&app, phone).await.contains(&true), "the bridge key is none of the device keys");
    let (old_id, old_copy) = mint(&app, phone, "Compte BipAgents").await;
    // what the apps never do: the Mac (a device key: `me` listed) making a copy's key; it would go with the Mac
    assert!(listed_me(&app, &mac).await.contains(&true));
    let (_, copy_by_mac) = mint(&app, &mac, "Compte BipAgents").await;
    // a reinstalled phone came back with the copy; a stolen phone had opened it too and made a key with it
    let (_, back) = mint(&app, &old_copy, "iPhone [device-9]").await;
    let (_, thief) = mint(&app, &old_copy, "iPhone [device-6]").await;
    for bearer in [&mac, &copy_by_mac, &back, &thief] {
        assert_eq!(status(&app, bearer).await, 200);
    }

    // the stolen phone taken off, a new code: the phone with the bridge key makes the copy's new key, then withdraws
    // the old one, with the Mac's leaving key gone too
    let removed = app.request("DELETE", &format!("/v1/device-keys/{mac_id}"), &[(k, phone)], None).await;
    assert_eq!(removed.status, 200);
    assert_eq!(status(&app, &copy_by_mac).await, 401, "a copy's key made by the Mac goes with it");
    let (_, new_copy) = mint(&app, phone, "Compte BipAgents").await;
    let gone = app.request("DELETE", &format!("/v1/device-keys/{old_id}"), &[(k, phone)], None).await;
    assert_eq!(gone.status, 200, "{}", gone.text());
    assert_eq!(status(&app, &old_copy).await, 401, "the old copy's key opens nothing");
    assert_eq!(status(&app, &thief).await, 401, "nor what the stolen phone made with it");
    let refused =
        app.send_json("POST", "/v1/device-keys", &[("authorization", old_copy.as_str())], &json!({"name": "x"})).await;
    assert_eq!(refused.status, 401, "the old copy's key makes nothing more");
    assert_eq!(status(&app, &back).await, 401, "the phone brought back with it lost its key (the cascade)");

    // that phone, its key refused, makes its own again with the copy's new key: in
    let (_, again) = mint(&app, &new_copy, "iPhone [device-9]").await;
    assert_eq!(status(&app, &again).await, 200);
    let agents = app.get("/v1/agents", &[("authorization", again.as_str())]).await;
    assert_eq!(agents.status, 200, "{}", agents.text());
    assert_eq!(status(&app, phone).await, 200, "the QR code's key stays");
    app.shutdown().await;
}

#[tokio::test]
async fn rotation_preserves_restored_devices_without_promoting_descendants() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (header, phone) = auth();
    let (_, root) = mint(&app, &phone, "Compte BipAgents").await;
    let (_, child) = mint(&app, &root, "Compte BipAgents").await;
    let (_, grandchild) = mint(&app, &child, "restored").await;
    let body = json!({"successor":"7f".repeat(32)});
    let path = "/v1/device-keys/rotate-copy";
    assert_eq!(app.send_json("POST", path, &[(header, &child)], &body).await.status, 403);
    let response = app.send_json("POST", path, &[(header, &root)], &body).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(status(&app, &root).await, 401);
    assert_eq!(status(&app, &format!("Bearer {}", "7f".repeat(32))).await, 200);
    assert_eq!(status(&app, &child).await, 200);
    assert_eq!(status(&app, &grandchild).await, 200);
    let id = response.json()["id"].as_str().unwrap().to_string();
    assert_eq!(app.request("DELETE", &format!("/v1/device-keys/{id}"), &[(header, &phone)], None).await.status, 200);
    assert_eq!(status(&app, &grandchild).await, 401);
    app.shutdown().await;
}
