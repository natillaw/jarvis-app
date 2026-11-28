//! Almacén JSON con escritura atómica (archivo temporal + rename), para datos pequeños.

use serde::{de::DeserializeOwned, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct JsonStore<T> {
    path: PathBuf,
    inner: Mutex<T>,
}

impl<T: Serialize + DeserializeOwned + Default> JsonStore<T> {
    /// Abre el archivo; si no existe o está corrupto empieza vacío (y conserva una copia `.corrupt`).
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let value = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => {
                    let _ = std::fs::rename(&path, path.with_extension("corrupt"));
                    T::default()
                }
            },
            Err(_) => T::default(),
        };
        Ok(Self { path, inner: Mutex::new(value) })
    }

    pub fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.inner.lock().unwrap())
    }

    /// Modifica el valor y lo guarda en disco antes de devolver el resultado.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> std::io::Result<R> {
        let mut guard = self.inner.lock().unwrap();
        let out = f(&mut guard);
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&*guard)?)?;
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
