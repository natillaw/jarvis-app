//! Plugins externos: cualquier programa (Python, Node, un binario...) que declare un `plugin.json`.
//! Reciben los argumentos como JSON por stdin y devuelven texto (o `{"text": "..."}`) por stdout.

use super::*;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Deserialize)]
struct Manifest {
    name: String,
    description: String,
    #[serde(default = "default_params")]
    parameters: Value,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    /// "safe" (por defecto) o "confirm".
    #[serde(default)]
    risk: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

fn default_params() -> Value {
    serde_json::json!({"type": "object", "properties": {}})
}

pub struct ExternalPlugin {
    manifest: Manifest,
    dir: PathBuf,
}

const MAX_OUTPUT: usize = 64 * 1024;

fn valid_name(n: &str) -> bool {
    let re = regex::Regex::new(r"^[a-z][a-z0-9_]{2,40}$").unwrap();
    re.is_match(n)
}

/// Busca `plugin.json` en cada subcarpeta de `dir`. Devuelve los plugins válidos y los avisos de los inválidos.
pub fn discover(dir: &Path, reserved: &[String]) -> (Vec<ExternalPlugin>, Vec<String>) {
    let (mut found, mut warnings) = (vec![], vec![]);
    let Ok(rd) = std::fs::read_dir(dir) else { return (found, warnings) };
    let mut dirs: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        let manifest_path = d.join("plugin.json");
        let Ok(text) = std::fs::read_to_string(&manifest_path) else { continue };
        let manifest: Manifest = match serde_json::from_str(&text) {
            Ok(m) => m,
            Err(e) => {
                warnings.push(format!("{}: manifiesto inválido ({e})", manifest_path.display()));
                continue;
            }
        };
        if !valid_name(&manifest.name) {
            warnings.push(format!("{}: nombre inválido «{}» (usa a-z, 0-9 y _; 3-41 caracteres)", manifest_path.display(), manifest.name));
        } else if reserved.contains(&manifest.name) || found.iter().any(|p: &ExternalPlugin| p.manifest.name == manifest.name) {
            warnings.push(format!("{}: el nombre «{}» ya está en uso", manifest_path.display(), manifest.name));
        } else if manifest.command.contains("..") {
            warnings.push(format!("{}: el comando no puede contener «..»", manifest_path.display()));
        } else {
            found.push(ExternalPlugin { manifest, dir: d });
        }
    }
    (found, warnings)
}

impl ExternalPlugin {
    fn program(&self) -> PathBuf {
        let local = self.dir.join(&self.manifest.command);
        if local.exists() {
            local
        } else {
            PathBuf::from(&self.manifest.command)
        }
    }
}

#[async_trait]
impl Skill for ExternalPlugin {
    fn name(&self) -> &str {
        &self.manifest.name
    }
    fn description(&self) -> String {
        format!("{} (plugin externo)", self.manifest.description)
    }
    fn parameters(&self) -> Value {
        self.manifest.parameters.clone()
    }
    fn risk(&self, _args: &Value) -> Risk {
        // Un plugin es código de terceros: por defecto pide confirmación salvo que el manifiesto diga "safe" explícitamente.
        match self.manifest.risk.as_deref() {
            Some("safe") => Risk::Safe,
            _ => Risk::Confirm,
        }
    }
    fn confirm_prompt(&self, _args: &Value, lang: Lang) -> String {
        let n = &self.manifest.name;
        lang.tr(&format!("¿Ejecuto el plugin «{n}»? Di «confirmo» o «cancela»."), &format!("Run plugin \"{n}\"? Say \"confirm\" or \"cancel\".")).to_string()
    }
    async fn run(&self, args: Value, _call: &Call) -> Result<SkillOutput, SkillError> {
        let mut cmd = tokio::process::Command::new(self.program());
        cmd.args(&self.manifest.args).current_dir(&self.dir).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        // Entorno mínimo: los plugins no heredan claves de API ni tokens del asistente.
        for var in ["PATH", "SystemRoot", "HOME", "USERPROFILE", "TEMP", "TMP", "LANG"] {
            if let Ok(v) = std::env::var(var) {
                cmd.env(var, v);
            }
        }
        let mut child = cmd.spawn().map_err(|e| SkillError::Failed(format!("no se pudo ejecutar el plugin: {e}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(args.to_string().as_bytes()).await;
        }
        let mut stdout = child.stdout.take().expect("stdout");
        let mut stderr = child.stderr.take().expect("stderr");
        let timeout = Duration::from_secs(self.manifest.timeout_secs.unwrap_or(15).clamp(1, 120));
        let work = async {
            let (mut out, mut err) = (vec![], vec![]);
            let mut out_reader = (&mut stdout).take(MAX_OUTPUT as u64);
            let mut err_reader = (&mut stderr).take(4096);
            let _ = tokio::join!(out_reader.read_to_end(&mut out), err_reader.read_to_end(&mut err));
            let status = child.wait().await;
            (out, err, status)
        };
        let (out, err, status) = tokio::time::timeout(timeout, work).await.map_err(|_| SkillError::Failed("el plugin tardó demasiado y se detuvo".into()))?;
        let status = status.map_err(|e| SkillError::Failed(e.to_string()))?;
        if !status.success() {
            let msg = String::from_utf8_lossy(&err).trim().chars().take(200).collect::<String>();
            return Err(SkillError::Failed(format!("el plugin falló ({status}): {msg}")));
        }
        let raw = String::from_utf8_lossy(&out).trim().to_string();
        let text = serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_string)).unwrap_or(raw);
        Ok(SkillOutput::text(if text.is_empty() { "(sin salida)".to_string() } else { text }))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn plugin(dir: &Path, name: &str, manifest_extra: &str, script: &str) {
        let d = dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("plugin.json"), format!(r#"{{"name":"{name}","description":"demo","command":"./run.sh"{manifest_extra}}}"#)).unwrap();
        std::fs::write(d.join("run.sh"), script).unwrap();
        std::fs::set_permissions(d.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[tokio::test]
    async fn runs_a_plugin_passing_args_on_stdin_and_a_clean_environment() {
        let dir = tempfile::tempdir().unwrap();
        plugin(dir.path(), "eco", r#","risk":"safe""#, "#!/bin/sh\nread line\necho \"recibí $line | key=${GROQ_API_KEY:-vacia}\"\n");
        plugin(dir.path(), "jsonout", "", "#!/bin/sh\necho '{\"text\": \"desde json\"}'\n");
        std::env::set_var("GROQ_API_KEY", "super-secreta");
        let (plugins, warnings) = discover(dir.path(), &[]);
        assert!(warnings.is_empty(), "{warnings:?}");
        let by = |n: &str| plugins.iter().find(|p| p.name() == n).unwrap();
        let out = by("eco").run(serde_json::json!({"x": 1}), &Call { lang: Lang::Es }).await.unwrap();
        assert_eq!(out.text, r#"recibí {"x":1} | key=vacia"#);
        assert_eq!(by("eco").risk(&Value::Null), Risk::Safe);
        assert_eq!(by("jsonout").run(Value::Null, &Call { lang: Lang::Es }).await.unwrap().text, "desde json");
    }

    #[tokio::test]
    async fn plugins_ask_for_confirmation_by_default_and_report_failures_and_timeouts() {
        let dir = tempfile::tempdir().unwrap();
        plugin(dir.path(), "falla", "", "#!/bin/sh\necho mal >&2\nexit 3\n");
        plugin(dir.path(), "lento", r#","timeout_secs":1"#, "#!/bin/sh\nsleep 5\n");
        let (plugins, _) = discover(dir.path(), &[]);
        let by = |n: &str| plugins.iter().find(|p| p.name() == n).unwrap();
        assert_eq!(by("falla").risk(&Value::Null), Risk::Confirm);
        let err = by("falla").run(Value::Null, &Call { lang: Lang::Es }).await.unwrap_err().to_string();
        assert!(err.contains("falló") && err.contains("mal"), "{err}");
        let err = by("lento").run(Value::Null, &Call { lang: Lang::Es }).await.unwrap_err().to_string();
        assert!(err.contains("tardó demasiado"), "{err}");
    }

    #[test]
    fn invalid_reserved_duplicate_and_traversal_manifests_are_rejected_with_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        plugin(dir.path(), "bueno", "", "#!/bin/sh\n");
        plugin(dir.path(), "weather", "", "#!/bin/sh\n"); // choca con una habilidad integrada
        std::fs::create_dir_all(dir.path().join("malo")).unwrap();
        std::fs::write(dir.path().join("malo/plugin.json"), r#"{"name":"Mal Nombre!","description":"x","command":"x"}"#).unwrap();
        std::fs::create_dir_all(dir.path().join("sale")).unwrap();
        std::fs::write(dir.path().join("sale/plugin.json"), r#"{"name":"sale","description":"x","command":"../../bin/sh"}"#).unwrap();
        std::fs::create_dir_all(dir.path().join("roto")).unwrap();
        std::fs::write(dir.path().join("roto/plugin.json"), "no es json").unwrap();

        let (plugins, warnings) = discover(dir.path(), &["weather".to_string()]);
        assert_eq!(plugins.iter().map(|p| p.name().to_string()).collect::<Vec<_>>(), vec!["bueno"]);
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(discover(&dir.path().join("no-existe"), &[]).0.is_empty());
    }
}
