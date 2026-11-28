//! Síntesis de voz con las voces neuronales de Edge (feature `tts`).

use crate::voice::Tts;
use async_trait::async_trait;
use msedge_tts::tts::client::connect;
use msedge_tts::tts::SpeechConfig;

pub struct EdgeTts;

#[async_trait]
impl Tts for EdgeTts {
    async fn synthesize(&self, text: &str, voice: &str) -> Result<Vec<u8>, String> {
        let (text, voice) = (text.to_string(), voice.to_string());
        tokio::task::spawn_blocking(move || {
            let config = SpeechConfig { voice_name: voice, audio_format: "audio-24khz-48kbitrate-mono-mp3".into(), pitch: 0, rate: 0, volume: 0 };
            let mut client = connect().map_err(|e| format!("no se pudo conectar con el servicio de voz: {e}"))?;
            let audio = client.synthesize(&text, &config).map_err(|e| format!("no se pudo sintetizar: {e}"))?;
            Ok(audio.audio_bytes)
        })
        .await
        .map_err(|e| e.to_string())?
    }
}
