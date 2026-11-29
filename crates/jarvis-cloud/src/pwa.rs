//! La app del móvil (PWA instalable): archivos estáticos incrustados en el binario, sin datos ni secretos.

use crate::app::AppState;
use axum::http::{header, HeaderValue};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use std::sync::Arc;

/// Sin scripts ni estilos en línea y sin contenido de terceros: lo que muestre un correo o una web no puede ejecutar nada.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; manifest-src 'self'; \
                   worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn asset(mime: &'static str, body: &'static [u8]) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, HeaderValue::from_static(mime)), (header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP))], body)
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/app", get(|| async { asset("text/html; charset=utf-8", include_bytes!("../web/index.html")) }))
        .route("/app/", get(|| async { asset("text/html; charset=utf-8", include_bytes!("../web/index.html")) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/app.js")) }))
        .route("/app.css", get(|| async { asset("text/css; charset=utf-8", include_bytes!("../web/app.css")) }))
        .route("/sw.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/sw.js")) }))
        .route("/manifest.webmanifest", get(|| async { asset("application/manifest+json", include_bytes!("../web/manifest.webmanifest")) }))
        .route("/icon-192.png", get(|| async { asset("image/png", include_bytes!("../web/icon-192.png")) }))
        .route("/icon-512.png", get(|| async { asset("image/png", include_bytes!("../web/icon-512.png")) }))
}
