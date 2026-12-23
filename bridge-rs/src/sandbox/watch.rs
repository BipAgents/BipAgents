//! Browser failures have their own repair budget. Never remove the shared proxy, or
//! return a browser error to callers setting up a sandbox or running a connector.
use super::{args, browsers, ipam, Config, Reachability, Run, PROBE, PROXY_PORT};
use crate::send_guard::browser_proxy_ip;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Under NET, including forced checks. A successful probe clears a failure streak,
/// never the hourly limit. Waits after consecutive failures grow 15, 30, then 60 min
/// and stay at one attempt an hour, never more than three in any hour: a cause that
/// goes away (disk freed, load gone) is repaired within the hour, never abandoned.
/// No timer starts a repair by itself.
#[derive(Default)]
pub(super) struct Budget {
    attempts: VecDeque<Instant>,
    failures: usize,
    pub(super) reason: Option<&'static str>,
}

impl Budget {
    pub(super) fn begin(&mut self, now: Instant, reason: &'static str) -> bool {
        self.attempts.retain(|t| now.duration_since(*t) < Duration::from_secs(3600));
        if self.attempts.len() >= 3 {
            return false;
        }
        let delay = Duration::from_secs(60 * [0, 15, 30, 60][self.failures.min(3)]);
        if self.attempts.back().is_some_and(|t| now.duration_since(*t) < delay) {
            return false;
        }
        self.attempts.push_back(now);
        self.failures += 1;
        self.reason = Some(reason);
        true
    }

    pub(super) fn recovered(&mut self) {
        self.failures = 0;
        self.reason = None;
    }
}

enum Fault {
    Probe,
    Route(String),
    Detached,
    Lease(String, bool),
}

impl Fault {
    fn reason(&self) -> &'static str {
        match self {
            Self::Lease(..) => "ipam",
            _ => "browser",
        }
    }
}

/// None means no client was available to measure. A failed exec is not evidence
/// of a broken network. Only a completed probe reporting a timeout warrants repair.
async fn clients(config: &Config, run: &Run, podman: &str, ip: &str) -> Result<Option<bool>, Fault> {
    if let Some((unit, confirmed)) = ipam::blocked_browser(config, run, podman).await {
        return Err(Fault::Lease(unit, confirmed));
    }
    let mut measured = None;
    for name in browsers(run, podman).await.map_err(|_| Fault::Probe)? {
        let cmd = args(&[podman, "exec", &name, "python3", "-S", "-c", PROBE, ip, &PROXY_PORT.to_string()]);
        match run(cmd, BTreeMap::new()).await {
            Ok(_) => measured = Some(true),
            Err(error) => {
                if !browsers(run, podman).await.map_err(|_| Fault::Probe)?.contains(&name) {
                    continue; // idle shutdown between ps and exec
                }
                return Err(if error.to_string().contains("egress listener did not answer") {
                    Fault::Route(name)
                } else {
                    Fault::Probe
                });
            }
        }
    }
    Ok(measured)
}

pub(super) async fn check(config: &Config, run: &Run, podman: &str, health: &mut Reachability, budget: &mut Budget) {
    let Some(ip) = browser_proxy_ip(&config.sandbox.subnet) else { return };
    let outcome = if health.detached { Err(Fault::Detached) } else { clients(config, run, podman, &ip).await };
    let fault = match outcome {
        Ok(value) => {
            health.browser = value;
            if value == Some(true) {
                budget.recovered();
            }
            return;
        }
        Err(fault) => fault,
    };
    health.browser = Some(false);
    health.last = Some(fault.reason());
    if matches!(fault, Fault::Probe | Fault::Lease(_, false)) || !budget.begin(Instant::now(), fault.reason()) {
        return;
    }
    let repair = match fault {
        Fault::Detached => {
            // The other two listeners work. Restore just the missing interface.
            match super::ensure_browser_network(config, run, podman).await {
                Ok(()) => ipam::attach_browser_relay(run, podman, &ip).await,
                Err(why) => Err(why),
            }
        }
        // podman 4: its network made again didn't give the address back (the relay starts again at the next check)
        Fault::Lease(_, true) if budget.failures > 1 => ipam::forget_leases(config, run, podman).await,
        Fault::Lease(unit, true) => ipam::rebuild_browsers(config, run, podman, Some(unit), Some(&ip)).await,
        Fault::Route(name) if budget.failures == 1 => {
            // A bad route in one namespace needs only that browser's own unit restarted.
            run(args(&["systemctl", "--user", "restart", &format!("{name}.service")]), BTreeMap::new())
                .await
                .map(|_| ())
                .map_err(|_| "browser restart failed".to_string())
        }
        Fault::Route(_) => ipam::rebuild_browsers(config, run, podman, None, Some(&ip)).await,
        _ => unreachable!(),
    };
    if let Err(why) = repair {
        tracing::warn!(target: "bipbridge::sandbox", reason = %why, "browser repair failed");
        return;
    }
    // systemctl start may return before the container is running. Never count that
    // window as a successful repair. The next startup notification checks again.
    if let Ok(Some(true)) = clients(config, run, podman, &ip).await {
        health.browser = Some(true);
        budget.recovered();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_settles_at_one_attempt_an_hour_and_success_does_not_clear_the_hourly_cap() {
        let mut budget = Budget::default();
        let start = Instant::now();
        let mut attempt = |minute: u64| budget.begin(start + Duration::from_secs(60 * minute), "browser");
        assert!(attempt(0));
        assert!(!attempt(14));
        assert!(attempt(15));
        assert!(!attempt(44));
        assert!(attempt(45));
        // After three failures the relay is still repaired once the cause is gone: an hour later.
        assert!(!attempt(104));
        assert!(attempt(105));
        assert!(!attempt(164));
        assert!(attempt(165));
        assert!(!attempt(224));
        assert!(attempt(225));
        budget.recovered();
        assert!(budget.begin(start + Duration::from_secs(60 * 285), "browser"));
        let mut budget = Budget::default();
        for _ in 0..3 {
            assert!(budget.begin(start, "listener"));
            budget.recovered();
        }
        assert!(!budget.begin(start + Duration::from_secs(3599), "listener"));
        assert!(budget.begin(start + Duration::from_secs(3600), "listener"));
    }
}
