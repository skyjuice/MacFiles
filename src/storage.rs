//! Crash-safe atomic JSON persistence with automatic `.backup.json` recovery
//! under `~/Library/Application Support/MacFiles/`.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

pub const APP_DATA_DIR: &str = "MacFiles";

pub struct JsonStore<T> {
    path: PathBuf,
    _marker: PhantomData<T>,
}

impl<T> JsonStore<T>
where
    T: Serialize + DeserializeOwned + Default,
{
    pub fn for_app(filename: &str) -> Self {
        let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
        Self {
            path: base.join(APP_DATA_DIR).join(filename),
            _marker: PhantomData,
        }
    }

    pub fn from_path(path: PathBuf) -> Self {
        Self {
            path,
            _marker: PhantomData,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn backup_path(&self) -> PathBuf {
        self.path.with_extension("backup.json")
    }

    pub fn load(&self) -> T {
        if let Ok(raw) = fs::read_to_string(&self.path) {
            if let Ok(parsed) = serde_json::from_str::<T>(&raw) {
                return parsed;
            }
        }
        // Fallback to backup if primary file is corrupted or partially written.
        let backup = self.backup_path();
        if let Ok(raw) = fs::read_to_string(&backup) {
            if let Ok(parsed) = serde_json::from_str::<T>(&raw) {
                return parsed;
            }
        }
        T::default()
    }

    pub fn save(&self, value: &T) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create storage dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(value)
            .map_err(|e| format!("serialize json: {e}"))?;

        // Rotate existing valid file into `.backup.json` before replacing.
        if self.path.exists() {
            let _ = fs::copy(&self.path, self.backup_path());
        }

        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, &json).map_err(|e| format!("write temp json: {e}"))?;
        fs::rename(&tmp, &self.path).map_err(|e| format!("commit json: {e}"))?;
        Ok(())
    }
}
