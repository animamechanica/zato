//! The operator's network allowlist is separate from the file bundle. A config
//! upload cannot authorize a destination, trust root or credential on its own.
mod dial;
pub(crate) use dial::send;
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

#[derive(Deserialize, serde::Serialize)]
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
    #[serde(default)]
    gateway: Option<String>,
}

pub struct Origins(Vec<Pin>);
#[derive(Clone)]
pub struct Upstream {
    pub gateway: Option<String>,
    pub can_set_key: bool,
    pub external: bool,
    pub credential_scope: String,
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
            let up = Upstream::new(d, pin)?;
            if d.offerings
                .iter()
                .any(|o| o.relay.is_some() != up.gateway.is_some())
                || up.gateway.as_ref().is_some_and(|s| {
                    uuid::Uuid::parse_str(s).is_err()
                        || !d.app.starts_with("linked-")
                        || !up.has_key()
                })
            {
                return Err("invalid peer binding");
            }
            endpoints.insert(d.id.clone(), up);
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
        // A private gateway can relay to an external provider. Its transport
        // is private, but the whole route must require external consent.
        let public_origin = external && !pin.is_some_and(|p| p.gateway.is_some() && allowed(p.ip));
        let socket = pin.and_then(|p| p.unix_socket.as_deref());
        let mut connect_port = port;
        let ip = match pin {
            Some(p) if p.origin == origin && public_origin && tls && literal.is_none() => {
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
                if !public_origin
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
            .connector_layer(tower::layer::layer_fn(dial::Measured))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .read_timeout(Duration::from_secs(
                if d.offerings
                    .iter()
                    .any(|o| matches!(o.operation.as_str(), "audio.transcribe" | "audio.diarize"))
                {
                    2100
                } else {
                    120
                },
            ));
        // CGNAT space alone does not establish a trusted route. Bind every
        // connection (including reconnects) to the operator's VPN interface.
        if let Some(name) = vpn {
            if tls
                || public_origin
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
                || public_origin
                || socket.is_some()
                || !ip.is_loopback()
                || literal != Some(ip)
                || d.auth.mode != "file"
                || !origin.ends_with(&format!(":{port}")))
        {
            return Err(bad);
        }
        let portable = local
            || tls && d.app.starts_with("linked-")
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
        let gateway = pin.and_then(|p| p.gateway.clone());
        let scope = serde_json::to_vec(&(
            &d.id,
            &d.provider,
            &d.app,
            &d.auth.mode,
            &d.auth.reference,
            origin,
            ip,
            connect_port,
            vpn,
            external,
            &gateway,
            pin.and_then(|p| p.ca_file.as_ref()),
        ))
        .map_err(|_| bad)?;
        Ok(Self {
            gateway,
            external,
            can_set_key: socket.is_none()
                && (tls || vpn.is_some() || ip.is_loopback() && literal == Some(ip))
                && !d
                    .offerings
                    .iter()
                    .any(|o| o.features.iter().any(|f| f == "durable_jobs")),
            credential_scope: zato::hex(&hmac_sha256::Hash::hash(&scope)),
            client: client
                .build()
                .map_err(|_| "cannot build upstream transport")?,
            origin: origin.into(),
            peer: SocketAddr::new(ip, connect_port),
            bearer,
        })
    }

    pub fn has_key(&self) -> bool {
        self.bearer.is_some()
    }

    pub fn with_key(&self, key: &str) -> Result<Self, &'static str> {
        if !self.can_set_key
            || key.is_empty()
            || key.len() > 4096
            || !key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(BAD_CARD);
        }
        let mut next = self.clone();
        let mut value = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| BAD_CARD)?;
        value.set_sensitive(true);
        next.bearer = Some(value);
        Ok(next)
    }

    pub fn restore_key(
        &mut self,
        store: &zato::auth::Store,
        state: &zato::auth::Activation,
    ) -> Result<(), &'static str> {
        if let Some(name) = state.credentials.get(&self.credential_scope) {
            let id = uuid::Uuid::parse_str(name).map_err(|_| BAD_CARD)?;
            let raw = read_file(&node_dir(store)?.join(format!("key-{id}")))?;
            *self = self.with_key(std::str::from_utf8(&raw).map_err(|_| BAD_CARD)?)?;
        }
        Ok(())
    }

    pub fn routed(
        &self,
        path: &str,
        here: uuid::Uuid,
        hops: &[uuid::Uuid],
        offer: &zato::registry::Offer,
    ) -> Result<RequestBuilder, crate::http::Fault> {
        let method = if offer.operation == "audio.realtime" {
            Method::GET
        } else {
            Method::POST
        };
        let mut request = self.request(method, path);
        if let Some(id) = &self.gateway {
            let relay = offer.relay.as_ref().ok_or(crate::http::INVALID)?;
            request = request
                .header(crate::peer::PATH, crate::peer::outgoing(hops, here, id)?)
                .header(crate::peer::TARGET, id)
                .header("x-zato-deployment", &relay.deployment);
            if !self.external {
                request = request.header("x-zato-policy", "private-only");
            }
            if let Some(fp) = &offer.output_fingerprint {
                request = request.header("x-zato-output-fingerprint", fp);
            }
        }
        Ok(request)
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
        assert!(public_v4("8.8.8.8".parse().unwrap()));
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

// A bundle can reference a previously approved connection, never choose
// a secret path, a trust root, a redirect or a new address for that key.
#[derive(Deserialize, serde::Serialize)]
struct Managed {
    pin: Pin,
    // Older connections always used the deployment ID as their provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    window: Option<crate::sharing::Window>,
}
const BAD_CARD: &str = "invalid operator connection";

impl Origins {
    pub fn managed(
        &mut self,
        store: &zato::auth::Store,
        bundle: &Bundle,
        rules: &mut crate::sharing::Sharing,
    ) -> Result<(), &'static str> {
        for d in &bundle.registry.deployments {
            let Some(tag) = d.app.strip_prefix("linked-") else {
                continue;
            };
            if tag.len() != 32 || !tag.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(BAD_CARD);
            }
            let base = store.node_path();
            let dir = base.join(&d.app);
            for folder in [&base, &dir] {
                if !folder.symlink_metadata().map_err(|_| BAD_CARD)?.is_dir() {
                    return Err(BAD_CARD);
                }
            }
            let mut record: Managed = serde_json::from_slice(&read_file(
                &dir.canonicalize()
                    .map_err(|_| BAD_CARD)?
                    .join("connection.json"),
            )?)
            .map_err(|_| BAD_CARD)?;
            if record.pin.deployment != d.id
                || d.provider != record.provider.as_deref().unwrap_or(&d.id)
                || self.0.iter().any(|p| p.deployment == d.id)
            {
                return Err(BAD_CARD);
            }
            if record.pin.bearer_file.is_some() {
                record.pin.bearer_file =
                    Some(dir.canonicalize().map_err(|_| BAD_CARD)?.join("key"));
            }
            if let Some(window) = record.window
                && (!window.valid() || rules.windows.insert(d.id.clone(), window).is_some())
            {
                return Err(BAD_CARD);
            }
            self.0.push(record.pin);
        }
        Ok(())
    }
}

pub struct Draft {
    pub target: Upstream,
    temp: tempfile::TempDir,
    dest: PathBuf,
    record: Managed,
}
impl Draft {
    pub fn persist(self) -> Result<(), &'static str> {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new_in(self.temp.path()).map_err(|_| BAD_CARD)?;
        let mut record = self.record;
        record.pin.gateway = self.target.gateway;
        file.write_all(&serde_json::to_vec(&record).map_err(|_| BAD_CARD)?)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| BAD_CARD)?;
        file.persist_noclobber(self.temp.path().join("connection.json"))
            .map_err(|_| BAD_CARD)?;
        fs::rename(self.temp.path(), self.dest).map_err(|_| BAD_CARD)
    }
    pub fn open(
        store: &zato::auth::Store,
        d: &Deployment,
        key: &str,
        external: bool,
        gateway: bool,
        window: Option<crate::sharing::Window>,
    ) -> Result<Self, &'static str> {
        use std::net::ToSocketAddrs;
        let origin = d.base_url.clone();
        let url = Url::parse(&origin).map_err(|_| BAD_CARD)?;
        let host = url.host_str().ok_or(BAD_CARD)?;
        let canonical = url.origin().ascii_serialization();
        let port = url.port_or_known_default().ok_or(BAD_CARD)?;
        if (origin != canonical && origin != format!("{canonical}:{port}"))
            || !matches!(url.scheme(), "http" | "https")
            || Origins::load()?.0.iter().any(|p| p.deployment == d.id)
        {
            return Err(BAD_CARD);
        }
        let ip = (host, port)
            .to_socket_addrs()
            .map_err(|_| BAD_CARD)?
            .map(|s| s.ip())
            .find(|ip| {
                if external {
                    public_v4(*ip) || gateway && allowed(*ip)
                } else {
                    allowed(*ip)
                }
            })
            .ok_or(BAD_CARD)?;
        let root = node_dir(store)?;
        let temp = tempfile::Builder::new()
            .prefix("probe-")
            .tempdir_in(&root)
            .map_err(|_| BAD_CARD)?;
        let write = |name: &str, bytes: &[u8]| -> Result<(), &'static str> {
            use std::io::Write;
            let mut file = fs::OpenOptions::new();
            file.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                file.mode(0o600);
            }
            let mut f = file.open(temp.path().join(name)).map_err(|_| BAD_CARD)?;
            f.write_all(bytes)
                .and_then(|_| f.sync_all())
                .map_err(|_| BAD_CARD)
        };
        if !key.is_empty() {
            write("key", key.as_bytes())?
        }
        let pin = Pin {
            gateway: gateway.then(String::new),
            deployment: d.id.clone(),
            origin,
            ip,
            ca_file: None,
            bearer_file: (!key.is_empty()).then(|| temp.path().join("key")),
            external_provider: external.then(|| d.provider.clone()),
            tunnel_port: None,
            unix_socket: None,
            tailnet_interface: (tailnet(ip) && url.scheme() == "http")
                .then(|| "tailscale0".to_string()),
            allow_loopback_bearer: !key.is_empty() && ip.is_loopback() && url.scheme() == "http",
        };
        let target = Upstream::new(d, Some(&pin))?;
        let mut pin = pin;
        if pin.bearer_file.is_some() {
            pin.bearer_file = Some("key".into());
        }
        Ok(Self {
            record: Managed {
                pin,
                provider: (d.provider != d.id).then(|| d.provider.clone()),
                window,
            },
            target,
            temp,
            dest: root.join(&d.app),
        })
    }
}

fn node_dir(store: &zato::auth::Store) -> Result<PathBuf, &'static str> {
    let root = store.node_path();
    if !root.exists() {
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.create(&root).map_err(|_| BAD_CARD)?;
    }
    if !root.symlink_metadata().map_err(|_| BAD_CARD)?.is_dir() {
        return Err(BAD_CARD);
    }
    let root = root.canonicalize().map_err(|_| BAD_CARD)?;
    Ok(root)
}

pub fn save_key(store: &zato::auth::Store, key: &str) -> Result<tempfile::TempPath, &'static str> {
    use std::io::Write;
    let dir = node_dir(store)?;
    let path = dir.join(format!("key-{}", uuid::Uuid::new_v4()));
    let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|_| BAD_CARD)?;
    file.write_all(key.as_bytes())
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| BAD_CARD)?;
    file.persist_noclobber(&path).map_err(|_| BAD_CARD)?;
    let tmp = tempfile::TempPath::try_from_path(path).map_err(|_| BAD_CARD)?;
    fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| BAD_CARD)?;
    Ok(tmp)
}
