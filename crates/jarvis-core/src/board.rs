//! Tareas con recordatorio (captura rápida) y tablero de postulaciones de empleo. Datos pequeños en JSON.

use crate::store::JsonStore;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;

// ───────────────────────── Tareas ─────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: u64,
    pub text: String,
    pub created: DateTime<Utc>,
    pub remind_at: Option<DateTime<Utc>>,
    pub done: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct TaskData {
    next_id: u64,
    tasks: Vec<Task>,
}

pub struct TaskBoard {
    store: JsonStore<TaskData>,
}

impl TaskBoard {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Ok(Self { store: JsonStore::open(path)? })
    }

    pub fn add(&self, text: &str, remind_at: Option<DateTime<Utc>>) -> std::io::Result<Task> {
        self.store.update(|d| {
            d.next_id += 1;
            let t = Task { id: d.next_id, text: text.trim().to_string(), created: Utc::now(), remind_at, done: false };
            d.tasks.push(t.clone());
            t
        })
    }

    /// Pendientes primero (con recordatorio más cercano antes), luego las hechas si `include_done`.
    pub fn list(&self, include_done: bool) -> Vec<Task> {
        self.store.read(|d| {
            let mut v: Vec<Task> = d.tasks.iter().filter(|t| include_done || !t.done).cloned().collect();
            v.sort_by_key(|t| (t.done, t.remind_at.unwrap_or(DateTime::<Utc>::MAX_UTC), t.id));
            v
        })
    }

    pub fn complete(&self, id: u64) -> std::io::Result<bool> {
        self.store.update(|d| d.tasks.iter_mut().find(|t| t.id == id).map(|t| t.done = true).is_some())
    }

    pub fn remove(&self, id: u64) -> std::io::Result<bool> {
        self.store.update(|d| {
            let n = d.tasks.len();
            d.tasks.retain(|t| t.id != id);
            n != d.tasks.len()
        })
    }
}

// ───────────────────────── Postulaciones ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Applied,
    Screening,
    Interview,
    Offer,
    Rejected,
    Withdrawn,
}

impl JobStatus {
    pub const ALL: [&'static str; 6] = ["applied", "screening", "interview", "offer", "rejected", "withdrawn"];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_lowercase().as_str() {
            "applied" | "enviada" | "postulado" => Self::Applied,
            "screening" | "filtro" => Self::Screening,
            "interview" | "entrevista" => Self::Interview,
            "offer" | "oferta" => Self::Offer,
            "rejected" | "rechazo" | "rechazada" => Self::Rejected,
            "withdrawn" | "retirada" => Self::Withdrawn,
            _ => return None,
        })
    }

    pub fn label_es(self) -> &'static str {
        match self {
            Self::Applied => "enviada",
            Self::Screening => "en filtro",
            Self::Interview => "entrevista",
            Self::Offer => "oferta",
            Self::Rejected => "rechazo",
            Self::Withdrawn => "retirada",
        }
    }

    /// Estados en los que se espera respuesta de la empresa (los únicos que generan recordatorio de seguimiento).
    fn awaiting_reply(self) -> bool {
        matches!(self, Self::Applied | Self::Screening)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Application {
    pub id: u64,
    pub company: String,
    pub role: String,
    pub status: JobStatus,
    pub url: Option<String>,
    pub notes: String,
    pub created: DateTime<Utc>,
    /// Último cambio (alta, cambio de estado o nota): de aquí cuenta el seguimiento a los N días.
    pub updated: DateTime<Utc>,
    pub interview_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub followup_notified: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct JobData {
    next_id: u64,
    apps: Vec<Application>,
}

pub struct JobBoard {
    store: JsonStore<JobData>,
}

#[derive(Debug, Default, Clone)]
pub struct JobUpdate {
    pub status: Option<JobStatus>,
    pub notes: Option<String>,
    pub interview_at: Option<DateTime<Utc>>,
}

#[derive(Debug, PartialEq)]
pub enum Lookup {
    Found(Application),
    NotFound,
    Ambiguous(Vec<Application>),
}

impl JobBoard {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Ok(Self { store: JsonStore::open(path)? })
    }

    pub fn add(&self, company: &str, role: &str, status: JobStatus, url: Option<&str>, notes: &str) -> std::io::Result<Application> {
        self.store.update(|d| {
            d.next_id += 1;
            let now = Utc::now();
            let a = Application {
                id: d.next_id,
                company: company.trim().into(),
                role: role.trim().into(),
                status,
                url: url.map(str::to_string),
                notes: notes.trim().into(),
                created: now,
                updated: now,
                interview_at: None,
                followup_notified: false,
            };
            d.apps.push(a.clone());
            a
        })
    }

    pub fn list(&self, status: Option<JobStatus>) -> Vec<Application> {
        self.store.read(|d| {
            let mut v: Vec<Application> = d.apps.iter().filter(|a| status.is_none_or(|s| a.status == s)).cloned().collect();
            v.sort_by_key(|a| std::cmp::Reverse(a.updated));
            v
        })
    }

    pub fn get(&self, id: u64) -> Option<Application> {
        self.store.read(|d| d.apps.iter().find(|a| a.id == id).cloned())
    }

    /// Busca por id o por nombre de empresa (sin distinguir mayúsculas; basta una parte del nombre).
    pub fn find(&self, id: Option<u64>, company: Option<&str>) -> Lookup {
        if let Some(id) = id {
            return self.get(id).map_or(Lookup::NotFound, Lookup::Found);
        }
        let Some(q) = company.map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty()) else { return Lookup::NotFound };
        let mut hits: Vec<Application> = self.store.read(|d| d.apps.iter().filter(|a| a.company.to_lowercase().contains(&q)).cloned().collect());
        match hits.len() {
            0 => Lookup::NotFound,
            1 => Lookup::Found(hits.remove(0)),
            _ => Lookup::Ambiguous(hits),
        }
    }

    pub fn update(&self, id: u64, u: JobUpdate) -> std::io::Result<Option<Application>> {
        self.store.update(|d| {
            let a = d.apps.iter_mut().find(|a| a.id == id)?;
            if let Some(s) = u.status {
                if s != a.status {
                    a.followup_notified = false;
                }
                a.status = s;
            }
            if let Some(n) = u.notes.filter(|n| !n.trim().is_empty()) {
                if !a.notes.is_empty() {
                    a.notes.push_str(" | ");
                }
                a.notes.push_str(n.trim());
            }
            if u.interview_at.is_some() {
                a.interview_at = u.interview_at;
            }
            a.updated = Utc::now();
            Some(a.clone())
        })
    }

    pub fn remove(&self, id: u64) -> std::io::Result<bool> {
        self.store.update(|d| {
            let n = d.apps.len();
            d.apps.retain(|a| a.id != id);
            n != d.apps.len()
        })
    }

    /// Postulaciones sin respuesta desde hace `days` días y que aún no se han avisado.
    pub fn due_followups(&self, now: DateTime<Utc>, days: i64) -> Vec<Application> {
        self.store
            .read(|d| d.apps.iter().filter(|a| a.status.awaiting_reply() && !a.followup_notified && now - a.updated >= Duration::days(days)).cloned().collect())
    }

    pub fn mark_followup_notified(&self, id: u64) -> std::io::Result<()> {
        self.store.update(|d| {
            if let Some(a) = d.apps.iter_mut().find(|a| a.id == id) {
                a.followup_notified = true;
            }
        })
    }

    /// Conteo por estado (para el tablero).
    pub fn counts(&self) -> Vec<(JobStatus, usize)> {
        let all = self.list(None);
        [JobStatus::Applied, JobStatus::Screening, JobStatus::Interview, JobStatus::Offer, JobStatus::Rejected, JobStatus::Withdrawn]
            .into_iter()
            .map(|s| (s, all.iter().filter(|a| a.status == s).count()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jobs() -> (JobBoard, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        (JobBoard::open(d.path().join("jobs.json")).unwrap(), d)
    }

    #[test]
    fn tasks_pending_first_ordered_by_reminder_and_done_hidden() {
        let d = tempfile::tempdir().unwrap();
        let b = TaskBoard::open(d.path().join("t.json")).unwrap();
        let later = b.add("después", Some(Utc::now() + Duration::hours(5))).unwrap();
        let sooner = b.add("antes", Some(Utc::now() + Duration::hours(1))).unwrap();
        let none = b.add("sin hora", None).unwrap();
        assert_eq!(b.list(false).iter().map(|t| t.id).collect::<Vec<_>>(), vec![sooner.id, later.id, none.id]);
        assert!(b.complete(sooner.id).unwrap() && !b.complete(999).unwrap());
        assert_eq!(b.list(false).len(), 2);
        assert_eq!(b.list(true).last().unwrap().id, sooner.id, "las hechas van al final");
        assert!(b.remove(none.id).unwrap());
    }

    #[test]
    fn statuses_parse_in_spanish_and_english() {
        assert_eq!(JobStatus::parse("Entrevista"), Some(JobStatus::Interview));
        assert_eq!(JobStatus::parse("rejected"), Some(JobStatus::Rejected));
        assert_eq!(JobStatus::parse("quizás"), None);
        assert!(JobStatus::ALL.iter().all(|s| JobStatus::parse(s).is_some()));
    }

    #[test]
    fn finds_by_company_fragment_and_reports_ambiguity() {
        let (b, _d) = jobs();
        b.add("Acme Corp", "Dev", JobStatus::Applied, None, "").unwrap();
        b.add("Acme Labs", "QA", JobStatus::Applied, None, "").unwrap();
        b.add("Globex", "Ops", JobStatus::Applied, None, "").unwrap();
        assert!(matches!(b.find(None, Some("globex")), Lookup::Found(a) if a.role == "Ops"));
        assert!(matches!(b.find(None, Some("acme")), Lookup::Ambiguous(v) if v.len() == 2));
        assert_eq!(b.find(None, Some("initech")), Lookup::NotFound);
        assert_eq!(b.find(None, Some("  ")), Lookup::NotFound);
    }

    #[test]
    fn follow_up_after_seven_days_only_while_waiting_and_only_once() {
        let (b, _d) = jobs();
        let a = b.add("Acme", "Dev", JobStatus::Applied, None, "").unwrap();
        let rejected = b.add("Beta", "Dev", JobStatus::Rejected, None, "").unwrap();
        let now = Utc::now();
        assert!(b.due_followups(now + Duration::days(6), 7).is_empty(), "aún no");
        let due = b.due_followups(now + Duration::days(7), 7);
        assert_eq!(due.iter().map(|x| x.id).collect::<Vec<_>>(), vec![a.id], "las rechazadas no necesitan seguimiento");
        assert!(due.iter().all(|x| x.id != rejected.id));
        b.mark_followup_notified(a.id).unwrap();
        assert!(b.due_followups(now + Duration::days(30), 7).is_empty(), "se avisa una sola vez");
        // un cambio de estado reinicia el contador y el aviso
        b.update(a.id, JobUpdate { status: Some(JobStatus::Screening), ..Default::default() }).unwrap();
        assert!(b.due_followups(now + Duration::days(1), 7).is_empty());
        assert_eq!(b.due_followups(now + Duration::days(8), 7).len(), 1);
    }

    #[test]
    fn update_appends_notes_and_sets_interview() {
        let (b, _d) = jobs();
        let a = b.add("Acme", "Dev", JobStatus::Applied, None, "referido").unwrap();
        let when = Utc::now() + Duration::days(2);
        let u = b.update(a.id, JobUpdate { status: Some(JobStatus::Interview), notes: Some("con Ana".into()), interview_at: Some(when) }).unwrap().unwrap();
        assert_eq!((u.status, u.notes.as_str(), u.interview_at), (JobStatus::Interview, "referido | con Ana", Some(when)));
        assert!(b.update(999, JobUpdate::default()).unwrap().is_none());
        assert_eq!(b.counts().iter().find(|(s, _)| *s == JobStatus::Interview).unwrap().1, 1);
    }
}
