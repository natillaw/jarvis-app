//! Detección de idioma (es/en) y textos bilingües.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Es,
    En,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::Es => "es",
            Lang::En => "en",
        }
    }

    /// Elige el texto según el idioma: `lang.tr("hola", "hello")`.
    pub fn tr<'a>(self, es: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::Es => es,
            Lang::En => en,
        }
    }

    /// Heurística rápida por palabras frecuentes. En empate gana el español.
    pub fn detect(text: &str) -> Lang {
        const ES: &[&str] = &[
            "el",
            "la",
            "los",
            "las",
            "que",
            "qué",
            "como",
            "cómo",
            "quiero",
            "puedes",
            "dime",
            "para",
            "con",
            "una",
            "un",
            "es",
            "mi",
            "me",
            "por",
            "del",
            "gracias",
            "hola",
            "tu",
            "tú",
            "abre",
            "pon",
            "busca",
            "cuál",
            "dónde",
            "hay",
            "está",
            "son",
            "hoy",
            "mañana",
            "recuérdame",
            "recuerda",
        ];
        const EN: &[&str] = &[
            "the", "what", "how", "i", "you", "can", "please", "tell", "my", "for", "with", "is", "thanks", "hello", "your", "open", "play", "set", "remind",
            "where", "today", "tomorrow", "are", "do", "does",
        ];
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric() && c != '\'').collect();
        let es = words.iter().filter(|w| ES.contains(w)).count();
        let en = words.iter().filter(|w| EN.contains(w)).count();
        if en > es {
            Lang::En
        } else {
            Lang::Es
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_spanish_and_english() {
        assert_eq!(Lang::detect("hola, qué hora es"), Lang::Es);
        assert_eq!(Lang::detect("what is the weather today"), Lang::En);
        assert_eq!(Lang::detect("please open chrome"), Lang::En);
    }

    #[test]
    fn ties_default_to_spanish() {
        assert_eq!(Lang::detect("jarvis"), Lang::Es);
        assert_eq!(Lang::En.tr("a", "b"), "b");
    }
}
