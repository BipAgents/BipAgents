//! The memory the bridge no longer uses, given back to the system. On Linux glibc keeps what is freed for later, in up
//! to eight pools per core: one large read (a conversation, a podcast, the person's archive) in each of the threads
//! that ran one stayed for good. On 21/12 a bridge that used 16 MB held 2 GB on a 32-core machine, and seven places
//! share 8 GB. glibc returns it when asked: it is asked once the process grew by [`GROWN`] since the last time.
use std::time::Duration;

/// Looked at this often.
const EVERY: Duration = Duration::from_secs(60);
/// Asked for from this much more than what was left last time, in bytes: a quiet bridge never asks.
const GROWN: u64 = 48 << 20;

pub async fn run_forever() {
    let mut left = resident();
    while let Some(before) = left {
        tokio::time::sleep(EVERY).await;
        let Some(now) = resident() else { return };
        if now < before.saturating_add(GROWN) {
            left = Some(now.min(before));
            continue;
        }
        let started = std::time::Instant::now();
        let _ = tokio::task::spawn_blocking(give_back).await;
        left = resident();
        let after = left.unwrap_or(now);
        tracing::debug!(from_mb = now >> 20, to_mb = after >> 20, took_ms = started.elapsed().as_millis() as u64, "freed memory given back");
    }
}

/// What the process holds in memory; None where it isn't glibc's to give back.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn resident() -> Option<u64> {
    let pages: u64 = std::fs::read_to_string("/proc/self/statm").ok()?.split_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: a plain system query.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    Some(pages * u64::try_from(page).ok()?)
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn resident() -> Option<u64> {
    None
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn give_back() {
    // SAFETY: glibc's own call, safe from any thread while others allocate.
    unsafe { libc::malloc_trim(0) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn give_back() {}
