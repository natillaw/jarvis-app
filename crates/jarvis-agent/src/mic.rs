//! Micrófono con `cpal` (feature `mic`).

use crate::audio::{downmix, resample, to_i16};
use crate::voice::{encode_wav, Recorder, SilenceDetector};
use async_trait::async_trait;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub struct CpalRecorder;

const TARGET_RATE: u32 = 16_000;
/// Umbral de voz sobre muestras de 16 bits (el mismo valor que usaba la versión de Node).
const SPEECH_THRESHOLD: f32 = 350.0;
const SILENCE_MS: u32 = 1000;

fn to_f32_mono<T: Copy>(data: &[T], channels: usize, conv: impl Fn(T) -> f32) -> Vec<f32> {
    let f: Vec<f32> = data.iter().map(|s| conv(*s)).collect();
    downmix(&f, channels)
}

fn record_blocking(max_seconds: u32) -> Result<Vec<u8>, String> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("no encontré ningún micrófono")?;
    let config = device.default_input_config().map_err(|e| format!("configuración del micrófono: {e}"))?;
    let channels = config.channels() as usize;
    let rate = config.sample_rate() as u32;
    let format = config.sample_format();
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let err_fn = |e| tracing::warn!("error en el flujo del micrófono: {e}");

    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream(
            config.into(),
            move |d: &[f32], _: &_| {
                let _ = tx.send(to_f32_mono(d, channels, |s| s));
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            config.into(),
            move |d: &[i16], _: &_| {
                let _ = tx.send(to_f32_mono(d, channels, |s| f32::from(s) / 32768.0));
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_input_stream(
            config.into(),
            move |d: &[u16], _: &_| {
                let _ = tx.send(to_f32_mono(d, channels, |s| (f32::from(s) - 32768.0) / 32768.0));
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I32 => device.build_input_stream(
            config.into(),
            move |d: &[i32], _: &_| {
                let _ = tx.send(to_f32_mono(d, channels, |s| s as f32 / 2_147_483_648.0));
            },
            err_fn,
            None,
        ),
        other => return Err(format!("formato de audio no soportado: {other}")),
    }
    .map_err(|e| format!("no se pudo abrir el micrófono: {e}"))?;
    stream.play().map_err(|e| format!("no se pudo iniciar la captura: {e}"))?;

    let mut detector = SilenceDetector::new(SPEECH_THRESHOLD, SILENCE_MS, rate);
    let mut samples: Vec<f32> = vec![];
    let deadline = Instant::now() + Duration::from_secs(u64::from(max_seconds));
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(block) => {
                let done = detector.push(&to_i16(&block));
                samples.extend(block);
                if done {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("el micrófono se desconectó".into()),
        }
    }
    drop(stream);
    Ok(encode_wav(&to_i16(&resample(&samples, rate, TARGET_RATE)), TARGET_RATE))
}

#[async_trait]
impl Recorder for CpalRecorder {
    async fn record_wav(&self, max_seconds: u32) -> Result<Vec<u8>, String> {
        // El flujo de cpal no es `Send`: toda la captura ocurre en un hilo bloqueante.
        tokio::task::spawn_blocking(move || record_blocking(max_seconds)).await.map_err(|e| e.to_string())?
    }
}
