//! Prompt library: reusable prompt snippets (the sidebar's Prompts section),
//! persisted to prompts.json. A prompt is just text — its name is always
//! derived from the first line, so there is no rename state to keep in sync.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{library::new_id, paths};

pub const MAX_PROMPTS: usize = 200;
pub const TEXT_CAP: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub id: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptStore {
    #[serde(default)]
    pub prompts: Vec<Prompt>,
}

/// Row label for a prompt: the first non-empty line, capped at 40 chars
/// (ellipsis when longer). Empty text reads "Prompt".
pub fn name_from_text(text: &str) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    let mut name = String::new();
    if let Some(mut chars) = first.map(|line| line.chars()) {
        for ch in chars.by_ref().take(40) {
            name.push(ch);
        }
        if chars.next().is_some() {
            name.push('…');
        }
    }
    if name.is_empty() {
        name.push_str("Prompt");
    }
    name
}

/// Char-safe byte cap (never splits a multi-byte character).
fn clamp_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(TEXT_CAP));
    for ch in text.chars() {
        if out.len() + ch.len_utf8() > TEXT_CAP {
            break;
        }
        out.push(ch);
    }
    out
}

impl PromptStore {
    pub fn path() -> PathBuf {
        paths::data_dir().join("prompts.json")
    }

    /// Missing or malformed file falls back to empty.
    pub fn load() -> Self {
        Self::load_at(&Self::path())
    }

    pub fn load_at(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Write-through save (same policy as library.json).
    pub fn save(&self) {
        if paths::ensure_data_dir().is_err() {
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), json);
        }
    }

    pub fn save_at(&self, path: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn get(&self, id: &str) -> Option<&Prompt> {
        self.prompts.iter().find(|p| p.id == id)
    }

    /// New prompt from text (capped); appends and keeps the newest
    /// MAX_PROMPTS entries. Returns the id.
    pub fn insert_from_text(&mut self, text: &str) -> String {
        let prompt = Prompt {
            id: new_id(),
            text: clamp_text(text),
        };
        let id = prompt.id.clone();
        self.prompts.push(prompt);
        if self.prompts.len() > MAX_PROMPTS {
            self.prompts.remove(0);
        }
        id
    }

    /// Write-through from the inline editor.
    pub fn set_text(&mut self, id: &str, text: &str) {
        if let Some(prompt) = self.prompts.iter_mut().find(|p| p.id == id) {
            prompt.text = clamp_text(text);
        }
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.prompts.len();
        self.prompts.retain(|p| p.id != id);
        before != self.prompts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_derives_from_first_non_empty_line() {
        assert_eq!(
            name_from_text("Write a haiku\nabout the sea"),
            "Write a haiku"
        );
        // Leading blank lines are skipped; surrounding space trimmed.
        assert_eq!(
            name_from_text("\n   \n  hello world  \nrest"),
            "hello world"
        );
        assert_eq!(name_from_text(""), "Prompt");
        assert_eq!(name_from_text(" \n\t"), "Prompt");
        // 40-char cap with ellipsis; multi-byte characters never split.
        let long = "字".repeat(45);
        let name = name_from_text(&long);
        assert_eq!(name.chars().count(), 41);
        assert!(name.ends_with('…'));
        assert_eq!(name_from_text(&"x".repeat(40)), "x".repeat(40));
    }

    #[test]
    fn insert_caps_text_and_count() {
        let mut store = PromptStore::default();
        let id = store.insert_from_text(&"a".repeat(TEXT_CAP + 10));
        assert_eq!(store.get(&id).unwrap().text.chars().count(), TEXT_CAP);
        // The cap is char-safe even with multi-byte content.
        let id = store.insert_from_text(&"漢".repeat(TEXT_CAP + 5));
        let text = &store.get(&id).unwrap().text;
        assert!(text.len() < TEXT_CAP + 4 && text.chars().all(|c| c == '漢'));

        for _ in 0..(MAX_PROMPTS + 3) {
            store.insert_from_text("p");
        }
        assert_eq!(store.prompts.len(), MAX_PROMPTS);
        assert_eq!(store.prompts.last().unwrap().text, "p");
    }

    #[test]
    fn set_text_and_delete() {
        let mut store = PromptStore::default();
        let id = store.insert_from_text("one");
        store.set_text(&id, &"y".repeat(TEXT_CAP + 2));
        assert_eq!(store.get(&id).unwrap().text.chars().count(), TEXT_CAP);
        store.set_text("missing", "nope"); // unknown id is a no-op
        assert_eq!(store.prompts.len(), 1);

        assert!(!store.delete("missing"));
        assert!(store.delete(&id));
        assert!(store.prompts.is_empty());
    }

    #[test]
    fn serde_roundtrip_and_defaults() {
        let mut store = PromptStore::default();
        store.insert_from_text("hello\nworld");
        let json = serde_json::to_string(&store).unwrap();
        let back: PromptStore = serde_json::from_str(&json).unwrap();
        assert_eq!(back, store);

        // `{}` stays empty; a bare array isn't the store's shape (load_at
        // treats unparseable files as empty rather than panicking).
        let empty: PromptStore = serde_json::from_str("{}").unwrap();
        assert!(empty.prompts.is_empty());
        assert!(serde_json::from_str::<PromptStore>(r#"[{"id":"p1"}]"#).is_err());
    }

    #[test]
    fn save_load_roundtrip() {
        let path = std::env::temp_dir().join(format!("sseva-prompts-{}", std::process::id()));
        let mut store = PromptStore::default();
        store.insert_from_text("first");
        store.insert_from_text("second");
        store.save_at(&path);
        let loaded = PromptStore::load_at(&path);
        assert_eq!(loaded, store);
        let _ = std::fs::remove_file(&path);

        // Malformed file loads empty, never panics.
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(PromptStore::load_at(&path), PromptStore::default());
        let _ = std::fs::remove_file(&path);
    }
}
