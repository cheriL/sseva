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
    /// Stream finished (`[DONE]` sentinel / typed completed event).
    Done,
    /// Provider-reported failure inside an otherwise-open stream.
    Failed(String),
    /// Received but not rendered (role-only chunk, finish_reason, unknowns).
    Ignored,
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
}
