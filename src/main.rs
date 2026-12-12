mod pilot;
mod proxy;

use axum::{
    Router,
    routing::{get, post},
};
use pilot::Snapshot;
use std::{env, fs, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Semaphore};

struct Gateway {
    snapshot: Snapshot,
    key: String,
    client: reqwest::Client,
    slots: Semaphore,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (path, probe) = match args.as_slice() {
        [cmd, path] if cmd == "pilot" => (path, None),
        [cmd, path, flag, addr] if cmd == "pilot" && flag == "--probe" => {
            (path, Some(addr.parse::<SocketAddr>()?))
        }
        _ => return Err("usage: zato pilot SNAPSHOT.json [--probe TAILNET_IP:PORT]".into()),
    };
    let snapshot: Snapshot = serde_json::from_slice(&fs::read(path)?)?;
    snapshot.validate(probe)?;
    let key = env::var("ZATO_PILOT_KEY")?;
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected 32 random bytes in hex".into());
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(30))
        .build()?;
    let gateway = Arc::new(Gateway {
        slots: Semaphore::new(snapshot.policy.max_inflight),
        snapshot,
        key,
        client,
    });
    let app = Router::new()
        .route("/v1/models", get(proxy::models))
        .route("/v1/chat/completions", post(proxy::chat))
        .with_state(gateway);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    println!("http://{}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}
