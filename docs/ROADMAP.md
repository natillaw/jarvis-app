# Hoja de ruta de JARVIS

Estado de cada idea y qué cambiaría respecto al plan original. ✅ hecho y probado · 🟡 parcial · ⬜ pendiente.

## Nube y teléfono

| Idea | Estado | Cómo quedó / qué cambia |
|---|---|---|
| Habilidades sin PC en el servidor (agenda, correo, clima, notas, temporizadores, resumen) | ✅ | `jarvis-cloud` ejecuta el mismo `jarvis-core` con el perfil `Cloud`: las habilidades del PC **no se registran**, así que el LLM ni las ofrece. |
| Notificaciones al móvil | ✅ | **ntfy** (no hace falta Telegram: no exige crear un bot ni dar tu número, y es una sola petición HTTP). Telegram sería útil solo si quieres *responder* desde el chat. |
| PWA instalable con voz | ✅ | `/app`. Voz del navegador (Web Speech); en Chrome el audio pasa por Google. Alternativa futura: enviar el audio al servidor y transcribir con Whisper de Groq (ya está en el agente), más privado pero consume cuota. |
| Lo del PC, por el relé | ✅ | El LLM del cloud tiene la habilidad `pc`; si el PC está apagado lo explica. |
| Tokens de Google cifrados, Gmail solo borradores | ✅ | AES-256-GCM con `JARVIS_SECRET_KEY`; el servidor no arranca con Google sin clave. |
| Estado que sobrevive a reinicios | ✅ | Archivos + copia cifrada en PostgreSQL (necesario en hosts de disco efímero). |

**Cambio importante respecto a la idea:** «gratis» y «24/7» chocan. Render gratis se duerme y Oracle recortó su plan; la opción
recomendada es Fly.io (~2–4 USD/mes). Ver [DEPLOY.md](DEPLOY.md).

## Búsqueda de empleo

| Idea | Estado | Cómo quedó / qué cambia |
|---|---|---|
| Tablero de postulaciones | ✅ | Estados, notas, cambio de estado desde la app o por voz, y novedades detectadas en Gmail. |
| Alimentarlo desde Gmail | ✅ | `jobs scan` («revisa mis postulaciones») y el resumen matutino. En vez de clasificar todo el buzón con el LLM (caro, falla con correos raros y manda tu correo a un tercero), buscar con consultas de Gmail acotadas (`from:` de portales como LinkedIn/Greenhouse/Lever, asuntos «tu postulación», «entrevista», «lamentamos») y **proponer** el cambio de estado para que lo confirmes con un toque. El LLM solo ve asunto+remitente. |
| Borrador automático de respuesta | ✅ | Bajo demanda con la habilidad de correo («redacta una respuesta a…»); se decidió no hacerlo automático. Es seguro porque solo crea *borradores*. Mejor **bajo demanda** («responde al correo de Acme») que automático: redactar solo para cada correo gasta cuota y crea ruido en Gmail. |
| Recordatorio de seguimiento a los 7 días | ✅ | Aviso push una sola vez por postulación; el cambio de estado reinicia el contador. |
| Evento de entrevista en el calendario | ✅ | Al fijar `interview_at` se crea en Google Calendar (si está conectado). Falta detectarlo solo desde el correo (ver arriba). |

## Asistente en general

| Idea | Estado | Cómo quedó / qué cambia |
|---|---|---|
| Captura rápida con recordatorio | ✅ | «Apunta que… avísame mañana a las 9» → tarea + aviso en el móvil. |
| Briefing más completo | ✅ | Pendientes, postulaciones sin respuesta, novedades de empleo, agenda, correos sin leer, clima y notas. Pendiente: decidir *qué correos importan* (remitentes VIP). |
| Búsqueda en notas con citas | ✅ | BM25 con id y fecha en cada resultado y orden de citar la fuente. Embeddings solo si llegas a cientos de notas. |
| Hábitos y metas | ✅ | Hábito = tarea que se repite (diaria/semanal) con aviso y racha. «Metas» a más largo plazo: pendiente. |

## Calidad del proyecto (portafolio)

| Idea | Estado | Notas |
|---|---|---|
| Página que muestre qué hace | 🟡 | `docs/index.html` con capturas reales + workflow de GitHub Pages. Falta activar Pages (Settings → Pages → Source: GitHub Actions). |
| Instalador de Windows | 🟡 | Workflow `release.yml` (NSIS + MSI). **Sin ejecutar ni probar en un Windows real.** |
| Pruebas de extremo a extremo y métricas | 🟡 | Prueba del navegador contra el binario real (`e2e/pwa.mjs`) ya en la CI. Falta publicar las métricas (latencia p50/p95) en la página. |

## Segunda tanda (implementada)

| Idea | Estado | Cómo quedó |
|---|---|---|
| Preparar entrevistas | ✅ | `jobs prep`: reúne la postulación y tu memoria; el LLM redacta preguntas y puntos a destacar. |
| Seguimiento redactado | ✅ | El aviso de 7 días deja además un **borrador** en Gmail si conoces el correo de contacto (nunca se envía). |
| Acciones desde la notificación | ✅ | Botones Hecha / Posponer 1 h / Ya respondí con URL firmada (HMAC) por acción; el token nunca viaja por ntfy. |
| No molestar | ✅ | `NTFY_QUIET`: lo no urgente espera y sale como un solo resumen. |
| Captura por foto | ✅ | 📷 en la app: oferta → postulación *guardada*, recibo → gasto, pizarra → nota. El modelo solo devuelve JSON. |
| Agenda inteligente | ✅ | `calendar free`: huecos libres en tu jornada y reservar el primero. |
| Gastos | ✅ | Registro en centavos, resumen semanal/mensual y línea de los lunes en el resumen. |
| Metas | ✅ | Manuales o contadas solas desde el tablero; cuentan los periodos cumplidos. |
| Noticias por temas | ✅ | RSS de Google Noticias, en paralelo y con tope de tiempo dentro del resumen. |
| Aprobar acciones del PC desde el móvil | ✅ | Pendiente en el PC + notificación Aprobar/Rechazar de 2 min y un solo uso. |
| Modo «estoy fuera» | ✅ | Bloquea el PC y ejecuta un script de Home Assistant (solo `script.*`). |
| Métricas visibles | ✅ | `e2e/bench.mjs` → `docs/metrics.json` → tabla en la página. |
| Video de demo | ✅ | `e2e/demo.mjs` (Playwright) → `docs/img/demo.webm`. |
| `/health` con estado real | ✅ | Postgres, copia de estado y avisos; siempre 200. |

Lo que sigue **pendiente de ti** está en [PENDIENTES.md](PENDIENTES.md).

## Más recomendaciones (primera tanda)

1. **Probar de verdad lo que nunca se ha ejecutado**: Windows (volumen, micrófono, bandeja, atajo) y el Dockerfile. Es lo que más credibilidad da a un portafolio, y el README ya lo reconoce con honestidad.
2. ✅ **Copias exportables**: Ajustes → «Descargar mis datos» (JSON, sin tokens).
3. **Reintentos y registro de avisos**: guardar los avisos enviados y reintentar si ntfy falla (hoy se registra el error y los temporizadores no se reenvían).
4. **Webhook de Gmail (push) en vez de sondeo**, cuando exista la lectura automática de postulaciones: Pub/Sub de Gmail avisa al instante y no gasta cuota.
5. **Modo «no molestar»** y horario para los avisos (no sonar a las 3 a. m.).
6. **Un segundo canal de confirmación para acciones del PC** (por ejemplo, aprobar «apagar» desde el móvil con un toque en la notificación ntfy con botones de acción) en lugar de prohibirlas del todo.
7. **Observabilidad mínima del cloud**: `/health` con el estado de PostgreSQL, último envío de ntfy y última copia de estado; un monitor gratuito avisa si falla.
8. **Una sola memoria**: hoy conviven la memoria del chat antiguo (`/chat`, PostgreSQL) y la del asistente (`/api/command`, archivos). Unificarlas y retirar `/chat` cuando el PC y el móvil usen el asistente.
