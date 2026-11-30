use super::*;
use crate::testing::FakePlatform;

/// Contexto de pruebas con plataforma falsa y datos en un directorio temporal.
pub fn test_ctx() -> (Arc<SkillContext>, FakePlatform, tempfile::TempDir) {
    test_ctx_with(|_| {})
}

pub fn test_ctx_with(tweak: impl FnOnce(&mut Config)) -> (Arc<SkillContext>, FakePlatform, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::for_tests(dir.path().to_path_buf());
    tweak(&mut config);
    let fake = FakePlatform::new();
    let (tx, _rx) = tokio::sync::broadcast::channel(16);
    let ctx = Arc::new(SkillContext {
        platform: fake.platform.clone(),
        memory: Arc::new(MemoryStore::open(dir.path().join("memory.json")).unwrap()),
        timers: TimerService::open(dir.path().join("timers.json"), tx).unwrap(),
        http: reqwest::Client::new(),
        metrics: Arc::new(Metrics::new()),
        vision: None,
        dictation: Arc::new(dictation::DictationState::default()),
        tasks: Arc::new(crate::board::TaskBoard::open(dir.path().join("tasks.json")).unwrap()),
        jobs: Arc::new(crate::board::JobBoard::open(dir.path().join("jobs.json")).unwrap()),
        expenses: Arc::new(crate::life::ExpenseBoard::open(dir.path().join("expenses.json")).unwrap()),
        goals: Arc::new(crate::life::GoalBoard::open(dir.path().join("goals.json")).unwrap()),
        topics: Arc::new(crate::life::TopicBoard::open(dir.path().join("topics.json")).unwrap()),
        config: Arc::new(config),
    });
    (ctx, fake, dir)
}
