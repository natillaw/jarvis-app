use super::*;
use crate::llm::{ChatMessage, ChatOptions};
use base64::Engine;
use serde_json::json;

/// Captura la pantalla y le pregunta a un modelo con visión ("¿qué error es este?").
pub struct LookAtScreen(pub Arc<SkillContext>);

#[async_trait]
impl Skill for LookAtScreen {
    fn name(&self) -> &str {
        "look_at_screen"
    }
    fn description(&self) -> String {
        "Mira la pantalla del usuario y responde una pregunta sobre lo que se ve (errores, textos, qué app es...).".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"question": {"type": "string", "description": "Qué quiere saber (por defecto: describe qué hay en pantalla)"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let vision = self.0.vision.as_ref().ok_or(SkillError::NotConfigured("un modelo con visión (GROQ_API_KEY o GEMINI_API_KEY)"))?;
        let png = self.0.platform.screen.capture_png().map_err(SkillError::Failed)?;
        let img = base64::engine::general_purpose::STANDARD.encode(png);
        let question = str_arg(&args, "question").unwrap_or("Describe brevemente qué se ve en la pantalla.");
        let lang_hint = call.lang.tr("Responde en español, breve, sin markdown.", "Answer in English, briefly, no markdown.");
        let msgs = vec![
            ChatMessage::system(format!("Eres un asistente que analiza capturas de pantalla. {lang_hint}")),
            ChatMessage::user_with_images(question, vec![img]),
        ];
        let _t = self.0.metrics.timer("vision");
        let c = vision.complete(&msgs, &[], &ChatOptions { max_tokens: 400 }).await.map_err(|e| SkillError::Failed(e.to_string()))?;
        Ok(SkillOutput::text(c.text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::OpenAiCompatible;
    use crate::skills::testutil::test_ctx;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn sends_the_screenshot_to_the_vision_model() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": {"content": "Es un error de compilación."}}]})))
            .mount(&server)
            .await;
        let (ctx, _f, _d) = test_ctx();
        let mut inner = Arc::try_unwrap(ctx).ok().unwrap();
        inner.vision = Some(Arc::new(OpenAiCompatible::groq(&server.uri(), "k", "vision-model")));
        let skill = LookAtScreen(Arc::new(inner));
        let out = skill.run(json!({"question": "¿qué error es?"}), &Call { lang: Lang::Es }).await.unwrap();
        assert_eq!(out.text, "Es un error de compilación.");

        let body: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
        assert_eq!(body["model"], "vision-model");
        let url = body["messages"][1]["content"][1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,iVBORw")); // "\x89PNG" en base64
    }

    #[tokio::test]
    async fn without_a_vision_model_it_says_so() {
        let (ctx, _f, _d) = test_ctx();
        assert!(matches!(LookAtScreen(ctx).run(json!({}), &Call { lang: Lang::Es }).await, Err(SkillError::NotConfigured(_))));
    }
}
