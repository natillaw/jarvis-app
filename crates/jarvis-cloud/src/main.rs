use jarvis_cloud::app::{router, AppState};
use jarvis_cloud::chat::Chat;
use jarvis_cloud::config::CloudConfig;
use jarvis_cloud::persist;
use jarvis_cloud::relay::{PcRelay, Relay};
use jarvis_cloud::store::{NullStore, PgStore, Store};
use jarvis_core::llm::FallbackLlm;
use jarvis_core::notify::{self, Ntfy};
use jarvis_core::runtime::Runtime;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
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
    // El estado del asistente (temporizadores, tareas, postulaciones, tokens) vive en archivos; con un disco efímero
    // se restaura desde PostgreSQL al arrancar y se copia de vuelta mientras cambia.
    let data_dir = cfg.core.data_dir.clone();
    if store.enabled() {
        let n = persist::restore(store.as_ref(), &data_dir, cfg.core.secret_key.as_ref()).await;
        if n > 0 {
            tracing::info!("estado restaurado desde PostgreSQL ({n} archivos)");
        }
    } else {
        tracing::warn!("sin PostgreSQL el estado solo vive en {}: se pierde si el disco es efímero", data_dir.display());
    }

    let relay = Relay::default();
    let runtime = match Runtime::new_cloud(cfg.core.clone(), vec![Arc::new(PcRelay(relay.clone()))]) {
        Ok(rt) => Some(Arc::new(rt)),
        Err(e) => {
            tracing::error!("no se pudo iniciar el asistente del servidor ({e}); solo funcionarán el chat y el relé");
            None
        }
    };
    let mut background = vec![];
    // Aprobar desde el móvil las acciones de riesgo pedidas en remoto: necesita avisos (ntfy) y la URL pública para los botones.
    match (&cfg.public_url, &cfg.core.ntfy) {
        (Some(url), Some(n)) => {
            jarvis_cloud::approvals::install(&relay, Arc::new(Ntfy::new(n.clone(), reqwest::Client::new())), url.clone(), cfg.auth_token.clone());
            tracing::info!("las acciones de riesgo pedidas desde el móvil se aprueban con un toque en la notificación");
        }
        _ => tracing::warn!("sin NTFY_TOPIC y URL pública, las acciones de riesgo remotas (apagar, etc.) no se pueden aprobar desde el móvil"),
    }
    let health_ntfy: Option<Arc<Ntfy>> = cfg.core.ntfy.as_ref().map(|n| Arc::new(Ntfy::new(n.clone(), reqwest::Client::new())));
    let health = Arc::new(jarvis_cloud::app::Health::default());
    *health.ntfy.lock().unwrap() = health_ntfy.clone();
    if let Some(rt) = &runtime {
        background.extend(rt.start_background());
        if cfg.core.ntfy.is_some() {
            let ntfy = health_ntfy.clone().expect("ntfy configurado");
            let actions = jarvis_cloud::actions::builder(cfg.public_url.clone(), cfg.auth_token.clone());
            if actions.is_none() {
                tracing::warn!("sin URL pública (JARVIS_PUBLIC_URL) los avisos no llevarán botones");
            }
            let opts = notify::ForwardOpts {
                tasks: rt.ctx.tasks.clone(),
                actions: actions.clone(),
                clock: notify::local_clock(),
                flush_every: Duration::from_secs(60),
            };
            background.push(ntfy.clone().spawn_forwarder(&rt.events, opts));
            background.push(notify::spawn_followup_watcher(
                rt.ctx.jobs.clone(),
                ntfy,
                rt.integrations.google.clone(),
                actions,
                notify::local_clock(),
                Duration::from_secs(3600),
            ));
            tracing::info!("avisos push activados (ntfy)");
        } else {
            tracing::warn!("NTFY_TOPIC no configurado: los recordatorios no llegarán al teléfono");
        }
        if store.enabled() {
            background.push(persist::spawn(store.clone(), data_dir.clone(), cfg.core.secret_key.clone(), Duration::from_secs(20), health.last_sync.clone()));
        }
    }
    let state = AppState::with_parts(Chat::new(llm, store.clone()), cfg.auth_token.clone(), cfg.user_id.clone(), relay, runtime, health);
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
        // Docker, Render y Fly paran el servicio con SIGTERM, no con Ctrl+C.
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("señal SIGTERM");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    };
    if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
        tracing::error!("el servidor terminó con error: {e}");
    }
    // Última copia antes de salir (un redespliegue envía SIGTERM): no se pierde lo de los últimos segundos.
    for h in background {
        h.abort();
    }
    if store.enabled() {
        persist::sync_once(store.as_ref(), &data_dir, cfg.core.secret_key.as_ref(), &mut Default::default()).await;
    }
}
