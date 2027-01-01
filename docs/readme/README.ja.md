<h1 align="center"><img src="../assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <a href="README.de.md">Deutsch</a> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a> · <strong>日本語</strong> · <a href="README.pt-BR.md" title="Português (Brasil)">Português</a> · <a href="README.zh-CN.md">简体中文</a></p>

**ZATO は、自分のマシンで運用し、友人と共有できる AI ゲートウェイです。** 自宅のパソコンでチャットモデルを動かし、友人のミニ PC でその返答を読み上げることができます。ボットに設定するのは、OpenAI 互換 API のアドレスとクライアントキーを一つずつ。どのモデルを共有するかは、それぞれが決められます。

![5 台のノードと最近のリクエストをサンプルデータで表示した ZATO コンソール](../assets/overview-ja.webp)

- **アドレスは一つ。** モデルを別のサーバーに移したり、`chat/default` に割り当てるモデルを変えたりしても、アプリの設定はそのままです。
- **アクセス範囲を個別に設定。** アプリやゲートウェイごとにキーを発行し、利用できるモデルと操作、有効期限、同時リクエスト数を指定できます。
- **遅延の内訳を確認。** コンソールには応答時間全体とゲートウェイの処理時間が別々に表示されます。負荷やエラーのほか、取得できる場合はトークン使用量も確認できます。リクエストや応答の内容は統計に含まれません。

## インストール

Linux または macOS 用の[ビルド済みバイナリをダウンロード](https://github.com/animamechanica/zato/releases/latest)できます。アーカイブと Debian パッケージにはネットワークモジュールも含まれます。[インストール手順](../QUICKSTART.md#downloads)

### [crates.io](https://crates.io/crates/zato) からインストールする

Linux または macOS で Rust、Cargo、C コンパイラと稼働中のモデルサーバーを用意し、一般ユーザーとして以下を実行してください。

```sh
cargo install zato
zato init state
zato start state
```

1. [コンソール](http://127.0.0.1:9091)を開き、`state/operator.key` にあるキーでログインします。
2. **ノード** でサーバーを接続し、モデルを選択します。チェックを実行して設定を適用します。
3. **アクセスキー** でそのモデル用のクライアントキーを発行します。アプリにキー、モデル名、ベース URL `http://127.0.0.1:8080/v1` を設定します。

次回以降は最後のコマンドだけで起動できます。`state` ディレクトリへのアクセスは制限してください。

[初回起動](../QUICKSTART.md) · [処理中のリクエストを中断せずに更新する](../QUICKSTART.md#upgrades) · [ソースからビルドして起動する](../TESTING.md#run-from-source)

## 友人の ZATO と接続する

Tailscale または Headscale を使うには、**システム → ネットワーク** を開きます。Cargo からインストールした場合は[同じバージョンのネットワークモジュールを追加](../AGENT_OPS.md#tailnet)してください。ZATO 専用のアドレスが割り当てられます。初期設定では API のみが利用可能です。同じ HTTPS アドレスでコンソールも有効にできます。

初期設定では両方のポートがローカル接続だけを受け付けます。プライベートネットワークで共有するのはデータ用ポートだけにし、コンソールはローカルに限定してください。モデルの提供者は、共有するモデルを指定して **別のZATO用** のキーを発行します。もう一方は ZATO タイプのノードを追加し、カタログからモデルをインポートします。

リクエストはそのモデルを運用する側で処理されます。モデルサーバーへの直接アクセスは別途設定してください。[連携ガイド](../AGENT_API.md#peer)

## AI エージェント向け

[llms.txt](../../llms.txt) を読むか、英語のガイドから目的に合うものを選んでください。

- [モデルを接続し、キーを発行してルートをテストする](../AGENT_SETUP.md)
- [クライアントキーでモデルを呼び出す](../AGENT_API.md#client)
- [ゲートウェイを運用、更新、ロールバックする](../AGENT_OPS.md)

エージェントがリポジトリを読めない場合は、[llms-full.txt](https://zato.computer/llms-full.txt) をダウンロードしてチャットに添付してください。
