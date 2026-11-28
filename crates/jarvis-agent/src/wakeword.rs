//! Palabra de activación con `rustpotter` (feature `wakeword`). No usa ningún servicio externo.
//!
//! Hace falta un modelo (`.rpw`) de tu propia voz diciendo «Jarvis»; se crea con `rustpotter-cli`
//! (ver README). Se indica en `JARVIS_WAKEWORD_FILE`.

use crate::audio::{downmix, resample};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rustpotter::{AudioFmt, Endianness, Rustpotter, RustpotterConfig, SampleFormat};
use std::sync::mpsc;
use tokio::sync::mpsc as tokio_mpsc;

/// Abre el micrófono en un hilo propio y envía `()` cada vez que oye la palabra de activación.
/// Devuelve un error si no hay micrófono o el modelo no carga.
pub fn spawn(model_path: String, threshold: f32) -> Result<tokio_mpsc::UnboundedReceiver<()>, String> {
    let (hit_tx, hit_rx) = tokio_mpsc::unbounded_channel();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("jarvis-wakeword".into())
        .spawn(move || {
            let run = || -> Result<(), String> {
                let host = cpal::default_host();
                let device = host.default_input_device().ok_or("no encontré ningún micrófono")?;
                let config = device.default_input_config().map_err(|e| e.to_string())?;
                let (channels, rate) = (config.channels() as usize, config.sample_rate() as u32);

                let mut cfg = RustpotterConfig {
                    fmt: AudioFmt { sample_rate: 16_000, sample_format: SampleFormat::F32, channels: 1, endianness: Endianness::Native },
                    ..Default::default()
                };
                cfg.detector.threshold = threshold;
                let mut spotter = Rustpotter::new(&cfg)?;
                spotter.add_wakeword_from_file("jarvis", &model_path)?;
                let frame = spotter.get_samples_per_frame();

                let (tx, rx) = mpsc::channel::<Vec<f32>>();
                let err_fn = |e| tracing::warn!("micrófono (wake word): {e}");
                let stream = match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_input_stream(
                        config.into(),
                        move |d: &[f32], _: &_| {
                            let _ = tx.send(downmix(d, channels));
                        },
                        err_fn,
                        None,
                    ),
                    cpal::SampleFormat::I16 => device.build_input_stream(
                        config.into(),
                        move |d: &[i16], _: &_| {
                            let f: Vec<f32> = d.iter().map(|s| f32::from(*s) / 32768.0).collect();
                            let _ = tx.send(downmix(&f, channels));
                        },
                        err_fn,
                        None,
                    ),
                    other => return Err(format!("formato de audio no soportado para la palabra de activación: {other}")),
                }
                .map_err(|e| e.to_string())?;
                stream.play().map_err(|e| e.to_string())?;
                let _ = ready_tx.send(Ok(()));

                let mut pending: Vec<f32> = vec![];
                while let Ok(block) = rx.recv() {
                    pending.extend(resample(&block, rate, 16_000));
                    while pending.len() >= frame {
                        let chunk: Vec<f32> = pending.drain(..frame).collect();
                        if spotter.process_samples(chunk).is_some() && hit_tx.send(()).is_err() {
                            return Ok(());
                        }
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                let _ = ready_tx.send(Err(e));
            }
        })
        .map_err(|e| e.to_string())?;
    ready_rx.recv().map_err(|_| "el hilo de la palabra de activación terminó".to_string())??;
    Ok(hit_rx)
}
