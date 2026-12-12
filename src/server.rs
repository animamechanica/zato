//! Local v3 runtime. No file credentials, remote origins or fixture health.
use crate::{
    admin,
    http::{self, Fault, INVALID, UNAVAILABLE},
};
use serde_json::json;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::Semaphore};
use zato::{
    auth::{Identity, Store},
    registry::{Bundle, CHAT, CHAT_PROFILE, Deployment},
    selection::{self, Candidate, Observations, Policy, Request},
};

pub type Shared = Arc<Server>;

pub struct Server {
    pub bundle: Bundle,
    pub store: Store,
    pub revision: i64,
    pub recent: zato::usage::Recent,
    pub upstreams: HashMap<String, crate::transport::Upstream>,
    pub global: Arc<Semaphore>,
    live: Mutex<Live>,
}

#[derive(Default)]
struct Live {
    keys: HashMap<String, usize>,
    offers: HashMap<String, usize>,
    probes: HashMap<String, (Instant, bool)>,
}

impl Live {
    fn state(&self, id: &str) -> &'static str {
        match self.probes.get(id) {
            Some((time, ok)) if time.elapsed() <= Duration::from_secs(30) => {
                if *ok {
                    "ready"
                } else {
                    "unavailable"
                }
            }
            _ => "unknown",
        }
    }

    fn snapshot(&self) -> Observations {
        Observations {
            states: self
                .probes
                .keys()
                .map(|id| (id.clone(), self.state(id).into()))
                .collect(),
            inflight: self.offers.clone(),
        }
    }
}

enum Scope {
    Key(String),
    Offer(String),
}

pub struct Permit(Shared, Scope);
impl Drop for Permit {
    fn drop(&mut self) {
        let mut live = self.0.live.lock().unwrap();
        let (map, id) = match &self.1 {
            Scope::Key(id) => (&mut live.keys, id),
            Scope::Offer(id) => (&mut live.offers, id),
        };
        let count = map.get_mut(id).unwrap();
        *count -= 1;
        if *count == 0 {
            map.remove(id);
        }
    }
}

impl Server {
    pub fn snapshot(&self) -> Observations {
        self.live.lock().unwrap().snapshot()
    }

    pub fn ready(&self, id: &str) -> bool {
        self.live.lock().unwrap().state(id) == "ready"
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

    // Group usage is the sum of its offer counters. Selection and increment
    // are a single critical section, with no locks held during I/O.
    pub fn reserve<'a>(
        self: &'a Shared,
        q: &Request,
        p: &Policy,
        skip: Option<&str>,
    ) -> Result<(Candidate<'a>, Permit), Fault> {
        let mut live = self.live.lock().unwrap();
        let plan = selection::select(&self.bundle.registry, q, p, &live.snapshot(), false)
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
        *live.offers.entry(id.clone()).or_default() += 1;
        Ok((target, Permit(self.clone(), Scope::Offer(id))))
    }
}

fn published(d: &Deployment) -> bool {
    d.enabled && d.offerings.iter().any(|o| o.approved)
}

fn check_supported(bundle: &Bundle) -> Result<(), &'static str> {
    let [route] = bundle.routes.as_slice() else {
        return Err("expected one Chat route");
    };
    if route.operation != CHAT
        || route.profile != CHAT_PROFILE
        || route.method != "POST"
        || route.path != "/v1/chat/completions"
        || route.request != "json"
        || route.response != "json-or-sse"
    {
        return Err("unsupported route");
    }
    Ok(())
}

async fn monitor(server: Shared, index: usize) {
    let d = &server.bundle.registry.deployments[index];
    let path = &server.bundle.apps[&d.app].management.health_path;
    loop {
        let ok = server.upstreams[&d.id]
            .request(reqwest::Method::GET, path)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success());
        server
            .live
            .lock()
            .unwrap()
            .probes
            .insert(d.id.clone(), (Instant::now(), ok));
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

pub async fn serve(
    root: &Path,
    store: Store,
    data_port: u16,
    admin_port: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    let bundle = Bundle::load(root, false)?;
    bundle.check_reports(root)?;
    check_supported(&bundle)?;
    let data = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, data_port)).await?;
    let admin = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, admin_port)).await?;
    let upstreams = crate::transport::Origins::load()?.compile(&bundle)?;
    let revision = store.startup(&bundle)?;
    let server = Arc::new(Server {
        bundle,
        store,
        revision,
        upstreams,
        global: Arc::new(Semaphore::new(64)),
        recent: Default::default(),
        live: Mutex::default(),
    });
    for (index, d) in server.bundle.registry.deployments.iter().enumerate() {
        if published(d) {
            tokio::spawn(monitor(server.clone(), index));
        }
    }
    println!(
        "{}",
        json!({"data":format!("http://{}",data.local_addr()?),
        "admin":format!("http://{}",admin.local_addr()?),"revision":revision})
    );
    tokio::try_join!(
        axum::serve(data, http::router(server.clone())),
        axum::serve(admin, admin::router(server))
    )?;
    Ok(())
}
