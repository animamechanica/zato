mod admin;
mod analytics;
mod application;
#[path = "../extensions/audio/mod.rs"]
mod audio;
mod chat;
mod console;
mod decisions;
mod discovery;
mod dispatch;
mod forwarded;
mod gufo;
mod health;
mod http;
mod media;
mod peer;
mod pilot;
mod proxy;
mod resources;
mod server;
mod sharing;
mod stream;
#[cfg(unix)]
mod tailnet;
mod telemetry;
mod text;
mod transport;
mod upload;
mod websocket;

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

const VERSION: &str = concat!("zato ", env!("CARGO_PKG_VERSION"));
const HELP: &str = "\
Self-hosted AI gateway

First run on Linux or macOS
  zato init state
  zato start state

Open http://127.0.0.1:9091 with the key in state/operator.key.
For later starts, run only the second command.

Usage
  zato init DIR
  zato start DIR [DATA_PORT ADMIN_PORT]
  zato serve DIR DB [DATA_PORT ADMIN_PORT]
  zato supervise start DIR [DATA_PORT ADMIN_PORT]
  zato supervise serve DIR DB [DATA_PORT ADMIN_PORT]
  zato status DIR_OR_DB
  zato upgrade DIR_OR_DB BINARY
  zato validate DIR [--certified | --allow-fixtures]
  zato backup DB DESTINATION
  zato restore SNAPSHOT DB
  zato bootstrap DB
  zato rotate-operator DB
  zato --version

Documentation: https://zato.computer/docs/";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => {
            eprintln!("{VERSION}\n{HELP}");
            std::process::exit(2);
        }
        [arg] if arg == "--help" || arg == "-h" => {
            println!("{VERSION}\n{HELP}");
            return Ok(());
        }
        [arg] if arg == "--version" || arg == "-V" => {
            println!("{VERSION}");
            return Ok(());
        }
        _ => {}
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let mut shutdown = None;
    let result = runtime.block_on(run(args, &mut shutdown));
    // Dropping outstanding HTTP tasks records interrupted traces before the
    // history barrier. Keep the DB lock until the last batch is committed.
    if let Some((_lock, history)) = shutdown {
        runtime.shutdown_timeout(Duration::from_millis(500));
        if let Some(history) = history {
            let flushed = history.flush(Duration::from_secs(1));
            if !flushed || history.dropped() > 0 {
                eprintln!("history flushed={flushed} dropped={}", history.dropped());
            }
        }
    }
    result
}

#[cfg(unix)]
fn init(root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    };
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| "randomness unavailable")?;
    let master = zato::hex(&random);
    // One new directory. No overwrites or stdout credentials on retry.
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let write = |name: &str, data: &[u8]| {
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(root.join(name))?
            .write_all(data)
    };
    write("master.key", master.as_bytes())?;
    let store = zato::auth::Store::new(root.join("control.db"), master)?;
    let key = store.operator_key(false)?;
    write(
        "operator.key",
        key["secret"].as_str().ok_or("missing operator")?.as_bytes(),
    )?;
    write("zato.setup", b"zato.setup/v1\n")?;
    println!(
        "Operator key saved in {}. Run zato start {}.",
        root.join("operator.key").display(),
        root.display()
    );
    Ok(())
}

async fn run(
    args: Vec<String>,
    shutdown: &mut Option<server::Shutdown>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    let args = match args.as_slice() {
        [cmd, db, binary] if cmd == "upgrade" => {
            return server::upgrade::client(db, Some(binary)).await;
        }
        [cmd, db] if cmd == "status" => return server::upgrade::client(db, None).await,
        [mode, cmd, ..]
            if matches!(mode.as_str(), "supervise" | "__worker")
                && matches!(cmd.as_str(), "start" | "serve") =>
        {
            args[1..].to_vec()
        }
        [cmd, ..] if cmd == "supervise" => {
            return Err("expected supervise start or supervise serve".into());
        }
        _ => args,
    };
    #[cfg(unix)]
    if let [cmd, root] = args.as_slice()
        && cmd == "init"
    {
        return init(root.as_ref());
    }
    if let [cmd, root, ports @ ..] = args.as_slice()
        && cmd == "start"
    {
        let path = std::path::Path::new(root);
        let (data, admin) = match ports {
            [] => (8080, 9091),
            [d, a] => (d.parse()?, a.parse()?),
            _ => return Err("usage: zato start DIR [DATA_PORT ADMIN_PORT]".into()),
        };
        let master = fs::read_to_string(path.join("master.key"))?;
        let store = zato::auth::Store::new(path.join("control.db"), master.trim().into())?;
        return server::serve(path, store, data, admin, shutdown).await;
    }
    if let [cmd, source, destination] = args.as_slice()
        && matches!(cmd.as_str(), "backup" | "restore")
    {
        let store = zato::auth::Store::new(source.into(), env::var("ZATO_MASTER_KEY")?)?;
        println!("{}", store.snapshot(destination.as_ref())?);
        return Ok(());
    }
    if let [cmd, root, db, ports @ ..] = args.as_slice()
        && cmd == "serve"
    {
        let (data, admin) = match ports {
            [] => (8080, 9091),
            [data, admin] => (data.parse()?, admin.parse()?),
            _ => return Err("usage: zato serve DIR DB [DATA_PORT ADMIN_PORT]".into()),
        };
        let store = zato::auth::Store::new(db.into(), env::var("ZATO_MASTER_KEY")?)?;
        return server::serve(root.as_ref(), store, data, admin, shutdown).await;
    }
    if let [cmd, db] = args.as_slice()
        && matches!(cmd.as_str(), "bootstrap" | "rotate-operator")
    {
        let store = zato::auth::Store::new(db.into(), env::var("ZATO_MASTER_KEY")?)?;
        println!("{}", store.operator_key(cmd == "rotate-operator")?);
        return Ok(());
    }
    if let [cmd, root, flags @ ..] = args.as_slice()
        && cmd == "validate"
    {
        let mode = match flags {
            [] => "",
            [flag] if matches!(flag.as_str(), "--allow-fixtures" | "--certified") => flag,
            _ => return Err("usage: zato validate DIR [--allow-fixtures|--certified]".into()),
        };
        let root = std::path::Path::new(root);
        let bundle = zato::registry::Bundle::load(root, mode == "--allow-fixtures")?;
        if mode == "--certified" {
            bundle.check_reports(root)?;
        }
        println!("{}", bundle.summary());
        return Ok(());
    }
    if let [cmd, root, policy, input, flag] = args.as_slice()
        && cmd == "route-preview"
        && flag == "--allow-fixtures"
    {
        use zato::selection::{Policy, Preview, select};
        let bundle = zato::registry::Bundle::load(std::path::Path::new(root), true)?;
        if !bundle.registry.fixture_only {
            return Err("use admin preview for live observations".into());
        }
        let policy: Policy = serde_json::from_slice(&fs::read(policy)?)?;
        if !policy.valid() {
            return Err("invalid policy".into());
        }
        let input: Preview = serde_json::from_slice(&fs::read(input)?)?;
        let plan = select(
            &bundle.registry,
            &input.requirements(),
            &policy,
            &Default::default(),
            true,
        )?;
        println!("{}", plan.preview());
        return Ok(());
    }
    let (path, probe) = match args.as_slice() {
        [cmd, path] if cmd == "pilot" => (path, None),
        [cmd, path, flag, addr] if cmd == "pilot" && flag == "--probe" => {
            (path, Some(addr.parse::<SocketAddr>()?))
        }
        [cmd, ..] if cmd == "pilot" => {
            return Err("usage: zato pilot SNAPSHOT.json [--probe TAILNET_IP:PORT]".into());
        }
        _ => return Err("unknown command or invalid arguments. Run zato --help".into()),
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
        .layer(axum::middleware::from_fn(http::encoding::api))
        .layer(axum::Extension(forwarded::TrustedProxies::load()?))
        .with_state(gateway);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    println!("http://{}", listener.local_addr()?);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}
