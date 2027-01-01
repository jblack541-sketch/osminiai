pub mod api;
pub mod context;
mod ollama;
pub mod providers;
pub mod resources;
pub mod router;
pub mod runner;
use crate::kernel::Kernel;
use crate::{OsMiniError, Result};
pub use runner::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, path::Path, sync::Arc, time::Duration};
fn now() -> u64 {
    chrono::Utc::now().timestamp_millis() as u64
}
fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}
fn load<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match fs::read(path) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}
pub mod cli;
