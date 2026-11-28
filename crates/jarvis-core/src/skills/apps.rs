use super::*;
use serde_json::json;
use std::collections::HashMap;

/// Apps por defecto (Windows); el usuario puede añadir o sobrescribir con su propio archivo.
const DEFAULT_APPS: &str = include_str!("../../../../config/apps.json");

pub struct OpenApp {
    ctx: Arc<SkillContext>,
    apps: HashMap<String, String>,
}

pub fn normalize(s: &str) -> String {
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
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Expande `%VAR%` (Windows) y `~` al directorio personal.
pub fn expand(path: &str) -> String {
    let re = regex::Regex::new(r"%([^%]+)%").unwrap();
    let mut out = re.replace_all(path, |c: &regex::Captures| std::env::var(&c[1]).unwrap_or_else(|_| c[0].to_string())).into_owned();
    if let Some(rest) = out.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            out = home.join(rest).to_string_lossy().into_owned();
        }
    }
    out
}

/// Separa "programa argumentos". Las rutas de Windows llevan barras invertidas, que `shell_words`
/// interpretaría como escapes, así que el programa se corta en el primer `.exe` y solo los argumentos
/// se analizan como shell.
pub fn split_command(cmd: &str) -> Option<(String, Vec<String>)> {
    let lower = cmd.to_lowercase();
    if let Some(pos) = lower.find(".exe") {
        let end = pos + 4;
        let program = cmd[..end].trim().trim_matches('"').to_string();
        let args = shell_words::split(cmd[end..].trim()).ok()?;
        return Some((program, args));
    }
    let mut parts = shell_words::split(cmd).ok()?;
    if parts.is_empty() {
        return None;
    }
    let program = parts.remove(0);
    Some((program, parts))
}

impl OpenApp {
    pub fn new(ctx: Arc<SkillContext>) -> Self {
        let mut apps: HashMap<String, String> = serde_json::from_str::<HashMap<String, String>>(DEFAULT_APPS).unwrap_or_default();
        let user_file = ctx.config.apps_file.clone().unwrap_or_else(|| ctx.config.data_dir.join("apps.json"));
        if let Ok(text) = std::fs::read_to_string(&user_file) {
            match serde_json::from_str::<HashMap<String, String>>(&text) {
                Ok(user) => apps.extend(user),
                Err(e) => tracing::warn!("{} no es válido: {e}", user_file.display()),
            }
        }
        let apps = apps.into_iter().map(|(k, v)| (normalize(&k), v)).collect();
        Self { ctx, apps }
    }

    #[cfg(test)]
    fn with_apps(ctx: Arc<SkillContext>, apps: &[(&str, &str)]) -> Self {
        Self { ctx, apps: apps.iter().map(|(k, v)| (normalize(k), v.to_string())).collect() }
    }

    fn find(&self, name: &str) -> Option<(&String, &String)> {
        let key = normalize(name);
        if let Some(v) = self.apps.get_key_value(&key) {
            return Some(v);
        }
        // Coincidencia parcial: el nombre contiene la clave o al revés (la más larga gana).
        self.apps.iter().filter(|(k, _)| k.contains(&key) || key.contains(k.as_str())).max_by_key(|(k, _)| k.len())
    }
}

#[async_trait]
impl Skill for OpenApp {
    fn name(&self) -> &str {
        "open_app"
    }
    fn description(&self) -> String {
        format!("Abre una aplicación de la lista permitida del usuario. Apps conocidas: {}.", {
            let mut k: Vec<&str> = self.apps.keys().map(String::as_str).collect();
            k.sort();
            k.join(", ")
        })
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["app"], "properties": {"app": {"type": "string", "description": "Nombre de la app"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let name = require_str(&args, "app")?;
        let lang = call.lang;
        let Some((key, command)) = self.find(name) else {
            return Ok(SkillOutput::text(
                lang.tr(&format!("No encontré «{name}» en tu lista de apps."), &format!("I couldn't find \"{name}\" in your app list.")),
            ));
        };
        // Un valor "protocolo:" (spotify:, steam://) o una URL se abre con el sistema; el resto se lanza sin shell.
        let command = expand(command);
        if command.starts_with("http://") || command.starts_with("https://") {
            self.ctx.platform.launcher.open_url(&command).map_err(SkillError::Failed)?;
        } else {
            let (program, args) = split_command(&command).ok_or_else(|| SkillError::Failed("comando de la app mal formado".into()))?;
            self.ctx.platform.launcher.open_app(&program, &args).map_err(SkillError::Failed)?;
        }
        Ok(SkillOutput::text(lang.tr(&format!("Abriendo {key}."), &format!("Opening {key}."))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx;

    #[test]
    fn splits_windows_paths_with_arguments() {
        let (p, a) = split_command(r"C:\Users\Ana\AppData\Local\Discord\Update.exe --processStart Discord.exe").unwrap();
        assert_eq!(p, r"C:\Users\Ana\AppData\Local\Discord\Update.exe");
        assert_eq!(a, vec!["--processStart", "Discord.exe"]);
        let (p, a) = split_command(r"C:\Program Files\Google\Chrome\Application\chrome.exe").unwrap();
        assert_eq!(p, r"C:\Program Files\Google\Chrome\Application\chrome.exe");
        assert!(a.is_empty());
        let (p, a) = split_command("firefox --private-window").unwrap();
        assert_eq!((p.as_str(), a), ("firefox", vec!["--private-window".to_string()]));
    }

    #[test]
    fn default_list_is_valid_json_with_chrome() {
        let m: HashMap<String, String> = serde_json::from_str(DEFAULT_APPS).unwrap();
        assert!(m.contains_key("chrome"));
    }

    #[tokio::test]
    async fn opens_known_apps_without_a_shell_and_rejects_unknown_ones() {
        let (ctx, fake, _d) = test_ctx();
        let skill = OpenApp::with_apps(ctx, &[("Chrome", "/usr/bin/chrome --incognito"), ("Música", "https://music.example.com")]);
        let call = Call { lang: Lang::Es };

        let ok = skill.run(json!({"app": "crome"}), &call).await.unwrap();
        assert!(ok.text.contains("No encontré"));

        skill.run(json!({"app": "CHROME"}), &call).await.unwrap();
        assert_eq!(fake.launcher.apps.lock().unwrap()[0], ("/usr/bin/chrome".to_string(), vec!["--incognito".to_string()]));

        skill.run(json!({"app": "musica"}), &call).await.unwrap();
        assert_eq!(fake.launcher.urls.lock().unwrap()[0], "https://music.example.com");
    }

    #[tokio::test]
    async fn a_hostile_name_cannot_run_anything_outside_the_list() {
        let (ctx, fake, _d) = test_ctx();
        let skill = OpenApp::with_apps(ctx, &[("chrome", "/usr/bin/chrome")]);
        let out = skill.run(json!({"app": "x\"; rm -rf / #"}), &Call { lang: Lang::En }).await.unwrap();
        assert!(out.text.contains("couldn't find"));
        assert!(fake.launcher.apps.lock().unwrap().is_empty());
    }
}
