//! WebSocket compartido por el móvil y el agente del PC (mismo protocolo que la versión de Node).
//!
//! - cliente → `{"type":"auth","token":"...","role":"mobile"|"agent"}`; respuesta `auth_ok`.
//! - móvil: `chat`, `chat_stream`, `agent_command`, `ping`.
//! - agente: recibe `run_command` y responde `command_result`.

use crate::app::{AppState, MAX_MESSAGE_CHARS};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Mobile,
    Agent,
}

pub async fn handle(socket: WebSocket, state: Arc<AppState>, ip: Option<IpAddr>) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(Message::Text(m.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let send = |v: Value| {
        let _ = tx.send(v.to_string());
    };

    // 1. Autenticación (primer mensaje, con plazo)
    if ip.is_some_and(|ip| state.limiter.is_blocked(ip)) {
        send(json!({"type": "error", "error": "Demasiados intentos fallidos"}));
        drop(tx);
        let _ = writer.await;
        return;
    }
    let role = match tokio::time::timeout(AUTH_TIMEOUT, next_json(&mut stream)).await {
        Ok(Some(msg)) if msg["type"] == "auth" && msg["token"].as_str().is_some_and(|t| state.token_ok(t)) => {
            let role = if msg["role"] == "agent" { Role::Agent } else { Role::Mobile };
            if role == Role::Agent {
                *state.relay.agent.lock().unwrap() = Some(tx.clone());
            }
            send(json!({"type": "auth_ok", "role": if role == Role::Agent { "agent" } else { "mobile" }}));
            role
        }
        other => {
            if let (Some(ip), Ok(Some(_))) = (ip, &other) {
                state.limiter.record_failure(ip);
            }
            send(json!({"type": "error", "error": "No autenticado"}));
            drop(tx);
            let _ = writer.await;
            return;
        }
    };

    // 2. Bucle de mensajes
    while let Some(msg) = next_json(&mut stream).await {
        let text = msg["text"].as_str().unwrap_or("").trim().to_string();
        match (role, msg["type"].as_str().unwrap_or("")) {
            (_, "ping") => send(json!({"type": "pong"})),
            (Role::Mobile, "chat") => {
                if !valid_text(&text) {
                    send(json!({"type": "error", "error": "Falta 'text' o es demasiado largo"}));
                    continue;
                }
                match state.chat.reply(&state.user_id, &text).await {
                    Ok(r) => {
                        send(json!({"type": "chat_reply", "reply": r.reply, "provider": r.provider, "language": r.language, "memorySaved": r.memory_saved}))
                    }
                    Err(e) => {
                        tracing::warn!("LLM (ws): {e}");
                        send(json!({"type": "error", "error": "No se pudo obtener respuesta del modelo"}));
                    }
                }
            }
            (Role::Mobile, "chat_stream") => {
                if !valid_text(&text) {
                    send(json!({"type": "error", "error": "Falta 'text' o es demasiado largo"}));
                    continue;
                }
                let lang = jarvis_core::lang::Lang::detect(&text).code();
                let delta_tx = tx.clone();
                let result = state
                    .chat
                    .reply_stream(&state.user_id, &text, &mut |d: String| {
                        let _ = delta_tx.send(json!({"type": "chat_delta", "delta": d, "language": lang}).to_string());
                    })
                    .await;
                match result {
                    Ok(r) => send(json!({"type": "chat_done", "provider": r.provider})),
                    Err(e) => {
                        tracing::warn!("LLM (ws stream): {e}");
                        send(json!({"type": "error", "error": "No se pudo obtener respuesta del modelo"}));
                    }
                }
            }
            (Role::Mobile, "agent_command") => match state.send_to_agent(&text, Duration::from_secs(15)).await {
                Ok(v) => {
                    let mut reply = json!({"type": "agent_reply"});
                    if let (Some(o), Some(src)) = (reply.as_object_mut(), v.as_object()) {
                        o.extend(src.clone());
                    }
                    send(reply)
                }
                Err(e) => send(json!({"type": "agent_offline", "error": e})),
            },
            (Role::Agent, "command_result" | "approve_result") => {
                // `command_result` responde por `id`; `approve_result`, por `req`.
                let key = if msg["type"] == "approve_result" { &msg["req"] } else { &msg["id"] };
                if let Some(id) = key.as_str() {
                    if let Some(done) = state.relay.pending.lock().unwrap().remove(id) {
                        let _ = done.send(msg["result"].clone());
                    }
                }
            }
            _ => send(json!({"type": "error", "error": "Mensaje no permitido para este rol"})),
        }
    }

    // 3. Desconexión: si era el agente, se libera su hueco (solo si sigue siendo este socket)
    if role == Role::Agent {
        let mut slot = state.relay.agent.lock().unwrap();
        if slot.as_ref().is_some_and(|current| current.same_channel(&tx)) {
            *slot = None;
        }
    }
    drop(tx);
    writer.abort();
}

fn valid_text(t: &str) -> bool {
    !t.is_empty() && t.chars().count() <= MAX_MESSAGE_CHARS
}

async fn next_json(stream: &mut futures_util::stream::SplitStream<WebSocket>) -> Option<Value> {
    loop {
        match stream.next().await? {
            Ok(Message::Text(t)) => match serde_json::from_str(t.as_str()) {
                Ok(v) => return Some(v),
                Err(_) => return Some(json!({"type": "invalid"})),
            },
            Ok(Message::Close(_)) | Err(_) => return None,
            _ => continue,
        }
    }
}
