use jarvis_core::config::Config;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))).init();

    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Configuración inválida: {e}");
            std::process::exit(2);
        }
    };
    let started = match jarvis_agent::boot::start(config).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("cerrando...");
    };
    if let Err(e) = jarvis_agent::boot::serve(started, shutdown).await {
        tracing::error!("el servidor terminó con error: {e}");
    }
}
