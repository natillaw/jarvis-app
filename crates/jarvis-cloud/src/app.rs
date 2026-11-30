//! Router HTTP y estado compartido.

use crate::chat::Chat;
use crate::limiter::FailureLimiter;
use crate::relay::Relay;
use crate::{api, pwa, ws};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use jarvis_core::runtime::Runtime;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::set_header::SetResponseHeaderLayer;

pub const MAX_MESSAGE_CHARS: usize = 4000;

/// Lo que `/health` informa además de «estoy vivo»: nada secreto, solo estados y edades.
#[derive(Default)]
pub struct Health {
    pub ntfy: Mutex<Option<Arc<jarvis_core::notify::Ntfy>>>,
    pub last_sync: crate::persist::SyncMark,
    pub started: Mutex<Option<std::time::Instant>>,
}

pub struct AppState {
    pub chat: Chat,
    pub auth_token: String,
    pub user_id: String,
    pub limiter: FailureLimiter,
    /// Relé hacia el agente del PC (si está conectado).
    pub relay: Relay,
    /// El asistente completo que corre en el servidor (habilidades sin PC). Sin él solo hay chat y relé.
    pub runtime: Option<Arc<Runtime>>,
    pub health: Arc<Health>,
}

impl AppState {
    pub fn new(chat: Chat, auth_token: String, user_id: String) -> Arc<Self> {
        Self::with_runtime(chat, auth_token, user_id, Relay::default(), None)
    }

    pub fn with_runtime(chat: Chat, auth_token: String, user_id: String, relay: Relay, runtime: Option<Arc<Runtime>>) -> Arc<Self> {
        Self::with_parts(chat, auth_token, user_id, relay, runtime, Arc::new(Health::default()))
    }

    /// Como `with_runtime`, con el estado de salud creado antes (para que las tareas de fondo lo alimenten).
    pub fn with_parts(chat: Chat, auth_token: String, user_id: String, relay: Relay, runtime: Option<Arc<Runtime>>, health: Arc<Health>) -> Arc<Self> {
        health.started.lock().unwrap().get_or_insert_with(std::time::Instant::now);
        Arc::new(Self { chat, auth_token, user_id, limiter: FailureLimiter::new(10, Duration::from_secs(60)), relay, runtime, health })
    }

    pub fn token_ok(&self, candidate: &str) -> bool {
        self.auth_token.as_bytes().ct_eq(candidate.as_bytes()).into()
    }

    pub fn agent_online(&self) -> bool {
        self.relay.online()
    }

    /// Envía una orden al agente y espera su resultado.
    pub async fn send_to_agent(&self, text: &str, timeout: Duration) -> Result<Value, String> {
        self.relay.send(text, timeout).await
    }
}

fn client_ip(req: &Request) -> Option<IpAddr> {
    req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip())
}

async fn require_auth(State(s): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let ip = client_ip(&req);
    if ip.is_some_and(|ip| s.limiter.is_blocked(ip)) {
        return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": "Demasiados intentos fallidos; espera un minuto"}))).into_response();
    }
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .unwrap_or("");
    if !s.token_ok(token.trim()) {
        if let Some(ip) = ip {
            s.limiter.record_failure(ip);
        }
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "Token inválido"}))).into_response();
    }
    next.run(req).await
}

pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        .route("/chat", post(chat))
        .route("/chat/stream", post(chat_stream))
        .route("/memory", get(memory))
        .route("/agent-command", post(agent_command))
        .route("/agent-status", get(agent_status))
        .merge(api::routes())
        .layer(axum::middleware::from_fn_with_state(state.clone(), require_auth));

    // Todo admite como mucho 256 KB de cuerpo; solo la subida de fotos tiene un límite mayor (y exige el token igual).
    let general = Router::new()
        .route("/health", get(health))
        // El WebSocket se autentica con su primer mensaje; "/" sin upgrade devuelve información básica.
        .route("/", get(root))
        .route("/ws", get(root))
        .merge(pwa::routes())
        .merge(api::oauth_routes())
        .merge(api::action_routes())
        .merge(protected)
        .layer(RequestBodyLimitLayer::new(256 * 1024));
    let uploads =
        api::upload_routes().layer(axum::middleware::from_fn_with_state(state.clone(), require_auth)).layer(RequestBodyLimitLayer::new(api::MAX_UPLOAD_BODY));

    Router::new()
        .merge(general)
        .merge(uploads)
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
        .with_state(state)
}

/// Siempre 200 (un monitor que mantiene despierto el servidor no debe «matarlo» por un fallo parcial); el campo
/// `status` dice `ok` o `degraded` y qué falla, para que un monitor con palabra clave pueda avisarte.
async fn health(State(s): State<Arc<AppState>>) -> Json<Value> {
    let now = chrono::Utc::now();
    let age = |t: Option<chrono::DateTime<chrono::Utc>>| t.map(|t| (now - t).num_seconds());
    let mut problems: Vec<&str> = vec![];

    let db = if s.chat.store_enabled() {
        let ok = s.chat.store_ping().await;
        if !ok {
            problems.push("postgres");
        }
        json!({"configured": true, "ok": ok, "last_state_sync_secs_ago": age(*s.health.last_sync.lock().unwrap())})
    } else {
        json!({"configured": false})
    };
    let ntfy = match s.health.ntfy.lock().unwrap().as_ref() {
        Some(n) => {
            let st = n.status();
            // Un error más reciente que el último éxito = los avisos no están llegando.
            if st.last_error.as_ref().is_some_and(|(t, _)| st.last_ok.is_none_or(|ok| *t > ok)) {
                problems.push("ntfy");
            }
            json!({"configured": true, "last_ok_secs_ago": age(st.last_ok), "last_error": st.last_error.map(|(t, e)| json!({"secs_ago": (now - t).num_seconds(), "message": e}))})
        }
        None => json!({"configured": false}),
    };
    Json(json!({
        "status": if problems.is_empty() { "ok" } else { "degraded" },
        "problems": problems,
        "time": now.to_rfc3339(),
        "memory": s.chat.store_enabled(),
        "uptime_secs": s.health.started.lock().unwrap().map(|t| t.elapsed().as_secs()),
        "version": env!("CARGO_PKG_VERSION"),
        "database": db,
        "ntfy": ntfy,
        "assistant": s.runtime.is_some(),
        "pc_online": s.agent_online(),
    }))
}

async fn root(
    State(s): State<Arc<AppState>>,
    ConnectInfoOpt(ip): ConnectInfoOpt,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    match ws {
        Ok(ws) => ws.on_upgrade(move |socket| ws::handle(socket, s, ip)),
        Err(_) => Json(json!({"name": "jarvis-cloud", "status": "ok"})).into_response(),
    }
}

/// `ConnectInfo` opcional (en las pruebas con `oneshot` no existe).
pub struct ConnectInfoOpt(pub Option<IpAddr>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for ConnectInfoOpt {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut axum::http::request::Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(ConnectInfoOpt(parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip())))
    }
}

#[derive(Deserialize)]
struct MessageBody {
    message: Option<String>,
}

fn valid_message(b: &MessageBody) -> Option<&str> {
    b.message.as_deref().map(str::trim).filter(|m| !m.is_empty() && m.chars().count() <= MAX_MESSAGE_CHARS)
}

fn bad_message() -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": "Falta 'message' o es demasiado largo"}))).into_response()
}

fn llm_error(e: &jarvis_core::error::LlmError) -> Response {
    tracing::warn!("LLM: {e}");
    let msg = match e {
        jarvis_core::error::LlmError::NotConfigured(_) => "No hay ningún modelo configurado en el servidor",
        jarvis_core::error::LlmError::RateLimited => "El modelo está saturado, intenta en un momento",
        _ => "No se pudo obtener respuesta del modelo",
    };
    (StatusCode::BAD_GATEWAY, Json(json!({"error": msg}))).into_response()
}

async fn chat(State(s): State<Arc<AppState>>, Json(b): Json<MessageBody>) -> Response {
    let Some(text) = valid_message(&b).map(str::to_string) else { return bad_message() };
    match s.chat.reply(&s.user_id, &text).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => llm_error(&e),
    }
}

/// SSE: los trozos llegan mientras el modelo genera.
async fn chat_stream(State(s): State<Arc<AppState>>, Json(b): Json<MessageBody>) -> Response {
    let Some(text) = valid_message(&b).map(str::to_string) else { return bad_message() };
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let lang = jarvis_core::lang::Lang::detect(&text).code();
    tokio::spawn(async move {
        let delta_tx = tx.clone();
        let result = s
            .chat
            .reply_stream(&s.user_id, &text, &mut |d: String| {
                let _ = delta_tx.send(json!({"type": "delta", "delta": d, "language": lang}));
            })
            .await;
        let _ = tx.send(match result {
            Ok(r) => json!({"type": "done", "provider": r.provider, "language": r.language, "memorySaved": r.memory_saved}),
            Err(e) => {
                tracing::warn!("LLM (stream): {e}");
                json!({"type": "error", "error": "No se pudo obtener respuesta del modelo"})
            }
        });
    });
    let stream = async_stream::stream! {
        while let Some(v) = rx.recv().await {
            let last = matches!(v["type"].as_str(), Some("done" | "error"));
            yield Ok::<Event, std::convert::Infallible>(Event::default().data(v.to_string()));
            if last { break; }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

async fn memory(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"memory": s.chat.all_memories(&s.user_id).await}))
}

async fn agent_command(State(s): State<Arc<AppState>>, Json(b): Json<Value>) -> Response {
    let Some(text) = b["text"].as_str().filter(|t| !t.trim().is_empty() && t.chars().count() <= 1000) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Falta 'text'"}))).into_response();
    };
    match s.send_to_agent(text, Duration::from_secs(15)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": e}))).into_response(),
    }
}

async fn agent_status(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"online": s.agent_online()}))
}
