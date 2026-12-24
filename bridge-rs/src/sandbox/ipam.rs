//! A failed netavark teardown can leave all three static relay leases behind. Podman 5
//! drops a network's allocation bucket on network rm; podman 4 (Ubuntu 24.04, the servers) keeps it: `forget_leases`
//! then. Never force-remove a network. A sandbox or a connector started while the relay was down may
//! also hold the relay's own address (podman gives out .1, then .2): it is moved to another
//! one. Networks made since keep the low addresses out of what podman gives by itself.
use super::{
    args, browsers, connector_proxy_ip, connector_subnet, ensure_browser_network, proxy_ip, Config, Run,
    CONNECTOR_NETWORK, NETWORK, PROXY,
};
use crate::send_guard::{browser_proxy_ip, BROWSER_NETWORK};
use std::collections::BTreeMap;

fn conflict(error: &str) -> Option<(&str, &str)> {
    let (_, msg) = error.rsplit_once("IPAM error: requested ip address ")?;
    let (ip, rest) = msg.split_once(" is already allocated to container ID ")?;
    let id = rest.split_whitespace().next()?;
    (id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit())).then_some((ip, id))
}

async fn absent(run: &Run, podman: &str, id: &str) -> bool {
    // "container exists" also exits nonzero on storage errors. Require a successful empty inventory.
    run(
        args(&[podman, "ps", "--all", "--no-trunc", "--filter", &format!("id={id}"), "--format", "{{.ID}}"]),
        BTreeMap::new(),
    )
    .await
    .is_ok_and(|s| s.trim().is_empty())
}

/// The network to rebuild so that the relay gets its address back. The sandboxes' and connectors' whoever holds
/// it: `rebuild_internal` counts the members first and refuses one that is not ours. The browsers' (fixed addresses
/// of their own) only when the holder is gone.
pub(super) async fn blocked(config: &Config, run: &Run, podman: &str, error: &str) -> Option<&'static str> {
    let (ip, id) = conflict(error)?;
    let subnet = &config.sandbox.subnet;
    let network = if ip == proxy_ip(subnet)? {
        return Some(NETWORK);
    } else if ip == connector_proxy_ip(subnet)? {
        return Some(CONNECTOR_NETWORK);
    } else if ip == browser_proxy_ip(subnet)? && crate::send_guard::browser_routed(config) {
        BROWSER_NETWORK
    } else {
        return None;
    };
    absent(run, podman, id).await.then_some(network)
}

/// A browser blocked before exec never appears in podman ps. Only consider a restarting
/// unit, its own recent Podman error, its configured address, and a confirmed missing owner.
pub(super) async fn blocked_browser(config: &Config, run: &Run, podman: &str) -> Option<(String, bool)> {
    if config.agents.is_empty() {
        return None;
    }
    let units = run(
        args(&[
            "systemctl",
            "--user",
            "list-units",
            "--state=activating,failed",
            "--no-legend",
            "--plain",
            "bipagents-browser-*.service",
        ]),
        BTreeMap::new(),
    )
    .await
    .ok()?;
    for unit in units.lines().filter_map(|line| line.split_whitespace().next()) {
        let Some(name) = unit.strip_suffix(".service") else { continue };
        let Some(agent) = name.strip_prefix("bipagents-browser-") else { continue };
        if !agent.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            || !config.agents.contains_key(crate::browsers::browser_owner(agent))
        {
            continue;
        }
        let Some(ip) = crate::browsers::ports_of(config, agent)
            .and_then(|ports| crate::send_guard::browser_ip(config, *ports.get("cdp")?))
        else {
            continue;
        };
        let Ok(log) = run(
            args(&[
                "journalctl",
                "--user",
                "-u",
                unit,
                "--since=-45s",
                "--no-pager",
                "-o",
                "cat",
                "-n2",
                "--grep=^Error: IPAM error: requested ip address ",
                "_COMM=podman",
            ]),
            BTreeMap::new(),
        )
        .await
        else {
            continue;
        };
        // systemd retries after ten seconds. Podman sometimes releases the lease
        // on that retry. Require two fresh failures for the very same address and
        // owner, then confirm the unit has not since recovered.
        let mut errors = log.lines().rev().filter_map(conflict);
        if let Some((address, id)) = errors.next() {
            if address == ip {
                let repeated = errors.next() == Some((address, id));
                let restarting =
                    run(args(&["systemctl", "--user", "show", unit, "-p", "ActiveState", "--value"]), BTreeMap::new())
                        .await;
                if restarting.is_ok_and(|s| matches!(s.trim(), "activating" | "failed")) {
                    return Some((name.to_string(), repeated && absent(run, podman, id).await));
                }
            }
        }
    }
    None
}

pub(super) async fn rebuild(config: &Config, run: &Run, podman: &str, network: &str) -> Result<(), String> {
    tracing::warn!(target: "bipbridge::sandbox", network, "rebuilding dedicated egress network");
    run(args(&[podman, "rm", "-f", "--ignore", PROXY]), BTreeMap::new()).await.map_err(|_| "could not remove relay")?;
    if network != BROWSER_NETWORK {
        return rebuild_internal(config, run, podman, network).await;
    }
    rebuild_browsers(config, run, podman, None, None).await
}

pub(super) async fn attach_browser_relay(run: &Run, podman: &str, ip: &str) -> Result<(), String> {
    run(args(&[podman, "network", "connect", "--ip", ip, BROWSER_NETWORK, PROXY]), BTreeMap::new())
        .await
        .map_err(|_| "browser relay interface not restored")?;
    // Reattaching the interface also changes its MAC, without running the proxy's
    // startup hook. Run just that hook before checking clients with cached ARP.
    if run(args(&[podman, "exec", PROXY, super::RELAY_PATH, "neighbors"]), BTreeMap::new()).await.is_err() {
        tracing::warn!(target: "bipbridge::sandbox", "browser neighbor refresh failed");
    }
    Ok(())
}

/// With a healthy shared relay, detach just its browser interface. Restore that
/// interface even if another member prevented network removal.
pub(super) async fn rebuild_browsers(
    config: &Config,
    run: &Run,
    podman: &str,
    blocked: Option<String>,
    live_relay: Option<&str>,
) -> Result<(), String> {
    let network = BROWSER_NETWORK;
    // Browser units use --rm, persist their profiles separately, and publish local ports.
    // Start the same units even if the network was still in use and Podman refused removal.
    let mut names = browsers(run, podman).await?;
    if let Some(name) = blocked {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let units = |verb: &str| {
        let mut cmd = args(&["systemctl", "--user", verb]);
        cmd.extend(names.iter().map(|name| format!("{name}.service")));
        run(cmd, BTreeMap::new())
    };
    let mut reconnect = false;
    let mut result = async {
        if !names.is_empty() {
            units("stop").await.map_err(|_| "could not stop browsers")?;
        }
        if live_relay.is_some() {
            // Debian's netavark can fail removing Aardvark entries *after*
            // detaching this interface. Always try to restore it. Unforced rm
            // below is the authority on whether the network is actually free.
            reconnect = true;
            let _ = run(args(&[podman, "network", "disconnect", network, PROXY]), BTreeMap::new()).await;
        }
        run(args(&[podman, "network", "rm", network]), BTreeMap::new())
            .await
            .map_err(|_| "browser network still in use")?;
        ensure_browser_network(config, run, podman).await
    }
    .await;
    if let Some(ip) = live_relay.filter(|_| reconnect) {
        if let Err(why) = attach_browser_relay(run, podman, ip).await {
            result = Err(why);
        }
    }
    if !names.is_empty() && units("start").await.is_err() && result.is_ok() {
        return Err("could not restart browsers".into());
    }
    result
}

/// An internal network, its low half kept for fixed addresses: podman gives the others by itself from the high one, so
/// no sandbox or connector ever takes the relay's.
pub(super) async fn create_internal(run: &Run, podman: &str, subnet: &str, network: &str) -> anyhow::Result<()> {
    let range = subnet.strip_suffix(".0/24").map(|net| format!("{net}.128/25"));
    let mut cmd = args(&[podman, "network", "create", "--internal", "--disable-dns", "--subnet", subnet]);
    if let Some(range) = range {
        cmd.extend(args(&["--ip-range", &range]));
    }
    cmd.push(network.to_string());
    run(cmd, BTreeMap::new()).await.map(|_| ())
}

/// Preserve live work and policy identities. A detached sandbox has no route at all.
/// Inventory first, refuse unknown members and reconnect every detached member even on error.
async fn rebuild_internal(config: &Config, run: &Run, podman: &str, network: &str) -> Result<(), String> {
    let (subnet, members) = members(config, run, podman, network).await?;
    let mut detached = Vec::new();
    let mut result = async {
        for (id, ip) in members {
            run(args(&[podman, "network", "disconnect", network, &id]), BTreeMap::new())
                .await
                .map_err(|_| "network detach failed")?;
            detached.push((id, ip));
        }
        run(args(&[podman, "network", "rm", network]), BTreeMap::new())
            .await
            .map_err(|_| "internal network still in use")?;
        create_internal(run, podman, &subnet, network)
            .await
            .map_err(|_| "internal network not restored".to_string())?;
        Ok(())
    }
    .await;
    if !reconnect(run, podman, network, detached).await {
        result = Err("network reconnect failed".into());
    }
    result
}

/// The address is held by a container that no longer exists.
pub(super) async fn stranded(run: &Run, podman: &str, error: &str) -> bool {
    match conflict(error) {
        Some((_, id)) => absent(run, podman, id).await,
        None => false,
    }
}

/// Podman 4 keeps a network's leases through its removal, and nothing gives back the one of a start stopped midway:
/// the agents had no internet until the server's restart (the lab, 23/12, podman 4.9.3). Its leases are one file in
/// memory: removed once no running container is on any network, then each member takes its address again. The relay
/// keeps its own address, which the sandboxes were told when they started; the caller starts it again.
pub(super) async fn forget_leases(config: &Config, run: &Run, podman: &str) -> Result<(), String> {
    tracing::warn!(target: "bipbridge::sandbox", "podman's leftover addresses forgotten, the networks joined again");
    let root = run(args(&[podman, "info", "--format", "{{.Store.RunRoot}}"]), BTreeMap::new()).await;
    let root = root.map_err(|_| "podman info failed")?;
    let file = std::path::Path::new(root.trim()).join("networks/ipam.db");
    if !file.is_absolute() || !file.is_file() {
        return Err("no lease file".into());
    }
    run(args(&[podman, "rm", "-f", "--ignore", PROXY]), BTreeMap::new()).await.map_err(|_| "could not remove relay")?;
    let mut inside = Vec::new();
    for network in [NETWORK, CONNECTOR_NETWORK] {
        inside.push((network, members(config, run, podman, network).await?.1));
    }
    let names = browsers(run, podman).await?;
    let units = |verb: &str| {
        let mut cmd = args(&["systemctl", "--user", verb]);
        cmd.extend(names.iter().map(|name| format!("{name}.service")));
        run(cmd, BTreeMap::new())
    };
    let mut result = async {
        if !names.is_empty() {
            units("stop").await.map_err(|_| "could not stop browsers")?;
        }
        for (network, members) in &inside {
            for (id, _) in members {
                run(args(&[podman, "network", "disconnect", network, id]), BTreeMap::new())
                    .await
                    .map_err(|_| "network member still attached")?;
            }
        }
        // whatever its network, ours or not: a running container's address would be given a second time
        let running = run(args(&[podman, "ps", "--format", "{{.Networks}}"]), BTreeMap::new()).await;
        if !running.is_ok_and(|networks| networks.trim().is_empty()) {
            return Err("a network is still in use".to_string());
        }
        std::fs::remove_file(&file).map_err(|_| "lease file not removed".to_string())
    }
    .await;
    for (network, members) in inside {
        if !reconnect(run, podman, network, members).await && result.is_ok() {
            result = Err("network reconnect failed".into());
        }
    }
    if !names.is_empty() && units("start").await.is_err() && result.is_ok() {
        return Err("could not restart browsers".into());
    }
    result
}

type Members = Vec<(String, Option<String>)>;

/// The kept addresses taken again before podman gives any.
async fn reconnect(run: &Run, podman: &str, network: &str, mut members: Members) -> bool {
    let mut all = true;
    members.sort_by_key(|(_, ip)| ip.is_none());
    for (id, ip) in members {
        let mut cmd = args(&[podman, "network", "connect"]);
        if let Some(ip) = &ip {
            cmd.extend(args(&["--ip", ip]));
        }
        cmd.extend(args(&[network, &id]));
        all &= run(cmd, BTreeMap::new()).await.is_ok();
    }
    all
}

/// An internal network's range and its members, each with the address to give back. Refused with one that isn't ours.
async fn members(config: &Config, run: &Run, podman: &str, network: &str) -> Result<(String, Members), String> {
    let (subnet, relay, label) = match network {
        NETWORK => (Some(config.sandbox.subnet.clone()), proxy_ip(&config.sandbox.subnet), "hermes-profile"),
        CONNECTOR_NETWORK => {
            (connector_subnet(&config.sandbox.subnet), connector_proxy_ip(&config.sandbox.subnet), "bipagents.role")
        }
        _ => return Err("unknown network".into()),
    };
    let (Some(subnet), Some(relay)) = (subnet, relay) else { return Err("invalid subnet".into()) };
    let filter = format!("network={network}");
    let listed = run(
        args(&[podman, "ps", "--all", "--no-trunc", "--filter", &filter, "--format", "{{.ID}}|{{.Names}}"]),
        BTreeMap::new(),
    )
    .await
    .map_err(|_| "network inventory failed")?;
    let mut members = Vec::new();
    for line in listed.lines() {
        let (id, name) = line.split_once('|').unwrap_or((line, ""));
        if name == PROXY {
            continue; // the relay, listed by a start refused: its callers remove it and start it again
        }
        let format = format!(
            "{{{{index .Config.Labels \"{label}\"}}}}|{{{{index .Config.Labels \"hermes-agent\"}}}}|{{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}"
        );
        let out = match run(args(&[podman, "container", "inspect", "--format", &format, id]), BTreeMap::new()).await {
            Ok(out) => out,
            // half removed (« container not known », « layer not known »): its record alone keeps the network in use
            Err(e) if e.to_string().contains("not known") => {
                let _ = run(args(&[podman, "rm", "-f", "--ignore", id]), BTreeMap::new()).await;
                continue;
            }
            Err(_) => return Err("network member unavailable".into()),
        };
        let fields: Vec<&str> = out.trim().split('|').collect();
        let [owner, hermes, ip] = fields[..] else { return Err("unknown network member".into()) };
        // an agent deleted since may leave its stopped sandbox: still one of ours, by Hermes' own label
        let known =
            if network == NETWORK { config.agents.contains_key(owner) || hermes == "1" } else { owner == "connector" };
        let ours = ip.parse::<std::net::Ipv4Addr>().is_ok() && ip.starts_with(subnet.trim_end_matches("0/24"));
        if !known || !(ip.is_empty() || ours) {
            return Err("unknown network member".into());
        }
        // a stopped one has no address (podman gives it one when it starts); the relay's is never given back
        members.push((id.to_owned(), (ours && ip != relay).then(|| ip.to_owned())));
    }
    Ok((subnet, members))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn a_partial_browser_disconnect_always_restores_the_live_relay() {
        let config = Config::with_key("k".repeat(32));
        for busy in [false, true] {
            let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
            let saved = calls.clone();
            let run: Run = Arc::new(move |args, _| {
                saved.lock().unwrap().push(args.clone());
                Box::pin(async move {
                    if args[1..3] == ["network", "disconnect"] {
                        anyhow::bail!("netavark: remove aardvark entries: IO error");
                    }
                    if busy && args[1..3] == ["network", "rm"] {
                        anyhow::bail!("network still in use");
                    }
                    Ok(String::new())
                })
            });
            assert_eq!(rebuild_browsers(&config, &run, "podman", None, Some("10.233.82.2")).await.is_err(), busy);
            let calls = calls.lock().unwrap();
            assert!(calls.iter().all(|a| a[1] != "rm" && !a.iter().any(|v| v == "--force")));
            assert_eq!(
                calls[calls.len() - 2][1..],
                ["network", "connect", "--ip", "10.233.82.2", BROWSER_NETWORK, PROXY]
            );
            let refresh = calls.last().unwrap();
            assert_eq!(refresh[1..], ["exec", PROXY, super::super::RELAY_PATH, "neighbors"]);
        }
    }

    #[tokio::test]
    async fn browser_lease_requires_repeated_failures_and_a_still_blocked_unit() {
        let home = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.subnet = "10.233.80.0/24".into();
        config.browser.root = home.path().to_string_lossy().into_owned();
        config.agents.insert("test".into(), Default::default());
        let dir = home.path().join("test");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("ports.json"), format!(r#"{{"cdp":{}}}"#, config.browser.first_port)).unwrap();
        for (copies, state, exists, expected) in [
            (1, "activating", false, Some(false)),
            (2, "active", false, None),
            (2, "activating", true, Some(false)),
            (2, "activating", false, Some(true)),
        ] {
            let run: Run = Arc::new(move |args, _| {
                Box::pin(async move {
                    let owner = "a".repeat(64);
                    let message = format!("Error: IPAM error: requested ip address 10.233.82.10 is already allocated to container ID {owner}\n");
                    Ok(match args[0].as_str() {
                        "systemctl" if args[2] == "list-units" => {
                            "bipagents-browser-test.service loaded activating".to_string()
                        }
                        "systemctl" => state.to_string(),
                        "journalctl" => message.repeat(copies),
                        "podman" if exists => owner,
                        _ => String::new(),
                    })
                })
            });
            assert_eq!(blocked_browser(&config, &run, "podman").await.map(|(_, confirmed)| confirmed), expected);
        }
    }

    #[tokio::test]
    async fn only_our_static_addresses_allow_rebuilding() {
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.subnet = "10.233.80.0/24".into();
        let error = |ip: &str| {
            format!(
                "Error: IPAM error: requested ip address {ip} is already allocated to container ID {}",
                "a".repeat(64)
            )
        };
        let empty: Run = Arc::new(|_, _| Box::pin(async { Ok(String::new()) }));
        let present: Run = Arc::new(|_, _| Box::pin(async { Ok("a".repeat(64)) }));
        for (ip, network) in [("10.233.80.2", NETWORK), ("10.233.81.2", CONNECTOR_NETWORK)] {
            for run in [&empty, &present] {
                assert_eq!(blocked(&config, run, "podman", &error(ip)).await, Some(network));
            }
        }
        assert_eq!(blocked(&config, &empty, "podman", &error("10.233.80.20")).await, None);
        assert!(conflict(&error("10.233.80.2")[..100]).is_none());
    }

    /// 23/12, a place whose agents had lost the internet for good: the relay's address held by a sandbox started
    /// while the relay was down, or a stopped sandbox beside a stranded lease, and every repair refused.
    #[tokio::test]
    async fn a_sandbox_on_the_relays_address_moves_and_a_stopped_one_is_no_stranger() {
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.subnet = "10.233.80.0/24".into();
        config.agents.insert("vie".into(), Default::default());
        let rebuilt = |members: &'static [(&'static str, &'static str)]| {
            let config = config.clone();
            async move {
                let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
                let saved = calls.clone();
                let run: Run = Arc::new(move |args, _| {
                    saved.lock().unwrap().push(args[1..].join(" "));
                    Box::pin(async move {
                        Ok(match args[1].as_str() {
                            "ps" => members
                                .iter()
                                .map(|(id, _)| args[7].replace("{{.ID}}", id).replace("{{.Names}}", id) + "\n")
                                .collect(),
                            "container" => match members.iter().find(|(id, _)| *id == args[5]).unwrap().1 {
                                gone if gone.ends_with("not known") => anyhow::bail!("{gone}"),
                                seen => seen.to_string(),
                            },
                            _ => String::new(),
                        })
                    })
                });
                let result = rebuild_internal(&config, &run, "podman", NETWORK).await;
                let calls = calls.lock().unwrap().iter().filter(|c| c.starts_with("network") || c.starts_with("rm")).cloned().collect::<Vec<_>>();
                (result, calls)
            }
        };
        let (result, calls) =
            rebuilt(&[("holder", "vie|1|10.233.80.2"), ("stopped", "gone|1|"), ("other", "vie|1|10.233.80.1")]).await;
        assert_eq!(result, Ok(()));
        let net = NETWORK;
        assert_eq!(
            calls,
            [
                format!("network disconnect {net} holder"),
                format!("network disconnect {net} stopped"),
                format!("network disconnect {net} other"),
                format!("network rm {net}"),
                format!(
                    "network create --internal --disable-dns --subnet 10.233.80.0/24 --ip-range 10.233.80.128/25 {net}"
                ),
                format!("network connect --ip 10.233.80.1 {net} other"),
                format!("network connect {net} holder"),
                format!("network connect {net} stopped"),
            ]
        );
        // half removed: its record removed first, podman refuses to remove the network otherwise (4.9.3 and 5.8.7);
        // the relay itself, listed by a start refused: left out
        for (other, said, removed) in [
            ("half", "layer not known", vec!["rm -f --ignore half"]),
            ("half", "container not known", vec!["rm -f --ignore half"]),
            (PROXY, "||10.233.80.2", vec![]),
        ] {
            let members: &'static [_] = Box::leak(Box::new([("a", "vie|1|10.233.80.3"), (other, said)]));
            let (result, calls) = rebuilt(members).await;
            assert_eq!((result, calls.len()), (Ok(()), 4 + removed.len()), "{other} {said}");
            assert_eq!(calls.iter().filter(|c| c.ends_with(other)).collect::<Vec<_>>(), removed);
        }
        // someone else's container, running or not, or an address that isn't ours: nothing is touched
        for stranger in ["||10.233.80.2", "||", "vie|1|192.168.1.4", "vie"] {
            let members: &'static [_] = Box::leak(Box::new([("a", "vie|1|10.233.80.3"), ("b", stranger)]));
            let (result, calls) = rebuilt(members).await;
            assert_eq!((result.is_err(), calls.len()), (true, 0), "{stranger}");
        }
    }

    /// 23/12, podman 4.9.3: a relay start stopped midway left its leases, and they outlive their network's removal.
    #[tokio::test]
    async fn leases_no_network_removal_frees_are_forgotten_once_nothing_is_attached() {
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.subnet = "10.233.80.0/24".into();
        config.agents.insert("vie".into(), Default::default());
        let gone = format!(
            "IPAM error: requested ip address 10.233.80.2 is already allocated to container ID {}",
            "a".repeat(64)
        );
        for stuck in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_string_lossy().into_owned();
            std::fs::create_dir(dir.path().join("networks")).unwrap();
            let file = dir.path().join("networks/ipam.db");
            std::fs::write(&file, "leases").unwrap();
            let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (saved, seen) = (calls.clone(), file.clone());
            let run: Run = Arc::new(move |args, _| {
                let line = args[1..].join(" ");
                saved.lock().unwrap().push((line.clone(), seen.exists()));
                let root = root.clone();
                Box::pin(async move {
                    Ok(match args[1].as_str() {
                        "info" => root,
                        "ps" if line.contains(&format!("--no-trunc --filter network={NETWORK} ")) => "one".into(),
                        "ps" if stuck && line == "ps --format {{.Networks}}" => "someones".into(),
                        "container" => "vie|1|10.233.80.1".into(),
                        _ => String::new(),
                    })
                })
            });
            assert!(stranded(&run, "podman", &gone).await);
            let result = forget_leases(&config, &run, "podman").await;
            // still attached: the file stays, and the sandbox gets its network back either way
            assert_eq!((result.is_err(), file.exists()), (stuck, stuck), "{result:?}");
            let calls = calls.lock().unwrap();
            let at = |line: String| calls.iter().find(|c| c.0 == line).unwrap_or_else(|| panic!("{line}: {calls:?}")).1;
            assert!(at(format!("network disconnect {NETWORK} one")));
            assert_eq!(at(format!("network connect --ip 10.233.80.1 {NETWORK} one")), stuck);
        }
        let present: Run = Arc::new(|_, _| Box::pin(async { Ok("a".repeat(64)) }));
        assert!(!stranded(&present, "podman", &gone).await && !stranded(&present, "podman", "no").await);
    }

    /// The same on this machine's podman, on a network of its own: `cargo test -- --ignored real_podman_gives`.
    #[tokio::test]
    #[ignore = "needs podman and the debian:13 image"]
    async fn real_podman_gives_the_relay_its_address_back() {
        let podman = |line: &str| {
            let out = std::process::Command::new("podman").args(line.split_whitespace()).output().unwrap();
            (out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).trim().to_string())
        };
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.subnet = "10.233.190.0/24".into();
        config.agents.insert("vie".into(), Default::default());
        assert!(!podman(&format!("network exists {NETWORK}")).0, "{NETWORK} is in use here");
        let clean = || podman("rm -f -t 0 --ignore ipamlab-a ipamlab-b ipamlab-c ipamlab-relay");
        clean();
        assert!(podman(&format!("network create --internal --disable-dns --subnet 10.233.190.0/24 {NETWORK}")).0);
        let start = |name: &str| {
            podman(&format!(
                "run -d --name {name} --label hermes-profile=vie --label hermes-agent=1 --network {NETWORK} \
                 docker.io/library/debian:13 sleep 600"
            ))
        };
        let relay = || {
            podman(&format!(
                "run -d --replace --name ipamlab-relay --network {NETWORK}:ip=10.233.190.2 docker.io/library/debian:13 sleep 600"
            ))
        };
        for name in ["ipamlab-a", "ipamlab-b", "ipamlab-c"] {
            assert!(start(name).0);
        }
        podman("stop -t 0 ipamlab-c");
        let before = relay();
        let run = crate::agents_admin::default_run();
        let network = blocked(&config, &run, "podman", &before.1).await;
        podman("rm -f --ignore ipamlab-relay");
        let result = rebuild_internal(&config, &run, "podman", NETWORK).await;
        let after = relay();
        let restarted = podman("start ipamlab-c");
        let format = format!("{{{{(index .NetworkSettings.Networks \"{NETWORK}\").IPAddress}}}}");
        let seen = std::process::Command::new("podman")
            .args(["container", "inspect", "--format", &format, "ipamlab-a", "ipamlab-b", "ipamlab-c"])
            .output()
            .unwrap();
        clean();
        podman(&format!("network rm {NETWORK}"));
        assert!(!before.0 && network == Some(NETWORK), "{before:?}");
        assert_eq!(result, Ok(()));
        assert!(after.0 && restarted.0, "{after:?} {restarted:?}");
        let seen = String::from_utf8_lossy(&seen.stdout);
        let seen: Vec<&str> = seen.lines().collect();
        assert_eq!(seen[0], "10.233.190.1", "{seen:?}");
        // podman 5 gives them from the kept range; podman 4 goes on after the last one it gave (.4, .5), never back to .2
        assert!(seen[1] != seen[2] && !seen[1..].contains(&seen[0]) && !seen.contains(&"10.233.190.2"), "{seen:?}");
    }

    /// The same for a relay start stopped midway (the servers' podman 4.9.3 keeps its address through the network's
    /// removal, 5.8.7 doesn't). In a storage of its own, never the account's: CONTAINERS_STORAGE_CONF with a graphroot
    /// and a runroot elsewhere, then `cargo test -- --ignored real_podman_forgets`.
    #[tokio::test]
    #[ignore = "needs podman, the debian:13 image and CONTAINERS_STORAGE_CONF"]
    async fn real_podman_forgets_a_start_stopped_midway() {
        assert!(std::env::var_os("CONTAINERS_STORAGE_CONF").is_some(), "a storage of its own");
        let podman = |line: &str| {
            let out = std::process::Command::new("podman").args(line.split_whitespace()).output().unwrap();
            (out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).trim().to_string())
        };
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.subnet = "10.233.191.0/24".into();
        config.agents.insert("vie".into(), Default::default());
        let run = crate::agents_admin::default_run();
        podman("rm -f -t 0 --ignore ipamlab-a ipamlab-b ipamlab-relay");
        podman(&format!("network rm -f {NETWORK}"));
        create_internal(&run, "podman", "10.233.191.0/24", NETWORK).await.unwrap();
        for name in ["ipamlab-a", "ipamlab-b"] {
            let started = podman(&format!(
                "run -d --name {name} --label hermes-profile=vie --label hermes-agent=1 --network {NETWORK} \
                 docker.io/library/debian:13 sleep 600"
            ));
            assert!(started.0, "{started:?}");
        }
        podman("stop -t 0 ipamlab-b");
        let relay = format!(
            "run -d --name ipamlab-relay --network {NETWORK}:ip=10.233.191.2 docker.io/library/debian:13 sleep 600"
        );
        // stopped between podman's address and its network: a netavark that never answers
        let dir = tempfile::tempdir().unwrap();
        let slow = dir.path().join("netavark");
        std::fs::write(&slow, "#!/bin/sh\nexec sleep 47\n").unwrap();
        std::fs::set_permissions(&slow, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let conf = dir.path().join("containers.conf");
        let helpers = format!("[{:?}, \"/usr/libexec/podman\", \"/usr/lib/podman\"]", dir.path());
        std::fs::write(&conf, format!("[engine]\nhelper_binaries_dir={helpers}\n")).unwrap();
        let mut midway = std::process::Command::new("podman")
            .args(relay.split_whitespace())
            .env("CONTAINERS_CONF_OVERRIDE", &conf)
            .spawn()
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        midway.kill().unwrap();
        midway.wait().unwrap();
        let _ = std::process::Command::new("pkill").args(["-f", "^sleep 47$"]).status();
        let start = || {
            podman("rm -f -t 0 --ignore ipamlab-relay");
            podman(&relay)
        };
        let blocked_by = start();
        assert!(!blocked_by.0 && stranded(&run, "podman", &blocked_by.1).await, "{blocked_by:?}");
        podman("rm -f -t 0 --ignore ipamlab-relay");
        assert_eq!(rebuild_internal(&config, &run, "podman", NETWORK).await, Ok(()));
        let rebuilt = start();
        println!("the network made again gives the address back: {}", rebuilt.0);
        assert!(rebuilt.0 || stranded(&run, "podman", &rebuilt.1).await, "{rebuilt:?}");
        if rebuilt.0 {
            // someone's container running: the addresses stay
            let label = podman(&format!("network disconnect {NETWORK} ipamlab-relay"));
            assert!(label.0 && podman("network connect podman ipamlab-relay").0, "{label:?}");
            assert!(forget_leases(&config, &run, "podman").await.is_err());
        }
        podman("rm -f -t 0 --ignore ipamlab-relay");
        assert_eq!(forget_leases(&config, &run, "podman").await, Ok(()));
        let after = start();
        let restarted = podman("start ipamlab-b");
        let format = format!("{{{{(index .NetworkSettings.Networks \"{NETWORK}\").IPAddress}}}}");
        let seen = std::process::Command::new("podman")
            .args(["container", "inspect", "--format", &format, "ipamlab-a", "ipamlab-b", "ipamlab-relay"])
            .output()
            .unwrap();
        podman("rm -f -t 0 --ignore ipamlab-a ipamlab-b ipamlab-relay");
        podman(&format!("network rm {NETWORK}"));
        assert!(after.0 && restarted.0, "{after:?} {restarted:?}");
        let seen = String::from_utf8_lossy(&seen.stdout);
        let seen: Vec<&str> = seen.lines().collect();
        assert!(seen.len() == 3 && seen[0] != seen[1] && seen[2] == "10.233.191.2", "{seen:?}");
        assert!(seen[..2].iter().all(|ip| ip.rsplit('.').next().unwrap().parse::<u8>().unwrap() >= 128), "{seen:?}");
    }
}
