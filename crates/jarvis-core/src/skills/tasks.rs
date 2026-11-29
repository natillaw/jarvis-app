use super::*;
use crate::board::Task;
use chrono::{Duration, Local, Utc};
use serde_json::json;

/// Captura rápida: «apunta que tengo que llamar al banco, avísame mañana a las 9».
pub struct TasksSkill(pub Arc<SkillContext>);

fn describe(t: &Task) -> String {
    match t.remind_at {
        Some(at) => format!("#{} {} (aviso {})", t.id, t.text, at.with_timezone(&Local).format("%d/%m %H:%M")),
        None => format!("#{} {}", t.id, t.text),
    }
}

#[async_trait]
impl Skill for TasksSkill {
    fn name(&self) -> &str {
        "tasks"
    }
    fn description(&self) -> String {
        "Captura rápida de tareas e ideas, con recordatorio opcional (queda en el teléfono como notificación). \
         add guarda una tarea; list muestra las pendientes; done la marca como hecha; remove la borra. \
         Para el recordatorio usa 'at' (HH:MM o RFC 3339) o 'seconds'."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["add", "list", "done", "remove"]},
            "text": {"type": "string", "description": "La tarea (add)"},
            "at": {"type": "string", "description": "Hora local HH:MM o fecha-hora RFC 3339 del recordatorio (add)"},
            "seconds": {"type": "number", "description": "Recordar dentro de N segundos (add)"},
            "id": {"type": "integer", "description": "Id de la tarea (done, remove)"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        let board = &self.0.tasks;
        match require_str(&args, "action")? {
            "add" => {
                let text = require_str(&args, "text")?;
                if text.chars().count() > 500 {
                    return Err(SkillError::Invalid("la tarea es demasiado larga (máx. 500)".into()));
                }
                let remind = if let Some(at) = str_arg(&args, "at") {
                    Some(timer::parse_at(at, Local::now()).ok_or_else(|| SkillError::Invalid(format!("hora no válida: {at}")))?)
                } else if let Some(s) = args.get("seconds").and_then(Value::as_f64) {
                    if !(1.0..=30.0 * 24.0 * 3600.0).contains(&s) {
                        return Err(SkillError::Invalid("seconds debe estar entre 1 y 2592000".into()));
                    }
                    Some(Utc::now() + Duration::seconds(s as i64))
                } else {
                    None
                };
                let task = board.add(text, remind)?;
                if let Some(at) = remind {
                    self.0.timers.add(&format!("Tarea: {text}"), at)?;
                    let left = crate::timers::describe_remaining((at - Utc::now()).num_seconds());
                    return Ok(SkillOutput::with_data(
                        l.tr(&format!("Anotado. Te aviso en {left}."), &format!("Noted. I'll remind you in {left}.")),
                        json!({"id": task.id}),
                    ));
                }
                Ok(SkillOutput::with_data(l.tr("Anotado.", "Noted."), json!({"id": task.id})))
            }
            "list" => {
                let list = board.list(false);
                if list.is_empty() {
                    return Ok(SkillOutput::text(l.tr("No tienes tareas pendientes.", "You have no pending tasks.")));
                }
                Ok(SkillOutput::with_data(list.iter().map(describe).collect::<Vec<_>>().join("; "), json!(list)))
            }
            action @ ("done" | "remove") => {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta «id»".into()))?;
                let ok = if action == "done" { board.complete(id)? } else { board.remove(id)? };
                Ok(SkillOutput::text(if ok {
                    l.tr("Hecho.", "Done.").to_string()
                } else {
                    l.tr("No encontré esa tarea.", "I couldn't find that task.").to_string()
                }))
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
    async fn adds_lists_and_completes_tasks_and_a_reminder_creates_a_timer() {
        let (ctx, _f, _d) = test_ctx();
        let s = TasksSkill(ctx.clone());
        let call = Call { lang: Lang::Es };
        let o = s.run(json!({"action": "add", "text": "llamar al banco", "seconds": 600}), &call).await.unwrap();
        assert!(o.text.starts_with("Anotado. Te aviso en"), "{}", o.text);
        assert_eq!(ctx.timers.list().len(), 1);
        assert!(ctx.timers.list()[0].label.contains("llamar al banco"));
        s.run(json!({"action": "add", "text": "idea suelta"}), &call).await.unwrap();
        assert_eq!(ctx.timers.list().len(), 1, "sin hora no hay temporizador");
        let o = s.run(json!({"action": "list"}), &call).await.unwrap();
        assert!(o.text.contains("llamar al banco") && o.text.contains("idea suelta"), "{}", o.text);
        assert_eq!(s.run(json!({"action": "done", "id": 1}), &call).await.unwrap().text, "Hecho.");
        assert!(!s.run(json!({"action": "list"}), &call).await.unwrap().text.contains("banco"));
        assert_eq!(s.run(json!({"action": "done", "id": 99}), &call).await.unwrap().text, "No encontré esa tarea.");
        assert!(s.run(json!({"action": "add"}), &call).await.is_err());
        assert!(s.run(json!({"action": "add", "text": "x", "seconds": 0}), &call).await.is_err());
    }
}
