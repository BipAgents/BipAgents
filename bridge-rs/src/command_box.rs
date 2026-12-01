//! Each agent's commands in a box of their own, below its place's ceiling (Alex, 01/12).
//!
//! On 01/12 an agent asked for an image « drew it with code »: its script grew without end, filled the swap of the
//! whole server (an OVH VPS-1, two places) and its own bridge stopped answering. The seat agent now gives each place a
//! hard ceiling of memory and swap (installer/cloud/seat-agent.py `limits`), and no longer counts on the agent to ask
//! before heavy work (heavy_work.rs): what the agent runs gets a lower ceiling of its own, whatever the model does.
//!
//! - **The agents' sandboxes** (Hermes' docker terminal backend, podman: the terminal, `execute_code`, the code it
//!   writes and runs): `--memory` and `--memory-swap` in the bridge's own `terminal.docker_extra_args`
//!   (sandbox.rs `wanted_terminal`), whatever the sandbox's network. Its memory: the place slice's `memory.high` less
//!   KEEP_MB (the bridge, Hermes and a page or two), never under FLOOR_MB; its swap: half the slice's
//!   `memory.swap.max` (as much as its memory where the slice has no swap ceiling). A command that outgrows it has
//!   its biggest program stopped by the kernel, in that container only; the place never reaches its `memory.high`,
//!   so nothing else in it is slowed (measured on Debian 13 on 01/12: a drawing script stopped in 3 s, the container
//!   still running, the place's bridge answering in 1 ms throughout). Hermes' patch 0031 tells the model why
//!   (hermes/patches/README.md), in English; nothing new in the apps.
//! - **Not the visible browsers**: measured at 6-7 places on 8 GB (01/12 review, the real bipagents-browser image),
//!   a box from this formula (367-514 MB) stopped tabs from the 3rd or 4th ordinary page. They keep their 3 GB; the
//!   place's own hard ceiling (seat-agent.py `limits`, `unstick`) is their bound.
//! - **Containers already made**: Hermes keeps a sandbox across its restarts and starts a stopped one again with the
//!   settings it was made with (`docker start`), so every sandbox of the place, running or stopped, gets the box with
//!   `podman update` (it holds across stops), at start and every 5 minutes for those that differ; when the box
//!   changes (the seat agent changes a place's ceiling when places come or go) the profiles' arguments too.
//!
//! No `--oom-score-adj`: podman gives it to the container's init and `sleep` only, never to what `podman exec`
//! starts, so the kernel took those first and the whole sandbox stopped with the command (measured 01/12).
//!
//! Where: the offer's places (`config.cloud`), on the place's own ceiling; elsewhere only when `[sandbox] memory_mb`
//! asks (that many MB, as much swap; 0: off). Connectors, page checks and Obsidian keep their own small ceilings.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use crate::agents_admin::Run;
use crate::config::{Config, SharedConfig};

/// What the place keeps outside the box: its bridge and Hermes (~320 MB a person at rest, measured 2026-10-19) and a
/// little more.
pub const KEEP_MB: u64 = 512;
/// Never a smaller box: a `pip install` or a small script.
pub const FLOOR_MB: u64 = 256;
/// How often the box is read again.
const EVERY: Duration = Duration::from_secs(300);
const MB: u64 = 1024 * 1024;

/// A box: its memory and its swap, in MB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandBox {
    pub memory_mb: u64,
    pub swap_mb: u64,
}

impl CommandBox {
    /// podman's (and docker's) arguments: `--memory-swap` is memory and swap together.
    pub fn args(&self) -> Vec<String> {
        vec![format!("--memory={}m", self.memory_mb), format!("--memory-swap={}m", self.memory_mb + self.swap_mb)]
    }

    /// Whether a container's limits (podman inspect: `HostConfig.Memory` and `.MemorySwap`, in bytes) are this box.
    pub fn is_on(&self, memory: u64, memory_swap: u64) -> bool {
        memory == self.memory_mb * MB && memory_swap == (self.memory_mb + self.swap_mb) * MB
    }
}

/// The box under a place's slice: its `memory.high` and `memory.swap.max` in bytes (None: « max », or unreadable).
/// None without a `memory.high`: nothing to stay under.
pub fn sized(high: Option<u64>, swap_max: Option<u64>) -> Option<CommandBox> {
    let memory_mb = (high? / MB).saturating_sub(KEEP_MB).max(FLOOR_MB);
    let swap_mb = match swap_max {
        Some(bytes) => bytes / MB / 2,
        None => memory_mb,
    };
    Some(CommandBox { memory_mb, swap_mb })
}

fn number(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The box this install gives its agents' commands now, if any.
pub fn wanted(config: &Config) -> Option<CommandBox> {
    match &config.sandbox.slice_dir {
        // a test's bridge: its own slice, never the slice of the account that runs the tests (review 1/12: the build
        // server's limit gave `--memory=50718m` to a test place)
        Some(dir) => wanted_in(config, Path::new(dir)),
        None => wanted_in(config, &crate::heavy_work::slice_dir()),
    }
}

pub fn wanted_in(config: &Config, slice: &Path) -> Option<CommandBox> {
    match config.sandbox.memory_mb {
        Some(0) => None,
        Some(mb) => Some(CommandBox { memory_mb: mb.max(FLOOR_MB), swap_mb: mb.max(FLOOR_MB) }),
        None if config.cloud => sized(number(&slice.join("memory.high")), number(&slice.join("memory.swap.max"))),
        None => None,
    }
}

/// The sandbox's box arguments (none without a box).
pub fn args(config: &Config) -> Vec<String> {
    wanted(config).map(|b| b.args()).unwrap_or_default()
}

/// One of the box's arguments, from this bridge while it gives a box (an earlier size included).
pub fn owned(config: &Config, arg: &str) -> bool {
    (arg.starts_with("--memory=") || arg.starts_with("--memory-swap=")) && wanted(config).is_some()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The sandboxes (Hermes' label) whose limits aren't the box, from `podman inspect`'s lines « id memory swap ».
pub fn differing(inspected: &str, cbox: CommandBox) -> Vec<String> {
    inspected
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (id, memory, swap) = (fields.next()?, fields.next()?, fields.next()?);
            let (memory, swap) = (memory.parse::<u64>().ok()?, swap.parse::<u64>().ok()?);
            (!cbox.is_on(memory, swap)).then(|| id.to_string())
        })
        .collect()
}

/// Every sandbox of the place, running or stopped (Hermes starts a stopped one again with its own settings), gets the
/// box where its limits differ (`podman update`, nothing restarted; it holds across stops). Returns how many.
pub async fn update_sandboxes(run: &Run, cbox: CommandBox) -> usize {
    let Some(podman) = crate::browsers::pyx::which("podman") else { return 0 };
    let listed = match run(strings(&[&podman, "ps", "-a", "-q", "--filter", "label=hermes-agent=1"]), BTreeMap::new()).await {
        Ok(out) => out,
        Err(exc) => {
            tracing::warn!(target: "bipbridge::command_box", error = %crate::agents_admin::tail(&exc.to_string(), 200), "sandboxes not listed");
            return 0;
        }
    };
    let ids: Vec<&str> = listed.split_whitespace().collect();
    if ids.is_empty() {
        return 0;
    }
    let mut inspect = strings(&[&podman, "inspect", "--format", "{{.Id}} {{.HostConfig.Memory}} {{.HostConfig.MemorySwap}}"]);
    inspect.extend(ids.iter().map(|id| id.to_string()));
    let inspected = match run(inspect, BTreeMap::new()).await {
        Ok(out) => out,
        Err(exc) => {
            tracing::warn!(target: "bipbridge::command_box", error = %crate::agents_admin::tail(&exc.to_string(), 200), "sandboxes not inspected");
            return 0;
        }
    };
    let mut done = 0;
    for id in differing(&inspected, cbox) {
        let mut command = strings(&[&podman, "update"]);
        command.extend(cbox.args());
        command.push(id.clone());
        match run(command, BTreeMap::new()).await {
            Ok(_) => {
                done += 1;
                tracing::info!(target: "bipbridge::command_box", container = %id, memory_mb = cbox.memory_mb, swap_mb = cbox.swap_mb, "box set on a sandbox")
            }
            Err(exc) => tracing::warn!(target: "bipbridge::command_box", container = %id, error = %crate::agents_admin::tail(&exc.to_string(), 200), "box not set on a sandbox"),
        }
    }
    done
}

/// At start (once the sandboxes' settings are written, `sandbox::isolate_all`) and every 5 minutes: every sandbox of
/// the place gets the box where it differs (made before, stopped, made by a Hermes that read older settings); when the
/// box itself changed, the isolated agents' profiles get its new arguments first.
pub async fn watch(config: SharedConfig, run: Run) {
    tokio::time::sleep(Duration::from_secs(90)).await;
    let mut applied: Option<CommandBox> = None;
    loop {
        let current = config.get();
        if let Some(b) = wanted(&current) {
            if applied.is_some_and(|a| a != b) {
                for agent in current.agents.values().filter(|a| crate::sandbox::isolates(&current, a)) {
                    if let Err(exc) = crate::sandbox::isolate(&config, agent, &run, false).await {
                        tracing::warn!(target: "bipbridge::command_box", agent = %agent.name, error = %format!("{exc:#}"), "sandbox box not changed in its settings");
                    }
                }
            }
            if applied != Some(b) {
                tracing::info!(target: "bipbridge::command_box", memory_mb = b.memory_mb, swap_mb = b.swap_mb, "the agents' commands boxed under the place's ceiling");
                applied = Some(b);
            }
            update_sandboxes(&run, b).await;
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(cloud: bool, sandbox: serde_json::Value) -> Config {
        crate::config::parse_config(
            &serde_json::json!({"bridge_key": "k".repeat(32), "data_dir": "/tmp/bip-command-box-test", "cloud": cloud,
                                "sandbox": sandbox}),
            None,
        )
        .unwrap()
    }

    fn slice(dir: &Path, high: &str, swap: &str) {
        std::fs::write(dir.join("memory.high"), high).unwrap();
        std::fs::write(dir.join("memory.swap.max"), swap).unwrap();
    }

    #[test]
    fn the_box_stays_under_the_place_s_ceiling() {
        // the place of 01/12's server with its hard ceiling (seat-agent.py: 1520 MB soft, 1240 MB of swap)
        let b = sized(Some(1520 * MB), Some(1240 * MB)).unwrap();
        assert_eq!(b, CommandBox { memory_mb: 1008, swap_mb: 620 });
        assert_eq!(b.args(), vec!["--memory=1008m".to_string(), "--memory-swap=1628m".to_string()]);
        // the bridge and Hermes keep their room under the place's soft share: the place is never slowed by it
        assert!(b.memory_mb + KEEP_MB <= 1520);
        // a crowded server: never under the floor; no swap ceiling (before the seat agent's update): as much swap
        assert_eq!(sized(Some(700 * MB), Some(0)).unwrap(), CommandBox { memory_mb: FLOOR_MB, swap_mb: 0 });
        assert_eq!(sized(Some(2048 * MB), None).unwrap(), CommandBox { memory_mb: 1536, swap_mb: 1536 });
        // no soft share at all (« max »): no box
        assert_eq!(sized(None, Some(MB)), None);
    }

    #[test]
    fn the_box_is_the_offer_s_unless_the_install_asks() {
        let dir = tempfile::tempdir().unwrap();
        slice(dir.path(), &format!("{}\n", 1520 * MB), &format!("{}\n", 1240 * MB));
        let offer = config(true, serde_json::json!({}));
        assert_eq!(wanted_in(&offer, dir.path()), Some(CommandBox { memory_mb: 1008, swap_mb: 620 }));
        // a self-install: none, unless `[sandbox] memory_mb` asks; 0 turns it off on the offer
        let home = config(false, serde_json::json!({}));
        assert_eq!(wanted_in(&home, dir.path()), None);
        let asked = config(false, serde_json::json!({"memory_mb": 2048}));
        assert_eq!(wanted_in(&asked, dir.path()), Some(CommandBox { memory_mb: 2048, swap_mb: 2048 }));
        let off = config(true, serde_json::json!({"memory_mb": 0}));
        assert_eq!(wanted_in(&off, dir.path()), None);
        // the slice not limited (« max »): no box
        slice(dir.path(), "max\n", "max\n");
        assert_eq!(wanted_in(&offer, dir.path()), None);
    }

    #[test]
    fn every_sandbox_not_on_the_box_is_found_running_or_stopped() {
        // 01/12 review (B2): a sandbox stopped while the bridge passed was started again by Hermes with 5 120 MB
        let b = CommandBox { memory_mb: 1008, swap_mb: 620 };
        let inspected = format!(
            "aaa {} {}\nbbb {} {}\nccc 0 0\nddd {} {}\n\nbad line\n",
            1008 * MB,
            1628 * MB,
            5120 * MB,
            10240 * MB,
            1008 * MB,
            2016 * MB
        );
        assert_eq!(differing(&inspected, b), vec!["bbb".to_string(), "ccc".to_string(), "ddd".to_string()]);
        assert!(b.is_on(1008 * MB, 1628 * MB));
    }

    #[test]
    fn the_visible_browser_keeps_its_3_gb() {
        // 01/12 review (B1): a box from the sandbox's formula stopped tabs from the 3rd page at 7 places
        let asked = config(false, serde_json::json!({"memory_mb": 1024}));
        let ports = [("cdp".to_string(), 1), ("vnc".to_string(), 2)].into_iter().collect();
        let args = crate::browsers::run_args(&asked, "budget", &ports, "/usr/bin/podman", false, None);
        let at = args.iter().position(|a| a == "--memory").unwrap();
        assert_eq!(args[at + 1], "3g");
        assert!(!args.iter().any(|a| a.starts_with("--memory-swap")));
    }
}
