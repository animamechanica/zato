<h1 align="center"><img src="docs/assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><strong>English</strong> · <a href="docs/readme/README.ru.md">Русский</a> · <a href="docs/readme/README.de.md">Deutsch</a> · <a href="docs/readme/README.es.md">Español</a> · <a href="docs/readme/README.fr.md">Français</a> · <a href="docs/readme/README.ja.md">日本語</a> · <a href="docs/readme/README.pt-BR.md" title="Português (Brasil)">Português</a> · <a href="docs/readme/README.zh-CN.md">简体中文</a></p>

**ZATO is a self-hosted AI gateway for you and your friends.** Your desktop can run a chat model while a friend’s mini PC turns the reply into speech. Your bot needs one OpenAI-compatible API address and one client key. Each of you decides which models to share.

![ZATO console showing five connected nodes and recent requests with sample data](docs/assets/overview-en.webp)

- **Keep one address.** Move a model between servers or change what `chat/default` points to without reconfiguring your apps.
- **Share on your terms.** Give each app or gateway a key. Choose which models and operations it can use, when it expires and how many requests it can run at once.
- **See where time goes.** The built-in console separates gateway overhead from total latency and shows load, errors and token usage when available. Analytics exclude prompts and responses.

## Install

[Download a ready-to-run build](https://github.com/animamechanica/zato/releases/latest) for Linux or macOS. The archives and Debian packages include the optional network helper. [Installation guide](docs/QUICKSTART.md#downloads)

### Install from [crates.io](https://crates.io/crates/zato)

On Linux or macOS you need Rust, Cargo, a C compiler and a running model server. Run as a regular user.

```sh
cargo install zato
zato init state
zato start state
```

1. Open [the console](http://127.0.0.1:9091) and sign in with the key in `state/operator.key`.
2. Under **Nodes**, connect a model server, select a model, run the check and apply the configuration.
3. Under **Access keys**, issue a client key for that model. Configure your app with the key, the model name and `http://127.0.0.1:8080/v1`.

On subsequent starts, run only the last command. Keep the `state` directory private.

[First run](docs/QUICKSTART.md) · [Upgrade while requests finish](docs/QUICKSTART.md#upgrades) · [Run from source](docs/TESTING.md#run-from-source)

## Connect a friend’s ZATO

To connect over Tailscale or Headscale, open **System → Network**. Cargo users can [add the matching network helper](docs/AGENT_OPS.md#tailnet). ZATO gets its own address. Only the API is enabled on that network by default. You can enable the console on the same HTTPS address.

Both ports listen on loopback by default. Share only the data port over a private network and keep the console local. To share models, issue a key marked **For another ZATO** and select the models it can access. The other person adds a ZATO node and imports those models from its catalog.

The host processes requests routed to their models. Direct access to the underlying model servers is configured separately. [Federation guide](docs/AGENT_API.md#peer)

## For AI agents

Start with [llms.txt](llms.txt) or choose a guide.

- [Connect a model, issue a key and test the route](docs/AGENT_SETUP.md)
- [Call a model with a client key](docs/AGENT_API.md#client)
- [Run, upgrade or roll back the gateway](docs/AGENT_OPS.md)

If your agent cannot read the repository, download [llms-full.txt](https://zato.computer/llms-full.txt) and attach it to the chat.

[Testing](docs/TESTING.md) · [Apache License 2.0](LICENSE)
