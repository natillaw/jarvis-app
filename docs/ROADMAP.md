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
| Tablero de postulaciones | 🟡 | Hecho: tablero con estados, notas y cambio de estado desde la app o por voz. **Falta la alimentación automática desde correos.** |
| Alimentarlo desde Gmail | ⬜ | **Cambiaría el enfoque**: en vez de clasificar todo el buzón con el LLM (caro, falla con correos raros y manda tu correo a un tercero), buscar con consultas de Gmail acotadas (`from:` de portales como LinkedIn/Greenhouse/Lever, asuntos «tu postulación», «entrevista», «lamentamos») y **proponer** el cambio de estado para que lo confirmes con un toque. El LLM solo ve asunto+remitente. |
| Borrador automático de respuesta | ⬜ | Se puede, y es seguro porque solo crea *borradores*. Mejor **bajo demanda** («responde al correo de Acme») que automático: redactar solo para cada correo gasta cuota y crea ruido en Gmail. |
| Recordatorio de seguimiento a los 7 días | ✅ | Aviso push una sola vez por postulación; el cambio de estado reinicia el contador. |
| Evento de entrevista en el calendario | ✅ | Al fijar `interview_at` se crea en Google Calendar (si está conectado). Falta detectarlo solo desde el correo (ver arriba). |

## Asistente en general

| Idea | Estado | Cómo quedó / qué cambia |
|---|---|---|
| Captura rápida con recordatorio | ✅ | «Apunta que… avísame mañana a las 9» → tarea + aviso en el móvil. |
| Briefing más completo | ✅ | Ahora incluye pendientes y postulaciones sin respuesta, además de agenda, correos sin leer, clima y notas. Falta: *qué correos importan* (necesita criterio: remitentes frecuentes/VIP). |
| Búsqueda en notas con citas | 🟡 | Hay búsqueda BM25 sobre la memoria. Falta que la respuesta **cite** la nota (id/fecha). Los embeddings no compensan con pocas notas: primero citas, luego embeddings si hay cientos. |
| Hábitos y metas | ⬜ | **Lo juntaría con tareas**: un hábito es una tarea recurrente con registro. Evita otra habilidad con su propio almacén. |

## Calidad del proyecto (portafolio)

| Idea | Estado | Notas |
|---|---|---|
| Página que muestre qué hace | ⬜ | GitHub Pages desde `docs/` con capturas de la app de escritorio y de la PWA (los scripts de Playwright ya generan las capturas). |
| Instalador de Windows | ⬜ | Tauri genera MSI/NSIS con `cargo tauri build`; falta añadirlo a la CI y **probarlo en un Windows real** (nunca se ha ejecutado el `.exe`). |
| Pruebas de extremo a extremo y métricas | 🟡 | Hay pruebas de integración con binarios reales, Postgres y navegador. Falta meter la prueba del navegador en la CI y publicar las métricas (latencia p50/p95) en la página. |

## Más recomendaciones

1. **Probar de verdad lo que nunca se ha ejecutado**: Windows (volumen, micrófono, bandeja, atajo) y el Dockerfile. Es lo que más credibilidad da a un portafolio, y el README ya lo reconoce con honestidad.
2. **Copias de seguridad exportables**: un botón «descargar mis datos» (JSON) en la app. Con estado en servidor, es lo primero que se echa en falta.
3. **Reintentos y registro de avisos**: guardar los avisos enviados y reintentar si ntfy falla (hoy se registra el error y los temporizadores no se reenvían).
4. **Webhook de Gmail (push) en vez de sondeo**, cuando exista la lectura automática de postulaciones: Pub/Sub de Gmail avisa al instante y no gasta cuota.
5. **Modo «no molestar»** y horario para los avisos (no sonar a las 3 a. m.).
6. **Un segundo canal de confirmación para acciones del PC** (por ejemplo, aprobar «apagar» desde el móvil con un toque en la notificación ntfy con botones de acción) en lugar de prohibirlas del todo.
7. **Observabilidad mínima del cloud**: `/health` con el estado de PostgreSQL, último envío de ntfy y última copia de estado; un monitor gratuito avisa si falla.
8. **Una sola memoria**: hoy conviven la memoria del chat antiguo (`/chat`, PostgreSQL) y la del asistente (`/api/command`, archivos). Unificarlas y retirar `/chat` cuando el PC y el móvil usen el asistente.
