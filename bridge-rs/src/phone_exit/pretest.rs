//! The phone exit on by default on a pre-test place (Alex, 30/11): the offer's places that get each version before the
//! others (the guichet's `pretest`, Alex's and his wife's) have it without anything written in bridge.toml, so it is
//! tried from the cloud, where sites refuse the datacenters' addresses. `[phone_exit] enabled` written in bridge.toml
//! always wins (a value that isn't a boolean counts as false); elsewhere, nothing written, it stays off.
//!
//! How a place knows, without asking the guichet: a pre-test update order (`"pretest": true`) makes the server's seat
//! agent check that version out in root's own pre-test checkout (`/usr/local/lib/bipagents/repo-pretest`,
//! seat-agent.py `prepare_pretest`), apart from root's production checkout (`…/repo`), before the place's own update.
//! So a place runs a pre-test version when its checkout's commit is the pre-test checkout's and not production's.
//! Both are root's, the place can't write them. Decided afresh each time the configuration is read, nothing kept;
//! all three commits must be read, else it is no proof (off). Once the version is promoted (production's checkout
//! has it too) it is off again: Alex's call then to turn it on for everyone (30/11). A production wave whose root
//! checkout failed to move can leave a stable place on the pre-tested commit: on until a later wave moves `repo`.
//! The real answer is a signal root writes per place, which needs a production wave of the seat agent (later).

use std::path::Path;

/// Root's tools and checkouts on a server of the offer (seat-agent.py `LIB`).
pub const ROOT_LIB: &str = "/usr/local/lib/bipagents";

fn full_commit(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    (text.len() == 40 && text.chars().all(|c| c.is_ascii_hexdigit())).then_some(text)
}

/// A checkout's HEAD commit (40 hex, lowercase), read without git: detached, or through its ref (a name under refs/)
/// or packed-refs, as `cards::running_commit` reads it. None when anything can't be read as a whole commit.
pub fn commit_of(checkout: &Path) -> Option<String> {
    let git = checkout.join(".git");
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    let Some(name) = head.strip_prefix("ref: ") else {
        return full_commit(head);
    };
    let name = name.trim();
    if !name.starts_with("refs/")
        || name.split('/').any(|p| p.is_empty() || p == "." || p == "..")
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
    {
        return None;
    }
    match std::fs::read_to_string(git.join(name)) {
        Ok(text) => full_commit(&text),
        Err(_) => {
            let packed = std::fs::read_to_string(git.join("packed-refs")).ok()?;
            let line = packed.lines().find(|l| !l.starts_with('#') && l.split_whitespace().nth(1) == Some(name))?;
            full_commit(line.split_whitespace().next()?)
        }
    }
}

/// Whether the commit this place runs (`running`, 40 hex) arrived as a pre-test: root's pre-test checkout holds it
/// and root's production checkout holds another one. Any of the three unreadable: no.
pub fn runs_pretest(root_lib: &Path, running: Option<&str>) -> bool {
    let Some(running) = running.and_then(full_commit) else {
        return false;
    };
    match (commit_of(&root_lib.join("repo-pretest")), commit_of(&root_lib.join("repo"))) {
        (Some(pretest), Some(production)) => pretest == running && production != running,
        _ => false,
    }
}

/// Whether this place is a pre-test place now. `offer`: one of the offer's places (only they have a seat agent).
pub fn is_pretest_place(offer: bool, root_lib: &Path, running: Option<&str>) -> bool {
    offer && runs_pretest(root_lib, running)
}

/// `[phone_exit] enabled` as it applies: what bridge.toml says when it says it (`written`), else `pretest_place()`.
pub fn resolve(written: Option<bool>, pretest_place: impl FnOnce() -> bool) -> bool {
    written.unwrap_or_else(pretest_place)
}

/// [`resolve`] for this bridge: `place_home` is the config's (never $HOME: none, as in tests, is no pre-test place).
/// Reads a few small files, writes nothing.
pub fn enabled(written: Option<bool>, place_home: Option<&str>) -> bool {
    resolve(written, || {
        let Some(home) = place_home.map(Path::new) else { return false };
        let offer = crate::agent_email::place_token(home).is_some();
        is_pretest_place(offer, Path::new(ROOT_LIB), commit_of(&home.join("BipAgents")).as_deref())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PRE: &str = "aaaabbbbccccddddeeeeffff0000111122223333";
    const PROD: &str = "1111222233334444555566667777888899990000";

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A server whose pre-test checkout is at PRE and production's at `prod`.
    fn server(prod: &str) -> tempfile::TempDir {
        let lib = tempfile::tempdir().unwrap();
        write(&lib.path().join("repo-pretest/.git/HEAD"), &format!("{PRE}\n"));
        write(&lib.path().join("repo/.git/HEAD"), &format!("{prod}\n"));
        lib
    }

    #[test]
    fn a_place_running_the_pretest_version_production_does_not_have_is_a_pretest_place() {
        assert!(is_pretest_place(true, server(PROD).path(), Some(PRE)));
    }

    #[test]
    fn a_neighbour_on_production_is_not_one() {
        assert!(!is_pretest_place(true, server(PROD).path(), Some(PROD)));
    }

    #[test]
    fn after_the_promotion_it_is_off() {
        // production took the pre-test version: every place of the server runs it, none is a pre-test place
        assert!(!is_pretest_place(true, server(PRE).path(), Some(PRE)));
    }

    #[test]
    fn no_server_checkouts_or_not_the_offer_or_no_commit_is_never_one() {
        let empty = tempfile::tempdir().unwrap();
        assert!(!is_pretest_place(true, empty.path(), Some(PRE)));
        let lib = server(PROD);
        assert!(!is_pretest_place(false, lib.path(), Some(PRE)));
        assert!(!is_pretest_place(true, lib.path(), None));
        assert!(!is_pretest_place(true, lib.path(), Some(&PRE[..12])), "a short commit proves nothing");
        assert!(!is_pretest_place(true, lib.path(), Some("ref: refs/heads/main")));
    }

    #[test]
    fn written_in_bridge_toml_always_wins_else_on_for_a_pretest_place_only() {
        let lib = server(PROD);
        let pretest = || is_pretest_place(true, lib.path(), Some(PRE));
        let stable = || is_pretest_place(true, lib.path(), Some(PROD));
        assert!(resolve(None, pretest), "pre-test place, nothing written: on");
        assert!(!resolve(None, stable), "stable place, nothing written: off");
        assert!(!resolve(Some(false), pretest), "pre-test place, enabled = false: off");
        assert!(resolve(Some(true), stable), "stable place, enabled = true: on");
    }

    #[test]
    fn commits_read_through_refs_and_packed_refs_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let co = dir.path();
        write(&co.join(".git/HEAD"), "ref: refs/heads/main\n");
        assert_eq!(commit_of(co), None, "a ref that leads nowhere");
        write(&co.join(".git/packed-refs"), &format!("# pack-refs\n{PROD} refs/heads/main\n"));
        assert_eq!(commit_of(co).as_deref(), Some(PROD));
        write(&co.join(".git/refs/heads/main"), &format!("{PRE}\n"));
        assert_eq!(commit_of(co).as_deref(), Some(PRE));
        write(&co.join(".git/refs/heads/main"), "aaaabbbb\n");
        assert_eq!(commit_of(co), None, "not a whole commit");
        write(&co.join(".git/HEAD"), "ref: refs/../../etc/passwd\n");
        assert_eq!(commit_of(co), None, "never a path out of .git");
        write(&co.join(".git/HEAD"), &format!("{}\n", PRE.to_uppercase()));
        assert_eq!(commit_of(co).as_deref(), Some(PRE));
    }

    #[test]
    fn a_value_written_that_is_not_a_boolean_counts_as_off() {
        let data = tempfile::tempdir().unwrap();
        let mut d = json!({"bridge_key": "k".repeat(40), "data_dir": data.path().to_string_lossy()});
        d["phone_exit"] = json!({"enabled": "true"});
        assert!(!crate::config::parse_config(&d, None).unwrap().phone_exit.enabled);
        d["phone_exit"] = json!({"enabled": true});
        assert!(crate::config::parse_config(&d, None).unwrap().phone_exit.enabled);
    }
}

/// Independent review (30/11, review-phone-exit-pretest 1bc1097b3), adapted to « no mark » (Alex, 30/11).
#[cfg(test)]
mod review_tests {
    use super::*;
    use serde_json::json;

    const PRE: &str = "aaaabbbbccccddddeeeeffff0000111122223333";
    const PROD: &str = "1111222233334444555566667777888899990000";

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Production's checkout that can't be read as a commit proves nothing; one on a branch is read through its ref.
    #[test]
    fn review_production_checkout_unreadable_is_no_proof() {
        let lib = tempfile::tempdir().unwrap();
        write(&lib.path().join("repo-pretest/.git/HEAD"), &format!("{PRE}\n"));
        // root's production checkout on a branch, at the promoted pre-test commit
        write(&lib.path().join("repo/.git/HEAD"), "ref: refs/heads/main\n");
        write(&lib.path().join("repo/.git/refs/heads/main"), &format!("{PRE}\n"));
        assert!(
            !is_pretest_place(true, lib.path(), Some(PRE)),
            "a stable neighbour running the promoted version taken for a pre-test place"
        );
        // its branch's ref missing: unreadable, no proof
        std::fs::remove_file(lib.path().join("repo/.git/refs/heads/main")).unwrap();
        assert!(!is_pretest_place(true, lib.path(), Some(PRE)), "production unreadable taken as « not production's »");
        // no production checkout at all
        let lib = tempfile::tempdir().unwrap();
        write(&lib.path().join("repo-pretest/.git/HEAD"), &format!("{PRE}\n"));
        assert!(
            !is_pretest_place(true, lib.path(), Some(PRE)),
            "no production checkout: a stable place running that commit taken for a pre-test place"
        );
    }

    /// A production wave whose root checkout didn't move (prepare_shared failed) leaves a stable place on the
    /// pre-tested commit: that can't be told from a pre-test (accepted, 30/11), but it passes: once production's
    /// checkout moves, it is off, nothing kept anywhere.
    #[test]
    fn review_a_production_update_with_roots_checkout_behind_does_not_make_a_pretest_place() {
        let lib = tempfile::tempdir().unwrap();
        write(&lib.path().join("repo-pretest/.git/HEAD"), &format!("{PRE}\n"));
        write(&lib.path().join("repo/.git/HEAD"), &format!("{PROD}\n")); // prepare_shared(PRE) failed: still PROD
        let home = tempfile::tempdir().unwrap();
        write(&home.path().join("BipAgents/.git/HEAD"), &format!("{PRE}\n"));
        let running = commit_of(&home.path().join("BipAgents"));
        let _passing = is_pretest_place(true, lib.path(), running.as_deref());
        write(&lib.path().join("repo/.git/HEAD"), &format!("{PRE}\n")); // the next wave moved it
        assert!(!is_pretest_place(true, lib.path(), running.as_deref()), "on for good after a failed production wave");
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 1, "nothing kept in the place");
    }

    /// A pre-test place back on stable is off (nothing kept).
    #[test]
    fn review_a_pretest_place_back_on_stable_is_off() {
        let lib = tempfile::tempdir().unwrap();
        write(&lib.path().join("repo-pretest/.git/HEAD"), &format!("{PRE}\n"));
        write(&lib.path().join("repo/.git/HEAD"), &format!("{PROD}\n"));
        assert!(!resolve(None, || is_pretest_place(true, lib.path(), Some(PROD))));
        assert!(!resolve(Some(false), || is_pretest_place(true, lib.path(), Some(PRE))));
    }

    /// Odd paths neither panic nor turn it on.
    #[test]
    fn review_odd_paths_are_harmless() {
        let _ = runs_pretest(Path::new(ROOT_LIB), Some(PRE));
        assert!(!runs_pretest(Path::new("/nonexistent/bipagents"), Some(PRE)));
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("repo/.git/HEAD")).unwrap(); // HEAD a folder
        assert_eq!(commit_of(&dir.path().join("repo")), None);
    }

    /// Through parse_config: no place_home (tests, a bare config) is off; written true or false wins whatever the
    /// place is; nothing written on a place that isn't the offer is off; no file written in the data folder.
    #[test]
    fn review_parse_config_written_wins_and_a_bare_place_is_off() {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut d = json!({"bridge_key": "k".repeat(40), "data_dir": data.path().to_string_lossy()});
        assert!(!crate::config::parse_config(&d, None).unwrap().phone_exit.enabled);
        d["place_home"] = json!(home.path().to_string_lossy());
        write(&home.path().join("BipAgents/.git/HEAD"), &format!("{PRE}\n"));
        assert!(!crate::config::parse_config(&d, None).unwrap().phone_exit.enabled, "not the offer: off");
        d["phone_exit"] = json!({"enabled": true});
        assert!(crate::config::parse_config(&d, None).unwrap().phone_exit.enabled);
        d["phone_exit"] = json!({"enabled": false});
        assert!(!crate::config::parse_config(&d, None).unwrap().phone_exit.enabled);
        assert!(!data.path().join("pretest-place").exists(), "no mark any more");
    }
}
