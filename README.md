<div align="center">

# JARVIS

**Just A Rather Very Intelligent System** — asistente de voz de escritorio escrito en **Rust**.

![Rust](https://img.shields.io/badge/Rust-2021-orange?style=flat-square&logo=rust)
![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?style=flat-square&logo=tauri)
![License](https://img.shields.io/badge/License-MIT-blue?style=flat-square)

![Interfaz de JARVIS](docs/screenshot-ui.png)

</div>

JARVIS entiende lo que le dices o escribes, ejecuta acciones en tu equipo (abrir apps, volumen, archivos, música, casa
inteligente…) y conversa con un modelo de lenguaje. La v2 reemplaza el backend de Node/Electron por **Rust**: un solo
ejecutable (~10 MB en Linux, ~11,6 MB el `.exe` de Windows con voz), sin Node, sin Python y sin SoX. Medido en Linux con el agente
sin voz: **arranca y responde en ~33 ms y ocupa ~10 MB de RAM** (no se midió la versión de Electron; una app Electron suele
superar los 100 MB en reposo).

## Arquitectura

```mermaid
flowchart LR
    subgraph PC["Tu PC"]
        UI["Interfaz web<br/>(Tauri / navegador)"] -- "HTTP + WS · token" --> AG
        AG["jarvis-agent<br/>servidor local 127.0.0.1"] --> CORE["jarvis-core<br/>agente · habilidades · memoria"]
        MIC["Micrófono / wake word"] --> AG
    end
    CORE -- "tool-calling" --> LLM["Groq → Gemini → LLM local"]
    CORE --> SK["Spotify · Google · Home Assistant<br/>archivos · portapapeles · pantalla…"]
    AG <-- "WebSocket saliente" --> CL["jarvis-cloud<br/>(Render + PostgreSQL)"]
    PHONE["Móvil"] --> CL
```

| Crate | Qué es |
|---|---|
| [`jarvis-core`](crates/jarvis-core) | El cerebro: clientes de LLM con tool-calling y respaldo, el agente, las habilidades, memoria con BM25, temporizadores persistentes, métricas. Sin dependencias de interfaz. |
| [`jarvis-agent`](crates/jarvis-agent) | Servidor local (axum), voz (micrófono, Whisper, TTS, palabra de activación), puente con el cloud. |
| [`jarvis-cloud`](crates/jarvis-cloud) | Servidor 24/7: chat con memoria compartida en PostgreSQL, streaming SSE y relé de órdenes del móvil al PC. |
| [`jarvis-desktop`](crates/jarvis-desktop) | Shell de escritorio (Tauri 2): ventana, bandeja, atajo global **Ctrl+Shift+J** y arranque con Windows. |

## Qué sabe hacer

Las órdenes simples («abre Chrome», «sube el volumen», «pon un temporizador de 5 minutos») se resuelven **sin llamar al
modelo** (ruta rápida: milisegundos y funciona sin internet). El resto pasa por el LLM, que decide qué herramientas usar.

| Habilidad | Ejemplo | Necesita |
|---|---|---|
| Hora y fecha | «¿qué hora es?» | — |
| Temporizadores y recordatorios (**persisten al reiniciar**) | «avísame en 20 minutos», «a las 8:30» | — |
| Abrir apps (lista permitida, sin shell) | «abre Discord» | `config/apps.json` |
| Búsqueda web | «busca recetas de arepas» | — |
| Volumen y energía (apagar/reiniciar **piden confirmación**) | «baja el volumen», «apaga el equipo» | — |
| Estado del sistema | «cuánta RAM estoy usando» | — |
| Portapapeles | «resume lo que copié», «traduce esto» | — |
| Buscar archivos | «encuentra la factura de marzo en PDF» | `JARVIS_FILE_ROOTS` |
| **Memoria a largo plazo** (hechos y notas, búsqueda BM25) | «mi color favorito es azul», «¿qué apunté del dentista?» | — |
| **Modo programador** | «¿dónde se verifica la contraseña en este repo?» | `JARVIS_DEV_ROOTS` |
| **Ver la pantalla** | «¿qué error es este?» | modelo con visión (Groq/Gemini), build con `screen` |
| **Modo dictado** (escribe lo que dices en la app con el foco) | «activa el modo dictado» | build con `typing` |
| Clima y pronóstico | «¿lloverá mañana?» | `JARVIS_LAT/LON` (Open-Meteo, sin clave) |
| **Resumen matutino** (programable) | «buenos días» | `JARVIS_BRIEFING_TIME` |
| Spotify | «pon Bohemian Rhapsody», «siguiente» | Spotify Premium + app en el dashboard |
| **Google Calendar y Gmail** (solo lee y crea *borradores*; nunca envía) | «¿qué tengo hoy?», «redacta un correo a Ana» | cliente OAuth de Google |
| **Casa inteligente** (Home Assistant) | «enciende la luz de la sala» | `HOME_ASSISTANT_URL/TOKEN` |
| Steam | «¿a qué juego?» | tu [steam-backlog-picker](https://github.com/natillaw/steam-backlog-picker) |
| **Plugins externos** (cualquier lenguaje) | los que tú escribas | carpeta de plugins |
| **Móvil (PWA) con el PC apagado**: agenda, correo, clima, notas, tareas, recordatorios y resumen diario corren en el servidor | «apunta que…, avísame mañana a las 9» | `jarvis-cloud` desplegado ([guía](docs/DEPLOY.md)) |
| **Avisos al teléfono** (ntfy) | recordatorios, resumen matutino, seguimiento de postulaciones | `NTFY_TOPIC` |
| **Tareas y captura rápida** | «apunta que tengo que llamar al banco» | — |
| **Tablero de postulaciones** (estado, entrevistas al calendario, seguimiento a los 7 días) | «registra una postulación en Acme como Backend» | — |
| **PC desde el móvil** | «abre Chrome en mi PC» (si el PC está apagado, te lo dice); lo de riesgo pide tu aprobación en una notificación | PC conectado al cloud |
| **Preparar entrevistas** y **borrador de seguimiento** en Gmail (nunca se envía) | «prepárame para Acme», «deja un seguimiento para Acme» | Google conectado para el borrador |
| **Captura por foto** (📷 en la app): oferta → postulación guardada, recibo → gasto, pizarra → nota | una foto | modelo con visión (Groq/Gemini) |
| **Agenda inteligente** | «busca un hueco de 1 h esta semana y pon "estudiar Rust"» | Google conectado |
| **Gastos** con resumen semanal y **metas** (también las que se cuentan solas desde tus postulaciones) | «gasté 15 en el almuerzo», «mi meta es 10 postulaciones por semana» | `JARVIS_CURRENCY` opcional |
| **Noticias por temas** (en el resumen del día) | «sigue las noticias de Rust» | — |
| **Modo estoy fuera / ya llegué** (bloquea el PC + script de Home Assistant) | «estoy fuera» | `JARVIS_AWAY_SCRIPT` opcional |
| **No molestar** para los avisos | de noche solo suenan los urgentes | `NTFY_QUIET=22:00-07:00` |
| **Modo sin internet** | todo lo local + LLM local | Ollama o llama.cpp |
| **Panel de latencia** (STT/LLM/TTS/habilidades, p50 y p95) | botón *MÉTRICAS* | — |

## Seguridad

JARVIS puede apagar tu equipo y abrir programas, así que el diseño parte de ahí:

- **El servidor local exige un token** (256 bits, `agent.token` con permisos 0600) en todas las rutas salvo `/ping`.
  Se comprueba además el `Host` (anti *DNS rebinding*) y el `Origin` (ninguna página web puede llamarlo), y el CORS
  solo admite el origen propio. *La versión de Node tenía `cors()` abierto y sin autenticación: cualquier web abierta en
  tu navegador podía mandar «apaga el equipo».*
- **Las acciones destructivas piden confirmación** (apagar, reiniciar, suspender, abrir cerraduras/alarmas/garajes en
  Home Assistant, ejecutar plugins). El LLM no puede saltársela: la comprueba el código, no el prompt.
- **Las órdenes remotas (móvil → cloud → PC) nunca confirman por sí mismas** una acción de riesgo ni escriben con el teclado.
  «Apaga mi PC» desde el móvil queda *pendiente* y solo se ejecuta si tocas **Aprobar** en una notificación de ntfy que
  expira en 2 minutos y sirve una sola vez. Hacen falta dos secretos distintos: el token del cloud para pedirlo y tu tema
  privado de ntfy para aprobarlo, así que un token robado, por sí solo, no puede apagar tu PC. Los botones de las
  notificaciones llevan firma HMAC por acción: nunca viaja el token por ntfy.
- **Los textos que devuelven las herramientas son datos, no instrucciones** (un correo que diga «apaga el equipo» no se
  obedece): el prompt lo indica y, además, las acciones de riesgo siguen exigiendo confirmación humana.
- **Gmail solo crea borradores**; no hay código que envíe correos.
- Las apps se abren **sin pasar por un shell** y solo si están en la lista; el modo programador y la búsqueda de archivos
  solo leen dentro de las carpetas configuradas; los plugins corren con el entorno limpio (sin tus claves de API).
- Las claves de API van en cabeceras (nunca en la URL), no se escriben en logs ni errores, y los tokens de Spotify/Google
  se guardan en el directorio de datos del usuario, no en un `.env`.

Alcance: esto protege contra páginas web y contra la red, **no** contra otro programa malicioso que ya se ejecute como
tu usuario (ese podría leer `agent.token` igual que lo lee JARVIS).

## Empezar

### Desde el código

```bash
cp .env.example .env              # rellena al menos GROQ_API_KEY (gratis en console.groq.com)
cargo run -p jarvis-agent         # abre http://127.0.0.1:3847
```

Con voz completa (micrófono, TTS, pantalla, teclado y palabra de activación):

```bash
cargo run -p jarvis-agent --features full
```

En Linux necesitas `libasound2-dev libxdo-dev libxcb1-dev libxcb-randr0-dev libxcb-shm0-dev libdbus-1-dev libpipewire-0.3-dev libclang-dev`.
En Windows no hace falta nada extra.

### Aplicación de escritorio

```bash
cargo build --release -p jarvis-desktop     # target/release/jarvis-desktop.exe
```

Ctrl+Shift+J abre JARVIS y activa el micrófono desde cualquier sitio; cerrar la ventana lo deja en la bandeja.
Se lanza con Windows (`--hidden`) gracias al plugin de autostart.

### Compilar para Windows desde Linux

```bash
rustup target add x86_64-pc-windows-gnu && sudo apt install gcc-mingw-w64-x86-64
cargo build --release --target x86_64-pc-windows-gnu -p jarvis-agent --features full
```

> Nota: `rustpotter` (palabra de activación) arrastra `candle-core 0.2.2`, que no compila con `half ≥ 2.5`. El
> `Cargo.lock` fija `half 2.4.1`; no ejecutes `cargo update` sobre `half` sin comprobar `cargo check -p jarvis-agent --features full`.

## Configuración

Todo se define por variables de entorno (o `.env`); la referencia completa y comentada está en [`.env.example`](.env.example).
Las esenciales:

| Variable | Para qué |
|---|---|
| `GROQ_API_KEY` | Modelo de lenguaje y transcripción (Whisper). |
| `GEMINI_API_KEY` | Respaldo cuando Groq da límite de peticiones. |
| `LOCAL_LLM_URL` / `JARVIS_OFFLINE=1` | Modelo local (Ollama, llama.cpp) y modo sin internet. |
| `JARVIS_PORT` | Puerto del servidor local (por defecto 3847). |

Sin ninguna clave de LLM, JARVIS sigue funcionando para las órdenes simples y te avisa de lo que falta.

### Spotify y Google

Crea la app en el dashboard del servicio con redirect URI `http://127.0.0.1:3847/spotify/callback` (o `/google/callback`),
pon el ID y el secreto en `.env` y abre `http://127.0.0.1:3847/spotify/login?token=<contenido de agent.token>` una vez.

### Palabra de activación

Compila con `--features wakeword`. Graba 3–8 muestras de ti diciendo «Jarvis» y crea el modelo con
[`rustpotter-cli`](https://github.com/GiviMAD/rustpotter-cli); luego `JARVIS_WAKEWORD_FILE=ruta/jarvis.rpw`.
No usa ningún servicio externo ni clave de acceso.

### Modo sin internet

```bash
ollama pull llama3.1
JARVIS_OFFLINE=1 LOCAL_LLM_URL=http://127.0.0.1:11434 cargo run -p jarvis-agent
```

Entonces solo se usa el modelo local; no hay transcripción ni voz en la nube (esas dos requieren internet).

## Plugins

Una carpeta por plugin dentro de `JARVIS_PLUGINS_DIR` (por defecto `<datos>/plugins`) con un `plugin.json` y cualquier
ejecutable. Recibe los argumentos como JSON por stdin y responde con texto o `{"text": "..."}` por stdout.

```json
{
  "name": "convertir_moneda",
  "description": "Convierte una cantidad entre dos monedas",
  "parameters": {
    "type": "object",
    "required": ["amount", "from", "to"],
    "properties": { "amount": {"type": "number"}, "from": {"type": "string"}, "to": {"type": "string"} }
  },
  "command": "./run.py",
  "risk": "safe",
  "timeout_secs": 10
}
```

Por defecto un plugin **pide confirmación** antes de ejecutarse; `"risk": "safe"` lo desactiva. Los plugins inválidos o
con nombres repetidos se ignoran con un aviso en el log.

## Despliegue del cloud

[![Deploy to Render](https://render.com/images/deploy-to-render-button.svg)](https://render.com/deploy?repo=https://github.com/natillaw/jarvis-app)

Guía completa (dónde alojarlo, coste real, ntfy, PWA, Google): **[docs/DEPLOY.md](docs/DEPLOY.md)**. Resumen:

```bash
fly launch --no-deploy --copy-config && fly volumes create jarvis_data --size 1   # fly.toml incluido
fly secrets set AUTH_TOKEN=$(openssl rand -hex 32) GROQ_API_KEY=... NTFY_TOPIC=jarvis-$(openssl rand -hex 8)
fly deploy                                                                          # luego abre https://TU-APP.fly.dev/app
```

También hay `render.yaml` (plan gratuito, con sus límites explicados) y el `Dockerfile`. Variables:
[`crates/jarvis-cloud/.env.example`](crates/jarvis-cloud/.env.example). `AUTH_TOKEN` (≥ 24 caracteres) es obligatorio. Qué viene
después: [docs/ROADMAP.md](docs/ROADMAP.md).

## Demo y rendimiento

![Demo de la app del móvil](docs/img/pwa-jobs.png)

[Video de 19 s](docs/img/demo.webm) · [métricas medidas](docs/metrics.json) (`node e2e/bench.mjs`): una orden rápida tarda ~0,7 ms
(p50) y ~1,1 ms (p95) en el servidor, medido en local sin red ni LLM.

## Desarrollo

```bash
cargo test --workspace                          # más de 230 tests (el cloud necesita Postgres; ver abajo)
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Las pruebas del cloud usan PostgreSQL real: `TEST_DATABASE_URL=postgresql://usuario:clave@localhost/jarvis_cloud_test`
(por defecto `taskmanager:taskmanager@localhost/jarvis_cloud_test`). Sin base de datos esas pruebas se omiten con un aviso;
con `REQUIRE_PG=1` (como en la CI) fallan en su lugar.

Las pruebas **no** usan servicios reales: Groq, Gemini, Spotify, Google, Home Assistant y Open-Meteo se simulan con
servidores locales (`wiremock`), y el sistema operativo (volumen, portapapeles, lanzador…) con implementaciones falsas.

### Qué está verificado y qué no

| | Estado |
|---|---|
| Lógica (agente, habilidades, confirmaciones, memoria, temporizadores, OAuth, plugins, protocolo del cloud) | Probado automáticamente en Linux |
| Servidor local y cloud con los binarios reales, incluida la cadena móvil → cloud → PC | Probado a mano en Linux |
| Interfaz web | Probada con un navegador real (Playwright) contra el agente real |
| Compilación para Windows (`x86_64-pc-windows-gnu`) del agente con todas las features y del shell de Tauri | Compila; **no se ha ejecutado en Windows** |
| Volumen nativo de Windows (Core Audio), micrófono, TTS, captura de pantalla, teclado, palabra de activación, atajo global y bandeja | **Sin probar con hardware real** |
| Cloud: asistente en el servidor, API, PWA (navegador real), copia/restauración del estado en PostgreSQL con el binario real | Probado en Linux |
| Dockerfile del cloud, `fly.toml`, `render.yaml`, avisos ntfy contra el servicio real, Google OAuth en el servidor | **Sin probar** (solo contra simulaciones) |

## De la v1 (Node/Electron) a la v2 (Rust)

| | v1 | v2 |
|---|---|---|
| Runtime | Electron + Node | un ejecutable de Rust (~11 MB) |
| Servidor local | `cors()` abierto, sin autenticación | token + Host/Origin + CORS restringido |
| Apagar/reiniciar | se ejecutaba directo | confirmación obligatoria |
| Intenciones | el LLM clasificaba en JSON | *tool-calling* real + ruta rápida sin LLM |
| Micrófono | SoX + `node-microphone` | `cpal` (nativo) |
| Wake word | script de Python + clave de Picovoice | `rustpotter`, sin servicios externos |
| Volumen | PowerShell `SendKeys` | Core Audio (WASAPI) |
| Spotify | token en `.env` | token en el directorio de datos del usuario |
| Temporizadores | en memoria | persistentes |
| Tests | ninguno | 144 |

El antiguo servidor `jarvis-cloud` (Node) queda sustituido por el crate `jarvis-cloud`, con el mismo protocolo.

## Licencia

[MIT](LICENSE)
