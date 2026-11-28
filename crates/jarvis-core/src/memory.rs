//! Memoria a largo plazo (hechos y notas) con búsqueda por relevancia BM25.
//!
//! No es búsqueda semántica con embeddings: encuentra por palabras (sin acentos, sin palabras vacías),
//! que para notas personales cortas funciona muy bien y no necesita ningún servicio externo.

use crate::store::JsonStore;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Fact,
    Note,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub kind: Kind,
    /// Clave del hecho (por ejemplo "color favorito"); vacía en las notas.
    pub key: Option<String>,
    pub text: String,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    next_id: u64,
    entries: Vec<Entry>,
}

pub struct MemoryStore {
    store: JsonStore<Data>,
}

const STOPWORDS: &[&str] = &[
    "el", "la", "los", "las", "un", "una", "unos", "unas", "de", "del", "al", "y", "o", "u", "a", "en", "es", "son", "que", "qué", "mi", "mis", "tu", "tus",
    "su", "sus", "se", "me", "te", "lo", "le", "por", "para", "con", "sin", "the", "a", "an", "of", "to", "is", "are", "my", "your", "and", "or", "in", "on",
    "for", "with", "what", "was", "cual", "cuál", "como", "cómo", "esta", "este", "eso", "esto", "hay", "ser", "fue", "era",
];

fn fold_accents(c: char) -> char {
    match c {
        'á' | 'à' | 'ä' | 'â' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        other => other,
    }
}

/// Minúsculas, sin acentos, sin palabras vacías y con un recorte mínimo de plurales.
pub fn tokenize(text: &str) -> Vec<String> {
    let lowered: String = text.to_lowercase().chars().map(fold_accents).collect();
    lowered.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).filter(|w| !STOPWORDS.iter().any(|s| fold_accents_str(s) == *w)).map(stem).collect()
}

/// Recorte mínimo de plurales: "reuniones" → "reunion", "favoritas" → "favorita".
fn stem(w: &str) -> String {
    if w.len() > 4 && w.ends_with("es") {
        w[..w.len() - 2].to_string()
    } else if w.len() > 3 && w.ends_with('s') {
        w[..w.len() - 1].to_string()
    } else {
        w.to_string()
    }
}

fn fold_accents_str(s: &str) -> String {
    s.chars().map(fold_accents).collect()
}

/// BM25 sobre un conjunto de documentos ya tokenizados. Devuelve (índice, puntaje) ordenados de mayor a menor.
pub fn bm25(query: &[String], docs: &[Vec<String>]) -> Vec<(usize, f32)> {
    const K1: f32 = 1.5;
    const B: f32 = 0.75;
    if docs.is_empty() || query.is_empty() {
        return vec![];
    }
    let n = docs.len() as f32;
    let avg_len = docs.iter().map(|d| d.len()).sum::<usize>() as f32 / n;
    let mut df: HashMap<&str, usize> = HashMap::new();
    for doc in docs {
        let mut seen: Vec<&str> = doc.iter().map(String::as_str).collect();
        seen.sort_unstable();
        seen.dedup();
        for t in seen {
            *df.entry(t).or_default() += 1;
        }
    }
    let mut scored: Vec<(usize, f32)> = docs
        .iter()
        .enumerate()
        .map(|(i, doc)| {
            let len = doc.len() as f32;
            let score: f32 = query
                .iter()
                .map(|q| {
                    let tf = doc.iter().filter(|t| *t == q).count() as f32;
                    if tf == 0.0 {
                        return 0.0;
                    }
                    let d = *df.get(q.as_str()).unwrap_or(&0) as f32;
                    let idf = (1.0 + (n - d + 0.5) / (d + 0.5)).ln();
                    idf * (tf * (K1 + 1.0)) / (tf + K1 * (1.0 - B + B * len / avg_len.max(1.0)))
                })
                .sum();
            (i, score)
        })
        .filter(|(_, s)| *s > 0.0)
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    scored
}

/// ¿Parece información secreta que no se debe guardar?
pub fn is_sensitive(text: &str) -> bool {
    let t = text.to_lowercase();
    ["password", "contraseña", "contrasena", "passcode", "api key", "api_key", "apikey", "secret", "secreto", "token", "tarjeta", "credit card", "cvv", "pin "]
        .iter()
        .any(|w| t.contains(w))
}

/// Extrae "clave: valor" de frases como "mi color favorito es azul" o "recuerda que X es Y".
pub fn extract_fact(text: &str) -> Option<(String, String)> {
    let clean = text.trim().trim_end_matches(['.', '!', '?']).trim();
    if clean.is_empty() || is_sensitive(clean) {
        return None;
    }
    let patterns = [
        r"(?i)^(?:recuerda|recuérdame|acuérdate|remember)(?: que| that)?\s+(?:mi\s+|my\s+)?(.+?)\s+(?:es|son|=|is|are|:)\s+(.+)$",
        r"(?i)^(?:mi|my)\s+(.+?)\s+(?:es|son|is|are)\s+(.+)$",
    ];
    for p in patterns {
        let re = regex::Regex::new(p).unwrap();
        if let Some(c) = re.captures(clean) {
            let (k, v) = (c[1].trim().to_string(), c[2].trim().to_string());
            if !k.is_empty() && !v.is_empty() && k.len() <= 120 && v.len() <= 500 {
                return Some((k, v));
            }
        }
    }
    None
}

impl MemoryStore {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Ok(Self { store: JsonStore::open(path)? })
    }

    /// Guarda un hecho (si ya existe esa clave lo actualiza) o una nota.
    pub fn add(&self, kind: Kind, key: Option<String>, text: &str) -> std::io::Result<Entry> {
        let now = Utc::now();
        let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        self.store.update(|d| {
            if kind == Kind::Fact {
                if let Some(k) = &key {
                    let norm = k.to_lowercase();
                    if let Some(e) = d.entries.iter_mut().find(|e| e.kind == Kind::Fact && e.key.as_deref().map(str::to_lowercase) == Some(norm.clone())) {
                        e.text = text.to_string();
                        e.updated = now;
                        return e.clone();
                    }
                }
            }
            d.next_id += 1;
            let entry = Entry { id: d.next_id, kind, key, text: text.to_string(), created: now, updated: now };
            d.entries.push(entry.clone());
            entry
        })
    }

    pub fn search(&self, query: &str, limit: usize, kind: Option<Kind>) -> Vec<(Entry, f32)> {
        self.store.read(|d| {
            let candidates: Vec<&Entry> = d.entries.iter().filter(|e| kind.is_none_or(|k| e.kind == k)).collect();
            let docs: Vec<Vec<String>> = candidates.iter().map(|e| tokenize(&format!("{} {}", e.key.as_deref().unwrap_or(""), e.text))).collect();
            bm25(&tokenize(query), &docs).into_iter().take(limit).map(|(i, s)| (candidates[i].clone(), s)).collect()
        })
    }

    pub fn list(&self, kind: Option<Kind>, limit: usize) -> Vec<Entry> {
        self.store.read(|d| {
            let mut v: Vec<Entry> = d.entries.iter().filter(|e| kind.is_none_or(|k| e.kind == k)).cloned().collect();
            v.sort_by_key(|e| std::cmp::Reverse(e.updated));
            v.truncate(limit);
            v
        })
    }

    /// Borra por id o por clave exacta. Devuelve cuántas entradas se borraron.
    pub fn forget(&self, id: Option<u64>, key: Option<&str>) -> std::io::Result<usize> {
        self.store.update(|d| {
            let before = d.entries.len();
            d.entries.retain(|e| {
                let by_id = id == Some(e.id);
                let by_key = key.is_some_and(|k| e.key.as_deref().is_some_and(|ek| ek.eq_ignore_ascii_case(k)));
                !(by_id || by_key)
            });
            before - d.entries.len()
        })
    }

    /// Texto con las memorias más relevantes para una consulta, listo para el prompt.
    pub fn context_for(&self, query: &str, limit: usize) -> String {
        self.search(query, limit, None)
            .into_iter()
            .map(|(e, _)| match &e.key {
                Some(k) => format!("- {}: {}", k, e.text),
                None => format!("- {}", e.text),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, MemoryStore) {
        let dir = tempfile::tempdir().unwrap();
        let m = MemoryStore::open(dir.path().join("memory.json")).unwrap();
        (dir, m)
    }

    #[test]
    fn tokenizer_folds_accents_and_drops_stopwords() {
        assert_eq!(tokenize("¿Cuál es mi canción favorita?"), vec!["cancion", "favorita"]);
        assert_eq!(tokenize("Las reuniones"), vec!["reunion"]);
        assert_eq!(tokenize("la reunión"), vec!["reunion"]);
    }

    #[test]
    fn bm25_ranks_the_relevant_document_first() {
        let (_d, m) = store();
        m.add(Kind::Note, None, "Comprar leche y pan en el supermercado").unwrap();
        m.add(Kind::Note, None, "La reunión con Ana es el jueves a las 3pm").unwrap();
        m.add(Kind::Note, None, "Cambiar el aceite del coche").unwrap();
        let hits = m.search("¿cuándo es la reunión con Ana?", 3, None);
        assert_eq!(hits[0].0.text, "La reunión con Ana es el jueves a las 3pm");
        assert!(m.search("xyzzy", 3, None).is_empty());
    }

    #[test]
    fn facts_with_the_same_key_are_updated_not_duplicated() {
        let (_d, m) = store();
        m.add(Kind::Fact, Some("color favorito".into()), "azul").unwrap();
        let e = m.add(Kind::Fact, Some("Color Favorito".into()), "verde").unwrap();
        assert_eq!(m.list(Some(Kind::Fact), 10).len(), 1);
        assert_eq!(e.text, "verde");
        assert_eq!(m.context_for("color", 3), "- color favorito: verde");
    }

    #[test]
    fn forget_by_id_and_key() {
        let (_d, m) = store();
        let a = m.add(Kind::Note, None, "nota uno").unwrap();
        m.add(Kind::Fact, Some("perro".into()), "Toby").unwrap();
        assert_eq!(m.forget(Some(a.id), None).unwrap(), 1);
        assert_eq!(m.forget(None, Some("PERRO")).unwrap(), 1);
        assert_eq!(m.forget(Some(99), None).unwrap(), 0);
    }

    #[test]
    fn extracts_facts_in_both_languages_and_skips_secrets() {
        assert_eq!(extract_fact("Mi color favorito es el azul."), Some(("color favorito".into(), "el azul".into())));
        assert_eq!(extract_fact("recuerda que mi perro se llama es Toby"), Some(("perro se llama".into(), "Toby".into())));
        assert_eq!(extract_fact("my favorite food is pizza"), Some(("favorite food".into(), "pizza".into())));
        assert_eq!(extract_fact("mi contraseña es 1234"), None);
        assert_eq!(extract_fact("hola qué tal"), None);
    }

    #[test]
    fn survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.json");
        MemoryStore::open(&p).unwrap().add(Kind::Note, None, "persistente").unwrap();
        assert_eq!(MemoryStore::open(&p).unwrap().list(None, 5).len(), 1);
    }
}
