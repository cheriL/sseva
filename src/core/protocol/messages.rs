//! Anthropic Messages (`/v1/messages`) event decoding: typed `event:` lines
//! (`message_start`, `content_block_delta`, `message_delta`, `message_stop`).
//! Terminal state is the `message_stop` event — Anthropic sends no `[DONE]`
//! sentinel (one is still honored for anthropic-compatible gateways).

use std::sync::Mutex;

use serde_json::Value;

use super::{Protocol, StreamItem};
use crate::core::sse::SseEvent;

/// Anthropic Messages decoder. Stateful: `input_tokens` arrives in
/// `message_start` but the final usage (in `message_delta`) may repeat only
/// `output_tokens` — the remembered value completes the pair.
#[derive(Debug, Default)]
pub struct Anthropic {
    input_tokens: Mutex<Option<u64>>,
}

impl Anthropic {
    fn remember_input(&self, usage: &Value) -> Option<u64> {
        let input = usage.get("input_tokens").and_then(Value::as_u64);
        if input.is_some() {
            *self.input_tokens.lock().unwrap() = input;
        }
        input
    }

    /// Usage item with the input side filled from memory when the event
    /// repeats only the output side (`input_tokens`/`output_tokens` map onto
    /// the normalized prompt/completion pair).
    fn usage_item(&self, usage: Option<&Value>) -> StreamItem {
        let usage = usage.unwrap_or(&Value::Null);
        let input = self
            .remember_input(usage)
            .or(*self.input_tokens.lock().unwrap());
        StreamItem::Usage {
            prompt_tokens: input,
            completion_tokens: usage.get("output_tokens").and_then(Value::as_u64),
        }
    }
}

impl Protocol for Anthropic {
    fn decode(&self, event: &SseEvent) -> Vec<StreamItem> {
        if event.data == "[DONE]" {
            return vec![StreamItem::Done];
        }
        let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
            // Keep-alive or non-JSON data; the Raw view still shows it verbatim.
            return vec![StreamItem::Ignored];
        };
        // Wire payloads mirror the `event:` name in a `type` field; a
        // top-level "message" only occurs in a non-streaming body (the
        // runner's one pseudo-event).
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .or(event.event.as_deref());
        match kind {
            Some("content_block_delta") => {
                // text deltas render; input_json_delta (tool args) is item-2
                // territory — visible in Timeline/Raw until then.
                match value.pointer("/delta/type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        match value.pointer("/delta/text").and_then(Value::as_str) {
                            Some(text) if !text.is_empty() => {
                                vec![StreamItem::Delta(text.to_string())]
                            }
                            _ => vec![StreamItem::Ignored],
                        }
                    }
                    _ => vec![StreamItem::Ignored],
                }
            }
            // Input tokens are known up front — report that side early so
            // live Metrics shows exact prompt tokens while streaming (the
            // start's `output_tokens: 1` is a placeholder, not a count).
            Some("message_start") => {
                let input =
                    self.remember_input(value.pointer("/message/usage").unwrap_or(&Value::Null));
                vec![StreamItem::Usage {
                    prompt_tokens: input,
                    completion_tokens: None,
                }]
            }
            // Final usage rides the last delta event before message_stop.
            Some("message_delta") => vec![self.usage_item(value.get("usage"))],
            Some("message_stop") => vec![StreamItem::Done],
            Some("error") => {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| value.pointer("/error/type").and_then(Value::as_str))
                    .unwrap_or("stream error");
                vec![StreamItem::Failed(message.to_string())]
            }
            Some("message") => decode_non_stream(&value),
            // Structural events (ping, content_block_start/stop, tool_use
            // blocks, …) stay visible in Timeline/Raw but render nothing.
            Some(_) => vec![StreamItem::Ignored],
            None => vec![StreamItem::Ignored],
        }
    }
}

/// Non-streaming response body: concat `content[]` text blocks + usage.
fn decode_non_stream(value: &Value) -> Vec<StreamItem> {
    if value.pointer("/error/message").is_some() {
        let message = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return vec![StreamItem::Failed(message.to_string())];
    }
    let mut items = Vec::new();
    let mut text = String::new();
    for block in value
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if block.get("type").and_then(Value::as_str) == Some("text")
            && let Some(chunk) = block.get("text").and_then(Value::as_str)
        {
            text.push_str(chunk);
        }
    }
    if !text.is_empty() {
        items.push(StreamItem::Delta(text));
    }
    if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
        items.push(StreamItem::Usage {
            prompt_tokens: usage.get("input_tokens").and_then(Value::as_u64),
            completion_tokens: usage.get("output_tokens").and_then(Value::as_u64),
        });
    }
    if items.is_empty() {
        items.push(StreamItem::Ignored);
    }
    items
}
