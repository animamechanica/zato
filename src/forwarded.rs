//! Derive a single client IP. Never copy a caller's raw forwarding headers.
use axum::http::HeaderMap;
use ipnet::IpNet;
use std::{
    env,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

pub const XFF: &str = "x-forwarded-for";

#[derive(Clone)]
pub struct TrustedProxies(Arc<[IpNet]>);

impl TrustedProxies {
    pub fn load() -> Result<Self, &'static str> {
        match env::var("ZATO_TRUSTED_PROXIES") {
            Ok(raw) => Self::parse(&raw),
            Err(env::VarError::NotPresent) => Self::parse(""),
            Err(_) => Err("invalid ZATO_TRUSTED_PROXIES"),
        }
    }

    fn parse(raw: &str) -> Result<Self, &'static str> {
        let mut nets = Vec::new();
        if !raw.trim().is_empty() {
            for item in raw.split(',').map(str::trim) {
                let net = item
                    .parse::<IpNet>()
                    .or_else(|_| item.parse::<IpAddr>().map(IpNet::from))
                    .map_err(|_| "invalid IP or CIDR in ZATO_TRUSTED_PROXIES")?;
                if net.addr() != net.network() || net.prefix_len() == 0 {
                    return Err("expected a specific network in ZATO_TRUSTED_PROXIES");
                }
                nets.push(net);
            }
        }
        Ok(Self(nets.into()))
    }

    pub fn client(&self, peer: SocketAddr, headers: &HeaderMap) -> Option<IpAddr> {
        let mut current = peer.ip().to_canonical();
        // Each trusted hop vouches only for the address immediately to its
        // left. Ignore any earlier fields, even if supplied on a separate line.
        for value in headers.get_all(XFF).iter().rev() {
            for raw in value.as_bytes().rsplit(|b| *b == b',') {
                if !self.0.iter().any(|net| net.contains(&current)) {
                    return Some(current);
                }
                let ip = std::str::from_utf8(raw.trim_ascii()).ok()?;
                current = ip.parse::<IpAddr>().ok()?.to_canonical();
            }
        }
        Some(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_trusted_hops_can_delegate() {
        let proxy = TrustedProxies::parse("127.0.0.1, 10.1.0.0/16,2001:db8:1::/48").unwrap();
        let mut headers = HeaderMap::new();
        let peer = "127.0.0.1:8080".parse().unwrap();
        assert_eq!(proxy.client(peer, &headers), Some(peer.ip()));
        headers.append(XFF, "forged, 203.0.113.8".parse().unwrap());
        headers.append(XFF, "2001:db8:1::7, 10.1.0.8".parse().unwrap());
        assert_eq!(
            proxy.client(peer, &headers).unwrap().to_string(),
            "203.0.113.8"
        );
        let direct = TrustedProxies::parse("").unwrap();
        assert_eq!(direct.client(peer, &headers), Some(peer.ip()));
        headers.insert(XFF, "2001:db8::3, 10.1.0.9".parse().unwrap());
        assert_eq!(
            proxy.client(peer, &headers).unwrap().to_string(),
            "2001:db8::3"
        );
        headers.insert(XFF, "192.0.2.1, unknown".parse().unwrap());
        assert_eq!(proxy.client(peer, &headers), None);
        for bad in ["127.0.0.1,", "hostname", "10.1.0.1/8", "0.0.0.0/0", "::/0"] {
            assert!(TrustedProxies::parse(bad).is_err());
        }
    }
}
