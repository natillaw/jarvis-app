//! Implementaciones falsas de la plataforma para pruebas (también las usan los otros crates).

use crate::platform::*;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct FakeLauncher {
    pub apps: Mutex<Vec<(String, Vec<String>)>>,
    pub urls: Mutex<Vec<String>>,
}
impl Launcher for FakeLauncher {
    fn open_app(&self, program: &str, args: &[String]) -> Result<(), String> {
        self.apps.lock().unwrap().push((program.into(), args.to_vec()));
        Ok(())
    }
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.urls.lock().unwrap().push(url.into());
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeSystem {
    pub volume: Mutex<Vec<VolumeAction>>,
    pub power: Mutex<Vec<PowerAction>>,
}
impl SystemControl for FakeSystem {
    fn volume(&self, a: VolumeAction) -> Result<(), String> {
        self.volume.lock().unwrap().push(a);
        Ok(())
    }
    fn power(&self, a: PowerAction) -> Result<(), String> {
        self.power.lock().unwrap().push(a);
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeClipboard(pub Mutex<String>);
impl Clipboard for FakeClipboard {
    fn read(&self) -> Result<String, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn write(&self, t: &str) -> Result<(), String> {
        *self.0.lock().unwrap() = t.into();
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeScreen;
impl ScreenCapture for FakeScreen {
    fn capture_png(&self) -> Result<Vec<u8>, String> {
        Ok(vec![0x89, b'P', b'N', b'G'])
    }
}

#[derive(Default)]
pub struct FakeTyper(pub Mutex<Vec<String>>);
impl Typer for FakeTyper {
    fn type_text(&self, t: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(t.into());
        Ok(())
    }
}

/// Plataforma falsa más acceso a cada parte para comprobar qué se llamó.
pub struct FakePlatform {
    pub platform: Platform,
    pub launcher: Arc<FakeLauncher>,
    pub system: Arc<FakeSystem>,
    pub clipboard: Arc<FakeClipboard>,
    pub typer: Arc<FakeTyper>,
}

impl FakePlatform {
    pub fn new() -> Self {
        let launcher = Arc::new(FakeLauncher::default());
        let system = Arc::new(FakeSystem::default());
        let clipboard = Arc::new(FakeClipboard::default());
        let typer = Arc::new(FakeTyper::default());
        let platform =
            Platform { launcher: launcher.clone(), system: system.clone(), clipboard: clipboard.clone(), screen: Arc::new(FakeScreen), typer: typer.clone() };
        Self { platform, launcher, system, clipboard, typer }
    }
}

impl Default for FakePlatform {
    fn default() -> Self {
        Self::new()
    }
}
