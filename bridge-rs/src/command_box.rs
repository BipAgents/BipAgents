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
//! - **The agents' visible browsers** (browsers.rs `run_args`): the same box, at most their 3 GB of before: a page
//!   drawing without end loses its tab, not the place.
//! - **Running containers**: Hermes keeps a sandbox across its restarts whatever its arguments, so the containers
//!   already running get the box with `podman update` at start, and again when it changes (the seat agent changes a
//!   place's ceiling when places come or go: `watch`, every 5 minutes, then the profiles' arguments too).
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
/// The visible browser's ceiling where there is no box (and its most inside one).
pub const BROWSER_MB: u64 = 3072;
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

    /// The box of a visible browser: at most its 3 GB of before.
    pub fn browser(&self) -> CommandBox {
        CommandBox { memory_mb: self.memory_mb.min(BROWSER_MB), swap_mb: self.swap_mb }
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
    wanted_in(config, &crate::heavy_work::slice_dir())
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

/// The visible browser's `--memory` and `--memory-swap` values (podman's units).
pub fn browser_memory(config: &Config) -> (String, Option<String>) {
    match wanted(config) {
        Some(b) => {
            let b = b.browser();
            (format!("{}m", b.memory_mb), Some(format!("{}m", b.memory_mb + b.swap_mb)))
        }
        None => (format!("{}m", BROWSER_MB), None),
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The running sandboxes (Hermes' label) and visible browsers get the box (`podman update`, nothing restarted).
pub async fn update_running(run: &Run, cbox: CommandBox) {
    let Some(podman) = crate::browsers::pyx::which("podman") else { return };
    for (filter, b) in [("label=hermes-agent=1", cbox), ("name=bipagents-browser-", cbox.browser())] {
        let listed = match run(strings(&[&podman, "ps", "-q", "--filter", filter]), BTreeMap::new()).await {
            Ok(out) => out,
            Err(exc) => {
                tracing::warn!(target: "bipbridge::command_box", error = %crate::agents_admin::tail(&exc.to_string(), 200), "containers not listed");
                continue;
            }
        };
        for id in listed.split_whitespace() {
            let mut command = strings(&[&podman, "update"]);
            command.extend(b.args());
            command.push(id.to_string());
            match run(command, BTreeMap::new()).await {
                Ok(_) => tracing::info!(target: "bipbridge::command_box", container = id, memory_mb = b.memory_mb, swap_mb = b.swap_mb, "box set on a running container"),
                Err(exc) => tracing::warn!(target: "bipbridge::command_box", container = id, error = %crate::agents_admin::tail(&exc.to_string(), 200), "box not set on a running container"),
            }
        }
    }
}

/// At start (once the sandboxes' settings are written, `sandbox::isolate_all`) and every 5 minutes: when the box
/// changed, the isolated agents' profiles get its new arguments and the running containers the new box.
pub async fn watch(config: SharedConfig, run: Run) {
    tokio::time::sleep(Duration::from_secs(90)).await;
    let mut applied: Option<CommandBox> = None;
    loop {
        let current = config.get();
        let cbox = wanted(&current);
        if let Some(b) = cbox.filter(|b| Some(*b) != applied) {
            if applied.is_some() {
                for agent in current.agents.values().filter(|a| crate::sandbox::isolates(&current, a)) {
                    if let Err(exc) = crate::sandbox::isolate(&config, agent, &run, false).await {
                        tracing::warn!(target: "bipbridge::command_box", agent = %agent.name, error = %format!("{exc:#}"), "sandbox box not changed in its settings");
                    }
                }
            }
            tracing::info!(target: "bipbridge::command_box", memory_mb = b.memory_mb, swap_mb = b.swap_mb, "the agents' commands boxed under the place's ceiling");
            update_running(&run, b).await;
            applied = cbox;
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
        // a visible browser: the same box, at most its 3 GB of before
        assert_eq!(sized(Some(8192 * MB), None).unwrap().browser().memory_mb, BROWSER_MB);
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
    fn the_visible_browser_gets_the_box_too() {
        let asked = config(false, serde_json::json!({"memory_mb": 1024}));
        assert_eq!(browser_memory(&asked), ("1024m".to_string(), Some("2048m".to_string())));
        let ports = [("cdp".to_string(), 1), ("vnc".to_string(), 2)].into_iter().collect();
        let args = crate::browsers::run_args(&asked, "budget", &ports, "/usr/bin/podman", false, None);
        let at = args.iter().position(|a| a == "--memory").unwrap();
        assert_eq!(args[at + 1], "1024m");
        let at = args.iter().position(|a| a == "--memory-swap").unwrap();
        assert_eq!(args[at + 1], "2048m");
        // no box: its 3 GB of before, podman's own swap
        let home = config(false, serde_json::json!({}));
        assert_eq!(browser_memory(&home), ("3072m".to_string(), None));
        let args = crate::browsers::run_args(&home, "budget", &ports, "/usr/bin/podman", false, None);
        assert!(args.contains(&"3072m".to_string()) && !args.contains(&"--memory-swap".to_string()));
    }
}
