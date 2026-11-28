//! Control de volumen nativo de Windows (Core Audio / WASAPI), sin PowerShell ni teclas simuladas.

use crate::platform::VolumeAction;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

pub fn volume(action: VolumeAction) -> Result<(), String> {
    let err = |what: &str, e: windows::core::Error| format!("{what}: {e}");
    // SAFETY: llamadas COM estándar; los punteros que se pasan son nulos o locales y viven durante la llamada.
    unsafe {
        // Si el hilo ya estaba inicializado con otro modelo, CoInitializeEx devuelve un error que se puede ignorar.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| err("MMDeviceEnumerator", e))?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|e| err("dispositivo de audio", e))?;
        let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).map_err(|e| err("IAudioEndpointVolume", e))?;
        let ctx = std::ptr::null();
        match action {
            VolumeAction::Up | VolumeAction::Down => {
                let current = endpoint.GetMasterVolumeLevelScalar().map_err(|e| err("leer volumen", e))?;
                let delta = if action == VolumeAction::Up { 0.10 } else { -0.10 };
                endpoint.SetMasterVolumeLevelScalar((current + delta).clamp(0.0, 1.0), ctx).map_err(|e| err("fijar volumen", e))
            }
            VolumeAction::Set(n) => endpoint.SetMasterVolumeLevelScalar(f32::from(n.min(100)) / 100.0, ctx).map_err(|e| err("fijar volumen", e)),
            VolumeAction::Mute => {
                let muted = endpoint.GetMute().map_err(|e| err("leer silencio", e))?;
                endpoint.SetMute(!muted.as_bool(), ctx).map_err(|e| err("fijar silencio", e))
            }
        }
    }
}
