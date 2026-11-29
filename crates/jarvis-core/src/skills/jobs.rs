use super::google::{GoogleClient, MailItem};
use super::*;
use crate::board::{Application, JobStatus, JobUpdate, Lookup};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;

/// Tablero de postulaciones de empleo: estado, notas, entrevistas (que van a tu calendario) y seguimiento.
pub struct JobsSkill {
    pub ctx: Arc<SkillContext>,
    pub google: Option<Arc<GoogleClient>>,
}

/// Qué estado sugiere el asunto de un correo. Reglas fijas, no un LLM: lo que diga un correo ajeno no «instruye» a nadie.
/// El rechazo se mira primero («lamentamos… la entrevista»).
pub fn classify_subject(subject: &str) -> Option<JobStatus> {
    let s = subject.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
    if has(&["lamentamos", "no continuar", "no seguiremos", "otros candidatos", "unfortunately", "regret to inform", "not moving forward", "other candidates"])
    {
        Some(JobStatus::Rejected)
    } else if has(&["oferta de trabajo", "carta oferta", "job offer", "offer letter", "pleased to offer"]) {
        Some(JobStatus::Offer)
    } else if has(&["entrevista", "interview", "agendar una llamada", "schedule a call"]) {
        Some(JobStatus::Interview)
    } else if has(&["prueba técnica", "prueba tecnica", "assessment", "coding challenge", "take-home"]) {
        Some(JobStatus::Screening)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Proposal {
    pub id: u64,
    pub company: String,
    pub from: JobStatus,
    pub to: JobStatus,
    pub subject: String,
}

/// Cruza correos con postulaciones (el nombre de la empresa aparece en el remitente o el asunto) y propone avances de estado.
/// Un estado final (oferta, rechazo, retirada) no se pisa, y no se «retrocede».
pub fn propose(apps: &[Application], mails: &[MailItem]) -> Vec<Proposal> {
    let rank = |s: JobStatus| match s {
        JobStatus::Applied => 0,
        JobStatus::Screening => 1,
        JobStatus::Interview => 2,
        JobStatus::Offer | JobStatus::Rejected | JobStatus::Withdrawn => 3,
    };
    let mut out: Vec<Proposal> = vec![];
    for a in apps.iter().filter(|a| rank(a.status) < 3 && a.company.trim().chars().count() >= 3) {
        let name = a.company.trim().to_lowercase();
        // El correo más reciente va primero en Gmail: el primero que coincide y avanza manda.
        let hit = mails
            .iter()
            .filter(|m| m.from.to_lowercase().contains(&name) || m.subject.to_lowercase().contains(&name))
            .filter_map(|m| classify_subject(&m.subject).map(|to| (m, to)))
            .find(|(_, to)| *to != a.status && (rank(*to) > rank(a.status)));
        if let Some((m, to)) = hit {
            out.push(Proposal { id: a.id, company: a.company.clone(), from: a.status, to, subject: m.subject.chars().take(120).collect() });
        }
    }
    out
}

pub(super) const SCAN_QUERY: &str =
    "newer_than:30d (subject:(entrevista OR interview OR lamentamos OR unfortunately OR oferta OR offer OR assessment OR postulación OR application))";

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
         scan revisa los últimos 30 días de Gmail (solo remitente y asunto) y propone cambios de estado: \
         muéstraselos al usuario y solo usa apply=true si él lo confirma. Identifica una postulación por id o por parte del nombre de la empresa."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["add", "update", "list", "summary", "followups", "remove", "scan"]},
            "apply": {"type": "boolean", "description": "scan: aplicar los cambios propuestos (por defecto solo los propone)"},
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
            "scan" => {
                let Some(g) = self.google.as_ref().filter(|g| g.is_logged_in()) else {
                    return Err(SkillError::Failed(
                        l.tr("Conecta Google para que pueda revisar tus correos.", "Connect Google so I can check your emails.").into(),
                    ));
                };
                let mails = g.search_mail(SCAN_QUERY, 25).await?;
                let proposals = propose(&jobs.list(None), &mails);
                if proposals.is_empty() {
                    return Ok(SkillOutput::text(l.tr("No encontré novedades en tus correos.", "I found nothing new in your emails.")));
                }
                let lines: Vec<String> = proposals
                    .iter()
                    .map(|p| format!("#{} {}: {} → {} (asunto: «{}»)", p.id, p.company, p.from.label_es(), p.to.label_es(), p.subject))
                    .collect();
                if args.get("apply").and_then(Value::as_bool) == Some(true) {
                    for p in &proposals {
                        jobs.update(p.id, JobUpdate { status: Some(p.to), notes: Some("según correo".into()), ..Default::default() })?;
                    }
                    return Ok(SkillOutput::with_data(format!("{} {}", l.tr("Actualicé:", "Updated:"), lines.join("; ")), json!(proposals)));
                }
                Ok(SkillOutput::with_data(
                    format!(
                        "{} {}",
                        l.tr("Propongo estos cambios (dime si los aplico):", "I suggest these changes (tell me to apply them):"),
                        lines.join("; ")
                    ),
                    json!(proposals),
                ))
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

    fn mail(from: &str, subject: &str) -> MailItem {
        MailItem { from: from.into(), subject: subject.into(), date: String::new() }
    }

    #[test]
    fn subjects_map_to_statuses_and_rejection_wins() {
        assert_eq!(classify_subject("Invitación a entrevista — Backend"), Some(JobStatus::Interview));
        assert_eq!(classify_subject("Unfortunately, we won't be moving forward"), Some(JobStatus::Rejected));
        assert_eq!(classify_subject("Lamentamos informarte sobre tu entrevista"), Some(JobStatus::Rejected));
        assert_eq!(classify_subject("Your job offer from Acme"), Some(JobStatus::Offer));
        assert_eq!(classify_subject("Coding challenge for Backend"), Some(JobStatus::Screening));
        assert_eq!(classify_subject("Newsletter semanal"), None);
    }

    #[test]
    fn proposals_match_by_company_never_regress_and_never_touch_final_states() {
        let (ctx, _f, _d) = test_ctx();
        let j = &ctx.jobs;
        j.add("Acme", "Dev", JobStatus::Applied, None, "").unwrap();
        j.add("Globex", "Ops", JobStatus::Interview, None, "").unwrap();
        j.add("Initech", "QA", JobStatus::Rejected, None, "").unwrap();
        j.add("Hooli", "SRE", JobStatus::Applied, None, "").unwrap();
        let mails = vec![
            mail("rrhh@acme.com", "Entrevista con Acme"),
            mail("jobs@globex.com", "Coding challenge"),     // sería retroceder: se ignora
            mail("hr@initech.com", "Job offer"),             // estado final: no se pisa
            mail("news@random.com", "Entrevista con Hooli"), // coincide por asunto
            mail("spam@x.com", "Entrevista con alguien"),
        ];
        let p = propose(&j.list(None), &mails);
        let mut got: Vec<(String, JobStatus)> = p.iter().map(|p| (p.company.clone(), p.to)).collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got, vec![("Acme".into(), JobStatus::Interview), ("Hooli".into(), JobStatus::Interview)]);
    }

    #[tokio::test]
    async fn scan_needs_google() {
        let (ctx, _f, _d) = test_ctx();
        let s = JobsSkill { ctx, google: None };
        let e = s.run(json!({"action": "scan"}), &Call { lang: Lang::Es }).await.unwrap_err();
        assert!(e.to_string().contains("Conecta Google"), "{e}");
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
