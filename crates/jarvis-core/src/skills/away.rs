use super::*;
use crate::platform::PowerAction;
use serde_json::json;

/// Modo «estoy fuera» / «ya llegué»: bloquea el PC y, si lo configuraste, ejecuta un script de Home Assistant
/// (apagar luces, armar la alarma…). Elige scripts que no abran cerraduras: se ejecutan sin pedir confirmación.
pub struct AwaySkill(pub Arc<SkillContext>);

impl AwaySkill {
    async fn run_script(&self, entity: &str) -> Result<(), SkillError> {
        let cfg = self.0.config.home_assistant.as_ref().ok_or(SkillError::NotConfigured("HOME_ASSISTANT_URL y HOME_ASSISTANT_TOKEN"))?;
        self.0
            .http
            .post(format!("{}/api/services/script/turn_on", cfg.url))
            .bearer_auth(&cfg.token)
            .json(&json!({"entity_id": entity}))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}

#[async_trait]
impl Skill for AwaySkill {
    fn name(&self) -> &str {
        "away"
    }
    fn description(&self) -> String {
        "Modo «estoy fuera» (mode=away: bloquea el PC y ejecuta tu script de casa) o «ya llegué» (mode=back: ejecuta tu script de regreso).".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["mode"], "properties": {"mode": {"type": "string", "enum": ["away", "back"]}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        let mode = require_str(&args, "mode")?;
        let script = match mode {
            "away" => self.0.config.away_script.as_deref(),
            "back" => self.0.config.back_script.as_deref(),
            other => return Err(SkillError::Invalid(format!("modo desconocido: {other}"))),
        };
        let mut done: Vec<&str> = vec![];
        if mode == "away" {
            self.0.platform.system.power(PowerAction::Lock).map_err(SkillError::Failed)?;
            done.push(l.tr("bloqueé el PC", "locked the PC"));
        }
        if let Some(entity) = script {
            self.run_script(entity).await?;
            done.push(l.tr("ejecuté el script de casa", "ran the home script"));
        }
        if done.is_empty() {
            return Ok(SkillOutput::text(l.tr(
                "Bienvenido. No tengo un script de regreso configurado (JARVIS_BACK_SCRIPT).",
                "Welcome back. No return script is configured (JARVIS_BACK_SCRIPT).",
            )));
        }
        let prefix = if mode == "away" { l.tr("Hecho: ", "Done: ") } else { l.tr("Bienvenido: ", "Welcome back: ") };
        Ok(SkillOutput::text(format!("{prefix}{}.", done.join(" y "))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HomeAssistantConfig;
    use crate::skills::testutil::test_ctx_with;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn away_locks_the_pc_and_runs_the_home_script_and_back_only_runs_the_script() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/services/script/turn_on"))
            .and(header("authorization", "Bearer ha-tok"))
            .and(body_json(json!({"entity_id": "script.jarvis_away"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/services/script/turn_on"))
            .and(body_json(json!({"entity_id": "script.jarvis_back"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let uri = server.uri();
        let (ctx, fake, _d) = test_ctx_with(move |c| {
            c.home_assistant = Some(HomeAssistantConfig { url: uri, token: "ha-tok".into() });
            c.away_script = Some("script.jarvis_away".into());
            c.back_script = Some("script.jarvis_back".into());
        });
        let s = AwaySkill(ctx);
        let call = Call { lang: Lang::Es };
        assert_eq!(s.run(json!({"mode": "away"}), &call).await.unwrap().text, "Hecho: bloqueé el PC y ejecuté el script de casa.");
        assert_eq!(*fake.system.power.lock().unwrap(), vec![PowerAction::Lock]);
        assert_eq!(s.run(json!({"mode": "back"}), &call).await.unwrap().text, "Bienvenido: ejecuté el script de casa.");
        assert_eq!(fake.system.power.lock().unwrap().len(), 1, "volver no bloquea el PC");
        assert!(s.run(json!({"mode": "dormir"}), &call).await.is_err());
    }

    #[tokio::test]
    async fn without_home_assistant_away_still_locks_the_pc_and_failures_are_reported() {
        let (ctx, fake, _d) = test_ctx_with(|_| {});
        let s = AwaySkill(ctx);
        let call = Call { lang: Lang::Es };
        assert_eq!(s.run(json!({"mode": "away"}), &call).await.unwrap().text, "Hecho: bloqueé el PC.");
        assert_eq!(fake.system.power.lock().unwrap().len(), 1);
        assert!(s.run(json!({"mode": "back"}), &call).await.unwrap().text.contains("JARVIS_BACK_SCRIPT"));

        // script configurado pero Home Assistant caído: error claro (el PC ya quedó bloqueado)
        let (ctx, fake, _d) = test_ctx_with(|c| {
            c.home_assistant = Some(HomeAssistantConfig { url: "http://127.0.0.1:1".into(), token: "t".into() });
            c.away_script = Some("script.x".into());
        });
        assert!(AwaySkill(ctx).run(json!({"mode": "away"}), &call).await.is_err());
        assert_eq!(fake.system.power.lock().unwrap().len(), 1);
    }
}
