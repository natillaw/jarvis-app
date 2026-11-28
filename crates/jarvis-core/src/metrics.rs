//! Latencia por etapa (stt, llm, skill, tts...) para saber qué es realmente lo lento.

use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: usize = 200;

#[derive(Default)]
pub struct Metrics {
    stages: Mutex<BTreeMap<String, VecDeque<f64>>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StageStats {
    pub count: usize,
    pub avg_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub last_ms: f64,
}

impl Metrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, stage: &str, elapsed: Duration) {
        let ms = elapsed.as_secs_f64() * 1000.0;
        let mut map = self.stages.lock().unwrap();
        let q = map.entry(stage.to_string()).or_default();
        if q.len() == WINDOW {
            q.pop_front();
        }
        q.push_back(ms);
    }

    /// Mide hasta que se suelta el guard.
    pub fn timer<'a>(&'a self, stage: &'a str) -> StageTimer<'a> {
        StageTimer { metrics: self, stage, start: Instant::now() }
    }

    pub fn snapshot(&self) -> BTreeMap<String, StageStats> {
        let map = self.stages.lock().unwrap();
        map.iter()
            .filter(|(_, q)| !q.is_empty())
            .map(|(stage, q)| {
                let mut sorted: Vec<f64> = q.iter().copied().collect();
                sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let pct = |p: f64| sorted[(((sorted.len() - 1) as f64) * p).round() as usize];
                let stats = StageStats {
                    count: sorted.len(),
                    avg_ms: sorted.iter().sum::<f64>() / sorted.len() as f64,
                    p50_ms: pct(0.50),
                    p95_ms: pct(0.95),
                    last_ms: *q.back().unwrap(),
                };
                (stage.clone(), stats)
            })
            .collect()
    }
}

pub struct StageTimer<'a> {
    metrics: &'a Metrics,
    stage: &'a str,
    start: Instant,
}

impl Drop for StageTimer<'_> {
    fn drop(&mut self) {
        self.metrics.record(self.stage, self.start.elapsed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let m = Metrics::new();
        for ms in 1..=100u64 {
            m.record("llm", Duration::from_millis(ms));
        }
        let s = &m.snapshot()["llm"];
        assert_eq!(s.count, 100);
        assert!((s.avg_ms - 50.5).abs() < 0.01);
        assert!((s.p50_ms - 50.0).abs() <= 1.0);
        assert!((s.p95_ms - 95.0).abs() <= 1.0);
        assert_eq!(s.last_ms, 100.0);
    }

    #[test]
    fn window_is_bounded_and_timer_records() {
        let m = Metrics::new();
        for _ in 0..(WINDOW + 50) {
            m.record("x", Duration::from_millis(1));
        }
        assert_eq!(m.snapshot()["x"].count, WINDOW);
        {
            let _t = m.timer("tts");
        }
        assert_eq!(m.snapshot()["tts"].count, 1);
    }
}
