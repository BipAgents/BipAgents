//! A failed netavark teardown can leave all three static relay leases behind. Podman 5
//! drops a network's allocation bucket on network rm. Never edit its shared database,
//! force-remove a network, or take an address from an existing (even stopped) container.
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

pub(super) async fn orphan(config: &Config, run: &Run, podman: &str, error: &str) -> Option<&'static str> {
    let (ip, id) = conflict(error)?;
    let subnet = &config.sandbox.subnet;
    let network = if ip == proxy_ip(subnet)? {
        NETWORK
    } else if ip == connector_proxy_ip(subnet)? {
        CONNECTOR_NETWORK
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
    let refresh = format!("__name__ = 'egress_proxy'\n{}\nrefresh_browser_neighbors()", super::PROXY_SCRIPT);
    if run(args(&[podman, "exec", PROXY, "python3", "-S", "-c", &refresh]), BTreeMap::new()).await.is_err() {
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

/// Preserve live work and policy identities. A detached sandbox has no route at all.
/// Inventory first, refuse unknown members and reconnect every detached member even on error.
async fn rebuild_internal(config: &Config, run: &Run, podman: &str, network: &str) -> Result<(), String> {
    let (subnet, label) = match network {
        NETWORK => (config.sandbox.subnet.clone(), "hermes-profile"),
        CONNECTOR_NETWORK => (connector_subnet(&config.sandbox.subnet).ok_or("invalid subnet")?, "bipagents.role"),
        _ => return Err("unknown network".into()),
    };
    let ids = run(
        args(&[podman, "ps", "--all", "--no-trunc", "--filter", &format!("network={network}"), "--format", "{{.ID}}"]),
        BTreeMap::new(),
    )
    .await
    .map_err(|_| "network inventory failed")?;
    let mut members = Vec::new();
    for id in ids.split_whitespace() {
        let format = format!("{{{{index .Config.Labels \"{label}\"}}}} {{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}");
        let out = run(args(&[podman, "container", "inspect", "--format", &format, id]), BTreeMap::new())
            .await
            .map_err(|_| "network member unavailable")?;
        let Some((owner, ip)) = out.trim().split_once(' ') else { return Err("unknown network member".into()) };
        let known = if network == NETWORK { config.agents.contains_key(owner) } else { owner == "connector" };
        if !known || ip.parse::<std::net::Ipv4Addr>().is_err() || !ip.starts_with(subnet.trim_end_matches("0/24")) {
            return Err("unknown network member".into());
        }
        members.push((id, ip.to_owned()));
    }
    let mut detached = Vec::new();
    let mut result = async {
        for (id, ip) in members {
            run(args(&[podman, "network", "disconnect", network, id]), BTreeMap::new())
                .await
                .map_err(|_| "network detach failed")?;
            detached.push((id, ip));
        }
        run(args(&[podman, "network", "rm", network]), BTreeMap::new())
            .await
            .map_err(|_| "internal network still in use")?;
        run(
            args(&[podman, "network", "create", "--internal", "--disable-dns", "--subnet", &subnet, network]),
            BTreeMap::new(),
        )
        .await
        .map_err(|_| "internal network not restored".to_string())?;
        Ok(())
    }
    .await;
    for (id, ip) in detached {
        if run(args(&[podman, "network", "connect", "--ip", &ip, network, id]), BTreeMap::new()).await.is_err() {
            result = Err("network reconnect failed".into());
        }
    }
    result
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
            assert_eq!(refresh[1..6], ["exec", PROXY, "python3", "-S", "-c"]);
            assert!(refresh[6].ends_with("\nrefresh_browser_neighbors()"));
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
    async fn only_missing_owners_of_our_static_addresses_allow_rebuilding() {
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
        let unknown: Run = Arc::new(|_, _| Box::pin(async { anyhow::bail!("storage error") }));
        for (ip, network) in [("10.233.80.2", NETWORK), ("10.233.81.2", CONNECTOR_NETWORK)] {
            assert_eq!(orphan(&config, &empty, "podman", &error(ip)).await, Some(network));
            for run in [&present, &unknown] {
                assert_eq!(orphan(&config, run, "podman", &error(ip)).await, None);
            }
        }
        assert_eq!(orphan(&config, &empty, "podman", &error("10.233.80.20")).await, None);
        assert!(conflict(&error("10.233.80.2")[..100]).is_none());
    }
}
