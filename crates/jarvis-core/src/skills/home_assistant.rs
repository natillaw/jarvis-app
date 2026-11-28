use super::*;
use crate::skills::apps::normalize;
use serde_json::json;

pub struct HomeAssistant(pub Arc<SkillContext>);

fn is_sensitive_target(text: &str) -> bool {
    let t = normalize(text);
    ["lock", "cerradura", "puerta", "door", "alarm", "garaje", "garage", "porton"].iter().any(|w| t.contains(w))
}

#[derive(Debug, Clone)]
struct Entity {
    id: String,
    name: String,
    state: String,
}

impl HomeAssistant {
    fn cfg(&self) -> Result<&crate::config::HomeAssistantConfig, SkillError> {
        self.0.config.home_assistant.as_ref().ok_or(SkillError::NotConfigured("HOME_ASSISTANT_URL y HOME_ASSISTANT_TOKEN"))
    }

    async fn entities(&self) -> Result<Vec<Entity>, SkillError> {
        let cfg = self.cfg()?;
        let v: Value = self.0.http.get(format!("{}/api/states", cfg.url)).bearer_auth(&cfg.token).send().await?.error_for_status()?.json().await?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| {
                        let id = e["entity_id"].as_str()?.to_string();
                        let name = e.pointer("/attributes/friendly_name").and_then(Value::as_str).unwrap_or(&id).to_string();
                        Some(Entity { id, name, state: e["state"].as_str().unwrap_or("").to_string() })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Resuelve por id exacto o por nombre ("luz de la sala"). Ambiguo → error con opciones.
    fn resolve<'a>(entities: &'a [Entity], query: &str) -> Result<&'a Entity, SkillError> {
        if let Some(e) = entities.iter().find(|e| e.id == query) {
            return Ok(e);
        }
        let q = normalize(query);
        let words: Vec<&str> = q.split(' ').filter(|w| w.len() > 1 && !["la", "el", "de", "del", "las", "los", "the", "my", "mi"].contains(w)).collect();
        let mut scored: Vec<(&Entity, usize)> = entities
            .iter()
            .filter_map(|e| {
                let hay = normalize(&format!("{} {}", e.name, e.id));
                let hits = words.iter().filter(|w| hay.contains(**w)).count();
                (!words.is_empty() && hits == words.len()).then_some((e, hits + usize::from(normalize(&e.name) == q) * 10))
            })
            .collect();
        scored.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
        match scored.as_slice() {
            [] => Err(SkillError::Failed(format!("no encontré ningún dispositivo llamado «{query}»"))),
            [(e, _)] => Ok(e),
            [(a, sa), (_, sb), ..] if sa > sb => Ok(a),
            many => {
                Err(SkillError::Failed(format!("«{query}» es ambiguo: {}", many.iter().take(4).map(|(e, _)| e.name.as_str()).collect::<Vec<_>>().join(", "))))
            }
        }
    }
}

#[async_trait]
impl Skill for HomeAssistant {
    fn name(&self) -> &str {
        "home_assistant"
    }
    fn description(&self) -> String {
        "Controla la casa con Home Assistant: enciende, apaga o alterna un dispositivo por nombre (luz de la sala), \
         consulta su estado o lista los dispositivos. Abrir puertas/cerraduras/alarmas pide confirmación."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["turn_on", "turn_off", "toggle", "state", "list"]},
            "entity": {"type": "string", "description": "Nombre amigable o entity_id"},
            "domain": {"type": "string", "description": "Con action=list, filtra por dominio (light, switch...)"}}})
    }
    fn risk(&self, args: &Value) -> Risk {
        let action = str_arg(args, "action").unwrap_or("");
        if matches!(action, "turn_on" | "turn_off" | "toggle") && str_arg(args, "entity").is_some_and(is_sensitive_target) {
            Risk::Confirm
        } else {
            Risk::Safe
        }
    }
    fn confirm_prompt(&self, args: &Value, lang: Lang) -> String {
        let e = str_arg(args, "entity").unwrap_or("?");
        lang.tr(
            &format!("¿Confirmas la acción sobre «{e}»? Di «confirmo» o «cancela»."),
            &format!("Confirm the action on \"{e}\"? Say \"confirm\" or \"cancel\"."),
        )
        .to_string()
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let cfg = self.cfg()?;
        let l = call.lang;
        let action = require_str(&args, "action")?;
        let entities = self.entities().await?;
        if action == "list" {
            let domain = str_arg(&args, "domain");
            let names: Vec<String> = entities
                .iter()
                .filter(|e| domain.is_none_or(|d| e.id.starts_with(&format!("{d}."))))
                .filter(|e| ["light.", "switch.", "fan.", "cover.", "climate.", "lock.", "media_player."].iter().any(|p| e.id.starts_with(p)))
                .take(40)
                .map(|e| format!("{} ({})", e.name, e.state))
                .collect();
            return Ok(SkillOutput::text(if names.is_empty() { l.tr("No hay dispositivos.", "No devices.").into() } else { names.join("; ") }));
        }
        let target = Self::resolve(&entities, require_str(&args, "entity")?)?;
        if action == "state" {
            return Ok(SkillOutput::text(format!("{}: {}", target.name, target.state)));
        }
        let (domain, _) = target.id.split_once('.').unwrap_or(("homeassistant", ""));
        let service = match (action, domain) {
            ("turn_on", "lock") => "unlock",
            ("turn_off", "lock") => "lock",
            ("turn_on", "cover") => "open_cover",
            ("turn_off", "cover") => "close_cover",
            ("toggle", "cover") => "toggle",
            (a @ ("turn_on" | "turn_off" | "toggle"), _) => a,
            (other, _) => return Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        };
        let domain = if matches!(
            domain,
            "light" | "switch" | "fan" | "lock" | "cover" | "climate" | "media_player" | "input_boolean" | "scene" | "script" | "automation"
        ) {
            domain
        } else {
            "homeassistant"
        };
        self.0
            .http
            .post(format!("{}/api/services/{domain}/{service}", cfg.url))
            .bearer_auth(&cfg.token)
            .json(&json!({"entity_id": target.id}))
            .send()
            .await?
            .error_for_status()?;
        Ok(SkillOutput::text(l.tr(&format!("Listo: {service} en {}.", target.name), &format!("Done: {service} on {}.", target.name))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HomeAssistantConfig;
    use crate::skills::testutil::test_ctx_with;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn ha() -> (MockServer, HomeAssistant, tempfile::TempDir) {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/states"))
            .and(header("authorization", "Bearer tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"entity_id": "light.sala", "state": "off", "attributes": {"friendly_name": "Luz de la sala"}},
                {"entity_id": "light.cocina", "state": "on", "attributes": {"friendly_name": "Luz de la cocina"}},
                {"entity_id": "lock.entrada", "state": "locked", "attributes": {"friendly_name": "Cerradura de la puerta"}},
                {"entity_id": "sensor.temp", "state": "21", "attributes": {}}
            ])))
            .mount(&server)
            .await;
        let url = server.uri();
        let (ctx, _f, dir) = test_ctx_with(move |c| c.home_assistant = Some(HomeAssistantConfig { url, token: "tok".into() }));
        (server, HomeAssistant(ctx), dir)
    }

    #[tokio::test]
    async fn turns_on_a_light_by_friendly_name() {
        let (server, skill, _d) = ha().await;
        Mock::given(method("POST"))
            .and(path("/api/services/light/turn_on"))
            .and(body_json(json!({"entity_id": "light.sala"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        let out = skill.run(json!({"action": "turn_on", "entity": "la luz de la sala"}), &Call { lang: Lang::Es }).await.unwrap();
        assert!(out.text.contains("Luz de la sala"), "{}", out.text);
    }

    #[tokio::test]
    async fn ambiguous_and_unknown_names_are_reported() {
        let (_s, skill, _d) = ha().await;
        let call = Call { lang: Lang::Es };
        let amb = skill.run(json!({"action": "state", "entity": "luz"}), &call).await.unwrap_err().to_string();
        assert!(amb.contains("ambiguo") && amb.contains("sala") && amb.contains("cocina"), "{amb}");
        let none = skill.run(json!({"action": "state", "entity": "jacuzzi"}), &call).await.unwrap_err().to_string();
        assert!(none.contains("no encontré"));
        let st = skill.run(json!({"action": "state", "entity": "luz de la cocina"}), &call).await.unwrap();
        assert_eq!(st.text, "Luz de la cocina: on");
    }

    #[tokio::test]
    async fn locks_need_confirmation_and_map_to_the_right_service() {
        let (server, skill, _d) = ha().await;
        let args = json!({"action": "turn_on", "entity": "cerradura de la puerta"});
        assert_eq!(skill.risk(&args), Risk::Confirm);
        assert_eq!(skill.risk(&json!({"action": "turn_on", "entity": "luz de la sala"})), Risk::Safe);
        assert_eq!(skill.risk(&json!({"action": "state", "entity": "puerta"})), Risk::Safe);
        Mock::given(method("POST"))
            .and(path("/api/services/lock/unlock"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        skill.run(args, &Call { lang: Lang::Es }).await.unwrap();
    }

    #[tokio::test]
    async fn lists_only_controllable_devices_and_requires_config() {
        let (_s, skill, _d) = ha().await;
        let out = skill.run(json!({"action": "list", "domain": "light"}), &Call { lang: Lang::Es }).await.unwrap();
        assert!(out.text.contains("Luz de la sala (off)") && !out.text.contains("Cerradura"));
        let (ctx, _f, _d2) = test_ctx_with(|_| {});
        assert!(matches!(HomeAssistant(ctx).run(json!({"action": "list"}), &Call { lang: Lang::Es }).await, Err(SkillError::NotConfigured(_))));
    }
}
