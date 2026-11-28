use super::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

pub struct FindFiles(pub Arc<SkillContext>);

const SKIP_DIRS: &[&str] = &["node_modules", "target", ".git", "__pycache__", "$RECYCLE.BIN", "AppData", ".cache", ".godot"];

struct Hit {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

/// Minúsculas sin acentos, conservando todas las letras (a diferencia de `memory::tokenize`, que quita palabras vacías).
fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' => 'a',
            'é' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'ï' => 'i',
            'ó' | 'ò' | 'ö' => 'o',
            'ú' | 'ù' | 'ü' => 'u',
            c => c,
        })
        .collect()
}

pub fn search(roots: &[PathBuf], query: &str, dirs: bool, extension: Option<&str>, max_age_days: Option<u64>) -> Vec<(PathBuf, u64, SystemTime)> {
    let terms: Vec<String> = query.split_whitespace().map(fold).collect();
    let ext = extension.map(|e| e.trim_start_matches('.').to_lowercase());
    let cutoff = max_age_days.map(|d| SystemTime::now() - std::time::Duration::from_secs(d * 86_400));
    let mut hits: Vec<Hit> = vec![];
    for root in roots {
        let walker = WalkDir::new(root).max_depth(8).into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            e.depth() == 0 || !(name.starts_with('.') || SKIP_DIRS.contains(&name.as_ref()))
        });
        for entry in walker.filter_map(Result::ok) {
            if entry.depth() == 0 || entry.file_type().is_dir() != dirs {
                continue;
            }
            let name = fold(&entry.file_name().to_string_lossy());
            if !terms.iter().all(|t| name.contains(t.as_str())) {
                continue;
            }
            if let Some(e) = &ext {
                if Path::new(&name).extension().and_then(|x| x.to_str()) != Some(e.as_str()) {
                    continue;
                }
            }
            let Ok(meta) = entry.metadata() else { continue };
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if cutoff.is_some_and(|c| modified < c) {
                continue;
            }
            hits.push(Hit { path: entry.path().to_path_buf(), size: meta.len(), modified });
            if hits.len() >= 2000 {
                break;
            }
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.modified));
    hits.into_iter().map(|h| (h.path, h.size, h.modified)).collect()
}

fn human_size(b: u64) -> String {
    match b {
        0..=1023 => format!("{b} B"),
        1024..=1_048_575 => format!("{:.0} KB", b as f64 / 1024.0),
        _ => format!("{:.1} MB", b as f64 / 1_048_576.0),
    }
}

#[async_trait]
impl Skill for FindFiles {
    fn name(&self) -> &str {
        "find_files"
    }
    fn description(&self) -> String {
        "Busca archivos o carpetas por nombre en Documentos, Escritorio y Descargas (o las carpetas configuradas). \
         Los más recientes primero."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["query"], "properties": {
            "query": {"type": "string", "description": "Palabras del nombre (todas deben aparecer)"},
            "folders": {"type": "boolean", "description": "Buscar carpetas en vez de archivos"},
            "extension": {"type": "string", "description": "Por ejemplo pdf"},
            "modified_within_days": {"type": "integer"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 20}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let query = require_str(&args, "query")?.to_string();
        let roots: Vec<PathBuf> = self.0.config.file_roots.iter().filter(|r| r.is_dir()).cloned().collect();
        if roots.is_empty() {
            return Err(SkillError::NotConfigured("JARVIS_FILE_ROOTS (ninguna carpeta existe)"));
        }
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(8).clamp(1, 20) as usize;
        let dirs = args.get("folders").and_then(Value::as_bool).unwrap_or(false);
        let ext = str_arg(&args, "extension").map(str::to_string);
        let age = args.get("modified_within_days").and_then(Value::as_u64);

        let hits =
            tokio::task::spawn_blocking(move || search(&roots, &query, dirs, ext.as_deref(), age)).await.map_err(|e| SkillError::Failed(e.to_string()))?;
        let l = call.lang;
        if hits.is_empty() {
            return Ok(SkillOutput::text(l.tr("No encontré nada con ese nombre.", "I found nothing with that name.")));
        }
        let total = hits.len();
        let lines: Vec<String> = hits
            .iter()
            .take(limit)
            .map(|(p, size, _)| if dirs { p.display().to_string() } else { format!("{} ({})", p.display(), human_size(*size)) })
            .collect();
        let head = l.tr(&format!("Encontré {total}. "), &format!("Found {total}. ")).to_string();
        Ok(SkillOutput::with_data(
            format!("{head}{}", lines.join("; ")),
            json!(hits.iter().take(limit).map(|(p, _, _)| p.display().to_string()).collect::<Vec<_>>()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx_with;
    use std::fs;

    fn tree() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("Docs/Facturas")).unwrap();
        fs::create_dir_all(d.path().join("node_modules/x")).unwrap();
        fs::create_dir_all(d.path().join(".secret")).unwrap();
        fs::write(d.path().join("Docs/Factura enero.pdf"), "a").unwrap();
        fs::write(d.path().join("Docs/Facturas/factura marzo.PDF"), "bb").unwrap();
        fs::write(d.path().join("Docs/notas.txt"), "c").unwrap();
        fs::write(d.path().join("node_modules/x/factura.pdf"), "ignorar").unwrap();
        fs::write(d.path().join(".secret/factura.pdf"), "ignorar").unwrap();
        d
    }

    #[test]
    fn finds_by_name_ignoring_case_accents_and_skipped_dirs() {
        let d = tree();
        let hits = search(&[d.path().to_path_buf()], "FACTURA", false, None, None);
        let names: Vec<String> = hits.iter().map(|h| h.0.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.contains(&"Factura enero.pdf".to_string()));
        let only_pdf_march = search(&[d.path().to_path_buf()], "factura marzo", false, Some("pdf"), None);
        assert_eq!(only_pdf_march.len(), 1);
        let folders = search(&[d.path().to_path_buf()], "facturas", true, None, None);
        assert_eq!(folders.len(), 1);
        assert!(search(&[d.path().to_path_buf()], "noexiste", false, None, None).is_empty());
    }

    #[tokio::test]
    async fn the_skill_only_searches_configured_roots() {
        let d = tree();
        let root = d.path().to_path_buf();
        let (ctx, _f, _t) = test_ctx_with(move |c| c.file_roots = vec![root]);
        let out = FindFiles(ctx).run(json!({"query": "notas"}), &Call { lang: Lang::Es }).await.unwrap();
        assert!(out.text.starts_with("Encontré 1."), "{}", out.text);

        let (ctx2, _f, _t) = test_ctx_with(|c| c.file_roots = vec![PathBuf::from("/no/existe")]);
        assert!(matches!(FindFiles(ctx2).run(json!({"query": "x"}), &Call { lang: Lang::Es }).await, Err(SkillError::NotConfigured(_))));
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(10), "10 B");
        assert_eq!(human_size(2048), "2 KB");
        assert_eq!(human_size(5 * 1_048_576), "5.0 MB");
        assert_eq!(fold("ÁÉÍ Ñ"), "aei ñ");
    }
}
