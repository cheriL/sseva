//! OS app-data locations for sseva (e.g. ~/Library/Application Support/sseva).

use std::{io, path::PathBuf};

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("sseva")
}

pub fn ensure_data_dir() -> io::Result<PathBuf> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}
