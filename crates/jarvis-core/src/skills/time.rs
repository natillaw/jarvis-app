use super::*;
use chrono::{Datelike, Local, Timelike, Weekday};
use serde_json::json;

pub struct GetTime;

fn weekday_name(d: Weekday, lang: Lang) -> &'static str {
    let (es, en) = match d {
        Weekday::Mon => ("lunes", "Monday"),
        Weekday::Tue => ("martes", "Tuesday"),
        Weekday::Wed => ("miércoles", "Wednesday"),
        Weekday::Thu => ("jueves", "Thursday"),
        Weekday::Fri => ("viernes", "Friday"),
        Weekday::Sat => ("sábado", "Saturday"),
        Weekday::Sun => ("domingo", "Sunday"),
    };
    lang.tr(es, en)
}

pub fn month_name(m: u32, lang: Lang) -> &'static str {
    const ES: [&str; 12] = ["enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"];
    const EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let i = (m as usize).saturating_sub(1).min(11);
    lang.tr(ES[i], EN[i])
}

/// "martes 2 de diciembre de 2026" / "Tuesday, December 2, 2026"
pub fn format_date(now: chrono::DateTime<Local>, lang: Lang) -> String {
    match lang {
        Lang::Es => format!("{} {} de {} de {}", weekday_name(now.weekday(), lang), now.day(), month_name(now.month(), lang), now.year()),
        Lang::En => format!("{}, {} {}, {}", weekday_name(now.weekday(), lang), month_name(now.month(), lang), now.day(), now.year()),
    }
}

pub fn format_time(now: chrono::DateTime<Local>, lang: Lang) -> String {
    match lang {
        Lang::Es => format!("{:02}:{:02}", now.hour(), now.minute()),
        Lang::En => {
            let (h12, ampm) = match now.hour() {
                0 => (12, "AM"),
                h @ 1..=11 => (h, "AM"),
                12 => (12, "PM"),
                h => (h - 12, "PM"),
            };
            format!("{}:{:02} {}", h12, now.minute(), ampm)
        }
    }
}

#[async_trait]
impl Skill for GetTime {
    fn name(&self) -> &str {
        "get_time"
    }
    fn description(&self) -> String {
        "Devuelve la hora y la fecha actuales del usuario.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "what": {"type": "string", "enum": ["time", "date", "both"], "description": "Qué se pide (por defecto both)"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let now = Local::now();
        let (t, d) = (format_time(now, call.lang), format_date(now, call.lang));
        let text = match str_arg(&args, "what") {
            Some("time") => call.lang.tr(&format!("Son las {t}."), &format!("It's {t}.")).to_string(),
            Some("date") => call.lang.tr(&format!("Hoy es {d}."), &format!("Today is {d}.")).to_string(),
            _ => call.lang.tr(&format!("Son las {t} del {d}."), &format!("It's {t} on {d}.")).to_string(),
        };
        Ok(SkillOutput::text(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn formats_in_both_languages() {
        let t = Local.with_ymd_and_hms(2026, 12, 2, 15, 5, 0).unwrap();
        assert_eq!(format_date(t, Lang::Es), "miércoles 2 de diciembre de 2026");
        assert_eq!(format_date(t, Lang::En), "Wednesday, December 2, 2026");
        assert_eq!(format_time(t, Lang::Es), "15:05");
        assert_eq!(format_time(t, Lang::En), "3:05 PM");
        let midnight = Local.with_ymd_and_hms(2026, 1, 1, 0, 7, 0).unwrap();
        assert_eq!(format_time(midnight, Lang::En), "12:07 AM");
    }

    #[tokio::test]
    async fn answers_without_a_context() {
        let out = GetTime.run(serde_json::json!({"what": "time"}), &Call { lang: Lang::Es }).await.unwrap();
        assert!(out.text.starts_with("Son las "));
    }
}
