<h1 align="center"><img src="../assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <a href="README.de.md">Deutsch</a> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a> · <a href="README.ja.md">日本語</a> · <a href="README.pt-BR.md" title="Português (Brasil)">Português</a> · <strong>简体中文</strong></p>

**ZATO 是一款可以自己部署、与朋友共享的 AI 网关。** 你可以在家里的电脑上运行聊天模型，让朋友的迷你主机把回复读出来。机器人只需要一个兼容 OpenAI 的 API 地址和一把客户端密钥。每个人都能自己决定共享哪些模型。

![ZATO 控制台，展示五个已连接的节点和最近的请求，使用演示数据](../assets/overview-zh-CN.webp)

- **统一的地址。** 把模型迁移到另一台服务器，或更换 `chat/default` 指向的模型，都无需重新配置应用。
- **灵活的访问权限。** 为每个应用或网关单独签发密钥，指定可用的模型、操作、有效期和并发请求上限。
- **清晰的耗时明细。** 内置控制台分别显示网关处理耗时和总响应时间，还能查看负载、错误以及模型返回的词元用量。统计数据不包含请求和响应的正文。

## 从 [crates.io](https://crates.io/crates/zato) 安装

在 Linux 或 macOS 上需要安装 Rust、Cargo 和 C 编译器，并准备一台正在运行的模型服务器。以普通用户身份执行以下命令。

```sh
cargo install zato --locked
zato init state
zato start state
```

<details>
<summary>从源码构建并运行</summary>

需要安装 Rust 和 Cargo，并准备一台正在运行的模型服务器。在仓库根目录下以普通用户身份执行以下命令。

```sh
cargo build --release --locked
./target/release/zato init state
./target/release/zato start state
```

</details>

1. 打开[控制台](http://127.0.0.1:9091)，使用 `state/operator.key` 中的密钥登录。
2. 在 **节点** 页面连接服务器，选择模型，运行检查并应用配置。
3. 在 **访问密钥** 页面为该模型签发客户端密钥。在应用中填写密钥、模型名称和 API 基础地址 `http://127.0.0.1:8080/v1`。

以后启动时只需执行最后一条命令。请限制对 `state` 目录的访问。

[首次在 Linux 上运行](../QUICKSTART.md) · [在不中断请求的情况下升级](../QUICKSTART.md#upgrades)

## 连接朋友的 ZATO

默认情况下，两个端口都只接受本机连接。通过私有网络共享时，只开放数据端口，控制台仍限本机访问。模型提供方为约定共享的模型签发一把 **用于另一个 ZATO** 的密钥。另一方添加 ZATO 类型的节点，再从目录中导入这些模型。

发送给某个模型的请求由该模型的提供方处理。对模型服务器的直接访问需要单独配置。[联邦网络指南](../AGENT_API.md#peer)

## AI 智能体指南

从 [llms.txt](../../llms.txt) 开始，或按需选择以下英文指南。

- [连接模型、签发密钥并测试路由](../AGENT_SETUP.md)
- [使用客户端密钥调用模型](../AGENT_API.md#client)
- [运行、升级或回滚网关](../AGENT_OPS.md)

如果智能体无法读取仓库，请运行 `sh scripts/package-agent-docs.sh`，并将 `target/llms-full.txt` 作为附件发送到对话中。Linux 压缩包已包含 `llms-full.txt`、各份独立指南和 OpenAPI 规范。
