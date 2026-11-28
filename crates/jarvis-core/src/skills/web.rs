use super::*;
use serde_json::json;

pub struct WebSearch(pub Arc<SkillContext>);

pub fn search_url(query: &str) -> String {
    reqwest::Url::parse_with_params("https://www.google.com/search", [("q", query)]).expect("URL fija válida").into()
}

#[async_trait]
impl Skill for WebSearch {
    fn name(&self) -> &str {
        "web_search"
    }
    fn description(&self) -> String {
        "Abre una búsqueda en Google en el navegador del usuario.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["query"], "properties": {"query": {"type": "string"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let q = require_str(&args, "query")?;
        self.0.platform.launcher.open_url(&search_url(q)).map_err(SkillError::Failed)?;
        Ok(SkillOutput::text(call.lang.tr(&format!("Buscando {q}."), &format!("Searching for {q}."))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx;

    #[tokio::test]
    async fn encodes_the_query_so_it_cannot_inject_parameters() {
        let (ctx, fake, _d) = test_ctx();
        WebSearch(ctx).run(json!({"query": "rust & tauri \"ñandú\"#x"}), &Call { lang: Lang::Es }).await.unwrap();
        let url = fake.launcher.urls.lock().unwrap()[0].clone();
        assert!(url.starts_with("https://www.google.com/search?q="));
        assert!(!url.contains(' ') && !url.contains('"') && !url.contains('#'));
        assert_eq!(url.matches('&').count(), 0);
    }
}
