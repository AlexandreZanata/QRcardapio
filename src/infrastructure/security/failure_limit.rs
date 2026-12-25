//! Fixed-window counter of failed attempts per client address.
//!
//! The GCRA limiters in `rate_limit` spend a cell on every check. This one is read before the
//! attempt and charged only when the attempt fails, so valid callers behind a shared address
//! are never slowed down by their own traffic.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

struct Window {
    started: Instant,
    failures: u32,
}

pub struct FailureLimiter {
    max_failures: u32,
    window: Duration,
    clients: Mutex<HashMap<IpAddr, Window>>,
}

impl FailureLimiter {
    pub fn new(max_failures: u32, window: Duration) -> Self {
        Self {
            max_failures,
            window,
            clients: Mutex::default(),
        }
    }

    /// Time left before `ip` may try again, or `None` while it still has attempts.
    pub fn retry_after(&self, ip: IpAddr) -> Option<Duration> {
        let clients = self.clients();
        let window = clients.get(&ip)?;
        let left = self.window.checked_sub(window.started.elapsed())?;
        (window.failures >= self.max_failures && !left.is_zero()).then_some(left)
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let mut clients = self.clients();
        let window = clients.entry(ip).or_insert_with(|| Window {
            started: Instant::now(),
            failures: 0,
        });
        if window.started.elapsed() >= self.window {
            window.started = Instant::now();
            window.failures = 0;
        }
        window.failures = window.failures.saturating_add(1);
    }

    /// Forgets clients whose window ended.
    pub fn prune_stale(&self) {
        let mut clients = self.clients();
        clients.retain(|_, window| window.started.elapsed() < self.window);
        clients.shrink_to_fit();
    }

    fn clients(&self) -> MutexGuard<'_, HashMap<IpAddr, Window>> {
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_only_the_failing_client_until_its_window_ends() {
        let limiter = FailureLimiter::new(2, Duration::from_millis(40));
        let (noisy, quiet) = ([203, 0, 113, 1].into(), [203, 0, 113, 2].into());
        limiter.record_failure(noisy);
        assert!(limiter.retry_after(noisy).is_none());
        limiter.record_failure(noisy);
        assert!(limiter.retry_after(noisy).is_some());
        assert!(limiter.retry_after(quiet).is_none());

        std::thread::sleep(Duration::from_millis(50));
        assert!(limiter.retry_after(noisy).is_none());
        limiter.record_failure(noisy);
        assert!(limiter.retry_after(noisy).is_none());

        std::thread::sleep(Duration::from_millis(50));
        limiter.prune_stale();
        assert!(limiter.clients().is_empty());
    }
}
