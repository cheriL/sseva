//! OpenAI Chat Completions (`/v1/chat/completions`) event decoding.

use serde_json::Value;

use super::{Protocol, StreamItem};
use crate::core::sse::SseEvent;

/// Chat Completions decoder (`data:` payloads + `[DONE]` sentinel).
#[derive(Clone, Copy, Debug, Default)]
pub struct ChatCompletions;

impl Protocol for ChatCompletions {
    fn decode(&self, event: &SseEvent) -> Vec<StreamItem> {
        decode_chat(event)
    }
}

pub fn decode_chat(event: &SseEvent) -> Vec<StreamItem> {
    if event.data == "[DONE]" {
        return vec![StreamItem::Done];
    }
    let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
        // Keep-alive or non-JSON data; the Raw view still shows it verbatim.
        return vec![StreamItem::Ignored];
    };
    let mut items = Vec::new();
    if let Some(message) = value.pointer("/error/message").and_then(Value::as_str) {
        return vec![StreamItem::Failed(message.to_string())];
    }
    if let Some(choice) = value.pointer("/choices/0") {
        // Streaming: choices[0].delta.content. Non-streaming: choices[0].message.content.
        for key in ["delta", "message"] {
            if let Some(text) = choice
                .pointer(&format!("/{key}/content"))
                .and_then(Value::as_str)
                && !text.is_empty()
            {
                items.push(StreamItem::Delta(text.to_string()));
            }
        }
    }
    if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
        items.push(StreamItem::Usage {
            prompt_tokens: usage.get("prompt_tokens").and_then(Value::as_u64),
            completion_tokens: usage.get("completion_tokens").and_then(Value::as_u64),
        });
    }
    if items.is_empty() {
        items.push(StreamItem::Ignored);
    }
    items
}
