# Pendientes para cuando estés en casa

Todo lo que **no** se pudo hacer desde la nube (necesita tus cuentas, tu teléfono o tu PC), en el orden recomendado.
Marca cada casilla al terminar. Los pasos detallados de despliegue están en [DEPLOY.md](DEPLOY.md).

> **Nunca pegues claves en archivos del repositorio.** Van solo en las variables de entorno de Render/Fly o en tu `.env` local
> (que está en `.gitignore`).

## 1. Seguridad: rota lo que se pegó en el chat
- [ ] **Groq:** https://console.groq.com/keys → borra la clave que compartiste en la conversación y crea otra.
- [ ] **Neon:** en tu proyecto → *Connect* → **Reset password** (la contraseña salió en capturas del chat) y usa la nueva en `DATABASE_URL`
      (sin `&channel_binding=require` al final).

## 2. Desplegar el servidor (≈ 15 min, desde el móvil o el PC)
- [ ] Botón **Deploy to Render** del README (o Fly: [DEPLOY.md](DEPLOY.md) §2). Variables: `DATABASE_URL`, `GROQ_API_KEY`, `NTFY_TOPIC`
      (largo y secreto), `TZ` (p. ej. `America/Panama`); deja que Render genere `AUTH_TOKEN` y `JARVIS_SECRET_KEY`.
- [ ] Opcionales útiles: `JARVIS_BRIEFING_TIME=07:30`, `JARVIS_LAT`/`JARVIS_LON`/`JARVIS_CITY` (clima), `NTFY_QUIET=22:00-07:00`, `JARVIS_CURRENCY`.
- [ ] Comprueba `https://TU-SERVICIO.onrender.com/health` → debe decir `"status":"ok"`. Si dice `degraded`, mira `problems`.
- [ ] Abre `/app`, pega el `AUTH_TOKEN` (panel de Render → Environment) y «Añadir a pantalla de inicio».
- [ ] **Anota el `AUTH_TOKEN` y la `JARVIS_SECRET_KEY` en tu gestor de contraseñas.** Si pierdes la segunda hay que reconectar Google.

## 3. Avisos y que no se duerma
- [ ] App **ntfy** en el móvil → suscríbete al mismo `NTFY_TOPIC`. Prueba: dile a Jarvis «avísame en 1 minuto».
- [ ] Verifica los **botones** del aviso (Hecha / Posponer 1 h): requieren que el servidor conozca su URL pública (`JARVIS_PUBLIC_URL`, o Render/Fly la deducen).
- [ ] [UptimeRobot](https://uptimerobot.com): monitor HTTP sobre `/health` cada 5 min (o *Keyword* buscando `"status":"ok"`).
- [ ] Respaldo: en GitHub → Settings → Secrets and variables → Actions → **Variables** → `JARVIS_URL` = tu URL de Render.
- [ ] (Opcional) Settings → Pages → Source: **GitHub Actions** para publicar la página de portafolio (`docs/index.html`).

## 4. Google (agenda, borradores de Gmail, huecos libres, novedades de empleo)
- [ ] https://console.cloud.google.com → proyecto → habilita *Calendar API* y *Gmail API*.
- [ ] Pantalla de consentimiento: **En producción** (si no, el token caduca a los 7 días).
- [ ] Cliente OAuth **Aplicación web**; redirect `https://TU-SERVICIO/google/callback`.
- [ ] En Render: `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GOOGLE_REDIRECT_URI`. En la app: Ajustes → **Conectar Google**.
- [ ] Prueba: «¿qué tengo hoy?», «busca un hueco de 1 hora esta semana», «revisa mis postulaciones».
- [ ] Para el borrador de seguimiento, dale a Jarvis el correo de contacto: «actualiza Acme con contacto rrhh@acme.com».

## 5. En el PC
- [ ] Actualiza la app de Claude (Windows) y deja **Remote Control** encendido; añade una carpeta normal (no `System32`) si quieres que una sesión en la nube lo use.
- [ ] `.env` del PC: `CLOUD_HTTP_URL=https://TU-SERVICIO.onrender.com` y el mismo `AUTH_TOKEN`. Arranca el agente y comprueba en la app: Ajustes → **PC conectado**.
- [ ] Prueba «abre Chrome en mi PC» desde el móvil, y **«apaga mi PC»**: debe llegar una notificación *Aprobar / Rechazar* (rechaza la primera vez).
- [ ] **Probar el `.exe` en Windows** (`cargo build --release -p jarvis-agent --features full` o el artefacto de la CI): volumen, micrófono, TTS, captura de pantalla, atajo `Ctrl+Shift+J` y bandeja. **Nunca se ha ejecutado en un Windows real.**
- [ ] Instalador: GitHub → Actions → **Instalador de Windows** → Run workflow; instala el `.exe`/`.msi` resultante y prueba que arranca con Windows.
- [ ] (Opcional) Home Assistant: crea los scripts `script.jarvis_fuera` / `script.jarvis_regreso` (que **no** abran cerraduras) y define `JARVIS_AWAY_SCRIPT` / `JARVIS_BACK_SCRIPT` en el `.env` del PC.

## 6. Verificaciones que solo se pueden hacer con servicios reales
Se probaron contra simulaciones, no contra el servicio de verdad:
- [ ] El **Dockerfile** construye (`docker build -f crates/jarvis-cloud/Dockerfile -t jarvis-cloud .`) y arranca en Render/Fly.
- [ ] ntfy real: llegan el recordatorio, el resumen matutino, el seguimiento, y funcionan los botones (en Android/iOS).
- [ ] Google OAuth real en el servidor; el token sigue válido pasados 8 días (confirma que la pantalla está «En producción»).
- [ ] Captura por foto con el modelo de visión real (Groq `llama-4-scout`): una oferta, un recibo y una pizarra.
- [ ] Voz del navegador en tu móvil (Chrome/Safari) con la PWA instalada.
- [ ] Noticias por temas con Google Noticias (RSS no oficial; si cambia el formato, el resumen simplemente las omite).

## Cosas que quedaron fuera a propósito
- **Envío automático de correos:** no existe y no se añadirá (solo borradores).
- **Embeddings para las notas:** no compensan hasta tener cientos.
- **Una sola memoria (`/chat` antiguo vs. asistente):** pendiente de unificar; ver [ROADMAP.md](ROADMAP.md).
