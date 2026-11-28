use jarvis_cloud::app::{router, AppState};
use jarvis_cloud::chat::Chat;
use jarvis_cloud::config::CloudConfig;
use jarvis_cloud::store::{NullStore, PgStore, Store};
use jarvis_core::llm::FallbackLlm;
use std::net::SocketAddr;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))).init();

    let cfg = match CloudConfig::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Configuración inválida: {e}");
            std::process::exit(2);
        }
    };
    let store: Arc<dyn Store> = match &cfg.database_url {
        Some(url) => match PgStore::connect(url, cfg.database_ssl).await {
            Ok(s) => {
                tracing::info!("PostgreSQL listo");
                Arc::new(s)
            }
            Err(e) => {
                // Sin base de datos el chat funciona, pero sin memoria compartida.
                tracing::error!("no se pudo conectar a PostgreSQL ({e}); la memoria cloud queda desactivada");
                Arc::new(NullStore)
            }
        },
        None => {
            tracing::warn!("DATABASE_URL no configurada: la memoria cloud está deshabilitada");
            Arc::new(NullStore)
        }
    };
    let llm = Arc::new(FallbackLlm::from_config(&cfg.core));
    if llm.is_empty() {
        tracing::warn!("ningún proveedor de LLM configurado (GROQ_API_KEY / GEMINI_API_KEY)");
    }
    let state = AppState::new(Chat::new(llm, store), cfg.auth_token.clone(), cfg.user_id.clone());
    let addr = SocketAddr::from(([0, 0, 0, 0], cfg.port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("No se pudo abrir {addr}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!("JARVIS Cloud escuchando en el puerto {}", cfg.port);
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
        tracing::error!("el servidor terminó con error: {e}");
    }
}
