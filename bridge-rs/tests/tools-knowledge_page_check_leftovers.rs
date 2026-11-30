//! What a layout check leaves running (30/11: ~500 Chromium processes of checks on the build server, some at 95 % CPU
//! for a day, each on a page that loops for ever). A check that ends — past its deadline, or answered — leaves nothing
//! of its browser, whatever starts it. No real Chromium here: stand-ins for what was measured on the build server
//! (page_check.rs run_within, origin/main 131f4cb12, a page with `while(true){}`):
//! - a launcher that runs the browser as its child (a script without `exec`): a KILL to the launcher left the whole
//!   browser running, 14 processes per check;
//! - a launcher that hands the browser to a daemon and passes it a TERM, as `podman run` does with conmon (the build
//!   server's bip-chrome): a KILL to it left the container running, 10 processes per check;
//! - a browser that answers and leaves a child running; one whose child also holds its output (the check waited on it
//!   for as long as it ran, past any deadline).
//!
//! Its own test binary: it sets `BIP_PAGE_CHROME` (each stand-in in turn).

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use bipbridge::page_check::{self, Found};

static ONE: Mutex<()> = Mutex::new(());

/// The probe that follows a slow check (an empty page, `<p>ok</p>`) gets an answer at once from every stand-in.
const PROBE: &str = "for a in \"$@\"; do case \"$a\" in --user-data-dir=*) d=\"${a#--user-data-dir=}\";; esac; done\n\
grep -q '<p>ok</p>' \"$d/c/p.html\" && exit 0\n";
const ANSWER: &str =
    "printf '<pre id=\"bip-check\">[{\"width\":390,\"page\":390},{\"width\":820,\"page\":820}]</pre>'\n";

/// The processes of this account still running one of this test process's checks: their command line holds its
/// folder (`bip-page-check-<pid>-…`). Only those are ever counted or stopped here.
fn left() -> Vec<String> {
    let mark = format!("bip-page-check-{}-", std::process::id());
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    // -ww: whole lines, whatever COLUMNS says
    let out =
        std::process::Command::new("ps").args(["-ww", "-U", &uid.to_string(), "-o", "pid=,args="]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(&mark)).map(|l| l.trim().to_string()).collect()
}

/// What is left once a check is over: none within a moment, else what is still there.
fn settled() -> Vec<String> {
    let waited = Instant::now();
    loop {
        let now = left();
        if now.is_empty() || waited.elapsed() > Duration::from_secs(3) {
            return now;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Whatever the test found, what its stand-ins left is stopped as it ends (this process's checks only).
struct Sweep;
impl Drop for Sweep {
    fn drop(&mut self) {
        for line in left() {
            if let Some(pid) = line.split_whitespace().next().and_then(|p| p.parse::<libc::pid_t>().ok()) {
                // SAFETY: kill only sends a signal, to a process of this account running one of this process's checks.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }
}

struct Run {
    /// None: the check had not ended 8 s later.
    found: Option<Option<Vec<Found>>>,
    took: Duration,
    left: Vec<String>,
}

/// One check of a page that loops for ever, `body` standing in for Chromium.
fn check_with(name: &str, body: &str) -> Run {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _sweep = Sweep;
    let scratch = tempfile::tempdir().unwrap();
    let chrome = scratch.path().join(name);
    std::fs::write(&chrome, format!("#!/bin/sh\n{PROBE}{body}")).unwrap();
    std::fs::set_permissions(&chrome, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("BIP_PAGE_CHROME", &chrome);
    let config = bipbridge::config::Config::with_key("k".repeat(40));
    let (locked, _) = bipbridge::pages::lock_with("<h1>Boucle</h1><script>for(;;){}</script>", "Boucle", None);
    // in a thread: a check that waits for ever fails the test instead of holding it
    let (sent, got) = std::sync::mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let _ = sent.send(page_check::check(&config, &locked));
    });
    let found = got.recv_timeout(Duration::from_secs(8)).ok();
    let took = started.elapsed();
    let left = settled();
    eprintln!("{name}: {took:?} found={found:?} left={left:#?}");
    Run { found, took, left }
}

const FOREVER: &str = "sh -c 'while :; do sleep 1; done' browser \"$@\"";

#[test]
fn a_launcher_that_runs_the_browser_as_its_child_leaves_nothing_at_the_deadline() {
    let run = check_with("launcher", &format!("{FOREVER}\n"));
    assert_eq!(run.found, Some(None), "past the deadline: not checked");
    assert!(run.took < page_check::DEADLINE + Duration::from_millis(1500), "create_page waited {:?}", run.took);
    assert_eq!(run.left, Vec::<String>::new(), "the browser left running");
}

/// As `podman run`: the browser is the daemon's (conmon's), outside the launcher's group, and a TERM to the launcher is
/// passed on to it; a KILL to the launcher leaves it running.
#[test]
fn a_launcher_whose_browser_a_daemon_runs_gets_it_stopped_at_the_deadline() {
    if !Path::new("/usr/bin/setsid").exists() && !Path::new("/bin/setsid").exists() {
        eprintln!("no setsid here: skipped");
        return;
    }
    let body = "setsid sh -c 'trap \"exit 0\" TERM; while :; do sleep 0.1; done' browser \"$@\" </dev/null >/dev/null 2>&1 &\n\
b=$!\ntrap 'kill -TERM $b; exit 143' TERM\nwait $b\n";
    let run = check_with("podman-like", body);
    assert_eq!(run.found, Some(None));
    assert!(run.took < page_check::DEADLINE + Duration::from_millis(1500), "create_page waited {:?}", run.took);
    assert_eq!(run.left, Vec::<String>::new(), "the daemon's browser left running");
}

#[test]
fn a_browser_that_answers_and_leaves_a_child_running_leaves_nothing() {
    let run = check_with("answers", &format!("{FOREVER} </dev/null >/dev/null 2>&1 &\n{ANSWER}"));
    assert_eq!(run.found.flatten().map(|f| f.len()), Some(2), "the answer is read");
    assert!(run.took < Duration::from_millis(1500), "{:?}", run.took);
    assert_eq!(run.left, Vec::<String>::new(), "its child left running");
}

#[test]
fn a_child_holding_the_browser_output_never_holds_the_check() {
    let run = check_with("holds-output", &format!("{FOREVER} </dev/null &\n{ANSWER}"));
    assert!(run.found.is_some(), "the check still waits on what holds the output ({:?})", run.took);
    assert!(run.took < Duration::from_millis(1500), "{:?}", run.took);
    assert_eq!(run.found.flatten().map(|f| f.len()), Some(2), "the answer is read");
    assert_eq!(run.left, Vec::<String>::new(), "its child left running");
}
