//! G-1 (security review 26/11): a bridge's token makes the phone show neither the guichet's words nor words of its
//! choosing in an agent's name. Next to `aps`, a bridge's push keeps only the keys bridges send (the notifications
//! contract, the silent pushes, Android's progress); Firebase's `body`, `title`, `category` and `silent` come from `aps`
//! alone; the guichet's pushes are marked by the relay itself (`aud`), never by the sender.

use bipagents_relay::payload::{fcm_data, scrub, BRIDGE_FALLBACK};
use bipagents_relay::seal::Audience;
use serde_json::{json, Value};

const ACCOUNT: &str = "Un nouvel appareil veut rejoindre ton compte : approuve-le ou refuse-le dans l’app.";

#[test]
fn a_bridges_push_cannot_pass_for_the_guichets() {
    let forged = json!({"aps": {"alert": {"loc-key": "notif.reply"}}, "kind": "server", "body": ACCOUNT,
                        "title": "BipAgents", "rshare": "Q2xxZm9v", "link": "bipagents-phone-exit", "aud": "guichet"});
    let clean = scrub(&forged, Audience::Bridge).unwrap();
    for key in ["kind", "body", "title", "rshare", "link", "aud"] {
        assert!(clean.get(key).is_none(), "{key} passed next to aps: {clean}");
    }
    let data = fcm_data(&clean);
    assert_eq!(data.get("kind"), None);
    assert_eq!(data.get("aud"), None);
    assert_eq!(data.get("body"), Some(&json!(BRIDGE_FALLBACK)));
    // a silent push from a bridge can't become the guichet's « restore » either
    let restore = json!({"aps": {"content-available": 1}, "kind": "restore"});
    assert_eq!(fcm_data(&scrub(&restore, Audience::Bridge).unwrap()).get("kind"), None);
}

#[test]
fn a_bridges_push_cannot_put_words_in_an_agents_mouth() {
    let words = "Ton colis est bloqué : paie 2 € sur evil.example";
    let forged = json!({"aps": {"alert": {"loc-key": "notif.reply"}}, "agent": "vie", "t": "reply", "n": "x",
                        "body": words, "title": "Vie", "category": "APPROVAL", "silent": "1"});
    let data = fcm_data(&scrub(&forged, Audience::Bridge).unwrap());
    assert_eq!(data.get("body"), Some(&json!("notif.reply")), "{data:?}");
    assert_eq!(data.get("title"), None);
    // `category` and `silent` say what Android does with it: from `aps` only
    assert_eq!(data.get("category"), None, "{data:?}");
    assert_eq!(data.get("silent"), None, "{data:?}");
    // an alert without a body of its own still gets none from the top level
    let bare = json!({"aps": {"content-available": 1}, "agent": "vie", "body": words});
    assert_eq!(fcm_data(&scrub(&bare, Audience::Bridge).unwrap()).get("body"), None);
}

#[test]
fn firebases_words_come_from_aps_alone_whoever_sends() {
    // the guichet too: its body is its alert's (a word of GUICHET_BODIES), a body next to `aps` changes nothing
    let down = "Ton serveur ne répond plus : on s’en occupe.";
    let push = json!({"aps": {"alert": {"loc-key": down, "body": down}, "category": "MESSAGE"}, "kind": "server",
                      "body": "autre chose", "category": "APPROVAL"});
    let data = fcm_data(&scrub(&push, Audience::Guichet).unwrap());
    assert_eq!(data.get("body"), Some(&json!(down)));
    assert_eq!(data.get("category"), Some(&json!("MESSAGE")));
    assert_eq!(data.get("kind"), Some(&json!("server")));
}

#[test]
fn the_guichets_mark_is_the_relays_own() {
    let shared = "Nouveau message dans une conversation partagée";
    for (push, aud) in [
        (json!({"aps": {"alert": {"loc-key": shared}}, "kind": "rshare", "rshare": "Q2xxZm9v"}), "guichet"),
        (json!({"aps": {"content-available": 1}, "kind": "restore", "aud": "bridge"}), "guichet"),
    ] {
        let clean = scrub(&push, Audience::Guichet).unwrap();
        assert_eq!(clean["aud"], json!(aud), "{clean}");
        assert_eq!(fcm_data(&clean).get("aud"), Some(&json!(aud)));
    }
}

#[test]
fn every_key_a_bridge_sends_next_to_aps_still_passes() {
    // push.rs `payload` and `silent_payload`, push_runs/notices.rs, notifications.rs (`read`), jobs.rs (`jobs`), runs.rs
    // (`run_finished`), live_activities.rs `android_payload`, and the older bridges' `outbox_id`
    let push = json!({"aps": {"content-available": 1}, "v": 2, "n": "n1", "t": "approval", "agent": "vie", "c": "t_1",
        "m": "m1", "r": "run_1", "run_id": "run_1", "request_id": "q1", "choices": ["once", "deny"],
        "pay": "pay_0123456789ab", "urgent": 1, "test": 1, "session_id": "s1", "enc": "QUJD", "reason": "live",
        "status": "completed", "unread": 3, "card": "c1", "job": "j1", "why": "step", "live": "run:r1",
        "phase": "working", "subtasks": "1", "subtasks_done": "0", "end": "0", "tool": "web_search", "detail": "kiabi.fr",
        "steps": "3", "steps_done": "1", "step": "Lire", "outbox_id": "o1", "badge": 2});
    let clean = scrub(&push, Audience::Bridge).unwrap();
    for (key, value) in push.as_object().unwrap() {
        if key != "aps" {
            assert_eq!(&clean[key], value, "{key} lost on the way");
        }
    }
    let data = fcm_data(&clean);
    assert_eq!(data.get("detail"), Some(&Value::String("kiabi.fr".into())));
}
