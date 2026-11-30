# Poner JARVIS en la nube (y en el teléfono)

El servidor `jarvis-cloud` corre las habilidades que **no** dependen del PC —agenda, correo (solo borradores), clima,
notas, tareas, temporizadores, resumen diario, tablero de empleo— y manda los avisos al teléfono con [ntfy](https://ntfy.sh).
Lo que sí necesita el PC (abrir apps, volumen, pantalla) viaja por el relé: el PC se conecta *hacia fuera* al servidor, y si
está apagado Jarvis te lo dice en vez de fallar.

```
Teléfono (PWA /app) ──HTTPS──► jarvis-cloud ──ntfy──► notificación en el móvil
                                    │   ▲
                                    │   └── estado: PostgreSQL o volumen
                                    └──WebSocket──► PC (solo si está encendido)
```

## 1. Dónde alojarlo

Lo importante: **el servidor tiene que estar siempre despierto** (un recordatorio a las 7:00 no suena si la máquina duerme)
y **su estado tiene que sobrevivir a reinicios** (temporizadores, tareas, postulaciones, tokens de Google).
Comprobado en noviembre de 2026:

| Opción | Coste | Despierto 24/7 | Estado | Veredicto |
|---|---|---|---|---|
| **Fly.io** (`fly.toml` incluido) | ~2–4 USD/mes ([precios](https://fly.io/docs/about/pricing/)); sin plan gratis para cuentas nuevas | Sí (`auto_stop_machines = "off"`) | Volumen en `/data` | **La recomendada**: simple, fiable, barata |
| **Render gratis** (`render.yaml` incluido) | 0 | Solo con un ping externo: [se duerme a los 15 min](https://render.com/docs/free) | Disco efímero → se guarda en Postgres | Sirve para probar. Usa Neon/Supabase: [el Postgres gratis de Render caduca a los 30 días](https://render.com/changelog/free-postgresql-instances-now-expire-after-30-days-previously-90) |
| **Oracle Cloud «Always Free»** | 0 | Sí | Disco de la VM | Arriesgada: [recortó el plan ARM](https://linuxiac.com/?p=214114) y [recupera las VM «inactivas»](https://docs.oracle.com/iaas/Content/FreeTier/resourceref.htm); el alta suele rechazar tarjetas |
| VPS barato (Hetzner, etc.) + Docker | ~4 USD/mes | Sí | Disco de la VM | Buena si ya sabes administrar un servidor |

> El estado se guarda siempre en archivos dentro de `JARVIS_DATA_DIR`. Si defines `DATABASE_URL`, además se copia a
> PostgreSQL cada 20 s (y al apagarse) y se restaura al arrancar con un disco vacío. Con `JARVIS_SECRET_KEY` esas copias van
> **cifradas**. Esto se probó con el binario real: se borró el disco, se reinició y volvieron los temporizadores.

## 2. Fly.io (recomendado)

```bash
curl -L https://fly.io/install.sh | sh && fly auth login
fly launch --no-deploy --copy-config            # elige un nombre único; edita app/region/TZ en fly.toml si hace falta
fly volumes create jarvis_data --size 1
fly secrets set AUTH_TOKEN=$(openssl rand -hex 32) JARVIS_SECRET_KEY=$(openssl rand -hex 32) \
  GROQ_API_KEY=... NTFY_TOPIC=jarvis-$(openssl rand -hex 8) JARVIS_LAT=... JARVIS_LON=... JARVIS_CITY=...
fly deploy
```

Guarda el `AUTH_TOKEN` en tu gestor de contraseñas al generarlo (es la clave de la app). Comprueba: `curl https://TU-APP.fly.dev/health`.

## 3. Render gratis (0 USD, todo desde el navegador del móvil)

**Qué cambia si se duerme:** al abrir la app, el servidor despierta solo (la app muestra «Despertando el servidor…» y reintenta, ~1 min).
Lo que hace por su cuenta se protege así: el resumen matutino, si el servidor despierta tarde, se envía igualmente (hasta 5 h
después de la hora, una vez al día; se recuerda en disco/Postgres para no repetirlo), y un recordatorio vencido llega al despertar
marcado como «perdido». Para que casi nunca duerma, usa el ping gratuito del paso 4.

1. Crea una base gratuita en [Neon](https://neon.tech) (o Supabase) y copia su cadena `DATABASE_URL`. **No uses el Postgres gratis de Render**: caduca a los 30 días.
2. Pulsa el botón **Deploy to Render** del README (usa `render.yaml`; el repositorio debe tener ese archivo en su rama principal). Rellena `GROQ_API_KEY`, `DATABASE_URL` y `NTFY_TOPIC`. `AUTH_TOKEN` y `JARVIS_SECRET_KEY` se generan solos: cópialos del panel de Render (Environment).
3. Cuando termine el primer despliegue, abre `https://TU-SERVICIO.onrender.com/app` y pega el `AUTH_TOKEN`.
4. **Mantenerlo despierto:** en [UptimeRobot](https://uptimerobot.com) crea un monitor HTTP gratis sobre `https://TU-SERVICIO.onrender.com/health` cada 5 minutos. Las 750 horas gratuitas de Render al mes alcanzan para un servicio encendido todo el mes.
   **Respaldo sin cuenta nueva:** el workflow `keepalive.yml` hace lo mismo desde GitHub. Actívalo en el repo: Settings → Secrets and variables → Actions → *Variables* → `JARVIS_URL` = tu URL de Render (solo corre desde `main`; GitHub puede retrasarlo, por eso conviene tener los dos).
5. Un reinicio o despliegue puede ocurrir en cualquier momento: el estado se restaura desde la base (pérdida máxima: 20 s).

## 3b. Variables que activan funciones

| Variable | Qué activa |
|---|---|
| `JARVIS_PUBLIC_URL` | Los **botones** de los avisos (Hecha, Posponer, Ya respondí) y la **aprobación** de acciones del PC. Render y Fly la deducen solos (`RENDER_EXTERNAL_URL` / `FLY_APP_NAME`). |
| `NTFY_QUIET=22:00-07:00` | **No molestar**: de noche solo suenan los recordatorios que pusiste tú (prioridad alta); el resto espera y sale como un solo resumen. |
| `JARVIS_CURRENCY` | Símbolo para los gastos (por defecto `$`). |
| `JARVIS_AWAY_SCRIPT` / `JARVIS_BACK_SCRIPT` | Scripts de Home Assistant para «estoy fuera» / «ya llegué» (solo en el PC; ver `.env.example`). |

`/health` muestra `status: ok|degraded` con el estado de Postgres, de la copia del estado y de los avisos. Es un buen blanco para un monitor
con palabra clave (UptimeRobot: «Keyword monitor» buscando `"status":"ok"`); sigue respondiendo 200 aunque algo falle, para no tumbar el servicio.

## 4. Avisos en el teléfono (ntfy)

1. Instala la app **ntfy** (Android/iOS) y suscríbete al tema que pusiste en `NTFY_TOPIC`.
2. Ese tema **es la contraseña**: quien lo conozca puede leer tus avisos. Por eso el servidor exige ≥ 12 caracteres y solo letras/números/`-`/`_`. No lo publiques.
3. Prueba: `curl -d "hola" ntfy.sh/TU_TEMA`. Después dile a Jarvis «avísame en 1 minuto».
4. ¿Quieres privacidad total? Monta tu propio servidor ntfy y define `NTFY_URL` y `NTFY_TOKEN`.

## 5. La app del móvil (PWA)

Abre `https://TU-SERVIDOR/app` en el teléfono, pega el `AUTH_TOKEN` y usa *Añadir a pantalla de inicio*.
Voz: usa el reconocimiento del navegador (Chrome/Edge/Safari; Firefox solo permite escribir). **En Chrome el audio
se procesa en servidores de Google**; si eso te importa, escribe. Respuestas en voz alta: Ajustes → «Leer respuestas».

## 6. Google (agenda y borradores de Gmail)

1. Google Cloud Console → crea un proyecto → habilita *Calendar API* y *Gmail API*.
2. *Credenciales → ID de cliente de OAuth → **Aplicación web***. URI de redirección: `https://TU-SERVIDOR/google/callback`.
3. Pantalla de consentimiento: **ponla en «En producción»**. Si se queda en «Pruebas», Google [caduca el token a los 7 días](https://developers.google.com/identity/protocols/oauth2#expiration) y Jarvis dejará de ver tu agenda cada semana. (Al ser solo para ti, saldrá el aviso «app no verificada»: *Avanzado → Continuar*.)
4. Define `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GOOGLE_REDIRECT_URI` y `JARVIS_SECRET_KEY` (el servidor se niega a arrancar con Google sin esa clave).
5. En la app: Ajustes → **Conectar Google**.

Con Google conectado también funcionan: huecos libres en la agenda, novedades de empleo en el resumen y el borrador de seguimiento. Gmail sigue siendo solo lectura + **borradores**: no existe código que envíe correos, ni en el PC ni en el servidor.

## 7. Conectar el PC

En el `.env` del PC: `CLOUD_HTTP_URL=https://TU-SERVIDOR` y el mismo `AUTH_TOKEN`. Las órdenes que llegan por aquí son
*remotas*: nunca confirman por sí mismas una acción de riesgo ni escriben con el teclado. Si pides «apaga mi PC» desde el móvil,
te llega una notificación con **Aprobar / Rechazar** (caduca en 2 minutos, sirve una vez); necesita `NTFY_TOPIC` y la URL pública.

## Seguridad: qué protege y qué no

- Todo `/api/*` exige el token (comparación en tiempo constante); 10 fallos desde una IP bloquean esa IP un minuto.
- La PWA se sirve con CSP estricta (sin scripts en línea ni terceros) y todo el contenido dinámico entra con `textContent`:
  lo que diga un correo o una web no ejecuta código (probado con un navegador real).
- Los tokens de Google/Spotify se guardan cifrados (AES-256-GCM) en disco y en la base. **Si pierdes `JARVIS_SECRET_KEY`** hay que reconectar Google (el servidor no borra nada: se niega a abrir lo que no puede descifrar).
- El servidor del cloud ve tus tareas, notas y correos consultados, y el proveedor de LLM ve lo que le preguntas. Es un asistente personal de **un** usuario: no lo compartas.
- Un texto malicioso en un correo no puede mandar correos (no hay envío) ni apagar el PC: pedirlo exigiría además tu toque en una notificación firmada y de 2 minutos.
- Las fotos se interpretan con el modelo de visión pero este solo devuelve un JSON; el código decide qué se crea (oferta, gasto o nota). El texto de la foto no pasa por el agente.
- **Sin probar en producción:** no se ha desplegado en Fly/Render ni construido el Dockerfile en esta sesión (no había daemon de Docker); sí se ejecutó el binario real contra PostgreSQL.
