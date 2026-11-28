//! Temporizadores y recordatorios que sobreviven a un reinicio.

use crate::events::Event;
use crate::store::JsonStore;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TimerRec {
    pub id: u64,
    pub label: String,
    pub due: DateTime<Utc>,
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    next_id: u64,
    timers: Vec<TimerRec>,
}

pub struct TimerService {
    store: JsonStore<Data>,
    events: broadcast::Sender<Event>,
}

impl TimerService {
    pub fn open(path: impl AsRef<Path>, events: broadcast::Sender<Event>) -> std::io::Result<Arc<Self>> {
        Ok(Arc::new(Self { store: JsonStore::open(path)?, events }))
    }

    pub fn add(&self, label: &str, due: DateTime<Utc>) -> std::io::Result<TimerRec> {
        self.store.update(|d| {
            d.next_id += 1;
            let rec = TimerRec { id: d.next_id, label: label.trim().to_string(), due };
            d.timers.push(rec.clone());
            rec
        })
    }

    pub fn add_in(&self, label: &str, seconds: i64) -> std::io::Result<TimerRec> {
        self.add(label, Utc::now() + ChronoDuration::seconds(seconds))
    }

    pub fn list(&self) -> Vec<TimerRec> {
        self.store.read(|d| {
            let mut v = d.timers.clone();
            v.sort_by_key(|t| t.due);
            v
        })
    }

    /// Cancela uno por id o todos (`None`). Devuelve cuántos canceló.
    pub fn cancel(&self, id: Option<u64>) -> std::io::Result<usize> {
        self.store.update(|d| {
            let before = d.timers.len();
            d.timers.retain(|t| id.is_some_and(|i| t.id != i));
            before - d.timers.len()
        })
    }

    /// Dispara (y borra) los vencidos a la hora `now`. Se marca `missed` si vencieron hace más de 60 s
    /// (por ejemplo, mientras el asistente estaba apagado).
    pub fn fire_due(&self, now: DateTime<Utc>) -> std::io::Result<Vec<Event>> {
        let due: Vec<TimerRec> = self.store.update(|d| {
            let (fired, pending): (Vec<_>, Vec<_>) = d.timers.drain(..).partition(|t| t.due <= now);
            d.timers = pending;
            fired
        })?;
        let events: Vec<Event> =
            due.into_iter().map(|t| Event::TimerDone { id: t.id, label: t.label, missed: now - t.due > ChronoDuration::seconds(60) }).collect();
        for e in &events {
            let _ = self.events.send(e.clone());
        }
        Ok(events)
    }

    /// Lanza la tarea que revisa los vencimientos cada 500 ms.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(500));
            loop {
                tick.tick().await;
                if let Err(e) = me.fire_due(Utc::now()) {
                    tracing::warn!("no se pudo guardar el estado de los temporizadores: {e}");
                }
            }
        })
    }
}

/// Segundos → "1 h 2 min 5 s".
pub fn describe_remaining(seconds: i64) -> String {
    let s = seconds.max(0);
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    let mut parts = vec![];
    if h > 0 {
        parts.push(format!("{h} h"));
    }
    if m > 0 {
        parts.push(format!("{m} min"));
    }
    if sec > 0 || parts.is_empty() {
        parts.push(format!("{sec} s"));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> (tempfile::TempDir, Arc<TimerService>, broadcast::Receiver<Event>) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = broadcast::channel(16);
        (TimerService::open(dir.path().join("t.json"), tx).unwrap(), rx).pipe(|(s, rx)| (dir, s, rx))
    }

    trait Pipe: Sized {
        fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
            f(self)
        }
    }
    impl<T> Pipe for T {}

    #[test]
    fn fires_only_due_timers_and_flags_missed() {
        let (_d, s, mut rx) = service();
        let now = Utc::now();
        s.add("pasta", now - ChronoDuration::seconds(5)).unwrap();
        s.add("olvidado", now - ChronoDuration::minutes(10)).unwrap();
        s.add("futuro", now + ChronoDuration::minutes(5)).unwrap();

        let fired = s.fire_due(now).unwrap();
        assert_eq!(fired.len(), 2);
        assert!(fired.contains(&Event::TimerDone { id: 1, label: "pasta".into(), missed: false }));
        assert!(fired.contains(&Event::TimerDone { id: 2, label: "olvidado".into(), missed: true }));
        assert_eq!(s.list().len(), 1);
        assert!(rx.try_recv().is_ok());
        // No se dispara dos veces
        assert!(s.fire_due(now).unwrap().is_empty());
    }

    #[test]
    fn timers_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        let (tx, _rx) = broadcast::channel(4);
        TimerService::open(&path, tx.clone()).unwrap().add_in("persistente", 600).unwrap();
        let again = TimerService::open(&path, tx).unwrap();
        assert_eq!(again.list()[0].label, "persistente");
        // y el siguiente id no se repite
        assert_eq!(again.add_in("otro", 10).unwrap().id, 2);
    }

    #[test]
    fn cancel_one_or_all() {
        let (_d, s, _rx) = service();
        s.add_in("a", 10).unwrap();
        s.add_in("b", 20).unwrap();
        assert_eq!(s.cancel(Some(1)).unwrap(), 1);
        assert_eq!(s.cancel(Some(99)).unwrap(), 0);
        assert_eq!(s.cancel(None).unwrap(), 1);
        assert!(s.list().is_empty());
    }

    #[tokio::test]
    async fn background_task_delivers_the_event() {
        let (_d, s, mut rx) = service();
        s.add_in("ya", 0).unwrap();
        let handle = s.spawn();
        let ev = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
        assert!(matches!(ev, Event::TimerDone { ref label, .. } if label == "ya"));
        handle.abort();
    }

    #[test]
    fn formats_remaining_time() {
        assert_eq!(describe_remaining(3725), "1 h 2 min 5 s");
        assert_eq!(describe_remaining(0), "0 s");
        assert_eq!(describe_remaining(120), "2 min");
    }
}
