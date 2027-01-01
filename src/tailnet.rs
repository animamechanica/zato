//! Optional private ingress. The companion owns the network device. Workers
//! replace only the local accept socket, after the upgrade readiness barrier.
use crate::{
    http::{Fault, INVALID, read_json},
    server::Shared,
};
use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Request, State},
    middleware,
    serve::IncomingStream,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    env, fs, io,
    net::{Ipv6Addr, SocketAddr},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::watch,
    time::{sleep, timeout},
};
use tower::Layer;

fn owned_dir(dir: &Path) -> bool {
    // SAFETY: geteuid has no arguments and cannot fail.
    let uid = unsafe { libc::geteuid() };
    dir.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.mode() & 0o077 == 0 && m.uid() == uid)
}

fn path(db: &Path) -> PathBuf {
    db.with_added_extension("tailnet")
}

// A separate service may also supply control.sock. Never search PATH or
// execute anything out of the state directory on behalf of an API caller.
pub fn manage(db: &Path) -> io::Result<()> {
    let binary = match env::var_os("ZATO_TAILNET_BIN") {
        Some(p) => PathBuf::from(p),
        None => {
            let p = env::current_exe()?.with_file_name("zato-tailnet");
            if !p.is_file() {
                return Ok(());
            }
            p
        }
    };
    if !binary.is_absolute() || !binary.is_file() {
        return Err(io::Error::other(
            "expected an absolute ZATO_TAILNET_BIN path",
        ));
    }
    let dir = path(db);
    if !dir.exists() {
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    if !owned_dir(&dir) {
        return Err(io::Error::other("unsafe tailnet directory"));
    }
    tokio::spawn(async move {
        loop {
            let mut cmd = Command::new(&binary);
            cmd.env_clear()
                .env("HOME", &dir)
                .arg("-managed")
                .arg("-dir")
                .arg(&dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::null());
            if let Ok(mut child) = cmd.spawn() {
                // Keep stdin open until the supervisor (standalone: server)
                // exits. No inherited ZATO keys, no dependency on worker PIDs.
                while matches!(child.try_wait(), Ok(None)) {
                    sleep(Duration::from_secs(2)).await;
                }
            }
            eprintln!("tailnet helper stopped, retrying");
            sleep(Duration::from_secs(10)).await;
        }
    });
    Ok(())
}

pub async fn status(State(s): State<Shared>) -> Result<Json<Value>, Fault> {
    rpc(&s, json!({"action":"status"})).await
}

pub async fn change(State(s): State<Shared>, req: Request) -> Result<Json<Value>, Fault> {
    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        hostname: String,
        #[serde(default)]
        control_url: String,
        #[serde(default)]
        tags: Vec<String>,
        api: bool,
        console: bool,
        https: bool,
    }
    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct CommandBody {
        action: String,
        config: Option<Settings>,
        auth_key: Option<String>,
    }
    let (cmd, _) = read_json::<CommandBody>(req, 8192).await?;
    if !matches!(cmd.action.as_str(), "connect" | "disconnect" | "logout")
        || (cmd.action != "connect" && (cmd.config.is_some() || cmd.auth_key.is_some()))
    {
        return Err(INVALID);
    }
    if !s.background() || s.upgrading() {
        return Err(Fault(409, "upgrade_in_progress"));
    }
    rpc(&s, json!(cmd)).await
}

async fn rpc(s: &Shared, cmd: Value) -> Result<Json<Value>, Fault> {
    let dir = path(s.store.path());
    let request = async {
        if !owned_dir(&dir) {
            return Err(io::Error::other("unavailable"));
        }
        let mut sock = UnixStream::connect(dir.join("control.sock")).await?;
        sock.write_all(&serde_json::to_vec(&cmd)?).await?;
        let mut buf = Vec::new();
        sock.take(16384).read_to_end(&mut buf).await?;
        Ok::<Value, io::Error>(serde_json::from_slice(&buf)?)
    };
    let Ok(Ok(reply)) = timeout(Duration::from_secs(12), request).await else {
        return if cmd["action"] == "status" {
            Ok(Json(
                json!({"state":if dir.exists(){"unavailable"}else{"not_installed"}}),
            ))
        } else {
            Err(Fault(503, "tailnet_unavailable"))
        };
    };
    match reply["error"].as_str() {
        Some("tailnet_active") => Err(Fault(409, "tailnet_active")),
        Some("invalid_tailnet_settings") => Err(INVALID),
        Some(_) => Err(Fault(503, "tailnet_unavailable")),
        None => Ok(Json(reply)),
    }
}

struct Ingress(UnixListener);
impl axum::serve::Listener for Ingress {
    type Io = UnixStream;
    type Addr = (u8, SocketAddr);
    fn local_addr(&self) -> io::Result<Self::Addr> {
        Err(io::ErrorKind::Unsupported.into())
    }
    async fn accept(&mut self) -> (UnixStream, Self::Addr) {
        loop {
            let Ok((mut stream, _)) = self.0.accept().await else {
                sleep(Duration::from_millis(100)).await;
                continue;
            };
            // Only the companion writes this fixed prelude. Never derive the
            // peer IP or the choice of router from a forwarded HTTP header.
            let mut h = [0_u8; 19];
            if !matches!(
                timeout(Duration::from_secs(1), stream.read_exact(&mut h)).await,
                Ok(Ok(_))
            ) || !(1..=3).contains(&h[0])
            {
                continue;
            }
            let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&h[1..17]).unwrap()).to_canonical();
            return (
                stream,
                (
                    h[0],
                    SocketAddr::new(ip, u16::from_be_bytes([h[17], h[18]])),
                ),
            );
        }
    }
}

pub struct Prepared {
    inner: Option<UnixListener>,
    tmp: PathBuf,
}
impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.tmp);
    }
}
pub fn prepare(db: &Path) -> io::Result<Option<Prepared>> {
    let dir = path(db);
    if !dir.exists() {
        return Ok(None);
    }
    if !owned_dir(&dir) {
        return Err(io::Error::other("unsafe tailnet directory"));
    }
    let tmp = dir.join(format!("{}.sock", std::process::id()));
    if tmp
        .symlink_metadata()
        .is_ok_and(|f| f.file_type().is_socket())
    {
        fs::remove_file(&tmp)?
    }
    let inner = UnixListener::bind(&tmp)?;
    Ok(Some(Prepared {
        inner: Some(inner),
        tmp,
    }))
}

pub async fn serve(
    listener: Option<Prepared>,
    api: Router,
    console: Router,
    mut stop: watch::Receiver<()>,
) -> io::Result<()> {
    let Some(mut prepared) = listener else {
        let _ = stop.changed().await;
        return Ok(());
    };
    let socket = prepared.tmp.with_file_name("ingress.sock");
    if socket
        .symlink_metadata()
        .is_ok_and(|f| !f.file_type().is_socket())
    {
        return Err(io::Error::other("unsafe tailnet socket"));
    }
    let api = api.layer(middleware::from_fn(
        |mut req: Request, next: middleware::Next| async move {
            req.headers_mut().remove(crate::forwarded::XFF);
            next.run(req).await
        },
    ));
    let both = console.clone().merge(api.clone());
    let make = tower::service_fn(move |conn: IncomingStream<'_, Ingress>| {
        let (mode, peer) = *conn.remote_addr();
        let router = match mode {
            1 => &api,
            2 => &console,
            _ => &both,
        };
        std::future::ready(Ok::<_, Infallible>(
            Extension(ConnectInfo(peer)).layer(router.clone()),
        ))
    });
    fs::rename(&prepared.tmp, &socket)?;
    let listener = prepared.inner.take().unwrap();
    axum::serve(Ingress(listener), make)
        .with_graceful_shutdown(async move {
            let _ = stop.changed().await;
        })
        .await
}
