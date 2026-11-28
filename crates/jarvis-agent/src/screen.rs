//! Captura de pantalla (feature `screen`) y escritura de teclado (feature `typing`).

#[cfg(feature = "screen")]
pub mod capture {
    use jarvis_core::platform::ScreenCapture;

    pub struct XcapScreen;

    impl ScreenCapture for XcapScreen {
        fn capture_png(&self) -> Result<Vec<u8>, String> {
            let monitors = xcap::Monitor::all().map_err(|e| format!("no se pudo listar las pantallas: {e}"))?;
            let monitor = monitors.iter().find(|m| m.is_primary().unwrap_or(false)).or_else(|| monitors.first()).ok_or("no hay ninguna pantalla")?;
            let img = monitor.capture_image().map_err(|e| format!("no se pudo capturar la pantalla: {e}"))?;
            // Se reduce a un máximo de 1600 px de ancho: suficiente para leer texto y mucho más barato de enviar.
            let img = if img.width() > 1600 {
                let h = (u64::from(img.height()) * 1600 / u64::from(img.width())) as u32;
                image::imageops::resize(&img, 1600, h, image::imageops::FilterType::Triangle)
            } else {
                img
            };
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
            Ok(out.into_inner())
        }
    }
}

#[cfg(feature = "typing")]
pub mod keyboard {
    use jarvis_core::platform::Typer;
    use std::sync::Mutex;

    pub struct EnigoTyper(Mutex<Option<enigo::Enigo>>);

    impl EnigoTyper {
        pub fn new() -> Self {
            Self(Mutex::new(None))
        }
    }

    impl Default for EnigoTyper {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Typer for EnigoTyper {
        fn type_text(&self, text: &str) -> Result<(), String> {
            use enigo::{Keyboard, Settings};
            let mut guard = self.0.lock().unwrap();
            if guard.is_none() {
                *guard = Some(enigo::Enigo::new(&Settings::default()).map_err(|e| format!("no se pudo iniciar el teclado virtual: {e}"))?);
            }
            if text.is_empty() {
                return Ok(()); // solo comprobaba que se puede escribir
            }
            guard.as_mut().unwrap().text(text).map_err(|e| format!("no se pudo escribir: {e}"))
        }
    }
}
