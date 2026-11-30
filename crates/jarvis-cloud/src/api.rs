//! API de la app del móvil: órdenes al asistente del servidor, tareas, postulaciones y estado.
//! Todo lo de aquí exige el token del cloud salvo el callback de Google (protegido por `state` + PKCE).

use crate::app::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use jarvis_core::agent::Origin;
use jarvis_core::board::{JobStatus, JobUpdate};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

type Shared = State<Arc<AppState>>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/command", post(command))
        .route("/api/status", get(status))
        .route("/api/export", get(export))
        .route("/api/metrics", get(metrics))
        .route("/api/tasks", get(tasks))
        .route("/api/tasks/{id}/done", post(task_done))
        .route("/api/jobs", get(jobs))
        .route("/api/jobs/{id}/status", post(job_status))
        .route("/api/google/url", get(google_url))
}

/// Cuerpo máximo de una subida de foto (la imagen decodificada admite 1,5 MB; en base64 y JSON ocupa ~2 MB).
pub const MAX_UPLOAD_BODY: usize = 2_300_000;

pub fn upload_routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/capture", post(capture))
}

/// Botones de las notificaciones (`/a/{kind}/{id}/{exp}/{firma}`): sin Bearer, los autoriza la firma HMAC. Cada intento con
/// firma inválida cuenta para el bloqueo por IP.
pub fn action_routes() -> Router<Arc<AppState>> {
    Router::new().route("/a/{kind}/{id}/{exp}/{sig}", post(action))
}

async fn action(
    State(s): Shared,
    crate::app::ConnectInfoOpt(ip): crate::app::ConnectInfoOpt,
    Path((kind, id, exp, sig)): Path<(String, String, i64, String)>,
) -> Response {
    if ip.is_some_and(|ip| s.limiter.is_blocked(ip)) {
        return (StatusCode::TOO_MANY_REQUESTS, "Demasiados intentos").into_response();
    }
    if !crate::actions::verify(&s.auth_token, &kind, &id, exp, &sig) {
        if let Some(ip) = ip {
            s.limiter.record_failure(ip);
        }
        return (StatusCode::FORBIDDEN, "Enlace no válido").into_response();
    }
    if exp < chrono::Utc::now().timestamp() {
        return (StatusCode::GONE, "Este botón caducó").into_response();
    }
    let Some(rt) = &s.runtime else { return no_runtime() };
    if matches!(kind.as_str(), "pcok" | "pcno") {
        // El toque del usuario llega al PC, que consume la aprobación (una sola vez) y ejecuta o cancela.
        let text = match s.relay.approve(&id, kind == "pcok", Duration::from_secs(20)).await {
            Ok(v) => v["text"].as_str().unwrap_or("Hecho").to_string(),
            Err(e) => e,
        };
        let ntfy = s.health.ntfy.lock().unwrap().clone();
        if let Some(n) = ntfy {
            let _ = n.send(&jarvis_core::notify::Push::new(if kind == "pcok" { "Aprobado" } else { "Rechazado" }, text.clone(), 4)).await;
        }
        return text.into_response();
    }
    let text = match (kind.as_str(), id.parse::<u64>()) {
        ("done", Ok(n)) => match jarvis_core::skills::tasks::complete_and_reschedule(&rt.ctx, n) {
            Ok(Some((t, Some(_)))) => format!("Hecho. Racha: {}", t.completions),
            Ok(Some(_)) => "Hecho".to_string(),
            Ok(None) => "Esa tarea ya no existe".to_string(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        },
        ("snooze", Ok(n)) => match jarvis_core::skills::tasks::snooze(&rt.ctx, n, 3600) {
            Ok(Some(_)) => "Pospuesto 1 hora".to_string(),
            Ok(None) => "Esa tarea ya está hecha o no existe".to_string(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        },
        ("job", Ok(n)) => match rt.ctx.jobs.update(n, JobUpdate { notes: Some("seguimiento enviado".into()), ..Default::default() }) {
            Ok(Some(_)) => "Anotado: reinicié el contador de 7 días".to_string(),
            Ok(None) => "Esa postulación ya no existe".to_string(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        },
        _ => return (StatusCode::NOT_FOUND, "Acción desconocida").into_response(),
    };
    text.into_response()
}

/// El callback lo abre Google, que no puede mandar nuestro Bearer: lo protege el `state` aleatorio y PKCE.
pub fn oauth_routes() -> Router<Arc<AppState>> {
    Router::new().route("/google/callback", get(google_callback))
}

fn no_runtime() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "El asistente del servidor no está activo"}))).into_response()
}

#[derive(Deserialize)]
struct CommandBody {
    text: Option<String>,
}

/// Una orden al asistente completo del servidor. Siempre es origen remoto: nada que pida confirmación se ejecuta.
async fn command(State(s): Shared, Json(b): Json<CommandBody>) -> Response {
    let Some(rt) = &s.runtime else { return no_runtime() };
    let Some(text) = b.text.as_deref().map(str::trim).filter(|t| !t.is_empty() && t.chars().count() <= 1000) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Falta 'text' o es demasiado largo"}))).into_response();
    };
    let r = rt.agent.process_from(text, Origin::Remote).await;
    Json(json!({"text": r.text, "language": r.language, "source": r.source, "actions": r.actions})).into_response()
}

/// Latencia por etapa (p50/p95) de lo que ha ejecutado el asistente del servidor.
async fn metrics(State(s): Shared) -> Response {
    let Some(rt) = &s.runtime else { return no_runtime() };
    Json(json!({"stages": rt.metrics.snapshot()})).into_response()
}

async fn status(State(s): Shared) -> Json<Value> {
    let Some(rt) = &s.runtime else { return Json(json!({"assistant": false, "pc_online": s.agent_online()})) };
    Json(json!({
        "assistant": true,
        "pc_online": s.agent_online(),
        "google": rt.integrations.google.as_ref().map(|g| g.is_logged_in()),
        "push": rt.config.ntfy.is_some(),
        "briefing_time": rt.config.briefing_time.map(|t| t.format("%H:%M").to_string()),
        "skills": rt.agent.registry().names(),
    }))
}

#[derive(Deserialize)]
struct CaptureBody {
    image: Option<String>,
    hint: Option<String>,
}

/// Foto → postulación guardada, gasto o nota. El modelo solo devuelve JSON; el código decide qué se crea.
async fn capture(State(s): Shared, Json(b): Json<CaptureBody>) -> Response {
    use jarvis_core::error::SkillError;
    let Some(rt) = &s.runtime else { return no_runtime() };
    let Some(image) = b.image.as_deref().filter(|i| !i.is_empty()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Falta 'image'"}))).into_response();
    };
    match jarvis_core::capture::capture_image(&rt.ctx, image, b.hint.as_deref().unwrap_or("")).await {
        Ok(c) => Json(c).into_response(),
        Err(e @ SkillError::Invalid(_)) => (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))).into_response(),
        Err(e @ SkillError::NotConfigured(_)) => {
            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": format!("Falta configurar {}", e.to_string().trim_start_matches("no configurado: "))})))
                .into_response()
        }
        Err(e) => {
            tracing::warn!("captura: {e}");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": "No pude analizar la foto"}))).into_response()
        }
    }
}

/// Todos tus datos del servidor en un JSON (copia de seguridad y portabilidad). No incluye tokens de Google/Spotify.
async fn export(State(s): Shared) -> Response {
    let Some(rt) = &s.runtime else { return no_runtime() };
    let body = json!({
        "exported_at": chrono::Utc::now(),
        "tasks": rt.ctx.tasks.list(true),
        "applications": rt.ctx.jobs.list(None),
        "timers": rt.ctx.timers.list(),
        "memory": rt.ctx.memory.list(None, 10_000),
    });
    ([("content-disposition", "attachment; filename=\"jarvis-export.json\"")], Json(body)).into_response()
}

async fn tasks(State(s): Shared) -> Response {
    let Some(rt) = &s.runtime else { return no_runtime() };
    Json(json!({"tasks": rt.ctx.tasks.list(false)})).into_response()
}

async fn task_done(State(s): Shared, Path(id): Path<u64>) -> Response {
    let Some(rt) = &s.runtime else { return no_runtime() };
    match rt.ctx.tasks.complete(id) {
        Ok(true) => Json(json!({"ok": true})).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({"error": "Tarea no encontrada"}))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn jobs(State(s): Shared) -> Response {
    let Some(rt) = &s.runtime else { return no_runtime() };
    let counts: serde_json::Map<String, Value> =
        rt.ctx.jobs.counts().into_iter().map(|(st, n)| (serde_json::to_value(st).unwrap().as_str().unwrap().to_string(), json!(n))).collect();
    Json(json!({"applications": rt.ctx.jobs.list(None), "counts": counts})).into_response()
}

#[derive(Deserialize)]
struct StatusBody {
    status: String,
}

async fn job_status(State(s): Shared, Path(id): Path<u64>, Json(b): Json<StatusBody>) -> Response {
    let Some(rt) = &s.runtime else { return no_runtime() };
    let Some(status) = JobStatus::parse(&b.status) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Estado no válido"}))).into_response();
    };
    match rt.ctx.jobs.update(id, JobUpdate { status: Some(status), ..Default::default() }) {
        Ok(Some(a)) => Json(json!(a)).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({"error": "Postulación no encontrada"}))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

// ───────────────────────── Google OAuth en el servidor ─────────────────────────

/// La app pide la URL con su token (cabecera Bearer) y navega a ella: el token nunca viaja en una URL.
async fn google_url(State(s): Shared) -> Response {
    match s.runtime.as_ref().and_then(|rt| rt.integrations.google.as_ref()) {
        Some(g) => Json(json!({"url": g.begin_login()})).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({"error": "Google no está configurado (GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET y GOOGLE_REDIRECT_URI)"})))
            .into_response(),
    }
}

fn done_page(ok: bool, detail: &str) -> Response {
    let msg = if ok { "Google conectado. Ya puedes cerrar esta pestaña.".to_string() } else { format!("No se pudo conectar Google: {}", html_escape(detail)) };
    (
        StatusCode::OK,
        [("content-type", "text/html; charset=utf-8")],
        format!("<!doctype html><meta charset=utf-8><title>JARVIS</title><body style=\"font-family:sans-serif;padding:2rem\"><h2>{msg}</h2>"),
    )
        .into_response()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

async fn google_callback(State(s): Shared, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(g) = s.runtime.as_ref().and_then(|rt| rt.integrations.google.as_ref()) else { return done_page(false, "Google no está configurado") };
    if let Some(e) = q.get("error") {
        return done_page(false, e);
    }
    match (q.get("code"), q.get("state")) {
        (Some(code), Some(state)) => match g.complete_login(code, state).await {
            Ok(()) => done_page(true, ""),
            Err(e) => done_page(false, &e.to_string()),
        },
        _ => done_page(false, "faltan parámetros"),
    }
}
