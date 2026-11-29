use super::google::GoogleClient;
use super::*;
use crate::board::{Application, JobStatus, JobUpdate, Lookup};
use chrono::{DateTime, Utc};
use serde_json::json;

/// Tablero de postulaciones de empleo: estado, notas, entrevistas (que van a tu calendario) y seguimiento.
pub struct JobsSkill {
    pub ctx: Arc<SkillContext>,
    pub google: Option<Arc<GoogleClient>>,
}

fn line(a: &Application) -> String {
    format!("#{} {} — {} ({})", a.id, a.company, a.role, a.status.label_es())
}

#[async_trait]
impl Skill for JobsSkill {
    fn name(&self) -> &str {
        "jobs"
    }
    fn description(&self) -> String {
        "Tablero de búsqueda de empleo. add registra una postulación (company, role); update cambia su estado \
         (applied, screening, interview, offer, rejected, withdrawn), añade una nota o fija la fecha de entrevista \
         (interview_at, RFC 3339: se crea el evento en el calendario si Google está conectado); list las muestra; \
         summary da el conteo por estado; followups lista las que llevan más de 7 días sin respuesta. \
         Identifica una postulación por id o por parte del nombre de la empresa."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["add", "update", "list", "summary", "followups", "remove"]},
            "id": {"type": "integer"},
            "company": {"type": "string"}, "role": {"type": "string"}, "url": {"type": "string"},
            "status": {"type": "string", "enum": JobStatus::ALL},
            "notes": {"type": "string"},
            "interview_at": {"type": "string", "description": "RFC 3339 con zona horaria, p. ej. 2026-12-03T10:00:00-05:00"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        let jobs = &self.ctx.jobs;
        let status_arg = |a: &Value| -> Result<Option<JobStatus>, SkillError> {
            str_arg(a, "status").map(|s| JobStatus::parse(s).ok_or_else(|| SkillError::Invalid(format!("estado no válido: {s}")))).transpose()
        };
        let resolve = |a: &Value| -> Result<Application, SkillError> {
            match jobs.find(a.get("id").and_then(Value::as_u64), str_arg(a, "company")) {
                Lookup::Found(app) => Ok(app),
                Lookup::NotFound => Err(SkillError::Failed(l.tr("No encontré esa postulación.", "I couldn't find that application.").into())),
                Lookup::Ambiguous(v) => Err(SkillError::Failed(format!(
                    "{} {}",
                    l.tr("Hay varias coincidencias, dime cuál:", "Several matches, tell me which one:"),
                    v.iter().map(line).collect::<Vec<_>>().join("; ")
                ))),
            }
        };
        match require_str(&args, "action")? {
            "add" => {
                let (company, role) = (require_str(&args, "company")?, require_str(&args, "role")?);
                if company.chars().count() > 120 || role.chars().count() > 160 {
                    return Err(SkillError::Invalid("empresa o puesto demasiado largos".into()));
                }
                let a =
                    jobs.add(company, role, status_arg(&args)?.unwrap_or(JobStatus::Applied), str_arg(&args, "url"), str_arg(&args, "notes").unwrap_or(""))?;
                Ok(SkillOutput::with_data(
                    l.tr(&format!("Registrada: {} en {}.", a.role, a.company), &format!("Logged: {} at {}.", a.role, a.company)),
                    json!({"id": a.id}),
                ))
            }
            "update" => {
                let app = resolve(&args)?;
                let interview_at = str_arg(&args, "interview_at")
                    .map(|s| {
                        DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&Utc)).map_err(|_| SkillError::Invalid("interview_at debe ser RFC 3339".into()))
                    })
                    .transpose()?;
                let mut status = status_arg(&args)?;
                if interview_at.is_some() && status.is_none() {
                    status = Some(JobStatus::Interview);
                }
                let updated = jobs
                    .update(app.id, JobUpdate { status, notes: str_arg(&args, "notes").map(str::to_string), interview_at })?
                    .ok_or_else(|| SkillError::Failed("la postulación ya no existe".into()))?;
                let mut text = l
                    .tr(
                        &format!("Actualizado: {} está en «{}».", updated.company, updated.status.label_es()),
                        &format!("Updated: {} is now «{}».", updated.company, updated.status.label_es()),
                    )
                    .to_string();
                if let Some(at) = interview_at {
                    match self.google.as_ref().filter(|g| g.is_logged_in()) {
                        Some(g) => match g.create_event(&format!("Entrevista: {} — {}", updated.role, updated.company), at, 60).await {
                            Ok(()) => text.push_str(l.tr(" Añadí la entrevista a tu calendario.", " I added the interview to your calendar.")),
                            Err(e) => text.push_str(&format!(" {} ({e})", l.tr("No pude crear el evento", "I couldn't create the event"))),
                        },
                        None => text.push_str(
                            l.tr(" (Conecta Google para que cree el evento en tu calendario.)", " (Connect Google so I can add it to your calendar.)"),
                        ),
                    }
                }
                Ok(SkillOutput::with_data(text, json!(updated)))
            }
            "list" => {
                let list = jobs.list(status_arg(&args)?);
                if list.is_empty() {
                    return Ok(SkillOutput::text(l.tr("No hay postulaciones.", "No applications.")));
                }
                Ok(SkillOutput::with_data(list.iter().map(line).collect::<Vec<_>>().join("; "), json!(list)))
            }
            "summary" => {
                let parts: Vec<String> = jobs.counts().into_iter().filter(|(_, n)| *n > 0).map(|(s, n)| format!("{n} {}", s.label_es())).collect();
                Ok(SkillOutput::text(if parts.is_empty() { l.tr("Aún no hay postulaciones.", "No applications yet.").to_string() } else { parts.join(", ") }))
            }
            "followups" => {
                let due = jobs.due_followups(Utc::now(), 7);
                if due.is_empty() {
                    return Ok(SkillOutput::text(l.tr("Nada que seguir por ahora.", "Nothing to follow up on right now.")));
                }
                Ok(SkillOutput::with_data(due.iter().map(line).collect::<Vec<_>>().join("; "), json!(due)))
            }
            "remove" => {
                let app = resolve(&args)?;
                jobs.remove(app.id)?;
                Ok(SkillOutput::text(l.tr("Borrada.", "Removed.")))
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
    async fn tracks_an_application_through_its_lifecycle() {
        let (ctx, _f, _d) = test_ctx();
        let s = JobsSkill { ctx: ctx.clone(), google: None };
        let call = Call { lang: Lang::Es };
        s.run(json!({"action": "add", "company": "Acme Corp", "role": "Backend"}), &call).await.unwrap();
        s.run(json!({"action": "add", "company": "Globex", "role": "SRE"}), &call).await.unwrap();
        let o = s.run(json!({"action": "update", "company": "acme", "status": "screening", "notes": "llamada con RRHH"}), &call).await.unwrap();
        assert!(o.text.contains("Acme Corp está en «en filtro»"), "{}", o.text);
        let o = s.run(json!({"action": "update", "company": "globex", "interview_at": "2030-01-02T10:00:00-05:00"}), &call).await.unwrap();
        assert!(o.text.contains("«entrevista»") && o.text.contains("Conecta Google"), "{}", o.text);
        assert_eq!(s.run(json!({"action": "summary"}), &call).await.unwrap().text, "1 en filtro, 1 entrevista");
        assert!(s.run(json!({"action": "list", "status": "interview"}), &call).await.unwrap().text.contains("Globex"));
        assert!(s.run(json!({"action": "update", "company": "initech", "status": "offer"}), &call).await.is_err());
        assert!(s.run(json!({"action": "update", "id": 1, "status": "quizás"}), &call).await.is_err());
        assert!(s.run(json!({"action": "update", "id": 1, "interview_at": "mañana"}), &call).await.is_err());
        assert_eq!(s.run(json!({"action": "followups"}), &call).await.unwrap().text, "Nada que seguir por ahora.");
    }

    #[tokio::test]
    async fn ambiguous_company_asks_which_one() {
        let (ctx, _f, _d) = test_ctx();
        let s = JobsSkill { ctx, google: None };
        let call = Call { lang: Lang::Es };
        s.run(json!({"action": "add", "company": "Acme Corp", "role": "A"}), &call).await.unwrap();
        s.run(json!({"action": "add", "company": "Acme Labs", "role": "B"}), &call).await.unwrap();
        let e = s.run(json!({"action": "update", "company": "acme", "status": "offer"}), &call).await.unwrap_err();
        assert!(e.to_string().contains("Hay varias coincidencias") && e.to_string().contains("#2"), "{e}");
    }
}
