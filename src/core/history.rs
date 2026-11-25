//! Run history: one JSON line per finished run in history.jsonl, newest
//! first, capped. An entry snapshots the request doc — **never the API
//! key**; re-run resolves the key live from the library by `doc_id`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};

use super::{
    library::{HeaderRow, ResponseFormat, ToolDef},
    metrics::MetricsAccumulator,
    paths,
    protocol::{ProtocolKind, ToolCallRecord},
    request::{DraftMessage, GenParams},
};

pub const MAX_ENTRIES: usize = 200;
const TEXT_CAP: usize = 64 * 1024;
const RAW_CAP: usize = 128 * 1024;
const TIMELINE_CAP: usize = 1_000;
const TOOL_ARGS_CAP: usize = 64 * 1024;
const TOOL_CALLS_CAP: usize = 32;

/// One Timeline-view row (per SSE data event). Persisted with history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineRow {
    pub elapsed_ms: u64,
    /// `[DONE]` marker row.
    pub done: bool,
    /// Event summary (one line, truncated).
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryStatus {
    Ok,
    Failed,
    Cancelled,
}

/// A finished run: request snapshot + outcome + captured response views.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryEntry {
    pub id: String,
    /// Run start, unix ms.
    pub ts_ms: u64,
    /// Owning doc — resolves the API key live at re-run; never stored here.
    pub doc_id: String,
    pub doc_name: String,
    pub protocol: ProtocolKind,
    pub host: String,
    pub model: String,
    pub params: GenParams,
    pub messages: Vec<DraftMessage>,
    pub headers: Vec<HeaderRow>,
    pub tools: Vec<ToolDef>,
    pub response_format: Option<ResponseFormat>,
    pub status: HistoryStatus,
    pub response_status: Option<u16>,
    /// One-line failure summary.
    pub error: Option<String>,
    pub text: String,
    pub text_truncated: bool,
    pub raw: String,
    pub timeline: Vec<TimelineRow>,
    /// Tool calls the model made (assembled arguments).
    pub tool_calls: Vec<ToolCallRecord>,
    pub metrics: MetricsAccumulator,
}

impl Default for HistoryEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            ts_ms: 0,
            doc_id: String::new(),
            doc_name: String::new(),
            protocol: ProtocolKind::default(),
            host: String::new(),
            model: String::new(),
            params: GenParams::default(),
            messages: Vec::new(),
            headers: Vec::new(),
            tools: Vec::new(),
            response_format: None,
            status: HistoryStatus::Ok,
            response_status: None,
            error: None,
            text: String::new(),
            text_truncated: false,
            raw: String::new(),
            timeline: Vec::new(),
            tool_calls: Vec::new(),
            metrics: MetricsAccumulator::default(),
        }
    }
}

impl HistoryEntry {
    /// Apply the payload caps so one entry of history.jsonl stays bounded.
    fn clamp(&mut self) {
        let cap = |text: &mut String, cap: usize, tail: &str| {
            if text.chars().count() > cap {
                *text = text.chars().take(cap).collect();
                text.push_str(tail);
            }
        };
        if self.text.len() > TEXT_CAP {
            self.text_truncated = true;
            cap(&mut self.text, TEXT_CAP, "…");
        }
        cap(&mut self.raw, RAW_CAP, "\n…");
        if self.timeline.len() > TIMELINE_CAP {
            // Newest rows are at the end; keep those.
            self.timeline.drain(0..self.timeline.len() - TIMELINE_CAP);
        }
        for call in &mut self.tool_calls {
            cap(&mut call.arguments, TOOL_ARGS_CAP, "…");
        }
        self.tool_calls.truncate(TOOL_CALLS_CAP);
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Sidebar time label: `HH:MM` on the current local day, else `MM-DD`.
pub fn format_ts(ts_ms: u64) -> String {
    format_ts_at(ts_ms, now_ms())
}

/// Deterministic core of [`format_ts`]: both timestamps are inputs.
pub fn format_ts_at(ts_ms: u64, now_ms: u64) -> String {
    let (Some(ts), Some(now)) = (
        Local.timestamp_millis_opt(ts_ms as i64).single(),
        Local.timestamp_millis_opt(now_ms as i64).single(),
    ) else {
        return String::new();
    };
    if ts.date_naive() == now.date_naive() {
        ts.format("%H:%M").to_string()
    } else {
        ts.format("%m-%d").to_string()
    }
}

/// Header clock with seconds (the compare view distinguishes same-minute
/// runs): `HH:MM:SS` today, else `MM-DD HH:MM:SS`.
pub fn format_clock(ts_ms: u64) -> String {
    format_clock_at(ts_ms, now_ms())
}

/// Deterministic core of [`format_clock`]: both timestamps are inputs.
pub fn format_clock_at(ts_ms: u64, now_ms: u64) -> String {
    let (Some(ts), Some(now)) = (
        Local.timestamp_millis_opt(ts_ms as i64).single(),
        Local.timestamp_millis_opt(now_ms as i64).single(),
    ) else {
        return String::new();
    };
    if ts.date_naive() == now.date_naive() {
        ts.format("%H:%M:%S").to_string()
    } else {
        ts.format("%m-%d %H:%M:%S").to_string()
    }
}

/// Newest-first history list backed by history.jsonl.
#[derive(Clone, Debug, Default)]
pub struct HistoryStore {
    pub entries: Vec<HistoryEntry>,
}

impl HistoryStore {
    pub fn path() -> PathBuf {
        paths::data_dir().join("history.jsonl")
    }

    /// One entry per line; malformed lines are skipped, not fatal.
    pub fn load() -> Self {
        Self::load_at(&Self::path())
    }

    fn load_at(path: &Path) -> Self {
        let Ok(lines) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Self {
            entries: lines
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect(),
        }
    }

    /// Whole-file rewrite (once per run, a few MiB worst case).
    fn save(&self) {
        if paths::ensure_data_dir().is_ok() {
            let mut out = String::new();
            for entry in &self.entries {
                if let Ok(line) = serde_json::to_string(entry) {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
            let _ = std::fs::write(Self::path(), out);
        }
    }

    /// Test-only twin of [`save`](Self::save) writing to an explicit path.
    #[cfg(test)]
    fn save_at(&self, path: &Path) {
        let mut out = String::new();
        for entry in &self.entries {
            if let Ok(line) = serde_json::to_string(entry) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        let _ = std::fs::write(path, out);
    }

    /// Insert at the front (newest first) and cap. No disk I/O.
    fn insert_capped(&mut self, mut entry: HistoryEntry) {
        entry.clamp();
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_ENTRIES);
    }

    /// Insert at the front (newest first), cap, persist.
    pub fn push(&mut self, entry: HistoryEntry) {
        self.insert_capped(entry);
        self.save();
    }

    pub fn get(&self, id: &str) -> Option<&HistoryEntry> {
        self.entries.iter().find(|e| e.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::{self, RequestDoc};

    fn doc() -> RequestDoc {
        RequestDoc {
            auth: "sk-secret".into(),
            ..RequestDoc::new("glm chat")
        }
    }

    /// The UI builds entries field-by-field from its run state; this mirrors
    /// that construction for the tests below.
    fn entry_from(doc: &RequestDoc, text: &str, timeline: &[TimelineRow]) -> HistoryEntry {
        HistoryEntry {
            id: library::new_id(),
            ts_ms: now_ms(),
            doc_id: doc.id.clone(),
            doc_name: doc.name.clone(),
            protocol: doc.protocol,
            host: doc.host.clone(),
            model: doc.model.clone(),
            params: doc.params.clone(),
            messages: doc.messages.clone(),
            headers: doc.headers.clone(),
            tools: doc.tools.clone(),
            response_format: doc.response_format.clone(),
            status: HistoryStatus::Ok,
            response_status: Some(200),
            error: None,
            text: text.to_string(),
            text_truncated: false,
            raw: "HTTP 200\n".into(),
            timeline: timeline.to_vec(),
            tool_calls: Vec::new(),
            metrics: MetricsAccumulator::default(),
        }
    }

    #[test]
    fn never_persists_the_api_key() {
        let doc = doc();
        let entry = entry_from(&doc, "hello", &[]);
        let json = serde_json::to_string(&entry).unwrap();
        assert!(!json.contains("sk-secret"), "key must not leak: {json}");
        assert!(!json.contains("auth"));
        let back: HistoryEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back, entry);
    }

    #[test]
    fn clamp_caps_text_raw_and_timeline() {
        let doc = doc();
        let mut entry = entry_from(&doc, &"x".repeat(TEXT_CAP + 10), &[]);
        entry.raw = "r".repeat(RAW_CAP + 10);
        let rows: Vec<TimelineRow> = (0..TIMELINE_CAP + 5)
            .map(|i| TimelineRow {
                elapsed_ms: i as u64,
                done: false,
                text: i.to_string(),
            })
            .collect();
        entry.timeline = rows;
        entry.clamp();
        assert!(entry.text_truncated);
        assert!(entry.text.chars().count() <= TEXT_CAP + 1);
        assert!(entry.raw.chars().count() <= RAW_CAP + 2);
        assert_eq!(entry.timeline.len(), TIMELINE_CAP);
        // Newest rows survive.
        assert_eq!(
            entry.timeline.last().unwrap().text,
            (TIMELINE_CAP + 4).to_string()
        );
    }

    #[test]
    fn insert_orders_newest_first_and_caps_entries() {
        let doc = doc();
        let mut store = HistoryStore::default();
        for i in 0..(MAX_ENTRIES + 3) {
            let mut entry = entry_from(&doc, &format!("run {i}"), &[]);
            entry.id = format!("e{i}");
            store.insert_capped(entry);
        }
        assert_eq!(store.entries.len(), MAX_ENTRIES);
        // Last inserted (newest) is first; the three oldest were dropped.
        assert_eq!(store.entries[0].text, format!("run {}", MAX_ENTRIES + 2));
        assert_ne!(store.entries.last().unwrap().id, "e0");
        assert!(store.get("e0").is_none());
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("sseva-history-{name}-{}", std::process::id()))
    }

    #[test]
    fn load_skips_malformed_lines() {
        let path = temp_path("malformed.jsonl");
        let doc = doc();
        let entry = entry_from(&doc, "kept", &[]);
        let line = serde_json::to_string(&entry).unwrap();
        std::fs::write(&path, format!("not json\n{line}\n{{\"broken\":\n")).unwrap();
        let loaded = HistoryStore::load_at(&path);
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].text, "kept");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_load_roundtrip_through_jsonl() {
        let path = temp_path("roundtrip.jsonl");
        let doc = doc();
        let mut store = HistoryStore::default();
        store.insert_capped(entry_from(&doc, "first", &[]));
        store.insert_capped(entry_from(&doc, "second", &[]));
        store.save_at(&path);
        let loaded = HistoryStore::load_at(&path);
        assert_eq!(loaded.entries, store.entries);
        assert_eq!(loaded.entries[0].text, "second"); // newest first on disk too
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn format_ts_same_day_and_older() {
        let now = now_ms();
        // Same-day (barring a midnight crossing between the two calls).
        let same_day = format_ts_at(now, now);
        assert_eq!(same_day.len(), 5); // HH:MM
        // Two days older is never the same local day.
        let older = format_ts_at(now.saturating_sub(48 * 3600 * 1000), now);
        assert_eq!(older.len(), 5); // MM-DD
    }

    #[test]
    fn format_clock_same_day_and_older() {
        let now = now_ms();
        // Same-day: HH:MM:SS (8 chars).
        assert_eq!(format_clock_at(now, now).len(), 8);
        // Two days older: MM-DD HH:MM:SS (14 chars).
        assert_eq!(
            format_clock_at(now.saturating_sub(48 * 3600 * 1000), now).len(),
            14
        );
    }

    #[test]
    fn missing_fields_default_to_ok_entry() {
        let entry: HistoryEntry = serde_json::from_str(r#"{"id":"e"}"#).unwrap();
        assert_eq!(entry.status, HistoryStatus::Ok);
        assert_eq!(entry.protocol, ProtocolKind::ChatCompletions);
        assert!(entry.metrics.chunk_marks.is_empty());
    }
}
