# Operate a ZATO gateway

Identify the scope of the task first. Calling a model requires only an
[application key](AGENT_API.md#client). Connecting a node requires
[operator access](AGENT_SETUP.md). Run the commands below as the service
owner on the ZATO host. Paths and ports refer to the local example.

| Task                         | Where to make the change                |
|------------------------------|-----------------------------------------|
| Models, nodes, permissions   | Operator HTTP API                       |
| Node capacity or API key     | Operator HTTP API                       |
| Tailscale or Headscale device | [System → Network](#tailnet) or operator API |
| Network binding, global cap  | Service environment and policy files    |
| Guest certificate            | Reverse proxy                           |
| Request handler code         | New binary via the supervisor           |
| Supervisor or new database   | Scheduled service maintenance           |

## Check status without changing anything

Confirm the working directory, start command and service account. This
example assumes the binary is in the current directory and the owner
initialized the state with `./zato init state`.

```sh
./zato status state
curl --fail --silent --show-error http://127.0.0.1:9091/healthz
curl --fail --silent --show-error http://127.0.0.1:9091/readyz
curl --silent --show-error --output /dev/null --write-out '%{http_code}\n' \
  http://127.0.0.1:8080/v1/models
```

- `status` works only under `supervise`. You can pass the exact database
  path instead of a directory. If the socket is missing, verify the path,
  user and start command. Leave `.serve.lock` and `.sock` in place.
- `/healthz` returns `ok` when HTTP is up. `/readyz` also checks the active
  configuration in the database. Expect 401 on the data port without a
  key, or 403 if direct access is restricted.
- To check a model, call `GET /api/v1/catalog` with a client key and send
  a probe if authorized. For a node, inspect `state`, `inflight`,
  `next_open`, `check` and `last_error` in `GET /admin/v1/console`.
- Record `binary`, `pid` and `draining` for the running release. Record
  `revision` and `digest` from `GET /admin/v1/config` for the bundle.
  Logging settings have their own `logging.revision`.

### Checking a connection

Use an authenticated `HEAD /v1/models` on a ZATO data port to check the
connection and key without retrieving a catalog or running inference.
HTTP 200 confirms access to that gateway. To check a specific model,
inspect its offers in the catalog. A key can be valid even when every
node is busy.

ZATO uses this lightweight check for linked ZATO peers on the models
path. It falls back to GET on 405 or 501. Other providers use GET on
the app's configured `management.health_path`. Prefer a small health
endpoint when the backend provides one. The monitor staggers checks
around ten seconds apart and runs up to eight at once per process.
Telemetry uses four separate slots. ZATO reads at most 64 KiB of a
probe response for connection reuse, with a 100 ms drain budget.

The bundled media listener can keep up to four authenticated, bodyless
GET connections idle for 14 seconds, with a limit of 64 requests per
connection. Restart the media app with the updated listener to apply
this change. Upgrading just the gateway does not restart media apps.

### Key changes during uploads

ZATO checks a data key on admission and again before forwarding inference.
Both checks read the current database state. Only validated policy documents
are reused. If the key expires, its policy changes, the tenant is paused or
the key is revoked during an upload, ZATO denies that request. A request
already sent to the provider may still finish.

## Recover an unavailable model

Inspect `nodes[].last_error.result` in the operator console response.
`contract_error` means the backend returned an invalid response, such as a
wrong model ID, MIME type or vector shape. `stream_contract_error` marks an
invalid event. `stream_incomplete` marks a stalled or truncated stream.
A client disconnect or operator stop does not count against the backend.

Three failures on the same offer and mode (JSON or SSE) without an
intervening valid response take that node out of rotation. A passing
health GET cannot clear the failure. After fixing the backend, use
**Nodes → Check** with the affected Chat model and matching SSE setting,
or call `POST /admin/v1/check-model` with the current revision. A check
sends a real request and may cost money.

For any affected operation, after 30 seconds ZATO can admit one new
matching request while the node is idle and healthy. Normal permissions,
schedules and capacity still apply. No background generation is sent.
Only a validated result clears that failure. State is local to the
running process.

### Provider HTTP failures

For synchronous inference, provider 401, 403 or 429 starts a ten-second
cooldown. Three server failures also trigger it. A single valid
`Retry-After` on 429 or 503 extends the cooldown if needed. ZATO accepts
only 1–3600 whole seconds. A passing health check after the deadline
restores transport readiness. Inspect `last_error.result` for the HTTP
status and the request outcome for the sanitized error code.

For `provider_configuration_error`, check the node's bearer key and its
model permissions. For `upstream_contract_error`, compare the advertised
offer with the actual backend parameters. These two codes survive HTTP
502 across updated ZATO peers via `X-Zato-Provider-Error`. ZATO accepts
only the two known values on a configured relay. An older peer may
report a generic `upstream_error`.

## Large payloads

The global limit is 64 concurrent requests. JSON bodies over 1 MiB also
share a 32 MiB input budget. Send `Content-Length` when known. A chunked
upload reserves the route maximum before reading. For gzip and Brotli, ZATO reserves
the compressed size (the route maximum if unknown) plus the maximum expanded
size. After decoding it releases the temporary reservation and charges the
ordinary JSON rate for the actual expanded size. Each worker runs up to two
Brotli decoders at once to bound decoder memory. Additional requests wait
for a decoder. This wait is included in `inflate`. Large buffered responses
share a separate 64 MiB budget. Two 32 MiB responses can be active, including
bytes held for slow readers. The budgets are shared during upgrades between
versions supporting them. They count body bytes. Process memory also includes
parsed values, serialization, connections and runtime allocations.

Use `limits.max_output_bytes` on an offer to reduce the buffered JSON cap.
The gateway ceiling is 1 MiB for ordinary JSON and 32 MiB for images,
diarization and Chat media output. TTS has a separate streaming cap.
HTTP 503 with `buffer_capacity` means the gateway rejected the request
before dispatch. Reduce concurrent large transfers or wait for capacity.
Small requests remain subject to normal key, group and node limits.

## Choose a startup mode

- `./zato start state` reads `state/master.key` and `state/control.db`.
  Use it for a basic installation. `./zato supervise start state` adds
  process handover. Optionally append the data port and admin port,
  in that order.
- Use `serve` with a prepared bundle and an explicit database path. Set
  `ZATO_MASTER_KEY` to the original installation's key. ZATO looks up
  bundles relative to the first argument and node bindings next to the
  database. This example starts an existing installation with a `bundle`
  directory. Never run it alongside `start` on the same database.

```sh
set -eu
set +x
umask 077
ZATO_MASTER_KEY=$(cat state/master.key)
export ZATO_MASTER_KEY
exec ./zato supervise serve bundle state/control.db 8080 9091
```

Preserve the original working directory. The service needs the master key.
Never use it as a Bearer token. `bootstrap` creates a new control database.
`rotate-operator` changes operator access. Both return secrets. Avoid these
commands when diagnosing a 401.

## Environment and networking

Workers inherit the supervisor's environment. Changing a variable in the
shell running `upgrade` has no effect on a running service. Apply changes
during a scheduled restart. For systemd, set `KillMode=mixed` and send
signals to the main service process.

| Variable                | Purpose                                       |
|-------------------------|-----------------------------------------------|
| ZATO_TAILNET_IP         | Bind both ports to a Linux tailscale0 IPv4    |
| ZATO_TAILNET_BIN        | Absolute path to the optional zato-tailnet helper |
| ZATO_DATA_IPS           | Allowed direct peers on the data port         |
| ZATO_ADMIN_IPS          | Allowed direct peers on the admin port        |
| ZATO_GUEST_IPS          | Peers denied direct access to both ports      |
| ZATO_TRUSTED_PROXIES    | Trusted proxy IPs or CIDRs for forwarded IPs  |
| ZATO_GUEST_ORIGIN       | Guest HTTPS origin shown in the console       |
| ZATO_ORIGINS            | Absolute path to transport bindings JSON      |
| ZATO_SHARING_FILE       | Path to quota and schedule JSON               |
| ZATO_SCRATCH_DIR        | Temporary upload directory                    |
| ZATO_STDERR_LOGS        | Set to 1 for request summaries on stderr      |
| ZATO_OTLP_LOGS_ENDPOINT | OTLP/HTTP JSON receiver URL                   |
| ZATO_OTLP_BEARER_FILE   | Authorization file for OTLP export            |

Both ports default to `127.0.0.1`. Separate IPs with commas. Direct access
filters evaluate the TCP peer before parsing `X-Forwarded-For`. Include the
proxy itself in the data port allowlist if you use one. Limit
`ZATO_TRUSTED_PROXIES` to actual proxy addresses. Never trust a whole
client network. Set `ZATO_GUEST_ORIGIN` to an HTTPS origin without a
path. Configure the route and certificate separately.

For guest access, terminate TLS at Traefik. Route `/v1/` and `/api/v1/`
to the data port. Preserve Authorization, X-Zato-Path, X-Zato-Target and
Idempotency-Key. Forward Content-Encoding with unmodified compressed JSON.
Pass Accept-Encoding through to ZATO and preserve Vary and Content-Encoding.
Avoid recompressing responses at the proxy. Honor `X-Accel-Buffering: no` on SSE.
Pass WebSockets and streaming responses through without
buffering entire bodies. Keep the console, `/admin/v1/` and health checks
on the management network. Test over HTTPS that requests without a key
fail, a valid key can read the catalog and admin routes are inaccessible.
For a private certificate, trust the issuing CA and keep TLS verification
enabled.

If you serve the console on a separate private HTTPS domain, its browser
API calls use that same domain. Route `/v1/` and `/api/v1/` to the data
port and everything else to the admin port. Check `/readyz` and both APIs
using that hostname with TLS verification. From an allowed network,
unauthenticated requests to `/admin/v1/config` and `/v1/models` should
return 401. Keep this routing rule exclusive to the private console.

Use `ZATO_ORIGINS` for predefined bindings. Supply a JSON array of objects
with `deployment`, `origin` and `ip`, optionally `ca_file` and `bearer_file`.
The address must match the node in the bundle. `POST connect` saves the
binding automatically. Avoid a duplicate entry for that node in the file.
After configuring an OTLP receiver, an operator must separately enable
export in [logging settings](AGENT_API.md#stats).

<a id="tailnet"></a>

## Connect ZATO to Tailscale or Headscale

ZATO can join your private network as a device with its own name, IP
address and access rules. You can give a phone or another gateway access
to ZATO without exposing the host or opening a public port. The optional
Go helper uses [tsnet](https://pkg.go.dev/tailscale.com/tsnet) without root,
a TUN device or a system Tailscale installation. It accepts incoming
connections. ZATO still reaches model servers through the host network.

### Install the gateway and helper

The [Linux and macOS downloads](QUICKSTART.md#downloads) include both
executables. Keep them together and skip to device registration.
Cargo installs only `zato`. Use `zato --version` to select the matching
release and put its `zato-tailnet` alongside `zato`, or set
`ZATO_TAILNET_BIN` to its absolute path before starting the gateway.

To build both from source on Linux or macOS, install Git, Make, Rust,
a C compiler and Go 1.27.4 or newer.
The standard gateway without the helper still builds with Rust and a
C compiler alone.

```sh
git clone https://github.com/animamechanica/zato.git
cd zato
cargo build --release --locked
make tailnet
```

For a new instance, run the following from the checkout. Run `init` only
once. If you already have a gateway, keep its existing state and skip this
step.

```sh
./target/release/zato init "$HOME/zato-state"
./target/release/zato start "$HOME/zato-state"
```

### Register the device

1. Sign in to the local console at `http://127.0.0.1:9091` with the
   operator key from `$HOME/zato-state/operator.key` for the example above.
   Open **System → Network**. Choose a unique device
   name, for example `zato`.
2. Select **Tailscale** or select **Headscale or another server** and
   enter the control server's HTTPS URL, such as `https://vpn.example.com`.
   Other self-hosted coordinators must implement the Tailscale control
   protocol. The URL points to the coordinator, not a model server.
3. Keep **API** enabled for apps. Enable **Console** only if you want
   remote administration. Leave **HTTPS** on. For a tagged device, choose
   tags allowed by the network policy under **Advanced**.
4. Choose **Connect** and follow the sign-in link. For unattended setup,
   provide a one-time registration key before connecting. Approve the
   device on the coordinator if requested. This key is only for joining
   the network. Continue to issue ZATO client keys for model access.
5. Once connected, copy the API address shown in the console. For example,
   use `https://zato.example.com/v1` as the OpenAI base URL and
   `https://zato.example.com/` for the console. Both use port 443 and
   keep separate credentials. Use the actual DNS name of your device.

### HTTPS and permissions

Enable MagicDNS and node certificates on the control server.
On Headscale, configure a DNS provider that supports node certificates.
With [acme-dns](https://headscale.net/development/ref/dns/#acme-dns),
register each device name separately and publish its challenge CNAME.
Public certificate issuance can disclose the hostname. Issuing a certificate
does not publish the gateway on the public internet.

| Port inside the tailnet | Access |
|---|---|
| 443 | HTTPS client API by default. The optional console and admin API share this port. |
| 80 | Explicit HTTP mode for the client API only, replaces 443 |

Use the network policy to restrict who can reach the device. ZATO checks
keys, direct peer allowlists and guest exclusions using the original peer
IP. It ignores client-supplied forwarding headers on this connection.
Enabling the device leaves existing host listeners and upstream routes alone.

Test from a second device. Without a key, expect 401 at each enabled
API route (`/v1/models`, `/admin/v1/status`) and 404 at disabled routes.
With a client key, verify the expected model list and check that
`/admin/v1/status` still returns 401.

### Existing installations and upgrades

For other installations, put the helper next to the executable that starts
the gateway, or set `ZATO_TAILNET_BIN` to an absolute path. Keep executables
writable only by the installer. Restart once after installation. The
supervisor starts the helper, restarts it if it exits and keeps it alive
across worker upgrades. The standalone server also manages a helper.
The build disables Tailscale log uploads. No network is joined on first
startup until an operator selects **System → Network → Connect**.

For a separately supervised helper, run
`zato-tailnet -dir state/control.db.tailnet` under the gateway user before
starting the worker. Use just one launch method. The directory name is
the full control database path with `.tailnet` appended. It must be owned
by the service user, mode 0700, on a private local filesystem with short
Unix socket paths. Keep the directory out of version control and public
backups. It contains machine keys, separate by control URL. Do not copy
live identities between hosts. Grant the UI access only to trusted operators.

Keep an independent management route when reconfiguring the device.
Disconnect closes tailnet streams immediately and preserves the device
identity. Forget removes the local identity for this coordinator. Revoke
the old device on the coordinator to remove its network access.

### Troubleshoot the connection

Check [device status](AGENT_API.md#tailnet) from the local console or API.

| State | What to check |
|---|---|
| `not_installed` | Check the helper path, execute permissions and gateway version. Restart the launcher after installing the helper. |
| `unavailable` | Check the helper process, state directory owner and control socket. |
| `login` or `approval` | Complete sign-in or approve the device on the coordinator. |
| `no_certificate` | Verify MagicDNS and certificate support for this device name. |
| `certificate_failed` | Check the challenge record in public DNS and the coordinator's DNS provider. The helper retries after five minutes. |

If HTTPS is unavailable, the helper keeps the listener closed. The
console always requires HTTPS. You can explicitly opt into HTTP for
API-only use inside the private network.

## Quotas and schedules

This `sharing.json` gives all keys of client `demo-agent` a shared quota.
The window applies to the entire existing node `local`, Monday through
Friday from 08:00 to 18:00 UTC.

```json
{
  "tenants": {
    "demo-agent": {"parallel": 1, "output": 256, "music_per_day": 0}
  },
  "windows": {
    "local": {"days": [0, 1, 2, 3, 4], "start": 8, "end": 18}
  }
}
```

Set `ZATO_SHARING_FILE` to the file path before starting. Configure a given
node's window either here or when connecting the node. Use positive values
for `parallel` and `output`. The latter caps output tokens for Chat and
Responses. A window may include `until`, an expiry time in Unix seconds.
The end of the window is exclusive. Quotas grant no model permissions.
Check `tenant_parallel`, `output_limit` and `offers[].next_open` in the catalog.

To adjust node capacity without restarting, use
[node settings](AGENT_API.md#node-settings). To stop assigning new requests
to a node, enable `draining` and wait for `inflight=0`. In `zato status`,
`draining` refers to a whole gateway process.

<a id="upgrade"></a>

## Deploy a release

If CI handles deployments, check the job result and active binary. Avoid
overlapping a CI deployment with a manual one. This repository enables
the Forgejo job on `master` when the repository variable `ZATO_DEPLOY=true`.
The runner host needs a local deployment handler. The CLI is sufficient
for a standalone installation.

1. Review the changes, active process, revision and backup. Confirm that
   `binary` points to a retained release and `draining` is `null`. Keep the
   old binary available.
2. Build in a separate directory. Run these commands in a clean checkout.
   Install the verified binary under a new name such as `zato.next` in
   the service directory. Leave the active binary in place.

```sh
cargo test --locked
cargo build --locked
python3 -B tests/agent_docs.py
python3 -B tests/upgrade.py
cargo build --release --locked
```

3. Run the following in the service directory. Keep the environment, paths
   and database schema unchanged. This replaces the request worker while
   the supervisor retains the listening sockets and database lock.

```sh
./zato status state
./zato upgrade state ./zato.next
./zato status state
```

4. Check the new `pid` and `binary` path. Verify `/readyz`, proxy access and
   the client's allowed models. In staging, verify a long SSE request
   through `[DONE]` or an uninterrupted WebSocket session. Check for
   duplicate dispatch. After success, update the service start command
   or release symlink yourself. The CLI leaves this path unchanged.
5. A PID in `draining` means the old worker is finishing requests. Both
   workers share limits. Wait for `null` before another upgrade. Bundle
   publication and logging changes may return 409 `upgrade_in_progress`.
   Key revocation remains available.

If preflight fails, the previous release keeps serving. If the new build
rejects the protocol or schema, leave the lock in place and avoid running
a migration concurrently. For supervisor changes, incompatible schemas
or environment updates, schedule a restart after requests finish. A normal
SIGTERM has a bounded grace period. Use `upgrade` for long streams.

<a id="rollback"></a>

## Choose a rollback

- **Code.** Identify the release serving requests. For an automated
  deployment, check whether the handler already rolled back. If needed,
  wait for `draining=null` and pass the retained binary to `upgrade`.
  Verify current status and the path used on the next service start.
- **Routes.** Read `GET /admin/v1/console/packages`. Compare `previous`
  with the saved digest. If empty, stop and locate the intended bundle.
  Validate the bundle, review its impact and activate it with the current
  revision following [steps 3 and 4](AGENT_SETUP.md). This creates a new
  publication. Check revoked keys and client permissions separately.
- **Node settings.** Restore the recorded values via the API using a fresh
  revision. A capacity change may preserve the digest. Restoring a node
  key requires its old secret from the secret store.
- **Database loss.** Restore only for recovery. A snapshot brings back old
  key and job state. Recheck revocations since the snapshot before allowing
  traffic. Code and route rollbacks normally leave the database intact.

## Back up and verify

For `start state`, run this in the installation directory to create and
verify a control database snapshot. The destination must be a new file.
Keep `snapshots` outside the repository and public artifacts. On Unix, backup
and restore sync the file and its containing directory before reporting success.
If publication fails, a destination may already exist. Check it before retrying
with a fresh name. The snapshot does not contain bundles or node secrets.

```sh
(
  set -eu
  set +x
  umask 077
  mkdir -p snapshots
  dest=$(mktemp -d snapshots/zato.XXXXXXXX)
  ZATO_MASTER_KEY=$(cat state/master.key)
  export ZATO_MASTER_KEY
  ./zato backup state/control.db "$dest/control.db"
  ./zato restore "$dest/control.db" "$dest/check.db"
  printf '%s\n' "$dest"
)
```

Compare `revision`, `digest` and `revoked` in both reports. `restore` creates
a separate file and leaves the live database intact. Backups exclude
console sessions. For full recovery, also retain the matching active
bundle, `staged`, `control.db.nodes`, policy files, bindings and certificates.
Protect the master key and secrets. Back up `control.db.history.db` with
a separate consistent SQLite snapshot. Account for the WAL when copying
a live database. Restored copies share the original gateway UUID. Test
in isolation before switching traffic.
