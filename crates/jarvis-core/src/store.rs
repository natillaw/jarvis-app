//! Almacén JSON con escritura atómica (archivo temporal + rename), para datos pequeños.

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SEALED_PREFIX: &str = "JVENC1:";

/// Clave para cifrar en reposo los secretos (tokens de Google/Spotify) cuando JARVIS corre en un servidor.
/// Se deriva con SHA-256 de `JARVIS_SECRET_KEY`; el cifrado es AES-256-GCM con nonce aleatorio por escritura.
#[derive(Clone)]
pub struct SecretKey([u8; 32]);

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(***)")
    }
}

impl SecretKey {
    pub const MIN_LEN: usize = 32;

    pub fn from_passphrase(p: &str) -> Result<Self, String> {
        if p.len() < Self::MIN_LEN {
            return Err(format!("JARVIS_SECRET_KEY debe tener al menos {} caracteres (openssl rand -hex 32)", Self::MIN_LEN));
        }
        Ok(Self(Sha256::digest(p.as_bytes()).into()))
    }

    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.0));
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let mut out = nonce.to_vec();
        out.extend(cipher.encrypt(&nonce, plain).expect("AES-GCM no falla al cifrar"));
        format!("{SEALED_PREFIX}{}", base64::engine::general_purpose::STANDARD.encode(out)).into_bytes()
    }

    /// `None` si no está cifrado con este formato o la clave/datos no son válidos.
    pub fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        let text = std::str::from_utf8(sealed).ok()?.strip_prefix(SEALED_PREFIX)?;
        let raw = base64::engine::general_purpose::STANDARD.decode(text.trim()).ok()?;
        if raw.len() < 13 {
            return None;
        }
        let (nonce, ct) = raw.split_at(12);
        Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.0)).decrypt(Nonce::from_slice(nonce), ct).ok()
    }
}

fn io_err(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg.to_string())
}

pub struct JsonStore<T> {
    path: PathBuf,
    inner: Mutex<T>,
    key: Option<SecretKey>,
}

impl<T: Serialize + DeserializeOwned + Default> JsonStore<T> {
    /// Abre el archivo; si no existe o está corrupto empieza vacío (y conserva una copia `.corrupt`).
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Self::open_sealed(path, None)
    }

    /// Como `open`, pero con `key` el archivo se guarda cifrado. Un archivo en claro anterior se lee y se cifra en la
    /// siguiente escritura. Un archivo cifrado que no se puede abrir (falta la clave o es otra) es un error: nunca se
    /// descarta ni se sobrescribe, para no perder los datos por una mala configuración.
    pub fn open_sealed(path: impl AsRef<Path>, key: Option<&SecretKey>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let raw = match std::fs::read(&path) {
            Ok(bytes) if bytes.starts_with(SEALED_PREFIX.as_bytes()) => {
                let Some(k) = key else { return Err(io_err(&format!("{} está cifrado y falta JARVIS_SECRET_KEY", path.display()))) };
                let plain = k.open(&bytes).ok_or_else(|| io_err(&format!("no se pudo descifrar {} (¿otra JARVIS_SECRET_KEY?)", path.display())))?;
                Ok(String::from_utf8_lossy(&plain).into_owned())
            }
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Err(e) => Err(e),
        };
        let value = match raw {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => {
                    let _ = std::fs::rename(&path, path.with_extension("corrupt"));
                    T::default()
                }
            },
            Err(_) => T::default(),
        };
        Ok(Self { path, inner: Mutex::new(value), key: key.cloned() })
    }

    pub fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.inner.lock().unwrap())
    }

    /// Modifica el valor y lo guarda en disco antes de devolver el resultado.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> std::io::Result<R> {
        let mut guard = self.inner.lock().unwrap();
        let out = f(&mut guard);
        let tmp = self.path.with_extension("tmp");
        let bytes = serde_json::to_vec_pretty(&*guard)?;
        std::fs::write(&tmp, if let Some(k) = &self.key { k.seal(&bytes) } else { bytes })?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
    struct Data {
        items: Vec<u32>,
    }

    #[test]
    fn persists_across_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.json");
        let s: JsonStore<Data> = JsonStore::open(&path).unwrap();
        s.update(|d| d.items.push(7)).unwrap();
        drop(s);
        let s2: JsonStore<Data> = JsonStore::open(&path).unwrap();
        assert_eq!(s2.read(|d| d.items.clone()), vec![7]);
    }

    const KEY: &str = "una-clave-secreta-de-al-menos-32-caracteres";

    #[test]
    fn sealed_store_never_writes_plaintext_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        let key = SecretKey::from_passphrase(KEY).unwrap();
        let s: JsonStore<Data> = JsonStore::open_sealed(&path, Some(&key)).unwrap();
        s.update(|d| d.items.push(4242)).unwrap();
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.starts_with("JVENC1:") && !on_disk.contains("4242"));
        drop(s);
        let s2: JsonStore<Data> = JsonStore::open_sealed(&path, Some(&key)).unwrap();
        assert_eq!(s2.read(|d| d.items.clone()), vec![4242]);
    }

    #[test]
    fn sealed_file_is_never_discarded_with_a_missing_or_wrong_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        let key = SecretKey::from_passphrase(KEY).unwrap();
        let s: JsonStore<Data> = JsonStore::open_sealed(&path, Some(&key)).unwrap();
        s.update(|d| d.items.push(1)).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(JsonStore::<Data>::open(&path).is_err());
        let other = SecretKey::from_passphrase("otra-clave-distinta-de-32-caracteres-xx").unwrap();
        assert!(JsonStore::<Data>::open_sealed(&path, Some(&other)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before, "el archivo no se toca");
    }

    #[test]
    fn plaintext_file_is_migrated_to_sealed_on_next_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.json");
        JsonStore::<Data>::open(&path).unwrap().update(|d| d.items.push(9)).unwrap();
        let key = SecretKey::from_passphrase(KEY).unwrap();
        let s: JsonStore<Data> = JsonStore::open_sealed(&path, Some(&key)).unwrap();
        assert_eq!(s.read(|d| d.items.clone()), vec![9]);
        s.update(|d| d.items.push(10)).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("JVENC1:"));
    }

    #[test]
    fn weak_secret_keys_are_rejected() {
        assert!(SecretKey::from_passphrase("corta").is_err());
    }

    #[test]
    fn corrupt_file_starts_empty_and_keeps_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.json");
        std::fs::write(&path, "{ esto no es json").unwrap();
        let s: JsonStore<Data> = JsonStore::open(&path).unwrap();
        assert_eq!(s.read(|d| d.items.len()), 0);
        assert!(path.with_extension("corrupt").exists());
    }
}
