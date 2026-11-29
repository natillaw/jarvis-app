//! Relé hacia el agente del PC: el agente se conecta por WebSocket y el cloud le reenvía órdenes.
//! También se ofrece al LLM del cloud como la habilidad `pc`, para «abre Chrome en mi PC» desde el móvil.

use async_trait::async_trait;
use jarvis_core::error::SkillError;
use jarvis_core::skills::{Call, Skill, SkillOutput};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Default)]
pub struct Relay {
    /// Canal hacia el agente del PC (si está conectado).
    pub agent: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
    pub pending: Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>,
}

pub const OFFLINE: &str = "El Agent de PC no está conectado ahora mismo";

impl Relay {
    pub fn online(&self) -> bool {
        self.agent.lock().unwrap().as_ref().is_some_and(|tx| !tx.is_closed())
    }

    /// Envía una orden al agente y espera su resultado.
    pub async fn send(&self, text: &str, timeout: Duration) -> Result<Value, String> {
        let tx = self.agent.lock().unwrap().clone().filter(|tx| !tx.is_closed()).ok_or(OFFLINE)?;
        let id = uuid::Uuid::new_v4().to_string();
        let (done_tx, done_rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), done_tx);
        if tx.send(json!({"type": "run_command", "id": id, "text": text}).to_string()).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(OFFLINE.into());
        }
        match tokio::time::timeout(timeout, done_rx).await {
            Ok(Ok(v)) => Ok(v),
            _ => {
                self.pending.lock().unwrap().remove(&id);
                Err("El Agent no respondió a tiempo".into())
            }
        }
    }
}

/// Habilidad del LLM del cloud: ejecuta una orden en el PC si está encendido. El PC la trata como remota:
/// no puede confirmar acciones de riesgo (apagar, reiniciar…) ni escribir con el teclado.
pub struct PcRelay(pub Relay);

#[async_trait]
impl Skill for PcRelay {
    fn name(&self) -> &str {
        "pc"
    }
    fn description(&self) -> String {
        "Ejecuta una orden en el PC del usuario (abrir una app, subir el volumen, ver el estado del equipo, buscar un archivo...). \
         Solo funciona si el PC está encendido y conectado. Pásale la orden en lenguaje natural, tal como la diría el usuario."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["command"], "properties": {
            "command": {"type": "string", "description": "Orden para el PC, p. ej. «abre Chrome» o «baja el volumen»"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let command = args["command"].as_str().map(str::trim).filter(|c| !c.is_empty() && c.chars().count() <= 500);
        let Some(command) = command else { return Err(SkillError::Invalid("falta «command»".into())) };
        match self.0.send(command, Duration::from_secs(15)).await {
            Ok(v) => Ok(SkillOutput::text(v["text"].as_str().or(v["response"].as_str()).unwrap_or("Hecho.").to_string())),
            Err(e) if e == OFFLINE => {
                Ok(SkillOutput::text(call.lang.tr(
                    "Tu PC está apagado o desconectado, así que no puedo hacer eso ahora.",
                    "Your PC is off or disconnected, so I can't do that right now.",
                )))
            }
            Err(e) => Err(SkillError::Failed(e)),
        }
    }
}
