//! The phone exit on by default on every place of the offer (Alex, 01/12, 1.2: Bip always offers the person's phone
//! before a site that bans the server; from 30/11 it was on by default on the pre-test places only). A place of the
//! offer: the guichet's address and its token in its backup settings (agent_email.rs `place_token`), read in the
//! config's `place_home`, never $HOME. `[phone_exit] enabled` written in bridge.toml always wins (a value that isn't a
//! boolean counts as false); a self-hosted install, nothing written, stays off.

use std::path::Path;

/// `[phone_exit] enabled` as it applies: what bridge.toml says when it says it (`written`), else `offer()`.
pub fn resolve(written: Option<bool>, offer: impl FnOnce() -> bool) -> bool {
    written.unwrap_or_else(offer)
}

/// [`resolve`] for this bridge: `place_home` is the config's (none, as in tests: off). Reads one small file, writes
/// nothing.
pub fn enabled(written: Option<bool>, place_home: Option<&str>) -> bool {
    resolve(written, || place_home.is_some_and(|home| crate::agent_email::place_token(Path::new(home)).is_some()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    fn write(path: &std::path::Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn on(d: &serde_json::Value) -> bool {
        crate::config::parse_config(d, None).unwrap().phone_exit.enabled
    }

    /// Alex, 01/12 (1.2): Bip always offers the person's phone before a site that bans the server, so the phone exit is
    /// on by default on every place of the offer, whatever version it runs (a stable place here, its checkout at
    /// production's commit); `[phone_exit] enabled` written still wins; a self-hosted install (no guichet token) stays
    /// off.
    #[test]
    fn on_by_default_on_every_place_of_the_offer() {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut d = json!({"bridge_key": "k".repeat(40), "data_dir": data.path().to_string_lossy(),
                           "place_home": home.path().to_string_lossy()});
        write(&home.path().join("BipAgents/.git/HEAD"), "1111222233334444555566667777888899990000\n");
        assert!(!on(&d), "self-hosted (no guichet token): off");
        write(
            &home.path().join(".config/bipagents/backup.json"),
            r#"{"url": "https://guichet.example/v1/backup", "token": "t"}"#,
        );
        assert!(on(&d), "a stable place of the offer: on");
        d["phone_exit"] = json!({"enabled": false});
        assert!(!on(&d), "written false wins");
        d["phone_exit"] = json!({"enabled": "yes"});
        assert!(!on(&d), "a value that isn't a boolean counts as false");
        assert!(!data.path().join("pretest-place").exists(), "nothing written");
    }

    /// No place home (tests, a bare config): off unless written; a guichet token with an empty address or token: not
    /// the offer; written true turns it on anywhere.
    #[test]
    fn written_wins_and_a_bare_or_half_set_place_is_off() {
        let data = tempfile::tempdir().unwrap();
        let mut d = json!({"bridge_key": "k".repeat(40), "data_dir": data.path().to_string_lossy()});
        assert!(!on(&d));
        d["phone_exit"] = json!({"enabled": true});
        assert!(on(&d));
        let home = tempfile::tempdir().unwrap();
        let mut d = json!({"bridge_key": "k".repeat(40), "data_dir": data.path().to_string_lossy(),
                           "place_home": home.path().to_string_lossy()});
        write(
            &home.path().join(".config/bipagents/backup.json"),
            r#"{"url": "https://guichet.example", "token": " "}"#,
        );
        assert!(!on(&d), "no token: not a place of the offer");
        d["phone_exit"] = json!({"enabled": "true"});
        assert!(!on(&d));
    }
}
