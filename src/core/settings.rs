//! Persisted user settings (settings.json in the app-data dir).

use serde::{Deserialize, Serialize};

use super::paths;

pub const DEFAULT_SIDEBAR_WIDTH: f32 = 240.;
pub const DEFAULT_REQUEST_HEIGHT: f32 = 360.;

/// `system` follows the OS appearance; `light`/`dark` are explicit overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub sidebar_width: f32,
    pub request_height: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            request_height: DEFAULT_REQUEST_HEIGHT,
        }
    }
}

impl Settings {
    pub fn path() -> std::path::PathBuf {
        paths::data_dir().join("settings.json")
    }

    /// Missing or malformed file falls back to defaults.
    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Write-through save; layout drags fire often but the file is tiny.
    pub fn save(&self) {
        if paths::ensure_data_dir().is_err() {
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_serde_roundtrip() {
        let s = Settings {
            theme: ThemeChoice::Dark,
            sidebar_width: 300.,
            request_height: 480.,
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.theme, ThemeChoice::Dark);
        assert_eq!(back.sidebar_width, 300.);
        assert_eq!(back.request_height, 480.);
    }

    #[test]
    fn theme_choice_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&ThemeChoice::System).unwrap(),
            "\"system\""
        );
        assert_eq!(
            serde_json::to_string(&ThemeChoice::Light).unwrap(),
            "\"light\""
        );
        assert_eq!(
            serde_json::to_string(&ThemeChoice::Dark).unwrap(),
            "\"dark\""
        );
        assert_eq!(
            serde_json::from_str::<ThemeChoice>("\"light\"").unwrap(),
            ThemeChoice::Light
        );
    }

    #[test]
    fn defaults() {
        let s = Settings::default();
        assert_eq!(s.theme, ThemeChoice::System);
        assert_eq!(s.sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(s.request_height, DEFAULT_REQUEST_HEIGHT);
    }
}
