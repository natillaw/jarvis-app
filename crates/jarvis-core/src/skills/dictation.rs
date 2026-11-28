use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// Modo dictado: mientras está activo, lo que se dice se escribe en la aplicación con el foco.
#[derive(Default)]
pub struct DictationState {
    active: AtomicBool,
}

impl DictationState {
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    pub fn set(&self, on: bool) {
        self.active.store(on, Ordering::SeqCst);
    }
}

/// ¿La frase dicha pide terminar el dictado?
pub fn is_stop_phrase(text: &str) -> bool {
    let t: String = text.to_lowercase().chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect();
    let t = t.trim();
    ["terminar dictado", "detener dictado", "detén dictado", "deten dictado", "fin del dictado", "stop dictation", "end dictation"]
        .iter()
        .any(|p| t == *p || t.ends_with(p))
}

pub struct DictationSkill(pub Arc<SkillContext>);

#[async_trait]
impl Skill for DictationSkill {
    fn name(&self) -> &str {
        "dictation"
    }
    fn description(&self) -> String {
        "Activa o desactiva el modo dictado: lo que el usuario diga se escribe en la app que tenga el foco, \
         hasta que diga 'terminar dictado'."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {"action": {"type": "string", "enum": ["start", "stop", "status"]}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        match require_str(&args, "action")? {
            "start" => {
                // Falla pronto (con un mensaje claro) si esta compilación no puede escribir.
                self.0.platform.typer.type_text("").map_err(SkillError::Failed)?;
                self.0.dictation.set(true);
                Ok(SkillOutput::text(l.tr("Modo dictado activado. Di «terminar dictado» para salir.", "Dictation on. Say \"stop dictation\" to exit.")))
            }
            "stop" => {
                self.0.dictation.set(false);
                Ok(SkillOutput::text(l.tr("Dictado terminado.", "Dictation ended.")))
            }
            "status" => Ok(SkillOutput::text(if self.0.dictation.is_active() {
                l.tr("El dictado está activo.", "Dictation is on.")
            } else {
                l.tr("El dictado está apagado.", "Dictation is off.")
            })),
            other => Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx;

    #[test]
    fn stop_phrases() {
        assert!(is_stop_phrase("Terminar dictado."));
        assert!(is_stop_phrase("ok, stop dictation"));
        assert!(!is_stop_phrase("el dictado es útil"));
    }

    #[tokio::test]
    async fn start_and_stop_toggle_the_state() {
        let (ctx, _f, _d) = test_ctx();
        let s = DictationSkill(ctx.clone());
        let call = Call { lang: Lang::Es };
        s.run(json!({"action": "start"}), &call).await.unwrap();
        assert!(ctx.dictation.is_active());
        s.run(json!({"action": "stop"}), &call).await.unwrap();
        assert!(!ctx.dictation.is_active());
    }
}
