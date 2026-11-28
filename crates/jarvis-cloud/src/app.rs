//! Router HTTP y estado compartido.

use crate::chat::Chat;
use crate::limiter::FailureLimiter;
use crate::ws;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::{mpsc, oneshot};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::set_header::SetResponseHeaderLayer;

pub const MAX_MESSAGE_CHARS: usize = 4000;

pub struct AppState {
    pub chat: Chat,
    pub auth_token: String,
    pub user_id: String,
    pub limiter: FailureLimiter,
    /// Canal hacia el agente del PC (si está conectado).
    pub agent: Mutex<Option<mpsc::UnboundedSender<String>>>,
    pub pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
}

impl AppState {
    pub fn new(chat: Chat, auth_token: String, user_id: String) -> Arc<Self> {
        Arc::new(Self {
            chat,
            auth_token,
            user_id,
            limiter: FailureLimiter::new(10, Duration::from_secs(60)),
            agent: Mutex::default(),
            pending: Mutex::default(),
        })
    }

    pub fn token_ok(&self, candidate: &str) -> bool {
        self.auth_token.as_bytes().ct_eq(candidate.as_bytes()).into()
    }

    pub fn agent_online(&self) -> bool {
        self.agent.lock().unwrap().as_ref().is_some_and(|tx| !tx.is_closed())
    }

    /// Envía una orden al agente y espera su resultado.
    pub async fn send_to_agent(&self, text: &str, timeout: Duration) -> Result<Value, String> {
        let tx = self.agent.lock().unwrap().clone().filter(|tx| !tx.is_closed()).ok_or("El Agent de PC no está conectado ahora mismo")?;
        let id = uuid::Uuid::new_v4().to_string();
        let (done_tx, done_rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), done_tx);
        if tx.send(json!({"type": "run_command", "id": id, "text": text}).to_string()).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("El Agent de PC no está conectado ahora mismo".into());
        }
        match tokio::time::timeout(timeout, done_rx).await {
            Ok(Ok(v)) => Ok(v),
            _ => {
                self.pending.lock().unwrap().remove(&id);
                Err("El Agent no respondió a tiempo".into())
            }
        }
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
        .layer(axum::middleware::from_fn_with_state(state.clone(), require_auth));

    Router::new()
        .route("/health", get(health))
        // El WebSocket se autentica con su primer mensaje; "/" sin upgrade devuelve información básica.
        .route("/", get(root))
        .route("/ws", get(root))
        .merge(protected)
        .layer(RequestBodyLimitLayer::new(256 * 1024))
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("no-store")))
        .with_state(state)
}

async fn health(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"status": "ok", "time": chrono::Utc::now().to_rfc3339(), "memory": s.chat.store_enabled()}))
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
