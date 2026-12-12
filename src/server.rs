//! The router captures one immutable revision per request. Old streams keep
//! their permits through hot swaps, including permits for a shared GPU.
use crate::{
    admin,
    health::Probe,
    http::{self, Fault, INVALID, UNAVAILABLE},
    transport::{Origins, Upstream},
};
use serde_json::json;
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, Weak},
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore};
use zato::{
    auth::{Identity, Store},
    registry::Bundle,
    selection::{self, Candidate, Observations, Policy, Request},
    usage::Recent,
};

pub type Shared = Arc<Server>;

#[derive(Clone)]
pub struct Runtime {
    current: Arc<RwLock<Shared>>,
    pub root: Arc<PathBuf>,
    writer: Arc<tokio::sync::Mutex<()>>,
}

impl axum::extract::FromRef<Runtime> for Shared {
    fn from_ref(r: &Runtime) -> Self {
        r.current.read().unwrap().clone()
    }
}

pub struct Prepared {
    pub bundle: Arc<Bundle>,
    upstreams: Arc<HashMap<String, Upstream>>,
}

pub struct Server {
    pub bundle: Arc<Bundle>,
    pub store: Store,
    pub revision: i64,
    pub recent: Recent,
    pub upstreams: Arc<HashMap<String, Upstream>>,
    pub global: Arc<Semaphore>,
    pub drained: Vec<String>,
    pub data_port: u16,
    live: Arc<Mutex<Live>>,
}

#[derive(Default)]
struct Live {
    revision: i64,
    keys: HashMap<String, usize>,
    offers: HashMap<String, usize>,
    groups: HashMap<String, usize>,
    probes: HashMap<String, Probe>,
}

enum Scope {
    Key(String),
    Offer(String, String),
}
pub struct Permit(Shared, Scope);

fn release(counts: &mut HashMap<String, usize>, id: &str) {
    let n = counts.get_mut(id).unwrap();
    *n -= 1;
    if *n == 0 {
        counts.remove(id);
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut live = self.0.live.lock().unwrap();
        match &self.1 {
            Scope::Key(id) => release(&mut live.keys, id),
            Scope::Offer(id, group) => {
                release(&mut live.offers, id);
                release(&mut live.groups, group);
            }
        }
    }
}

impl Server {
    fn observations(&self, live: &Live) -> Observations {
        let mut states: HashMap<_, _> = live
            .probes
            .iter()
            .map(|(id, p)| (id.clone(), p.state().to_owned()))
            .collect();
        for id in &self.drained {
            states.insert(id.clone(), "draining".into());
        }
        Observations {
            states,
            inflight: live.offers.clone(),
            groups: live.groups.clone(),
        }
    }

    pub fn snapshot(&self) -> Observations {
        self.observations(&self.live.lock().unwrap())
    }

    pub fn probe_age(&self, id: &str) -> Option<u64> {
        self.live.lock().unwrap().probes.get(id)?.age()
    }

    pub fn ready(&self, id: &str) -> bool {
        let live = self.live.lock().unwrap();
        self.revision == live.revision
            && !self.drained.iter().any(|d| d == id)
            && live.probes.get(id).is_some_and(|p| p.state() == "ready")
    }

    pub fn response(&self, id: &str, status: u16) {
        let mut live = self.live.lock().unwrap();
        if self.revision == live.revision
            && let Some(p) = live.probes.get_mut(id)
        {
            p.response(status);
        }
    }

    pub fn admit(self: &Shared, identity: &Identity) -> Result<Permit, Fault> {
        let mut live = self.live.lock().unwrap();
        let count = live.keys.entry(identity.key_id.clone()).or_default();
        if *count >= identity.policy.max_inflight {
            return Err(Fault(429, "key_limit"));
        }
        *count += 1;
        Ok(Permit(self.clone(), Scope::Key(identity.key_id.clone())))
    }

    pub fn reserve<'a>(
        self: &'a Shared,
        q: &Request,
        p: &Policy,
        skip: Option<&str>,
    ) -> Result<(Candidate<'a>, Permit), Fault> {
        let mut live = self.live.lock().unwrap();
        if self.revision != live.revision {
            return Err(UNAVAILABLE);
        }
        let plan = selection::select(
            &self.bundle.registry,
            q,
            p,
            &self.observations(&live),
            false,
        )
        .map_err(http::policy_error)?;
        let Some(target) = plan
            .candidates
            .into_iter()
            .find(|c| Some(c.deployment.id.as_str()) != skip)
        else {
            if skip.is_some() {
                return Err(http::UPSTREAM);
            }
            if plan.rejected.iter().any(|r| r.reason == "input_size") {
                return Err(http::TOO_LARGE);
            }
            if plan
                .rejected
                .iter()
                .any(|r| matches!(r.reason, "parameters" | "parameter_value" | "features"))
            {
                return Err(INVALID);
            }
            return Err(UNAVAILABLE);
        };
        let id = target.offer.id.clone();
        let group = target.deployment.capacity_group.clone();
        *live.offers.entry(id.clone()).or_default() += 1;
        *live.groups.entry(group.clone()).or_default() += 1;
        Ok((target, Permit(self.clone(), Scope::Offer(id, group))))
    }

    fn monitor(self: &Shared) {
        for (index, d) in self.bundle.registry.deployments.iter().enumerate() {
            if self.upstreams.contains_key(&d.id) {
                tokio::spawn(monitor(Arc::downgrade(self), index));
            }
        }
    }
}

async fn monitor(server: Weak<Server>, index: usize) {
    while let Some(s) = server.upgrade() {
        let d = &s.bundle.registry.deployments[index];
        let path = &s.bundle.apps[&d.app].management.health_path;
        let ok = s.upstreams[&d.id]
            .request(reqwest::Method::GET, path)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success());
        {
            let mut live = s.live.lock().unwrap();
            if live.revision != s.revision {
                return;
            }
            live.probes.entry(d.id.clone()).or_default().observe(ok);
        }
        drop(s);
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

fn prepare(root: &Path, expected: Option<&str>) -> Result<Prepared, String> {
    let staged = root.join("staged");
    let path = match expected {
        Some(id) if staged.join(id).is_dir() => {
            let dir = staged.join(id);
            if staged.is_symlink() || dir.is_symlink() {
                return Err("invalid stage".into());
            }
            dir
        }
        _ => root.to_owned(),
    };
    let bundle = Bundle::load(&path, false)?;
    if expected.is_some_and(|id| id != bundle.digest) {
        return Err("package digest mismatch".into());
    }
    bundle.check_reports(&path)?;
    if bundle.routes.is_empty() || bundle.routes.iter().any(|r| !http::supported(r)) {
        return Err("unsupported route".into());
    }
    let upstreams = Origins::load()?.compile(&bundle)?;
    Ok(Prepared {
        bundle: Arc::new(bundle),
        upstreams: Arc::new(upstreams),
    })
}

pub fn digest_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

impl Runtime {
    pub async fn stage(&self, digest: String) -> Result<Prepared, Fault> {
        if !digest_id(&digest) {
            return Err(INVALID);
        }
        let root = self.root.clone();
        let prepared = tokio::task::spawn_blocking(move || prepare(&root, Some(&digest)))
            .await
            .map_err(|_| UNAVAILABLE)?
            .map_err(|_| Fault(400, "invalid_bundle"))?;
        let store = self.current.read().unwrap().store.clone();
        store.check_spaces(prepared.bundle.clone()).await?;
        Ok(prepared)
    }

    pub async fn publish(
        self,
        operator: String,
        expected: i64,
        change: Change,
    ) -> Result<Shared, Fault> {
        // Publishing must continue after a client disconnects during commit.
        tokio::spawn(async move {
            let _guard = self.writer.lock().await;
            let old = self.current.read().unwrap().clone();
            if old.revision != expected {
                return Err(Fault(412, "revision_conflict"));
            }
            let (next, drained, reason) = match change {
                Change::Activate(id) => (self.stage(id).await?, Vec::new(), None),
                Change::Drain(id, why) => {
                    if !old.upstreams.contains_key(&id) || why.trim().is_empty() || why.len() > 512
                    {
                        return Err(INVALID);
                    }
                    let mut drained = old.drained.clone();
                    if !drained.contains(&id) {
                        drained.push(id.clone());
                    }
                    let prepared = Prepared {
                        bundle: old.bundle.clone(),
                        upstreams: old.upstreams.clone(),
                    };
                    (prepared, drained, Some((id, why)))
                }
            };
            let revision = old
                .store
                .activate(
                    operator,
                    expected,
                    next.bundle.clone(),
                    drained.clone(),
                    reason,
                )
                .await?;
            let s = Arc::new(Server {
                bundle: next.bundle,
                upstreams: next.upstreams,
                revision,
                drained,
                store: old.store.clone(),
                live: old.live.clone(),
                recent: old.recent.clone(),
                data_port: old.data_port,
                global: old.global.clone(),
            });
            {
                let mut holder = self.current.write().unwrap();
                let mut live = s.live.lock().unwrap();
                live.revision = revision;
                if !Arc::ptr_eq(&s.upstreams, &old.upstreams) {
                    live.probes.clear();
                }
                *holder = s.clone();
            }
            s.monitor();
            Ok(s)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
    }
}

pub enum Change {
    Activate(String),
    Drain(String, String),
}

pub async fn serve(
    root: &Path,
    store: Store,
    data_port: u16,
    admin_port: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    let proxies = crate::forwarded::TrustedProxies::load()?;
    let committed = store.committed()?;
    if committed
        .as_ref()
        .is_some_and(|(digest, _)| !digest_id(digest))
    {
        return Err("invalid active digest".into());
    }
    let prepared = prepare(root, committed.as_ref().map(|(digest, _)| digest.as_str()))?;
    let data = TcpListener::bind((Ipv4Addr::LOCALHOST, data_port)).await?;
    let admin = TcpListener::bind((Ipv4Addr::LOCALHOST, admin_port)).await?;
    let revision = store.startup(&prepared.bundle)?;
    let server = Arc::new(Server {
        revision,
        store,
        bundle: prepared.bundle,
        upstreams: prepared.upstreams,
        recent: Default::default(),
        global: Arc::new(Semaphore::new(64)),
        drained: committed.map(|(_, ids)| ids).unwrap_or_default(),
        data_port: data.local_addr()?.port(),
        live: Arc::new(Mutex::new(Live {
            revision,
            ..Default::default()
        })),
    });
    server.monitor();
    let runtime = Runtime {
        current: Arc::new(RwLock::new(server)),
        root: Arc::new(root.into()),
        writer: Arc::new(tokio::sync::Mutex::new(())),
    };
    println!(
        "{}",
        json!({"data":format!("http://{}",data.local_addr()?),
        "admin":format!("http://{}",admin.local_addr()?),"revision":revision})
    );
    let origin = format!("http://{}", admin.local_addr()?);
    tokio::try_join!(
        axum::serve(
            data,
            http::router(runtime.clone(), origin)
                .layer(axum::Extension(proxies))
                .into_make_service_with_connect_info::<std::net::SocketAddr>()
        ),
        axum::serve(admin, admin::router(runtime))
    )?;
    Ok(())
}
