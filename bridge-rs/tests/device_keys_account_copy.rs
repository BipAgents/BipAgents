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
async fn certified_children_only_and_signed_root_changes_even_at_capacity() {
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (h, qr) = auth();
    let signer = SigningKey::from_bytes(&[3; 32]);
    let pin = hex::encode(signer.verifying_key().to_bytes());
    let keys = "/v1/device-keys";
    let rotate = "/v1/device-keys/rotate-copy";
    let made =
        app.send_json("POST", keys, &[(h, &qr)], &json!({"name":"Compte BipAgents","authority":pin})).await.json();
    let root = format!("Bearer {}", made["key"].as_str().unwrap());
    let id = made["id"].as_str().unwrap();
    let hash = |s: &str| hex::encode(Sha256::digest(s.as_bytes()));
    let grant = |op: &str, device: &str, active: Vec<String>, next: &str, offset: i64| {
        let bytes = serde_json::to_vec(&json!({"scope":"bip-home-v1","op":op,"device":device,"active":active,
            "root":hash(&root[7..]),"next":if next.is_empty(){String::new()}else{hash(next)},
            "until":bipbridge::py::time_time() as i64+offset}))
        .unwrap();
        format!("{}.{}", hex::encode(signer.sign(&bytes).to_bytes()), hex::encode(bytes))
    };
    let active = (0..19).map(|i| format!("device{i}")).collect::<Vec<_>>();
    let mut children = Vec::new();
    for device in &active {
        let ticket = grant("mint", device, active.clone(), "", 45);
        let got = app.send_json("POST", keys, &[(h, &root)], &json!({"name":"Phone [device0]","ticket":ticket})).await;
        assert_eq!(got.status, 200, "{}", got.text());
        children.push(format!("Bearer {}", got.json()["key"].as_str().unwrap()));
    }
    for caller in [&root, &children[1]] {
        assert_eq!(app.send_json("POST", keys, &[(h, caller)], &json!({"name":"spare"})).await.status, 403);
        assert_eq!(app.request("DELETE", &format!("{keys}/{id}"), &[(h, caller)], None).await.status, 403);
    }
    let next = "7f".repeat(32);
    let issue = |s: &str, time| grant("rotate", "device0", vec!["device0".into()], s, time);
    let body = json!({"successor":next,"ticket":issue(&next,45)});
    let wrong = issue(&next, 45);
    let invalid = format!("{}.{}", "00".repeat(64), wrong.split_once('.').unwrap().1);
    for (caller, bad) in [
        (&root, json!({"successor":next,"ticket":invalid})),
        (&root, json!({"successor":next})),
        (&children[0], body.clone()),
        (&root, json!({"successor":next,"ticket":issue(&next,-5)})),
        (&root, json!({"successor":"88".repeat(32),"ticket":issue(&next,45)})),
    ] {
        assert_eq!(app.send_json("POST", rotate, &[(h, caller)], &bad).await.status, 403);
    }
    for bad in ["abcd".into(), "xy".repeat(32)] {
        assert!(!app
            .send_json("POST", rotate, &[(h, &root)], &json!({"successor":bad,"ticket":issue(&bad,45)}))
            .await
            .status
            .is_success());
    }
    assert_eq!(app.send_json("POST", rotate, &[(h, &root)], &body).await.status, 200);
    assert_eq!(status(&app, &root).await, 401);
    assert_eq!(status(&app, &children[0]).await, 200);
    for child in &children[1..] {
        assert_eq!(status(&app, child).await, 401);
    }
    // merge into 1.3.1: the old root and the children it didn't keep are retired (401 « key withdrawn », never counted
    // as wrong keys in the address block); the child kept under the new root is not
    for gone in [&root, &children[1], &children[18]] {
        let refused = app.get("/v1/device-keys", &[(h, gone.as_str())]).await;
        assert_eq!(refused.json(), json!({"detail": "key withdrawn"}));
    }
    let current = format!("Bearer {next}");
    assert_eq!(app.send_json("POST", rotate, &[(h, &current)], &body).await.status, 403);
    let bytes =
        serde_json::to_vec(&json!({"scope":"bip-home-v1","op":"rotate","device":"device0","active":["device0"],
        "root":hash(&next),"next":hash(&next),"until":bipbridge::py::time_time() as i64+45}))
        .unwrap();
    let duplicate = format!("{}.{}", hex::encode(signer.sign(&bytes).to_bytes()), hex::encode(bytes));
    assert_eq!(
        app.send_json("POST", rotate, &[(h, &current)], &json!({"successor":next,"ticket":duplicate})).await.status,
        409
    );
    let (ordinary, parent) = mint(&app, &qr, "Compte BipAgents").await;
    assert_eq!(app.send_json("POST", rotate, &[(h, &parent)], &body).await.status, 403);
    assert_eq!(app.send_json("POST", keys, &[(h, &parent)], &json!({"name":"copy","authority":pin})).await.status, 403);
    let (_, leaf) = mint(&app, &parent, "child").await;
    let (_, nested) = mint(&app, &leaf, "nested").await;
    assert_eq!(app.request("DELETE", &format!("{keys}/{ordinary}"), &[(h, &nested)], None).await.status, 403);
    assert_eq!(app.request("DELETE", &format!("{keys}/{ordinary}"), &[(h, &leaf)], None).await.status, 403);
    assert_eq!(
        app.request("DELETE", &format!("{keys}/{}", made["id"].as_str().unwrap()), &[(h, &qr)], None).await.status,
        404
    );
    app.shutdown().await;
}

/// A grant as the guichet signs it (accounts::home_ticket): op, root and successor digests, the asking device and the
/// account's home members, valid 45 s.
fn signed(
    signer: &ed25519_dalek::SigningKey,
    op: &str,
    root: &str,
    next: &str,
    device: &str,
    active: &[&str],
) -> String {
    use ed25519_dalek::Signer;
    use sha2::{Digest, Sha256};
    let hash = |s: &str| if s.is_empty() { String::new() } else { hex::encode(Sha256::digest(s.as_bytes())) };
    let bytes = serde_json::to_vec(&json!({"scope":"bip-home-v1","op":op,"device":device,"active":active,
        "root":hash(root.trim_start_matches("Bearer ")),"next":hash(next),"until":bipbridge::py::time_time() as i64+45}))
    .unwrap();
    format!("{}.{}", hex::encode(signer.sign(&bytes).to_bytes()), hex::encode(bytes))
}

/// Fable's probes 1 to 3 (16/12) replayed under the signed protocol: a device taken off the account keeps nothing at
/// the bridge, under any name, cannot take the root first nor cut the others; one key per device; drop-copy and a new
/// pin from the QR code replace the whole tree.
#[tokio::test]
async fn a_removed_member_keeps_nothing_and_cannot_take_or_cut_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (h, qr) = auth();
    let signer = ed25519_dalek::SigningKey::from_bytes(&[5; 32]);
    let pin = hex::encode(signer.verifying_key().to_bytes());
    let keys = "/v1/device-keys";
    let rotate = "/v1/device-keys/rotate-copy";
    let drop = "/v1/device-keys/drop-copy";
    let made =
        app.send_json("POST", keys, &[(h, &qr)], &json!({"name":"Compte BipAgents","authority":pin})).await.json();
    let (root_id, root) =
        (made["id"].as_str().unwrap().to_string(), format!("Bearer {}", made["key"].as_str().unwrap()));
    let own = |device: &'static str, active: &'static [&'static str]| {
        let ticket = signed(&signer, "mint", &root, "", device, active);
        let app = &app;
        let root = root.clone();
        async move {
            let got = app.send_json("POST", keys, &[(h, &root)], &json!({"name":"x","ticket":ticket})).await;
            assert_eq!(got.status, 200, "{}", got.text());
            format!("Bearer {}", got.json()["key"].as_str().unwrap())
        }
    };
    let a = own("device-a", &["device-a", "device-b"]).await;
    let b = own("device-b", &["device-a", "device-b"]).await;
    // one key per device: B's second key takes the place of its first
    let b2 = own("device-b", &["device-a", "device-b"]).await;
    assert_eq!(status(&app, &b).await, 401);
    assert_eq!(status(&app, &b2).await, 200);
    // B, still a member, tries to stash keys: with the copy's key without a grant, under A's name, with its own key
    for (bearer, body) in [
        (&root, json!({"name":"iPhone de A [device-a]"})),
        (&b2, json!({"name":"z"})),
        (&b2, json!({"name":"z","ticket":signed(&signer, "mint", &b2, "", "device-b", &["device-b"])})),
        (&root, json!({"name":"x","ticket":signed(&signer, "rotate", &root, "", "device-b", &["device-b"])})),
        (&root, json!({"name":"x","authority":pin})),
        // a grant for a device that is not among the members it lists
        (&root, json!({"name":"x","ticket":signed(&signer, "mint", &root, "", "device-c", &["device-a", "device-b"])})),
    ] {
        assert_eq!(app.send_json("POST", keys, &[(h, bearer)], &body).await.status, 403, "{body}");
    }
    // probe 3: B cuts the root (or A's key) with its own key, or with the copy's: refused
    let a_id =
        app.get(keys, &[(h, &a)]).await.json()["devices"].as_array().unwrap().iter().find(|d| d["me"] == true).unwrap()
            ["id"]
            .as_str()
            .unwrap()
            .to_string();
    // nor with an ordinary key the QR phone made for another device (paired the usual way)
    let (_, plain) = mint(&app, &qr, "Mac [device-m]").await;
    for (bearer, target) in
        [(&b2, &root_id), (&root, &root_id), (&b2, &a_id), (&root, &a_id), (&plain, &a_id), (&plain, &root_id)]
    {
        assert_eq!(app.request("DELETE", &format!("{keys}/{target}"), &[(h, bearer)], None).await.status, 403);
    }
    // probe 2: B, taken off (no grant from the guichet any more), rotates first: without a grant, with a grant for
    // another operation, with a forged one
    let hijack = "b0".repeat(32);
    let forged = ed25519_dalek::SigningKey::from_bytes(&[6; 32]);
    for ticket in [
        None,
        Some(signed(&signer, "mint", &root, "", "device-b", &["device-b"])),
        Some(signed(&signer, "drop", &root, "", "device-b", &["device-b"])),
        Some(signed(&forged, "rotate", &root, &hijack, "device-b", &["device-b"])),
    ] {
        let body = json!({"successor":hijack,"ticket":ticket});
        assert_eq!(app.send_json("POST", rotate, &[(h, &root)], &body).await.status, 403);
    }
    assert_eq!(
        app.send_json(
            "POST",
            drop,
            &[(h, &root)],
            &json!({"ticket":signed(&signer, "mint", &root, "", "device-a", &["device-a"])})
        )
        .await
        .status,
        403
    );
    // probe 1: A's rotation, B no longer among the members: B keeps nothing, A goes on
    let next = "5a".repeat(32);
    let ticket = signed(&signer, "rotate", &root, &next, "device-a", &["device-a"]);
    assert_eq!(
        app.send_json("POST", rotate, &[(h, &root)], &json!({"successor":next,"ticket":ticket})).await.status,
        200
    );
    for gone in [&root, &b2, &format!("Bearer {hijack}")] {
        assert_eq!(status(&app, gone).await, 401);
    }
    assert_eq!(status(&app, &a).await, 200);
    // drop-copy needs a drop grant for the current root, then takes the whole tree
    let current = format!("Bearer {next}");
    assert_eq!(
        app.send_json(
            "POST",
            drop,
            &[(h, &a)],
            &json!({"ticket":signed(&signer, "drop", &a, "", "device-a", &["device-a"])})
        )
        .await
        .status,
        403
    );
    // a new pin from the QR code replaces the root, and every key below it
    let again =
        app.send_json("POST", keys, &[(h, &qr)], &json!({"name":"Compte BipAgents","authority":pin})).await.json();
    let fresh = format!("Bearer {}", again["key"].as_str().unwrap());
    assert_eq!(status(&app, &current).await, 401);
    assert_eq!(status(&app, &a).await, 401);
    assert_eq!(status(&app, &fresh).await, 200);
    let dropped = signed(&signer, "drop", &fresh, "", "device-a", &["device-a"]);
    assert_eq!(app.send_json("POST", drop, &[(h, &fresh)], &json!({"ticket":dropped})).await.status, 200);
    assert_eq!(status(&app, &fresh).await, 401);
    assert_eq!(status(&app, &qr).await, 200, "the QR code's key stays");
    app.shutdown().await;
}

/// Reserve 1 (17/12): the bridge names the account key it pinned in its reply (the apps keep no copy without it: a
/// bridge from before ignores `authority` and makes an ordinary key). Reserve 3: a grant signed right but out of its
/// time here (this computer's clock off by more than its 45 s) is refused as « home clock off », which the apps say to
/// the person; anything else wrong stays « home authorization required ».
#[tokio::test]
async fn the_pin_is_confirmed_and_a_clock_off_is_told_apart() {
    use ed25519_dalek::Signer;
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::new(config(dir.path(), &Urls::default()));
    let (h, qr) = auth();
    let signer = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
    let pin = hex::encode(signer.verifying_key().to_bytes());
    let keys = "/v1/device-keys";
    let plain = app.send_json("POST", keys, &[(h, &qr)], &json!({"name":"Mac"})).await.json();
    assert!(plain.get("authority").is_none(), "an ordinary key names no account key: {plain}");
    let made = app.send_json("POST", keys, &[(h, &qr)], &json!({"name":"Compte BipAgents","authority":pin})).await.json();
    assert_eq!(made["authority"], json!(pin), "{made}");
    let root = format!("Bearer {}", made["key"].as_str().unwrap());
    let hash = |s: &str| hex::encode(Sha256::digest(s.trim_start_matches("Bearer ").as_bytes()));
    let at = |signer: &ed25519_dalek::SigningKey, until: i64| {
        let bytes = serde_json::to_vec(&json!({"scope":"bip-home-v1","op":"mint","device":"device-a",
            "active":["device-a"],"root":hash(&root),"next":"","until":bipbridge::py::time_time() as i64 + until}))
        .unwrap();
        format!("{}.{}", hex::encode(signer.sign(&bytes).to_bytes()), hex::encode(bytes))
    };
    for until in [-60, 600] {
        let late = app.send_json("POST", keys, &[(h, &root)], &json!({"name":"a","ticket":at(&signer, until)})).await;
        assert_eq!((late.status.as_u16(), late.json()["detail"].clone()), (403u16, json!("home clock off")), "{until}: {}", late.text());
    }
    let other = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
    let forged = app.send_json("POST", keys, &[(h, &root)], &json!({"name":"a","ticket":at(&other, -60)})).await;
    assert_eq!((forged.status.as_u16(), forged.json()["detail"].clone()), (403u16, json!("home authorization required")));
    let good = app.send_json("POST", keys, &[(h, &root)], &json!({"name":"a","ticket":at(&signer, 45)})).await;
    assert_eq!(good.status, 200, "{}", good.text());
    assert!(good.json().get("authority").is_none());
    app.shutdown().await;
}
