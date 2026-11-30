//! Ensambla todo: configuración → LLM, plataforma, habilidades, agente y tareas en segundo plano.

use crate::agent::Agent;
use crate::board::{JobBoard, TaskBoard};
use crate::config::Config;
use crate::events::Event;
use crate::lang::Lang;
use crate::life::{ExpenseBoard, GoalBoard, TopicBoard};
use crate::llm::{FallbackLlm, Gemini, LlmProvider, OpenAiCompatible};
use crate::memory::MemoryStore;
use crate::metrics::Metrics;
use crate::platform::Platform;
use crate::skills::{self, briefing, dictation::DictationState, Integrations, Profile, Skill, SkillContext};
use crate::timers::TimerService;
use chrono::{Local, NaiveDate};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct BriefingState {
    last: Option<NaiveDate>,
}

/// Cuánto después de la hora programada todavía tiene sentido mandar «buenos días».
pub const BRIEFING_GRACE_HOURS: i64 = 5;

/// ¿Toca enviar el resumen? Una vez al día, a partir de `at` y hasta `BRIEFING_GRACE_HOURS` después (por si el servidor dormía).
pub fn briefing_due(now: chrono::NaiveDateTime, at: chrono::NaiveTime, last: Option<NaiveDate>) -> bool {
    let due = now.date().and_time(at);
    last != Some(now.date()) && now >= due && now - due <= chrono::Duration::hours(BRIEFING_GRACE_HOURS)
}

pub struct Runtime {
    pub agent: Arc<Agent>,
    pub ctx: Arc<SkillContext>,
    pub integrations: Integrations,
    pub events: broadcast::Sender<Event>,
    pub metrics: Arc<Metrics>,
    pub config: Arc<Config>,
    pub llm: Arc<FallbackLlm>,
    /// Avisos de arranque (plugins inválidos, etc.).
    pub warnings: Vec<String>,
}

impl Runtime {
    pub fn new(config: Config, platform: Platform) -> Result<Runtime, String> {
        Self::build(config, platform, Profile::Desktop, vec![])
    }

    /// Runtime para un servidor: sin habilidades que dependan del PC, más las `extra` (p. ej. el relé hacia el PC).
    pub fn new_cloud(config: Config, extra: Vec<Arc<dyn Skill>>) -> Result<Runtime, String> {
        Self::build(config, Platform::headless(), Profile::Cloud, extra)
    }

    fn build(config: Config, platform: Platform, profile: Profile, extra: Vec<Arc<dyn Skill>>) -> Result<Runtime, String> {
        let config = Arc::new(config);
        std::fs::create_dir_all(&config.data_dir).map_err(|e| format!("no se pudo crear {}: {e}", config.data_dir.display()))?;
        let (events, _) = broadcast::channel(64);
        let metrics = Arc::new(Metrics::new());
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .connect_timeout(std::time::Duration::from_secs(8))
            .build()
            .map_err(|e| e.to_string())?;

        let memory = Arc::new(MemoryStore::open(config.data_dir.join("memory.json")).map_err(|e| e.to_string())?);
        let timers = TimerService::open(config.data_dir.join("timers.json"), events.clone()).map_err(|e| e.to_string())?;

        // Modelo con visión: Groq si hay clave; si no, Gemini (que también ve imágenes). Nada en modo sin internet.
        let vision: Option<Arc<dyn LlmProvider>> = if config.offline {
            None
        } else if let Some(k) = &config.groq_api_key {
            Some(Arc::new(OpenAiCompatible::groq(&config.groq_base_url, k, &config.groq_vision_model)))
        } else {
            config.gemini_api_key.as_ref().map(|k| Arc::new(Gemini::new(&config.gemini_base_url, k, &config.gemini_model)) as Arc<dyn LlmProvider>)
        };

        let ctx = Arc::new(SkillContext {
            config: config.clone(),
            platform,
            memory,
            timers,
            http: http.clone(),
            metrics: metrics.clone(),
            vision,
            dictation: Arc::new(DictationState::default()),
            tasks: Arc::new(TaskBoard::open(config.data_dir.join("tasks.json")).map_err(|e| e.to_string())?),
            jobs: Arc::new(JobBoard::open(config.data_dir.join("jobs.json")).map_err(|e| e.to_string())?),
            expenses: Arc::new(ExpenseBoard::open(config.data_dir.join("expenses.json")).map_err(|e| e.to_string())?),
            goals: Arc::new(GoalBoard::open(config.data_dir.join("goals.json")).map_err(|e| e.to_string())?),
            topics: Arc::new(TopicBoard::open(config.data_dir.join("topics.json")).map_err(|e| e.to_string())?),
        });
        let integrations = Integrations::from_config(&config, &http).map_err(|e| e.to_string())?;
        let (registry, warnings) = skills::registry_for(&ctx, &integrations, profile, extra);
        let llm = Arc::new(FallbackLlm::from_config(&config));
        let agent = Arc::new(Agent::new(llm.clone(), registry, ctx.clone()));
        Ok(Runtime { agent, ctx, integrations, events, metrics, config, llm, warnings })
    }

    /// Lanza los temporizadores y el resumen matutino programado.
    pub fn start_background(&self) -> Vec<tokio::task::JoinHandle<()>> {
        let mut handles = vec![self.ctx.timers.spawn()];
        if let Some(at) = self.config.briefing_time {
            let ctx = self.ctx.clone();
            let google = self.integrations.google.clone();
            let events = self.events.clone();
            // La fecha del último resumen se guarda en disco: tras un reinicio o al despertar de un hosting que duerme
            // (Render gratis) no se repite el de hoy, y si se perdió la hora exacta se envía tarde en vez de saltarse el día.
            let sent = crate::store::JsonStore::<BriefingState>::open(self.config.data_dir.join("briefing.json")).ok();
            handles.push(tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(20));
                loop {
                    tick.tick().await;
                    let now = Local::now();
                    let last = sent.as_ref().and_then(|s| s.read(|b| b.last));
                    if briefing_due(now.naive_local(), at, last) {
                        if let Some(s) = &sent {
                            let _ = s.update(|b| b.last = Some(now.date_naive()));
                        }
                        let text = briefing::build_briefing(&ctx, google.as_deref(), Lang::Es).await;
                        let _ = events.send(Event::Briefing { text });
                    }
                }
            }));
        }
        handles
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePlatform;
    use chrono::Timelike;

    #[tokio::test]
    async fn builds_a_working_runtime_from_a_minimal_config() {
        let dir = tempfile::tempdir().unwrap();
        let rt = Runtime::new(Config::for_tests(dir.path().to_path_buf()), FakePlatform::new().platform).unwrap();
        // sin claves: las órdenes simples funcionan y el LLM explica qué falta
        let r = rt.agent.process("¿qué hora es?").await;
        assert!(r.text.starts_with("Son las "));
        let r = rt.agent.process("cuéntame un chiste").await;
        assert!(r.text.contains("GROQ_API_KEY"), "{}", r.text);
        // el servicio externo no configurado no se ofrece al LLM
        let names = rt.agent.registry().names();
        assert!(names.contains(&"weather".to_string()) && !names.contains(&"spotify".to_string()) && !names.contains(&"home_assistant".to_string()));
        assert!(rt.metrics.snapshot().contains_key("skill"));
    }

    #[tokio::test]
    async fn the_cloud_profile_offers_only_skills_that_do_not_need_a_pc() {
        let dir = tempfile::tempdir().unwrap();
        let rt = Runtime::new_cloud(Config::for_tests(dir.path().to_path_buf()), vec![]).unwrap();
        let names = rt.agent.registry().names();
        for ok in ["get_time", "timer", "weather", "briefing", "remember", "recall", "tasks", "jobs", "web_search", "expenses", "goals", "news"] {
            assert!(names.contains(&ok.to_string()), "falta {ok}: {names:?}");
        }
        for pc in ["open_app", "volume", "power", "system_stats", "clipboard", "find_files", "dictation", "look_at_screen"] {
            assert!(!names.iter().any(|n| n == pc), "{pc} no debe estar en el cloud: {names:?}");
        }
        // «abre Chrome» no tiene habilidad en el cloud: no se ejecuta nada local
        assert!(rt.agent.registry().get("open_app").is_none());
    }

    #[test]
    fn briefing_catches_up_after_sleeping_but_never_twice_or_too_late() {
        use chrono::{NaiveDate, NaiveTime};
        let day = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let at = NaiveTime::from_hms_opt(7, 30, 0).unwrap();
        let t = |h, m| day.and_hms_opt(h, m, 0).unwrap();
        assert!(!briefing_due(t(7, 29), at, None), "aún no es la hora");
        assert!(briefing_due(t(7, 30), at, None));
        assert!(briefing_due(t(9, 10), at, None), "el servidor despertó tarde: se envía igualmente");
        assert!(!briefing_due(t(12, 31), at, None), "pasaron más de 5 h: ya no tiene sentido");
        assert!(!briefing_due(t(9, 10), at, Some(day)), "ya se envió hoy");
        assert!(briefing_due(t(7, 31), at, day.pred_opt()), "el de ayer no cuenta");
    }

    #[tokio::test]
    async fn the_scheduled_briefing_fires_once_at_the_configured_minute() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::for_tests(dir.path().to_path_buf());
        let now = Local::now();
        cfg.briefing_time = chrono::NaiveTime::from_hms_opt(now.hour(), now.minute(), 0);
        let rt = Runtime::new(cfg, FakePlatform::new().platform).unwrap();
        let mut rx = rt.events.subscribe();
        let handles = rt.start_background();
        let ev = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await;
        for h in handles {
            h.abort();
        }
        // Si el minuto cambió justo durante la prueba no hay evento; es el único caso en que se tolera.
        if Local::now().minute() == now.minute() {
            match ev.unwrap().unwrap() {
                Event::Briefing { text } => assert!(text.contains("Hoy es")),
                other => panic!("evento inesperado: {other:?}"),
            }
        }
    }
}
