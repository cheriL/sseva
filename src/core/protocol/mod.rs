//! Protocol layer: normalizes provider streams so UI and metrics stay
//! protocol-agnostic. Request building lives in `core::request` as
//! protocol-specific free functions; a protocol contributes the event decoder.

pub mod chat;
pub mod messages;
pub mod responses;

use serde::{Deserialize, Serialize};

use crate::core::sse::SseEvent;

/// Normalized streaming items.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamItem {
    /// Assistant text delta.
    Delta(String),
    /// Usage reported by the provider (`stream_options.include_usage` chunk,
    /// or the final object of a non-streaming response).
    Usage {
        prompt_tokens: Option<u64>,
        completion_tokens: Option<u64>,
    },
    /// The model started calling a tool (`index` is the call's index on the
    /// wire; the first streamed fragment carries `id` + `name`).
    ToolStart {
        index: usize,
        id: String,
        name: String,
    },
    /// Fragment of a tool call's arguments (streamed JSON text).
    ToolArgs { index: usize, fragment: String },
    /// Stream finished (`[DONE]` sentinel / typed completed event).
    Done,
    /// Provider-reported failure inside an otherwise-open stream.
    Failed(String),
    /// Received but not rendered (role-only chunk, finish_reason, unknowns).
    Ignored,
}

/// One model-initiated tool call, assembled from streamed fragments.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub id: String,
    pub name: String,
    /// Arguments JSON text as received (fragments concatenated in order).
    pub arguments: String,
}

/// Assembled-arguments cap per call (matches the payload-cap discipline).
const TOOL_ARGS_CAP: usize = 64 * 1024;

/// Live tool-call accumulator: feed every decoded
/// [`StreamItem::ToolStart`]/[`StreamItem::ToolArgs`]; `index` is the
/// protocol's own call index (gaps stay as empty records and render nothing).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCalls {
    records: Vec<ToolCallRecord>,
}

impl ToolCalls {
    pub fn start(&mut self, index: usize, id: &str, name: &str) {
        self.grow(index);
        let record = &mut self.records[index];
        // Later fragments may repeat the header with empty fields — only
        // carried values overwrite.
        if !id.is_empty() {
            record.id = id.to_string();
        }
        if !name.is_empty() {
            record.name = name.to_string();
        }
    }

    pub fn push_args(&mut self, index: usize, fragment: &str) {
        self.grow(index);
        let arguments = &mut self.records[index].arguments;
        if arguments.len() >= TOOL_ARGS_CAP {
            return;
        }
        for ch in fragment.chars() {
            if arguments.len() + ch.len_utf8() > TOOL_ARGS_CAP {
                break;
            }
            arguments.push(ch);
        }
    }

    /// Display name for timeline summaries (empty records say "tool").
    pub fn name_for(&self, index: usize) -> &str {
        self.records
            .get(index)
            .map(|record| record.name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("tool")
    }

    pub fn records(&self) -> &[ToolCallRecord] {
        &self.records
    }

    fn grow(&mut self, index: usize) {
        if self.records.len() <= index {
            self.records.resize_with(index + 1, ToolCallRecord::default);
        }
    }
}

/// Decodes one SSE event into normalized items. Implemented by each protocol
/// (Chat Completions, Responses, Anthropic Messages).
pub trait Protocol: Send + Sync {
    fn decode(&self, event: &SseEvent) -> Vec<StreamItem>;
}

/// Which wire protocol a request doc speaks. Selects the request builder and
/// the event decoder; hosts are protocol-agnostic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolKind {
    #[default]
    ChatCompletions,
    Responses,
    Anthropic,
}

impl ProtocolKind {
    /// URL path this protocol posts to (the connection-row path dropdown —
    /// the path IS the protocol selector in the UI).
    pub fn path(self) -> &'static str {
        match self {
            ProtocolKind::ChatCompletions => "/v1/chat/completions",
            ProtocolKind::Responses => "/v1/responses",
            ProtocolKind::Anthropic => "/v1/messages",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_returns_the_post_url() {
        assert_eq!(ProtocolKind::ChatCompletions.path(), "/v1/chat/completions");
        assert_eq!(ProtocolKind::Responses.path(), "/v1/responses");
        assert_eq!(ProtocolKind::Anthropic.path(), "/v1/messages");
    }

    #[test]
    fn kind_serde_roundtrip() {
        assert_eq!(
            serde_json::to_string(&ProtocolKind::Anthropic).unwrap(),
            "\"anthropic\""
        );
        // library.json with the pre-Anthropic set still loads (default chat).
        assert_eq!(
            serde_json::from_str::<ProtocolKind>("\"responses\"").unwrap(),
            ProtocolKind::Responses
        );
    }

    #[test]
    fn tool_calls_assemble_across_events() {
        let mut calls = ToolCalls::default();
        calls.start(0, "call_1", "get_weather");
        calls.push_args(0, r#"{"city":"#);
        // A repeated header with empty fields keeps the carried values.
        calls.start(0, "", "");
        calls.push_args(0, r#""Paris"}"#);
        assert_eq!(
            calls.records(),
            &[ToolCallRecord {
                id: "call_1".into(),
                name: "get_weather".into(),
                arguments: r#"{"city":"Paris"}"#.into(),
            }]
        );
        assert_eq!(calls.name_for(0), "get_weather");
    }

    #[test]
    fn tool_calls_tolerate_gaps_and_missing_start() {
        let mut calls = ToolCalls::default();
        // Arguments before any start still accumulate; index 1 stays a gap.
        calls.push_args(0, "{}");
        calls.start(2, "call_2", "lookup");
        assert_eq!(calls.records().len(), 3);
        assert_eq!(calls.records()[0].arguments, "{}");
        assert_eq!(calls.records()[1], ToolCallRecord::default());
        assert_eq!(calls.records()[2].name, "lookup");
        assert_eq!(calls.name_for(7), "tool");
    }

    #[test]
    fn tool_args_cap_bounds_each_record() {
        let mut calls = ToolCalls::default();
        calls.start(0, "c", "t");
        let big = "x".repeat(TOOL_ARGS_CAP + 100);
        calls.push_args(0, &big);
        assert_eq!(calls.records()[0].arguments.len(), TOOL_ARGS_CAP);
    }
}
