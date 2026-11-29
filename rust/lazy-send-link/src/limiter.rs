//! Per-address limits on requests and on failed secrets or tokens.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;

pub const MAX_FAILURES: usize = 10;
pub const MAX_REQUESTS_PER_WINDOW: usize = 3000;
pub const MAX_TRACKED_ADDRESSES: usize = 1024;
const WINDOW_MS: i64 = 60_000;

#[derive(Default)]
struct Entry {
    failures: VecDeque<i64>,
    requests: VecDeque<i64>,
    last_used: i64,
}

#[derive(Default)]
pub struct RateLimiter {
    entries: Mutex<HashMap<IpAddr, Entry>>,
}

fn normalize(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
        v4 => v4,
    }
}

fn prune(times: &mut VecDeque<i64>, now: i64) {
    while times
        .front()
        .is_some_and(|&t| now - t >= WINDOW_MS || t > now)
    {
        times.pop_front();
    }
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ten failures in a minute block the address; its connections are closed before TLS.
    pub fn is_blocked(&self, address: IpAddr, now: i64) -> bool {
        let mut entries = self.entries.lock().unwrap();
        let Some(entry) = entries.get_mut(&normalize(address)) else {
            return false;
        };
        prune(&mut entry.failures, now);
        entry.failures.len() >= MAX_FAILURES
    }

    /// Counts a request; false when the address is blocked or over its 3000 a minute.
    pub fn try_request(&self, address: IpAddr, now: i64) -> bool {
        let mut entries = self.entries.lock().unwrap();
        let entry = entry_for(&mut entries, normalize(address), now);
        prune(&mut entry.failures, now);
        prune(&mut entry.requests, now);
        if entry.failures.len() >= MAX_FAILURES || entry.requests.len() >= MAX_REQUESTS_PER_WINDOW {
            return false;
        }
        entry.requests.push_back(now);
        true
    }

    pub fn record_failure(&self, address: IpAddr, now: i64) {
        let mut entries = self.entries.lock().unwrap();
        let entry = entry_for(&mut entries, normalize(address), now);
        prune(&mut entry.failures, now);
        entry.failures.push_back(now);
        while entry.failures.len() > MAX_FAILURES {
            entry.failures.pop_front();
        }
    }
}

fn entry_for(entries: &mut HashMap<IpAddr, Entry>, address: IpAddr, now: i64) -> &mut Entry {
    if !entries.contains_key(&address)
        && entries.len() >= MAX_TRACKED_ADDRESSES
        && let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, e)| e.last_used)
            .map(|(a, _)| *a)
    {
        entries.remove(&oldest);
    }
    let entry = entries.entry(address).or_default();
    entry.last_used = now;
    entry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_failures_block_for_a_minute() {
        let limiter = RateLimiter::new();
        let a: IpAddr = "192.168.1.5".parse().unwrap();
        for i in 0..10 {
            limiter.record_failure(a, i);
        }
        assert!(limiter.is_blocked(a, 100));
        assert!(!limiter.try_request(a, 100));
        assert!(!limiter.is_blocked(a, WINDOW_MS + 100));
        assert!(limiter.try_request(a, WINDOW_MS + 100));
    }

    #[test]
    fn a_mapped_address_is_the_same_peer() {
        let limiter = RateLimiter::new();
        let v4: IpAddr = "10.0.0.2".parse().unwrap();
        let mapped: IpAddr = "::ffff:10.0.0.2".parse().unwrap();
        for _ in 0..10 {
            limiter.record_failure(mapped, 0);
        }
        assert!(limiter.is_blocked(v4, 1));
    }

    #[test]
    fn requests_are_capped_per_minute() {
        let limiter = RateLimiter::new();
        let a: IpAddr = "10.0.0.3".parse().unwrap();
        for _ in 0..MAX_REQUESTS_PER_WINDOW {
            assert!(limiter.try_request(a, 5));
        }
        assert!(!limiter.try_request(a, 6));
    }
}
