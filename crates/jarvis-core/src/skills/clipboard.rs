use super::*;
use serde_json::json;

pub struct ClipboardSkill(pub Arc<SkillContext>);

const MAX_CHARS: usize = 8000;

#[async_trait]
impl Skill for ClipboardSkill {
    fn name(&self) -> &str {
        "clipboard"
    }
    fn description(&self) -> String {
        "Lee o escribe el portapapeles. Úsalo para 'resume lo que copié', 'traduce esto' o 'copia esto'. \
         Tras leerlo, haz tú mismo el resumen o la traducción."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["read", "write"]},
            "text": {"type": "string", "description": "Texto a copiar (write)"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        match require_str(&args, "action")? {
            "read" => {
                let text = self.0.platform.clipboard.read().map_err(SkillError::Failed)?;
                if text.trim().is_empty() {
                    return Ok(SkillOutput::text(l.tr("El portapapeles está vacío.", "The clipboard is empty.")));
                }
                let truncated: String = text.chars().take(MAX_CHARS).collect();
                Ok(SkillOutput::text(truncated))
            }
            "write" => {
                let text = require_str(&args, "text")?;
                self.0.platform.clipboard.write(text).map_err(SkillError::Failed)?;
                Ok(SkillOutput::text(l.tr("Copiado al portapapeles.", "Copied to the clipboard.")))
            }
            other => Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx;

    #[tokio::test]
    async fn write_then_read_and_empty_and_truncation() {
        let (ctx, fake, _d) = test_ctx();
        let c = ClipboardSkill(ctx);
        let call = Call { lang: Lang::Es };
        assert!(c.run(json!({"action": "read"}), &call).await.unwrap().text.contains("vacío"));
        c.run(json!({"action": "write", "text": "hola"}), &call).await.unwrap();
        assert_eq!(c.run(json!({"action": "read"}), &call).await.unwrap().text, "hola");
        *fake.clipboard.0.lock().unwrap() = "x".repeat(MAX_CHARS + 500);
        assert_eq!(c.run(json!({"action": "read"}), &call).await.unwrap().text.chars().count(), MAX_CHARS);
    }
}
