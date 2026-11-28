use serde::Serialize;

/// Eventos que el asistente emite sin que nadie los pida (temporizadores, resumen matutino...).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    TimerDone {
        id: u64,
        label: String,
        missed: bool,
    },
    Briefing {
        text: String,
    },
    /// Una conversación iniciada por la palabra de activación (el micrófono estaba abierto sin que nadie pulsara nada).
    Voice {
        heard: String,
        text: String,
        language: String,
        audio: Option<String>,
    },
}
