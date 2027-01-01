# Start ZATO on Linux or macOS

<a id="downloads"></a>

## Download a ready-to-run build

Choose a file from [GitHub Releases](https://github.com/animamechanica/zato/releases).
The official downloads include the web console and the optional
`zato-tailnet` helper. They run without Rust or Go.

| System | Archive | Debian or Ubuntu package |
| --- | --- | --- |
| Linux x86-64 | `zato-linux-x86_64.tar.gz` | `amd64.deb` |
| Linux ARM64 | `zato-linux-arm64.tar.gz` | `arm64.deb` |
| macOS 13 or later, Apple silicon or Intel | `zato-macos-universal.tar.gz` | — |

Compare the file's SHA-256 digest with `SHA256SUMS` from the same release.
Use `sha256sum` on Linux or `shasum -a 256` on macOS.

The macOS 0.10.0 executables have ad hoc signatures and have not been
notarized by Apple. If macOS blocks them, use the Cargo installation below
or build both executables from source.

For an archive, extract it and open the extracted directory in a terminal.
Keep both executables side by side. Run the following as a regular user.

```sh
./zato --version
./zato init "$HOME/zato-state"
./zato start "$HOME/zato-state"
```

In the examples below, use `./zato` and your chosen state directory.
Keep state outside the download so upgrades can replace the executables.

On Debian or Ubuntu, download the package matching `dpkg --print-architecture`.
For version 0.10.0, run this from your downloads directory.

```sh
sudo apt install "./zato_0.10.0-1_$(dpkg --print-architecture).deb"
/usr/bin/zato init "$HOME/zato-state"
/usr/bin/zato start "$HOME/zato-state"
```

The package installs both executables under `/usr/bin`. It does not start
a service or add a package repository. For updates, install the new package
and reuse the existing state. Run `init` only for a new instance.

## Install with Cargo

You need Rust, Cargo and a C compiler. As a regular user, choose a working
directory where you want to keep your gateway state.

```sh
cargo install zato
zato init state
zato start state
```

Run `init` once. To restart the gateway later, run `zato start state`
from the same directory. If your shell cannot find `zato`, add Cargo’s
binary directory (usually `$HOME/.cargo/bin`) to your `PATH`.

## Connect a model server

Open http://127.0.0.1:9091 and sign in with `operator.key` from your state
directory. Only the service needs `master.key`. Keep the
whole state directory together and private. Both ports default to loopback.
To change them, run `zato start state 18080 19091`.

1. Under **Nodes**, add an OpenAI Compatible node. Enter the server URL,
   such as http://127.0.0.1:11434, and its API key if required.
2. Fetch the model list. Select a model and Chat. Leave SSE enabled for
   streaming. Choose an unused name such as `local-chat`. The server must
   return the selected model ID. For `audio.speak`, supply a voice ID
   that the server supports.
3. Click **Check** to send a test request to the server. Review the report,
   name and policy, apply the bundle and wait for **Ready**.
4. Under **Access keys**, create a client with access to one model. Save
   the issued key separately. Try a request in the console or configure
   a client with http://127.0.0.1:8080/v1 and model `local-chat`.
5. To revoke access, open the key in the console and revoke it. A new
   request with that key should return 401. On restart, run only the
   start command.

A draft does not enable routes. Leave staged files untouched. If the
model or its contract changes, check and publish the bundle again.

## Reach ZATO over Tailscale or Headscale

The downloads include the helper. Cargo installs only the gateway. For
a Cargo installation, [add the matching network helper](AGENT_OPS.md#tailnet).
In **System → Network**,
join Tailscale or enter your Headscale control URL. Copy the HTTPS address
ending in `/v1` into your app and keep using its ZATO client key. The console
is optional and shares the same hostname and HTTPS port.

## Set up ZATO with an agent

Start with `llms.txt` if the agent can read files. Otherwise attach
`llms-full.txt` from the archive. The docs directory includes
`AGENT_SETUP.md` for connecting a node via the operator API,
`AGENT_API.md` for applications with a client key and `AGENT_OPS.md`
for upgrades and recovery.

<a id="upgrades"></a>

## Upgrade without interrupting requests

On Linux and macOS, use the built-in supervisor. When switching from
plain `start` for the first time, wait for active requests to finish
and stop the process. From the directory containing `state`, run

    zato supervise start state

For a separate bundle and database, insert `supervise` before `serve`.
Use `KillMode=mixed` with systemd. Terminate TLS at the reverse proxy.
The listening addresses stay the same during upgrades.

Save the new binary as `zato.next`. Keep the old binary in place.
In another terminal under the same user account, run

    zato status state
    zato upgrade state ./zato.next
    zato status state

You can pass the database file path instead of `state`. These commands
run locally. The process with ID `pid` accepts new connections. The
`draining` field holds the previous PID until active requests finish.
The service still enforces its SSE and WebSocket time limits. Wait
until `draining` is `null` before upgrading again.

Both versions share limits. Publishing a configuration or changing
logging settings temporarily returns HTTP 409. You can still revoke keys.
If the new build fails its binary, database or node readiness checks,
the old version keeps serving. Restart the service separately for
incompatible schema changes, supervisor updates or environment changes.

Check `/readyz` on the admin port and test the API through your proxy.
Then configure the new binary for the next service start. To roll back,
wait for the old process to drain. From the same directory, run
`zato upgrade state "$(command -v zato)"` if the original binary is
still on your PATH, or `./zato upgrade state ./zato` for the archive.

## Console behind a reverse proxy

Forward the query string and `Accept-Encoding`. Preserve `Cache-Control`,
`Vary`, `Content-Encoding` and `ETag` in responses. ZATO serves precompressed
gzip assets and lets browsers cache versioned files privately for a year.
The HTML always loads fresh, so reloading after an upgrade picks up changed
files without clearing the browser cache. Keep shared caching disabled for
the console and API.
