//! Protocol layer: normalizes provider streams so UI and metrics stay
//! protocol-agnostic. Request building lives in `core::request` as
//! protocol-specific free functions; a protocol contributes the event decoder.

pub mod chat;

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
/// (M2: Chat Completions; M3: Responses).
pub trait Protocol: Send + Sync {
    fn decode(&self, event: &SseEvent) -> Vec<StreamItem>;
}
