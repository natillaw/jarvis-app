//! Rutas HTTP/WebSocket del agente.

use crate::auth::{guard, Auth};
use crate::stt::Stt;
use crate::voice::{Recorder, Tts};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use jarvis_core::runtime::Runtime;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use tower_http::cors::{AllowOrigin, CorsLayer};

const UI_HTML: &str = include_str!("../../../ui/index.html");

pub struct AppState {
    pub runtime: Arc<Runtime>,
    pub auth: Arc<Auth>,
    pub recorder: Option<Arc<dyn Recorder>>,
    pub stt: Option<Arc<dyn Stt>>,
    pub tts: Option<Arc<dyn Tts>>,
    pub started: Instant,
}

pub fn router(state: Arc<AppState>) -> Router {
    let origins: Vec<HeaderValue> = state.auth.allowed_origins().iter().filter_map(|o| o.parse().ok()).collect();
    let cors = CorsLayer::new().allow_origin(AllowOrigin::list(origins)).allow_methods([Method::GET, Method::POST]).allow_headers([
        header::AUTHORIZATION,
        header::CONTENT_TYPE,
        "x-jarvis-token".parse().unwrap(),
    ]);

    Router::new()
        .route("/", get(ui))
        .route("/ping", get(ping))
        .route("/command", post(command))
        .route("/listen", post(listen))
        .route("/confirm", post(confirm))
        .route("/metrics", get(metrics))
        .route("/state", get(app_state))
        .route("/events", get(events))
        .route("/spotify/login", get(spotify_login))
        .route("/spotify/callback", get(spotify_callback))
        .route("/google/login", get(google_login))
        .route("/google/callback", get(google_callback))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(axum::middleware::from_fn_with_state(state.auth.clone(), guard))
        .layer(cors)
        .with_state(state)
}

type Shared = State<Arc<AppState>>;

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

async fn ui(State(s): Shared) -> Response {
    // El token se inyecta en la página (solo la ven procesos de este equipo: Host y Origin están protegidos).
    let meta = format!("<meta name=\"jarvis-token\" content=\"{}\">\n", html_escape(s.auth.token()));
    let html = UI_HTML.replacen("</head>", &format!("{meta}</head>"), 1);
    ([(header::CACHE_CONTROL, "no-store"), (header::X_FRAME_OPTIONS, "DENY"), (header::REFERRER_POLICY, "no-referrer")], Html(html)).into_response()
}

async fn ping() -> Json<Value> {
    Json(json!({"status": "online", "version": env!("CARGO_PKG_VERSION")}))
}

impl AppState {
    async fn synth(&self, text: &str, lang: &str) -> Option<String> {
        let tts = self.tts.as_ref()?;
        if text.trim().is_empty() {
            return None;
        }
        let cfg = &self.runtime.config;
        let voice = if lang == "en" { &cfg.tts_voice_en } else { &cfg.tts_voice_es };
        let _t = self.runtime.metrics.timer("tts");
        match tts.synthesize(text, voice).await {
            Ok(mp3) => Some(base64::engine::general_purpose::STANDARD.encode(mp3)),
            Err(e) => {
                tracing::warn!("TTS falló: {e}");
                None
            }
        }
    }
}

fn response_json(resp: &jarvis_core::agent::AgentResponse, heard: Option<&str>, audio: Option<String>) -> Value {
    let mut v = serde_json::to_value(resp).unwrap_or_default();
    v["response"] = v["text"].clone(); // compatibilidad con la interfaz anterior
    v["audio"] = json!(audio);
    if let Some(h) = heard {
        v["heard"] = json!(h);
    }
    v
}

#[derive(Deserialize)]
struct CommandReq {
    text: String,
    #[serde(default)]
    speak: bool,
}

async fn command(State(s): Shared, Json(req): Json<CommandReq>) -> Json<Value> {
    let resp = s.runtime.agent.process(&req.text).await;
    let audio = if req.speak { s.synth(&resp.text, resp.language).await } else { None };
    Json(response_json(&resp, None, audio))
}

#[derive(Deserialize)]
struct ListenReq {
    seconds: Option<u32>,
}

pub enum VoiceError {
    Unavailable,
    Mic(String),
    Stt(String),
}

/// Resultado de un turno de voz: lo que se oyó (vacío si hubo silencio), la respuesta del agente y su audio.
pub struct VoiceTurn {
    pub heard: String,
    pub response: Option<jarvis_core::agent::AgentResponse>,
    pub audio: Option<String>,
}

/// Graba, transcribe, ejecuta y sintetiza. Lo usan `/listen` y la palabra de activación.
pub async fn voice_turn(s: &AppState, seconds: u32) -> Result<VoiceTurn, VoiceError> {
    let (Some(recorder), Some(stt)) = (&s.recorder, &s.stt) else { return Err(VoiceError::Unavailable) };
    let wav = {
        let _t = s.runtime.metrics.timer("mic");
        recorder.record_wav(seconds.clamp(1, 20)).await.map_err(VoiceError::Mic)?
    };
    let heard = {
        let _t = s.runtime.metrics.timer("stt");
        stt.transcribe(wav).await.map_err(VoiceError::Stt)?
    };
    if heard.trim().is_empty() {
        return Ok(VoiceTurn { heard: String::new(), response: None, audio: None });
    }
    let resp = s.runtime.agent.process(&heard).await;
    let audio = s.synth(&resp.text, resp.language).await;
    Ok(VoiceTurn { heard, response: Some(resp), audio })
}

async fn listen(State(s): Shared, Json(req): Json<ListenReq>) -> Response {
    match voice_turn(&s, req.seconds.unwrap_or(8)).await {
        Err(VoiceError::Unavailable) => {
            let msg = "la voz no está disponible: falta el micrófono (compila con --features mic) o GROQ_API_KEY para transcribir";
            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": msg}))).into_response()
        }
        Err(VoiceError::Mic(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
        Err(VoiceError::Stt(e)) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
        Ok(VoiceTurn { response: None, .. }) => {
            Json(json!({"heard": "", "text": "No escuché nada.", "response": "No escuché nada.", "audio": null, "actions": [], "confirmation": null}))
                .into_response()
        }
        Ok(VoiceTurn { heard, response: Some(resp), audio }) => Json(response_json(&resp, Some(&heard), audio)).into_response(),
    }
}

#[derive(Deserialize)]
struct ConfirmReq {
    id: String,
    accept: bool,
}

async fn confirm(State(s): Shared, Json(req): Json<ConfirmReq>) -> Json<Value> {
    let resp = s.runtime.agent.confirm(&req.id, req.accept).await;
    let audio = s.synth(&resp.text, resp.language).await;
    Json(response_json(&resp, None, audio))
}

async fn metrics(State(s): Shared) -> Json<Value> {
    Json(json!({"uptime_s": s.started.elapsed().as_secs(), "stages": s.runtime.metrics.snapshot()}))
}

async fn app_state(State(s): Shared) -> Json<Value> {
    let rt = &s.runtime;
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "skills": rt.agent.registry().names(),
        "warnings": rt.warnings,
        "offline": rt.config.offline,
        "llm_configured": !rt.llm.is_empty(),
        "voice": {"mic": s.recorder.is_some(), "stt": s.stt.is_some(), "tts": s.tts.is_some()},
        "dictation": rt.ctx.dictation.is_active(),
        "spotify": rt.integrations.spotify.as_ref().map(|c| c.is_logged_in()),
        "google": rt.integrations.google.as_ref().map(|c| c.is_logged_in()),
        "timers": rt.ctx.timers.list(),
    }))
}

async fn events(State(s): Shared, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| event_loop(socket, s))
}

async fn event_loop(mut socket: WebSocket, s: Arc<AppState>) {
    let mut rx = s.runtime.events.subscribe();
    let _ = socket.send(Message::Text(json!({"type": "hello", "version": env!("CARGO_PKG_VERSION")}).to_string().into())).await;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(e) => {
                    let Ok(text) = serde_json::to_string(&e) else { continue };
                    if socket.send(Message::Text(text.into())).await.is_err() { break; }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
}

fn not_configured(what: &str) -> Response {
    (StatusCode::NOT_FOUND, format!("{what} no está configurado")).into_response()
}

async fn spotify_login(State(s): Shared) -> Response {
    match &s.runtime.integrations.spotify {
        Some(c) => Redirect::temporary(&c.begin_login()).into_response(),
        None => not_configured("Spotify (define SPOTIFY_CLIENT_ID y SPOTIFY_CLIENT_SECRET)"),
    }
}

fn done_page(ok: bool, name: &str, detail: &str) -> Response {
    let (title, status) = if ok {
        (format!("{name} conectado. Ya puedes cerrar esta ventana."), StatusCode::OK)
    } else {
        (format!("No se pudo conectar {name}"), StatusCode::BAD_REQUEST)
    };
    (status, Html(format!("<!doctype html><meta charset=utf-8><title>JARVIS</title><body style=\"font-family:system-ui;background:#020d12;color:#00c8ff;padding:3rem\"><h2>{}</h2><p>{}</p>", html_escape(&title), html_escape(detail)))).into_response()
}

async fn spotify_callback(State(s): Shared, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(c) = &s.runtime.integrations.spotify else { return not_configured("Spotify") };
    if let Some(e) = q.get("error") {
        return done_page(false, "Spotify", e);
    }
    match (q.get("code"), q.get("state")) {
        (Some(code), Some(state)) => match c.complete_login(code, state).await {
            Ok(()) => done_page(true, "Spotify", ""),
            Err(e) => done_page(false, "Spotify", &e.to_string()),
        },
        _ => done_page(false, "Spotify", "faltan parámetros"),
    }
}

async fn google_login(State(s): Shared) -> Response {
    match &s.runtime.integrations.google {
        Some(c) => Redirect::temporary(&c.begin_login()).into_response(),
        None => not_configured("Google (define GOOGLE_CLIENT_ID y GOOGLE_CLIENT_SECRET)"),
    }
}

async fn google_callback(State(s): Shared, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(c) = &s.runtime.integrations.google else { return not_configured("Google") };
    if let Some(e) = q.get("error") {
        return done_page(false, "Google", e);
    }
    match (q.get("code"), q.get("state")) {
        (Some(code), Some(state)) => match c.complete_login(code, state).await {
            Ok(()) => done_page(true, "Google", ""),
            Err(e) => done_page(false, "Google", &e.to_string()),
        },
        _ => done_page(false, "Google", "faltan parámetros"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use jarvis_core::config::Config;
    use jarvis_core::testing::FakePlatform;
    use tower::ServiceExt;

    const TOKEN: &str = "t0ken-de-prueba-0123456789abcdef0123456789";
    const PORT: u16 = 3847;

    struct FakeRecorder;
    #[async_trait]
    impl Recorder for FakeRecorder {
        async fn record_wav(&self, _s: u32) -> Result<Vec<u8>, String> {
            Ok(vec![1, 2, 3])
        }
    }
    struct FakeStt(&'static str);
    #[async_trait]
    impl Stt for FakeStt {
        async fn transcribe(&self, _w: Vec<u8>) -> Result<String, String> {
            Ok(self.0.to_string())
        }
    }
    struct FakeTts;
    #[async_trait]
    impl Tts for FakeTts {
        async fn synthesize(&self, text: &str, voice: &str) -> Result<Vec<u8>, String> {
            Ok(format!("{voice}:{text}").into_bytes())
        }
    }

    struct Harness {
        app: Router,
        fake: FakePlatform,
        _dir: tempfile::TempDir,
    }

    fn harness(voice: bool, heard: &'static str) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakePlatform::new();
        let rt = Arc::new(Runtime::new(Config::for_tests(dir.path().to_path_buf()), fake.platform.clone()).unwrap());
        let state = Arc::new(AppState {
            runtime: rt,
            auth: Arc::new(Auth::with_token(TOKEN, PORT)),
            recorder: voice.then(|| Arc::new(FakeRecorder) as Arc<dyn Recorder>),
            stt: voice.then(|| Arc::new(FakeStt(heard)) as Arc<dyn Stt>),
            tts: voice.then(|| Arc::new(FakeTts) as Arc<dyn Tts>),
            started: Instant::now(),
        });
        Harness { app: router(state), fake, _dir: dir }
    }

    fn req(method: &str, uri: &str, body: Option<Value>) -> axum::http::request::Builder {
        let _ = body;
        Request::builder().method(method).uri(uri).header("host", format!("127.0.0.1:{PORT}"))
    }

    async fn send(app: &Router, r: Request<Body>) -> (StatusCode, Value, axum::http::HeaderMap) {
        let resp = app.clone().oneshot(r).await.unwrap();
        let (status, headers) = (resp.status(), resp.headers().clone());
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned())), headers)
    }

    fn post_json(uri: &str, v: Value) -> Request<Body> {
        req("POST", uri, None)
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn ping_is_public_but_everything_else_needs_the_token() {
        let h = harness(false, "");
        assert_eq!(send(&h.app, req("GET", "/ping", None).body(Body::empty()).unwrap()).await.0, StatusCode::OK);
        for (m, uri) in [("POST", "/command"), ("GET", "/metrics"), ("GET", "/state"), ("GET", "/events"), ("POST", "/listen"), ("GET", "/spotify/login")] {
            let (st, _, _) = send(&h.app, req(m, uri, None).header("content-type", "application/json").body(Body::from("{}")).unwrap()).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{m} {uri}");
        }
        // token incorrecto
        let bad = req("GET", "/metrics", None).header("authorization", "Bearer incorrecto").body(Body::empty()).unwrap();
        assert_eq!(send(&h.app, bad).await.0, StatusCode::UNAUTHORIZED);
        // token por cabecera alternativa y por query (GET)
        let alt = req("GET", "/metrics", None).header("x-jarvis-token", TOKEN).body(Body::empty()).unwrap();
        assert_eq!(send(&h.app, alt).await.0, StatusCode::OK);
        let q = req("GET", &format!("/metrics?token={TOKEN}"), None).body(Body::empty()).unwrap();
        assert_eq!(send(&h.app, q).await.0, StatusCode::OK);
        // pero un POST no acepta el token en la URL
        let pq =
            req("POST", &format!("/command?token={TOKEN}"), None).header("content-type", "application/json").body(Body::from(r#"{"text":"hola"}"#)).unwrap();
        assert_eq!(send(&h.app, pq).await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn dns_rebinding_and_foreign_origins_are_blocked_even_with_a_valid_token() {
        let h = harness(false, "");
        let rebinding = Request::builder()
            .method("GET")
            .uri("/metrics")
            .header("host", "evil.example.com:3847")
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&h.app, rebinding).await.0, StatusCode::FORBIDDEN);
        let wrong_port = Request::builder().method("GET").uri("/ping").header("host", "127.0.0.1:9999").body(Body::empty()).unwrap();
        assert_eq!(send(&h.app, wrong_port).await.0, StatusCode::FORBIDDEN);

        let evil_origin = req("POST", "/command", None)
            .header("origin", "https://evil.example.com")
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"text":"apaga el equipo"}"#))
            .unwrap();
        assert_eq!(send(&h.app, evil_origin).await.0, StatusCode::FORBIDDEN);
        assert!(h.fake.system.power.lock().unwrap().is_empty());

        let own_origin = req("GET", "/metrics", None)
            .header("origin", format!("http://127.0.0.1:{PORT}"))
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&h.app, own_origin).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn cors_preflight_is_only_granted_to_our_own_origin() {
        let h = harness(false, "");
        let pre = |origin: &str| {
            req("OPTIONS", "/command", None)
                .header("origin", origin.to_string())
                .header("access-control-request-method", "POST")
                .header("access-control-request-headers", "authorization,content-type")
                .body(Body::empty())
                .unwrap()
        };
        let (_, _, ok) = send(&h.app, pre(&format!("http://127.0.0.1:{PORT}"))).await;
        assert_eq!(ok.get("access-control-allow-origin").unwrap(), &format!("http://127.0.0.1:{PORT}"));
        // Para un origen ajeno el preflight no trae `Access-Control-Allow-Origin`: el navegador lo bloquea.
        let (_, _, bad) = send(&h.app, pre("https://evil.example.com")).await;
        assert!(bad.get("access-control-allow-origin").is_none());
    }

    #[tokio::test]
    async fn command_runs_a_skill_and_can_return_synthesized_audio() {
        let h = harness(true, "");
        let (st, body, _) = send(&h.app, post_json("/command", json!({"text": "sube el volumen", "speak": true}))).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["source"], "fast");
        assert_eq!(body["response"], body["text"]);
        assert_eq!(body["actions"][0]["skill"], "volume");
        let audio = base64::engine::general_purpose::STANDARD.decode(body["audio"].as_str().unwrap()).unwrap();
        assert_eq!(String::from_utf8(audio).unwrap(), "es-MX-DaliaNeural:Volumen arriba.");
        assert_eq!(h.fake.system.volume.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn risky_commands_return_a_confirmation_that_the_confirm_endpoint_resolves() {
        let h = harness(false, "");
        let (_, body, _) = send(&h.app, post_json("/command", json!({"text": "apaga el equipo"}))).await;
        let id = body["confirmation"]["id"].as_str().unwrap().to_string();
        assert!(h.fake.system.power.lock().unwrap().is_empty());
        let (_, done, _) = send(&h.app, post_json("/confirm", json!({"id": id, "accept": true}))).await;
        assert_eq!(done["source"], "confirmed");
        assert_eq!(h.fake.system.power.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn listen_records_transcribes_and_acts() {
        let h = harness(true, "abre chrome");
        let (st, body, _) = send(&h.app, post_json("/listen", json!({"seconds": 5}))).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["heard"], "abre chrome");
        assert_eq!(h.fake.launcher.apps.lock().unwrap().len() + h.fake.launcher.urls.lock().unwrap().len(), 1);
        assert!(body["audio"].is_string());
        // sin micrófono: 503 con una explicación
        let h2 = harness(false, "");
        let (st, body, _) = send(&h2.app, post_json("/listen", json!({}))).await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body["error"].as_str().unwrap().contains("mic"));
        // silencio: no se llama al agente
        let h3 = harness(true, "  ");
        let (_, body, _) = send(&h3.app, post_json("/listen", json!({}))).await;
        assert_eq!(body["heard"], "");
    }

    #[tokio::test]
    async fn state_and_metrics_report_the_runtime() {
        let h = harness(false, "");
        send(&h.app, post_json("/command", json!({"text": "qué hora es"}))).await;
        let get = |uri: &str| req("GET", uri, None).header("authorization", format!("Bearer {TOKEN}")).body(Body::empty()).unwrap();
        let (_, state, _) = send(&h.app, get("/state")).await;
        assert!(state["skills"].as_array().unwrap().iter().any(|s| s == "get_time"));
        assert_eq!(state["llm_configured"], false);
        assert_eq!(state["voice"]["mic"], false);
        assert!(state["spotify"].is_null());
        let (_, m, _) = send(&h.app, get("/metrics")).await;
        assert_eq!(m["stages"]["skill"]["count"], 1);
    }

    #[tokio::test]
    async fn the_ui_gets_the_token_injected_and_cannot_be_framed() {
        let h = harness(false, "");
        let resp = h.app.clone().oneshot(req("GET", "/", None).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get("x-frame-options").unwrap(), "DENY");
        assert_eq!(resp.headers().get("cache-control").unwrap(), "no-store");
        let html = String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        assert!(html.contains(&format!("<meta name=\"jarvis-token\" content=\"{TOKEN}\">")));
    }

    #[tokio::test]
    async fn oauth_routes_are_404_when_the_service_is_not_configured_and_callbacks_escape_output() {
        let h = harness(false, "");
        let get = |uri: &str| req("GET", uri, None).header("authorization", format!("Bearer {TOKEN}")).body(Body::empty()).unwrap();
        assert_eq!(send(&h.app, get("/spotify/login")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&h.app, get("/google/login")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&h.app, req("GET", "/spotify/callback?code=x&state=y", None).body(Body::empty()).unwrap()).await.0, StatusCode::NOT_FOUND);
        assert_eq!(html_escape("<script>\"&"), "&lt;script&gt;&quot;&amp;");
    }

    #[tokio::test]
    async fn bodies_over_the_limit_are_rejected() {
        let h = harness(false, "");
        let big = json!({"text": "x".repeat(70_000)});
        let (st, _, _) = send(&h.app, post_json("/command", big)).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    }
}
