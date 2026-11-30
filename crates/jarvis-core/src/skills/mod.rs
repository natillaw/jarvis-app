//! Habilidades que el asistente puede ejecutar. Cada una declara su esquema JSON (para el tool-calling del LLM)
//! y su nivel de riesgo; las de riesgo `Confirm` nunca se ejecutan sin que el usuario las confirme.

use crate::board::{JobBoard, TaskBoard};
use crate::config::Config;
use crate::error::SkillError;
use crate::lang::Lang;
use crate::life::{ExpenseBoard, GoalBoard, TopicBoard};
use crate::llm::{LlmProvider, ToolSpec};
use crate::memory::MemoryStore;
use crate::metrics::Metrics;
use crate::platform::Platform;
use crate::timers::TimerService;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

pub mod apps;
pub mod away;
pub mod briefing;
pub mod clipboard;
pub mod code;
pub mod dictation;
pub mod expenses;
pub mod files;
pub mod goals;
pub mod google;
pub mod home_assistant;
pub mod jobs;
pub mod memory_skill;
pub mod news;
pub mod plugins;
pub mod spotify;
pub mod steam;
pub mod system;
pub mod tasks;
pub mod time;
pub mod timer;
pub mod vision;
pub mod weather;
pub mod web;

#[cfg(test)]
pub(crate) mod testutil;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Safe,
    /// Pide confirmación explícita antes de ejecutarse.
    Confirm,
}

/// Datos de la petición en curso.
#[derive(Debug, Clone, Copy)]
pub struct Call {
    pub lang: Lang,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SkillOutput {
    /// Texto que se lee en voz alta o se devuelve al LLM.
    pub text: String,
    pub data: Option<Value>,
}

impl SkillOutput {
    pub fn text(s: impl Into<String>) -> Self {
        Self { text: s.into(), data: None }
    }
    pub fn with_data(s: impl Into<String>, data: Value) -> Self {
        Self { text: s.into(), data: Some(data) }
    }
}

#[async_trait]
pub trait Skill: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> String;
    /// JSON Schema del objeto de parámetros.
    fn parameters(&self) -> Value;
    /// El riesgo puede depender de los argumentos (apagar es `Confirm`, consultar la hora no).
    fn risk(&self, _args: &Value) -> Risk {
        Risk::Safe
    }
    /// Frase para pedir confirmación.
    fn confirm_prompt(&self, _args: &Value, lang: Lang) -> String {
        lang.tr("¿Confirmas la acción?", "Do you confirm the action?").to_string()
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError>;
}

/// Todo lo que las habilidades pueden necesitar.
pub struct SkillContext {
    pub config: Arc<Config>,
    pub platform: Platform,
    pub memory: Arc<MemoryStore>,
    pub timers: Arc<TimerService>,
    pub http: reqwest::Client,
    pub metrics: Arc<Metrics>,
    /// Modelo con visión (para mirar la pantalla), si hay alguno configurado.
    pub vision: Option<Arc<dyn LlmProvider>>,
    pub dictation: Arc<dictation::DictationState>,
    pub tasks: Arc<TaskBoard>,
    pub jobs: Arc<JobBoard>,
    pub expenses: Arc<ExpenseBoard>,
    pub goals: Arc<GoalBoard>,
    pub topics: Arc<TopicBoard>,
}

/// Dónde corre el asistente: en el PC (todas las habilidades) o en un servidor sin pantalla ni teclado,
/// donde solo tienen sentido las que no dependen del equipo (agenda, correo, clima, notas, temporizadores...).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Desktop,
    Cloud,
}

#[derive(Default, Clone)]
pub struct Registry {
    skills: Vec<Arc<dyn Skill>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, skill: Arc<dyn Skill>) {
        assert!(self.get(skill.name()).is_none(), "habilidad duplicada: {}", skill.name());
        self.skills.push(skill);
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn Skill>> {
        self.skills.iter().find(|s| s.name() == name)
    }

    pub fn names(&self) -> Vec<String> {
        self.skills.iter().map(|s| s.name().to_string()).collect()
    }

    /// Definiciones para el tool-calling del LLM.
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.skills.iter().map(|s| ToolSpec { name: s.name().into(), description: s.description(), parameters: s.parameters() }).collect()
    }
}

// Utilidades para leer argumentos
pub(crate) fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn require_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, SkillError> {
    str_arg(args, key).ok_or_else(|| SkillError::Invalid(format!("falta «{key}»")))
}

/// Clientes OAuth opcionales (los usa también el servidor local para los callbacks de inicio de sesión).
#[derive(Clone, Default)]
pub struct Integrations {
    pub spotify: Option<Arc<spotify::SpotifyClient>>,
    pub google: Option<Arc<google::GoogleClient>>,
}

impl Integrations {
    pub fn from_config(config: &Config, http: &reqwest::Client) -> std::io::Result<Self> {
        let spotify = match &config.spotify {
            Some(cfg) => Some(Arc::new(spotify::SpotifyClient::new_sealed(cfg.clone(), http.clone(), &config.data_dir, config.secret_key.as_ref())?)),
            None => None,
        };
        let google = match &config.google {
            Some(cfg) => Some(Arc::new(google::GoogleClient::new_sealed(cfg.clone(), http.clone(), &config.data_dir, config.secret_key.as_ref())?)),
            None => None,
        };
        Ok(Self { spotify, google })
    }
}

/// Registra todas las habilidades integradas. Las que dependen de un servicio externo solo se registran
/// si está configurado, para que el LLM no las ofrezca cuando no pueden funcionar. Devuelve también los
/// avisos de plugins inválidos.
pub fn default_registry(ctx: &Arc<SkillContext>, integrations: &Integrations) -> (Registry, Vec<String>) {
    registry_for(ctx, integrations, Profile::Desktop, vec![])
}

/// Como `default_registry`, para un perfil concreto y con habilidades extra (p. ej. el relé hacia el PC en el cloud).
pub fn registry_for(ctx: &Arc<SkillContext>, integrations: &Integrations, profile: Profile, extra: Vec<Arc<dyn Skill>>) -> (Registry, Vec<String>) {
    let desktop = profile == Profile::Desktop;
    let mut r = Registry::new();
    r.register(Arc::new(time::GetTime));
    r.register(Arc::new(timer::TimerSkill(ctx.clone())));
    r.register(Arc::new(web::WebSearch(ctx.clone())));
    r.register(Arc::new(tasks::TasksSkill(ctx.clone())));
    r.register(Arc::new(jobs::JobsSkill { ctx: ctx.clone(), google: integrations.google.clone() }));
    r.register(Arc::new(expenses::ExpensesSkill(ctx.clone())));
    r.register(Arc::new(goals::GoalsSkill(ctx.clone())));
    r.register(Arc::new(news::NewsSkill(ctx.clone())));
    if desktop {
        r.register(Arc::new(apps::OpenApp::new(ctx.clone())));
        r.register(Arc::new(system::Volume(ctx.clone())));
        r.register(Arc::new(system::Power(ctx.clone())));
        r.register(Arc::new(system::SystemStats));
        r.register(Arc::new(clipboard::ClipboardSkill(ctx.clone())));
        r.register(Arc::new(files::FindFiles(ctx.clone())));
        r.register(Arc::new(steam::SteamPick(ctx.clone())));
        r.register(Arc::new(dictation::DictationSkill(ctx.clone())));
        r.register(Arc::new(away::AwaySkill(ctx.clone())));
    }
    r.register(Arc::new(memory_skill::Remember(ctx.clone())));
    r.register(Arc::new(memory_skill::Recall(ctx.clone())));
    r.register(Arc::new(memory_skill::Forget(ctx.clone())));
    r.register(Arc::new(weather::Weather(ctx.clone())));
    r.register(Arc::new(briefing::Briefing { ctx: ctx.clone(), google: integrations.google.clone() }));
    if desktop && !ctx.config.dev_roots.is_empty() {
        r.register(Arc::new(code::RepoContext(ctx.clone())));
    }
    if desktop && ctx.config.home_assistant.is_some() {
        r.register(Arc::new(home_assistant::HomeAssistant(ctx.clone())));
    }
    if desktop && ctx.vision.is_some() {
        r.register(Arc::new(vision::LookAtScreen(ctx.clone())));
    }
    if let Some(s) = &integrations.spotify {
        r.register(Arc::new(spotify::SpotifySkill(s.clone())));
    }
    if let Some(g) = &integrations.google {
        r.register(Arc::new(google::CalendarSkill(g.clone())));
        r.register(Arc::new(google::EmailSkill(g.clone())));
    }
    for skill in extra {
        r.register(skill);
    }
    if !desktop {
        // Los plugins ejecutan programas locales: solo en el PC.
        return (r, vec![]);
    }
    let reserved = r.names();
    let (found, warnings) = plugins::discover(&ctx.config.plugins_dir, &reserved);
    for p in found {
        r.register(Arc::new(p));
    }
    (r, warnings)
}
