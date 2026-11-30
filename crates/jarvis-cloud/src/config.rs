use jarvis_core::config::Config as CoreConfig;

#[derive(Debug, Clone)]
pub struct CloudConfig {
    pub port: u16,
    pub auth_token: String,
    pub user_id: String,
    pub database_url: Option<String>,
    pub database_ssl: bool,
    /// URL pública del servidor (para los botones de las notificaciones y el login de Google).
    pub public_url: Option<String>,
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
        let core = CoreConfig::from_lookup(get.clone())?;
        // En un servidor los tokens de Google/Spotify se guardan en disco (y en la base): siempre cifrados.
        if (core.google.is_some() || core.spotify.is_some()) && core.secret_key.is_none() {
            return Err("JARVIS_SECRET_KEY es obligatoria si configuras Google o Spotify en el servidor (openssl rand -hex 32)".into());
        }
        // El redirect por defecto (127.0.0.1) solo sirve en el PC; en el servidor debe ser la URL pública.
        if g("GOOGLE_REDIRECT_URI").is_none() && core.google.is_some() {
            return Err("GOOGLE_REDIRECT_URI es obligatoria en el servidor: https://TU-SERVICIO/google/callback".into());
        }
        if g("SPOTIFY_REDIRECT_URI").is_none() && core.spotify.is_some() {
            return Err("SPOTIFY_REDIRECT_URI es obligatoria en el servidor: https://TU-SERVICIO/spotify/callback".into());
        }
        Ok(Self {
            port: g("PORT").map(|p| p.parse().map_err(|_| "PORT no es un número válido".to_string())).transpose()?.unwrap_or(3000),
            auth_token,
            user_id: g("JARVIS_USER_ID").unwrap_or_else(|| "default".into()),
            database_url: g("DATABASE_URL"),
            database_ssl: g("DATABASE_SSL").as_deref() != Some("false"),
            // Render define RENDER_EXTERNAL_URL solo; Fly se deduce del nombre de la app.
            public_url: g("JARVIS_PUBLIC_URL")
                .or_else(|| g("RENDER_EXTERNAL_URL"))
                .or_else(|| g("FLY_APP_NAME").map(|n| format!("https://{n}.fly.dev")))
                .map(|u| u.trim_end_matches('/').to_string())
                .filter(|u| u.starts_with("https://") || u.starts_with("http://")),
            core,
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
    fn server_secrets_need_a_key_and_a_public_redirect() {
        let base = [("AUTH_TOKEN", "a".repeat(32)), ("GOOGLE_CLIENT_ID", "id".into()), ("GOOGLE_CLIENT_SECRET", "s".into())];
        let with = |extra: &[(&str, &str)]| {
            let mut v: Vec<(&str, String)> = base.to_vec();
            v.extend(extra.iter().map(|(k, x)| (*k, x.to_string())));
            let pairs: Vec<(&str, &str)> = v.iter().map(|(k, x)| (*k, x.as_str())).collect();
            cfg(&pairs)
        };
        assert!(with(&[("GOOGLE_REDIRECT_URI", "https://j.example.com/google/callback")]).unwrap_err().contains("JARVIS_SECRET_KEY"));
        let key = "k".repeat(40);
        assert!(with(&[("JARVIS_SECRET_KEY", &key)]).unwrap_err().contains("GOOGLE_REDIRECT_URI"));
        assert!(with(&[("JARVIS_SECRET_KEY", &key), ("GOOGLE_REDIRECT_URI", "https://j.example.com/google/callback")]).is_ok());
    }

    #[test]
    fn the_public_url_comes_from_the_host_or_an_explicit_setting() {
        let t = "a".repeat(32);
        let base = |extra: &[(&str, &str)]| {
            let mut v = vec![("AUTH_TOKEN", t.as_str())];
            v.extend_from_slice(extra);
            cfg(&v).unwrap().public_url
        };
        assert_eq!(base(&[]), None);
        assert_eq!(base(&[("RENDER_EXTERNAL_URL", "https://jarvis.onrender.com/")]).as_deref(), Some("https://jarvis.onrender.com"));
        assert_eq!(base(&[("FLY_APP_NAME", "mi-jarvis")]).as_deref(), Some("https://mi-jarvis.fly.dev"));
        assert_eq!(base(&[("JARVIS_PUBLIC_URL", "https://x.example.com"), ("FLY_APP_NAME", "otra")]).as_deref(), Some("https://x.example.com"));
        assert_eq!(base(&[("JARVIS_PUBLIC_URL", "javascript:alert(1)")]), None, "solo http(s)");
    }

    #[test]
    fn defaults_and_database_settings() {
        let c = cfg(&[("AUTH_TOKEN", &"a".repeat(32)), ("DATABASE_URL", "postgres://x"), ("DATABASE_SSL", "false"), ("PORT", "8080")]).unwrap();
        assert_eq!((c.port, c.user_id.as_str(), c.database_ssl), (8080, "default", false));
        assert!(cfg(&[("AUTH_TOKEN", &"a".repeat(32)), ("PORT", "x")]).is_err());
        assert!(cfg(&[("AUTH_TOKEN", &"a".repeat(32))]).unwrap().database_ssl);
    }
}
