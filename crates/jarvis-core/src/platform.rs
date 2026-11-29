//! Acceso al sistema operativo detrás de traits, para poder probarlo con implementaciones falsas.

use std::process::{Command, Stdio};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeAction {
    Up,
    Down,
    Mute,
    Set(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Shutdown,
    Restart,
    Cancel,
    Lock,
    Sleep,
}

pub trait Launcher: Send + Sync {
    /// Lanza un programa sin pasar por un shell (los argumentos no se interpretan).
    fn open_app(&self, program: &str, args: &[String]) -> Result<(), String>;
    /// Abre una URL http(s) en el navegador predeterminado.
    fn open_url(&self, url: &str) -> Result<(), String>;
}

pub trait SystemControl: Send + Sync {
    fn volume(&self, action: VolumeAction) -> Result<(), String>;
    fn power(&self, action: PowerAction) -> Result<(), String>;
}

pub trait Clipboard: Send + Sync {
    fn read(&self) -> Result<String, String>;
    fn write(&self, text: &str) -> Result<(), String>;
}

pub trait ScreenCapture: Send + Sync {
    fn capture_png(&self) -> Result<Vec<u8>, String>;
}

pub trait Typer: Send + Sync {
    fn type_text(&self, text: &str) -> Result<(), String>;
}

#[derive(Clone)]
pub struct Platform {
    pub launcher: Arc<dyn Launcher>,
    pub system: Arc<dyn SystemControl>,
    pub clipboard: Arc<dyn Clipboard>,
    pub screen: Arc<dyn ScreenCapture>,
    pub typer: Arc<dyn Typer>,
}

impl Platform {
    pub fn real() -> Self {
        Self {
            launcher: Arc::new(OsLauncher),
            system: Arc::new(OsSystem),
            clipboard: Arc::new(OsClipboard),
            screen: Arc::new(Unsupported("captura de pantalla")),
            typer: Arc::new(Unsupported("escritura de teclado")),
        }
    }
}

impl Platform {
    /// Servidor sin pantalla, teclado, portapapeles ni apps que abrir: todo devuelve «no disponible».
    pub fn headless() -> Self {
        Self {
            launcher: Arc::new(Unsupported("abrir programas")),
            system: Arc::new(Unsupported("control del sistema")),
            clipboard: Arc::new(Unsupported("portapapeles")),
            screen: Arc::new(Unsupported("captura de pantalla")),
            typer: Arc::new(Unsupported("escritura de teclado")),
        }
    }
}

/// Capacidad no disponible en esta compilación (requiere una feature opcional).
pub struct Unsupported(pub &'static str);

impl ScreenCapture for Unsupported {
    fn capture_png(&self) -> Result<Vec<u8>, String> {
        Err(format!("{} no está disponible en esta compilación", self.0))
    }
}
impl Typer for Unsupported {
    fn type_text(&self, _: &str) -> Result<(), String> {
        Err(format!("{} no está disponible en esta compilación", self.0))
    }
}

// ───────────────────────── Implementaciones reales ─────────────────────────

pub struct OsLauncher;

impl Launcher for OsLauncher {
    fn open_app(&self, program: &str, args: &[String]) -> Result<(), String> {
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("no se pudo abrir {program}: {e}"))
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err("solo se abren direcciones http(s)".into());
        }
        open::that_detached(url).map_err(|e| e.to_string())
    }
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let status =
        Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map_err(|e| format!("{program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} terminó con {status}"))
    }
}

pub struct OsSystem;

impl SystemControl for OsSystem {
    #[cfg(target_os = "windows")]
    fn volume(&self, action: VolumeAction) -> Result<(), String> {
        crate::platform_windows::volume(action)
    }

    #[cfg(target_os = "macos")]
    fn volume(&self, action: VolumeAction) -> Result<(), String> {
        let script = match action {
            VolumeAction::Up => "set volume output volume ((output volume of (get volume settings)) + 10)".to_string(),
            VolumeAction::Down => "set volume output volume ((output volume of (get volume settings)) - 10)".to_string(),
            VolumeAction::Mute => "set volume output muted not (output muted of (get volume settings))".to_string(),
            VolumeAction::Set(n) => format!("set volume output volume {n}"),
        };
        run("osascript", &["-e", &script])
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn volume(&self, action: VolumeAction) -> Result<(), String> {
        let pactl = match action {
            VolumeAction::Up => run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", "+10%"]),
            VolumeAction::Down => run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", "-10%"]),
            VolumeAction::Mute => run("pactl", &["set-sink-mute", "@DEFAULT_SINK@", "toggle"]),
            VolumeAction::Set(n) => run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &format!("{n}%")]),
        };
        // Sin PulseAudio/PipeWire: probar con amixer.
        pactl.or_else(|_| match action {
            VolumeAction::Up => run("amixer", &["-q", "set", "Master", "10%+"]),
            VolumeAction::Down => run("amixer", &["-q", "set", "Master", "10%-"]),
            VolumeAction::Mute => run("amixer", &["-q", "set", "Master", "toggle"]),
            VolumeAction::Set(n) => run("amixer", &["-q", "set", "Master", &format!("{n}%")]),
        })
    }

    fn power(&self, action: PowerAction) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            return match action {
                PowerAction::Shutdown => run("shutdown", &["/s", "/t", "30"]),
                PowerAction::Restart => run("shutdown", &["/r", "/t", "30"]),
                PowerAction::Cancel => run("shutdown", &["/a"]),
                PowerAction::Lock => run("rundll32.exe", &["user32.dll,LockWorkStation"]),
                PowerAction::Sleep => run("rundll32.exe", &["powrprof.dll,SetSuspendState", "0,1,0"]),
            };
        }
        #[cfg(target_os = "macos")]
        {
            return match action {
                PowerAction::Shutdown => run("osascript", &["-e", "tell app \"System Events\" to shut down"]),
                PowerAction::Restart => run("osascript", &["-e", "tell app \"System Events\" to restart"]),
                PowerAction::Cancel => Err("macOS no permite cancelar el apagado".into()),
                PowerAction::Lock => run("pmset", &["displaysleepnow"]),
                PowerAction::Sleep => run("pmset", &["sleepnow"]),
            };
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            match action {
                PowerAction::Shutdown => run("shutdown", &["-h", "+1"]),
                PowerAction::Restart => run("shutdown", &["-r", "+1"]),
                PowerAction::Cancel => run("shutdown", &["-c"]),
                PowerAction::Lock => run("loginctl", &["lock-session"]),
                PowerAction::Sleep => run("systemctl", &["suspend"]),
            }
        }
    }
}

pub struct OsClipboard;

impl Clipboard for OsClipboard {
    fn read(&self) -> Result<String, String> {
        arboard::Clipboard::new().and_then(|mut c| c.get_text()).map_err(|e| e.to_string())
    }
    fn write(&self, text: &str) -> Result<(), String> {
        arboard::Clipboard::new().and_then(|mut c| c.set_text(text.to_string())).map_err(|e| e.to_string())
    }
}

impl Launcher for Unsupported {
    fn open_app(&self, _: &str, _: &[String]) -> Result<(), String> {
        Err(format!("{} no está disponible en un servidor", self.0))
    }
    fn open_url(&self, _: &str) -> Result<(), String> {
        Err(format!("{} no está disponible en un servidor", self.0))
    }
}
impl SystemControl for Unsupported {
    fn volume(&self, _: VolumeAction) -> Result<(), String> {
        Err(format!("{} no está disponible en un servidor", self.0))
    }
    fn power(&self, _: PowerAction) -> Result<(), String> {
        Err(format!("{} no está disponible en un servidor", self.0))
    }
}
impl Clipboard for Unsupported {
    fn read(&self) -> Result<String, String> {
        Err(format!("{} no está disponible en un servidor", self.0))
    }
    fn write(&self, _: &str) -> Result<(), String> {
        Err(format!("{} no está disponible en un servidor", self.0))
    }
}
