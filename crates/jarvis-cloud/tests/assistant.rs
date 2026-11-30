//! El asistente completo dentro del servidor: API de la app, PWA, relé hacia el PC y notificaciones push.

use futures_util::{SinkExt, StreamExt};
use jarvis_cloud::app::{router, AppState};
use jarvis_cloud::chat::Chat;
use jarvis_cloud::relay::{PcRelay, Relay};
use jarvis_cloud::store::MemStore;
use jarvis_core::config::Config;
use jarvis_core::llm::FallbackLlm;
use jarvis_core::runtime::Runtime;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "token-de-pruebas-de-32-caracteres-ok";

struct Srv {
    addr: SocketAddr,
    rt: Arc<Runtime>,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
}

impl Srv {
    fn url(&self, p: &str) -> String {
        format!("http://{}{p}", self.addr)
    }
    fn get(&self, p: &str) -> reqwest::RequestBuilder {
        self.http.get(self.url(p)).bearer_auth(TOKEN)
    }
    fn post(&self, p: &str) -> reqwest::RequestBuilder {
        self.http.post(self.url(p)).bearer_auth(TOKEN)
    }
    async fn say(&self, text: &str) -> Value {
        self.post("/api/command").json(&json!({"text": text})).send().await.unwrap().json().await.unwrap()
    }
}

/// `llm`: URL de un Groq simulado (o `None` para dejar el LLM sin configurar).
async fn start(llm: Option<&str>) -> Srv {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let llm = llm.map(str::to_string);
    let cfg = Config::from_lookup(move |k| match k {
        "JARVIS_DATA_DIR" => Some(data.to_string_lossy().into_owned()),
        "GROQ_API_KEY" => llm.as_ref().map(|_| "k".into()),
        "GROQ_BASE_URL" => llm.clone(),
        _ => None,
    })
    .unwrap();
    let relay = Relay::default();
    let rt = Arc::new(Runtime::new_cloud(cfg, vec![Arc::new(PcRelay(relay.clone()))]).unwrap());
    let chat = Chat::new(Arc::new(FallbackLlm::new(vec![])), Arc::new(MemStore::default()));
    let state = AppState::with_runtime(chat, TOKEN.into(), "default".into(), relay, Some(rt.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Srv { addr, rt, http: reqwest::Client::new(), _dir: dir }
}

fn completion(content: &str, tool: Option<(&str, Value)>) -> Value {
    let calls = tool.map(|(n, a)| json!([{"id": "c1", "type": "function", "function": {"name": n, "arguments": a.to_string()}}]));
    json!({"choices": [{"message": {"content": content, "tool_calls": calls}}]})
}

#[tokio::test]
async fn the_phone_app_is_public_strictly_sandboxed_and_the_api_is_not() {
    let s = start(None).await;
    for (path, mime) in [
        ("/app", "text/html"),
        ("/app.js", "text/javascript"),
        ("/app.css", "text/css"),
        ("/sw.js", "text/javascript"),
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/icon-192.png", "image/png"),
        ("/icon-512.png", "image/png"),
    ] {
        let r = s.http.get(s.url(path)).send().await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with(mime), "{path}");
        let csp = r.headers()["content-security-policy"].to_str().unwrap().to_string();
        assert!(csp.contains("default-src 'none'") && csp.contains("script-src 'self'") && !csp.contains("unsafe-inline"), "{path}: {csp}");
    }
    let html = s.http.get(s.url("/app")).send().await.unwrap().text().await.unwrap();
    assert!(!html.contains("onclick") && !html.contains("<script>"), "la página no lleva scripts en línea");
    let js = s.http.get(s.url("/app.js")).send().await.unwrap().text().await.unwrap();
    assert!(!js.contains("innerHTML"), "el contenido dinámico se inserta con textContent");
    // el manifest es JSON válido y apunta a la propia app
    let m: Value = s.http.get(s.url("/manifest.webmanifest")).send().await.unwrap().json().await.unwrap();
    assert_eq!((m["start_url"].as_str(), m["display"].as_str()), (Some("/app"), Some("standalone")));

    for (m, p) in [
        ("POST", "/api/command"),
        ("GET", "/api/status"),
        ("GET", "/api/tasks"),
        ("GET", "/api/jobs"),
        ("POST", "/api/tasks/1/done"),
        ("POST", "/api/jobs/1/status"),
        ("GET", "/api/google/url"),
    ] {
        let r = s.http.request(m.parse().unwrap(), s.url(p)).json(&json!({"text": "hola"})).send().await.unwrap();
        assert_eq!(r.status(), 401, "{m} {p} debe exigir el token");
    }
}

#[tokio::test]
async fn simple_commands_run_on_the_server_without_an_llm_and_survive_in_the_data_files() {
    let s = start(None).await;
    let r = s.say("pon un temporizador de 5 minutos").await;
    assert_eq!(r["source"], "fast");
    assert!(r["text"].as_str().unwrap().contains("temporizador"), "{r}");
    assert_eq!(s.rt.ctx.timers.list().len(), 1);
    assert!(s.rt.ctx.config.data_dir.join("timers.json").exists(), "queda en disco (y de ahí a PostgreSQL)");
    let r = s.say("¿qué hora es?").await;
    assert!(r["text"].as_str().unwrap().starts_with("Son las "), "{r}");
    assert_eq!(s.http.get(s.url("/api/metrics")).send().await.unwrap().status(), 401);
    let m: Value = s.get("/api/metrics").send().await.unwrap().json().await.unwrap();
    assert!(m["stages"]["skill"]["count"].as_u64().unwrap() >= 2 && m["stages"]["skill"]["p95_ms"].is_number(), "{m}");
    // vacío / demasiado largo
    assert_eq!(s.post("/api/command").json(&json!({"text": "  "})).send().await.unwrap().status(), 400);
    assert_eq!(s.post("/api/command").json(&json!({"text": "x".repeat(1001)})).send().await.unwrap().status(), 400);
}

#[tokio::test]
async fn pc_only_commands_never_run_on_the_server() {
    let s = start(None).await;
    let st: Value = s.get("/api/status").send().await.unwrap().json().await.unwrap();
    let skills: Vec<&str> = st["skills"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(skills.contains(&"pc") && skills.contains(&"tasks") && skills.contains(&"jobs"));
    assert!(!skills.iter().any(|n| ["open_app", "volume", "power", "clipboard", "find_files"].contains(n)), "{skills:?}");
    // la ruta rápida reconoce «abre chrome», pero aquí no existe esa habilidad: no se ejecuta nada local
    let r = s.say("abre chrome").await;
    assert_ne!(r["source"], "fast", "{r}");
    assert!(r["actions"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn the_llm_can_capture_tasks_and_track_job_applications_from_the_phone() {
    let groq = MockServer::start().await;
    let replies = [
        completion("", Some(("tasks", json!({"action": "add", "text": "enviar el CV a Acme", "seconds": 3600})))),
        completion("Anotado, te aviso en una hora.", None),
        completion("", Some(("jobs", json!({"action": "add", "company": "Acme", "role": "Backend"})))),
        completion("Registrada.", None),
    ];
    for (i, body) in replies.iter().enumerate() {
        let m = Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(body));
        if i + 1 < replies.len() {
            m.up_to_n_times(1).mount(&groq).await;
        } else {
            m.mount(&groq).await;
        }
    }
    let s = start(Some(&groq.uri())).await;

    let r = s.say("apunta que tengo que enviar el CV a Acme y avísame en una hora").await;
    assert_eq!(r["text"], "Anotado, te aviso en una hora.");
    assert_eq!(r["actions"][0]["skill"], "tasks");
    let tasks: Value = s.get("/api/tasks").send().await.unwrap().json().await.unwrap();
    assert_eq!(tasks["tasks"][0]["text"], "enviar el CV a Acme");
    assert_eq!(s.rt.ctx.timers.list().len(), 1, "el recordatorio quedó programado en el servidor");

    s.say("registra una postulación en Acme como Backend").await;
    let jobs: Value = s.get("/api/jobs").send().await.unwrap().json().await.unwrap();
    assert_eq!(jobs["applications"][0]["company"], "Acme");
    assert_eq!(jobs["counts"]["applied"], 1);

    // el tablero de la app cambia el estado
    let id = jobs["applications"][0]["id"].as_u64().unwrap();
    let u: Value = s.post(&format!("/api/jobs/{id}/status")).json(&json!({"status": "interview"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(u["status"], "interview");
    assert_eq!(s.post(&format!("/api/jobs/{id}/status")).json(&json!({"status": "quizás"})).send().await.unwrap().status(), 400);
    assert_eq!(s.post("/api/jobs/999/status").json(&json!({"status": "offer"})).send().await.unwrap().status(), 404);

    let tid = tasks["tasks"][0]["id"].as_u64().unwrap();
    assert_eq!(s.post(&format!("/api/tasks/{tid}/done")).send().await.unwrap().status(), 200);
    assert!(s.get("/api/tasks").send().await.unwrap().json::<Value>().await.unwrap()["tasks"].as_array().unwrap().is_empty());
    assert_eq!(s.post("/api/tasks/999/done").send().await.unwrap().status(), 404);
}

#[tokio::test]
async fn pc_commands_are_relayed_when_the_pc_is_on_and_explained_when_it_is_off() {
    let groq = MockServer::start().await;
    let calls = [
        completion("", Some(("pc", json!({"command": "abre Chrome"})))),
        completion("Ya abrí Chrome.", None),
        completion("", Some(("pc", json!({"command": "abre Chrome"})))),
        completion("Tu PC está apagado.", None),
    ];
    for body in &calls {
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(body)).up_to_n_times(1).mount(&groq).await;
    }
    let s = start(Some(&groq.uri())).await;

    // PC conectado
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/", s.addr)).await.unwrap();
    ws.send(Message::text(json!({"type": "auth", "token": TOKEN, "role": "agent"}).to_string())).await.unwrap();
    let _ = ws.next().await; // auth_ok
    let pc = tokio::spawn(async move {
        loop {
            if let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] == "run_command" {
                    assert_eq!(v["text"], "abre Chrome");
                    ws.send(Message::text(json!({"type": "command_result", "id": v["id"], "result": {"text": "Abriendo Chrome."}}).to_string())).await.unwrap();
                    return ws;
                }
            }
        }
    });
    let r = tokio::time::timeout(Duration::from_secs(15), s.say("abre Chrome en mi PC")).await.unwrap();
    assert_eq!(r["text"], "Ya abrí Chrome.");
    assert_eq!(r["actions"][0]["skill"], "pc");
    assert_eq!(r["actions"][0]["text"], "Abriendo Chrome.");

    // PC apagado: respuesta clara, sin error ni cuelgue
    drop(pc.await.unwrap());
    for _ in 0..50 {
        if s.get("/api/status").send().await.unwrap().json::<Value>().await.unwrap()["pc_online"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let r = s.say("abre Chrome en mi PC").await;
    assert_eq!(r["actions"][0]["ok"], true);
    assert!(r["actions"][0]["text"].as_str().unwrap().contains("apagado o desconectado"), "{r}");
}

#[tokio::test]
async fn a_photo_becomes_a_saved_job_through_the_api() {
    use base64::Engine;
    let groq = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(completion(r#"{"kind":"job","company":"Hooli","role":"Rust Engineer"}"#, None)))
        .mount(&groq)
        .await;
    let s = start(Some(&groq.uri())).await;
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F']);
    assert_eq!(s.http.post(s.url("/api/capture")).json(&json!({"image": jpeg})).send().await.unwrap().status(), 401);
    let r: Value =
        s.post("/api/capture").json(&json!({"image": format!("data:image/jpeg;base64,{jpeg}"), "hint": "oferta"})).send().await.unwrap().json().await.unwrap();
    assert_eq!((r["kind"].as_str(), r["id"].as_u64()), (Some("job"), Some(1)), "{r}");
    let jobs: Value = s.get("/api/jobs").send().await.unwrap().json().await.unwrap();
    assert_eq!((jobs["applications"][0]["company"].as_str(), jobs["applications"][0]["status"].as_str()), (Some("Hooli"), Some("saved")));
    assert_eq!(jobs["counts"]["saved"], 1);
    // entradas inválidas
    assert_eq!(s.post("/api/capture").json(&json!({})).send().await.unwrap().status(), 400);
    assert_eq!(s.post("/api/capture").json(&json!({"image": "bm8gZXMgdW5hIGltYWdlbg=="})).send().await.unwrap().status(), 400);
    // una imagen de ~1,9 MB en base64 cabe en el límite de la petición (pero no en el de bytes decodificados)
    let big = "A".repeat(2_000_000);
    assert_eq!(s.post("/api/capture").json(&json!({"image": big})).send().await.unwrap().status(), 400);
    // más de ~2 MB ni siquiera se lee, y sin token nadie sube nada grande
    assert_eq!(s.post("/api/capture").body(vec![b'x'; 3_000_000]).header("content-type", "application/json").send().await.unwrap().status(), 413);
    assert_eq!(s.http.post(s.url("/api/capture")).body(vec![b'x'; 1_000_000]).header("content-type", "application/json").send().await.unwrap().status(), 401);
    // el límite global de cuerpo sigue protegiendo el resto
    assert_eq!(s.post("/api/command").body(vec![b'x'; 3_000_000]).header("content-type", "application/json").send().await.unwrap().status(), 413);
}

#[tokio::test]
async fn without_a_vision_model_the_capture_says_what_is_missing() {
    use base64::Engine;
    let s = start(None).await;
    let jpeg = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F']);
    let r = s.post("/api/capture").json(&json!({"image": jpeg})).send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert!(r.json::<Value>().await.unwrap()["error"].as_str().unwrap().contains("modelo con visión"));
}

#[tokio::test]
async fn export_downloads_everything_except_secrets() {
    let s = start(None).await;
    s.rt.ctx.tasks.add("llamar al banco", None).unwrap();
    s.rt.ctx.jobs.add("Acme", "Dev", jarvis_core::board::JobStatus::Applied, None, "").unwrap();
    s.rt.ctx.memory.add(jarvis_core::memory::Kind::Note, None, "nota importante").unwrap();
    assert_eq!(s.http.get(s.url("/api/export")).send().await.unwrap().status(), 401);
    let r = s.get("/api/export").send().await.unwrap();
    assert!(r.headers()["content-disposition"].to_str().unwrap().contains("jarvis-export.json"));
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["tasks"][0]["text"], "llamar al banco");
    assert_eq!(v["applications"][0]["company"], "Acme");
    assert_eq!(v["memory"][0]["text"], "nota importante");
    assert!(!v.to_string().contains("refresh_token"));
}

fn button(kind: &str, id: u64, ttl_secs: i64) -> String {
    let exp = chrono::Utc::now().timestamp() + ttl_secs;
    format!("/a/{kind}/{id}/{exp}/{}", jarvis_cloud::actions::sign(TOKEN, kind, &id.to_string(), exp))
}

#[tokio::test]
async fn notification_buttons_act_only_with_a_valid_signature_and_never_need_the_token() {
    let s = start(None).await;
    let ctx = &s.rt.ctx;
    let task = ctx.tasks.add("llamar al banco", None).unwrap();
    jarvis_core::skills::tasks::schedule_reminder(ctx, &task, chrono::Utc::now() + chrono::Duration::minutes(1)).unwrap();
    let before = ctx.tasks.get(task.id).unwrap().timer_id;

    // posponer: nuevo temporizador a +1 h, sin enviar ningún Bearer
    let r = s.http.post(s.url(&button("snooze", task.id, 3600))).send().await.unwrap();
    assert_eq!((r.status().as_u16(), r.text().await.unwrap().as_str()), (200, "Pospuesto 1 hora"));
    let t = ctx.tasks.get(task.id).unwrap();
    assert_ne!(t.timer_id, before);
    assert!(t.remind_at.unwrap() > chrono::Utc::now() + chrono::Duration::minutes(59));
    assert_eq!(ctx.timers.list().len(), 1);

    // la firma de «posponer» no sirve para «hecha», ni para otra tarea
    let sig_of_snooze = button("snooze", task.id, 3600);
    let forged = sig_of_snooze.replacen("/snooze/", "/done/", 1);
    assert_eq!(s.http.post(s.url(&forged)).send().await.unwrap().status(), 403);
    assert!(!ctx.tasks.get(task.id).unwrap().done);
    let other = sig_of_snooze.replacen(&format!("/{}/", task.id), "/99/", 1);
    assert_eq!(s.http.post(s.url(&other)).send().await.unwrap().status(), 403);

    // caducado (firma correcta pero vencida)
    assert_eq!(s.http.post(s.url(&button("done", task.id, -10))).send().await.unwrap().status(), 410);
    assert!(!ctx.tasks.get(task.id).unwrap().done);

    // hecha
    let r = s.http.post(s.url(&button("done", task.id, 3600))).send().await.unwrap();
    assert_eq!((r.status().as_u16(), r.text().await.unwrap().as_str()), (200, "Hecho"));
    assert!(ctx.tasks.get(task.id).unwrap().done);
    // repetir no rompe nada
    assert_eq!(s.http.post(s.url(&button("snooze", task.id, 3600))).send().await.unwrap().text().await.unwrap(), "Esa tarea ya está hecha o no existe");

    // seguimiento: «Ya respondí» reinicia el contador de 7 días
    let a = ctx.jobs.add("Acme", "Dev", jarvis_core::board::JobStatus::Applied, None, "").unwrap();
    assert_eq!(s.http.post(s.url(&button("job", a.id, 3600))).send().await.unwrap().status(), 200);
    assert!(ctx.jobs.get(a.id).unwrap().notes.contains("seguimiento enviado"));
    // GET no ejecuta nada (las vistas previas de enlaces no deben actuar)
    assert_eq!(s.http.get(s.url(&button("done", task.id, 3600))).send().await.unwrap().status(), 405);
}

#[tokio::test]
async fn health_reports_a_failing_push_service_without_leaking_the_topic() {
    use jarvis_core::config::NtfyConfig;
    use jarvis_core::notify::{Ntfy, Push};
    let s = start(None).await;
    let dead = Arc::new(Ntfy::new(
        NtfyConfig { url: "http://127.0.0.1:1".into(), topic: "jarvis-tema-secreto-1".into(), token: None, quiet: None },
        reqwest::Client::new(),
    ));
    // reconstruye el servidor con ese Ntfy en el estado de salud
    let health = Arc::new(jarvis_cloud::app::Health::default());
    *health.ntfy.lock().unwrap() = Some(dead.clone());
    let relay = Relay::default();
    let chat = Chat::new(Arc::new(FallbackLlm::new(vec![])), Arc::new(MemStore::default()));
    let state = AppState::with_parts(chat, TOKEN.into(), "default".into(), relay, Some(s.rt.clone()), health);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let h: Value = s.http.get(format!("http://{addr}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!((h["status"].as_str(), h["ntfy"]["configured"].as_bool()), (Some("ok"), Some(true)), "aún no se intentó enviar nada: {h}");
    assert!(dead.send(&Push::new("t", "m", 3)).await.is_err());
    let r = s.http.get(format!("http://{addr}/health")).send().await.unwrap();
    assert_eq!(r.status(), 200, "sigue siendo 200: un monitor no debe tumbar el servidor");
    let h: Value = r.json().await.unwrap();
    assert_eq!((h["status"].as_str(), h["problems"][0].as_str()), (Some("degraded"), Some("ntfy")));
    assert!(h["ntfy"]["last_error"]["secs_ago"].is_i64() && !h.to_string().contains("tema-secreto"), "{h}");
}

#[tokio::test]
async fn forged_buttons_get_the_ip_blocked_like_a_token_guess() {
    let s = start(None).await;
    for i in 0..10 {
        assert_eq!(s.http.post(s.url(&format!("/a/done/1/9999999999/{i:064}"))).send().await.unwrap().status(), 403);
    }
    assert_eq!(s.http.post(s.url(&button("done", 1, 3600))).send().await.unwrap().status(), 429);
}

#[tokio::test]
async fn google_login_url_is_only_offered_when_configured() {
    let s = start(None).await;
    assert_eq!(s.get("/api/google/url").send().await.unwrap().status(), 404);
    let st: Value = s.get("/api/status").send().await.unwrap().json().await.unwrap();
    assert!(st["google"].is_null() && st["push"] == false);
    // el callback sin sesión en curso no revela nada ni rompe
    let page = s.http.get(s.url("/google/callback?code=x&state=y")).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("No se pudo conectar Google"), "{page}");
}

// ───────────────── Aprobar acciones del PC desde el móvil ─────────────────

/// Servidor con avisos (ntfy simulado) y la aprobación remota instalada, como en `main`.
async fn start_with_approvals(groq_uri: &str, ntfy_uri: &str) -> (Srv, Arc<jarvis_core::notify::Ntfy>) {
    use jarvis_core::config::NtfyConfig;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let groq = groq_uri.to_string();
    let cfg = Config::from_lookup(move |k| match k {
        "JARVIS_DATA_DIR" => Some(data.to_string_lossy().into_owned()),
        "GROQ_API_KEY" => Some("k".into()),
        "GROQ_BASE_URL" => Some(groq.clone()),
        _ => None,
    })
    .unwrap();
    let relay = Relay::default();
    let rt = Arc::new(Runtime::new_cloud(cfg, vec![Arc::new(PcRelay(relay.clone()))]).unwrap());
    let ntfy = Arc::new(jarvis_core::notify::Ntfy::new(
        NtfyConfig { url: ntfy_uri.into(), topic: "jarvis-tema-secreto-1".into(), token: None, quiet: None },
        reqwest::Client::new(),
    ));
    jarvis_cloud::approvals::install(&relay, ntfy.clone(), "https://j.example.com".into(), TOKEN.into());
    let health = Arc::new(jarvis_cloud::app::Health::default());
    *health.ntfy.lock().unwrap() = Some(ntfy.clone());
    let chat = Chat::new(Arc::new(FallbackLlm::new(vec![])), Arc::new(MemStore::default()));
    let state = AppState::with_parts(chat, TOKEN.into(), "default".into(), relay, Some(rt.clone()), health);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (Srv { addr, rt, http: reqwest::Client::new(), _dir: dir }, ntfy)
}

type AgentWs = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect_agent(s: &Srv) -> AgentWs {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/", s.addr)).await.unwrap();
    ws.send(Message::text(json!({"type": "auth", "token": TOKEN, "role": "agent"}).to_string())).await.unwrap();
    let _ = ws.next().await;
    ws
}

async fn next_json(ws: &mut AgentWs) -> Value {
    loop {
        if let Some(Ok(Message::Text(t))) = tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("timeout") {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

/// Convierte la URL pública de un botón en la ruta local equivalente.
fn local_path(url: &str) -> String {
    url.strip_prefix("https://j.example.com").unwrap().to_string()
}

#[tokio::test]
async fn a_risky_pc_action_asked_from_the_phone_runs_only_after_a_tap_on_the_notification() {
    let groq = MockServer::start().await;
    for body in [completion("", Some(("pc", json!({"command": "apaga el equipo"})))), completion("Te pedí la aprobación en el teléfono.", None)] {
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(body)).up_to_n_times(1).mount(&groq).await;
    }
    let ntfy_server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&ntfy_server).await;
    let (s, _ntfy) = start_with_approvals(&groq.uri(), &ntfy_server.uri()).await;
    let mut pc = connect_agent(&s).await;

    // 1) el móvil pide apagar; el PC responde que queda pendiente de aprobación
    let phone = tokio::spawn({
        let http = s.http.clone();
        let url = s.url("/api/command");
        async move { http.post(url).bearer_auth(TOKEN).json(&json!({"text": "apaga mi PC"})).send().await.unwrap().json::<Value>().await.unwrap() }
    });
    let cmd = next_json(&mut pc).await;
    assert_eq!((cmd["type"].as_str(), cmd["text"].as_str()), (Some("run_command"), Some("apaga el equipo")));
    pc.send(Message::text(
        json!({"type": "command_result", "id": cmd["id"], "result": {"text": "¿Apagar el equipo?", "confirmation": {"id": "aprob123", "prompt": "¿Apagar el equipo?"}}}).to_string(),
    ))
    .await
    .unwrap();
    let reply = phone.await.unwrap();
    assert_eq!(reply["text"], "Te pedí la aprobación en el teléfono.");
    // lo que el LLM vio como resultado de la herramienta no contiene ningún identificador ni URL de aprobación
    let llm_calls = groq.received_requests().await.unwrap();
    let second = llm_calls[1].body_json::<Value>().unwrap().to_string();
    assert!(second.contains("necesita tu aprobación") && !second.contains("aprob123") && !second.contains("/a/pcok"), "{second}");

    // 2) el aviso salió al tema de ntfy, con dos botones firmados de vida corta
    let pushes: Vec<Value> = ntfy_server.received_requests().await.unwrap().iter().map(|r| r.body_json().unwrap()).collect();
    assert_eq!(pushes.len(), 1);
    assert_eq!((pushes[0]["title"].as_str(), pushes[0]["priority"].as_u64()), (Some("Aprobar en el PC"), Some(5)));
    let urls: Vec<String> = pushes[0]["actions"].as_array().unwrap().iter().map(|a| a["url"].as_str().unwrap().to_string()).collect();
    assert_eq!(pushes[0]["actions"][0]["label"], "Aprobar");
    assert!(urls.iter().all(|u| !u.contains(TOKEN)), "el token del servidor nunca viaja por ntfy");
    assert!(urls[0].contains("/a/pcok/aprob123/") && urls[1].contains("/a/pcno/aprob123/"));
    let exp: i64 = urls[0].split('/').nth(6).unwrap().parse().unwrap();
    assert!((exp - chrono::Utc::now().timestamp() - 120).abs() < 10, "caduca en ~2 minutos");

    // 3) una firma alterada no llega al PC
    let forged = local_path(&urls[0]).replace("aprob123", "otra");
    assert_eq!(s.http.post(s.url(&forged)).send().await.unwrap().status(), 403);
    // 4) GET (vista previa del enlace) no aprueba nada
    assert_eq!(s.http.get(s.url(&local_path(&urls[0]))).send().await.unwrap().status(), 405);

    // 5) el toque en «Aprobar»: el PC recibe `approve`, ejecuta y responde
    let tap = tokio::spawn({
        let http = s.http.clone();
        let url = s.url(&local_path(&urls[0]));
        async move { http.post(url).send().await.unwrap() }
    });
    let approve = next_json(&mut pc).await;
    assert_eq!((approve["type"].as_str(), approve["id"].as_str(), approve["accept"].as_bool()), (Some("approve"), Some("aprob123"), Some(true)), "{approve}");
    pc.send(Message::text(json!({"type": "approve_result", "req": approve["req"], "result": {"text": "Apagando el equipo."}}).to_string())).await.unwrap();
    let r = tap.await.unwrap();
    assert_eq!((r.status().as_u16(), r.text().await.unwrap().as_str()), (200, "Apagando el equipo."));
    // y el resultado llega también al teléfono como aviso
    let pushes: Vec<Value> = ntfy_server.received_requests().await.unwrap().iter().map(|r| r.body_json().unwrap()).collect();
    assert_eq!((pushes[1]["title"].as_str(), pushes[1]["message"].as_str()), (Some("Aprobado"), Some("Apagando el equipo.")));
}

#[tokio::test]
async fn rejecting_sends_accept_false_and_an_offline_pc_is_reported_not_hung() {
    let groq = MockServer::start().await;
    let ntfy_server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&ntfy_server).await;
    let (s, _n) = start_with_approvals(&groq.uri(), &ntfy_server.uri()).await;

    // PC apagado: respuesta clara
    let sig = |kind: &str| {
        let exp = chrono::Utc::now().timestamp() + 100;
        format!("/a/{kind}/xyz/{exp}/{}", jarvis_cloud::actions::sign(TOKEN, kind, "xyz", exp))
    };
    let r = s.http.post(s.url(&sig("pcok"))).send().await.unwrap();
    assert_eq!((r.status().as_u16(), r.text().await.unwrap().as_str()), (200, "El Agent de PC no está conectado ahora mismo"));

    // con el PC encendido, «Rechazar» manda accept=false
    let mut pc = connect_agent(&s).await;
    let tap = tokio::spawn({
        let http = s.http.clone();
        let url = s.url(&sig("pcno"));
        async move { http.post(url).send().await.unwrap().text().await.unwrap() }
    });
    let msg = next_json(&mut pc).await;
    assert_eq!((msg["type"].as_str(), msg["accept"].as_bool()), (Some("approve"), Some(false)));
    pc.send(Message::text(json!({"type": "approve_result", "req": msg["req"], "result": {"text": "De acuerdo, cancelado."}}).to_string())).await.unwrap();
    assert_eq!(tap.await.unwrap(), "De acuerdo, cancelado.");

    // un botón caducado ni siquiera llega al PC
    let exp = chrono::Utc::now().timestamp() - 5;
    let expired = format!("/a/pcok/xyz/{exp}/{}", jarvis_cloud::actions::sign(TOKEN, "pcok", "xyz", exp));
    assert_eq!(s.http.post(s.url(&expired)).send().await.unwrap().status(), 410);
}

#[tokio::test]
async fn without_notifications_risky_remote_actions_explain_they_must_be_done_on_the_pc() {
    let groq = MockServer::start().await;
    for body in [completion("", Some(("pc", json!({"command": "apaga el equipo"})))), completion("Hazlo desde el PC.", None)] {
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_json(body)).up_to_n_times(1).mount(&groq).await;
    }
    let s = start(Some(&groq.uri())).await; // sin ntfy ni URL pública: no hay gancho de aprobación
    let mut pc = connect_agent(&s).await;
    let phone = tokio::spawn({
        let http = s.http.clone();
        let url = s.url("/api/command");
        async move { http.post(url).bearer_auth(TOKEN).json(&json!({"text": "apaga mi PC"})).send().await.unwrap().json::<Value>().await.unwrap() }
    });
    let cmd = next_json(&mut pc).await;
    pc.send(Message::text(json!({"type": "command_result", "id": cmd["id"], "result": {"confirmation": {"id": "x1", "prompt": "¿Apagar?"}}}).to_string()))
        .await
        .unwrap();
    phone.await.unwrap();
    let second = groq.received_requests().await.unwrap()[1].body_json::<Value>().unwrap().to_string();
    assert!(second.contains("no tengo forma de pedirte la aprobación"), "{second}");
}
