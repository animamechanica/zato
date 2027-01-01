<h1 align="center"><img src="../assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <a href="README.de.md">Deutsch</a> · <strong>Español</strong> · <a href="README.fr.md">Français</a> · <a href="README.ja.md">日本語</a> · <a href="README.pt-BR.md" title="Português (Brasil)">Português</a> · <a href="README.zh-CN.md">简体中文</a></p>

**ZATO es una pasarela de IA que puedes alojar en tu propio equipo y compartir con amigos.** Tu ordenador ejecuta un modelo de chat y el mini-PC de un amigo lee las respuestas en voz alta. Tu bot solo necesita una dirección de API compatible con OpenAI y una clave de cliente. Cada uno decide qué modelos comparte.

![Consola de ZATO con cinco nodos conectados y solicitudes recientes de ejemplo](../assets/overview-es.webp)

- **Una dirección.** Mueve un modelo a otro servidor o cambia el destino de `chat/default` sin reconfigurar tus aplicaciones.
- **Tus reglas de acceso.** Crea una clave para cada aplicación o pasarela. Elige los modelos y las operaciones que permite, la fecha de caducidad y el máximo de solicitudes simultáneas.
- **Tiempos de respuesta claros.** La consola distingue la latencia de la pasarela del tiempo total de respuesta. Muestra la carga, los errores y el consumo de tokens cuando está disponible. Las estadísticas excluyen el contenido de las solicitudes y respuestas.

## Instalación

[Descarga la versión para Linux o macOS](https://github.com/animamechanica/zato/releases/latest). Los archivos y los paquetes Debian incluyen el módulo de red opcional. [Guía de instalación](../QUICKSTART.md#downloads)

### Instalación desde [crates.io](https://crates.io/crates/zato)

En Linux o macOS necesitas Rust, Cargo, un compilador de C y un servidor de modelos en funcionamiento. Ejecuta los comandos como usuario sin privilegios.

```sh
cargo install zato
zato init state
zato start state
```

1. Abre la [consola](http://127.0.0.1:9091) e inicia sesión con la clave de `state/operator.key`.
2. En **Nodos**, conecta el servidor, elige un modelo, ejecuta la comprobación y aplica la configuración.
3. En **Claves de acceso**, crea una clave de cliente para ese modelo. Configura tu aplicación con la clave, el nombre del modelo y la URL base `http://127.0.0.1:8080/v1`.

Para los siguientes arranques basta con el último comando. Restringe el acceso al directorio `state`.

[Primer inicio](../QUICKSTART.md) · [Actualizar sin interrumpir las solicitudes](../QUICKSTART.md#upgrades) · [Ejecutar desde el código fuente](../TESTING.md#run-from-source)

## Conectar el ZATO de un amigo

Para conectar Tailscale o Headscale, abre **Sistema → Red**. Si usas Cargo, [añade el módulo de red de la misma versión](../AGENT_OPS.md#tailnet). ZATO tendrá su propia dirección. Por defecto solo estará disponible la API. Puedes activar la consola en la misma dirección HTTPS.

Por defecto, ambos puertos solo aceptan conexiones locales. Comparte únicamente el puerto de datos por una red privada y mantén la consola en local. Quien aloja los modelos crea una clave **Para otro ZATO** con acceso a los modelos acordados. La otra persona añade un nodo de tipo ZATO e importa los modelos de su catálogo.

Las solicitudes se procesan en el equipo de quien aloja el modelo. El acceso directo a los servidores de modelos se configura por separado. [Guía de federación](../AGENT_API.md#peer)

## Para agentes de IA

Empieza por [llms.txt](../../llms.txt) o elige una guía en inglés.

- [Conectar un modelo, emitir una clave y comprobar la ruta](../AGENT_SETUP.md)
- [Consultar un modelo con una clave de cliente](../AGENT_API.md#client)
- [Administrar la pasarela, actualizarla o volver a una versión anterior](../AGENT_OPS.md)

Si tu agente no puede leer el repositorio, descarga [llms-full.txt](https://zato.computer/llms-full.txt) y adjúntalo al chat.
