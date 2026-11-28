// En Windows, sin ventana de consola.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use jarvis_core::config::Config;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use tracing_subscriber::EnvFilter;

/// Muestra la ventana y, si se pide, activa el micrófono de la interfaz.
fn show_window(app: &AppHandle, activate_mic: bool) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        if activate_mic {
            let _ = w.eval("window.__jarvisActivate && window.__jarvisActivate()");
        }
    }
}

fn main() {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))).init();

    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Configuración inválida: {e}");
            std::process::exit(2);
        }
    };
    let start_hidden = std::env::args().any(|a| a == "--hidden");
    let hotkey = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyJ);

    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, shortcut, event| {
                    if shortcut == &hotkey && event.state() == ShortcutState::Pressed {
                        show_window(app, true);
                    }
                })
                .build(),
        )
        .setup(move |app| {
            // El agente (HTTP + voz + cloud) corre dentro de este mismo proceso.
            let started = tauri::async_runtime::block_on(jarvis_agent::boot::start(config)).map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
            let url = format!("http://{}/", started.addr);
            tauri::async_runtime::spawn(async move {
                if let Err(e) = jarvis_agent::boot::serve(started, std::future::pending()).await {
                    tracing::error!("el agente terminó con error: {e}");
                }
            });

            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url.parse()?))
                .title("JARVIS")
                .inner_size(1000.0, 700.0)
                .min_inner_size(720.0, 520.0)
                .visible(!start_hidden)
                .initialization_script("window.__JARVIS_DESKTOP__ = true;")
                .build()?;

            let show = MenuItem::with_id(app, "show", "Mostrar JARVIS", true, None::<&str>)?;
            let mic = MenuItem::with_id(app, "mic", "Hablar", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Salir", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &mic, &quit])?;
            let mut tray = TrayIconBuilder::new()
                .tooltip("JARVIS")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_window(app, false),
                    "mic" => show_window(app, true),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        show_window(tray.app_handle(), false);
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            if let Err(e) = app.global_shortcut().register(hotkey) {
                tracing::warn!("no se pudo registrar Ctrl+Shift+J (¿otra app lo usa?): {e}");
            }
            Ok(())
        })
        // Cerrar la ventana la oculta a la bandeja; "Salir" del menú termina la app.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error al ejecutar JARVIS");
}
