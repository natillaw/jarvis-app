use super::google::GoogleClient;
use super::*;
use crate::memory::Kind;
use chrono::{Duration as ChronoDuration, Local, Timelike, Utc};
use serde_json::json;

/// Compone el resumen del día: saludo, fecha, clima, agenda, temporizadores y últimas notas.
/// Cada fuente es opcional: si falla o no está configurada, simplemente se omite.
pub async fn build_briefing(ctx: &SkillContext, google: Option<&GoogleClient>, lang: Lang) -> String {
    let now = Local::now();
    let greeting = match now.hour() {
        5..=11 => lang.tr("Buenos días", "Good morning"),
        12..=18 => lang.tr("Buenas tardes", "Good afternoon"),
        _ => lang.tr("Buenas noches", "Good evening"),
    };
    let mut parts = vec![format!(
        "{greeting}. {}",
        lang.tr(&format!("Hoy es {}.", super::time::format_date(now, lang)), &format!("Today is {}.", super::time::format_date(now, lang)))
    )];

    if let Some(loc) = &ctx.config.location {
        match super::weather::forecast_text(ctx, loc, 1, lang).await {
            Ok(w) => parts.push(w),
            Err(e) => tracing::debug!("resumen sin clima: {e}"),
        }
    }
    if let Some(g) = google.filter(|g| g.is_logged_in()) {
        let from = Utc::now();
        match g.events_between(from, from + ChronoDuration::hours(24)).await {
            Ok(events) if !events.is_empty() => {
                let list: Vec<String> = events
                    .iter()
                    .take(5)
                    .map(|e| if e.all_day { e.title.clone() } else { format!("{} {}", e.start.get(11..16).unwrap_or(""), e.title) })
                    .collect();
                parts.push(lang.tr(&format!("Tu agenda: {}.", list.join("; ")), &format!("Your agenda: {}.", list.join("; "))).to_string());
            }
            Ok(_) => parts.push(lang.tr("No tienes eventos hoy.", "You have no events today.").to_string()),
            Err(e) => tracing::debug!("resumen sin agenda: {e}"),
        }
        // Novedades de empleo: correos de las empresas donde postulaste (solo se proponen; el usuario confirma).
        let apps = ctx.jobs.list(None);
        if !apps.is_empty() {
            if let Ok(mails) = g.search_mail(super::jobs::SCAN_QUERY, 25).await {
                let news = super::jobs::propose(&apps, &mails);
                if !news.is_empty() {
                    let list: Vec<String> = news.iter().take(3).map(|p| format!("{} ({})", p.company, p.to.label_es())).collect();
                    parts.push(
                        lang.tr(
                            &format!("Novedades de empleo: {}. Dime «revisa mis postulaciones» para aplicarlas.", list.join(", ")),
                            &format!("Job news: {}. Say \"check my applications\" to apply them.", list.join(", ")),
                        )
                        .to_string(),
                    );
                }
            }
        }
        if let Ok(mails) = g.unread(5).await {
            if !mails.is_empty() {
                parts.push(lang.tr(&format!("Tienes {} correos sin leer.", mails.len()), &format!("You have {} unread emails.", mails.len())).to_string());
            }
        }
    }
    let timers = ctx.timers.list();
    if !timers.is_empty() {
        let labels: Vec<String> = timers.iter().map(|t| if t.label.is_empty() { format!("#{}", t.id) } else { t.label.clone() }).collect();
        parts.push(lang.tr(&format!("Temporizadores pendientes: {}.", labels.join(", ")), &format!("Pending timers: {}.", labels.join(", "))).to_string());
    }
    let tasks = ctx.tasks.list(false);
    if !tasks.is_empty() {
        let list: Vec<&str> = tasks.iter().take(5).map(|t| t.text.as_str()).collect();
        parts.push(lang.tr(&format!("Pendientes: {}.", list.join("; ")), &format!("To do: {}.", list.join("; "))).to_string());
    }
    let followups = ctx.jobs.due_followups(Utc::now(), 7);
    if !followups.is_empty() {
        let list: Vec<&str> = followups.iter().take(5).map(|a| a.company.as_str()).collect();
        parts.push(
            lang.tr(&format!("Sin respuesta hace más de una semana: {}.", list.join(", ")), &format!("No reply for over a week: {}.", list.join(", ")))
                .to_string(),
        );
    }
    if let Ok(views) = ctx.goals.refresh(now.date_naive(), &ctx.jobs) {
        if let Some(line) = crate::life::goals_line(&views) {
            parts.push(line);
        }
    }
    if let Some(line) = crate::life::weekly_expense_line(&ctx.expenses, now.date_naive(), &ctx.config.currency) {
        parts.push(line);
    }
    let topics: Vec<String> = ctx.topics.list().into_iter().take(3).collect();
    if !topics.is_empty() {
        // En paralelo y con tope de tiempo: unas noticias lentas no retrasan el resumen.
        let fetched = futures_util::future::join_all(topics.iter().map(|t| async move {
            let h = tokio::time::timeout(std::time::Duration::from_secs(6), super::news::headlines(ctx, t, 2)).await;
            (t, h)
        }))
        .await;
        let lines: Vec<String> = fetched
            .into_iter()
            .filter_map(|(t, h)| match h {
                Ok(Ok(h)) if !h.is_empty() => Some(format!("{t}: {}", h.join(" · "))),
                _ => None,
            })
            .collect();
        if !lines.is_empty() {
            parts.push(lang.tr(&format!("Noticias: {}.", lines.join(" | ")), &format!("News: {}.", lines.join(" | "))).to_string());
        }
    }
    let notes = ctx.memory.list(Some(Kind::Note), 3);
    if !notes.is_empty() {
        let list: Vec<&str> = notes.iter().map(|n| n.text.as_str()).collect();
        parts.push(lang.tr(&format!("Tus últimas notas: {}.", list.join("; ")), &format!("Your latest notes: {}.", list.join("; "))).to_string());
    }
    parts.join(" ")
}

pub struct Briefing {
    pub ctx: Arc<SkillContext>,
    pub google: Option<Arc<GoogleClient>>,
}

#[async_trait]
impl Skill for Briefing {
    fn name(&self) -> &str {
        "briefing"
    }
    fn description(&self) -> String {
        "Resumen del día: fecha, clima, agenda, correos sin leer, temporizadores y notas recientes. Úsalo para 'buenos días' o 'qué tengo hoy'.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    async fn run(&self, _args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        Ok(SkillOutput::text(build_briefing(&self.ctx, self.google.as_deref(), call.lang).await))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Location;
    use crate::skills::testutil::{test_ctx, test_ctx_with};

    #[tokio::test]
    async fn combines_available_sources_and_skips_the_rest() {
        let server = super::super::weather::tests::mock_weather().await;
        let uri = server.uri();
        let (ctx, _f, _d) = test_ctx_with(move |c| {
            c.open_meteo_url = uri;
            c.location = Some(Location { lat: 1.0, lon: 2.0, name: "Casa".into() });
        });
        ctx.timers.add_in("pasta", 600).unwrap();
        ctx.memory.add(Kind::Note, None, "Comprar pan").unwrap();
        let text = build_briefing(&ctx, None, Lang::Es).await;
        assert!(text.contains("Hoy es "), "{text}");
        assert!(text.contains("En Casa hay 21 °C"), "{text}");
        assert!(text.contains("Temporizadores pendientes: pasta"), "{text}");
        assert!(text.contains("Tus últimas notas: Comprar pan"), "{text}");
    }

    #[tokio::test]
    async fn includes_pending_tasks_and_stale_applications() {
        let (ctx, _f, _d) = test_ctx();
        ctx.tasks.add("llamar al banco", None).unwrap();
        let a = ctx.jobs.add("Acme", "Dev", crate::board::JobStatus::Applied, None, "").unwrap();
        let text = build_briefing(&ctx, None, Lang::Es).await;
        assert!(text.contains("Pendientes: llamar al banco."), "{text}");
        assert!(!text.contains("Sin respuesta"), "{text}");
        assert_eq!(ctx.jobs.due_followups(Utc::now() + ChronoDuration::days(8), 7)[0].id, a.id);
    }

    #[tokio::test]
    async fn includes_goals_and_headlines_for_followed_topics_and_survives_a_dead_news_service() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rss/search"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                "<rss><item><title>Titular uno - A</title></item><item><title>Titular dos - B</title></item><item><title>Tres</title></item></rss>",
            ))
            .mount(&server)
            .await;
        let uri = server.uri();
        let (ctx, _f, _d) = test_ctx_with(move |c| c.news_url = uri);
        ctx.topics.add("Rust").unwrap();
        ctx.goals.add("correr", 3, crate::life::Period::Week, crate::life::Metric::Manual, Local::now().date_naive()).unwrap();
        let text = build_briefing(&ctx, None, Lang::Es).await;
        assert!(text.contains("Metas: correr 0/3 (esta semana)."), "{text}");
        assert!(text.contains("Noticias: Rust: Titular uno - A · Titular dos - B."), "{text}");
        assert!(!text.contains("Tres"), "solo 2 titulares por tema: {text}");

        let (ctx2, _f2, _d2) = test_ctx_with(|c| c.news_url = "http://127.0.0.1:1".into());
        ctx2.topics.add("Rust").unwrap();
        let text = build_briefing(&ctx2, None, Lang::Es).await;
        assert!(text.contains("Hoy es ") && !text.contains("Noticias"), "{text}");
    }

    #[tokio::test]
    async fn a_failing_weather_service_does_not_break_the_briefing() {
        let (ctx, _f, _d) = test_ctx_with(|c| {
            c.open_meteo_url = "http://127.0.0.1:1".into();
            c.location = Some(Location { lat: 1.0, lon: 2.0, name: "Casa".into() });
        });
        let text = build_briefing(&ctx, None, Lang::En).await;
        assert!(text.contains("Today is") && !text.contains("In Casa"), "{text}");
    }
}
