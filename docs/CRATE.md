# ZATO

ZATO is a self-hosted AI gateway for your homelab. Connect model servers on
different machines, then give your apps one OpenAI-compatible API address.
Share selected models with friends by connecting two gateways over a private
network. Each gateway controls its own keys and concurrency limits.

## Install and start

[GitHub Releases](https://github.com/animamechanica/zato/releases) offers
Linux x86-64 and ARM64 archives, Debian packages and a universal macOS
archive. They include the optional Tailscale and Headscale helper.

On Linux or macOS, use a recent Rust toolchain and a C compiler for the
bundled SQLite build. The binary includes the web console. You supply
the inference server.

```sh
cargo install zato
zato init state
zato start state
```

Run `init` once as a regular user. Keep the new `state` directory private.
For subsequent starts, run `zato start state` from the same directory.

1. Open [the local console](http://127.0.0.1:9091/) and sign in with the operator key from `state/operator.key`.
2. Connect a model server under **Nodes**, select a model and apply the configuration.
3. Issue a client key under **Access keys**. Give your app that key, the model name and `http://127.0.0.1:8080/v1` as its base URL.

Cargo installs the gateway alone. To give it a separate address on Tailscale
or Headscale, put the [network helper](https://zato.computer/docs/ops/#tailnet)
from the matching release alongside `zato`.

Both ports listen on loopback by default. Keep the operator key out of client
apps. To share models, expose only the data port over a private network.

The supported interface is the `zato` executable and its HTTP API. The Rust
modules are internal implementation details and may change between releases.

[Website](https://zato.computer/) · [API](https://zato.computer/docs/api/) · [Federation](https://zato.computer/docs/api/#peer) · [Upgrades](https://zato.computer/docs/ops/) · [Source](https://github.com/animamechanica/zato)
