//! Observations are local to the transport and never imported from a manifest.
use std::time::{Duration, Instant};

#[derive(Default, Clone)]
pub struct Probe {
    last: Option<(Instant, bool)>,
    failures: u8,
    cooldown: Option<Instant>,
}

impl Probe {
    pub fn state(&self) -> &'static str {
        if self.cooldown.is_some() {
            return "unavailable";
        }
        match self.last {
            Some((time, ok)) if time.elapsed() <= Duration::from_secs(30) => {
                if ok {
                    "ready"
                } else {
                    "unavailable"
                }
            }
            _ => "unknown",
        }
    }

    pub fn observe(&mut self, ok: bool) {
        let now = Instant::now();
        self.last = Some((now, ok));
        // Only a successful health check after the cooldown reopens a circuit.
        if ok && self.cooldown.is_some_and(|until| now >= until) {
            self.cooldown = None;
            self.failures = 0;
        }
    }

    pub fn response(&mut self, status: u16) {
        if matches!(status, 101 | 200) {
            self.failures = 0;
        }
        if status >= 500 {
            self.failures = self.failures.saturating_add(1);
        }
        if matches!(status, 401 | 429) || self.failures >= 3 {
            self.cooldown = Some(Instant::now() + Duration::from_secs(10));
        }
    }

    pub fn age(&self) -> Option<u64> {
        self.last.map(|(at, _)| at.elapsed().as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_and_overload_need_a_fresh_probe() {
        let mut p = Probe::default();
        p.observe(true);
        p.response(400);
        assert_eq!(p.state(), "ready");
        p.last = Some((Instant::now() - Duration::from_secs(31), true));
        assert_eq!(p.state(), "unknown");
        p.observe(true);
        p.response(429);
        p.observe(true);
        assert_eq!(p.state(), "unavailable");
        p.cooldown = Some(Instant::now());
        assert_eq!(p.state(), "unavailable");
        p.observe(true);
        assert_eq!(p.state(), "ready");
        for _ in 0..3 {
            p.response(503)
        }
        assert_eq!(p.state(), "unavailable");
    }
}
