//! Configuración del asistente, leída del entorno (y de un `.env` opcional).

use chrono::NaiveTime;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct SpotifyConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

#[derive(Debug, Clone)]
pub struct GoogleConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

#[derive(Debug, Clone)]
pub struct HomeAssistantConfig {
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone)]
pub struct CloudConfig {
    pub http_url: String,
    pub ws_url: String,
    pub token: String,
}

#[derive(Debug, Clone)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub groq_api_key: Option<String>,
    pub groq_base_url: String,
    pub groq_model: String,
    pub groq_vision_model: String,
    pub stt_model: String,
    pub gemini_api_key: Option<String>,
    pub gemini_base_url: String,
    pub gemini_model: String,
    /// Servidor local compatible con OpenAI (Ollama, llama.cpp...) para el modo sin internet.
    pub local_llm_url: Option<String>,
    pub local_llm_model: String,
    /// Si es `true` solo se usa el LLM local.
    pub offline: bool,
    pub data_dir: PathBuf,
    pub apps_file: Option<PathBuf>,
    pub file_roots: Vec<PathBuf>,
    pub dev_roots: Vec<PathBuf>,
    pub location: Option<Location>,
    pub briefing_time: Option<NaiveTime>,
    pub home_assistant: Option<HomeAssistantConfig>,
    pub steam_url: String,
    pub spotify: Option<SpotifyConfig>,
    pub google: Option<GoogleConfig>,
    pub cloud: Option<CloudConfig>,
    pub tts_voice_es: String,
    pub tts_voice_en: String,
    pub plugins_dir: PathBuf,
    pub open_meteo_url: String,
    pub open_meteo_geo_url: String,
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn split_paths(v: Option<String>) -> Vec<PathBuf> {
    non_empty(v).map(|s| std::env::split_paths(&s).collect()).unwrap_or_default()
}

impl Config {
    /// Construye la configuración desde una función de búsqueda (el entorno o un mapa en los tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let g = |k: &str| non_empty(get(k));

        let data_dir = g("JARVIS_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::data_local_dir().map(|d| d.join("jarvis")))
            .unwrap_or_else(|| PathBuf::from("jarvis-data"));

        let home = dirs::home_dir();
        let mut file_roots = split_paths(get("JARVIS_FILE_ROOTS"));
        if file_roots.is_empty() {
            if let Some(h) = &home {
                file_roots = ["Documents", "Desktop", "Downloads"].iter().map(|d| h.join(d)).collect();
            }
        }

        let location = match (g("JARVIS_LAT"), g("JARVIS_LON")) {
            (Some(lat), Some(lon)) => Some(Location {
                lat: lat.parse().map_err(|_| "JARVIS_LAT no es un número")?,
                lon: lon.parse().map_err(|_| "JARVIS_LON no es un número")?,
                name: g("JARVIS_CITY").unwrap_or_else(|| "tu ciudad".into()),
            }),
            _ => None,
        };

        let briefing_time = match g("JARVIS_BRIEFING_TIME") {
            Some(t) => Some(NaiveTime::parse_from_str(&t, "%H:%M").map_err(|_| "JARVIS_BRIEFING_TIME debe ser HH:MM".to_string())?),
            None => None,
        };

        let redirect = |port: &str, path: &str| format!("http://127.0.0.1:{port}{path}");
        let agent_port = g("JARVIS_PORT").unwrap_or_else(|| "3847".into());

        let spotify = match (g("SPOTIFY_CLIENT_ID"), g("SPOTIFY_CLIENT_SECRET")) {
            (Some(client_id), Some(client_secret)) => Some(SpotifyConfig {
                client_id,
                client_secret,
                redirect_uri: g("SPOTIFY_REDIRECT_URI").unwrap_or_else(|| redirect(&agent_port, "/spotify/callback")),
            }),
            _ => None,
        };
        let google = match (g("GOOGLE_CLIENT_ID"), g("GOOGLE_CLIENT_SECRET")) {
            (Some(client_id), Some(client_secret)) => Some(GoogleConfig {
                client_id,
                client_secret,
                redirect_uri: g("GOOGLE_REDIRECT_URI").unwrap_or_else(|| redirect(&agent_port, "/google/callback")),
            }),
            _ => None,
        };
        let home_assistant = match (g("HOME_ASSISTANT_URL"), g("HOME_ASSISTANT_TOKEN")) {
            (Some(url), Some(token)) => Some(HomeAssistantConfig { url: url.trim_end_matches('/').into(), token }),
            _ => None,
        };
        let cloud = g("CLOUD_HTTP_URL").map(|http_url| {
            let http_url = http_url.trim_end_matches('/').to_string();
            let ws_url = g("CLOUD_WS_URL").unwrap_or_else(|| http_url.replacen("http", "ws", 1));
            CloudConfig { http_url, ws_url, token: g("AUTH_TOKEN").unwrap_or_default() }
        });

        Ok(Config {
            groq_api_key: g("GROQ_API_KEY"),
            groq_base_url: g("GROQ_BASE_URL").unwrap_or_else(|| "https://api.groq.com/openai/v1".into()),
            groq_model: g("GROQ_MODEL").unwrap_or_else(|| "openai/gpt-oss-120b".into()),
            groq_vision_model: g("GROQ_VISION_MODEL").unwrap_or_else(|| "meta-llama/llama-4-scout-17b-16e-instruct".into()),
            stt_model: g("STT_MODEL").unwrap_or_else(|| "whisper-large-v3-turbo".into()),
            gemini_api_key: g("GEMINI_API_KEY"),
            gemini_base_url: g("GEMINI_BASE_URL").unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta".into()),
            gemini_model: g("GEMINI_MODEL").unwrap_or_else(|| "gemini-2.5-flash".into()),
            local_llm_url: g("LOCAL_LLM_URL"),
            local_llm_model: g("LOCAL_LLM_MODEL").unwrap_or_else(|| "llama3.1".into()),
            offline: matches!(g("JARVIS_OFFLINE").as_deref(), Some("1" | "true" | "yes")),
            plugins_dir: g("JARVIS_PLUGINS_DIR").map(PathBuf::from).unwrap_or_else(|| data_dir.join("plugins")),
            apps_file: g("JARVIS_APPS_FILE").map(PathBuf::from),
            dev_roots: split_paths(get("JARVIS_DEV_ROOTS")),
            file_roots,
            data_dir,
            location,
            briefing_time,
            home_assistant,
            steam_url: g("STEAM_PICKER_URL").unwrap_or_else(|| "http://127.0.0.1:8765".into()),
            spotify,
            google,
            cloud,
            tts_voice_es: g("TTS_VOICE_ES").unwrap_or_else(|| "es-MX-DaliaNeural".into()),
            tts_voice_en: g("TTS_VOICE_EN").unwrap_or_else(|| "en-US-GuyNeural".into()),
            open_meteo_url: "https://api.open-meteo.com/v1".into(),
            open_meteo_geo_url: "https://geocoding-api.open-meteo.com/v1".into(),
        })
    }

    /// Lee `.env` (si existe) y el entorno del proceso.
    pub fn from_env() -> Result<Config, String> {
        Config::from_lookup(|k| std::env::var(k).ok())
    }

    /// Configuración mínima para tests.
    pub fn for_tests(data_dir: PathBuf) -> Config {
        let dir = data_dir.clone();
        Config::from_lookup(move |k| match k {
            "JARVIS_DATA_DIR" => Some(dir.to_string_lossy().into_owned()),
            _ => None,
        })
        .expect("config de pruebas")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_lookup(move |k| map.get(k).cloned())
    }

    #[test]
    fn defaults_and_blank_values() {
        let c = cfg(&[("GROQ_API_KEY", "   ")]).unwrap();
        assert!(c.groq_api_key.is_none());
        assert_eq!(c.groq_model, "openai/gpt-oss-120b");
        assert!(!c.offline);
        assert!(c.spotify.is_none() && c.google.is_none() && c.cloud.is_none());
    }

    #[test]
    fn parses_optional_sections() {
        let c = cfg(&[
            ("JARVIS_LAT", "8.98"),
            ("JARVIS_LON", "-79.52"),
            ("JARVIS_CITY", "Panamá"),
            ("JARVIS_BRIEFING_TIME", "07:30"),
            ("SPOTIFY_CLIENT_ID", "id"),
            ("SPOTIFY_CLIENT_SECRET", "secret"),
            ("HOME_ASSISTANT_URL", "http://ha.local:8123/"),
            ("HOME_ASSISTANT_TOKEN", "tok"),
            ("CLOUD_HTTP_URL", "https://j.onrender.com/"),
            ("AUTH_TOKEN", "abc"),
            ("JARVIS_OFFLINE", "true"),
        ])
        .unwrap();
        assert_eq!(c.location.unwrap().name, "Panamá");
        assert_eq!(c.briefing_time.unwrap().to_string(), "07:30:00");
        assert_eq!(c.spotify.unwrap().redirect_uri, "http://127.0.0.1:3847/spotify/callback");
        assert_eq!(c.home_assistant.unwrap().url, "http://ha.local:8123");
        let cloud = c.cloud.unwrap();
        assert_eq!(cloud.ws_url, "wss://j.onrender.com");
        assert!(c.offline);
    }

    #[test]
    fn rejects_bad_numbers() {
        assert!(cfg(&[("JARVIS_LAT", "x"), ("JARVIS_LON", "1")]).is_err());
        assert!(cfg(&[("JARVIS_BRIEFING_TIME", "25:99")]).is_err());
    }
}
