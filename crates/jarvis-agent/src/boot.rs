//! Arranque del agente: lo comparten el binario de consola y el shell de escritorio (Tauri).

use crate::auth::Auth;
use crate::server::{router, AppState};
use crate::stt::{GroqStt, Stt};
use crate::voice::{Recorder, Tts};
use jarvis_core::config::Config;
use jarvis_core::platform::Platform;
use jarvis_core::runtime::Runtime;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

pub struct Started {
    pub state: Arc<AppState>,
    pub listener: tokio::net::TcpListener,
    pub addr: SocketAddr,
    pub config: Config,
}

fn platform() -> Platform {
    #[allow(unused_mut)]
    let mut p = Platform::real();
    #[cfg(feature = "screen")]
    {
        p.screen = Arc::new(crate::screen::capture::XcapScreen);
    }
    #[cfg(feature = "typing")]
    {
        p.typer = Arc::new(crate::screen::keyboard::EnigoTyper::new());
    }
    p
}

fn recorder() -> Option<Arc<dyn Recorder>> {
    #[cfg(feature = "mic")]
    {
        return Some(Arc::new(crate::mic::CpalRecorder));
    }
    #[allow(unreachable_code)]
    None
}

fn tts(offline: bool) -> Option<Arc<dyn Tts>> {
    #[cfg(feature = "tts")]
    {
        // Las voces de Edge son un servicio en línea: en modo sin internet no se usan.
        if !offline {
            return Some(Arc::new(crate::tts::EdgeTts));
        }
    }
    let _ = offline;
    None
}

/// Prepara todo y abre el puerto (todavía sin atender peticiones). Los errores son mensajes listos para mostrar.
pub async fn start(config: Config) -> Result<Started, String> {
    let port: u16 = std::env::var("JARVIS_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(3847);
    let extra_origins: Vec<String> =
        std::env::var("JARVIS_ALLOWED_ORIGINS").map(|s| s.split(',').map(|o| o.trim().to_string()).filter(|o| !o.is_empty()).collect()).unwrap_or_default();

    let auth = Arc::new(
        Auth::load_or_create(&config.data_dir, port, extra_origins)
            .map_err(|e| format!("No se pudo preparar el token en {}: {e}", config.data_dir.display()))?,
    );

    let stt: Option<Arc<dyn Stt>> = if config.offline {
        None
    } else {
        config.groq_api_key.as_ref().map(|k| Arc::new(GroqStt::new(reqwest::Client::new(), &config.groq_base_url, k, &config.stt_model)) as Arc<dyn Stt>)
    };

    let runtime = Arc::new(Runtime::new(config.clone(), platform()).map_err(|e| format!("No se pudo iniciar JARVIS: {e}"))?);
    for w in &runtime.warnings {
        tracing::warn!("{w}");
    }
    if runtime.llm.is_empty() {
        tracing::warn!("sin modelo de lenguaje: define GROQ_API_KEY, GEMINI_API_KEY o LOCAL_LLM_URL (las órdenes simples funcionan igual)");
    }
    runtime.start_background();
    tokio::spawn(crate::cloud::run_bridge(runtime.clone()));

    let state = Arc::new(AppState { runtime, auth, recorder: recorder(), stt, tts: tts(config.offline), started: Instant::now() });

    #[cfg(feature = "wakeword")]
    start_wakeword(&state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| format!("No se pudo abrir {addr}: {e} (¿ya hay un JARVIS abierto?)"))?;
    Ok(Started { state, listener, addr, config })
}

#[cfg(feature = "wakeword")]
fn start_wakeword(state: &Arc<AppState>) {
    let Ok(model) = std::env::var("JARVIS_WAKEWORD_FILE") else { return };
    let threshold = std::env::var("JARVIS_WAKEWORD_THRESHOLD").ok().and_then(|t| t.parse().ok()).unwrap_or(0.5);
    match crate::wakeword::spawn(model, threshold) {
        Ok(mut hits) => {
            let st = state.clone();
            tokio::spawn(async move {
                let busy = std::sync::atomic::AtomicBool::new(false);
                while hits.recv().await.is_some() {
                    if busy.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        continue; // ya hay una conversación en curso
                    }
                    if let Ok(turn) = crate::server::voice_turn(&st, 8).await {
                        if let Some(resp) = turn.response {
                            let _ = st.runtime.events.send(jarvis_core::events::Event::Voice {
                                heard: turn.heard,
                                text: resp.text,
                                language: resp.language.to_string(),
                                audio: turn.audio,
                            });
                        }
                    }
                    busy.store(false, std::sync::atomic::Ordering::SeqCst);
                }
            });
            tracing::info!("palabra de activación activa");
        }
        Err(e) => tracing::warn!("no se pudo activar la palabra de activación: {e}"),
    }
}

/// Atiende peticiones hasta que el futuro `shutdown` termine.
pub async fn serve(started: Started, shutdown: impl std::future::Future<Output = ()> + Send + 'static) -> std::io::Result<()> {
    tracing::info!("JARVIS escuchando en http://{}  (token en {}/agent.token)", started.addr, started.config.data_dir.display());
    axum::serve(started.listener, router(started.state)).with_graceful_shutdown(shutdown).await
}
