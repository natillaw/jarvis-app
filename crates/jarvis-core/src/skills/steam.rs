use super::*;
use serde_json::json;

/// Pide una sugerencia a tu `steam-backlog-picker` local (endpoint /recommend).
pub struct SteamPick(pub Arc<SkillContext>);

#[async_trait]
impl Skill for SteamPick {
    fn name(&self) -> &str {
        "steam_pick"
    }
    fn description(&self) -> String {
        "Sugiere a qué jugar de la biblioteca de Steam del usuario (y su familia), con filtros opcionales.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "owner": {"type": "string", "enum": ["todos", "yo", "familia"]},
            "genre": {"type": "string"},
            "coop": {"type": "boolean"},
            "short": {"type": "boolean", "description": "Sesión corta"},
            "unplayed": {"type": "boolean"},
            "n": {"type": "integer", "minimum": 1, "maximum": 5}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let mut q: Vec<(&str, String)> = vec![];
        if let Some(o) = str_arg(&args, "owner") {
            q.push(("owner", o.into()));
        }
        if let Some(g) = str_arg(&args, "genre") {
            q.push(("genre", g.into()));
        }
        for flag in ["coop", "short", "unplayed"] {
            if args.get(flag).and_then(Value::as_bool) == Some(true) {
                q.push((flag, "1".into()));
            }
        }
        q.push(("n", args.get("n").and_then(Value::as_u64).unwrap_or(1).clamp(1, 5).to_string()));
        let url = format!("{}/recommend", self.0.config.steam_url.trim_end_matches('/'));
        let resp = self.0.http.get(url).query(&q).send().await.map_err(|_| {
            SkillError::Failed(
                call.lang.tr("no pude conectar con steam-backlog-picker (¿está abierto?)", "I couldn't reach steam-backlog-picker (is it running?)").into(),
            )
        })?;
        let v: Value = resp.error_for_status()?.json().await?;
        let speech = v["speech"].as_str().unwrap_or("").to_string();
        if speech.is_empty() {
            return Ok(SkillOutput::text(call.lang.tr("No encontré juegos con esos filtros.", "No games match those filters.")));
        }
        Ok(SkillOutput::with_data(speech, v["picks"].clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx_with;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn forwards_filters_and_speaks_the_recommendation() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/recommend"))
            .and(query_param("coop", "1"))
            .and(query_param("owner", "familia"))
            .and(query_param("n", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"matches": 3, "picks": [{"name": "Portal 2"}], "speech": "Te sugiero: Portal 2."})))
            .mount(&server)
            .await;
        let url = server.uri();
        let (ctx, _f, _d) = test_ctx_with(move |c| c.steam_url = url);
        let out = SteamPick(ctx).run(json!({"coop": true, "owner": "familia"}), &Call { lang: Lang::Es }).await.unwrap();
        assert_eq!(out.text, "Te sugiero: Portal 2.");
        assert_eq!(out.data.unwrap()[0]["name"], "Portal 2");
    }

    #[tokio::test]
    async fn a_closed_picker_gives_a_friendly_error() {
        let (ctx, _f, _d) = test_ctx_with(|c| c.steam_url = "http://127.0.0.1:1".into());
        let err = SteamPick(ctx).run(json!({}), &Call { lang: Lang::Es }).await.unwrap_err().to_string();
        assert!(err.contains("steam-backlog-picker"));
    }
}
