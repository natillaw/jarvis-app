use thiserror::Error;

/// Errores de un proveedor de LLM. `is_retryable` decide si se prueba el proveedor de respaldo.
#[derive(Debug, Error)]
pub enum LlmError {
    #[error("proveedor sin configurar: {0}")]
    NotConfigured(&'static str),
    #[error("límite de peticiones alcanzado")]
    RateLimited,
    #[error("error HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("error de red: {0}")]
    Network(String),
    #[error("respuesta inesperada: {0}")]
    Parse(String),
}

impl LlmError {
    pub fn is_retryable(&self) -> bool {
        match self {
            LlmError::RateLimited | LlmError::Network(_) | LlmError::NotConfigured(_) => true,
            LlmError::Http { status, .. } => *status >= 500 || *status == 429,
            LlmError::Parse(_) => false,
        }
    }
}

impl From<reqwest::Error> for LlmError {
    fn from(e: reqwest::Error) -> Self {
        LlmError::Network(e.without_url().to_string())
    }
}

/// Errores al ejecutar una habilidad.
#[derive(Debug, Error)]
pub enum SkillError {
    #[error("parámetros inválidos: {0}")]
    Invalid(String),
    #[error("{0}")]
    Failed(String),
    #[error("no configurado: {0}")]
    NotConfigured(&'static str),
    #[error("acción denegada: {0}")]
    Denied(String),
}

impl From<reqwest::Error> for SkillError {
    fn from(e: reqwest::Error) -> Self {
        SkillError::Failed(format!("error de red: {}", e.without_url()))
    }
}

impl From<std::io::Error> for SkillError {
    fn from(e: std::io::Error) -> Self {
        SkillError::Failed(e.to_string())
    }
}
