//! Agente local de JARVIS: servidor HTTP/WebSocket en 127.0.0.1 protegido con token, voz y puente al cloud.

pub mod audio;
pub mod auth;
pub mod boot;
pub mod cloud;
pub mod server;
pub mod stt;
pub mod voice;

pub use server::{router, AppState};

#[cfg(feature = "mic")]
pub mod mic;
#[cfg(any(feature = "screen", feature = "typing"))]
pub mod screen;
#[cfg(feature = "tts")]
pub mod tts;
#[cfg(feature = "wakeword")]
pub mod wakeword;
