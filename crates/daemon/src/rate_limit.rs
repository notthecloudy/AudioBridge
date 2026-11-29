use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

const MAX_FAILURES: u32 = 10;
const WINDOW: Duration = Duration::from_secs(60);
const BLOCK: Duration = Duration::from_secs(60);
const MAX_ENTRIES: usize = 4096;

#[derive(Debug)]
struct Window {
    failures: u32,
    started: Instant,
    blocked_until: Option<Instant>,
}

/// Tracks failed authentication attempts per source address. Ten failures
/// inside a minute block the address for a minute. Expired entries are pruned
/// whenever the map is touched so a long-running daemon does not accumulate
/// state for addresses that stopped probing.
#[derive(Debug)]
pub struct RateLimiter {
    entries: Mutex<HashMap<IpAddr, Window>>,
    max_failures: u32,
    window: Duration,
    block: Duration,
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::with_limits(MAX_FAILURES, WINDOW, BLOCK)
    }

    pub fn with_limits(max_failures: u32, window: Duration, block: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            max_failures: max_failures.max(1),
            window,
            block,
        }
    }

    /// Remaining block time for `ip`, if it is currently blocked.
    pub fn blocked(&self, ip: IpAddr) -> Option<Duration> {
        let now = Instant::now();
        let mut entries = self.lock();
        prune(&mut entries, now, self.window);
        entries
            .get(&ip)
            .and_then(|window| window.blocked_until)
            .and_then(|until| until.checked_duration_since(now))
    }

    /// Records one failure. Returns the remaining block time when this failure
    /// triggers a block or the address was already blocked.
    pub fn record_failure(&self, ip: IpAddr) -> Option<Duration> {
        let now = Instant::now();
        let mut entries = self.lock();
        prune(&mut entries, now, self.window);
        if entries.len() >= MAX_ENTRIES && !entries.contains_key(&ip) {
            // Fail open rather than let an attacker grow the map without bound.
            entries.clear();
        }
        let window = entries.entry(ip).or_insert_with(|| Window {
            failures: 0,
            started: now,
            blocked_until: None,
        });
        if let Some(until) = window.blocked_until {
            return Some(until.checked_duration_since(now).unwrap_or_default());
        }
        if now.duration_since(window.started) >= self.window {
            window.failures = 0;
            window.started = now;
        }
        window.failures += 1;
        if window.failures >= self.max_failures {
            let until = now + self.block;
            window.blocked_until = Some(until);
            return Some(self.block);
        }
        None
    }

    pub fn clear(&self, ip: IpAddr) {
        self.lock().remove(&ip);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<IpAddr, Window>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

fn prune(entries: &mut HashMap<IpAddr, Window>, now: Instant, window: Duration) {
    entries.retain(|_, entry| match entry.blocked_until {
        Some(until) => until > now,
        None => now.duration_since(entry.started) < window,
    });
}

#[cfg(test)]
mod tests {
    use super::{MAX_ENTRIES, RateLimiter};
    use std::{
        net::{IpAddr, Ipv4Addr},
        thread,
        time::Duration,
    };

    const CLIENT: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));

    #[test]
    fn failures_below_the_limit_are_not_blocked() {
        let limiter = RateLimiter::with_limits(3, Duration::from_secs(60), Duration::from_secs(60));
        assert_eq!(limiter.record_failure(CLIENT), None);
        assert_eq!(limiter.record_failure(CLIENT), None);
        assert_eq!(limiter.blocked(CLIENT), None);
    }

    #[test]
    fn reaching_the_limit_blocks_and_reports_retry_after() {
        let limiter = RateLimiter::with_limits(2, Duration::from_secs(60), Duration::from_secs(60));
        assert_eq!(limiter.record_failure(CLIENT), None);
        let block = limiter
            .record_failure(CLIENT)
            .expect("second failure blocks");
        assert!(block > Duration::ZERO && block <= Duration::from_secs(60));
        assert!(limiter.blocked(CLIENT).is_some());
        assert!(limiter.record_failure(CLIENT).is_some());
    }

    #[test]
    fn blocks_expire_and_reset_the_failure_window() {
        let limiter =
            RateLimiter::with_limits(2, Duration::from_secs(60), Duration::from_millis(30));
        assert_eq!(limiter.record_failure(CLIENT), None);
        assert!(limiter.record_failure(CLIENT).is_some());
        thread::sleep(Duration::from_millis(60));
        assert_eq!(limiter.blocked(CLIENT), None);
        assert_eq!(limiter.record_failure(CLIENT), None);
    }

    #[test]
    fn expired_entries_are_pruned() {
        let limiter =
            RateLimiter::with_limits(2, Duration::from_millis(20), Duration::from_millis(20));
        assert_eq!(limiter.record_failure(CLIENT), None);
        thread::sleep(Duration::from_millis(40));
        assert_eq!(limiter.blocked(CLIENT), None);
        assert!(limiter.lock().is_empty());
    }

    #[test]
    fn the_map_stays_bounded_and_new_clients_still_work() {
        let limiter = RateLimiter::new();
        for index in 0..5_000u32 {
            let ip = IpAddr::V4(Ipv4Addr::from(index));
            let _ = limiter.record_failure(ip);
            assert!(limiter.lock().len() <= MAX_ENTRIES);
        }
        assert!(limiter.lock().len() <= MAX_ENTRIES);
        assert_eq!(limiter.record_failure(CLIENT), None);
        assert_eq!(limiter.blocked(CLIENT), None);
    }
}
