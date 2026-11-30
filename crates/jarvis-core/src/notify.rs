//! Notificaciones push al teléfono con ntfy (https://ntfy.sh): gratis, sin cuenta, con app para Android/iOS.
//! Los eventos del asistente (recordatorios, resumen matutino) se convierten en avisos aunque el PC esté apagado.

use crate::board::JobBoard;
use crate::config::NtfyConfig;
use crate::events::Event;
use crate::lang::Lang;
use crate::skills::google::GoogleClient;
use crate::skills::jobs::create_followup_draft;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::broadcast;

pub struct Ntfy {
    cfg: NtfyConfig,
    http: reqwest::Client,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Push {
    pub title: String,
    pub message: String,
    /// 1 (mínima) – 5 (urgente); 3 es la normal.
    pub priority: u8,
}

/// Qué evento merece un aviso en el teléfono. La conversación por voz local no lo merece.
pub fn push_for(event: &Event) -> Option<Push> {
    match event {
        Event::TimerDone { label, missed, .. } => {
            let what = if label.trim().is_empty() { "Temporizador terminado".to_string() } else { label.trim().to_string() };
            Some(Push {
                title: if *missed { "Recordatorio perdido".into() } else { "Recordatorio".into() },
                message: what,
                priority: if *missed { 3 } else { 4 },
            })
        }
        Event::Briefing { text } => Some(Push { title: "Resumen del día".into(), message: text.clone(), priority: 3 }),
        Event::Voice { .. } => None,
    }
}

impl Ntfy {
    pub fn new(cfg: NtfyConfig, http: reqwest::Client) -> Self {
        Self { cfg, http }
    }

    pub async fn send(&self, p: &Push) -> Result<(), String> {
        let mut req = self.http.post(&self.cfg.url).json(&json!({
            "topic": self.cfg.topic,
            "title": p.title,
            "message": p.message.chars().take(3500).collect::<String>(),
            "priority": p.priority,
            "tags": ["robot"],
        }));
        if let Some(t) = &self.cfg.token {
            req = req.bearer_auth(t);
        }
        // El tema es secreto: nunca va en mensajes de error (`without_url`).
        let resp = req.send().await.map_err(|e| format!("ntfy: {}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("ntfy respondió {}", resp.status()));
        }
        Ok(())
    }

    /// Reenvía al teléfono los eventos que lo merecen. Termina si se cierra el canal.
    pub fn spawn_forwarder(self: Arc<Self>, events: &broadcast::Sender<Event>) -> tokio::task::JoinHandle<()> {
        let mut rx = events.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if let Some(p) = push_for(&ev) {
                            if let Err(e) = self.send(&p).await {
                                tracing::warn!("{e}");
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => tracing::warn!("ntfy: se perdieron {n} eventos"),
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }
}

/// Avisa de las postulaciones sin respuesta tras `days` días (una sola vez cada una; solo se marca si el aviso salió).
/// Si hay Google conectado y se conoce el correo de contacto, deja además el borrador de seguimiento en Gmail.
pub async fn notify_followups(jobs: &JobBoard, ntfy: &Ntfy, google: Option<&GoogleClient>, now: DateTime<Utc>, days: i64) -> usize {
    let mut sent = 0;
    for a in jobs.due_followups(now, days) {
        let drafted = match google.filter(|g| g.is_logged_in() && a.contact.is_some()) {
            Some(g) => create_followup_draft(g, &a, Lang::Es).await.is_ok(),
            None => false,
        };
        let p = Push {
            title: "Seguimiento pendiente".into(),
            message: format!(
                "Hace {days}+ días que postulaste a «{}» en {} y no hay respuesta. {}",
                a.role,
                a.company,
                if drafted { "Dejé un borrador de seguimiento en tu Gmail: revísalo y envíalo." } else { "¿Escribes un seguimiento?" }
            ),
            priority: 3,
        };
        match ntfy.send(&p).await {
            Ok(()) => {
                let _ = jobs.mark_followup_notified(a.id);
                sent += 1;
            }
            Err(e) => tracing::warn!("{e}"),
        }
    }
    sent
}

pub fn spawn_followup_watcher(
    jobs: Arc<JobBoard>,
    ntfy: Arc<Ntfy>,
    google: Option<Arc<GoogleClient>>,
    every: std::time::Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            notify_followups(&jobs, &ntfy, google.as_deref(), Utc::now(), 7).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn cfg(url: &str, token: Option<&str>) -> NtfyConfig {
        NtfyConfig { url: url.into(), topic: "jarvis-secreto-12345".into(), token: token.map(Into::into) }
    }

    #[test]
    fn only_timers_and_briefings_become_pushes() {
        let p = push_for(&Event::TimerDone { id: 1, label: "pasta".into(), missed: false }).unwrap();
        assert_eq!((p.message.as_str(), p.priority), ("pasta", 4));
        assert_eq!(push_for(&Event::TimerDone { id: 1, label: "".into(), missed: true }).unwrap().title, "Recordatorio perdido");
        assert!(push_for(&Event::Briefing { text: "Buenos días".into() }).is_some());
        assert!(push_for(&Event::Voice { heard: "a".into(), text: "b".into(), language: "es".into(), audio: None }).is_none());
    }

    #[tokio::test]
    async fn publishes_json_with_utf8_and_bearer_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer tk_abc"))
            .and(body_partial_json(json!({"topic": "jarvis-secreto-12345", "title": "Recordatorio", "message": "llamar a papá ñandú"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let n = Ntfy::new(cfg(&server.uri(), Some("tk_abc")), reqwest::Client::new());
        n.send(&Push { title: "Recordatorio".into(), message: "llamar a papá ñandú".into(), priority: 4 }).await.unwrap();
    }

    #[tokio::test]
    async fn errors_never_leak_the_topic() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
        let n = Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new());
        let e = n.send(&Push { title: "t".into(), message: "m".into(), priority: 3 }).await.unwrap_err();
        assert!(e.contains("500") && !e.contains("secreto"), "{e}");
        let dead = Ntfy::new(cfg("http://127.0.0.1:1", None), reqwest::Client::new());
        assert!(!dead.send(&Push { title: "t".into(), message: "m".into(), priority: 3 }).await.unwrap_err().contains("secreto"));
    }

    #[tokio::test]
    async fn followups_are_pushed_once_and_retried_if_the_push_fails() {
        use crate::board::JobStatus;
        let dir = tempfile::tempdir().unwrap();
        let jobs = JobBoard::open(dir.path().join("j.json")).unwrap();
        jobs.add("Acme", "Backend", JobStatus::Applied, None, "").unwrap();
        let later = Utc::now() + chrono::Duration::days(8);

        let down = Ntfy::new(cfg("http://127.0.0.1:1", None), reqwest::Client::new());
        assert_eq!(notify_followups(&jobs, &down, None, later, 7).await, 0);
        assert_eq!(jobs.due_followups(later, 7).len(), 1, "si el aviso falló, se reintenta");

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_partial_json(json!({"title": "Seguimiento pendiente"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let up = Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new());
        assert_eq!(notify_followups(&jobs, &up, None, later, 7).await, 1);
        assert_eq!(notify_followups(&jobs, &up, None, later, 7).await, 0, "una sola vez");
    }

    #[tokio::test]
    async fn a_follow_up_with_a_known_contact_also_leaves_a_gmail_draft() {
        use crate::board::{JobStatus, JobUpdate};
        use crate::skills::google::tests::client;
        let gserver = MockServer::start().await;
        let (g, _gd) = client(&gserver).await;
        Mock::given(method("POST"))
            .and(wiremock::matchers::path("/gmail/users/me/drafts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&gserver)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let jobs = JobBoard::open(dir.path().join("j.json")).unwrap();
        let a = jobs.add("Acme", "Backend", JobStatus::Applied, None, "").unwrap();
        jobs.update(a.id, JobUpdate { contact: Some("rrhh@acme.com".into()), ..Default::default() }).unwrap();
        jobs.add("Globex", "SRE", JobStatus::Applied, None, "").unwrap(); // sin contacto: solo aviso

        let ntfy_server = MockServer::start().await;
        Mock::given(method("POST")).and(body_partial_json(json!({"message": "Hace 7+ días que postulaste a «Backend» en Acme y no hay respuesta. Dejé un borrador de seguimiento en tu Gmail: revísalo y envíalo."}))).respond_with(ResponseTemplate::new(200)).expect(1).mount(&ntfy_server).await;
        Mock::given(method("POST"))
            .and(body_partial_json(json!({"message": "Hace 7+ días que postulaste a «SRE» en Globex y no hay respuesta. ¿Escribes un seguimiento?"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&ntfy_server)
            .await;
        let ntfy = Ntfy::new(cfg(&ntfy_server.uri(), None), reqwest::Client::new());
        assert_eq!(notify_followups(&jobs, &ntfy, Some(&g), Utc::now() + chrono::Duration::days(8), 7).await, 2);
        // jamás se llamó a un endpoint de envío
        assert!(!gserver.received_requests().await.unwrap().iter().any(|r| r.url.path().ends_with("/send")));
    }

    #[tokio::test]
    async fn forwarder_pushes_events_from_the_broadcast() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(body_partial_json(json!({"message": "pasta"}))).respond_with(ResponseTemplate::new(200)).expect(1).mount(&server).await;
        let (tx, _rx) = broadcast::channel(8);
        let h = Arc::new(Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new())).spawn_forwarder(&tx);
        tx.send(Event::TimerDone { id: 1, label: "pasta".into(), missed: false }).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        h.abort();
    }
}
