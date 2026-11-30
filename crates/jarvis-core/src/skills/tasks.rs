use super::*;
use crate::board::{Repeat, Task};
use chrono::{Duration, Local, Utc};
use serde_json::json;

/// Captura rápida: «apunta que tengo que llamar al banco, avísame mañana a las 9».
pub struct TasksSkill(pub Arc<SkillContext>);

/// Programa el recordatorio de una tarea (temporizador persistente) y los enlaza.
pub fn schedule_reminder(ctx: &SkillContext, task: &Task, at: chrono::DateTime<Utc>) -> Result<(), SkillError> {
    let timer = ctx.timers.add(&format!("Tarea: {}", task.text), at)?;
    ctx.tasks.set_reminder(task.id, at, timer.id)?;
    Ok(())
}

/// Marca una tarea como hecha; si es un hábito, programa la siguiente repetición con su aviso.
pub fn complete_and_reschedule(ctx: &SkillContext, id: u64) -> Result<Option<(Task, Option<Task>)>, SkillError> {
    let Some((done, next)) = ctx.tasks.complete_task(id)? else { return Ok(None) };
    if let Some(n) = &next {
        schedule_reminder(ctx, n, n.remind_at.unwrap_or_else(Utc::now))?;
    }
    Ok(Some((done, next)))
}

/// Pospone el recordatorio de una tarea pendiente `secs` segundos desde ahora. `None` si no existe o ya está hecha.
pub fn snooze(ctx: &SkillContext, id: u64, secs: i64) -> Result<Option<Task>, SkillError> {
    let Some(task) = ctx.tasks.get(id).filter(|t| !t.done) else { return Ok(None) };
    // El temporizador anterior ya disparó (o se cancela): evita un segundo aviso.
    if let Some(old) = task.timer_id {
        let _ = ctx.timers.cancel(Some(old));
    }
    schedule_reminder(ctx, &task, Utc::now() + Duration::seconds(secs))?;
    Ok(ctx.tasks.get(id))
}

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
         Para el recordatorio usa 'at' (HH:MM o RFC 3339) o 'seconds'. \
         Para un hábito (beber agua, hacer ejercicio) añade repeat=daily o weekly con 'at': al marcarlo hecho se programa el siguiente \
         y se cuenta la racha."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["add", "list", "done", "remove"]},
            "text": {"type": "string", "description": "La tarea (add)"},
            "at": {"type": "string", "description": "Hora local HH:MM o fecha-hora RFC 3339 del recordatorio (add)"},
            "seconds": {"type": "number", "description": "Recordar dentro de N segundos (add)"},
            "repeat": {"type": "string", "enum": ["daily", "weekly"], "description": "Hábito que se repite (add, con at)"},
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
                let repeat =
                    str_arg(&args, "repeat").map(|r| Repeat::parse(r).ok_or_else(|| SkillError::Invalid(format!("repeat no válido: {r}")))).transpose()?;
                if repeat.is_some() && remind.is_none() {
                    return Err(SkillError::Invalid("un hábito necesita 'at' (la hora del aviso)".into()));
                }
                let task = board.add_repeating(text, remind, repeat)?;
                if let Some(at) = remind {
                    schedule_reminder(&self.0, &task, at)?;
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
            "done" => {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta «id»".into()))?;
                let Some((done, next)) = complete_and_reschedule(&self.0, id)? else {
                    return Ok(SkillOutput::text(l.tr("No encontré esa tarea.", "I couldn't find that task.")));
                };
                if let Some(n) = next {
                    return Ok(SkillOutput::text(l.tr(
                        &format!(
                            "Hecho. Racha: {}. Te aviso de nuevo {}.",
                            done.completions,
                            n.remind_at.map(|a| a.with_timezone(&Local).format("%d/%m %H:%M").to_string()).unwrap_or_default()
                        ),
                        &format!(
                            "Done. Streak: {}. I'll remind you again {}.",
                            done.completions,
                            n.remind_at.map(|a| a.with_timezone(&Local).format("%d/%m %H:%M").to_string()).unwrap_or_default()
                        ),
                    )));
                }
                Ok(SkillOutput::text(l.tr("Hecho.", "Done.")))
            }
            "remove" => {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta «id»".into()))?;
                let ok = board.remove(id)?;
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
    async fn a_habit_reschedules_itself_with_a_reminder_and_counts_the_streak() {
        let (ctx, _f, _d) = test_ctx();
        let s = TasksSkill(ctx.clone());
        let call = Call { lang: Lang::Es };
        s.run(json!({"action": "add", "text": "tomar agua", "at": "09:00", "repeat": "daily"}), &call).await.unwrap();
        assert_eq!(ctx.timers.list().len(), 1);
        let o = s.run(json!({"action": "done", "id": 1}), &call).await.unwrap();
        assert!(o.text.starts_with("Hecho. Racha: 1."), "{}", o.text);
        assert_eq!(ctx.timers.list().len(), 2, "se programó el siguiente aviso");
        assert!(s.run(json!({"action": "add", "text": "x", "repeat": "daily"}), &call).await.is_err(), "sin hora no hay hábito");
        assert!(s.run(json!({"action": "add", "text": "x", "at": "09:00", "repeat": "mensual"}), &call).await.is_err());
    }

    #[tokio::test]
    async fn reminders_link_the_task_to_its_timer_and_can_be_snoozed() {
        let (ctx, _f, _d) = test_ctx();
        let s = TasksSkill(ctx.clone());
        let call = Call { lang: Lang::Es };
        s.run(json!({"action": "add", "text": "llamar al banco", "seconds": 60}), &call).await.unwrap();
        let t = ctx.tasks.get(1).unwrap();
        let tid = t.timer_id.expect("enlazada");
        assert_eq!(ctx.tasks.find_by_timer(tid).unwrap().id, 1);
        let snoozed = snooze(&ctx, 1, 3600).unwrap().unwrap();
        assert_ne!(snoozed.timer_id, Some(tid), "nuevo temporizador");
        assert!(snoozed.remind_at.unwrap() > Utc::now() + Duration::minutes(59));
        assert_eq!(ctx.timers.list().len(), 1, "el antiguo se canceló: un solo aviso");
        assert!(snooze(&ctx, 99, 60).unwrap().is_none());
        complete_and_reschedule(&ctx, 1).unwrap();
        assert!(snooze(&ctx, 1, 60).unwrap().is_none(), "una tarea hecha no se pospone");
        assert!(ctx.tasks.find_by_timer(snoozed.timer_id.unwrap()).is_none(), "ni ofrece botones");
    }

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
