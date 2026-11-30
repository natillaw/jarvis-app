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

/// Se llama con (id de la aprobación, texto de lo que se pide) cuando el PC deja una acción de riesgo pendiente.
pub type ConfirmationHook = Arc<dyn Fn(String, String) + Send + Sync>;

#[derive(Clone, Default)]
pub struct Relay {
    /// Cómo pedir la aprobación al usuario (un aviso en su teléfono). Sin él, las acciones de riesgo remotas no se pueden aprobar.
    pub approval_hook: Arc<Mutex<Option<ConfirmationHook>>>,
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

impl Relay {
    /// Reenvía al PC la decisión del usuario sobre una aprobación pendiente y espera su resultado.
    pub async fn approve(&self, id: &str, accept: bool, timeout: Duration) -> Result<Value, String> {
        let tx = self.agent.lock().unwrap().clone().filter(|tx| !tx.is_closed()).ok_or(OFFLINE)?;
        let req = uuid::Uuid::new_v4().to_string();
        let (done_tx, done_rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(req.clone(), done_tx);
        if tx.send(json!({"type": "approve", "req": req, "id": id, "accept": accept}).to_string()).is_err() {
            self.pending.lock().unwrap().remove(&req);
            return Err(OFFLINE.into());
        }
        match tokio::time::timeout(timeout, done_rx).await {
            Ok(Ok(v)) => Ok(v),
            _ => {
                self.pending.lock().unwrap().remove(&req);
                Err("El Agent no respondió a tiempo".into())
            }
        }
    }
}

/// Habilidad del LLM del cloud: ejecuta una orden en el PC si está encendido. El PC la trata como remota: nunca confirma
/// por sí mismo una acción de riesgo (apagar, reiniciar…) ni escribe con el teclado; esas quedan pendientes y solo se
/// ejecutan si el usuario las aprueba con un toque en el aviso de su teléfono (el LLM no ve ni puede usar ese botón).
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
            Ok(v) if v["confirmation"]["id"].is_string() => {
                let id = v["confirmation"]["id"].as_str().unwrap_or_default().to_string();
                let prompt = v["confirmation"]["prompt"].as_str().unwrap_or("una acción de riesgo").to_string();
                let hook = self.0.approval_hook.lock().unwrap().clone();
                Ok(SkillOutput::text(match hook {
                    Some(ask) => {
                        ask(id, prompt.clone());
                        call.lang.tr(
                            &format!("Eso necesita tu aprobación: «{prompt}». Te mandé un aviso al teléfono con los botones Aprobar y Rechazar (caduca en 2 minutos)."),
                            &format!("That needs your approval: \"{prompt}\". I sent a notification to your phone with Approve and Reject buttons (expires in 2 minutes)."),
                        )
                        .to_string()
                    }
                    None => call
                        .lang
                        .tr(
                            "Eso es una acción de riesgo y no tengo forma de pedirte la aprobación en el móvil (faltan los avisos o la URL pública). Hazlo desde el propio PC.",
                            "That is a risky action and I have no way to ask for your approval on the phone (notifications or public URL missing). Do it from the PC itself.",
                        )
                        .to_string(),
                }))
            }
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
