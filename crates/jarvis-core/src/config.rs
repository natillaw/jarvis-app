//! Configuración del asistente, leída del entorno (y de un `.env` opcional).

use crate::store::SecretKey;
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

/// Notificaciones push al teléfono con [ntfy](https://ntfy.sh) (gratis, sin cuenta; el tema es el secreto).
#[derive(Debug, Clone)]
pub struct NtfyConfig {
    pub url: String,
    pub topic: String,
    pub token: Option<String>,
    /// Horario de «no molestar»: los avisos no urgentes esperan a que termine.
    pub quiet: Option<QuietHours>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    pub start: NaiveTime,
    pub end: NaiveTime,
}

impl QuietHours {
    /// «22:00-07:00» (puede cruzar la medianoche).
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || "NTFY_QUIET debe ser HH:MM-HH:MM, por ejemplo 22:00-07:00".to_string();
        let (a, b) = s.trim().split_once('-').ok_or_else(bad)?;
        let p = |x: &str| NaiveTime::parse_from_str(x.trim(), "%H:%M").map_err(|_| bad());
        let (start, end) = (p(a)?, p(b)?);
        if start == end {
            return Err(bad());
        }
        Ok(Self { start, end })
    }

    pub fn contains(&self, t: NaiveTime) -> bool {
        if self.start < self.end {
            t >= self.start && t < self.end
        } else {
            t >= self.start || t < self.end
        }
    }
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
    pub ntfy: Option<NtfyConfig>,
    /// Cifra en reposo los tokens de Google/Spotify (`JARVIS_SECRET_KEY`, ≥ 32 caracteres).
    pub secret_key: Option<SecretKey>,
    pub tts_voice_es: String,
    pub tts_voice_en: String,
    pub plugins_dir: PathBuf,
    pub open_meteo_url: String,
    pub open_meteo_geo_url: String,
    /// Símbolo de moneda para los gastos (`JARVIS_CURRENCY`, por defecto «$»).
    pub currency: String,
    pub news_url: String,
    /// Scripts de Home Assistant (`script.nombre`) para «estoy fuera» y «ya llegué».
    pub away_script: Option<String>,
    pub back_script: Option<String>,
}

/// Solo entidades `script.*` (no se aceptan cerraduras, alarmas ni otros dominios).
fn valid_script(s: &str, var: &str) -> Result<String, String> {
    let ok = s.strip_prefix("script.").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
    ok.then(|| s.to_string()).ok_or_else(|| format!("{var} debe ser una entidad de Home Assistant tipo script.nombre"))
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

        let ntfy = match g("NTFY_TOPIC") {
            Some(topic) => {
                // El tema funciona como contraseña: cualquiera que lo conozca puede leer y publicar.
                if topic.len() < 12 || !topic.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    return Err("NTFY_TOPIC debe tener ≥ 12 caracteres alfanuméricos (o - _) y ser difícil de adivinar".into());
                }
                Some(NtfyConfig {
                    url: g("NTFY_URL").unwrap_or_else(|| "https://ntfy.sh".into()).trim_end_matches('/').into(),
                    topic,
                    token: g("NTFY_TOKEN"),
                    quiet: g("NTFY_QUIET").map(|q| QuietHours::parse(&q)).transpose()?,
                })
            }
            None => None,
        };
        let secret_key = g("JARVIS_SECRET_KEY").map(|k| SecretKey::from_passphrase(&k)).transpose()?;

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
            ntfy,
            secret_key,
            tts_voice_es: g("TTS_VOICE_ES").unwrap_or_else(|| "es-MX-DaliaNeural".into()),
            tts_voice_en: g("TTS_VOICE_EN").unwrap_or_else(|| "en-US-GuyNeural".into()),
            open_meteo_url: "https://api.open-meteo.com/v1".into(),
            open_meteo_geo_url: "https://geocoding-api.open-meteo.com/v1".into(),
            currency: g("JARVIS_CURRENCY").map(|c| c.chars().take(4).collect()).unwrap_or_else(|| "$".into()),
            news_url: "https://news.google.com".into(),
            away_script: g("JARVIS_AWAY_SCRIPT").map(|s| valid_script(&s, "JARVIS_AWAY_SCRIPT")).transpose()?,
            back_script: g("JARVIS_BACK_SCRIPT").map(|s| valid_script(&s, "JARVIS_BACK_SCRIPT")).transpose()?,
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
    fn ntfy_topic_and_secret_key_are_validated() {
        assert!(cfg(&[("NTFY_TOPIC", "corto")]).is_err());
        assert!(cfg(&[("NTFY_TOPIC", "tema con espacios!!")]).is_err());
        let c = cfg(&[("NTFY_TOPIC", "jarvis-4f9a1c2b7e"), ("NTFY_URL", "https://ntfy.example.com/")]).unwrap();
        let n = c.ntfy.unwrap();
        assert_eq!((n.url.as_str(), n.topic.as_str()), ("https://ntfy.example.com", "jarvis-4f9a1c2b7e"));
        assert!(cfg(&[("JARVIS_SECRET_KEY", "corta")]).is_err());
        assert!(cfg(&[("JARVIS_SECRET_KEY", &"k".repeat(40))]).unwrap().secret_key.is_some());
    }

    #[test]
    fn quiet_hours_cross_midnight_and_reject_garbage() {
        let q = QuietHours::parse("22:00-07:00").unwrap();
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        assert!(q.contains(t(23, 0)) && q.contains(t(3, 0)) && q.contains(t(22, 0)) && q.contains(t(6, 59)));
        assert!(!q.contains(t(7, 0)) && !q.contains(t(12, 0)) && !q.contains(t(21, 59)));
        let day = QuietHours::parse("13:00-15:00").unwrap();
        assert!(day.contains(t(14, 0)) && !day.contains(t(15, 0)) && !day.contains(t(12, 0)));
        for bad in ["", "22:00", "25:00-07:00", "10:00-10:00", "a-b"] {
            assert!(QuietHours::parse(bad).is_err(), "{bad}");
        }
        let c = cfg(&[("NTFY_TOPIC", "jarvis-4f9a1c2b7e"), ("NTFY_QUIET", "23:00-06:30")]).unwrap();
        assert!(c.ntfy.unwrap().quiet.is_some());
        assert!(cfg(&[("NTFY_TOPIC", "jarvis-4f9a1c2b7e"), ("NTFY_QUIET", "x")]).is_err());
    }

    #[test]
    fn away_scripts_must_be_script_entities() {
        let c = cfg(&[("JARVIS_AWAY_SCRIPT", "script.jarvis_away"), ("JARVIS_BACK_SCRIPT", "script.vuelta_2")]).unwrap();
        assert_eq!((c.away_script.as_deref(), c.back_script.as_deref()), (Some("script.jarvis_away"), Some("script.vuelta_2")));
        for bad in ["lock.puerta", "script.", "script.Mayusculas", "script.a b", "alarm_control_panel.casa"] {
            assert!(cfg(&[("JARVIS_AWAY_SCRIPT", bad)]).is_err(), "{bad}");
        }
        assert!(cfg(&[]).unwrap().away_script.is_none());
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
