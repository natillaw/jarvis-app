//! Notificaciones push al teléfono con ntfy (https://ntfy.sh): gratis, sin cuenta, con app para Android/iOS.
//! Los eventos del asistente (recordatorios, resumen matutino) se convierten en avisos aunque el PC esté apagado.
//! Los avisos pueden llevar botones («Hecha», «Posponer 1 h») y respetan un horario de «no molestar».

use crate::board::{JobBoard, TaskBoard};
use crate::config::NtfyConfig;
use crate::events::Event;
use crate::lang::Lang;
use crate::skills::google::GoogleClient;
use crate::skills::jobs::create_followup_draft;
use chrono::{DateTime, Local, NaiveTime, Utc};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

pub struct Ntfy {
    cfg: NtfyConfig,
    http: reqwest::Client,
    status: Mutex<NtfyStatus>,
}

/// Último resultado de enviar un aviso (lo muestra `/health`; nunca incluye el tema).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NtfyStatus {
    pub last_ok: Option<DateTime<Utc>>,
    pub last_error: Option<(DateTime<Utc>, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PushAction {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Push {
    pub title: String,
    pub message: String,
    /// 1 (mínima) – 5 (urgente); 3 es la normal. Con «no molestar», solo ≥ 4 suena.
    pub priority: u8,
    /// Botones (máx. 3 en ntfy). Cada uno hace una petición HTTP POST firmada.
    pub actions: Vec<PushAction>,
}

impl Push {
    pub fn new(title: impl Into<String>, message: impl Into<String>, priority: u8) -> Self {
        Self { title: title.into(), message: message.into(), priority, actions: vec![] }
    }
}

/// A qué se refiere un botón de un aviso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionTarget {
    TaskDone(u64),
    TaskSnooze(u64),
    JobFollowedUp(u64),
}

/// Construye la URL firmada de un botón (la implementa el servidor, que conoce su URL pública).
pub type ActionBuilder = Arc<dyn Fn(ActionTarget) -> Option<PushAction> + Send + Sync>;
pub type Clock = Arc<dyn Fn() -> NaiveTime + Send + Sync>;

pub fn local_clock() -> Clock {
    Arc::new(|| Local::now().time())
}

/// Qué evento merece un aviso en el teléfono. La conversación por voz local no lo merece.
pub fn push_for(event: &Event, tasks: &TaskBoard, actions: Option<&ActionBuilder>) -> Option<Push> {
    match event {
        Event::TimerDone { id, label, missed } => {
            let what = if label.trim().is_empty() { "Temporizador terminado".to_string() } else { label.trim().to_string() };
            let mut p = Push::new(if *missed { "Recordatorio perdido" } else { "Recordatorio" }, what, if *missed { 3 } else { 4 });
            if let (Some(task), Some(build)) = (tasks.find_by_timer(*id), actions) {
                p.actions.extend(build(ActionTarget::TaskDone(task.id)));
                p.actions.extend(build(ActionTarget::TaskSnooze(task.id)));
            }
            Some(p)
        }
        Event::Briefing { text } => Some(Push::new("Resumen del día", text.clone(), 3)),
        Event::Voice { .. } => None,
    }
}

/// Junta varios avisos retenidos en uno solo (para no llenar el teléfono al terminar «no molestar»).
fn digest(held: Vec<Push>) -> Option<Push> {
    match held.len() {
        0 => None,
        1 => held.into_iter().next(),
        n => Some(Push::new(
            format!("{n} avisos mientras dormías"),
            held.iter().map(|p| format!("• {}: {}", p.title, p.message.chars().take(160).collect::<String>())).collect::<Vec<_>>().join("\n"),
            3,
        )),
    }
}

pub struct ForwardOpts {
    pub tasks: Arc<TaskBoard>,
    pub actions: Option<ActionBuilder>,
    pub clock: Clock,
    /// Cada cuánto se revisa si terminó el «no molestar» para soltar lo retenido.
    pub flush_every: Duration,
}

impl Ntfy {
    pub fn new(cfg: NtfyConfig, http: reqwest::Client) -> Self {
        Self { cfg, http, status: Mutex::default() }
    }

    pub fn status(&self) -> NtfyStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn is_quiet(&self, now: NaiveTime) -> bool {
        self.cfg.quiet.is_some_and(|q| q.contains(now))
    }

    pub async fn send(&self, p: &Push) -> Result<(), String> {
        let result = self.send_inner(p).await;
        let mut st = self.status.lock().unwrap();
        match &result {
            Ok(()) => st.last_ok = Some(Utc::now()),
            Err(e) => st.last_error = Some((Utc::now(), e.clone())),
        }
        result
    }

    async fn send_inner(&self, p: &Push) -> Result<(), String> {
        let actions: Vec<_> =
            p.actions.iter().take(3).map(|a| json!({"action": "http", "label": a.label, "url": a.url, "method": "POST", "clear": true})).collect();
        let mut body = json!({
            "topic": self.cfg.topic,
            "title": p.title,
            "message": p.message.chars().take(3500).collect::<String>(),
            "priority": p.priority,
            "tags": ["robot"],
        });
        if !actions.is_empty() {
            body["actions"] = json!(actions);
        }
        let mut req = self.http.post(&self.cfg.url).json(&body);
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

    /// Reenvía al teléfono los eventos que lo merecen. Con «no molestar», lo no urgente espera y sale junto al terminar.
    pub fn spawn_forwarder(self: Arc<Self>, events: &broadcast::Sender<Event>, opts: ForwardOpts) -> tokio::task::JoinHandle<()> {
        let mut rx = events.subscribe();
        tokio::spawn(async move {
            let mut held: Vec<Push> = vec![];
            let mut tick = tokio::time::interval(opts.flush_every);
            loop {
                tokio::select! {
                    ev = rx.recv() => match ev {
                        Ok(ev) => {
                            let Some(p) = push_for(&ev, &opts.tasks, opts.actions.as_ref()) else { continue };
                            if p.priority < 4 && self.is_quiet((opts.clock)()) {
                                if held.len() < 50 {
                                    held.push(p);
                                }
                            } else if let Err(e) = self.send(&p).await {
                                tracing::warn!("{e}");
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => tracing::warn!("ntfy: se perdieron {n} eventos"),
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    _ = tick.tick() => {
                        if !held.is_empty() && !self.is_quiet((opts.clock)()) {
                            if let Some(p) = digest(std::mem::take(&mut held)) {
                                if let Err(e) = self.send(&p).await {
                                    tracing::warn!("{e}");
                                }
                            }
                        }
                    }
                }
            }
        })
    }
}

/// Avisa de las postulaciones sin respuesta tras `days` días (una sola vez cada una; solo se marca si el aviso salió).
/// Si hay Google conectado y se conoce el correo de contacto, deja además el borrador de seguimiento en Gmail.
pub async fn notify_followups(
    jobs: &JobBoard,
    ntfy: &Ntfy,
    google: Option<&GoogleClient>,
    actions: Option<&ActionBuilder>,
    now: DateTime<Utc>,
    days: i64,
) -> usize {
    let mut sent = 0;
    for a in jobs.due_followups(now, days) {
        let drafted = match google.filter(|g| g.is_logged_in() && a.contact.is_some()) {
            Some(g) => create_followup_draft(g, &a, Lang::Es).await.is_ok(),
            None => false,
        };
        let mut p = Push::new(
            "Seguimiento pendiente",
            format!(
                "Hace {days}+ días que postulaste a «{}» en {} y no hay respuesta. {}",
                a.role,
                a.company,
                if drafted { "Dejé un borrador de seguimiento en tu Gmail: revísalo y envíalo." } else { "¿Escribes un seguimiento?" }
            ),
            3,
        );
        p.actions.extend(actions.and_then(|b| b(ActionTarget::JobFollowedUp(a.id))));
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
    actions: Option<ActionBuilder>,
    clock: Clock,
    every: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            // En «no molestar» no se marca nada como avisado: se reintenta en la siguiente vuelta.
            if ntfy.is_quiet(clock()) {
                continue;
            }
            notify_followups(&jobs, &ntfy, google.as_deref(), actions.as_ref(), Utc::now(), 7).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn cfg(url: &str, token: Option<&str>) -> NtfyConfig {
        NtfyConfig { url: url.into(), topic: "jarvis-secreto-12345".into(), token: token.map(Into::into), quiet: None }
    }

    #[test]
    fn only_timers_and_briefings_become_pushes() {
        let d = tempfile::tempdir().unwrap();
        let tasks = TaskBoard::open(d.path().join("t.json")).unwrap();
        let p = push_for(&Event::TimerDone { id: 1, label: "pasta".into(), missed: false }, &tasks, None).unwrap();
        assert_eq!((p.message.as_str(), p.priority), ("pasta", 4));
        assert_eq!(push_for(&Event::TimerDone { id: 1, label: "".into(), missed: true }, &tasks, None).unwrap().title, "Recordatorio perdido");
        assert!(push_for(&Event::Briefing { text: "Buenos días".into() }, &tasks, None).is_some());
        assert!(push_for(&Event::Voice { heard: "a".into(), text: "b".into(), language: "es".into(), audio: None }, &tasks, None).is_none());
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
        n.send(&Push::new("Recordatorio", "llamar a papá ñandú", 4)).await.unwrap();
    }

    #[tokio::test]
    async fn errors_never_leak_the_topic() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
        let n = Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new());
        let e = n.send(&Push::new("t", "m", 3)).await.unwrap_err();
        assert!(e.contains("500") && !e.contains("secreto"), "{e}");
        let dead = Ntfy::new(cfg("http://127.0.0.1:1", None), reqwest::Client::new());
        assert!(!dead.send(&Push::new("t", "m", 3)).await.unwrap_err().contains("secreto"));
    }

    #[tokio::test]
    async fn followups_are_pushed_once_and_retried_if_the_push_fails() {
        use crate::board::JobStatus;
        let dir = tempfile::tempdir().unwrap();
        let jobs = JobBoard::open(dir.path().join("j.json")).unwrap();
        jobs.add("Acme", "Backend", JobStatus::Applied, None, "").unwrap();
        let later = Utc::now() + chrono::Duration::days(8);

        let down = Ntfy::new(cfg("http://127.0.0.1:1", None), reqwest::Client::new());
        assert_eq!(notify_followups(&jobs, &down, None, None, later, 7).await, 0);
        assert_eq!(jobs.due_followups(later, 7).len(), 1, "si el aviso falló, se reintenta");

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_partial_json(json!({"title": "Seguimiento pendiente"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let up = Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new());
        assert_eq!(notify_followups(&jobs, &up, None, None, later, 7).await, 1);
        assert_eq!(notify_followups(&jobs, &up, None, None, later, 7).await, 0, "una sola vez");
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
        assert_eq!(notify_followups(&jobs, &ntfy, Some(&g), None, Utc::now() + chrono::Duration::days(8), 7).await, 2);
        // jamás se llamó a un endpoint de envío
        assert!(!gserver.received_requests().await.unwrap().iter().any(|r| r.url.path().ends_with("/send")));
    }

    fn opts(dir: &std::path::Path, now: NaiveTime, builder: bool) -> (ForwardOpts, Arc<TaskBoard>) {
        let tasks = Arc::new(TaskBoard::open(dir.join("tasks.json")).unwrap());
        let actions: Option<ActionBuilder> = builder.then(|| {
            Arc::new(|t: ActionTarget| {
                let (label, path) = match t {
                    ActionTarget::TaskDone(i) => ("Hecha", format!("done/{i}")),
                    ActionTarget::TaskSnooze(i) => ("Posponer 1 h", format!("snooze/{i}")),
                    ActionTarget::JobFollowedUp(i) => ("Ya respondí", format!("job/{i}")),
                };
                Some(PushAction { label: label.into(), url: format!("https://j.example.com/a/{path}/SIG") })
            }) as ActionBuilder
        });
        (ForwardOpts { tasks: tasks.clone(), actions, clock: Arc::new(move || now), flush_every: Duration::from_millis(50) }, tasks)
    }

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    #[tokio::test]
    async fn forwarder_pushes_events_from_the_broadcast() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(body_partial_json(json!({"message": "pasta"}))).respond_with(ResponseTemplate::new(200)).expect(1).mount(&server).await;
        let (tx, _rx) = broadcast::channel(8);
        let dir = tempfile::tempdir().unwrap();
        let (o, _) = opts(dir.path(), t(12, 0), false);
        let h = Arc::new(Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new())).spawn_forwarder(&tx, o);
        tx.send(Event::TimerDone { id: 1, label: "pasta".into(), missed: false }).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.abort();
    }

    #[tokio::test]
    async fn task_reminders_carry_done_and_snooze_buttons_in_the_ntfy_payload() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_partial_json(json!({"actions": [
                {"action": "http", "label": "Hecha", "url": "https://j.example.com/a/done/7/SIG", "method": "POST", "clear": true},
                {"action": "http", "label": "Posponer 1 h", "url": "https://j.example.com/a/snooze/7/SIG", "method": "POST", "clear": true}]})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        // un temporizador que no es de una tarea no lleva botones
        Mock::given(method("POST")).and(body_partial_json(json!({"message": "pasta"}))).respond_with(ResponseTemplate::new(200)).expect(1).mount(&server).await;
        let (tx, _rx) = broadcast::channel(8);
        let dir = tempfile::tempdir().unwrap();
        let (o, tasks) = opts(dir.path(), t(12, 0), true);
        for _ in 0..6 {
            tasks.add("relleno", None).unwrap(); // ids 1..6
        }
        let task = tasks.add("llamar al banco", None).unwrap();
        assert_eq!(task.id, 7);
        tasks.set_reminder(7, Utc::now(), 42).unwrap();
        let h = Arc::new(Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new())).spawn_forwarder(&tx, o);
        tx.send(Event::TimerDone { id: 42, label: "Tarea: llamar al banco".into(), missed: false }).unwrap();
        tx.send(Event::TimerDone { id: 99, label: "pasta".into(), missed: false }).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.abort();
        let bodies: Vec<serde_json::Value> = server.received_requests().await.unwrap().iter().map(|r| r.body_json().unwrap()).collect();
        let pasta = bodies.iter().find(|b| b["message"] == "pasta").unwrap();
        assert!(pasta.get("actions").is_none());
    }

    #[tokio::test]
    async fn quiet_hours_hold_normal_pushes_but_let_urgent_reminders_through_and_flush_one_digest() {
        let server = MockServer::start().await;
        let mut c = cfg(&server.uri(), None);
        c.quiet = Some(crate::config::QuietHours::parse("22:00-07:00").unwrap());
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        let ntfy = Arc::new(Ntfy::new(c, reqwest::Client::new()));
        let (tx, _rx) = broadcast::channel(8);
        let dir = tempfile::tempdir().unwrap();
        // reloj controlable: de madrugada, luego de mañana
        let now = Arc::new(Mutex::new(t(3, 0)));
        let clock_now = now.clone();
        let tasks = Arc::new(TaskBoard::open(dir.path().join("tasks.json")).unwrap());
        let o = ForwardOpts { tasks, actions: None, clock: Arc::new(move || *clock_now.lock().unwrap()), flush_every: Duration::from_millis(50) };
        let h = ntfy.clone().spawn_forwarder(&tx, o);
        tx.send(Event::Briefing { text: "buenos días".into() }).unwrap(); // prioridad 3: espera
        tx.send(Event::TimerDone { id: 1, label: "perdido".into(), missed: true }).unwrap(); // prioridad 3: espera
        tx.send(Event::TimerDone { id: 2, label: "pastillas".into(), missed: false }).unwrap(); // prioridad 4: suena
        tokio::time::sleep(Duration::from_millis(300)).await;
        let sent = server.received_requests().await.unwrap();
        assert_eq!(sent.len(), 1, "de madrugada solo sale lo urgente");
        assert_eq!(sent[0].body_json::<serde_json::Value>().unwrap()["message"], "pastillas");

        *now.lock().unwrap() = t(7, 30);
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.abort();
        let sent = server.received_requests().await.unwrap();
        assert_eq!(sent.len(), 2, "al terminar «no molestar» sale UN resumen, no uno por aviso");
        let digest = sent[1].body_json::<serde_json::Value>().unwrap();
        assert_eq!(digest["title"], "2 avisos mientras dormías");
        assert!(digest["message"].as_str().unwrap().contains("buenos días") && digest["message"].as_str().unwrap().contains("perdido"));
    }

    #[tokio::test]
    async fn status_records_the_last_success_and_failure_without_the_topic() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(500)).up_to_n_times(1).mount(&server).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        let n = Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new());
        assert_eq!(n.status(), NtfyStatus::default());
        assert!(n.send(&Push::new("t", "m", 3)).await.is_err());
        let st = n.status();
        assert!(st.last_ok.is_none() && st.last_error.as_ref().unwrap().1.contains("500") && !st.last_error.unwrap().1.contains("secreto"));
        n.send(&Push::new("t", "m", 3)).await.unwrap();
        assert!(n.status().last_ok.is_some());
    }

    #[tokio::test]
    async fn the_followup_push_offers_the_already_replied_button() {
        use crate::board::JobStatus;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_partial_json(json!({"actions": [{"label": "Ya respondí", "url": "https://j.example.com/a/job/1/SIG"}]})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let jobs = JobBoard::open(dir.path().join("j.json")).unwrap();
        jobs.add("Acme", "Dev", JobStatus::Applied, None, "").unwrap();
        let (o, _) = opts(dir.path(), t(12, 0), true);
        let ntfy = Ntfy::new(cfg(&server.uri(), None), reqwest::Client::new());
        assert_eq!(notify_followups(&jobs, &ntfy, None, o.actions.as_ref(), Utc::now() + chrono::Duration::days(8), 7).await, 1);
    }
}
