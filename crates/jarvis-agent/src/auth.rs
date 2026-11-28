//! Protección del servidor local: token por instalación, comprobación de `Host` (anti DNS-rebinding)
//! y de `Origin` (ninguna página web ajena puede llamar al agente).

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::path::Path;
use std::sync::Arc;
use subtle::ConstantTimeEq;

pub struct Auth {
    token: String,
    port: u16,
    extra_origins: Vec<String>,
}

/// Rutas que no exigen token (siguen pasando por la comprobación de Host/Origin).
const PUBLIC_PATHS: &[&str] = &["/", "/ping", "/spotify/callback", "/google/callback"];

impl Auth {
    /// Lee el token de `data_dir/agent.token` o crea uno nuevo (256 bits aleatorios). En Unix el archivo queda en modo 0600.
    pub fn load_or_create(data_dir: &Path, port: u16, extra_origins: Vec<String>) -> std::io::Result<Auth> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join("agent.token");
        let token = match std::fs::read_to_string(&path) {
            Ok(t) if t.trim().len() >= 32 => t.trim().to_string(),
            _ => {
                let t = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
                std::fs::write(&path, &t)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
                }
                t
            }
        };
        Ok(Auth { token, port, extra_origins })
    }

    pub fn with_token(token: &str, port: u16) -> Auth {
        Auth { token: token.into(), port, extra_origins: vec![] }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn token_matches(&self, candidate: &str) -> bool {
        self.token.as_bytes().ct_eq(candidate.as_bytes()).into()
    }

    fn host_allowed(&self, host: &str) -> bool {
        let p = self.port;
        [format!("127.0.0.1:{p}"), format!("localhost:{p}"), format!("[::1]:{p}")].iter().any(|h| h.eq_ignore_ascii_case(host))
    }

    fn origin_allowed(&self, origin: &str) -> bool {
        let p = self.port;
        origin == format!("http://127.0.0.1:{p}") || origin == format!("http://localhost:{p}") || self.extra_origins.iter().any(|o| o == origin)
    }

    pub fn allowed_origins(&self) -> Vec<String> {
        let p = self.port;
        let mut v = vec![format!("http://127.0.0.1:{p}"), format!("http://localhost:{p}")];
        v.extend(self.extra_origins.iter().cloned());
        v
    }
}

fn token_from(headers: &HeaderMap, query: Option<&str>, method: &Method) -> Option<String> {
    if let Some(v) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(t) = v.strip_prefix("Bearer ") {
            return Some(t.trim().to_string());
        }
    }
    if let Some(v) = headers.get("x-jarvis-token").and_then(|v| v.to_str().ok()) {
        return Some(v.trim().to_string());
    }
    // En la URL solo para GET (redirecciones de inicio de sesión y WebSocket).
    if method == Method::GET {
        return query.and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("token=")).map(str::to_string));
    }
    None
}

fn deny(status: StatusCode, msg: &'static str) -> Response {
    (status, axum::Json(serde_json::json!({"error": msg}))).into_response()
}

pub async fn guard(State(auth): State<Arc<Auth>>, req: Request, next: Next) -> Response {
    // 1. Host: bloquea DNS rebinding (una web maliciosa que resuelva su dominio a 127.0.0.1)
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !auth.host_allowed(host) {
        return deny(StatusCode::FORBIDDEN, "host no permitido");
    }
    // 2. Origin: si el navegador lo envía, debe ser uno de los nuestros
    if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !auth.origin_allowed(origin) {
            return deny(StatusCode::FORBIDDEN, "origen no permitido");
        }
    }
    // 3. Token
    let path = req.uri().path();
    if !PUBLIC_PATHS.contains(&path) && req.method() != Method::OPTIONS {
        let given = token_from(req.headers(), req.uri().query(), req.method());
        if !given.is_some_and(|t| auth.token_matches(&t)) {
            return deny(StatusCode::UNAUTHORIZED, "token inválido o ausente");
        }
    }
    next.run(req).await
}
