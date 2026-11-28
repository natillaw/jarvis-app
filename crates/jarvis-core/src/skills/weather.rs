use super::*;
use crate::config::Location;
use serde_json::json;

pub struct Weather(pub Arc<SkillContext>);

/// Código WMO de Open-Meteo → descripción.
pub fn describe_code(code: i64, lang: Lang) -> &'static str {
    let (es, en) = match code {
        0 => ("despejado", "clear"),
        1 | 2 => ("parcialmente nublado", "partly cloudy"),
        3 => ("nublado", "overcast"),
        45 | 48 => ("niebla", "fog"),
        51..=57 => ("llovizna", "drizzle"),
        61..=67 => ("lluvia", "rain"),
        71..=77 => ("nieve", "snow"),
        80..=82 => ("chubascos", "showers"),
        85 | 86 => ("chubascos de nieve", "snow showers"),
        95..=99 => ("tormenta", "thunderstorm"),
        _ => ("tiempo variable", "mixed weather"),
    };
    lang.tr(es, en)
}

pub async fn geocode(ctx: &SkillContext, city: &str) -> Result<Location, SkillError> {
    let url = format!("{}/search", ctx.config.open_meteo_geo_url);
    let v: Value = ctx.http.get(url).query(&[("name", city), ("count", "1"), ("language", "es")]).send().await?.error_for_status()?.json().await?;
    let r = v.pointer("/results/0").ok_or_else(|| SkillError::Failed(format!("no encontré la ciudad «{city}»")))?;
    Ok(Location {
        lat: r["latitude"].as_f64().ok_or_else(|| SkillError::Failed("respuesta de geocodificación inválida".into()))?,
        lon: r["longitude"].as_f64().ok_or_else(|| SkillError::Failed("respuesta de geocodificación inválida".into()))?,
        name: r["name"].as_str().unwrap_or(city).to_string(),
    })
}

/// Resumen del clima actual y de los próximos `days` días.
pub async fn forecast_text(ctx: &SkillContext, loc: &Location, days: u8, lang: Lang) -> Result<String, SkillError> {
    let url = format!("{}/forecast", ctx.config.open_meteo_url);
    let v: Value = ctx
        .http
        .get(url)
        .query(&[
            ("latitude", loc.lat.to_string()),
            ("longitude", loc.lon.to_string()),
            ("current", "temperature_2m,weather_code,wind_speed_10m".into()),
            ("daily", "temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code".into()),
            ("timezone", "auto".into()),
            ("forecast_days", days.to_string()),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let temp = v.pointer("/current/temperature_2m").and_then(Value::as_f64).ok_or_else(|| SkillError::Failed("respuesta del clima inválida".into()))?;
    let code = v.pointer("/current/weather_code").and_then(Value::as_i64).unwrap_or(-1);
    let wind = v.pointer("/current/wind_speed_10m").and_then(Value::as_f64).unwrap_or(0.0);
    let mut text = lang
        .tr(
            &format!("En {} hay {:.0} °C, {}, viento a {:.0} km/h.", loc.name, temp, describe_code(code, lang), wind),
            &format!("In {} it's {:.0}°C, {}, wind {:.0} km/h.", loc.name, temp, describe_code(code, lang), wind),
        )
        .to_string();
    let get = |k: &str, i: usize| v.pointer(&format!("/daily/{k}/{i}")).and_then(Value::as_f64);
    let n = v.pointer("/daily/time").and_then(Value::as_array).map_or(0, Vec::len);
    for i in 0..n {
        let (Some(max), Some(min)) = (get("temperature_2m_max", i), get("temperature_2m_min", i)) else { continue };
        let rain = get("precipitation_probability_max", i).unwrap_or(0.0);
        let dcode = v.pointer(&format!("/daily/weather_code/{i}")).and_then(Value::as_i64).unwrap_or(-1);
        let label = match i {
            0 => lang.tr("Hoy", "Today").to_string(),
            1 => lang.tr("Mañana", "Tomorrow").to_string(),
            _ => v.pointer(&format!("/daily/time/{i}")).and_then(Value::as_str).unwrap_or("").to_string(),
        };
        text.push_str(lang.tr(
            &format!(" {label}: {min:.0}-{max:.0} °C, {}, {rain:.0} % de lluvia.", describe_code(dcode, lang)),
            &format!(" {label}: {min:.0}-{max:.0}°C, {}, {rain:.0}% rain.", describe_code(dcode, lang)),
        ));
    }
    Ok(text)
}

#[async_trait]
impl Skill for Weather {
    fn name(&self) -> &str {
        "weather"
    }
    fn description(&self) -> String {
        "Clima actual y pronóstico de hasta 5 días. Sin 'city' usa la ubicación configurada del usuario.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "city": {"type": "string"},
            "days": {"type": "integer", "minimum": 1, "maximum": 5, "description": "Días de pronóstico (por defecto 2)"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let loc = match str_arg(&args, "city") {
            Some(city) => geocode(&self.0, city).await?,
            None => self.0.config.location.clone().ok_or(SkillError::NotConfigured("JARVIS_LAT / JARVIS_LON (o indica una ciudad)"))?,
        };
        let days = args.get("days").and_then(Value::as_u64).unwrap_or(2).clamp(1, 5) as u8;
        Ok(SkillOutput::text(forecast_text(&self.0, &loc, days, call.lang).await?))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx_with;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    pub async fn mock_weather() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .and(query_param("name", "Lima"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [{"name": "Lima", "latitude": -12.04, "longitude": -77.04}]})))
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/search")).respond_with(ResponseTemplate::new(200).set_body_json(json!({}))).mount(&server).await;
        Mock::given(method("GET"))
            .and(path("/forecast"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "current": {"temperature_2m": 21.4, "weather_code": 2, "wind_speed_10m": 11.0},
                "daily": {"time": ["2026-12-02", "2026-12-03"], "temperature_2m_max": [24.0, 25.0], "temperature_2m_min": [18.0, 19.0],
                          "precipitation_probability_max": [10, 60], "weather_code": [1, 61]}})))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn forecast_for_a_named_city() {
        let server = mock_weather().await;
        let uri = server.uri();
        let (ctx, _f, _d) = test_ctx_with(move |c| {
            c.open_meteo_url = uri.clone();
            c.open_meteo_geo_url = uri;
        });
        let out = Weather(ctx).run(json!({"city": "Lima"}), &Call { lang: Lang::Es }).await.unwrap();
        assert!(out.text.starts_with("En Lima hay 21 °C, parcialmente nublado"), "{}", out.text);
        assert!(out.text.contains("Mañana: 19-25 °C, lluvia, 60 % de lluvia"), "{}", out.text);
    }

    #[tokio::test]
    async fn uses_the_configured_location_and_reports_missing_ones() {
        let server = mock_weather().await;
        let uri = server.uri();
        let (ctx, _f, _d) = test_ctx_with(move |c| {
            c.open_meteo_url = uri;
            c.location = Some(Location { lat: 1.0, lon: 2.0, name: "Casa".into() });
        });
        let out = Weather(ctx).run(json!({"days": 1}), &Call { lang: Lang::En }).await.unwrap();
        assert!(out.text.starts_with("In Casa it's 21°C, partly cloudy"), "{}", out.text);

        let (ctx2, _f, _d) = test_ctx_with(|_| {});
        assert!(matches!(Weather(ctx2).run(json!({}), &Call { lang: Lang::Es }).await, Err(SkillError::NotConfigured(_))));
    }

    #[tokio::test]
    async fn unknown_city_is_a_clear_error() {
        let server = mock_weather().await;
        let uri = server.uri();
        let (ctx, _f, _d) = test_ctx_with(move |c| c.open_meteo_geo_url = uri);
        let err = Weather(ctx).run(json!({"city": "Atlantis"}), &Call { lang: Lang::Es }).await.unwrap_err();
        assert!(err.to_string().contains("Atlantis"));
    }

    #[test]
    fn weather_codes() {
        assert_eq!(describe_code(0, Lang::Es), "despejado");
        assert_eq!(describe_code(95, Lang::En), "thunderstorm");
        assert_eq!(describe_code(1234, Lang::En), "mixed weather");
    }
}
