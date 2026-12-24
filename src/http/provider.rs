//! Map provider failures without copying a response body or arbitrary headers.
use super::{Fault, TIMEOUT, UPSTREAM, single};
use axum::{
    http::{HeaderMap, HeaderValue},
    response::{IntoResponse, Response},
};

const CONTRACT: Fault = Fault(502, "upstream_contract_error");
const CONFIG: Fault = Fault(502, "provider_configuration_error");
const CLASS: &str = "x-zato-provider-error";

#[derive(Clone, Copy)]
pub struct Rejection {
    pub fault: Fault,
    pub status: u16,
    pub retry_after: Option<u16>,
}

impl Rejection {
    pub fn from_response(res: &reqwest::Response, relay: bool) -> Self {
        Self::classify(res.status().as_u16(), res.headers(), relay)
    }

    fn classify(status: u16, headers: &HeaderMap, relay: bool) -> Self {
        let fault = match status {
            429 => Fault(429, "provider_rate_limited"),
            503 => Fault(503, "provider_unavailable"),
            408 | 504 => TIMEOUT,
            400 | 413 | 422 => CONTRACT,
            401 | 403 => CONFIG,
            508 if relay => crate::peer::LOOP,
            // Only a configured ZATO peer can distinguish these two 502s.
            // Recreate a known local code. Never reflect the header itself.
            502 if relay => match single(headers, CLASS) {
                Ok(Some(code)) if code == CONTRACT.1 => CONTRACT,
                Ok(Some(code)) if code == CONFIG.1 => CONFIG,
                _ => UPSTREAM,
            },
            _ => UPSTREAM,
        };
        let retry_after = if matches!(status, 429 | 503) {
            single(headers, "retry-after")
                .ok()
                .flatten()
                .filter(|s| s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse().ok())
                .filter(|n| (1..=3600).contains(n))
        } else {
            None
        };
        Self {
            fault,
            status,
            retry_after,
        }
    }

    pub fn health_status(self) -> u16 {
        // A relay's HTTP 502 must have the same effect as the original error.
        // Unexpected success statuses must never clear a failure counter.
        match self.fault {
            Fault(_, code) if code == CONFIG.1 => 401,
            Fault(_, code) if code == CONTRACT.1 => 400,
            Fault(504, _) => 504,
            _ if self.status < 300 => 502,
            _ => self.status,
        }
    }
}

pub fn no_replay(response: &mut Response) {
    // A provider can already have billed this POST. Override SDK status retries.
    response
        .headers_mut()
        .insert("x-should-retry", HeaderValue::from_static("false"));
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let mut response = self.fault.into_response();
        no_replay(&mut response);
        if let Some(seconds) = self.retry_after {
            response.headers_mut().insert("retry-after", seconds.into());
        }
        if self.fault.1 == CONTRACT.1 || self.fault.1 == CONFIG.1 {
            response
                .headers_mut()
                .insert(CLASS, HeaderValue::from_static(self.fault.1));
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_are_single_bounded_decimal_seconds() {
        let mut h = HeaderMap::new();
        for bad in [
            "0", "3601", "123456", "-1", "+1", "1.5", "1, 2", "later", "",
        ] {
            h.insert("retry-after", bad.parse().unwrap());
            assert_eq!(Rejection::classify(429, &h, false).retry_after, None);
        }
        h.insert("retry-after", "3600".parse().unwrap());
        assert_eq!(Rejection::classify(503, &h, false).retry_after, Some(3600));
        assert_eq!(Rejection::classify(500, &h, false).retry_after, None);
        h.append("retry-after", "1".parse().unwrap());
        assert_eq!(Rejection::classify(429, &h, true).retry_after, None);
    }

    #[test]
    fn only_a_peer_can_signal_a_known_class_or_a_loop() {
        let mut h = HeaderMap::new();
        h.insert(CLASS, HeaderValue::from_static(CONFIG.1));
        assert_eq!(Rejection::classify(502, &h, false).fault.1, UPSTREAM.1);
        assert_eq!(Rejection::classify(502, &h, true).fault.1, CONFIG.1);
        assert_eq!(Rejection::classify(508, &h, false).fault.0, 502);
        assert_eq!(Rejection::classify(508, &h, true).fault.0, 508);
        h.append(CLASS, HeaderValue::from_static(CONFIG.1));
        assert_eq!(Rejection::classify(502, &h, true).fault.1, UPSTREAM.1);
        h.insert(CLASS, HeaderValue::from_static("untrusted"));
        assert_eq!(Rejection::classify(502, &h, true).fault.1, UPSTREAM.1);
    }
}
