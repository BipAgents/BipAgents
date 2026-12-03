//! The agents' browsers watched by the bridge (Alex, 2/12: his agent Vie's visible browser looked stuck on his aibox;
//! its container `bipagents-browser-vie` ran, Chrome's GPU process at ~28 % CPU without end, nothing asked of it).
//! Until then only a call over `browser_mcp::CALL_SECONDS` ended anything (`end_stuck_server`), and only the MCP
//! server: a Chrome going round in circles while nobody called it was never started again.
//!
//! About every minute (`MINUTE`), each browser of this place whose container runs (an agent's own,
//! `bipagents-browser-<agent>`, and each task's, `…-<agent>--<task>`) is looked at:
//!
//! - does it answer? `GET /bipagents/relay` (the container's relay answers it) then `GET /json/version` (Chrome, through
//!   the relay, with the browser's secret), each within `PROBE_SECONDS`. Refused: its container is stopped, nothing to
//!   watch. Closed with no answer: no Chrome runs in it (not yet, or no more), or a hold lets nothing through: fine.
//!   No answer in time: a miss (`Probe::Silent`);
//! - its container's CPU over the last minute, % of one core, from its cgroup's `cpu.stat` (its first process found
//!   once with `<engine> inspect`).
//!
//! It is started again (`systemctl --user try-restart`, never one stopped meanwhile: Chrome and its pages go, its
//! profile — logins and sessions — stays) when it missed `MISSES` checks in a row, or when it used more than
//! `CPU_PERCENT` for `CPU_MINUTES` while nothing
//! went on: no call of the agent's (`browser_mcp::ACTED_FILE`, touched by bip-browser-mcp at each call's start and end
//! and every 15 s of a long one, and by the bridge when it acts in the browser), nobody holding it (« Prendre la
//! main »: `hold.token`; a payment or a vault fill), nobody watching its desktop (the frames cost CPU too). Never while
//! a call runs or it is held, looked at again in its container right before (`going_on_command`: the gates' call
//! counts, the hold's flag); at most once per `SPACING_MINUTES` per browser; and once `GIVE_UP` restarts did not help
//! (each needed again within `FAILED_WITHIN_MINUTES`), it is left alone and the log says so.
//!
//! One log line per restart, with the agent and why: never anything of its pages (none is read). When the agent was
//! working with it (a run of it that called its browser goes on), its next browser answer carries a sentence for the
//! model (`browser_mcp::RESTARTED_FILE`, `restart_note_text`). Nothing new in the apps.
//!
//! Its cost (measured on aibox, 2/12): two loopback HTTP requests and one small file read per running browser and
//! minute, ~0.2 ms of the bridge's CPU each time; one `podman inspect` per container start (~25 ms, its process ~45 MB
//! for that moment); no memory to speak of (one small entry per browser).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::browsers::{self, pyx};
use crate::config::{Config, SharedConfig};
use crate::runs::RunHub;

/// How often each browser is looked at, in seconds: the watch's minute. Every other time below is in these minutes.
pub const MINUTE: f64 = 60.0;
/// How long each of the two requests of a look may take (`probe`).
pub const PROBE_SECONDS: f64 = 5.0;
/// Looks in a row with no answer before a restart.
pub const MISSES: u32 = 3;
/// Above this CPU (% of one core, the whole container) with nothing going on for `CPU_MINUTES`: a restart. Measured
/// on aibox with the browser image (2/12): Chrome idle on a page 1–4 %, a page with a CSS animation 8.5 % with the GPU
/// and 47 % without (software rendering), a page whose script never yields 100 % (its DevTools still answer then).
pub const CPU_PERCENT: f64 = 20.0;
pub const CPU_MINUTES: f64 = 10.0;
/// At most one restart per browser in this many minutes.
pub const SPACING_MINUTES: f64 = 15.0;
/// A restart needed again within this many minutes of the last one: the last one did not help.
pub const FAILED_WITHIN_MINUTES: f64 = 60.0;
/// Restarts that did not help, after which the browser is left alone (until the bridge starts again).
pub const GIVE_UP: u32 = 3;
/// `ACTED_FILE` touched this recently (seconds): a call runs now (bip-browser-mcp touches it every 15 s of one).
pub const IN_CALL_SECONDS: f64 = 25.0;
/// The person watched its desktop this recently (seconds; the bridge marks it every minute of frames sent).
pub const WATCHED_SECONDS: f64 = 150.0;
/// The person's hold lapses after this long (seconds; browser/hold_gate.py `LIMIT`).
pub const HOLD_SECONDS: f64 = 900.0;
/// How long the look into the container (`going_on_command`) and the restart may take.
const LOOK: Duration = Duration::from_secs(20);
const RESTART_WAIT: Duration = Duration::from_secs(120);

/// The watch's minute in seconds: `MINUTE`, or the tests' `BIP_TEST_BROWSER_WATCH_SECONDS` (1 to 60, said in the log).
pub fn minute() -> f64 {
    let Some(seconds) = std::env::var("BIP_TEST_BROWSER_WATCH_SECONDS").ok().and_then(|s| s.trim().parse::<f64>().ok())
    else {
        return MINUTE;
    };
    let minute = seconds.clamp(1.0, MINUTE);
    tracing::warn!(seconds = minute, "browser watchdog: a minute of the watch lasts a test's seconds");
    minute
}

/// Each request of a look: `PROBE_SECONDS`, shorter with a test's short minute.
fn probe_within(minute: f64) -> Duration {
    Duration::from_secs_f64(PROBE_SECONDS.min((2.0 * minute).max(1.0)))
}

// -- a look at its DevTools ------------------------------------------------------------------------------------------

/// What a look at a browser's DevTools port found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// Nothing listens there: its container is stopped.
    Down,
    /// Its relay answers but no Chrome does (none runs in it now, or a hold lets nothing through): nothing to say.
    NoChrome,
    /// Chrome answered.
    Fine,
    /// No answer in time: its relay or its Chrome hangs.
    Silent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Refused,
    Closed,
    Answered,
    TimedOut,
}

/// One plain HTTP request to 127.0.0.1:`port`: whether something answered (only the first bytes are read).
async fn ask(port: u16, path: &str, secret: Option<&str>, within: Duration) -> Asked {
    let talk = async {
        let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else { return Asked::Refused };
        let shown = secret.map(|s| format!("{}: {s}\r\n", browsers::CDP_HEADER)).unwrap_or_default();
        let head = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{shown}Connection: close\r\n\r\n");
        if stream.write_all(head.as_bytes()).await.is_err() {
            return Asked::Closed;
        }
        let mut first = [0u8; 16];
        match stream.read(&mut first).await {
            Ok(n) if n > 0 => Asked::Answered,
            _ => Asked::Closed,
        }
    };
    tokio::time::timeout(within, talk).await.unwrap_or(Asked::TimedOut)
}

/// The look at a browser's DevTools port (`port`, behind its `secret`), each request within `within`.
pub async fn probe(port: u16, secret: Option<&str>, within: Duration) -> Probe {
    match ask(port, "/bipagents/relay", None, within).await {
        Asked::Refused => return Probe::Down,
        Asked::TimedOut => return Probe::Silent,
        // a relay that let nothing through (an image before its own route, no Chrome behind it), one starting
        Asked::Closed => return Probe::NoChrome,
        Asked::Answered => {}
    }
    match ask(port, "/json/version", secret, within).await {
        Asked::Answered => Probe::Fine,
        Asked::TimedOut => Probe::Silent,
        Asked::Closed => Probe::NoChrome,
        Asked::Refused => Probe::Down,
    }
}

// -- its CPU ---------------------------------------------------------------------------------------------------------

/// The cgroup v2 `cpu.stat` of the process whose `/proc/<pid>/cgroup` is `text` (None: cgroup v1, or none).
pub fn cpu_stat_of(text: &str) -> Option<PathBuf> {
    let path = text.lines().find_map(|line| line.strip_prefix("0::"))?.trim();
    path.starts_with('/').then(|| PathBuf::from(format!("/sys/fs/cgroup{path}/cpu.stat")))
}

/// `usage_usec` of a `cpu.stat`.
pub fn usage_usec(text: &str) -> Option<u64> {
    text.lines().find_map(|line| line.strip_prefix("usage_usec ")).and_then(|n| n.trim().parse().ok())
}

/// A container's CPU meter: its cgroup's `cpu.stat` (None: none found, looked for again after `RETRY_MINUTES`) and
/// its last reading (usage in µs, at monotonic seconds).
struct Meter {
    stat: Option<PathBuf>,
    found: f64,
    last: Option<(u64, f64)>,
}

const RETRY_MINUTES: f64 = 30.0;

/// The engine a browser's container runs with: its settings' (`mcp.json`), else this machine's.
fn engine_of(config: &Config, name: &str) -> Option<String> {
    std::fs::read_to_string(browsers::folder(config, name).join("mcp.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["server"][0].as_str().map(str::to_string))
        .or_else(|| browsers::runtime(config))
}

/// A command's output (stdout), killed when it takes longer than `within`.
async fn output(command: &[String], within: Duration) -> Option<(i32, String)> {
    let (program, rest) = command.split_first()?;
    let run = tokio::process::Command::new(program)
        .args(rest)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(within, run).await.ok()?.ok()?;
    Some((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// Its container's cgroup `cpu.stat`: its first process (`<engine> inspect`), then that process' cgroup.
async fn find_stat(config: &Config, name: &str) -> Option<PathBuf> {
    let engine = engine_of(config, name)?;
    let command = [engine, "inspect".into(), "--format".into(), "{{.State.Pid}}".into(), browsers::container(name)];
    let (code, text) = output(&command, LOOK).await?;
    let pid = text.trim().parse::<u32>().ok().filter(|p| code == 0 && *p > 0)?;
    let stat = cpu_stat_of(&std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?)?;
    std::fs::metadata(&stat).is_ok().then_some(stat)
}

// -- what goes on in it ------------------------------------------------------------------------------------------------

/// What the bridge sees of a browser's use, on this machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Signs {
    /// Seconds since the agent's (or the bridge's) last action in it (`ACTED_FILE`); infinite: none.
    pub acted_age: f64,
    /// The person holds it (« Prendre la main »: `hold.token`, younger than `HOLD_SECONDS`).
    pub held: bool,
    /// A card payment (or a vault fill) holds it.
    pub paying: bool,
    /// The person watches its desktop.
    pub watched: bool,
}

/// Seconds since `path` was last modified (infinite: no such file).
fn age_of(path: &Path) -> f64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| (crate::py::time_time() - t.as_secs_f64()).max(0.0))
        .unwrap_or(f64::INFINITY)
}

impl Signs {
    pub fn read(config: &Config, name: &str) -> Signs {
        let folder = browsers::folder(config, name);
        Signs {
            acted_age: age_of(&folder.join(crate::browser_mcp::ACTED_FILE)),
            held: age_of(&folder.join(browsers::HOLD_TOKEN)) < HOLD_SECONDS,
            paying: crate::card_pay::holding(name),
            watched: browsers::watched_within(name, WATCHED_SECONDS),
        }
    }

    /// Something uses it right now: a call runs, the person holds it, a payment does. Never restarted then.
    pub fn in_use(&self) -> bool {
        self.acted_age < IN_CALL_SECONDS || self.held || self.paying
    }

    /// Something used it during the last `interval` seconds (the person watching included): its CPU is not its own.
    pub fn going_on(&self, interval: f64) -> bool {
        self.acted_age < interval + IN_CALL_SECONDS || self.held || self.paying || self.watched
    }
}

/// Run in the container right before a restart: 3 when a hold is there (a payment's, or the person's younger than
/// `HOLD_SECONDS`, as browser/hold_gate.py reads it), 4 when one of its gates counts a call running
/// (`card_pay::CALLS_DIR`), else 0. Reads only.
pub fn going_on_command() -> String {
    format!(
        "f={HOLD}; if [ -f \"$f\" ]; then [ \"$(head -c 4 \"$f\")\" = card ] && exit 3; \
         [ $(( $(date +%s) - $(stat -c %Y \"$f\") )) -lt {held} ] && exit 3; fi; \
         for c in {CALLS}/*; do [ -f \"$c\" ] || continue; [ -d \"/proc/${{c##*/}}\" ] || continue; \
         [ \"$(cat \"$c\" 2>/dev/null)\" = 0 ] || exit 4; done; exit 0",
        HOLD = browsers::HOLD_FLAG,
        CALLS = crate::card_pay::CALLS_DIR,
        held = HOLD_SECONDS as u64
    )
}

/// What the look into the container said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inside {
    Free,
    Held,
    Calls,
    /// It could not be asked (an engine that fails, a look that hangs): the bridge's own signs decide.
    Unknown,
}

async fn inside(config: &Config, name: &str) -> Inside {
    let Some(engine) = engine_of(config, name) else { return Inside::Unknown };
    let command = [engine, "exec".into(), browsers::container(name), "sh".into(), "-c".into(), going_on_command()];
    match output(&command, LOOK).await.map(|(code, _)| code) {
        Some(0) => Inside::Free,
        Some(3) => Inside::Held,
        Some(4) => Inside::Calls,
        _ => Inside::Unknown,
    }
}

// -- the decision ----------------------------------------------------------------------------------------------------

/// Why a browser is restarted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    /// `MISSES` looks in a row with no answer.
    Silent,
    /// Its CPU over `CPU_PERCENT` for `CPU_MINUTES` with nothing going on (the last minute's, %).
    Cpu(f64),
}

impl Reason {
    /// For the agent's note (`browser_mcp::restart_note_text`).
    pub fn code(&self) -> &'static str {
        match self {
            Reason::Silent => "silent",
            Reason::Cpu(_) => "cpu",
        }
    }

    /// For the log.
    pub fn text(&self) -> String {
        match self {
            Reason::Silent => format!("it stopped answering ({MISSES} looks in a row)"),
            Reason::Cpu(percent) => {
                format!("it kept using {percent:.0} % CPU for {CPU_MINUTES:.0} minutes with nothing going on")
            }
        }
    }
}

/// Whether a restart may go ahead now (`Watch::gate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Go,
    /// The last restart was less than `SPACING_MINUTES` ago.
    Wait,
    /// `GIVE_UP` restarts did not help: left alone from now on (said once, by the caller).
    GiveUpNow,
    /// Left alone already.
    GaveUp,
}

/// One browser's watch, from one look to the next.
#[derive(Default)]
pub struct Watch {
    /// Looks in a row with no answer.
    pub misses: u32,
    /// Since when (monotonic seconds) its CPU has been over `CPU_PERCENT` with nothing going on.
    pub hot_since: Option<f64>,
    meter: Option<Meter>,
    /// Its last restart (monotonic seconds).
    last: Option<f64>,
    /// Restarts in a row that did not help.
    failed: u32,
    /// The last restart is counted in `failed` already.
    counted: bool,
    gave_up: bool,
}

impl Watch {
    /// Its container is stopped: nothing counts from before (its restarts do).
    pub fn down(&mut self) {
        self.misses = 0;
        self.hot_since = None;
        self.meter = None;
    }

    /// This look: `probe`, its CPU over the last minute (`(percent, since)`: since that minute's start), whether
    /// something went on in it meanwhile; `now` (monotonic seconds), `minute` (the watch's, in seconds). Why it must be
    /// restarted, if it must (`gate` then says whether it may now).
    pub fn verdict(
        &mut self,
        probe: Probe,
        cpu: Option<(f64, f64)>,
        going_on: bool,
        now: f64,
        minute: f64,
    ) -> Option<Reason> {
        self.misses = if probe == Probe::Silent { self.misses + 1 } else { 0 };
        match cpu {
            Some((percent, since)) if !going_on && percent > CPU_PERCENT => {
                self.hot_since.get_or_insert(since);
            }
            _ => self.hot_since = None,
        }
        if self.misses >= MISSES {
            return Some(Reason::Silent);
        }
        match (self.hot_since, cpu) {
            (Some(since), Some((percent, _))) if now - since >= CPU_MINUTES * minute - 1e-6 => {
                Some(Reason::Cpu(percent))
            }
            _ => None,
        }
    }

    /// Whether a restart may go ahead now. A restart needed again within `FAILED_WITHIN_MINUTES` of the last one
    /// counts that one as failed (once); past it, the last one helped.
    pub fn gate(&mut self, now: f64, minute: f64) -> Gate {
        if self.gave_up {
            return Gate::GaveUp;
        }
        if let Some(last) = self.last {
            let since = now - last;
            if since < SPACING_MINUTES * minute {
                return Gate::Wait;
            }
            if since < FAILED_WITHIN_MINUTES * minute {
                if !self.counted {
                    self.failed += 1;
                    self.counted = true;
                }
            } else {
                self.failed = 0;
                self.counted = false;
            }
        }
        if self.failed >= GIVE_UP {
            self.gave_up = true;
            return Gate::GiveUpNow;
        }
        Gate::Go
    }

    /// It was restarted at `now` (`ok`: the command succeeded; a failed one counts as a restart that did not help).
    /// Whether it is left alone from now on.
    pub fn restarted(&mut self, now: f64, ok: bool) -> bool {
        self.last = Some(now);
        self.counted = !ok;
        if !ok {
            self.failed += 1;
        }
        self.down();
        if self.failed >= GIVE_UP {
            self.gave_up = true;
        }
        self.gave_up
    }

    /// Its CPU over the last minute: (% of one core, since when), None at the first reading or when it can't be read.
    async fn cpu(&mut self, config: &Config, name: &str, now: f64, minute: f64) -> Option<(f64, f64)> {
        let stale = self.meter.as_ref().is_some_and(|m| m.stat.is_none() && now - m.found > RETRY_MINUTES * minute);
        if self.meter.is_none() || stale {
            self.meter = Some(Meter { stat: find_stat(config, name).await, found: now, last: None });
        }
        let meter = self.meter.as_mut()?;
        let stat = meter.stat.as_ref()?;
        let Some(usage) = std::fs::read_to_string(stat).ok().as_deref().and_then(usage_usec) else {
            self.meter = None; // its container started again (another cgroup): found again at the next look
            return None;
        };
        let (before, since) = meter.last.replace((usage, now))?;
        (now > since).then(|| (usage.saturating_sub(before) as f64 / 1e6 / (now - since) * 100.0, since))
    }
}

// -- the watch ---------------------------------------------------------------------------------------------------------

/// The browsers of this place, with their DevTools port: the folders under `[browser] root` of its agents and of
/// their tasks (`browsers::task_browser`).
fn browsers_of(config: &Config) -> Vec<(String, u16)> {
    let Ok(entries) = std::fs::read_dir(&config.browser.root) else { return Vec::new() };
    let agents: Vec<&str> = config.agents.values().map(|a| a.name.as_str()).collect();
    entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|name| agents.contains(&browsers::task_browser_agent(name).unwrap_or(name)))
        .filter_map(|name| {
            let port = browsers::ports_of(config, &name)?.get("cdp").copied()?;
            Some((name, port))
        })
        .collect()
}

/// The watch, for as long as the bridge runs (app.rs). Only on Linux with a container engine: where agents' browsers
/// exist.
pub async fn watch_forever(config: SharedConfig, hub: Arc<RunHub>) {
    let minute = minute();
    let mut watches: HashMap<String, Watch> = HashMap::new();
    loop {
        tokio::time::sleep(Duration::from_secs_f64(minute)).await;
        let config = config.get();
        if browsers::system() != "Linux" || browsers::runtime(&config).is_none() {
            continue;
        }
        let found = browsers_of(&config);
        watches.retain(|name, _| found.iter().any(|(n, _)| n == name));
        for (name, _) in &found {
            watches.entry(name.clone()).or_default();
        }
        let looks = watches.iter_mut().filter_map(|(name, watch)| {
            let port = found.iter().find(|(n, _)| n == name)?.1;
            Some(look(&config, &hub, name, port, watch, minute))
        });
        futures::future::join_all(looks).await;
    }
}

/// One look at one browser, and its restart when due.
async fn look(config: &Config, hub: &RunHub, name: &str, port: u16, watch: &mut Watch, minute: f64) {
    let now = crate::py::monotonic();
    let probe = probe(port, browsers::devtools_secret(port).as_deref(), probe_within(minute)).await;
    if probe == Probe::Down {
        watch.down();
        return;
    }
    let cpu = watch.cpu(config, name, now, minute).await;
    let signs = Signs::read(config, name);
    let going_on = signs.going_on(cpu.map_or(minute, |(_, since)| now - since));
    let Some(reason) = watch.verdict(probe, cpu, going_on, now, minute) else { return };
    if signs.in_use() {
        return; // never while a call runs or it is held: looked at again next time
    }
    let agent = browsers::task_browser_agent(name).unwrap_or(name);
    match watch.gate(now, minute) {
        Gate::Go => {}
        Gate::Wait | Gate::GaveUp => return,
        Gate::GiveUpNow => {
            tracing::warn!(agent = %agent, browser = %name, reason = %reason.text(),
                "browser watchdog: {GIVE_UP} restarts did not help, left alone until the bridge starts again");
            return;
        }
    }
    // a payment or a vault fill holds the agent's lock from before its hold to after it (card_pay.rs): never meanwhile
    let Ok(_no_payment_meanwhile) = crate::card_pay::lock_of(name).try_lock_owned() else { return };
    if matches!(inside(config, name).await, Inside::Held | Inside::Calls) {
        return;
    }
    let systemctl = pyx::which("systemctl").unwrap_or_else(|| "systemctl".into());
    let command = vec![systemctl, "--user".into(), "try-restart".into(), browsers::container(name)];
    let ok = tokio::time::timeout(RESTART_WAIT, (browsers::default_exec())(command)).await.is_ok_and(|code| code == 0);
    tracing::warn!(agent = %agent, browser = %name, reason = %reason.text(), ok = ok, "browser watchdog: browser restarted");
    if ok && hub.browser_run(agent) {
        // said to the agent with its next browser answer (bip-browser-mcp, `restart_note`)
        let mark = json!({"at": crate::py::time_time(), "reason": reason.code()});
        let path = browsers::folder(config, name).join(crate::browser_mcp::RESTARTED_FILE);
        if crate::py::write_with_mode(&path.to_string_lossy(), mark.to_string().as_bytes(), 0o600).is_err() {
            tracing::warn!(agent = %agent, browser = %name, "browser watchdog: the restart not kept for the agent");
        }
    }
    if watch.restarted(now, ok) {
        tracing::warn!(agent = %agent, browser = %name,
            "browser watchdog: {GIVE_UP} restarts did not help, left alone until the bridge starts again");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: f64 = 60.0;

    #[test]
    fn three_looks_with_no_answer_in_a_row_ask_for_a_restart() {
        let mut watch = Watch::default();
        assert_eq!(watch.verdict(Probe::Silent, None, false, 0.0, M), None);
        assert_eq!(watch.verdict(Probe::Silent, None, false, 60.0, M), None);
        // an answer in between starts the count again
        assert_eq!(watch.verdict(Probe::Fine, None, false, 120.0, M), None);
        assert_eq!(watch.verdict(Probe::Silent, None, false, 180.0, M), None);
        assert_eq!(watch.verdict(Probe::Silent, None, false, 240.0, M), None);
        assert_eq!(watch.verdict(Probe::Silent, None, false, 300.0, M), Some(Reason::Silent));
        // a browser with no Chrome running in it is no miss
        let mut idle = Watch::default();
        for i in 0..10 {
            assert_eq!(idle.verdict(Probe::NoChrome, None, false, i as f64 * M, M), None);
        }
    }

    #[test]
    fn a_hot_cpu_asks_for_a_restart_only_after_its_ten_minutes_with_nothing_going_on() {
        let mut watch = Watch::default();
        // minute k measured from (k-1)*60 to k*60
        for k in 1..10 {
            let at = k as f64 * M;
            assert_eq!(watch.verdict(Probe::Fine, Some((85.0, at - M)), false, at, M), None, "minute {k}");
        }
        assert_eq!(watch.verdict(Probe::Fine, Some((85.0, 9.0 * M)), false, 10.0 * M, M), Some(Reason::Cpu(85.0)));
        // something going on (a call, the person watching) starts the ten minutes again
        let mut watched = Watch::default();
        for k in 1..=9 {
            let at = k as f64 * M;
            watched.verdict(Probe::Fine, Some((85.0, at - M)), false, at, M);
        }
        assert_eq!(watched.verdict(Probe::Fine, Some((85.0, 9.0 * M)), true, 10.0 * M, M), None);
        assert_eq!(watched.hot_since, None);
        for k in 11..20 {
            let at = k as f64 * M;
            assert_eq!(watched.verdict(Probe::Fine, Some((85.0, at - M)), false, at, M), None, "minute {k}");
        }
        assert_eq!(watched.verdict(Probe::Fine, Some((85.0, 19.0 * M)), false, 20.0 * M, M), Some(Reason::Cpu(85.0)));
        // a calm minute, or one that could not be measured, too
        let mut calm = Watch::default();
        for k in 1..=9 {
            calm.verdict(Probe::Fine, Some((85.0, (k - 1) as f64 * M)), false, k as f64 * M, M);
        }
        assert_eq!(calm.verdict(Probe::Fine, Some((3.0, 9.0 * M)), false, 10.0 * M, M), None);
        assert_eq!(calm.verdict(Probe::Fine, Some((85.0, 10.0 * M)), false, 11.0 * M, M), None);
        // under the threshold, never
        let mut low = Watch::default();
        for k in 1..100 {
            assert_eq!(low.verdict(Probe::Fine, Some((CPU_PERCENT, (k - 1) as f64 * M)), false, k as f64 * M, M), None);
        }
    }

    #[test]
    fn at_most_one_restart_per_quarter_hour_and_never_in_a_loop() {
        let mut watch = Watch::default();
        assert_eq!(watch.gate(0.0, M), Gate::Go);
        assert!(!watch.restarted(0.0, true));
        // within 15 minutes: wait
        assert_eq!(watch.gate(14.0 * M, M), Gate::Wait);
        // needed again within the hour: the first did not help (1)
        assert_eq!(watch.gate(15.0 * M, M), Gate::Go);
        // a look into the container that put it off: asked again, counted once
        assert_eq!(watch.gate(16.0 * M, M), Gate::Go);
        assert!(!watch.restarted(16.0 * M, true));
        assert_eq!(watch.gate(31.0 * M, M), Gate::Go); // (2)
        assert!(!watch.restarted(31.0 * M, true));
        // the third that did not help: left alone, said once, then never again
        assert_eq!(watch.gate(46.0 * M, M), Gate::GiveUpNow);
        assert_eq!(watch.gate(200.0 * M, M), Gate::GaveUp);
        // a restart that helped (none needed for an hour) starts the count again
        let mut helped = Watch::default();
        helped.gate(0.0, M);
        helped.restarted(0.0, true);
        helped.gate(20.0 * M, M);
        helped.restarted(20.0 * M, true);
        assert_eq!(helped.failed, 1);
        assert_eq!(helped.gate(90.0 * M, M), Gate::Go);
        assert_eq!(helped.failed, 0);
        // restarts whose command failed count at once
        let mut broken = Watch::default();
        for (i, at) in [0.0, 15.0, 30.0].iter().enumerate() {
            assert_eq!(broken.gate(at * M, M), Gate::Go, "restart {i}");
            assert_eq!(broken.restarted(at * M, false), i == 2);
        }
        assert_eq!(broken.gate(45.0 * M, M), Gate::GaveUp);
    }

    #[test]
    fn a_stopped_container_forgets_its_misses_and_its_hot_minutes_not_its_restarts() {
        let mut watch = Watch::default();
        watch.verdict(Probe::Silent, None, false, 0.0, M);
        watch.verdict(Probe::Silent, Some((90.0, 0.0)), false, 60.0, M);
        watch.gate(0.0, M);
        watch.restarted(0.0, false);
        watch.down();
        assert_eq!((watch.misses, watch.hot_since), (0, None));
        assert_eq!(watch.failed, 1);
    }

    #[test]
    fn what_goes_on_in_a_browser() {
        let idle = Signs { acted_age: f64::INFINITY, held: false, paying: false, watched: false };
        assert!(!idle.in_use() && !idle.going_on(60.0));
        // a call runs (bip-browser-mcp touches `acted` every 15 s of one)
        let calling = Signs { acted_age: 10.0, ..idle };
        assert!(calling.in_use() && calling.going_on(60.0));
        // a call ended during the last minute: its CPU was the call's, but nothing runs now
        let ended = Signs { acted_age: 50.0, ..idle };
        assert!(!ended.in_use() && ended.going_on(60.0));
        assert!(!Signs { acted_age: 200.0, ..idle }.going_on(60.0));
        // the person holds it, a payment does
        assert!(Signs { held: true, ..idle }.in_use());
        assert!(Signs { paying: true, ..idle }.in_use());
        // watched: its CPU is not its own, but a browser that stopped answering is restarted even then
        let watched = Signs { watched: true, ..idle };
        assert!(watched.going_on(60.0) && !watched.in_use());
    }

    #[test]
    fn signs_are_read_from_the_browsers_folder() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.browser.root = root.path().to_string_lossy().into_owned();
        let folder = root.path().join("vie");
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(Signs::read(&config, "vie").acted_age, f64::INFINITY);
        std::fs::write(folder.join(crate::browser_mcp::ACTED_FILE), "").unwrap();
        std::fs::write(folder.join(browsers::HOLD_TOKEN), "abc").unwrap();
        let signs = Signs::read(&config, "vie");
        assert!(signs.acted_age < 5.0 && signs.held && signs.in_use());
        // a hold the app never gave back lapses as the gate's does
        let old = std::time::SystemTime::now() - Duration::from_secs(HOLD_SECONDS as u64 + 60);
        std::fs::File::options()
            .write(true)
            .open(folder.join(browsers::HOLD_TOKEN))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(!Signs::read(&config, "vie").held);
        // the person watching
        browsers::watched(&config, "vie");
        assert!(Signs::read(&config, "vie").watched);
        assert!(!Signs::read(&config, "another").watched);
    }

    #[test]
    fn the_cpu_is_read_from_the_containers_cgroup() {
        let text = "0::/user.slice/user-1004.slice/user@1004.service/user.slice/libpod-bdb7.scope/container\n";
        assert_eq!(
            cpu_stat_of(text),
            Some(PathBuf::from(
                "/sys/fs/cgroup/user.slice/user-1004.slice/user@1004.service/user.slice/libpod-bdb7.scope/container/cpu.stat"
            ))
        );
        // cgroup v1: none
        assert_eq!(cpu_stat_of("12:cpu,cpuacct:/user.slice\n11:memory:/user.slice\n"), None);
        assert_eq!(usage_usec("usage_usec 123456\nuser_usec 100000\nsystem_usec 23456\n"), Some(123456));
        assert_eq!(usage_usec("user_usec 1\n"), None);
    }

    /// `going_on_command` run here, on a flag and a calls folder of the test's own.
    fn going_on_here(flag_text: Option<&str>, flag_age: u64, counts: &[(&str, &str)]) -> i32 {
        let dir = tempfile::tempdir().unwrap();
        let flag = dir.path().join("hold");
        let calls = dir.path().join("calls");
        std::fs::create_dir_all(&calls).unwrap();
        if let Some(text) = flag_text {
            std::fs::write(&flag, text).unwrap();
            let at = std::time::SystemTime::now() - Duration::from_secs(flag_age);
            std::fs::File::options().write(true).open(&flag).unwrap().set_modified(at).unwrap();
        }
        for (pid, count) in counts {
            std::fs::write(calls.join(pid), count).unwrap();
        }
        let script = going_on_command()
            .replace(browsers::HOLD_FLAG, &flag.to_string_lossy())
            .replace(crate::card_pay::CALLS_DIR, &calls.to_string_lossy());
        std::process::Command::new("sh").args(["-c", &script]).status().unwrap().code().unwrap()
    }

    #[test]
    fn the_container_says_whether_a_call_runs_or_a_hold_is_there() {
        let alive = std::process::id().to_string();
        assert_eq!(going_on_here(None, 0, &[]), 0);
        assert_eq!(going_on_here(None, 0, &[(&alive, "0")]), 0);
        assert_eq!(going_on_here(None, 0, &[(&alive, "1")]), 4);
        // a gate whose process is gone counts nothing
        assert_eq!(going_on_here(None, 0, &[("999999999", "2")]), 0);
        assert_eq!(going_on_here(Some("human abc"), 10, &[]), 3);
        // the person's hold lapses after 15 minutes, a payment's never
        assert_eq!(going_on_here(Some("human abc"), HOLD_SECONDS as u64 + 30, &[]), 0);
        assert_eq!(going_on_here(Some("card abc"), HOLD_SECONDS as u64 + 30, &[]), 3);
    }

    /// A DevTools port that does `behaviour` with each connection: "answer", "close" or "hang".
    async fn port_that(behaviour: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                match behaviour {
                    "answer" => {
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").await;
                    }
                    "hang" => held.push(stream),
                    _ => {}
                }
            }
        });
        (port, task)
    }

    #[tokio::test]
    async fn a_look_tells_a_stopped_container_from_no_chrome_and_from_a_frozen_one() {
        let within = Duration::from_millis(500);
        let (answering, a) = port_that("answer").await;
        assert_eq!(probe(answering, Some("secret"), within).await, Probe::Fine);
        let (closing, b) = port_that("close").await;
        assert_eq!(probe(closing, None, within).await, Probe::NoChrome);
        let (hanging, c) = port_that("hang").await;
        let started = std::time::Instant::now();
        assert_eq!(probe(hanging, None, within).await, Probe::Silent);
        assert!(started.elapsed() < Duration::from_secs(2));
        a.abort();
        b.abort();
        c.abort();
        // nothing listens: stopped
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(probe(free, None, within).await, Probe::Down);
    }

    #[test]
    fn a_test_minute_is_short_and_bounded() {
        assert_eq!(probe_within(MINUTE), Duration::from_secs_f64(PROBE_SECONDS));
        assert_eq!(probe_within(1.0), Duration::from_secs(2));
    }

    #[test]
    fn the_agent_is_told_why_its_browser_restarted() {
        let silent = crate::browser_mcp::restart_note_text(Reason::Silent.code());
        assert!(silent.contains("stopped responding") && silent.contains("spawn_browser"), "{silent}");
        let cpu = crate::browser_mcp::restart_note_text(Reason::Cpu(50.0).code());
        assert!(cpu.contains("processor") && cpu.contains("logins are kept"), "{cpu}");
        assert!(Reason::Cpu(85.4).text().contains("85 %"));
    }
}
