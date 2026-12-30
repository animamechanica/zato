<h1 align="center"><img src="../assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <a href="README.de.md">Deutsch</a> · <strong>Español</strong> · <a href="README.fr.md">Français</a> · <a href="README.ja.md">日本語</a> · <a href="README.pt-BR.md" title="Português (Brasil)">Português</a> · <a href="README.zh-CN.md">简体中文</a></p>

**ZATO es una pasarela de IA que puedes alojar en tu propio equipo y compartir con amigos.** Tu ordenador ejecuta un modelo de chat y el mini-PC de un amigo lee las respuestas en voz alta. Tu bot solo necesita una dirección de API compatible con OpenAI y una clave de cliente. Cada uno decide qué modelos comparte.

![Consola de ZATO con cinco nodos conectados y solicitudes recientes de ejemplo](../assets/overview-es.webp)

- **Una dirección.** Mueve un modelo a otro servidor o cambia el destino de `chat/default` sin reconfigurar tus aplicaciones.
- **Tus reglas de acceso.** Crea una clave para cada aplicación o pasarela. Elige los modelos y las operaciones que permite, la fecha de caducidad y el máximo de solicitudes simultáneas.
- **Tiempos de respuesta claros.** La consola distingue la latencia de la pasarela del tiempo total de respuesta. Muestra la carga, los errores y el consumo de tokens cuando está disponible. Las estadísticas excluyen el contenido de las solicitudes y respuestas.

## Instalación desde [crates.io](https://crates.io/crates/zato)

En Linux o macOS necesitas Rust, Cargo, un compilador de C y un servidor de modelos en funcionamiento. Ejecuta los comandos como usuario sin privilegios.

```sh
cargo install zato --locked
zato init state
zato start state
```

<details>
<summary>Ejecutar desde el código fuente</summary>

Necesitas Rust con Cargo y un servidor de modelos en funcionamiento. Ejecuta estos comandos desde la raíz del repositorio como usuario sin privilegios.

```sh
cargo build --release --locked
./target/release/zato init state
./target/release/zato start state
```

</details>

1. Abre la [consola](http://127.0.0.1:9091) e inicia sesión con la clave de `state/operator.key`.
2. En **Nodos**, conecta el servidor, elige un modelo, ejecuta la comprobación y aplica la configuración.
3. En **Claves de acceso**, crea una clave de cliente para ese modelo. Configura tu aplicación con la clave, el nombre del modelo y la URL base `http://127.0.0.1:8080/v1`.

Para los siguientes arranques basta con el último comando. Restringe el acceso al directorio `state`.

[Primer arranque en Linux](../QUICKSTART.md) · [Actualizar sin interrumpir las solicitudes](../QUICKSTART.md#upgrades)

## Conectar el ZATO de un amigo

Por defecto, ambos puertos solo aceptan conexiones locales. Comparte únicamente el puerto de datos por una red privada y mantén la consola en local. Quien aloja los modelos crea una clave **Para otro ZATO** con acceso a los modelos acordados. La otra persona añade un nodo de tipo ZATO e importa los modelos de su catálogo.

Las solicitudes se procesan en el equipo de quien aloja el modelo. El acceso directo a los servidores de modelos se configura por separado. [Guía de federación](../AGENT_API.md#peer)

## Para agentes de IA

Empieza por [llms.txt](../../llms.txt) o elige una guía en inglés.

- [Conectar un modelo, emitir una clave y comprobar la ruta](../AGENT_SETUP.md)
- [Consultar un modelo con una clave de cliente](../AGENT_API.md#client)
- [Administrar la pasarela, actualizarla o volver a una versión anterior](../AGENT_OPS.md)

Si tu agente no puede leer el repositorio, ejecuta `sh scripts/package-agent-docs.sh` y adjunta `target/llms-full.txt` al chat. El paquete para Linux ya incluye `llms-full.txt`, las guías individuales y las especificaciones OpenAPI.
