//! The operator's network allowlist is separate from the file bundle. A config
//! upload cannot authorize a destination, trust root or credential on its own.
use reqwest::{Client, Method, RequestBuilder, Url, header::HeaderValue};
use serde::Deserialize;
use std::{
    collections::HashMap,
    env, fs,
    io::Read,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};
use zato::registry::{Bundle, Deployment};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    deployment: String,
    origin: String,
    ip: IpAddr,
    ca_file: Option<PathBuf>,
    bearer_file: Option<PathBuf>,
    external_provider: Option<String>,
    tunnel_port: Option<u16>,
    unix_socket: Option<PathBuf>,
    tailnet_interface: Option<String>,
    #[serde(default)]
    allow_loopback_bearer: bool,
}

pub struct Origins(Vec<Pin>);
pub struct Upstream {
    client: Client,
    origin: String,
    pub peer: SocketAddr,
    bearer: Option<HeaderValue>,
}

fn read_file(path: &Path) -> Result<Vec<u8>, &'static str> {
    let bad = "cannot read trusted transport file";
    if !path.is_absolute() || !path.symlink_metadata().map_err(|_| bad)?.is_file() {
        return Err(bad);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|_| bad)?
        .take(65537)
        .read_to_end(&mut bytes)
        .map_err(|_| bad)?;
    if bytes.is_empty() || bytes.len() > 65536 {
        return Err(bad);
    }
    Ok(bytes)
}

#[cfg(unix)]
fn check_socket(path: &Path, origins: &Path) -> Result<(), &'static str> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::Component;

    let bad = "expected private launcher socket";
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|c| c == Component::ParentDir)
        || path.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(bad);
    }
    let owner = origins.symlink_metadata().map_err(|_| bad)?.uid();
    let dir = path
        .parent()
        .ok_or(bad)?
        .symlink_metadata()
        .map_err(|_| bad)?;
    if !dir.is_dir() || dir.mode() & 0o777 != 0o700 || dir.uid() != owner {
        return Err(bad);
    }
    // The launcher may be reconnecting its tunnel while the gateway starts.
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_socket() && meta.uid() == owner => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(bad),
    }
}

impl Origins {
    pub fn load() -> Result<Self, &'static str> {
        let Some(path) = env::var_os("ZATO_ORIGINS") else {
            return Ok(Self(vec![]));
        };
        let pins: Vec<Pin> = serde_json::from_slice(&read_file(Path::new(&path))?)
            .map_err(|_| "invalid ZATO_ORIGINS file")?;
        for (i, pin) in pins.iter().enumerate() {
            #[cfg(unix)]
            if let Some(socket) = &pin.unix_socket {
                check_socket(socket, Path::new(&path))?;
            }
            if pins[..i]
                .iter()
                .any(|other| other.deployment == pin.deployment)
            {
                return Err("duplicate deployment pin");
            }
        }
        Ok(Self(pins))
    }

    pub fn compile(&self, bundle: &Bundle) -> Result<HashMap<String, Upstream>, &'static str> {
        let mut endpoints = HashMap::new();
        for d in &bundle.registry.deployments {
            if !d.enabled || !d.offerings.iter().any(|o| o.approved) {
                continue;
            }
            let provider = bundle
                .registry
                .provider(&d.provider)
                .ok_or("provider missing")?;
            if bundle.apps[&d.app].management.mode != "external" {
                return Err("unsupported app management");
            }
            let pin = self.0.iter().find(|p| p.deployment == d.id);
            let external = provider.data_policy == "external";
            // Privacy is asserted independently by the operator. Even a local
            // tunnel must not let an external origin compile as a private app.
            let expected = external.then_some(d.provider.as_str());
            if pin.and_then(|p| p.external_provider.as_deref()) != expected
                || external == provider.processing_chain_private
                || external && d.auth.mode != "file"
                || pin.is_some_and(|p| p.unix_socket.is_some()) && provider.data_policy != "private"
            {
                return Err("provider network policy mismatch");
            }
            endpoints.insert(d.id.clone(), Upstream::new(d, pin)?);
        }
        Ok(endpoints)
    }
}

pub(crate) fn tailnet(ip: IpAddr) -> bool {
    matches!(ip,IpAddr::V4(v) if u32::from(v)>>22 == u32::from_be_bytes([100,64,0,0])>>22)
}

fn allowed(ip: IpAddr) -> bool {
    ip.is_loopback()
        || tailnet(ip)
        || match ip {
            IpAddr::V4(v) => v.is_private(),
            IpAddr::V6(v) => v.is_unique_local(),
        }
}

fn public_v4(ip: IpAddr) -> bool {
    let IpAddr::V4(v) = ip else { return false };
    !allowed(ip)
        && !v.is_link_local()
        && !v.is_documentation()
        && !matches!(
            v.octets(),
            [0 | 224..=255, ..] | [192, 0, 0, _] | [198, 18 | 19, _, _]
        )
}

impl Upstream {
    fn new(d: &Deployment, pin: Option<&Pin>) -> Result<Self, &'static str> {
        let bad = "unapproved origin: use literal loopback or an exact operator pin";
        let origin = d.base_url.trim_end_matches('/');
        let url = Url::parse(origin).map_err(|_| bad)?;
        let port = url.port_or_known_default().ok_or(bad)?;
        let host = url.host_str().ok_or(bad)?;
        let literal = host.trim_matches(['[', ']']).parse::<IpAddr>().ok();
        let tls = url.scheme() == "https";
        // Require canonical spelling. This rules out userinfo, path normalization,
        // legacy decimal/hex IPv4 forms and case-dependent pin matching.
        let canonical = url.origin().ascii_serialization();
        if (origin != canonical && origin != format!("{canonical}:{port}"))
            || !matches!(url.scheme(), "http" | "https")
            || port == 0
        {
            return Err(bad);
        }
        let external = pin.is_some_and(|p| p.external_provider.is_some());
        let socket = pin.and_then(|p| p.unix_socket.as_deref());
        let mut connect_port = port;
        let ip = match pin {
            Some(p) if p.origin == origin && external && tls && literal.is_none() => {
                match p.tunnel_port {
                    Some(t) if p.ip.is_loopback() && t > 0 && url.port().is_none() => {
                        connect_port = t
                    }
                    None if public_v4(p.ip) || p.ip.is_loopback() && p.ca_file.is_some() => {}
                    _ => return Err(bad),
                }
                p.ip
            }
            Some(p)
                if !external
                    && p.tunnel_port.is_none()
                    && p.origin == origin
                    && allowed(p.ip)
                    && literal.is_none_or(|v| v == p.ip) =>
            {
                p.ip
            }
            None if origin
                .strip_prefix("http://")
                .and_then(|v| v.parse::<SocketAddr>().ok())
                .is_some_and(|s| s.ip().is_loopback()) =>
            {
                literal.ok_or(bad)?
            }
            _ => return Err(bad),
        };
        if !(tls || ip.is_loopback() || tailnet(ip)) {
            return Err(bad);
        }
        let vpn = pin.and_then(|p| p.tailnet_interface.as_deref());
        if socket.is_some() {
            // The authority is a Host header only. Never resolve it or bind
            // a durable job owner to a synthetic TCP peer.
            if tls
                || external
                || !ip.is_loopback()
                || !host.ends_with(".invalid")
                || host.split('.').any(str::is_empty)
                || pin.is_some_and(|p| p.ca_file.is_some())
                || d.offerings
                    .iter()
                    .any(|o| o.features.iter().any(|f| f == "durable_jobs"))
            {
                return Err(bad);
            }
        } else if !tls
            && (literal.is_none() && vpn.is_none() || pin.is_some_and(|p| p.ca_file.is_some()))
        {
            return Err(bad);
        }
        let mut client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .read_timeout(Duration::from_secs(120));
        // CGNAT space alone does not establish a trusted route. Bind every
        // connection (including reconnects) to the operator's VPN interface.
        if let Some(name) = vpn {
            if tls
                || external
                || socket.is_some()
                || !tailnet(ip)
                || name.is_empty()
                || name.len() > 15
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                return Err(bad);
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                client = client.interface(name);
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            return Err("tailnet interface binding unsupported on this platform");
        }
        match socket {
            #[cfg(unix)]
            Some(path) => {
                client = client.unix_socket(path);
            }
            #[cfg(not(unix))]
            Some(_) => return Err("Unix sockets unsupported on this platform"),
            None if literal.is_none() => {
                client = client.resolve(host, SocketAddr::new(ip, connect_port));
            }
            None => {}
        }
        if let Some(path) = pin.and_then(|p| p.ca_file.as_ref()) {
            let root = reqwest::Certificate::from_pem(&read_file(path)?)
                .map_err(|_| "invalid trust root")?;
            client = client
                .tls_built_in_root_certs(false)
                .add_root_certificate(root);
        }
        // The operator must explicitly trust the local listener. Never extend
        // this exception to a DNS name, an external provider or a socket proxy.
        let local = pin.is_some_and(|p| p.allow_loopback_bearer);
        if local
            && (tls
                || external
                || socket.is_some()
                || !ip.is_loopback()
                || literal != Some(ip)
                || d.auth.mode != "file"
                || !origin.ends_with(&format!(":{port}")))
        {
            return Err(bad);
        }
        let portable = local
            || external
            || vpn.is_some()
            || ip.is_loopback() && pin.is_some_and(|p| p.ca_file.is_some());
        let bearer = match (
            d.auth.mode.as_str(),
            pin.and_then(|p| p.bearer_file.as_ref()),
        ) {
            ("none", None) => None,
            ("file", Some(path))
                if (tls || vpn.is_some() || local)
                    && d.auth
                        .reference
                        .as_deref()
                        .and_then(|s| s.strip_prefix("file:"))
                        .is_some_and(|id| {
                            path.to_str() == Some(id)
                                || portable
                                    && id.strip_prefix("/run/secrets/").is_some_and(|name| {
                                        path.file_name().and_then(|n| n.to_str()) == Some(name)
                                    })
                        }) =>
            {
                let bad = "invalid upstream bearer";
                let raw = read_file(path)?;
                let token = std::str::from_utf8(&raw)
                    .map_err(|_| bad)?
                    .trim_end_matches(['\r', '\n']);
                if token.is_empty()
                    || token.len() > 4096
                    || !token.bytes().all(|b| b.is_ascii_graphic())
                {
                    return Err(bad);
                }
                let mut value =
                    HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| bad)?;
                value.set_sensitive(true);
                Some(value)
            }
            _ => {
                return Err(
                    "upstream credential requires matching HTTPS, trusted loopback or interface-bound tailnet pin",
                );
            }
        };
        Ok(Self {
            client: client
                .build()
                .map_err(|_| "cannot build upstream transport")?,
            origin: origin.into(),
            peer: SocketAddr::new(ip, connect_port),
            bearer,
        })
    }

    pub fn job_credential_tag(&self, store: &zato::auth::Store) -> Option<[u8; 32]> {
        self.bearer
            .as_ref()
            .map(|value| store.job_credential_tag(value.as_bytes()))
    }

    pub fn inference(
        &self,
        method: Method,
        path: &str,
        request_id: uuid::Uuid,
        client_ip: IpAddr,
    ) -> RequestBuilder {
        self.request(method, path)
            .header("x-request-id", request_id.to_string())
            .header(crate::forwarded::XFF, client_ip.to_string())
    }

    pub fn request(&self, method: Method, path: &str) -> RequestBuilder {
        // Only validated app bindings or validated owner-scoped resource IDs.
        let request = self
            .client
            .request(method, format!("{}{path}", self.origin));
        match &self.bearer {
            Some(v) => request.header(reqwest::header::AUTHORIZATION, v.clone()),
            None => request,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_bearer_requires_explicit_private_literal_and_exact_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("embed");
        fs::write(&file, "fixture-only").unwrap();
        let origin = "http://127.0.0.1:31377";
        let mut d: Deployment = serde_json::from_value(serde_json::json!({
            "id":"embed","provider":"private","app":"test","base_url":origin,
            "auth":{"mode":"file","ref":"file:/run/secrets/embed"},
            "enabled":true,"capacity_group":"embed","offerings":[]
        }))
        .unwrap();
        let mut pin: Pin = serde_json::from_value(serde_json::json!({
            "deployment":"embed","origin":origin,"ip":"127.0.0.1","bearer_file":file
        }))
        .unwrap();
        assert!(Upstream::new(&d, None).is_err());
        assert!(Upstream::new(&d, Some(&pin)).is_err());
        pin.allow_loopback_bearer = true;
        assert!(Upstream::new(&d, Some(&pin)).unwrap().bearer.is_some());
        pin.external_provider = Some("private".into());
        assert!(Upstream::new(&d, Some(&pin)).is_err());
        pin.external_provider = None;
        d.auth.reference = Some("file:/run/secrets/other".into());
        assert!(Upstream::new(&d, Some(&pin)).is_err());
        d.auth.reference = Some("file:/run/secrets/embed".into());
        for (host, ip) in [
            ("localhost:31377", "127.0.0.1"),
            ("127.0.0.1", "127.0.0.1"),
            ("100.96.42.126:31377", "100.96.42.126"),
        ] {
            pin.ip = ip.parse().unwrap();
            pin.origin = format!("http://{host}");
            d.base_url.clone_from(&pin.origin);
            assert!(Upstream::new(&d, Some(&pin)).is_err());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn http_bearer_requires_interface_and_exact_tailnet_pin() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("audio");
        fs::write(&file, "test-only").unwrap();
        let origin = "http://audio.example";
        let d: Deployment = serde_json::from_value(serde_json::json!({
            "id":"audio","provider":"private","app":"speech","base_url":origin,
            "auth":{"mode":"file","ref":"file:/run/secrets/audio"},
            "enabled":true,"capacity_group":"audio","offerings":[]
        }))
        .unwrap();
        let mut pin: Pin = serde_json::from_value(serde_json::json!({
            "deployment":"audio","origin":origin,"ip":"100.96.42.126","bearer_file":file,
            "tailnet_interface":"tailscale0"
        }))
        .unwrap();
        let allowed = |p: &Pin| Upstream::new(&d, Some(p)).is_ok();
        assert!(allowed(&pin));
        for ip in ["127.0.0.1", "192.168.0.1", "100.128.0.1"] {
            pin.ip = ip.parse().unwrap();
            assert!(!allowed(&pin));
        }
        pin.ip = "100.96.42.126".parse().unwrap();
        for name in [None, Some(""), Some("vpn\0bad")] {
            pin.tailnet_interface = name.map(str::to_owned);
            assert!(!allowed(&pin));
        }
        pin.tailnet_interface = Some("utun4".into());
        pin.origin.push_str(":81");
        assert!(!allowed(&pin));
        pin.origin = origin.into();
        let other = dir.path().join("other");
        fs::write(&other, "test-only").unwrap();
        pin.bearer_file = Some(other);
        assert!(!allowed(&pin));
    }

    #[test]
    fn address_classes() {
        assert!(public_v4("91.210.169.63".parse().unwrap()));
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "100.96.42.121",
            "224.0.0.1",
            "198.18.0.1",
        ] {
            assert!(!public_v4(ip.parse().unwrap()))
        }
        for ip in ["100.64.0.0", "100.127.255.255"] {
            assert!(tailnet(ip.parse().unwrap()))
        }
        for ip in ["100.63.255.255", "100.128.0.0"] {
            let ip = ip.parse().unwrap();
            assert!(!allowed(ip) && public_v4(ip));
        }
        for ip in [
            "169.254.169.254",
            "0.0.0.0",
            "::",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!allowed(ip.parse().unwrap()));
            assert!(!public_v4(ip.parse().unwrap()));
        }
    }
}
