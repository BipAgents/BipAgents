//! The phone exit on by default on a pre-test place (Alex, 30/11): the offer's places that get each version before the
//! others (the guichet's `pretest`, Alex's and his wife's) have it without anything written in bridge.toml, so it is
//! tried from the cloud, where sites refuse the datacenters' addresses. `[phone_exit] enabled` written in bridge.toml
//! always wins, true or false; elsewhere, nothing written, it stays off.
//!
//! How a place knows, without asking the guichet: a pre-test update order (`"pretest": true`) makes the server's seat
//! agent check that version out in root's own pre-test checkout (`/usr/local/lib/bipagents/repo-pretest`,
//! seat-agent.py `prepare_pretest`), apart from root's production checkout (`…/repo`), before the place's own update.
//! So a place runs a pre-test version when its checkout's commit is the pre-test checkout's and not production's:
//! both are root's, the place can't write them. That holds until the version is promoted (production's checkout then
//! has it too), so the bridge keeps a mark the first time it sees it (`pretest-place` in its data folder): a
//! pre-test place stays one between pre-tests. The mark is the place's own file, like bridge.toml: a place could write
//! it, as it could write `enabled = true`; the phone exit still needs its person's phone, consent and card.

use std::path::{Path, PathBuf};

/// Root's tools and checkouts on a server of the offer (seat-agent.py `LIB`).
pub const ROOT_LIB: &str = "/usr/local/lib/bipagents";
/// The mark, in the bridge's data folder.
pub const MARK: &str = "pretest-place";

/// A checkout's HEAD commit read without git (root's checkouts are detached: the commit itself), lowercase hex.
fn head_of(checkout: &Path) -> Option<String> {
    let text = std::fs::read_to_string(checkout.join(".git").join("HEAD")).ok()?;
    let text = text.trim().to_lowercase();
    (text.len() == 40 && text.chars().all(|c| c.is_ascii_hexdigit())).then_some(text)
}

/// Whether the commit this place runs (`running`, its 12 first characters or more) arrived as a pre-test: root's
/// pre-test checkout holds it and root's production checkout doesn't.
pub fn runs_pretest(root_lib: &Path, running: Option<&str>) -> bool {
    let Some(running) = running.map(|r| r.trim().to_lowercase()).filter(|r| r.len() >= 12) else {
        return false;
    };
    let same = |head: &str| head.starts_with(&running) || running.starts_with(head);
    match head_of(&root_lib.join("repo-pretest")) {
        Some(pretest) if same(&pretest) => !head_of(&root_lib.join("repo")).is_some_and(|prod| same(&prod)),
        _ => false,
    }
}

/// Whether this place is a pre-test place: it runs a pre-test version now (the mark is then written), or it did
/// before (the mark). `offer`: one of the offer's places (only they have a seat agent and its checkouts).
pub fn is_pretest_place(offer: bool, root_lib: &Path, running: Option<&str>, data_dir: &Path) -> bool {
    if !offer {
        return false;
    }
    let mark = data_dir.join(MARK);
    if runs_pretest(root_lib, running) {
        if !mark.exists() {
            let written = std::fs::create_dir_all(data_dir)
                .and_then(|_| std::fs::write(&mark, format!("{}\n", running.unwrap_or_default())));
            match written {
                Ok(()) => tracing::info!("phone exit: this place runs a pre-test version, kept as a pre-test place"),
                Err(err) => tracing::warn!(error = %err, "phone exit: the pre-test place's mark not written"),
            }
        }
        return true;
    }
    mark.is_file()
}

/// `[phone_exit] enabled` as it applies: what bridge.toml says when it says it (`written`), else `pretest_place()`.
pub fn resolve(written: Option<bool>, pretest_place: impl FnOnce() -> bool) -> bool {
    written.unwrap_or_else(pretest_place)
}

/// [`resolve`] for this bridge: `place_home` is the config's (never $HOME: none, as in tests, is no pre-test place).
pub fn enabled(written: Option<bool>, place_home: Option<&str>, data_dir: &str) -> bool {
    resolve(written, || {
        let Some(home) = place_home else { return false };
        let running = crate::cards::running_commit(Path::new(home));
        is_pretest_place(crate::handover::on_offer(), Path::new(ROOT_LIB), running.as_deref(), &PathBuf::from(data_dir))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRE: &str = "aaaabbbbccccddddeeeeffff0000111122223333";
    const PROD: &str = "1111222233334444555566667777888899990000";

    fn checkout(lib: &Path, name: &str, head: &str) {
        let git = lib.join(name).join(".git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), format!("{head}\n")).unwrap();
    }

    /// A server whose pre-test checkout is at PRE and production's at `prod`.
    fn server(prod: &str) -> tempfile::TempDir {
        let lib = tempfile::tempdir().unwrap();
        checkout(lib.path(), "repo-pretest", PRE);
        checkout(lib.path(), "repo", prod);
        lib
    }

    #[test]
    fn a_place_running_the_pretest_version_production_does_not_have_is_a_pretest_place() {
        let lib = server(PROD);
        let data = tempfile::tempdir().unwrap();
        assert!(runs_pretest(lib.path(), Some(&PRE[..12])));
        assert!(is_pretest_place(true, lib.path(), Some(&PRE[..12]), data.path()));
        assert!(data.path().join(MARK).is_file(), "kept for after the promotion");
    }

    #[test]
    fn a_neighbour_on_production_is_not_one() {
        let lib = server(PROD);
        let data = tempfile::tempdir().unwrap();
        assert!(!is_pretest_place(true, lib.path(), Some(&PROD[..12]), data.path()));
        assert!(!data.path().join(MARK).exists());
    }

    #[test]
    fn once_promoted_the_version_proves_nothing_but_the_mark_keeps_the_pretest_place() {
        let lib = server(PRE); // production took the pre-test version: every place of the server runs it
        let neighbour = tempfile::tempdir().unwrap();
        assert!(!is_pretest_place(true, lib.path(), Some(&PRE[..12]), neighbour.path()));
        let pretest = tempfile::tempdir().unwrap();
        std::fs::write(pretest.path().join(MARK), "x\n").unwrap();
        assert!(is_pretest_place(true, lib.path(), Some(&PRE[..12]), pretest.path()));
    }

    #[test]
    fn written_in_bridge_toml_always_wins_else_on_for_a_pretest_place_only() {
        let lib = server(PROD);
        let pretest = |data: &Path| is_pretest_place(true, lib.path(), Some(&PRE[..12]), data);
        let stable = |data: &Path| is_pretest_place(true, lib.path(), Some(&PROD[..12]), data);
        let (a, b, c, d) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        assert!(resolve(None, || pretest(a.path())), "pre-test place, nothing written: on");
        assert!(!resolve(None, || stable(b.path())), "stable place, nothing written: off");
        assert!(!resolve(Some(false), || pretest(c.path())), "pre-test place, enabled = false: off");
        assert!(resolve(Some(true), || stable(d.path())), "stable place, enabled = true: on");
        assert!(!c.path().join(MARK).exists(), "written: the place isn't even looked at");
    }

    #[test]
    fn no_server_checkouts_or_not_the_offer_is_never_one() {
        let empty = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        assert!(!is_pretest_place(true, empty.path(), Some(&PRE[..12]), data.path()));
        let lib = server(PROD);
        assert!(!is_pretest_place(false, lib.path(), Some(&PRE[..12]), data.path()));
        assert!(!is_pretest_place(true, lib.path(), None, data.path()));
        checkout(lib.path(), "repo-pretest", "ref: refs/heads/main"); // not a detached commit: nothing proven
        assert!(!runs_pretest(lib.path(), Some(&PRE[..12])));
    }
}
