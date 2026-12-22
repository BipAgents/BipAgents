//! Tests that need a process of their own: what they read (the environment, a serving state) belongs to the whole
//! process, and the other tests of this binary run beside them.

/// Runs the calling test again, alone, in a child process with `env`; true in the parent once the child passed (a
/// failure panics with its output). At the top of the test: `if isolated(&[]) { return; }`.
pub(crate) fn isolated(env: &[(&str, &str)]) -> bool {
    const MARK: &str = "BIP_TEST_OWN_PROCESS";
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    if std::env::var(MARK).as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(MARK, name)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && out.contains("1 passed"),
        "{name}, alone in its process:\n{out}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// [`isolated`] on the managed places' conversations (threads/lab.rs), as their bridge serves them.
pub(crate) fn lab() -> bool {
    isolated(&[("BIPAGENTS_LAB_REFONTE", "1")])
}
