use futures_util::{SinkExt, StreamExt};
use jarvis_cloud::app::{router, AppState};
use jarvis_cloud::chat::Chat;
use jarvis_cloud::store::{MemStore, PgStore, Store};
use jarvis_core::llm::{FallbackLlm, Gemini, LlmProvider, OpenAiCompatible};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "token-de-pruebas-de-32-caracteres-ok";

struct Cloud {
    addr: SocketAddr,
    state: Arc<AppState>,
    http: reqwest::Client,
}

impl Cloud {
    fn url(&self, p: &str) -> String {
        format!("http://{}{p}", self.addr)
    }
    fn get(&self, p: &str) -> reqwest::RequestBuilder {
        self.http.get(self.url(p)).bearer_auth(TOKEN)
    }
    fn post(&self, p: &str) -> reqwest::RequestBuilder {
        self.http.post(self.url(p)).bearer_auth(TOKEN)
    }
}

async fn start_with(store: Arc<dyn Store>, providers: Vec<Arc<dyn LlmProvider>>) -> Cloud {
    let chat = Chat::new(Arc::new(FallbackLlm::new(providers)), store);
    let state = AppState::new(chat, TOKEN.into(), "default".into());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Cloud { addr, state, http: reqwest::Client::new() }
}

async fn groq(replies: &[&str]) -> (MockServer, Arc<dyn LlmProvider>) {
    let server = MockServer::start().await;
    for (i, r) in replies.iter().enumerate() {
        let mock = Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": {"content": r}}]})));
        // la última respuesta se repite para cualquier petición adicional
        if i + 1 < replies.len() {
            mock.up_to_n_times(1).mount(&server).await
        } else {
            mock.mount(&server).await
        }
    }
    let provider: Arc<dyn LlmProvider> = Arc::new(OpenAiCompatible::groq(&server.uri(), "k", "m"));
    (server, provider)
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_connect(c: &Cloud) -> Ws {
    tokio_tungstenite::connect_async(format!("ws://{}/", c.addr)).await.unwrap().0
}

async fn ws_send(ws: &mut Ws, v: Value) {
    ws.send(Message::text(v.to_string())).await.unwrap();
}

async fn ws_recv(ws: &mut Ws) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("timeout esperando al WebSocket") {
            Some(Ok(Message::Text(t))) => return serde_json::from_str(t.as_str()).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("WebSocket cerrado: {other:?}"),
        }
    }
}

async fn ws_login(c: &Cloud, role: &str) -> Ws {
    let mut ws = ws_connect(c).await;
    ws_send(&mut ws, json!({"type": "auth", "token": TOKEN, "role": role})).await;
    assert_eq!(ws_recv(&mut ws).await, json!({"type": "auth_ok", "role": role}));
    ws
}

async fn request_bodies(server: &MockServer) -> Vec<Value> {
    server.received_requests().await.unwrap().iter().map(|r| r.body_json().unwrap()).collect()
}

#[tokio::test]
async fn health_is_public_and_the_rest_needs_the_bearer_token() {
    let (_g, p) = groq(&["hola"]).await;
    let c = start_with(Arc::new(MemStore::default()), vec![p]).await;
    let h: Value = c.http.get(c.url("/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!((h["status"].as_str(), h["memory"].as_bool()), (Some("ok"), Some(true)));
    assert_eq!(
        (h["database"]["ok"].as_bool(), h["ntfy"]["configured"].as_bool(), h["assistant"].as_bool(), h["pc_online"].as_bool()),
        (Some(true), Some(false), Some(false), Some(false))
    );
    assert!(h["uptime_secs"].is_u64() && h["version"].is_string());
    let text = h.to_string();
    assert!(!text.contains(TOKEN) && !text.contains("postgres://"), "/health no filtra secretos");
    for (m, p) in [("GET", "/memory"), ("GET", "/agent-status"), ("POST", "/chat"), ("POST", "/chat/stream"), ("POST", "/agent-command")] {
        let r = c.http.request(m.parse().unwrap(), c.url(p)).json(&json!({"message": "x"})).send().await.unwrap();
        assert_eq!(r.status(), 401, "{m} {p}");
    }
    let wrong = c.http.get(c.url("/memory")).bearer_auth("otro-token-distinto-pero-largo-123").send().await.unwrap();
    assert_eq!(wrong.status(), 401);
    assert_eq!(c.get("/memory").send().await.unwrap().status(), 200);
    assert_eq!(c.http.get(c.url("/")).send().await.unwrap().json::<Value>().await.unwrap()["name"], "jarvis-cloud");
}

#[tokio::test]
async fn guessing_the_token_gets_the_ip_blocked() {
    let (_g, p) = groq(&["hola"]).await;
    let c = start_with(Arc::new(MemStore::default()), vec![p]).await;
    for _ in 0..10 {
        assert_eq!(c.http.get(c.url("/memory")).bearer_auth("intento-fallido-0123456789").send().await.unwrap().status(), 401);
    }
    // ahora ni siquiera el token correcto pasa desde esa IP
    assert_eq!(c.get("/memory").send().await.unwrap().status(), 429);
    // ni el WebSocket
    let mut ws = ws_connect(&c).await;
    assert_eq!(ws_recv(&mut ws).await["type"], "error");
}

#[tokio::test]
async fn chat_remembers_facts_and_sends_memory_and_history_to_the_model() {
    let (server, p) = groq(&["Anotado.", "Es azul.", "De nada."]).await;
    let c = start_with(Arc::new(MemStore::default()), vec![p]).await;

    let r1: Value = c.post("/chat").json(&json!({"message": "Mi color favorito es azul"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        (r1["reply"].as_str(), r1["provider"].as_str(), r1["memorySaved"].as_bool(), r1["language"].as_str()),
        (Some("Anotado."), Some("groq"), Some(true), Some("es"))
    );
    let r2: Value = c.post("/chat").json(&json!({"message": "¿Cuál es mi color favorito?"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(r2["reply"], "Es azul.");
    c.post("/chat").json(&json!({"message": "gracias"})).send().await.unwrap();

    let bodies = request_bodies(&server).await;
    let system2 = bodies[1]["messages"][0]["content"].as_str().unwrap();
    assert!(system2.contains("color favorito: azul"), "{system2}");
    // el tercer turno lleva el historial de los dos anteriores
    let third: Vec<&str> = bodies[2]["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap()).collect();
    assert!(third.contains(&"Anotado.") && third.contains(&"Es azul.") && *third.last().unwrap() == "gracias");
    assert!(c.get("/memory").send().await.unwrap().json::<Value>().await.unwrap()["memory"].as_str().unwrap().contains("color favorito: azul"));
}

#[tokio::test]
async fn secrets_are_never_stored_as_memories() {
    let (_g, p) = groq(&["ok"]).await;
    let store = Arc::new(MemStore::default());
    let c = start_with(store.clone(), vec![p]).await;
    let r: Value = c.post("/chat").json(&json!({"message": "Mi contraseña del banco es 1234"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["memorySaved"], false);
    assert!(store.list_memories("default", 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn invalid_messages_are_rejected_without_calling_the_model() {
    let (server, p) = groq(&["x"]).await;
    let c = start_with(Arc::new(MemStore::default()), vec![p]).await;
    for body in [json!({}), json!({"message": ""}), json!({"message": "   "}), json!({"message": "a".repeat(4001)}), json!({"message": 5})] {
        let st = c.post("/chat").json(&body).send().await.unwrap().status();
        assert!(st == 400 || st == 422, "{body} -> {st}");
    }
    assert_eq!(c.post("/chat").body("x".repeat(300 * 1024)).header("content-type", "application/json").send().await.unwrap().status(), 413);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn falls_back_to_gemini_and_reports_who_answered() {
    let broken = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(429)).mount(&broken).await;
    let gem = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"candidates": [{"content": {"parts": [{"text": "desde gemini"}]}}]})))
        .mount(&gem)
        .await;
    let providers: Vec<Arc<dyn LlmProvider>> = vec![Arc::new(OpenAiCompatible::groq(&broken.uri(), "k", "m")), Arc::new(Gemini::new(&gem.uri(), "gk", "g"))];
    let c = start_with(Arc::new(MemStore::default()), providers).await;
    let r: Value = c.post("/chat").json(&json!({"message": "hola"})).send().await.unwrap().json().await.unwrap();
    assert_eq!((r["reply"].as_str(), r["provider"].as_str()), (Some("desde gemini"), Some("gemini")));
}

#[tokio::test]
async fn model_failures_are_a_clean_502_that_does_not_leak_details() {
    let broken = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(500).set_body_string("clave sk-123 inválida")).mount(&broken).await;
    let c = start_with(Arc::new(MemStore::default()), vec![Arc::new(OpenAiCompatible::groq(&broken.uri(), "k", "m"))]).await;
    let r = c.post("/chat").json(&json!({"message": "hola"})).send().await.unwrap();
    assert_eq!(r.status(), 502);
    assert!(!r.text().await.unwrap().contains("sk-123"));
    // sin ningún proveedor
    let none = start_with(Arc::new(MemStore::default()), vec![]).await;
    assert_eq!(none.post("/chat").json(&json!({"message": "hola"})).send().await.unwrap().status(), 502);
}

#[tokio::test]
async fn sse_streams_deltas_then_done() {
    let server = MockServer::start().await;
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Ho\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"la\"}}]}\n\ndata: [DONE]\n\n";
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_string(sse)).mount(&server).await;
    let c = start_with(Arc::new(MemStore::default()), vec![Arc::new(OpenAiCompatible::groq(&server.uri(), "k", "m"))]).await;
    let resp = c.post("/chat/stream").json(&json!({"message": "hola"})).send().await.unwrap();
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    let body = resp.text().await.unwrap();
    let events: Vec<Value> = body.lines().filter_map(|l| l.strip_prefix("data:")).map(|d| serde_json::from_str(d.trim()).unwrap()).collect();
    let deltas: String = events.iter().filter(|e| e["type"] == "delta").map(|e| e["delta"].as_str().unwrap()).collect();
    assert_eq!(deltas, "Hola");
    assert_eq!(events.last().unwrap()["type"], "done");
    assert_eq!(events.last().unwrap()["provider"], "groq");
}

#[tokio::test]
async fn websocket_requires_auth_and_serves_chat_and_stream() {
    let server = MockServer::start().await;
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Qué\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" tal\"}}]}\n\ndata: [DONE]\n\n";
    // primera petición: respuesta normal (JSON), segunda: stream
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": {"content": "Hola, soy JARVIS."}}]})))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_string(sse)).mount(&server).await;
    let c = start_with(Arc::new(MemStore::default()), vec![Arc::new(OpenAiCompatible::groq(&server.uri(), "k", "m"))]).await;

    // sin autenticarse, o con token incorrecto → error y cierre
    let mut bad = ws_connect(&c).await;
    ws_send(&mut bad, json!({"type": "auth", "token": "mal-token-pero-con-longitud-suficiente"})).await;
    assert_eq!(ws_recv(&mut bad).await, json!({"type": "error", "error": "No autenticado"}));
    let mut no_auth = ws_connect(&c).await;
    ws_send(&mut no_auth, json!({"type": "chat", "text": "hola"})).await;
    assert_eq!(ws_recv(&mut no_auth).await["type"], "error");

    let mut m = ws_login(&c, "mobile").await;
    ws_send(&mut m, json!({"type": "ping"})).await;
    assert_eq!(ws_recv(&mut m).await["type"], "pong");
    ws_send(&mut m, json!({"type": "chat", "text": "hola"})).await;
    let reply = ws_recv(&mut m).await;
    assert_eq!((reply["type"].as_str(), reply["reply"].as_str(), reply["provider"].as_str()), (Some("chat_reply"), Some("Hola, soy JARVIS."), Some("groq")));
    ws_send(&mut m, json!({"type": "chat_stream", "text": "¿qué tal?"})).await;
    let (mut got, mut done) = (String::new(), false);
    while !done {
        let v = ws_recv(&mut m).await;
        match v["type"].as_str().unwrap() {
            "chat_delta" => got.push_str(v["delta"].as_str().unwrap()),
            "chat_done" => done = true,
            other => panic!("evento inesperado {other}: {v}"),
        }
    }
    assert_eq!(got, "Qué tal");
    ws_send(&mut m, json!({"type": "chat", "text": ""})).await;
    assert_eq!(ws_recv(&mut m).await["type"], "error");
}

#[tokio::test]
async fn mobile_commands_are_relayed_to_the_pc_agent_and_back() {
    let (_g, p) = groq(&["x"]).await;
    let c = start_with(Arc::new(MemStore::default()), vec![p]).await;

    // sin agente: offline
    let mut m = ws_login(&c, "mobile").await;
    ws_send(&mut m, json!({"type": "agent_command", "text": "abre chrome"})).await;
    assert_eq!(ws_recv(&mut m).await["type"], "agent_offline");
    let r = c.post("/agent-command").json(&json!({"text": "abre chrome"})).send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert_eq!(c.get("/agent-status").send().await.unwrap().json::<Value>().await.unwrap()["online"], false);

    // con agente conectado
    let mut agent = ws_login(&c, "agent").await;
    assert_eq!(c.get("/agent-status").send().await.unwrap().json::<Value>().await.unwrap()["online"], true);

    let responder = tokio::spawn(async move {
        for _ in 0..2 {
            let cmd = ws_recv(&mut agent).await;
            assert_eq!(cmd["type"], "run_command");
            ws_send(&mut agent, json!({"type": "command_result", "id": cmd["id"], "result": {"text": format!("hecho: {}", cmd["text"].as_str().unwrap())}}))
                .await;
        }
        agent
    });
    ws_send(&mut m, json!({"type": "agent_command", "text": "abre chrome"})).await;
    let reply = ws_recv(&mut m).await;
    assert_eq!((reply["type"].as_str(), reply["text"].as_str()), (Some("agent_reply"), Some("hecho: abre chrome")));
    let http: Value = c.post("/agent-command").json(&json!({"text": "sube el volumen"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(http["text"], "hecho: sube el volumen");
    let mut agent = responder.await.unwrap();

    // un agente no puede chatear, y un móvil no puede responder comandos
    ws_send(&mut agent, json!({"type": "chat", "text": "hola"})).await;
    assert_eq!(ws_recv(&mut agent).await["error"], "Mensaje no permitido para este rol");
    ws_send(&mut m, json!({"type": "command_result", "id": "x", "result": {}})).await;
    assert_eq!(ws_recv(&mut m).await["error"], "Mensaje no permitido para este rol");

    // al desconectarse el agente, vuelve a figurar offline
    drop(agent);
    for _ in 0..50 {
        if !c.state.agent_online() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!c.state.agent_online());
}

#[tokio::test]
async fn a_slow_agent_times_out_instead_of_hanging() {
    let (_g, p) = groq(&["x"]).await;
    let c = start_with(Arc::new(MemStore::default()), vec![p]).await;
    let _agent = ws_login(&c, "agent").await; // conecta pero nunca responde
    let err = c.state.send_to_agent("hola", Duration::from_millis(200)).await.unwrap_err();
    assert!(err.contains("no respondió a tiempo"));
    assert!(c.state.relay.pending.lock().unwrap().is_empty(), "no quedan comandos pendientes colgados");
}

async fn pg() -> Option<PgStore> {
    let url = std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| "postgresql://taskmanager:taskmanager@localhost:5432/jarvis_cloud_test".into());
    match PgStore::connect(&url, false).await {
        Ok(s) => {
            sqlx::query("TRUNCATE jarvis_memories, jarvis_messages").execute(s.pool()).await.unwrap();
            Some(s)
        }
        Err(e) if std::env::var("REQUIRE_PG").is_ok() => panic!("REQUIRE_PG está activo pero no hay Postgres: {e}"),
        Err(e) => {
            eprintln!("(prueba omitida: no hay Postgres: {e})");
            None
        }
    }
}

#[tokio::test]
async fn memory_and_history_survive_a_server_restart_with_postgres() {
    let Some(store) = pg().await else { return };
    let store = Arc::new(store);
    let (_g1, p1) = groq(&["Anotado."]).await;
    let first = start_with(store.clone(), vec![p1]).await;
    first.post("/chat").json(&json!({"message": "Mi comida favorita es la pizza"})).send().await.unwrap();

    // "reinicio": un servidor nuevo sobre la misma base de datos
    let (server2, p2) = groq(&["Pizza."]).await;
    let second = start_with(store, vec![p2]).await;
    second.post("/chat").json(&json!({"message": "¿Cuál es mi comida favorita?"})).send().await.unwrap();
    let body = &request_bodies(&server2).await[0];
    let msgs = body["messages"].as_array().unwrap();
    assert!(msgs[0]["content"].as_str().unwrap().contains("comida favorita: la pizza"), "la memoria vino de Postgres");
    assert!(msgs.iter().any(|m| m["content"] == "Anotado."), "el historial vino de Postgres");
    assert!(second.get("/memory").send().await.unwrap().json::<Value>().await.unwrap()["memory"].as_str().unwrap().contains("pizza"));
}
