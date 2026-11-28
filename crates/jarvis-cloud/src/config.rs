use jarvis_core::config::Config as CoreConfig;

#[derive(Debug, Clone)]
pub struct CloudConfig {
    pub port: u16,
    pub auth_token: String,
    pub user_id: String,
    pub database_url: Option<String>,
    pub database_ssl: bool,
    pub core: CoreConfig,
}

/// El token se compara con los de los clientes: se exige un mínimo para que no sea adivinable.
pub const MIN_TOKEN_LEN: usize = 24;

impl CloudConfig {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String> + Clone) -> Result<Self, String> {
        let g = |k: &str| get(k).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let auth_token = g("AUTH_TOKEN").ok_or("AUTH_TOKEN es obligatorio (genera uno con: openssl rand -hex 32)")?;
        if auth_token.len() < MIN_TOKEN_LEN || auth_token.contains("cambia-esto") {
            return Err(format!("AUTH_TOKEN debe tener al menos {MIN_TOKEN_LEN} caracteres y no ser el valor de ejemplo"));
        }
        Ok(Self {
            port: g("PORT").map(|p| p.parse().map_err(|_| "PORT no es un número válido".to_string())).transpose()?.unwrap_or(3000),
            auth_token,
            user_id: g("JARVIS_USER_ID").unwrap_or_else(|| "default".into()),
            database_url: g("DATABASE_URL"),
            database_ssl: g("DATABASE_SSL").as_deref() != Some("false"),
            core: CoreConfig::from_lookup(get)?,
        })
    }

    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> Result<CloudConfig, String> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        CloudConfig::from_lookup(move |k| m.get(k).cloned())
    }

    #[test]
    fn requires_a_strong_token() {
        assert!(cfg(&[]).unwrap_err().contains("AUTH_TOKEN es obligatorio"));
        assert!(cfg(&[("AUTH_TOKEN", "corto")]).unwrap_err().contains("al menos 24"));
        assert!(cfg(&[("AUTH_TOKEN", "cambia-esto-por-un-token-largo-1234")]).is_err());
        assert!(cfg(&[("AUTH_TOKEN", &"a".repeat(24))]).is_ok());
    }

    #[test]
    fn defaults_and_database_settings() {
        let c = cfg(&[("AUTH_TOKEN", &"a".repeat(32)), ("DATABASE_URL", "postgres://x"), ("DATABASE_SSL", "false"), ("PORT", "8080")]).unwrap();
        assert_eq!((c.port, c.user_id.as_str(), c.database_ssl), (8080, "default", false));
        assert!(cfg(&[("AUTH_TOKEN", &"a".repeat(32)), ("PORT", "x")]).is_err());
        assert!(cfg(&[("AUTH_TOKEN", &"a".repeat(32))]).unwrap().database_ssl);
    }
}
