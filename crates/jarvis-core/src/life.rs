//! Gastos simples, metas con avance y temas de noticias. Datos pequeños en JSON.

use crate::board::JobBoard;
use crate::store::JsonStore;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

// ───────────────────────── Gastos ─────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Expense {
    pub id: u64,
    /// En centavos: sin errores de coma flotante al sumar.
    pub cents: i64,
    pub category: String,
    pub note: String,
    pub at: DateTime<Utc>,
}

#[derive(Default, Serialize, Deserialize)]
struct ExpenseData {
    next_id: u64,
    items: Vec<Expense>,
}

pub struct ExpenseBoard {
    store: JsonStore<ExpenseData>,
}

pub const MAX_AMOUNT: f64 = 10_000_000.0;

pub fn to_cents(amount: f64) -> Option<i64> {
    (amount.is_finite() && amount > 0.0 && amount <= MAX_AMOUNT).then(|| (amount * 100.0).round() as i64)
}

pub fn money(cents: i64, symbol: &str) -> String {
    let (whole, frac) = (cents / 100, cents % 100);
    if frac == 0 {
        format!("{symbol}{whole}")
    } else {
        format!("{symbol}{whole}.{frac:02}")
    }
}

/// Lunes (00:00 local) de la semana de `d`.
pub fn week_start(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

fn local_midnight(d: NaiveDate) -> DateTime<Utc> {
    Local
        .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| d.and_hms_opt(0, 0, 0).unwrap().and_utc())
}

impl ExpenseBoard {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Ok(Self { store: JsonStore::open(path)? })
    }

    pub fn add(&self, cents: i64, category: &str, note: &str) -> std::io::Result<Expense> {
        self.store.update(|d| {
            d.next_id += 1;
            let category = category.trim().to_lowercase();
            let e = Expense {
                id: d.next_id,
                cents,
                category: if category.is_empty() { "otros".into() } else { category.chars().take(30).collect() },
                note: note.trim().chars().take(120).collect(),
                at: Utc::now(),
            };
            d.items.push(e.clone());
            e
        })
    }

    pub fn between(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Expense> {
        self.store.read(|d| {
            let mut v: Vec<Expense> = d.items.iter().filter(|e| e.at >= from && e.at < to).cloned().collect();
            v.sort_by_key(|e| std::cmp::Reverse(e.at));
            v
        })
    }

    pub fn remove(&self, id: u64) -> std::io::Result<bool> {
        self.store.update(|d| {
            let n = d.items.len();
            d.items.retain(|e| e.id != id);
            n != d.items.len()
        })
    }

    /// Total y desglose por categoría (de mayor a menor) del periodo [from, to).
    pub fn summary(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> (i64, Vec<(String, i64)>) {
        let mut by: BTreeMap<String, i64> = BTreeMap::new();
        for e in self.between(from, to) {
            *by.entry(e.category).or_default() += e.cents;
        }
        let mut v: Vec<(String, i64)> = by.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        (v.iter().map(|(_, c)| c).sum(), v)
    }

    /// Límites [inicio, fin) de «esta semana», «la semana pasada» o «este mes» respecto a `today`.
    pub fn period(name: &str, today: NaiveDate) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        let ws = week_start(today);
        match name {
            "week" => Some((local_midnight(ws), local_midnight(ws + Duration::days(7)))),
            "last_week" => Some((local_midnight(ws - Duration::days(7)), local_midnight(ws))),
            "month" => {
                let first = today.with_day(1)?;
                let next = if today.month() == 12 {
                    NaiveDate::from_ymd_opt(today.year() + 1, 1, 1)?
                } else {
                    NaiveDate::from_ymd_opt(today.year(), today.month() + 1, 1)?
                };
                Some((local_midnight(first), local_midnight(next)))
            }
            _ => None,
        }
    }
}

/// Frase del resumen del lunes sobre la semana pasada (solo los lunes y solo si hubo gastos).
pub fn weekly_expense_line(board: &ExpenseBoard, today: NaiveDate, symbol: &str) -> Option<String> {
    if today.weekday() != chrono::Weekday::Mon {
        return None;
    }
    let (from, to) = ExpenseBoard::period("last_week", today)?;
    let (total, by) = board.summary(from, to);
    if total == 0 {
        return None;
    }
    let top: Vec<String> = by.iter().take(3).map(|(c, v)| format!("{c} {}", money(*v, symbol))).collect();
    Some(format!("Gastaste {} la semana pasada ({}).", money(total, symbol), top.join(", ")))
}

// ───────────────────────── Metas ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    Week,
    Month,
    /// Sin reinicio: una meta de una sola vez.
    Once,
}

impl Period {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "week" | "semana" | "semanal" => Some(Self::Week),
            "month" | "mes" | "mensual" => Some(Self::Month),
            "once" | "unica" | "única" | "none" => Some(Self::Once),
            _ => None,
        }
    }
    pub fn label_es(self) -> &'static str {
        match self {
            Self::Week => "esta semana",
            Self::Month => "este mes",
            Self::Once => "en total",
        }
    }
    fn start_of(self, today: NaiveDate) -> NaiveDate {
        match self {
            Self::Week => week_start(today),
            Self::Month => today.with_day(1).unwrap_or(today),
            Self::Once => today,
        }
    }
}

/// De dónde sale el avance: lo apuntas tú, o se cuenta solo desde el tablero de empleo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Manual,
    Applications,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Goal {
    pub id: u64,
    pub text: String,
    pub target: u32,
    /// Avance anotado a mano (métrica Manual).
    pub progress: u32,
    pub period: Period,
    pub metric: Metric,
    pub period_start: NaiveDate,
    /// Periodos completos en los que se cumplió la meta.
    pub periods_met: u32,
}

#[derive(Default, Serialize, Deserialize)]
struct GoalData {
    next_id: u64,
    goals: Vec<Goal>,
}

pub struct GoalBoard {
    store: JsonStore<GoalData>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GoalView {
    #[serde(flatten)]
    pub goal: Goal,
    pub current: u32,
    pub reached: bool,
}

impl GoalBoard {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Ok(Self { store: JsonStore::open(path)? })
    }

    pub fn add(&self, text: &str, target: u32, period: Period, metric: Metric, today: NaiveDate) -> std::io::Result<Goal> {
        self.store.update(|d| {
            d.next_id += 1;
            let g = Goal { id: d.next_id, text: text.trim().into(), target, progress: 0, period, metric, period_start: period.start_of(today), periods_met: 0 };
            d.goals.push(g.clone());
            g
        })
    }

    pub fn remove(&self, id: u64) -> std::io::Result<bool> {
        self.store.update(|d| {
            let n = d.goals.len();
            d.goals.retain(|g| g.id != id);
            n != d.goals.len()
        })
    }

    fn count_applications(jobs: &JobBoard, from: NaiveDate) -> u32 {
        let from = local_midnight(from);
        jobs.list(None).iter().filter(|a| a.created >= from).count() as u32
    }

    /// Cierra los periodos que terminaron (contando los cumplidos) y devuelve el avance actual de cada meta.
    pub fn refresh(&self, today: NaiveDate, jobs: &JobBoard) -> std::io::Result<Vec<GoalView>> {
        self.store.update(|d| {
            for g in d.goals.iter_mut().filter(|g| g.period != Period::Once) {
                let start = g.period.start_of(today);
                if start > g.period_start {
                    let before = match g.metric {
                        Metric::Manual => g.progress,
                        Metric::Applications => Self::count_between(jobs, g.period_start, start),
                    };
                    if before >= g.target {
                        g.periods_met += 1;
                    }
                    g.progress = 0;
                    g.period_start = start;
                }
            }
            d.goals
                .iter()
                .map(|g| {
                    let current = match g.metric {
                        Metric::Manual => g.progress,
                        Metric::Applications => Self::count_applications(jobs, g.period_start),
                    };
                    GoalView { goal: g.clone(), current, reached: current >= g.target }
                })
                .collect()
        })
    }

    fn count_between(jobs: &JobBoard, from: NaiveDate, to: NaiveDate) -> u32 {
        let (a, b) = (local_midnight(from), local_midnight(to));
        jobs.list(None).iter().filter(|j| j.created >= a && j.created < b).count() as u32
    }

    /// Suma avance a una meta manual. `None` si no existe; error de uso si la meta se cuenta sola.
    pub fn add_progress(&self, id: u64, n: u32) -> std::io::Result<Option<Result<Goal, &'static str>>> {
        self.store.update(|d| {
            let g = d.goals.iter_mut().find(|g| g.id == id)?;
            if g.metric != Metric::Manual {
                return Some(Err("esa meta se cuenta sola desde tus postulaciones"));
            }
            g.progress = g.progress.saturating_add(n);
            Some(Ok(g.clone()))
        })
    }
}

pub fn goals_line(views: &[GoalView]) -> Option<String> {
    if views.is_empty() {
        return None;
    }
    let parts: Vec<String> = views.iter().take(4).map(|v| format!("{} {}/{} ({})", v.goal.text, v.current, v.goal.target, v.goal.period.label_es())).collect();
    Some(format!("Metas: {}.", parts.join("; ")))
}

// ───────────────────────── Temas de noticias ─────────────────────────

#[derive(Default, Serialize, Deserialize)]
struct TopicData {
    topics: Vec<String>,
}

pub struct TopicBoard {
    store: JsonStore<TopicData>,
}

pub const MAX_TOPICS: usize = 8;

impl TopicBoard {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Ok(Self { store: JsonStore::open(path)? })
    }

    pub fn list(&self) -> Vec<String> {
        self.store.read(|d| d.topics.clone())
    }

    /// `false` si ya estaba o se alcanzó el máximo.
    pub fn add(&self, topic: &str) -> std::io::Result<bool> {
        let t = topic.trim().to_string();
        self.store.update(|d| {
            if t.is_empty() || d.topics.len() >= MAX_TOPICS || d.topics.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                return false;
            }
            d.topics.push(t);
            true
        })
    }

    pub fn remove(&self, topic: &str) -> std::io::Result<bool> {
        let t = topic.trim().to_lowercase();
        self.store.update(|d| {
            let n = d.topics.len();
            d.topics.retain(|x| x.to_lowercase() != t);
            n != d.topics.len()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::JobStatus;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn money_is_exact_and_validated() {
        assert_eq!(to_cents(12.5), Some(1250));
        assert_eq!(to_cents(0.1 + 0.2), Some(30), "sin errores de coma flotante");
        for bad in [0.0, -3.0, f64::NAN, f64::INFINITY, 1e12] {
            assert_eq!(to_cents(bad), None, "{bad}");
        }
        assert_eq!((money(1250, "$"), money(1200, "$"), money(5, "$")), ("$12.50".into(), "$12".into(), "$0.05".into()));
    }

    #[test]
    fn expenses_sum_by_category_over_the_requested_period() {
        let dir = tempfile::tempdir().unwrap();
        let b = ExpenseBoard::open(dir.path().join("e.json")).unwrap();
        b.add(1500, " Comida ", "almuerzo").unwrap();
        b.add(500, "comida", "café").unwrap();
        b.add(2000, "transporte", "").unwrap();
        b.add(100, "", "chicle").unwrap();
        let (total, by) = b.summary(Utc::now() - Duration::hours(1), Utc::now() + Duration::hours(1));
        assert_eq!(total, 4100);
        assert_eq!(by, vec![("comida".into(), 2000), ("transporte".into(), 2000), ("otros".into(), 100)]);
        assert_eq!(b.summary(Utc::now() + Duration::hours(1), Utc::now() + Duration::hours(2)).0, 0);
        assert!(b.remove(4).unwrap() && !b.remove(4).unwrap());
    }

    #[test]
    fn periods_are_calendar_weeks_and_months() {
        let wed = d(2026, 12, 2); // miércoles
        assert_eq!(week_start(wed), d(2026, 11, 30));
        assert_eq!(week_start(d(2026, 11, 30)), d(2026, 11, 30), "el lunes es su propio inicio");
        let (a, b) = ExpenseBoard::period("week", wed).unwrap();
        assert_eq!(b - a, Duration::days(7));
        let (a, b) = ExpenseBoard::period("month", d(2026, 12, 15)).unwrap();
        assert!(b > a && (b - a) >= Duration::days(30));
        assert!(ExpenseBoard::period("year", wed).is_none());
    }

    #[test]
    fn the_monday_summary_only_appears_on_mondays_and_when_there_was_spending() {
        let dir = tempfile::tempdir().unwrap();
        let b = ExpenseBoard::open(dir.path().join("e.json")).unwrap();
        let monday = d(2026, 11, 30);
        assert_eq!(weekly_expense_line(&b, monday, "$"), None, "sin gastos no hay línea");
        b.add(1500, "comida", "").unwrap();
        // el gasto se registró «hoy» (la semana real del test): el lunes que la sigue ve «la semana pasada»
        let next_monday = week_start(Local::now().date_naive()) + Duration::days(7);
        let line = weekly_expense_line(&b, next_monday, "$").unwrap();
        assert!(line.contains("$15") && line.contains("comida"), "{line}");
        assert_eq!(weekly_expense_line(&b, next_monday + Duration::days(2), "$"), None, "solo los lunes");
    }

    #[test]
    fn manual_goals_accumulate_and_reset_each_period_counting_met_ones() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = JobBoard::open(dir.path().join("j.json")).unwrap();
        let g = GoalBoard::open(dir.path().join("g.json")).unwrap();
        let mon = d(2026, 11, 30);
        let goal = g.add("correr", 3, Period::Week, Metric::Manual, mon).unwrap();
        assert_eq!(goal.period_start, mon);
        for _ in 0..3 {
            g.add_progress(goal.id, 1).unwrap().unwrap().unwrap();
        }
        let v = g.refresh(mon + Duration::days(2), &jobs).unwrap();
        assert_eq!((v[0].current, v[0].reached, v[0].goal.periods_met), (3, true, 0));
        // la semana siguiente: se cuenta como cumplida y el avance vuelve a 0
        let v = g.refresh(mon + Duration::days(7), &jobs).unwrap();
        assert_eq!((v[0].current, v[0].goal.periods_met, v[0].goal.period_start), (0, 1, mon + Duration::days(7)));
        // una semana sin cumplir no suma
        let v = g.refresh(mon + Duration::days(14), &jobs).unwrap();
        assert_eq!(v[0].goal.periods_met, 1);
        assert!(g.add_progress(99, 1).unwrap().is_none());
    }

    #[test]
    fn application_goals_count_themselves_from_the_job_board_and_reject_manual_progress() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = JobBoard::open(dir.path().join("j.json")).unwrap();
        let g = GoalBoard::open(dir.path().join("g.json")).unwrap();
        let today = Local::now().date_naive();
        let goal = g.add("enviar postulaciones", 3, Period::Week, Metric::Applications, today).unwrap();
        jobs.add("A", "x", JobStatus::Applied, None, "").unwrap();
        jobs.add("B", "x", JobStatus::Applied, None, "").unwrap();
        let v = g.refresh(today, &jobs).unwrap();
        assert_eq!((v[0].current, v[0].reached), (2, false));
        jobs.add("C", "x", JobStatus::Applied, None, "").unwrap();
        assert!(g.refresh(today, &jobs).unwrap()[0].reached);
        assert!(g.add_progress(goal.id, 1).unwrap().unwrap().is_err());
        assert!(goals_line(&g.refresh(today, &jobs).unwrap()).unwrap().contains("3/3"));
        assert_eq!(goals_line(&[]), None);
    }

    #[test]
    fn topics_are_unique_case_insensitive_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let t = TopicBoard::open(dir.path().join("t.json")).unwrap();
        assert!(t.add("Rust").unwrap() && !t.add("rust").unwrap() && !t.add("  ").unwrap());
        for i in 0..MAX_TOPICS {
            t.add(&format!("tema{i}")).unwrap();
        }
        assert_eq!(t.list().len(), MAX_TOPICS);
        assert!(t.remove("RUST").unwrap() && !t.remove("rust").unwrap());
    }
}
