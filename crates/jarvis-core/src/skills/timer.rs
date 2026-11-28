use super::*;
use crate::timers::describe_remaining;
use chrono::{DateTime, Duration, Local, NaiveTime, TimeZone, Utc};
use serde_json::json;

pub struct TimerSkill(pub Arc<SkillContext>);

/// Interpreta `at`: RFC 3339 ("2026-12-02T08:00:00-05:00") o una hora local "HH:MM" (hoy, o mañana si ya pasó).
pub fn parse_at(at: &str, now: DateTime<Local>) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(at) {
        return Some(dt.with_timezone(&Utc));
    }
    let t = NaiveTime::parse_from_str(at, "%H:%M").ok()?;
    let mut date = now.date_naive();
    if now.time() >= t {
        date = date.succ_opt()?;
    }
    Local.from_local_datetime(&date.and_time(t)).single().map(|d| d.with_timezone(&Utc))
}

#[async_trait]
impl Skill for TimerSkill {
    fn name(&self) -> &str {
        "timer"
    }
    fn description(&self) -> String {
        "Crea, lista o cancela temporizadores y recordatorios. Sobreviven a un reinicio. \
         Para 'en 10 minutos' usa seconds=600; para 'a las 8:30' usa at='08:30'."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["set", "list", "cancel"]},
            "seconds": {"type": "number", "description": "Duración en segundos (set)"},
            "at": {"type": "string", "description": "Hora local HH:MM o fecha-hora RFC 3339 (set)"},
            "label": {"type": "string", "description": "Qué recordar"},
            "id": {"type": "integer", "description": "Id a cancelar; si falta se cancelan todos"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let lang = call.lang;
        let timers = &self.0.timers;
        match require_str(&args, "action")? {
            "set" => {
                let label = str_arg(&args, "label").unwrap_or("");
                let due = if let Some(at) = str_arg(&args, "at") {
                    parse_at(at, Local::now()).ok_or_else(|| SkillError::Invalid(format!("hora no válida: {at}")))?
                } else {
                    let secs = args.get("seconds").and_then(Value::as_f64).ok_or_else(|| SkillError::Invalid("falta seconds o at".into()))?;
                    if !(1.0..=7.0 * 24.0 * 3600.0).contains(&secs) {
                        return Err(SkillError::Invalid("seconds debe estar entre 1 y 604800".into()));
                    }
                    Utc::now() + Duration::seconds(secs as i64)
                };
                let rec = timers.add(label, due)?;
                let left = describe_remaining((rec.due - Utc::now()).num_seconds());
                let what = if label.is_empty() { String::new() } else { format!(" «{label}»") };
                Ok(SkillOutput::with_data(
                    lang.tr(&format!("Listo, temporizador{what} en {left}."), &format!("Done, timer{what} in {left}.")),
                    json!({"id": rec.id, "due": rec.due}),
                ))
            }
            "list" => {
                let list = timers.list();
                if list.is_empty() {
                    return Ok(SkillOutput::text(lang.tr("No tienes temporizadores activos.", "You have no active timers.")));
                }
                let items: Vec<String> = list
                    .iter()
                    .map(|t| {
                        let left = describe_remaining((t.due - Utc::now()).num_seconds());
                        if t.label.is_empty() {
                            format!("#{} en {left}", t.id)
                        } else {
                            format!("#{} {} en {left}", t.id, t.label)
                        }
                    })
                    .collect();
                Ok(SkillOutput::with_data(items.join("; "), json!(list)))
            }
            "cancel" => {
                let id = args.get("id").and_then(Value::as_u64);
                let n = timers.cancel(id)?;
                Ok(SkillOutput::text(match n {
                    0 => lang.tr("No había nada que cancelar.", "Nothing to cancel.").to_string(),
                    n => lang.tr(&format!("Cancelé {n}."), &format!("Cancelled {n}.")).to_string(),
                }))
            }
            other => Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;

    #[test]
    fn parses_clock_times_for_today_or_tomorrow() {
        let now = Local.with_ymd_and_hms(2026, 12, 2, 10, 0, 0).unwrap();
        let later = parse_at("15:30", now).unwrap().with_timezone(&Local);
        assert_eq!((later.date_naive(), later.hour(), later.minute()), (now.date_naive(), 15, 30));
        let tomorrow = parse_at("08:00", now).unwrap().with_timezone(&Local);
        assert_eq!(tomorrow.date_naive(), now.date_naive().succ_opt().unwrap());
        assert!(parse_at("25:99", now).is_none());
        assert!(parse_at("2026-12-02T08:00:00Z", now).is_some());
    }
}
