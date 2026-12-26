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

#[derive(Clone, Copy)]
pub enum Verdict {
    TransportError,
    HttpStatus(crate::http::provider::Rejection),
    ContractError,
    StreamContractError,
    StreamIncomplete,
    Valid,
}

// Keep failures independent across offerings and JSON/SSE. A healthy model
// on a shared node cannot vouch for a different model or protocol.
#[derive(Clone)]
struct Failure {
    offer: String,
    sse: bool,
    count: u8,
    at: Instant,
}

const THRESHOLD: u8 = 3;
const RETEST_DELAY: Duration = Duration::from_secs(30);

#[derive(Default, Clone)]
pub struct Probe {
    pub check: Option<Check>,
    pub last_error: Option<Check>,
    pub last_selected: Option<Instant>,
    failures: u8,
    cooldown: Option<Instant>,
    contracts: Vec<Failure>,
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
        if self.blocked() {
            return "unavailable";
        }
        self.transport_state()
    }

    pub fn transport_state(&self) -> &'static str {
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

    pub fn cooldown_secs(&self) -> Option<u64> {
        self.cooldown.map(|t| {
            t.saturating_duration_since(Instant::now())
                .as_millis()
                .div_ceil(1000) as u64
        })
    }

    pub fn unavailable_reason(&self) -> &'static str {
        if self.cooldown.is_some() {
            "cooldown"
        } else if self.blocked() {
            "contract_blocked"
        } else if self.freshness() == "stale" {
            "probe_stale"
        } else if self.check.is_some_and(|c| !c.ok()) {
            "probe_failed"
        } else {
            "not_ready"
        }
    }

    pub fn blocked(&self) -> bool {
        self.contracts.iter().any(|f| f.count >= THRESHOLD)
    }

    pub fn trial(&self, offer: &str, sse: bool, explicit: bool) -> bool {
        self.transport_state() == "ready"
            && self.contracts.iter().any(|f| {
                f.count >= THRESHOLD
                    && f.offer == offer
                    && f.sse == sse
                    && (explicit || f.at.elapsed() >= RETEST_DELAY)
            })
    }

    pub fn inference(
        &mut self,
        offer: &str,
        sse: bool,
        trial: bool,
        verdict: Verdict,
        elapsed: Duration,
    ) {
        let now = Instant::now();
        let index = self
            .contracts
            .iter()
            .position(|f| f.offer == offer && f.sse == sse);
        if trial && let Some(i) = index {
            self.contracts[i].at = now;
        }
        let reason = match verdict {
            Verdict::HttpStatus(error) => {
                self.last_error = Some(Check {
                    at: now,
                    elapsed,
                    result: Ok(error.status),
                });
                self.response(error.health_status());
                if let Some(seconds) = error.retry_after {
                    self.defer(Duration::from_secs(seconds.into()));
                }
                return;
            }
            Verdict::TransportError => {
                self.response(502);
                "transport_error"
            }
            Verdict::Valid => {
                self.response(200);
                // Older, already in-flight requests cannot reopen a tripped circuit.
                if let Some(i) = index
                    && (trial || self.contracts[i].count < THRESHOLD)
                {
                    self.contracts.swap_remove(i);
                }
                return;
            }
            Verdict::ContractError => "contract_error",
            Verdict::StreamIncomplete => "stream_incomplete",
            Verdict::StreamContractError => "stream_contract_error",
        };
        self.last_error = Some(Check {
            at: now,
            elapsed,
            result: Err(reason),
        });
        if !matches!(verdict, Verdict::TransportError) {
            if let Some(i) = index {
                let f = &mut self.contracts[i];
                f.count = f.count.saturating_add(1);
                f.at = now;
            } else {
                self.contracts.push(Failure {
                    offer: offer.into(),
                    sse,
                    count: 1,
                    at: now,
                });
            }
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
            self.defer(Duration::from_secs(10));
        }
    }

    fn defer(&mut self, delay: Duration) {
        // A later failure must not shorten another request's Retry-After.
        self.cooldown = self.cooldown.max(Some(Instant::now() + delay));
    }

    pub fn age(&self) -> Option<u64> {
        self.check.map(|c| c.at.elapsed().as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_shorter_backoff_or_passing_check_cannot_cancel_retry_after() {
        let mut p = Probe::default();
        let before = Instant::now();
        let error = crate::http::provider::Rejection {
            fault: crate::http::Fault(503, "provider_unavailable"),
            status: 503,
            retry_after: Some(60),
        };
        p.inference(
            "a",
            false,
            false,
            Verdict::HttpStatus(error),
            Duration::ZERO,
        );
        assert!(p.cooldown.unwrap() >= before + Duration::from_secs(60));
        let until = p.cooldown;
        p.response(429);
        p.record(Duration::ZERO, Ok(200));
        assert_eq!(p.cooldown, until);
        assert_eq!(p.state(), "unavailable");
        assert_eq!(p.last_error.unwrap().view()["result"], "HTTP 503");
    }

    #[test]
    fn only_a_verified_trial_of_the_same_offer_and_mode_recovers() {
        let mut p = Probe::default();
        for n in 1..=THRESHOLD {
            p.inference("a", true, false, Verdict::StreamIncomplete, Duration::ZERO);
            p.record(Duration::ZERO, Ok(200));
            assert_eq!(p.blocked(), n == THRESHOLD);
        }
        p.inference("a", true, false, Verdict::Valid, Duration::ZERO);
        p.inference("b", true, false, Verdict::Valid, Duration::ZERO);
        p.inference("a", false, false, Verdict::Valid, Duration::ZERO);
        assert_eq!(p.state(), "unavailable");
        assert!(!p.trial("a", true, false));
        assert!(p.trial("a", true, true));
        assert!(!p.trial("b", true, true));
        assert!(!p.trial("a", false, true));
        p.contracts[0].at -= RETEST_DELAY;
        assert!(p.trial("a", true, false));
        p.inference("a", true, true, Verdict::TransportError, Duration::ZERO);
        assert!(!p.trial("a", true, false));
        p.record(Duration::ZERO, Ok(503));
        assert!(!p.trial("a", true, true));
        p.record(Duration::ZERO, Ok(200));
        assert_eq!(p.state(), "unavailable");
        p.inference("a", true, true, Verdict::Valid, Duration::ZERO);
        assert_eq!(p.state(), "ready");
    }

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
