use super::*;
use crate::memory::{is_sensitive, Kind};
use serde_json::json;

pub struct Remember(pub Arc<SkillContext>);
pub struct Recall(pub Arc<SkillContext>);
pub struct Forget(pub Arc<SkillContext>);

fn parse_kind(args: &Value) -> Option<Kind> {
    match str_arg(args, "kind") {
        Some("fact") => Some(Kind::Fact),
        Some("note") => Some(Kind::Note),
        _ => None,
    }
}

#[async_trait]
impl Skill for Remember {
    fn name(&self) -> &str {
        "remember"
    }
    fn description(&self) -> String {
        "Guarda en la memoria a largo plazo un hecho del usuario (con clave, p. ej. 'color favorito') \
         o una nota libre. Nunca guardes contraseñas, claves ni datos de tarjetas."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["text"], "properties": {
            "text": {"type": "string", "description": "Lo que hay que recordar (el valor del hecho o el texto de la nota)"},
            "key": {"type": "string", "description": "Clave del hecho; si se da, se guarda como hecho (y actualiza el anterior)"},
            "kind": {"type": "string", "enum": ["fact", "note"]}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let text = require_str(&args, "text")?;
        let key = str_arg(&args, "key");
        if is_sensitive(text) || key.is_some_and(is_sensitive) {
            return Err(SkillError::Denied(
                call.lang.tr("no guardo contraseñas, claves ni datos de tarjetas", "I don't store passwords, keys or card data").into(),
            ));
        }
        if text.len() > 2000 {
            return Err(SkillError::Invalid("el texto es demasiado largo (máx. 2000)".into()));
        }
        let kind = parse_kind(&args).unwrap_or(if key.is_some() { Kind::Fact } else { Kind::Note });
        let e = self.0.memory.add(kind, key.map(str::to_string), text)?;
        Ok(SkillOutput::with_data(call.lang.tr("Anotado.", "Noted."), json!({"id": e.id})))
    }
}

#[async_trait]
impl Skill for Recall {
    fn name(&self) -> &str {
        "recall"
    }
    fn description(&self) -> String {
        "Busca en la memoria a largo plazo (hechos y notas) lo más relevante para una pregunta. \
         Sin 'query' lista lo más reciente. Cada resultado trae su #id y fecha: al responder, cita de cuál nota o hecho salió \
         (p. ej. «según tu nota #3 del 28/11»)."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "query": {"type": "string"},
            "kind": {"type": "string", "enum": ["fact", "note"]},
            "limit": {"type": "integer", "minimum": 1, "maximum": 20}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(5).clamp(1, 20) as usize;
        let kind = parse_kind(&args);
        let entries: Vec<_> = match str_arg(&args, "query") {
            Some(q) => self.0.memory.search(q, limit, kind).into_iter().map(|(e, _)| e).collect(),
            None => self.0.memory.list(kind, limit),
        };
        if entries.is_empty() {
            return Ok(SkillOutput::text(call.lang.tr("No tengo nada guardado sobre eso.", "I have nothing saved about that.")));
        }
        let lines: Vec<String> = entries
            .iter()
            .map(|e| {
                // La fecha permite citar de dónde sale cada dato («según tu nota #3 del 28/11…»).
                let date = e.updated.with_timezone(&chrono::Local).format("%d/%m/%Y");
                match &e.key {
                    Some(k) => format!("#{} ({date}) {k}: {}", e.id, e.text),
                    None => format!("#{} ({date}) {}", e.id, e.text),
                }
            })
            .collect();
        Ok(SkillOutput::with_data(lines.join("\n"), json!(entries)))
    }
}

#[async_trait]
impl Skill for Forget {
    fn name(&self) -> &str {
        "forget"
    }
    fn description(&self) -> String {
        "Borra una entrada de la memoria por id o por clave.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"id": {"type": "integer"}, "key": {"type": "string"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let id = args.get("id").and_then(Value::as_u64);
        let key = str_arg(&args, "key");
        if id.is_none() && key.is_none() {
            return Err(SkillError::Invalid("falta id o key".into()));
        }
        let n = self.0.memory.forget(id, key)?;
        Ok(SkillOutput::text(match n {
            0 => call.lang.tr("No encontré eso en mi memoria.", "I couldn't find that in my memory."),
            _ => call.lang.tr("Olvidado.", "Forgotten."),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx;

    #[tokio::test]
    async fn remember_recall_forget_roundtrip() {
        let (ctx, _f, _d) = test_ctx();
        let call = Call { lang: Lang::Es };
        Remember(ctx.clone()).run(json!({"text": "azul", "key": "color favorito"}), &call).await.unwrap();
        Remember(ctx.clone()).run(json!({"text": "Llamar al dentista el viernes"}), &call).await.unwrap();

        let r = Recall(ctx.clone()).run(json!({"query": "¿cuál es mi color favorito?"}), &call).await.unwrap();
        assert!(r.text.contains("color favorito: azul"), "{}", r.text);
        assert!(r.text.starts_with("#1 (") && r.text.contains('/'), "cita id y fecha: {}", r.text);
        let notes = Recall(ctx.clone()).run(json!({"query": "dentista", "kind": "note"}), &call).await.unwrap();
        assert!(notes.text.contains("dentista"));

        Forget(ctx.clone()).run(json!({"key": "color favorito"}), &call).await.unwrap();
        let none = Recall(ctx).run(json!({"query": "color favorito"}), &call).await.unwrap();
        assert!(none.text.contains("nada guardado"));
    }

    #[tokio::test]
    async fn secrets_are_refused() {
        let (ctx, _f, _d) = test_ctx();
        let err = Remember(ctx.clone()).run(json!({"text": "mi contraseña del banco es 1234"}), &Call { lang: Lang::Es }).await;
        assert!(matches!(err, Err(SkillError::Denied(_))));
        assert!(ctx.memory.list(None, 10).is_empty());
    }
}
