//! Voz → texto con Whisper (Groq).

use async_trait::async_trait;
use reqwest::multipart::{Form, Part};

#[async_trait]
pub trait Stt: Send + Sync {
    /// Transcribe un WAV (PCM 16 bits).
    async fn transcribe(&self, wav: Vec<u8>) -> Result<String, String>;
}

pub struct GroqStt {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
}

impl GroqStt {
    pub fn new(http: reqwest::Client, base_url: &str, api_key: &str, model: &str) -> Self {
        Self { http, base_url: base_url.trim_end_matches('/').into(), api_key: api_key.into(), model: model.into() }
    }
}

#[async_trait]
impl Stt for GroqStt {
    async fn transcribe(&self, wav: Vec<u8>) -> Result<String, String> {
        let part = Part::bytes(wav).file_name("audio.wav").mime_str("audio/wav").map_err(|e| e.to_string())?;
        let form = Form::new().part("file", part).text("model", self.model.clone()).text("response_format", "text");
        let resp = self
            .http
            .post(format!("{}/audio/transcriptions", self.base_url))
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("no se pudo contactar con el servicio de voz: {}", e.without_url()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("el servicio de voz respondió {status}"));
        }
        Ok(resp.text().await.map_err(|e| e.to_string())?.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn sends_a_multipart_wav_and_returns_trimmed_text() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .and(header("authorization", "Bearer k"))
            .respond_with(ResponseTemplate::new(200).set_body_string("  hola jarvis \n"))
            .mount(&server)
            .await;
        let stt = GroqStt::new(reqwest::Client::new(), &server.uri(), "k", "whisper-x");
        assert_eq!(stt.transcribe(vec![1, 2, 3]).await.unwrap(), "hola jarvis");
        let req = &server.received_requests().await.unwrap()[0];
        let body = String::from_utf8_lossy(&req.body).to_string();
        assert!(body.contains("name=\"model\"") && body.contains("whisper-x") && body.contains("audio.wav"));
    }

    #[tokio::test]
    async fn errors_do_not_leak_the_api_key() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let err = GroqStt::new(reqwest::Client::new(), &server.uri(), "clave-secreta", "m").transcribe(vec![0]).await.unwrap_err();
        assert!(err.contains("401") && !err.contains("clave-secreta"));
    }
}
