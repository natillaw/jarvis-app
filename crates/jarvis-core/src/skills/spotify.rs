use super::*;
use crate::config::SpotifyConfig;
use crate::store::{JsonStore, SecretKey};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Mutex;

#[derive(Default, Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_at: Option<DateTime<Utc>>,
}

/// Cliente de la API Web de Spotify con OAuth (código de autorización). Los tokens se guardan en el
/// directorio de datos del usuario, nunca en un `.env`.
pub struct SpotifyClient {
    cfg: SpotifyConfig,
    http: reqwest::Client,
    tokens: JsonStore<Tokens>,
    api_url: String,
    accounts_url: String,
    pending_state: Mutex<Option<String>>,
}

const SCOPES: &str = "user-modify-playback-state user-read-playback-state user-read-currently-playing";

impl SpotifyClient {
    pub fn new(cfg: SpotifyConfig, http: reqwest::Client, data_dir: &std::path::Path) -> std::io::Result<Self> {
        Self::new_sealed(cfg, http, data_dir, None)
    }

    /// Con `key`, los tokens se guardan cifrados (AES-256-GCM) en el disco.
    pub fn new_sealed(cfg: SpotifyConfig, http: reqwest::Client, data_dir: &std::path::Path, key: Option<&SecretKey>) -> std::io::Result<Self> {
        Self::with_urls_sealed(cfg, http, data_dir, "https://api.spotify.com/v1", "https://accounts.spotify.com", key)
    }

    pub fn with_urls(cfg: SpotifyConfig, http: reqwest::Client, data_dir: &std::path::Path, api_url: &str, accounts_url: &str) -> std::io::Result<Self> {
        Self::with_urls_sealed(cfg, http, data_dir, api_url, accounts_url, None)
    }

    fn with_urls_sealed(
        cfg: SpotifyConfig,
        http: reqwest::Client,
        data_dir: &std::path::Path,
        api_url: &str,
        accounts_url: &str,
        key: Option<&SecretKey>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            cfg,
            http,
            tokens: JsonStore::open_sealed(data_dir.join("spotify.json"), key)?,
            api_url: api_url.trim_end_matches('/').into(),
            accounts_url: accounts_url.trim_end_matches('/').into(),
            pending_state: Mutex::new(None),
        })
    }

    pub fn is_logged_in(&self) -> bool {
        self.tokens.read(|t| !t.refresh_token.is_empty())
    }

    /// URL a la que se manda al usuario; guarda un `state` aleatorio contra CSRF.
    pub fn begin_login(&self) -> String {
        let state = uuid::Uuid::new_v4().simple().to_string();
        *self.pending_state.lock().unwrap() = Some(state.clone());
        reqwest::Url::parse_with_params(
            &format!("{}/authorize", self.accounts_url),
            [("response_type", "code"), ("client_id", &self.cfg.client_id), ("scope", SCOPES), ("redirect_uri", &self.cfg.redirect_uri), ("state", &state)],
        )
        .expect("URL válida")
        .into()
    }

    pub async fn complete_login(&self, code: &str, state: &str) -> Result<(), SkillError> {
        let expected = self.pending_state.lock().unwrap().take();
        if expected.as_deref() != Some(state) {
            return Err(SkillError::Denied("el estado de inicio de sesión no coincide (posible CSRF)".into()));
        }
        self.token_request(&[("grant_type", "authorization_code"), ("code", code), ("redirect_uri", &self.cfg.redirect_uri)]).await
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<(), SkillError> {
        let resp =
            self.http.post(format!("{}/api/token", self.accounts_url)).basic_auth(&self.cfg.client_id, Some(&self.cfg.client_secret)).form(form).send().await?;
        if !resp.status().is_success() {
            return Err(SkillError::Failed(format!("Spotify rechazó la autorización ({})", resp.status())));
        }
        let v: Value = resp.json().await?;
        let access = v["access_token"].as_str().ok_or_else(|| SkillError::Failed("respuesta de Spotify sin access_token".into()))?.to_string();
        let refresh = v["refresh_token"].as_str().map(str::to_string);
        let expires = Utc::now() + Duration::seconds(v["expires_in"].as_i64().unwrap_or(3600));
        self.tokens.update(|t| {
            t.access_token = access;
            if let Some(r) = refresh {
                t.refresh_token = r;
            }
            t.expires_at = Some(expires);
        })?;
        Ok(())
    }

    async fn access_token(&self) -> Result<String, SkillError> {
        let (access, refresh, exp) = self.tokens.read(|t| (t.access_token.clone(), t.refresh_token.clone(), t.expires_at));
        if refresh.is_empty() {
            return Err(SkillError::Failed("Spotify no está conectado: abre /spotify/login para autorizarlo".into()));
        }
        if !access.is_empty() && exp.is_some_and(|e| e > Utc::now() + Duration::seconds(60)) {
            return Ok(access);
        }
        self.token_request(&[("grant_type", "refresh_token"), ("refresh_token", &refresh)]).await?;
        Ok(self.tokens.read(|t| t.access_token.clone()))
    }

    async fn call(&self, method: reqwest::Method, path: &str, query: &[(&str, String)], body: Option<Value>) -> Result<Option<Value>, SkillError> {
        let token = self.access_token().await?;
        let mut req = self.http.request(method, format!("{}{path}", self.api_url)).bearer_auth(token).query(query);
        req = match body {
            Some(b) => req.json(&b),
            None => req.header("content-length", "0"),
        };
        let resp = req.send().await?;
        match resp.status().as_u16() {
            200 | 201 => Ok(resp.json().await.ok()),
            202 | 204 => Ok(None),
            404 => Err(SkillError::Failed("no hay ningún dispositivo de Spotify activo; abre Spotify y reproduce algo una vez".into())),
            403 => Err(SkillError::Failed("Spotify rechazó la acción (el control de reproducción requiere Premium)".into())),
            s => Err(SkillError::Failed(format!("Spotify respondió {s}"))),
        }
    }

    /// Busca y reproduce. Devuelve el nombre de lo que suena.
    pub async fn play_query(&self, query: &str) -> Result<String, SkillError> {
        let q = query.to_lowercase();
        let want_artist = ["artista", "artist", "grupo", "banda"].iter().any(|w| q.contains(w));
        let want_playlist = ["playlist", "lista de reproducción", "lista de reproduccion"].iter().any(|w| q.contains(w));
        let v = self
            .call(reqwest::Method::GET, "/search", &[("q", query.to_string()), ("type", "track,artist,playlist".into()), ("limit", "1".into())], None)
            .await?
            .unwrap_or_default();
        let track = v.pointer("/tracks/items/0").filter(|x| !x.is_null());
        let artist = v.pointer("/artists/items/0").filter(|x| !x.is_null());
        let playlist = v.pointer("/playlists/items/0").filter(|x| !x.is_null());
        let (item, is_track) = if want_playlist {
            playlist.map(|p| (p, false))
        } else if want_artist {
            artist.map(|a| (a, false))
        } else {
            None
        }
        .or(track.map(|t| (t, true)))
        .or(artist.map(|a| (a, false)))
        .or(playlist.map(|p| (p, false)))
        .ok_or_else(|| SkillError::Failed(format!("no encontré «{query}» en Spotify")))?;
        let uri = item["uri"].as_str().ok_or_else(|| SkillError::Failed("resultado de Spotify sin uri".into()))?;
        let name = item["name"].as_str().unwrap_or(query).to_string();
        let body = if is_track { json!({"uris": [uri]}) } else { json!({"context_uri": uri}) };
        self.call(reqwest::Method::PUT, "/me/player/play", &[], Some(body)).await?;
        Ok(name)
    }

    pub async fn resume(&self) -> Result<(), SkillError> {
        self.call(reqwest::Method::PUT, "/me/player/play", &[], Some(json!({}))).await.map(|_| ())
    }
    pub async fn pause(&self) -> Result<(), SkillError> {
        self.call(reqwest::Method::PUT, "/me/player/pause", &[], None).await.map(|_| ())
    }
    pub async fn next(&self) -> Result<(), SkillError> {
        self.call(reqwest::Method::POST, "/me/player/next", &[], None).await.map(|_| ())
    }
    pub async fn previous(&self) -> Result<(), SkillError> {
        self.call(reqwest::Method::POST, "/me/player/previous", &[], None).await.map(|_| ())
    }
    pub async fn set_volume(&self, percent: u8) -> Result<(), SkillError> {
        self.call(reqwest::Method::PUT, "/me/player/volume", &[("volume_percent", percent.min(100).to_string())], None).await.map(|_| ())
    }
    pub async fn current(&self) -> Result<Option<String>, SkillError> {
        let v = self.call(reqwest::Method::GET, "/me/player/currently-playing", &[], None).await?;
        Ok(v.and_then(|v| {
            let name = v.pointer("/item/name")?.as_str()?.to_string();
            let artists: Vec<&str> = v.pointer("/item/artists")?.as_array()?.iter().filter_map(|a| a["name"].as_str()).collect();
            Some(format!("{name} — {}", artists.join(", ")))
        }))
    }
}

pub struct SpotifySkill(pub Arc<SpotifyClient>);

#[async_trait]
impl Skill for SpotifySkill {
    fn name(&self) -> &str {
        "spotify"
    }
    fn description(&self) -> String {
        "Controla Spotify: reproduce una canción/artista/playlist, pausa, reanuda, siguiente, anterior, volumen o dice qué suena.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["play", "pause", "next", "previous", "current", "volume"]},
            "query": {"type": "string", "description": "Qué reproducir (play); sin query reanuda"},
            "level": {"type": "integer", "minimum": 0, "maximum": 100}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        match require_str(&args, "action")? {
            "play" => match str_arg(&args, "query") {
                Some(q) => {
                    let name = self.0.play_query(q).await?;
                    Ok(SkillOutput::text(l.tr(&format!("Reproduciendo {name}."), &format!("Playing {name}."))))
                }
                None => {
                    self.0.resume().await?;
                    Ok(SkillOutput::text(l.tr("Reanudando.", "Resuming.")))
                }
            },
            "pause" => self.0.pause().await.map(|_| SkillOutput::text(l.tr("Pausado.", "Paused."))),
            "next" => self.0.next().await.map(|_| SkillOutput::text(l.tr("Siguiente canción.", "Next track."))),
            "previous" => self.0.previous().await.map(|_| SkillOutput::text(l.tr("Canción anterior.", "Previous track."))),
            "volume" => {
                let lvl = args.get("level").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta level".into()))?;
                self.0.set_volume(lvl.min(100) as u8).await.map(|_| SkillOutput::text(l.tr("Volumen de Spotify ajustado.", "Spotify volume set.")))
            }
            "current" => Ok(SkillOutput::text(match self.0.current().await? {
                Some(t) => l.tr(&format!("Suena {t}."), &format!("Now playing {t}.")).to_string(),
                None => l.tr("No suena nada ahora.", "Nothing is playing.").to_string(),
            })),
            other => Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn cfg() -> SpotifyConfig {
        SpotifyConfig { client_id: "cid".into(), client_secret: "sec".into(), redirect_uri: "http://127.0.0.1:3847/spotify/callback".into() }
    }

    async fn logged_in(server: &MockServer) -> (Arc<SpotifyClient>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        Mock::given(method("POST"))
            .and(path("/api/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "AT", "refresh_token": "RT", "expires_in": 3600})))
            .mount(server)
            .await;
        let c = Arc::new(SpotifyClient::with_urls(cfg(), reqwest::Client::new(), dir.path(), &server.uri(), &server.uri()).unwrap());
        let url = c.begin_login();
        let state = reqwest::Url::parse(&url).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
        c.complete_login("code123", &state).await.unwrap();
        (c, dir)
    }

    #[tokio::test]
    async fn login_checks_state_and_stores_tokens_on_disk() {
        let server = MockServer::start().await;
        let (c, dir) = logged_in(&server).await;
        assert!(c.is_logged_in());
        let saved = std::fs::read_to_string(dir.path().join("spotify.json")).unwrap();
        assert!(saved.contains("RT"));
        // un state falso o repetido se rechaza
        assert!(matches!(c.complete_login("x", "otro").await, Err(SkillError::Denied(_))));
        let url = c.begin_login();
        assert!(url.contains("client_id=cid") && url.contains("scope=user-modify-playback-state"));
        assert!(!url.contains("sec"), "el secreto no debe ir en la URL");
    }

    #[tokio::test]
    async fn plays_a_track_found_by_search() {
        let server = MockServer::start().await;
        let (c, _d) = logged_in(&server).await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .and(query_param("q", "bohemian rhapsody"))
            .and(header("authorization", "Bearer AT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "tracks": {"items": [{"name": "Bohemian Rhapsody", "uri": "spotify:track:1"}]},
                "artists": {"items": [{"name": "Queen", "uri": "spotify:artist:9"}]},
                "playlists": {"items": [null]}})))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/me/player/play"))
            .and(body_json(json!({"uris": ["spotify:track:1"]})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let out = SpotifySkill(c).run(json!({"action": "play", "query": "bohemian rhapsody"}), &Call { lang: Lang::Es }).await.unwrap();
        assert_eq!(out.text, "Reproduciendo Bohemian Rhapsody.");
    }

    #[tokio::test]
    async fn artist_hint_plays_the_artist_context() {
        let server = MockServer::start().await;
        let (c, _d) = logged_in(&server).await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tracks": {"items": [{"name": "Una", "uri": "spotify:track:1"}]}, "artists": {"items": [{"name": "Queen", "uri": "spotify:artist:9"}]}})))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/me/player/play"))
            .and(body_json(json!({"context_uri": "spotify:artist:9"})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(c.play_query("artista queen").await.unwrap(), "Queen");
    }

    #[tokio::test]
    async fn current_pause_and_friendly_errors() {
        let server = MockServer::start().await;
        let (c, _d) = logged_in(&server).await;
        Mock::given(method("GET"))
            .and(path("/me/player/currently-playing"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"item": {"name": "Yellow", "artists": [{"name": "Coldplay"}]}})))
            .mount(&server)
            .await;
        assert_eq!(c.current().await.unwrap().unwrap(), "Yellow — Coldplay");
        Mock::given(method("PUT")).and(path("/me/player/pause")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        assert!(c.pause().await.unwrap_err().to_string().contains("dispositivo"));
        Mock::given(method("POST")).and(path("/me/player/next")).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        assert!(c.next().await.unwrap_err().to_string().contains("Premium"));
    }

    #[tokio::test]
    async fn expired_tokens_are_refreshed_and_logged_out_users_get_a_hint() {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let c = SpotifyClient::with_urls(cfg(), reqwest::Client::new(), dir.path(), &server.uri(), &server.uri()).unwrap();
        assert!(c.pause().await.unwrap_err().to_string().contains("/spotify/login"));
        // refresh token guardado pero access vencido
        std::fs::write(dir.path().join("spotify.json"), r#"{"access_token":"OLD","refresh_token":"RT","expires_at":"2020-01-01T00:00:00Z"}"#).unwrap();
        let c = SpotifyClient::with_urls(cfg(), reqwest::Client::new(), dir.path(), &server.uri(), &server.uri()).unwrap();
        Mock::given(method("POST"))
            .and(path("/api/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "NEW", "expires_in": 3600})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/me/player/pause"))
            .and(header("authorization", "Bearer NEW"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        c.pause().await.unwrap();
        // el refresh token se conserva cuando la respuesta no trae uno nuevo
        assert!(c.is_logged_in());
    }
}
