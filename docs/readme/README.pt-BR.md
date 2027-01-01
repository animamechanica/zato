<h1 align="center"><img src="../assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <a href="README.de.md">Deutsch</a> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a> · <a href="README.ja.md">日本語</a> · <strong title="Português (Brasil)">Português</strong> · <a href="README.zh-CN.md">简体中文</a></p>

**O ZATO é um gateway de IA que você hospeda no seu próprio equipamento e compartilha com amigos.** Seu computador roda um modelo de chat e o mini-PC de um amigo lê as respostas em voz alta. Seu bot só precisa de um endereço de API compatível com a OpenAI e de uma chave de cliente. Cada pessoa decide quais modelos compartilhar.

![Console do ZATO com cinco nós conectados e solicitações recentes de exemplo](../assets/overview-pt-BR.webp)

- **Um só endereço.** Transfira um modelo para outro servidor ou troque o destino de `chat/default` sem reconfigurar seus aplicativos.
- **Suas regras de acesso.** Crie uma chave para cada aplicativo ou gateway. Defina os modelos e as operações permitidas, a validade e o número de solicitações simultâneas.
- **Tempos de resposta em detalhe.** O console mostra a latência do gateway separada do tempo total de resposta, além da carga, dos erros e do uso de tokens quando disponível. As estatísticas excluem o conteúdo das solicitações e respostas.

## Instalação

[Baixe a versão pronta](https://github.com/animamechanica/zato/releases/latest) para Linux ou macOS. Os arquivos e pacotes Debian incluem o módulo de rede opcional. [Guia de instalação](../QUICKSTART.md#downloads)

### Instalação pelo [crates.io](https://crates.io/crates/zato)

No Linux ou macOS, você precisa de Rust, Cargo, um compilador C e um servidor de modelos em execução. Execute os comandos sem privilégios de administrador.

```sh
cargo install zato
zato init state
zato start state
```

1. Abra o [console](http://127.0.0.1:9091) e entre com a chave do arquivo `state/operator.key`.
2. Em **Nós**, conecte o servidor, escolha um modelo, execute a verificação e aplique as configurações.
3. Em **Chaves de acesso**, crie uma chave de cliente para esse modelo. Configure o aplicativo com a chave, o nome do modelo e a URL base `http://127.0.0.1:8080/v1`.

Nas próximas inicializações, use apenas o último comando. Restrinja o acesso ao diretório `state`.

[Primeira execução](../QUICKSTART.md) · [Atualização sem interromper solicitações](../QUICKSTART.md#upgrades) · [Executar a partir do código-fonte](../TESTING.md#run-from-source)

## Conectar o ZATO de um amigo

Para conectar o Tailscale ou o Headscale, abra **Sistema → Rede**. Se usar o Cargo, [adicione o módulo de rede da mesma versão](../AGENT_OPS.md#tailnet). O ZATO recebe um endereço próprio. Por padrão, só a API fica disponível. Você pode ativar o console no mesmo endereço HTTPS.

Por padrão, as duas portas só aceitam conexões locais. Compartilhe apenas a porta de dados por uma rede privada e mantenha o console local. Quem hospeda os modelos cria uma chave **Para outro ZATO** com acesso aos modelos combinados. A outra pessoa adiciona um nó do tipo ZATO e importa os modelos do catálogo.

As solicitações são processadas por quem hospeda o modelo. O acesso direto aos servidores de modelos é configurado separadamente. [Guia de federação](../AGENT_API.md#peer)

## Para agentes de IA

Comece pelo [llms.txt](../../llms.txt) ou escolha um guia em inglês.

- [Conectar um modelo, emitir uma chave e testar a rota](../AGENT_SETUP.md)
- [Chamar um modelo com uma chave de cliente](../AGENT_API.md#client)
- [Administrar o gateway, atualizar ou voltar à versão anterior](../AGENT_OPS.md)

Se o agente não puder ler o repositório, baixe [llms-full.txt](https://zato.computer/llms-full.txt) e anexe o arquivo ao chat.
