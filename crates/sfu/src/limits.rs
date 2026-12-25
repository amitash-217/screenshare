//! Per-IP sliding-window rate limiter, in memory. Used for new WebSocket connections and for UDP from unpinned sources.
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

pub struct IpRate {
    window: Duration,
    max: usize,
    hits: HashMap<IpAddr, VecDeque<Instant>>,
    last_prune: Option<Instant>,
}

impl IpRate {
    pub fn new(window: Duration, max: usize) -> Self {
        Self { window, max, hits: HashMap::new(), last_prune: None }
    }

    /// Count one event from `ip`; false means the limit is exceeded and the event must be refused.
    /// Refused events are not counted, so a flooder cannot extend its own lockout.
    pub fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.prune(now);
        let q = self.hits.entry(ip).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= self.window) { q.pop_front(); }
        if q.len() >= self.max { return false; }
        q.push_back(now);
        true
    }

    /// Drop idle addresses so a scan from many IPs cannot grow the table without bound.
    fn prune(&mut self, now: Instant) {
        if self.last_prune.is_some_and(|t| now.duration_since(t) < Duration::from_secs(10)) { return; }
        self.last_prune = Some(now);
        let w = self.window;
        self.hits.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < w));
    }

    pub fn tracked(&self) -> usize { self.hits.len() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_per_ip_and_recovers() {
        let mut r = IpRate::new(Duration::from_secs(1), 3);
        let (a, b): (IpAddr, IpAddr) = ("10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap());
        let t0 = Instant::now();
        assert!(r.allow(a, t0) && r.allow(a, t0) && r.allow(a, t0));
        assert!(!r.allow(a, t0));
        assert!(r.allow(b, t0));
        assert!(r.allow(a, t0 + Duration::from_millis(1001)));
    }

    #[test]
    fn idle_addresses_are_forgotten() {
        let mut r = IpRate::new(Duration::from_secs(1), 3);
        let t0 = Instant::now();
        for i in 0..100u8 { r.allow(IpAddr::from([10, 0, 0, i]), t0); }
        assert_eq!(r.tracked(), 100);
        r.allow("10.9.9.9".parse().unwrap(), t0 + Duration::from_secs(20));
        assert_eq!(r.tracked(), 1);
    }
}
