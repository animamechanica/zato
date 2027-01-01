//! The supervisor never accepts HTTP. It owns the lock and both listeners
//! for the lifetime of the service. Only a verified worker can start serving.
use super::{Counts, Overlap, Runtime, Shared, listener};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io,
    net::{Ipv4Addr, TcpListener as Socket},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::{FileTypeExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixListener, UnixStream},
    time::{sleep, timeout},
};
use zato::auth::Store;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(50);

// Bump the protocol for incompatible worker, ledger or history formats.
// A live upgrade must never run a new control migration.
fn protocol() -> String {
    zato::hex(&hmac_sha256::Hash::hash(
        concat!(
            "zato-worker/v1 history/v1",
            include_str!("../../migrations/001-core.sql"),
            include_str!("../../migrations/002-jobs.sql"),
            include_str!("../../migrations/003-console.sql"),
        )
        .as_bytes(),
    ))
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Handoff {
    dir: PathBuf,
    revision: i64,
    digest: String,
    ready: Vec<String>,
    history: bool,
    gateway: String,
}

#[derive(Serialize, Deserialize)]
enum Action {
    Freeze(PathBuf),
    Check,
    Lead,
    Drain,
    Solo,
}

pub(super) struct Channel(BufReader<UnixStream>);

impl Channel {
    fn new(socket: std::os::unix::net::UnixStream) -> Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self(BufReader::new(UnixStream::from_std(socket)?)))
    }

    async fn read<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut line = Vec::new();
        (&mut self.0)
            .take(1024 * 1024)
            .read_until(b'\n', &mut line)
            .await?;
        if line.last() != Some(&b'\n') {
            return Err("supervisor channel closed".into());
        }
        Ok(serde_json::from_slice(&line)?)
    }

    async fn send(&mut self, data: impl Serialize) -> Result<()> {
        let mut buf = serde_json::to_vec(&data)?;
        buf.push(b'\n');
        self.0.get_mut().write_all(&buf).await?;
        Ok(())
    }

    pub async fn ready(&mut self, server: &Shared, handoff: Option<&Handoff>) -> Result<()> {
        if let Some(h) = handoff {
            if h.gateway != server.gateway_id.to_string()
                || h.revision != server.revision
                || h.digest != server.bundle.digest
                || (h.history && !history_ready(server))
            {
                return Err("incompatible active configuration or history".into());
            }
            {
                let mut live = server.live.lock().unwrap();
                live.pair = Some(Overlap::join(&h.dir, false));
                live.publish()
                    .map_err(|_| "cannot share admission limits")?;
            }
            watch_stops(server);
            while h.ready.iter().any(|id| !server.ready(id)) {
                sleep(POLL).await;
            }
        }
        server.store.ready().await?;
        self.send(server.revision).await?;
        // Never start accepting on a timeout or failed preflight.
        self.read::<()>().await
    }

    pub async fn control(&mut self, app: Runtime) -> Result<()> {
        loop {
            let action = self.read::<Action>().await?;
            let _guard = app.writer.lock().await;
            let s = app.current.read().unwrap().clone();
            let mut answer = Value::Null;
            match action {
                Action::Freeze(dir) => {
                    let at = crate::sharing::now();
                    let mut live = s.live.lock().unwrap();
                    live.counts.streams = live
                        .streams
                        .iter()
                        .map(|(id, (key, _))| (id.to_string(), key.clone()))
                        .collect();
                    live.pair = Some(Overlap::join(&dir, true));
                    if live.publish().is_err() {
                        live.pair = None;
                    } else {
                        watch_stops(&s);
                        answer = serde_json::to_value(Handoff {
                            gateway: s.gateway_id.to_string(),
                            dir,
                            revision: s.revision,
                            digest: s.bundle.digest.clone(),
                            ready: live
                                .probes
                                .iter()
                                .filter(|(id, p)| {
                                    p.state() == "ready"
                                        && !s.activation.drained.contains(id)
                                        && s.sharing.next(id, at) == Some(at)
                                })
                                .map(|(id, _)| id.clone())
                                .collect(),
                            history: history_ready(&s),
                        })?;
                    }
                }
                Action::Check => s.store.ready().await?,
                Action::Lead => set_background(&s, true),
                Action::Solo => {
                    {
                        let mut live = s.live.lock().unwrap();
                        live.check_stops();
                        live.pair = None;
                        live.counts.streams.clear();
                    }
                    set_background(&s, true);
                    s.recent.catch_up();
                }
                Action::Drain => {
                    s.live.lock().unwrap().retired = true;
                    set_background(&s, false);
                    self.send(()).await?;
                    return Ok(());
                }
            }
            self.send(answer).await?;
        }
    }
}

fn watch_stops(s: &Shared) {
    let state = s.live.clone();
    tokio::spawn(async move {
        loop {
            sleep(POLL).await;
            let live = state.lock().unwrap();
            if live.pair.is_none() {
                break;
            }
            live.check_stops();
        }
    });
}

fn history_ready(s: &Shared) -> bool {
    s.recent
        .history
        .as_ref()
        .is_some_and(|h| h.status()["available"] == true)
}

fn set_background(s: &Shared, value: bool) {
    s.live.lock().unwrap().background = value;
    if let Some(h) = &s.recent.history {
        h.set_active(value);
    }
}

pub(super) struct Inherited {
    pub lock: File,
    pub data: TcpListener,
    pub admin: TcpListener,
    pub channel: Channel,
    pub handoff: Option<Handoff>,
}

pub(super) async fn inherit(store: &Store) -> Result<Inherited> {
    if env::var("ZATO_WORKER_PROTOCOL")? != protocol() {
        return Err("incompatible upgrade protocol or schema".into());
    }
    let fds: [i32; 4] = serde_json::from_str(&env::var("ZATO_WORKER_FDS")?)?;
    fn duplicate(fd: i32) -> io::Result<OwnedFd> {
        // SAFETY: fcntl verifies the descriptor, returning a fresh owned
        // descriptor. Never assume ownership of an integer from the environment.
        unsafe {
            let new = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3);
            if new < 0 {
                return Err(io::Error::last_os_error());
            }
            let owned = OwnedFd::from_raw_fd(new);
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(owned)
        }
    }
    let lock = store.verify_lock(duplicate(fds[0])?.into())?;
    let data = TcpListener::from_std(duplicate(fds[1])?.into())?;
    let admin = TcpListener::from_std(duplicate(fds[2])?.into())?;
    let mut channel = Channel::new(duplicate(fds[3])?.into())?;
    let handoff = channel.read().await?;
    Ok(Inherited {
        lock,
        data,
        admin,
        channel,
        handoff,
    })
}

struct Service {
    lock: File,
    data: Socket,
    admin: Socket,
}

struct Worker {
    child: Child,
    channel: Channel,
    binary: PathBuf,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Worker {
    async fn call(&mut self, action: Action) -> Result<Value> {
        timeout(WAIT, async {
            self.channel.send(action).await?;
            self.channel.read().await
        })
        .await?
    }
}

impl Service {
    async fn launch(&self, binary: &Path, handoff: Option<&Handoff>) -> Result<(Worker, i64)> {
        let (parent, child) = std::os::unix::net::UnixStream::pair()?;
        let fds = [
            self.lock.as_raw_fd(),
            self.data.as_raw_fd(),
            self.admin.as_raw_fd(),
            child.as_raw_fd(),
        ];
        let mut cmd = Command::new(binary);
        cmd.arg("__worker")
            .args(env::args_os().skip(2))
            .env("ZATO_WORKER_PROTOCOL", protocol())
            .env("ZATO_WORKER_FDS", serde_json::to_string(&fds)?);
        // SAFETY: after fork only async-signal-safe fcntl calls, no locks,
        // heap allocation or changes to descriptors in the parent.
        unsafe {
            cmd.pre_exec(move || {
                for fd in fds {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut worker = Worker {
            channel: Channel::new(parent)?,
            binary: binary.to_owned(),
            child: cmd.spawn()?,
        };
        drop(child);
        let revision = timeout(WAIT, async {
            worker.channel.send(handoff).await?;
            let rev: i64 = worker.channel.read().await?;
            worker.channel.send(()).await?;
            worker.call(Action::Check).await?;
            Ok::<_, Box<dyn std::error::Error>>(rev)
        })
        .await??;
        Ok((worker, revision))
    }
}

struct Draining {
    worker: Worker,
    _dir: tempfile::TempDir,
    handoff: Handoff,
}

struct Supervisor {
    service: Service,
    active: Worker,
    old: Option<Draining>,
}

impl Supervisor {
    async fn upgrade(&mut self, binary: PathBuf) -> Result<()> {
        if self.old.is_some() {
            return Err("previous worker still draining".into());
        }
        let dir = tempfile::Builder::new().prefix("zato-").tempdir()?;
        fs::write(
            dir.path().join("new"),
            serde_json::to_vec(&Counts::default())?,
        )?;
        let snapshot = self.active.call(Action::Freeze(dir.path().into())).await?;
        let h: Handoff = serde_json::from_value(snapshot).map_err(|_| "cannot share counters")?;
        let candidate = self.service.launch(&binary, Some(&h)).await;
        let (next, _) = match candidate {
            Ok(worker) => worker,
            Err(e) => {
                self.active.call(Action::Solo).await?;
                return Err(e);
            }
        };
        self.active.call(Action::Drain).await?;
        self.old = Some(Draining {
            worker: std::mem::replace(&mut self.active, next),
            _dir: dir,
            handoff: h,
        });
        self.active.call(Action::Lead).await?;
        Ok(())
    }

    async fn reap(&mut self) -> Result<()> {
        if let Some(status) = self.active.child.try_wait()? {
            let Some(old) = &self.old else {
                return Err(format!("worker exited {status}").into());
            };
            eprintln!("worker exited {status}, restoring previous binary");
            self.active = self
                .service
                .launch(&old.worker.binary, Some(&old.handoff))
                .await?
                .0;
            self.active.call(Action::Lead).await?;
        }
        if let Some(old) = &mut self.old
            && let Some(status) = old.worker.child.try_wait()?
        {
            if !status.success() {
                eprintln!("draining worker exited {status}");
            }
            self.active.call(Action::Solo).await?;
            self.old = None;
        }
        Ok(())
    }

    async fn handle(&mut self, ch: &mut Channel) -> Result<()> {
        let binary: Option<PathBuf> = timeout(Duration::from_secs(2), ch.read()).await??;
        if let Some(binary) = binary {
            self.upgrade(binary.canonicalize()?).await?;
        }
        ch.send(
            json!({"pid":self.active.child.id(), "binary":self.active.binary,
            "draining":self.old.as_ref().map(|o| o.worker.child.id())}),
        )
        .await
    }

    async fn stop(&mut self) {
        let mut workers = vec![&mut self.active];
        if let Some(old) = &mut self.old {
            workers.push(&mut old.worker);
        }
        for worker in &workers {
            // SAFETY: these children have not been reaped.
            unsafe {
                libc::kill(worker.child.id() as i32, libc::SIGTERM);
            }
        }
        for _ in 0..120 {
            if workers
                .iter_mut()
                .all(|w| matches!(w.child.try_wait(), Ok(Some(_))))
            {
                break;
            }
            sleep(POLL).await;
        }
    }
}

struct Control(PathBuf);
impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) async fn supervise(store: Store, ip: Ipv4Addr, data: u16, admin: u16) -> Result<()> {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let service = Service {
        lock: store.lock_server()?,
        data: listener(ip, data).await?.into_std()?,
        admin: listener(ip, admin).await?.into_std()?,
    };
    crate::tailnet::manage(store.path())?;
    let path = store.path().with_added_extension("sock");
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.file_type().is_socket() {
            return Err("unsafe control socket path".into());
        }
        fs::remove_file(&path)?;
    }
    let socket = UnixListener::bind(&path)?;
    let _guard = Control(path.clone());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let (active, revision) = service.launch(&env::current_exe()?, None).await?;
    println!(
        "{}",
        json!({"data":format!("http://{}",service.data.local_addr()?),
        "admin":format!("http://{}",service.admin.local_addr()?),"revision":revision})
    );
    let mut state = Supervisor {
        service,
        active,
        old: None,
    };
    let mut tick = tokio::time::interval(POLL);
    loop {
        tokio::select! {
            _ = term.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
            _ = tick.tick() => state.reap().await?,
            result = socket.accept() => {
                let (stream, _) = result?;
                // SAFETY: geteuid takes no arguments and cannot fail.
                if stream.peer_cred()?.uid() != unsafe { libc::geteuid() } { continue; }
                let mut ch = Channel(BufReader::new(stream));
                if let Err(e) = state.handle(&mut ch).await {
                    let _ = ch.send(json!({"error":e.to_string()})).await;
                }
            }
        }
    }
    state.stop().await;
    Ok(())
}

pub async fn client(db: &str, binary: Option<&String>) -> Result<()> {
    let mut db = PathBuf::from(db);
    if db.is_dir() {
        db.push("control.db");
    }
    let socket = UnixStream::connect(db.with_added_extension("sock")).await?;
    let mut ch = Channel(BufReader::new(socket));
    ch.send(binary.map(fs::canonicalize).transpose()?).await?;
    let response: Value = timeout(WAIT * 4, ch.read()).await??;
    if let Some(err) = response["error"].as_str() {
        return Err(err.into());
    }
    println!("{response}");
    Ok(())
}
