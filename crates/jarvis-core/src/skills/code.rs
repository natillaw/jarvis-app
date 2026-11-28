use super::*;
use crate::memory::{bm25, tokenize};
use serde_json::json;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Modo programador: reúne los fragmentos del repositorio más relevantes para una pregunta,
/// para que el LLM responda con el código real delante.
pub struct RepoContext(pub Arc<SkillContext>);

const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".venv", "__pycache__", ".godot", "vendor", ".next"];
const EXTENSIONS: &[&str] = &[
    "rs", "py", "js", "ts", "tsx", "jsx", "go", "java", "kt", "c", "h", "cpp", "hpp", "cs", "gd", "md", "toml", "json", "yml", "yaml", "html", "css", "sql",
    "sh", "ps1",
];
const CHUNK_LINES: usize = 40;
const MAX_FILE_BYTES: u64 = 200_000;
const MAX_OUTPUT_CHARS: usize = 4000;

struct Chunk {
    file: String,
    start: usize,
    text: String,
}

/// Resuelve la carpeta pedida y exige que esté dentro de una raíz permitida.
pub fn resolve_root(roots: &[PathBuf], requested: Option<&str>) -> Result<PathBuf, SkillError> {
    if roots.is_empty() {
        return Err(SkillError::NotConfigured("JARVIS_DEV_ROOTS (carpetas de código permitidas)"));
    }
    let allowed: Vec<PathBuf> = roots.iter().filter_map(|r| r.canonicalize().ok()).collect();
    let target = match requested {
        Some(p) => PathBuf::from(p).canonicalize().map_err(|_| SkillError::Invalid(format!("no existe la carpeta {p}")))?,
        None => allowed.first().cloned().ok_or_else(|| SkillError::Failed("ninguna carpeta de código existe".into()))?,
    };
    if allowed.iter().any(|a| target.starts_with(a)) {
        Ok(target)
    } else {
        Err(SkillError::Denied("esa carpeta no está dentro de JARVIS_DEV_ROOTS".into()))
    }
}

fn collect_chunks(root: &Path) -> Vec<Chunk> {
    let mut chunks = vec![];
    let walker = WalkDir::new(root).max_depth(8).into_iter().filter_entry(|e| e.depth() == 0 || !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()));
    for entry in walker.filter_map(Result::ok).filter(|e| e.file_type().is_file()) {
        let ext_ok = entry.path().extension().and_then(|x| x.to_str()).is_some_and(|x| EXTENSIONS.contains(&x.to_lowercase().as_str()));
        if !ext_ok || entry.metadata().map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(true) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(entry.path()) else { continue };
        // Siempre con "/" (en Windows serían "\\"), para que la salida sea igual en todos los sistemas.
        let rel = entry.path().strip_prefix(root).unwrap_or(entry.path()).display().to_string().replace('\\', "/");
        let lines: Vec<&str> = content.lines().collect();
        for (i, block) in lines.chunks(CHUNK_LINES).enumerate() {
            chunks.push(Chunk { file: rel.clone(), start: i * CHUNK_LINES + 1, text: block.join("\n") });
        }
    }
    chunks
}

pub fn answer_context(root: &Path, question: &str, top: usize) -> String {
    let chunks = collect_chunks(root);
    let docs: Vec<Vec<String>> = chunks.iter().map(|c| tokenize(&format!("{} {}", c.file, c.text))).collect();
    let mut out = String::new();
    // Estructura de primer nivel
    if let Ok(rd) = std::fs::read_dir(root) {
        let mut names: Vec<String> = rd
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.') && !SKIP_DIRS.contains(&n.as_str()))
            .collect();
        names.sort();
        out.push_str(&format!("Estructura: {}\n\n", names.into_iter().take(30).collect::<Vec<_>>().join(", ")));
    }
    for (i, _score) in bm25(&tokenize(question), &docs).into_iter().take(top) {
        let c = &chunks[i];
        let end = c.start + c.text.lines().count().saturating_sub(1);
        let block = format!("── {}:{}-{}\n{}\n\n", c.file, c.start, end, c.text);
        if out.len() + block.len() > MAX_OUTPUT_CHARS {
            break;
        }
        out.push_str(&block);
    }
    out
}

#[async_trait]
impl Skill for RepoContext {
    fn name(&self) -> &str {
        "repo_context"
    }
    fn description(&self) -> String {
        "Modo programador: busca en el repositorio del usuario los fragmentos de código más relevantes para una pregunta \
         (dónde se hace X, cómo funciona Y). Responde basándote solo en lo que devuelva."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["question"], "properties": {
            "question": {"type": "string"},
            "path": {"type": "string", "description": "Carpeta del repositorio (por defecto la primera configurada)"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let question = require_str(&args, "question")?.to_string();
        let root = resolve_root(&self.0.config.dev_roots, str_arg(&args, "path"))?;
        let ctx = tokio::task::spawn_blocking(move || answer_context(&root, &question, 6)).await.map_err(|e| SkillError::Failed(e.to_string()))?;
        if ctx.lines().count() <= 2 {
            return Ok(SkillOutput::text(call.lang.tr("No encontré código relacionado.", "I found no related code.")));
        }
        Ok(SkillOutput::text(ctx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx_with;
    use std::fs;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("src")).unwrap();
        fs::create_dir_all(d.path().join("target")).unwrap();
        fs::write(d.path().join("README.md"), "# Demo\nUna app de ejemplo").unwrap();
        fs::write(d.path().join("src/auth.rs"), "pub fn verify_password(hash: &str, pass: &str) -> bool {\n    bcrypt::verify(pass, hash)\n}\n").unwrap();
        fs::write(d.path().join("src/render.rs"), "pub fn draw_triangle() { /* gl */ }\n").unwrap();
        fs::write(d.path().join("target/auth.rs"), "verify_password verify_password verify_password").unwrap();
        d
    }

    #[test]
    fn finds_the_relevant_file_and_skips_build_dirs() {
        let d = repo();
        let out = answer_context(d.path(), "¿dónde se verifica la password?", 3);
        assert!(out.contains("src/auth.rs:1-"), "{out}");
        assert!(!out.contains("target/"), "{out}");
        assert!(out.starts_with("Estructura: README.md, src"));
    }

    #[test]
    fn paths_outside_the_allowed_roots_are_denied() {
        let d = repo();
        let other = tempfile::tempdir().unwrap();
        let roots = vec![d.path().to_path_buf()];
        assert!(resolve_root(&roots, None).is_ok());
        assert!(resolve_root(&roots, Some(d.path().join("src").to_str().unwrap())).is_ok());
        assert!(matches!(resolve_root(&roots, Some(other.path().to_str().unwrap())), Err(SkillError::Denied(_))));
        // un ".." que sale de la raíz también se rechaza
        let escape = d.path().join("src/../..");
        assert!(matches!(resolve_root(&roots, Some(escape.to_str().unwrap())), Err(SkillError::Denied(_))));
        assert!(matches!(resolve_root(&[], None), Err(SkillError::NotConfigured(_))));
    }

    #[tokio::test]
    async fn skill_runs_end_to_end() {
        let d = repo();
        let root = d.path().to_path_buf();
        let (ctx, _f, _t) = test_ctx_with(move |c| c.dev_roots = vec![root]);
        let out = RepoContext(ctx).run(json!({"question": "draw triangle"}), &Call { lang: Lang::En }).await.unwrap();
        assert!(out.text.contains("render.rs"));
    }
}
