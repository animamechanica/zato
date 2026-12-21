//! Observations are local to the transport and never imported from a manifest.
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Check {
    at: Instant,
    elapsed: Duration,
    result: Result<u16, &'static str>,
}

impl Check {
    fn ok(self) -> bool {
        matches!(self.result, Ok(200..=299))
    }

    pub fn view(self) -> serde_json::Value {
        let result = match self.result {
            Ok(code) => format!("HTTP {code}"),
            Err(reason) => reason.to_owned(),
        };
        serde_json::json!({"age":self.at.elapsed().as_secs(), "ms":self.elapsed.as_millis(),
            "result":result})
    }
}

#[derive(Default, Clone)]
pub struct Probe {
    pub check: Option<Check>,
    pub last_error: Option<Check>,
    failures: u8,
    cooldown: Option<Instant>,
}

impl Probe {
    pub fn record(&mut self, elapsed: Duration, result: Result<u16, &'static str>) {
        let now = Instant::now();
        let check = Check {
            at: now,
            elapsed,
            result,
        };
        self.check = Some(check);
        if !check.ok() {
            self.last_error = Some(check);
        } else if self.cooldown.is_some_and(|until| now >= until) {
            // Only a successful health check after the cooldown reopens a circuit.
            self.cooldown = None;
            self.failures = 0;
        }
    }

    pub fn freshness(&self) -> &'static str {
        match self.check {
            None => "unknown",
            Some(c) if c.at.elapsed() > Duration::from_secs(30) => "stale",
            Some(_) => "fresh",
        }
    }

    pub fn state(&self) -> &'static str {
        if self.cooldown.is_some() {
            return "unavailable";
        }
        match self.check {
            Some(check) if self.freshness() == "fresh" => {
                if check.ok() {
                    "ready"
                } else {
                    "unavailable"
                }
            }
            _ => "unknown",
        }
    }

    pub fn response(&mut self, status: u16) {
        if matches!(status, 101 | 200..=299) {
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
        self.check.map(|c| c.at.elapsed().as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_preserves_the_last_probe_failure() {
        let mut p = Probe::default();
        p.record(Duration::from_secs(5), Err("timeout"));
        assert_eq!(p.state(), "unavailable");
        p.record(Duration::from_millis(21), Ok(204));
        assert_eq!(p.state(), "ready");
        assert_eq!(p.last_error.as_ref().unwrap().view()["ms"], 5000);
        assert_eq!(p.check.as_ref().unwrap().view()["result"], "HTTP 204");
        p.record(Duration::ZERO, Ok(429));
        assert_eq!(p.state(), "unavailable");
        assert_eq!(p.last_error.unwrap().view()["result"], "HTTP 429");
    }
    #[test]
    fn stale_and_overload_need_a_fresh_probe() {
        let mut p = Probe::default();
        assert_eq!(p.freshness(), "unknown");
        p.record(Duration::ZERO, Ok(200));
        assert_eq!(p.freshness(), "fresh");
        p.response(400);
        assert_eq!(p.state(), "ready");
        p.check.as_mut().unwrap().at -= Duration::from_secs(31);
        assert_eq!(p.state(), "unknown");
        assert_eq!(p.freshness(), "stale");
        p.record(Duration::ZERO, Ok(200));
        p.response(429);
        p.record(Duration::ZERO, Ok(200));
        assert_eq!(p.state(), "unavailable");
        p.cooldown = Some(Instant::now());
        assert_eq!(p.state(), "unavailable");
        p.record(Duration::ZERO, Ok(200));
        assert_eq!(p.state(), "ready");
        for _ in 0..3 {
            p.response(503)
        }
        assert_eq!(p.state(), "unavailable");
    }
}
