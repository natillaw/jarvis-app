//! Núcleo de JARVIS: LLM con tool-calling, habilidades, memoria, temporizadores y métricas.
pub mod agent;
pub mod config;
pub mod error;
pub mod events;
pub mod fast;
pub mod lang;
pub mod llm;
pub mod memory;
pub mod metrics;
pub mod platform;
pub mod runtime;
pub mod skills;
pub mod store;
pub mod testing;
pub mod timers;

#[cfg(target_os = "windows")]
mod platform_windows;
