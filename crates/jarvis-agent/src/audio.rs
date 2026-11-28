//! Utilidades de audio puras (sin dispositivos), probadas por separado: mezcla a mono y remuestreo a 16 kHz.

/// Mezcla un bloque intercalado de `channels` canales a mono promediando.
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect()
}

/// Remuestrea mono a `to_rate` por interpolación lineal (suficiente para voz hacia Whisper).
pub fn resample(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate || input.is_empty() {
        return input.to_vec();
    }
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    (0..out_len)
        .map(|i| {
            let pos = i as f64 * ratio;
            let idx = pos.floor() as usize;
            let frac = (pos - idx as f64) as f32;
            let a = input[idx];
            let b = *input.get(idx + 1).unwrap_or(&a);
            a + (b - a) * frac
        })
        .collect()
}

pub fn to_i16(samples: &[f32]) -> Vec<i16> {
    samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_averages_channels() {
        assert_eq!(downmix(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(downmix(&[0.2, 0.4], 1), vec![0.2, 0.4]);
        assert_eq!(downmix(&[1.0, 2.0, 3.0, 9.0], 3), vec![2.0], "descarta la trama incompleta");
    }

    #[test]
    fn resample_keeps_duration_and_a_sine_frequency() {
        // 1 s de seno de 440 Hz a 48 kHz → 16 kHz
        let src: Vec<f32> = (0..48_000).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin()).collect();
        let out = resample(&src, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        let crossings = out.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((438..=442).contains(&crossings), "cruces por cero: {crossings}");
        assert_eq!(resample(&src[..10], 16_000, 16_000), src[..10].to_vec());
        assert!(resample(&[], 8000, 16_000).is_empty());
        // subir de 8 kHz a 16 kHz duplica la longitud
        assert_eq!(resample(&[0.0, 1.0, 0.0, 1.0], 8_000, 16_000).len(), 8);
    }

    #[test]
    fn i16_conversion_clamps() {
        assert_eq!(to_i16(&[0.0, 1.0, -1.0, 2.0, -2.0]), vec![0, 32767, -32767, 32767, -32767]);
    }
}
