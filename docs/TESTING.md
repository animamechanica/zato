# Testing ZATO

Run from the checkout root. The test gateways use disposable state and loopback
providers. No operator credentials, hosted models or production database are
needed. Start with a clean shell without `ZATO_*` environment overrides.

## Run from source

From the repository root, use a fresh state directory for a local test.

```sh
cargo build --release --locked
./target/release/zato init state
./target/release/zato start state
```

## Verify distribution packages

`make test-release` exercises the standalone gateway without Go. For a full
release, stage `zato` and `zato-tailnet` from the same commit in a clean
directory. Build the helper with `CGO_ENABLED=0`, `-tags ts_omit_logtail`
and `-trimpath`. Use static Linux binaries and combine both macOS slices
of each executable with `lipo` before signing. Keep the third-party
notices for all included dependencies in `target/notices.txt`.

For static x86-64 binaries in `target/release` on a Debian build host, run

```sh
python3 scripts/package-release.py linux-x86_64 --notices target/notices.txt --deb
tar -xzf target/zato-linux-x86_64.tar.gz -C target
ZATO_TEST_BIN=target/zato-linux-x86_64/zato .venv/bin/python tests/quickstart.py
```

For ARM64 select `linux-arm64` and for universal macOS select
`macos-universal` without `--deb`. Use `--bin-dir` to select the matching
pair of executables. Check the architecture, verify both executables in
each package, install and remove each Debian package in an isolated
environment, and generate `SHA256SUMS` from the finished downloads.

## Commands

| Command | Coverage |
| --- | --- |
| `make test` | Formatting, Clippy, Rust tests, documentation, routing parity, load report checks and translations |
| `make test-integration` | Operator route methods, OpenAI SDK, JSON, SSE, uploads, media, WebSockets, limits, upgrades and recovery |
| `make test-browser` | Real console against local fixtures in Chromium and WebKit |
| `make audit` | RustSec advisories, crate licenses, versions and sources |
| `make test-release` | Linux x86_64 archive checksums, license files, guides, first start, requests, restart and revocation |
| `make test-full` | All of the above on Linux x86_64 |

Use rustup, a C compiler and linker, Make, OpenSSL and uv. The repository
selects Rust 1.95.0 and synchronizes the Python 3.11 test group from
`uv.lock`. The fast suite also works on macOS. Leave Python assertions enabled.
Two Rust microbenchmarks are opt-in. Run them with
`cargo test --locked --release --test hot_path -- --ignored --nocapture`.

The full suite needs Node.js 22 with npm, Linux browser libraries and strace
with permission to trace child processes. On a disposable Ubuntu 24.04 runner,
install the extra tools once.

```sh
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libssl-dev openssl strace pipx
pipx install uv==0.7.20
export PATH="$HOME/.local/bin:$PATH"
cargo install --locked cargo-audit --version 0.22.2
cargo install --locked cargo-deny --version 0.20.2
npm ci --ignore-scripts
node_modules/.bin/playwright install-deps chromium webkit
make test-full
```

`make browsers` reinstalls the locked Playwright package and downloads its
Chromium and WebKit builds. `make test-browser` does this automatically.
For a single engine use `make test-browser BROWSERS=webkit`. To repeat just
the first-install flow after setup, run
`.venv/bin/python tests/forms.py --first --browser webkit`.

Integration tests intentionally wait for a 30-second timeout and exercise
streams longer than two minutes. On Linux the backup test checks the order
of file sync, publication, temporary name removal, directory sync and success
output. It injects an I/O failure and a process kill and reopens the snapshot.
This tests syscall ordering and process recovery. It cannot simulate a disk
controller losing power.

## Pull requests

GitHub Actions uses an ephemeral Ubuntu worker. Forgejo expects a separate,
disposable Linux x86_64 worker labelled `zato-pr`, provisioned as above with
Node.js and rustup on PATH. Give it no deployment socket, credentials, writable
host mounts or access to private services. Pull requests never need to deploy.
Both workflows run the full suite and compare the PR base and candidate on
the same worker. GitHub retains the two reports for 14 days.

## Load comparisons

Run both builds on a quiet machine. Use the same harness, OS, Python version,
CPU affinity, warmup and sample count. The comparison rejects different runner
identifiers, settings or case sets. It prints p95 deltas and fails on a
regression only if you supply a percentage budget.

```sh
make bench BENCH_DIR=target/bench/before
make bench BENCH_DIR=target/bench/after
make bench-compare BASELINE=target/bench/before BENCH_DIR=target/bench/after
```

For two checkouts, run `sh scripts/compare-load.sh ../zato-base` from the
candidate checkout. Pass `BUDGET_PERCENT` in the environment to enforce an
agreed threshold. Keep the two checkout build directories separate.

The default report is `target/bench/chat.json`. Its cases include direct and
proxied JSON and SSE plus a blocked log collector. Each `ms` array contains
p50, p95 and p99 request latency. The other fields cover CPU time, elapsed
time, peak sampled RSS and open descriptors. These are client timings.
`make bench SUITE=profiles` records internal gateway p50 and p95 in separate
debug and release reports. Additional suites include `stress` for concurrent
reporting, `wire` for a local Traefik binary and `linux` for Docker with TLS.
Keep reports out of Git.

## Release profile

Three interleaved runs per build on the same eight-CPU Linux x86_64 worker
used Rust 1.95.0, four build jobs, eight clients, 100 warmup calls and 1,000
measured calls per path. Values below are medians of the three run p95s.

| Release build | Binary bytes | Build time | JSON via gateway | SSE via gateway |
| --- | ---: | ---: | ---: | ---: |
| Cargo defaults | 23,541,760 | 178 s | 4.578 ms | 4.879 ms |
| ThinLTO, one codegen unit, symbols stripped | 16,883,320 | 221 s | 4.140 ms | 4.450 ms |

Stripping the original binary alone produced 19,195,152 bytes. The selected
profile trades slower builds for a smaller executable. Individual timing
ranges overlapped, so these runs do not establish a general latency gain.
For profiling with symbols, use
`CARGO_PROFILE_RELEASE_STRIP=none cargo build --release --locked`.
