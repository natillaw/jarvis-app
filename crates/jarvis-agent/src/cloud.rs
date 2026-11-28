//! Puente con `jarvis-cloud`: el agente se conecta *hacia fuera* (WebSocket) y ejecuta las órdenes que
//! llegan desde el móvil. Esas órdenes son remotas: no pueden confirmar acciones de riesgo.

use futures_util::{SinkExt, StreamExt};
use jarvis_core::agent::Origin;
use jarvis_core::runtime::Runtime;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

/// Procesa un mensaje del cloud y devuelve la respuesta a enviar (si corresponde).
pub async fn handle_message(rt: &Runtime, raw: &str) -> Option<String> {
    let msg: Value = serde_json::from_str(raw).ok()?;
    match msg["type"].as_str()? {
        "run_command" => {
            let id = msg["id"].as_str()?.to_string();
            let text = msg["text"].as_str().unwrap_or("");
            let resp = rt.agent.process_from(text, Origin::Remote).await;
            Some(
                json!({"type": "command_result", "id": id, "result": {
                "text": resp.text, "response": resp.text, "language": resp.language, "source": resp.source, "actions": resp.actions}})
                .to_string(),
            )
        }
        "ping" => Some(json!({"type": "pong"}).to_string()),
        _ => None,
    }
}

/// Mantiene la conexión con el cloud, reconectando con espera creciente. No retorna.
pub async fn run_bridge(rt: Arc<Runtime>) {
    let Some(cfg) = rt.config.cloud.clone() else { return };
    if cfg.token.is_empty() {
        tracing::warn!("CLOUD_HTTP_URL está definido pero falta AUTH_TOKEN: no se conecta al cloud");
        return;
    }
    let mut delay = Duration::from_secs(1);
    loop {
        match connect_once(&rt, &cfg.ws_url, &cfg.token).await {
            Ok(()) => delay = Duration::from_secs(1),
            Err(e) => tracing::warn!("cloud: {e}"),
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

async fn connect_once(rt: &Arc<Runtime>, url: &str, token: &str) -> Result<(), String> {
    let (ws, _) = tokio_tungstenite::connect_async(url).await.map_err(|e| format!("no se pudo conectar: {e}"))?;
    let (mut tx, mut rx) = ws.split();
    tx.send(Message::text(json!({"type": "auth", "token": token, "role": "agent"}).to_string())).await.map_err(|e| e.to_string())?;
    tracing::info!("conectado al cloud");
    let mut keepalive = tokio::time::interval(Duration::from_secs(25));
    loop {
        tokio::select! {
            _ = keepalive.tick() => {
                tx.send(Message::text(json!({"type": "ping"}).to_string())).await.map_err(|e| e.to_string())?;
            }
            m = rx.next() => {
                match m {
                    Some(Ok(Message::Text(t))) => {
                        if let Some(reply) = handle_message(rt, t.as_str()).await {
                            tx.send(Message::text(reply)).await.map_err(|e| e.to_string())?;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => return Err("el cloud cerró la conexión".into()),
                    Some(Err(e)) => return Err(e.to_string()),
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::ws::{Message as AxMsg, WebSocketUpgrade};
    use axum::routing::get;
    use jarvis_core::config::Config;
    use jarvis_core::testing::FakePlatform;

    fn runtime(cfg: impl FnOnce(&mut Config)) -> (Arc<Runtime>, FakePlatform, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Config::for_tests(dir.path().to_path_buf());
        cfg(&mut c);
        let fake = FakePlatform::new();
        (Arc::new(Runtime::new(c, fake.platform.clone()).unwrap()), fake, dir)
    }

    #[tokio::test]
    async fn remote_commands_run_but_risky_ones_are_denied() {
        let (rt, fake, _d) = runtime(|_| {});
        let ok = handle_message(&rt, r#"{"type":"run_command","id":"1","text":"sube el volumen"}"#).await.unwrap();
        let v: Value = serde_json::from_str(&ok).unwrap();
        assert_eq!((v["type"].as_str(), v["id"].as_str()), (Some("command_result"), Some("1")));
        assert_eq!(v["result"]["actions"][0]["skill"], "volume");
        assert_eq!(fake.system.volume.lock().unwrap().len(), 1);

        let risky = handle_message(&rt, r#"{"type":"run_command","id":"2","text":"apaga el equipo"}"#).await.unwrap();
        let v: Value = serde_json::from_str(&risky).unwrap();
        assert!(v["result"]["text"].as_str().unwrap().contains("solo se puede autorizar desde el propio equipo"));
        // y un "confirmo" remoto posterior tampoco lo ejecuta
        handle_message(&rt, r#"{"type":"run_command","id":"3","text":"confirmo"}"#).await;
        assert!(fake.system.power.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn malformed_and_unknown_messages_are_ignored_and_ping_is_answered() {
        let (rt, _f, _d) = runtime(|_| {});
        assert!(handle_message(&rt, "no es json").await.is_none());
        assert!(handle_message(&rt, r#"{"type":"algo_raro"}"#).await.is_none());
        assert!(handle_message(&rt, r#"{"type":"run_command"}"#).await.is_none(), "sin id no hay a quién responder");
        assert_eq!(handle_message(&rt, r#"{"type":"ping"}"#).await.unwrap(), r#"{"type":"pong"}"#);
    }

    #[tokio::test]
    async fn the_bridge_authenticates_with_the_shared_protocol_and_answers_commands() {
        // Un "cloud" falso: espera el auth del agente, le manda una orden y devuelve lo que responde.
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<(Value, Value)>();
        let done = Arc::new(std::sync::Mutex::new(Some(done_tx)));
        let app = axum::Router::new().route(
            "/",
            get(move |ws: WebSocketUpgrade| {
                let done = done.clone();
                async move {
                    ws.on_upgrade(move |mut socket| async move {
                        let Some(Ok(AxMsg::Text(auth))) = socket.recv().await else { return };
                        let auth: Value = serde_json::from_str(auth.as_str()).unwrap();
                        socket.send(AxMsg::Text(json!({"type": "run_command", "id": "abc", "text": "qué hora es"}).to_string().into())).await.unwrap();
                        // salta el ping de keepalive si llegara antes
                        while let Some(Ok(AxMsg::Text(t))) = socket.recv().await {
                            let v: Value = serde_json::from_str(t.as_str()).unwrap();
                            if v["type"] == "command_result" {
                                if let Some(tx) = done.lock().unwrap().take() {
                                    let _ = tx.send((auth, v));
                                }
                                break;
                            }
                        }
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let (rt, _f, _d) = runtime(move |c| {
            c.cloud = Some(jarvis_core::config::CloudConfig { http_url: format!("http://{addr}"), ws_url: format!("ws://{addr}"), token: "tok-cloud".into() });
        });
        let bridge = tokio::spawn(run_bridge(rt));
        let (auth, result) = tokio::time::timeout(Duration::from_secs(10), done_rx).await.expect("el cloud falso no recibió respuesta").unwrap();
        bridge.abort();
        assert_eq!(auth, json!({"type": "auth", "token": "tok-cloud", "role": "agent"}));
        assert_eq!(result["id"], "abc");
        assert!(result["result"]["text"].as_str().unwrap().starts_with("Son las "));
    }

    #[tokio::test]
    async fn without_a_token_the_bridge_does_not_connect() {
        let (rt, _f, _d) = runtime(|c| {
            c.cloud = Some(jarvis_core::config::CloudConfig { http_url: "http://x".into(), ws_url: "ws://127.0.0.1:1".into(), token: String::new() })
        });
        tokio::time::timeout(Duration::from_secs(2), run_bridge(rt)).await.expect("debe terminar de inmediato");
    }
}
