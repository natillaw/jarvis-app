use super::*;
use crate::life::{GoalView, Metric, Period};
use chrono::Local;
use serde_json::json;

/// Metas con avance: manuales («correr 3 veces por semana») o que se cuentan solas («10 postulaciones por semana»).
pub struct GoalsSkill(pub Arc<SkillContext>);

fn line(v: &GoalView) -> String {
    let met = if v.goal.periods_met > 0 { format!(", cumplida {} veces", v.goal.periods_met) } else { String::new() };
    format!("#{} {}: {}/{} {}{}{}", v.goal.id, v.goal.text, v.current, v.goal.target, v.goal.period.label_es(), if v.reached { " ✓" } else { "" }, met)
}

#[async_trait]
impl Skill for GoalsSkill {
    fn name(&self) -> &str {
        "goals"
    }
    fn description(&self) -> String {
        "Metas con avance. add crea una meta (text, target, period = week/month/once; metric = manual, o applications para que cuente \
         sola las postulaciones nuevas del tablero de empleo); progress suma avance a una meta manual (id, n); list muestra el avance; remove borra."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["add", "progress", "list", "remove"]},
            "text": {"type": "string"}, "target": {"type": "integer", "minimum": 1, "maximum": 1000},
            "period": {"type": "string", "enum": ["week", "month", "once"]},
            "metric": {"type": "string", "enum": ["manual", "applications"]},
            "id": {"type": "integer"}, "n": {"type": "integer", "minimum": 1, "maximum": 1000}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        let ctx = &self.0;
        let today = Local::now().date_naive();
        match require_str(&args, "action")? {
            "add" => {
                let text = require_str(&args, "text")?;
                let target = args
                    .get("target")
                    .and_then(Value::as_u64)
                    .filter(|t| (1..=1000).contains(t))
                    .ok_or_else(|| SkillError::Invalid("target debe estar entre 1 y 1000".into()))? as u32;
                let period = str_arg(&args, "period")
                    .map(|p| Period::parse(p).ok_or_else(|| SkillError::Invalid(format!("period no válido: {p}"))))
                    .transpose()?
                    .unwrap_or(Period::Week);
                let metric = match str_arg(&args, "metric") {
                    None | Some("manual") => Metric::Manual,
                    Some("applications") => Metric::Applications,
                    Some(m) => return Err(SkillError::Invalid(format!("metric no válida: {m}"))),
                };
                if metric == Metric::Applications && period == Period::Once {
                    return Err(SkillError::Invalid("una meta de postulaciones necesita period week o month".into()));
                }
                let g = ctx.goals.add(text, target, period, metric, today)?;
                Ok(SkillOutput::with_data(
                    l.tr(&format!("Meta creada: {} ({target} {}).", g.text, period.label_es()), &format!("Goal created: {} ({target}).", g.text)),
                    json!({"id": g.id}),
                ))
            }
            "progress" => {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta «id»".into()))?;
                let n = args.get("n").and_then(Value::as_u64).unwrap_or(1).clamp(1, 1000) as u32;
                match ctx.goals.add_progress(id, n)? {
                    None => Ok(SkillOutput::text(l.tr("No encontré esa meta.", "I couldn't find that goal."))),
                    Some(Err(why)) => Err(SkillError::Failed(why.into())),
                    Some(Ok(_)) => {
                        let v = ctx
                            .goals
                            .refresh(today, &ctx.jobs)?
                            .into_iter()
                            .find(|v| v.goal.id == id)
                            .ok_or_else(|| SkillError::Failed("la meta desapareció".into()))?;
                        Ok(SkillOutput::with_data(line(&v), json!(v)))
                    }
                }
            }
            "list" => {
                let views = ctx.goals.refresh(today, &ctx.jobs)?;
                if views.is_empty() {
                    return Ok(SkillOutput::text(l.tr("No tienes metas todavía.", "You have no goals yet.")));
                }
                Ok(SkillOutput::with_data(views.iter().map(line).collect::<Vec<_>>().join("; "), json!(views)))
            }
            "remove" => {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta «id»".into()))?;
                Ok(SkillOutput::text(if ctx.goals.remove(id)? {
                    l.tr("Borrada.", "Removed.")
                } else {
                    l.tr("No encontré esa meta.", "I couldn't find that goal.")
                }))
            }
            other => Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::JobStatus;
    use crate::skills::testutil::test_ctx;

    #[tokio::test]
    async fn manual_goal_progress_and_listing() {
        let (ctx, _f, _d) = test_ctx();
        let s = GoalsSkill(ctx);
        let call = Call { lang: Lang::Es };
        s.run(json!({"action": "add", "text": "correr", "target": 3, "period": "week"}), &call).await.unwrap();
        let o = s.run(json!({"action": "progress", "id": 1, "n": 2}), &call).await.unwrap();
        assert!(o.text.contains("2/3 esta semana") && !o.text.contains('✓'), "{}", o.text);
        let o = s.run(json!({"action": "progress", "id": 1}), &call).await.unwrap();
        assert!(o.text.contains("3/3") && o.text.contains('✓'), "{}", o.text);
        assert!(s.run(json!({"action": "list"}), &call).await.unwrap().text.contains("correr"));
        assert_eq!(s.run(json!({"action": "progress", "id": 9}), &call).await.unwrap().text, "No encontré esa meta.");
        assert_eq!(s.run(json!({"action": "remove", "id": 1}), &call).await.unwrap().text, "Borrada.");
    }

    #[tokio::test]
    async fn application_goals_track_the_job_board_by_themselves() {
        let (ctx, _f, _d) = test_ctx();
        let s = GoalsSkill(ctx.clone());
        let call = Call { lang: Lang::Es };
        s.run(json!({"action": "add", "text": "postular", "target": 2, "period": "week", "metric": "applications"}), &call).await.unwrap();
        ctx.jobs.add("Acme", "Dev", JobStatus::Applied, None, "").unwrap();
        assert!(s.run(json!({"action": "list"}), &call).await.unwrap().text.contains("1/2"));
        ctx.jobs.add("Globex", "SRE", JobStatus::Applied, None, "").unwrap();
        assert!(s.run(json!({"action": "list"}), &call).await.unwrap().text.contains("2/2 esta semana ✓"));
        let e = s.run(json!({"action": "progress", "id": 1}), &call).await.unwrap_err();
        assert!(e.to_string().contains("se cuenta sola"), "{e}");
    }

    #[tokio::test]
    async fn invalid_goals_are_rejected() {
        let (ctx, _f, _d) = test_ctx();
        let s = GoalsSkill(ctx);
        let call = Call { lang: Lang::Es };
        for bad in [
            json!({"action": "add", "text": "x"}),
            json!({"action": "add", "text": "x", "target": 0}),
            json!({"action": "add", "text": "x", "target": 5000}),
            json!({"action": "add", "text": "x", "target": 3, "period": "siglo"}),
            json!({"action": "add", "text": "x", "target": 3, "metric": "magia"}),
            json!({"action": "add", "text": "x", "target": 3, "period": "once", "metric": "applications"}),
        ] {
            assert!(s.run(bad.clone(), &call).await.is_err(), "{bad}");
        }
    }
}
