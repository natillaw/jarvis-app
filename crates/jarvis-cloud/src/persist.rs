//! Persistencia del estado del asistente (temporizadores, tareas, postulaciones, memoria, tokens) en PostgreSQL.
//!
//! En hosts con disco efímero (Render gratis, Fly sin volumen) los archivos JSON del directorio de datos se perderían
//! en cada reinicio o despliegue. Aquí se restauran al arrancar y se copian a la base cuando cambian. Si hay
//! `JARVIS_SECRET_KEY`, las copias van cifradas con AES-256-GCM. Pérdida máxima ante una caída: el último intervalo.

use crate::store::Store;
use jarvis_core::store::SecretKey;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Solo se sincronizan los archivos de datos de JARVIS; nada de temporales (`.tmp`), copias corruptas ni extraños.
fn is_state_file(name: &str) -> bool {
    name.ends_with(".json") && !name.contains(['/', '\\']) && !name.starts_with('.')
}

fn pack(key: Option<&SecretKey>, data: &[u8]) -> Vec<u8> {
    key.map_or_else(|| data.to_vec(), |k| k.seal(data))
}

fn unpack(key: Option<&SecretKey>, blob: &[u8]) -> Option<Vec<u8>> {
    match key {
        Some(k) => k.open(blob),
        None => Some(blob.to_vec()),
    }
}

/// Descarga a `dir` lo que falte en disco. Un archivo local existente siempre gana (es más reciente que la copia).
/// Devuelve cuántos restauró.
pub async fn restore(store: &dyn Store, dir: &Path, key: Option<&SecretKey>) -> usize {
    let Ok(names) = store.blob_names().await else { return 0 };
    let mut restored = 0;
    for name in names.into_iter().filter(|n| is_state_file(n)) {
        let path = dir.join(&name);
        if path.exists() {
            continue;
        }
        match store.blob_get(&name).await {
            Ok(Some(blob)) => match unpack(key, &blob) {
                Some(data) => {
                    if std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&path, data)).is_ok() {
                        restored += 1;
                    }
                }
                None => tracing::error!("no se pudo descifrar la copia de {name}: ¿cambió JARVIS_SECRET_KEY? No se restaura"),
            },
            Ok(None) => {}
            Err(e) => tracing::warn!("restaurando {name}: {e}"),
        }
    }
    restored
}

/// Sube los archivos modificados desde la última vez. `seen` guarda el hash de lo último subido.
pub async fn sync_once(store: &dyn Store, dir: &Path, key: Option<&SecretKey>, seen: &mut HashMap<String, [u8; 32]>) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let mut uploaded = 0;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_state_file(&name) {
            continue;
        }
        let Ok(data) = std::fs::read(entry.path()) else { continue };
        let hash: [u8; 32] = Sha256::digest(&data).into();
        if seen.get(&name) == Some(&hash) {
            continue;
        }
        match store.blob_put(&name, &pack(key, &data)).await {
            Ok(()) => {
                seen.insert(name, hash);
                uploaded += 1;
            }
            Err(e) => tracing::warn!("copiando {name}: {e}"),
        }
    }
    uploaded
}

/// Momento de la última pasada de copia que terminó sin error (lo muestra `/health`).
pub type SyncMark = Arc<std::sync::Mutex<Option<chrono::DateTime<chrono::Utc>>>>;

/// Copia periódica en segundo plano. La primera pasada también registra lo ya restaurado (sin resubirlo si no cambió).
pub fn spawn(store: Arc<dyn Store>, dir: std::path::PathBuf, key: Option<SecretKey>, every: Duration, mark: SyncMark) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut seen = HashMap::new();
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            sync_once(store.as_ref(), &dir, key.as_ref(), &mut seen).await;
            if store.ping().await {
                *mark.lock().unwrap() = Some(chrono::Utc::now());
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemStore;

    const KEY: &str = "una-clave-secreta-de-al-menos-32-caracteres";

    #[tokio::test]
    async fn changed_files_are_uploaded_once_and_restored_on_an_empty_disk() {
        let store = MemStore::default();
        let a = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("tasks.json"), b"{\"v\":1}").unwrap();
        std::fs::write(a.path().join("tasks.tmp"), b"basura").unwrap();
        std::fs::write(a.path().join("tasks.corrupt"), b"basura").unwrap();
        let mut seen = HashMap::new();
        assert_eq!(sync_once(&store, a.path(), None, &mut seen).await, 1);
        assert_eq!(sync_once(&store, a.path(), None, &mut seen).await, 0, "sin cambios no se resube");
        std::fs::write(a.path().join("tasks.json"), b"{\"v\":2}").unwrap();
        assert_eq!(sync_once(&store, a.path(), None, &mut seen).await, 1);
        assert_eq!(store.blob_names().await.unwrap(), vec!["tasks.json"]);

        // un disco nuevo (redespliegue) recupera el último estado
        let b = tempfile::tempdir().unwrap();
        assert_eq!(restore(&store, b.path(), None).await, 1);
        assert_eq!(std::fs::read(b.path().join("tasks.json")).unwrap(), b"{\"v\":2}");
    }

    #[tokio::test]
    async fn a_local_file_is_never_overwritten_by_an_older_copy() {
        let store = MemStore::default();
        store.blob_put("jobs.json", b"viejo").await.unwrap();
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("jobs.json"), b"nuevo").unwrap();
        assert_eq!(restore(&store, d.path(), None).await, 0);
        assert_eq!(std::fs::read(d.path().join("jobs.json")).unwrap(), b"nuevo");
    }

    #[tokio::test]
    async fn with_a_secret_key_the_database_never_sees_plaintext() {
        let key = SecretKey::from_passphrase(KEY).unwrap();
        let store = MemStore::default();
        let a = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("memory.json"), "mi dentista es el doctor Pérez".as_bytes()).unwrap();
        sync_once(&store, a.path(), Some(&key), &mut HashMap::new()).await;
        let blob = store.blob_get("memory.json").await.unwrap().unwrap();
        assert!(!String::from_utf8_lossy(&blob).contains("dentista"));
        let b = tempfile::tempdir().unwrap();
        assert_eq!(restore(&store, b.path(), Some(&key)).await, 1);
        assert_eq!(std::fs::read(b.path().join("memory.json")).unwrap(), "mi dentista es el doctor Pérez".as_bytes());
        // con otra clave no se restaura nada (y no se escribe basura)
        let other = SecretKey::from_passphrase("otra-clave-distinta-de-32-caracteres-xx").unwrap();
        let c = tempfile::tempdir().unwrap();
        assert_eq!(restore(&store, c.path(), Some(&other)).await, 0);
        assert!(!c.path().join("memory.json").exists());
    }

    #[test]
    fn only_plain_json_names_are_state_files() {
        assert!(is_state_file("tasks.json") && !is_state_file("tasks.tmp") && !is_state_file("../x.json") && !is_state_file(".hidden.json"));
    }
}
