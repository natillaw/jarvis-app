//! Entrada y salida de voz. La captura de micrófono y la síntesis son opcionales (features `mic` y `tts`);
//! sin ellas el agente sigue funcionando por texto.

use async_trait::async_trait;

/// Graba del micrófono hasta que hay silencio (o se agota el tiempo) y devuelve un WAV mono de 16 kHz.
#[async_trait]
pub trait Recorder: Send + Sync {
    async fn record_wav(&self, max_seconds: u32) -> Result<Vec<u8>, String>;
}

/// Texto → audio MP3.
#[async_trait]
pub trait Tts: Send + Sync {
    async fn synthesize(&self, text: &str, voice: &str) -> Result<Vec<u8>, String>;
}

/// RMS de una muestra de audio PCM de 16 bits.
pub fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Detector de fin de frase: se dispara cuando, tras haber hablado, hay `silence_ms` seguidos por debajo del umbral.
pub struct SilenceDetector {
    threshold: f32,
    silence_samples: usize,
    spoken: bool,
    quiet_run: usize,
}

impl SilenceDetector {
    pub fn new(threshold: f32, silence_ms: u32, sample_rate: u32) -> Self {
        Self { threshold, silence_samples: (u64::from(silence_ms) * u64::from(sample_rate) / 1000) as usize, spoken: false, quiet_run: 0 }
    }

    /// Alimenta un bloque; devuelve `true` cuando la persona terminó de hablar.
    pub fn push(&mut self, block: &[i16]) -> bool {
        if rms(block) > self.threshold {
            self.spoken = true;
            self.quiet_run = 0;
        } else if self.spoken {
            self.quiet_run += block.len();
        }
        self.spoken && self.quiet_run >= self.silence_samples
    }

    pub fn has_spoken(&self) -> bool {
        self.spoken
    }
}

/// Codifica PCM mono de 16 bits como un WAV en memoria (cabecera de 44 bytes).
pub fn encode_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // tamaño del bloque fmt
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // bytes por segundo
    out.extend_from_slice(&2u16.to_le_bytes()); // alineación del bloque
    out.extend_from_slice(&16u16.to_le_bytes()); // bits por muestra
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_of_silence_and_a_square_wave() {
        assert_eq!(rms(&[]), 0.0);
        assert_eq!(rms(&[0; 100]), 0.0);
        assert!((rms(&[1000, -1000, 1000, -1000]) - 1000.0).abs() < 0.01);
    }

    #[test]
    fn detector_waits_for_speech_then_for_enough_silence() {
        let mut d = SilenceDetector::new(350.0, 1000, 16_000);
        // Silencio inicial: nunca se dispara (todavía no habló)
        for _ in 0..40 {
            assert!(!d.push(&[0; 1600]));
        }
        assert!(!d.has_spoken());
        // Habla
        assert!(!d.push(&[2000; 1600]));
        assert!(d.has_spoken());
        // 0,9 s de silencio no alcanza; 1 s sí
        for _ in 0..9 {
            assert!(!d.push(&[0; 1600]));
        }
        assert!(d.push(&[0; 1600]));
    }

    #[test]
    fn speech_resets_the_silence_counter() {
        let mut d = SilenceDetector::new(350.0, 500, 16_000);
        d.push(&[2000; 1600]);
        for _ in 0..4 {
            assert!(!d.push(&[0; 1600]));
        }
        assert!(!d.push(&[2000; 1600])); // vuelve a hablar
        for _ in 0..4 {
            assert!(!d.push(&[0; 1600]));
        }
        assert!(d.push(&[0; 1600]));
    }

    #[test]
    fn wav_header_is_well_formed() {
        let wav = encode_wav(&[1, -1, 256], 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 6);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 6);
        assert_eq!(wav.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes(wav[44..46].try_into().unwrap()), 1);
    }
}
