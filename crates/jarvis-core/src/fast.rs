//! Ruta rápida: órdenes obvias ("abre chrome", "sube el volumen") se resuelven sin llamar al LLM,
//! lo que ahorra cientos de milisegundos y funciona aunque no haya internet.

use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct FastIntent {
    pub skill: &'static str,
    pub args: Value,
}

fn intent(skill: &'static str, args: Value) -> Option<FastIntent> {
    Some(FastIntent { skill, args })
}

macro_rules! re {
    ($pat:expr) => {{
        static R: OnceLock<Regex> = OnceLock::new();
        R.get_or_init(|| Regex::new($pat).unwrap())
    }};
}

fn clean(text: &str) -> String {
    let t = text.trim().trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | '¿' | '¡' | '"')).trim();
    // Quita cortesías al principio ("jarvis, por favor abre chrome")
    re!(r"(?i)^(jarvis[,:]?\s+)?(por favor[,]?\s+|please[,]?\s+)?").replace(t, "").trim().to_string()
}

fn seconds_from(text: &str) -> Option<i64> {
    let c = re!(r"(?i)(\d+(?:[.,]\d+)?)\s*(segundos?|seg|seconds?|sec|minutos?|min|minutes?|horas?|hours?|hrs?)\b").captures(text)?;
    let n: f64 = c[1].replace(',', ".").parse().ok()?;
    let unit = c[2].to_lowercase();
    let mult = if unit.starts_with('s') {
        1.0
    } else if unit.starts_with('m') {
        60.0
    } else {
        3600.0
    };
    Some((n * mult).round() as i64).filter(|s| *s > 0)
}

pub fn parse(text: &str) -> Option<FastIntent> {
    let t = clean(text);
    if t.is_empty() {
        return None;
    }

    if re!(r"(?i)^(estoy fuera|me voy( de casa)?|modo fuera|i'?m leaving|i'?m heading out|away mode)$").is_match(&t) {
        return intent("away", json!({"mode": "away"}));
    }
    if re!(r"(?i)^(ya llegu[ée]|ya volv[ií]|estoy en casa|estoy de vuelta|i'?m (back|home))$").is_match(&t) {
        return intent("away", json!({"mode": "back"}));
    }
    if re!(r"(?i)^(cancela|cancelar|detén|deten|cancel|abort)\s+(el\s+|the\s+)?(apagado|reinicio|shutdown|restart)").is_match(&t) {
        return intent("power", json!({"action": "cancel"}));
    }
    if re!(r"(?i)^(apaga|apagar|shut\s*down|turn off)\s*(el\s+|the\s+)?(equipo|pc|computadora|ordenador|computer|laptop)?$").is_match(&t) {
        return intent("power", json!({"action": "shutdown"}));
    }
    if re!(r"(?i)^(reinicia|reiniciar|restart|reboot)\s*(el\s+|the\s+)?(equipo|pc|computadora|ordenador|computer|laptop)?$").is_match(&t) {
        return intent("power", json!({"action": "restart"}));
    }
    if re!(r"(?i)^(bloquea|bloquear|lock)\s*(el\s+|la\s+|the\s+|my\s+)?(equipo|pc|computadora|pantalla|computer|screen)?$").is_match(&t) {
        return intent("power", json!({"action": "lock"}));
    }
    if let Some(c) = re!(r"(?i)^(?:open|launch|start|abre|abrir|inicia|iniciar|ejecuta|ejecutar)\s+(.+)$").captures(&t) {
        return intent("open_app", json!({"app": c[1].trim()}));
    }
    if let Some(c) = re!(r"(?i)^(?:search(?: for)?|look up|busca|buscar|investiga|investigar)\s+(.+)$").captures(&t) {
        return intent("web_search", json!({"query": c[1].trim()}));
    }
    if re!(r"(?i)^(what(?:'s| is) the time|what time is it|qué hora es|que hora es|dime la hora|la hora)$").is_match(&t) {
        return intent("get_time", json!({"what": "time"}));
    }
    if re!(r"(?i)^(what(?:'s| is) (?:the )?date|what day is (?:it|today)|qué fecha es|que fecha es|qué día es hoy|que dia es hoy)$").is_match(&t) {
        return intent("get_time", json!({"what": "date"}));
    }
    if re!(r"(?i)^(sube|aumenta|incrementa)\s+(el\s+)?volumen|volume up|turn (it )?up|louder").is_match(&t) {
        return intent("volume", json!({"action": "up"}));
    }
    if re!(r"(?i)^(baja|disminuye|reduce)\b.*(volumen)|volume down|turn (it )?down|quieter").is_match(&t) {
        return intent("volume", json!({"action": "down"}));
    }
    if re!(r"(?i)^(silencia|mute|unmute|quita el sonido|pon en silencio)\b").is_match(&t) {
        return intent("volume", json!({"action": "mute"}));
    }
    if re!(r"(?i)\b(temporizador|timer|cuenta regresiva|countdown)\b").is_match(&t) {
        if re!(r"(?i)^(cancela|cancelar|borra|elimina|cancel|delete|clear)\b").is_match(&t) {
            return intent("timer", json!({"action": "cancel"}));
        }
        if re!(r"(?i)^(lista|listar|qué|que|cuáles|cuales|list|show|what)\b").is_match(&t) {
            return intent("timer", json!({"action": "list"}));
        }
        if let Some(secs) = seconds_from(&t) {
            return intent("timer", json!({"action": "set", "seconds": secs}));
        }
    }
    // Spotify: solo comandos cortos y claros; "pon música de X" lo resuelve el LLM.
    if re!(r"(?i)^(pausa|pausar|pause|detén la música|deten la musica|stop (the )?music)$").is_match(&t) {
        return intent("spotify", json!({"action": "pause"}));
    }
    if re!(r"(?i)^(siguiente|siguiente canción|siguiente cancion|next|next song|skip|salta|salta la canción)$").is_match(&t) {
        return intent("spotify", json!({"action": "next"}));
    }
    if re!(r"(?i)^(anterior|canción anterior|cancion anterior|previous|previous song|prev)$").is_match(&t) {
        return intent("spotify", json!({"action": "previous"}));
    }
    if re!(r"(?i)^(reanuda|reanudar|resume|continúa|continua)(\s+la\s+música|\s+la\s+musica|\s+music)?$").is_match(&t) {
        return intent("spotify", json!({"action": "play"}));
    }
    if re!(r"(?i)^(qué suena|que suena|qué canción es esta|que cancion es esta|what(?:'s| is) playing|what song is this)$").is_match(&t) {
        return intent("spotify", json!({"action": "current"}));
    }
    if let Some(c) = re!(r"(?i)^(?:play|reproduce|pon)\s+(.+)$").captures(&t) {
        let what = c[1].trim();
        // "pon una alarma/el timer/la tele" no es música
        if !re!(r"(?i)^(un|una|el|la)\s+(alarma|timer|temporizador|tele|televisión|televisor|luz)").is_match(what) {
            return intent("spotify", json!({"action": "play", "query": what}));
        }
    }
    if re!(r"(?i)^(cuánto|cuanto|cuánta|cuanta|how much)\b.*(cpu|ram|memoria|memory)|^(estado del sistema|system status|system stats|uso de cpu)$").is_match(&t)
    {
        return intent("system_stats", json!({}));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(t: &str) -> Option<(&'static str, Value)> {
        parse(t).map(|i| (i.skill, i.args))
    }

    #[test]
    fn open_and_search_in_both_languages_with_politeness() {
        assert_eq!(skill("Abre Chrome"), Some(("open_app", json!({"app": "Chrome"}))));
        assert_eq!(skill("Jarvis, por favor abre el bloc de notas."), Some(("open_app", json!({"app": "el bloc de notas"}))));
        assert_eq!(skill("launch discord"), Some(("open_app", json!({"app": "discord"}))));
        assert_eq!(skill("busca recetas de arepas"), Some(("web_search", json!({"query": "recetas de arepas"}))));
        assert_eq!(skill("search for rust tauri"), Some(("web_search", json!({"query": "rust tauri"}))));
    }

    #[test]
    fn time_date_volume_and_stats() {
        assert_eq!(skill("¿Qué hora es?"), Some(("get_time", json!({"what": "time"}))));
        assert_eq!(skill("what's the date"), Some(("get_time", json!({"what": "date"}))));
        assert_eq!(skill("sube el volumen"), Some(("volume", json!({"action": "up"}))));
        assert_eq!(skill("baja el volumen"), Some(("volume", json!({"action": "down"}))));
        assert_eq!(skill("volume down"), Some(("volume", json!({"action": "down"}))));
        assert_eq!(skill("silencia"), Some(("volume", json!({"action": "mute"}))));
        assert_eq!(skill("cuánta RAM estoy usando"), Some(("system_stats", json!({}))));
    }

    #[test]
    fn timers_parse_units() {
        assert_eq!(skill("pon un temporizador de 5 minutos"), Some(("timer", json!({"action": "set", "seconds": 300}))));
        assert_eq!(skill("estoy fuera"), Some(("away", json!({"mode": "away"}))));
        assert_eq!(skill("Jarvis, me voy de casa"), Some(("away", json!({"mode": "away"}))));
        assert_eq!(skill("ya llegué"), Some(("away", json!({"mode": "back"}))));
        assert_eq!(skill("I'm home"), Some(("away", json!({"mode": "back"}))));
        assert_eq!(skill("estoy fuera de casa buscando trabajo"), None, "frases largas las resuelve el LLM");
        assert_eq!(skill("set a timer for 90 seconds"), Some(("timer", json!({"action": "set", "seconds": 90}))));
        assert_eq!(skill("temporizador de 1.5 horas"), Some(("timer", json!({"action": "set", "seconds": 5400}))));
        assert_eq!(skill("cancela el temporizador"), Some(("timer", json!({"action": "cancel"}))));
        assert_eq!(skill("lista de temporizadores"), None, "plural no coincide con la palabra exacta: lo resuelve el LLM");
        assert_eq!(skill("temporizador"), None, "sin duración lo resuelve el LLM");
    }

    #[test]
    fn music_controls_but_not_ambiguous_requests() {
        assert_eq!(skill("pausa"), Some(("spotify", json!({"action": "pause"}))));
        assert_eq!(skill("siguiente"), Some(("spotify", json!({"action": "next"}))));
        assert_eq!(skill("qué suena"), Some(("spotify", json!({"action": "current"}))));
        assert_eq!(skill("pon Bohemian Rhapsody"), Some(("spotify", json!({"action": "play", "query": "Bohemian Rhapsody"}))));
        assert_eq!(skill("pon una alarma a las 7"), None);
        assert_eq!(skill("play some jazz"), Some(("spotify", json!({"action": "play", "query": "some jazz"}))));
    }

    #[test]
    fn power_commands_are_matched_so_the_confirmation_flow_applies() {
        assert_eq!(skill("apaga el equipo"), Some(("power", json!({"action": "shutdown"}))));
        assert_eq!(skill("reinicia la computadora"), None); // "la" no está en el patrón: va al LLM, que también pedirá confirmación
        assert_eq!(skill("reinicia el pc"), Some(("power", json!({"action": "restart"}))));
        assert_eq!(skill("cancela el apagado"), Some(("power", json!({"action": "cancel"}))));
        assert_eq!(skill("bloquea la pantalla"), Some(("power", json!({"action": "lock"}))));
    }

    #[test]
    fn conversation_and_questions_fall_through_to_the_llm() {
        for t in ["cuéntame un chiste", "¿cuál es la capital de Francia?", "abrir", "", "   ", "me gusta abrir regalos", "what do you think about rust"] {
            assert_eq!(skill(t), None, "{t:?}");
        }
    }
}
