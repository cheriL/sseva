//! OpenAI Responses (`/v1/responses`) event decoding: typed `event:` lines
//! whose JSON payloads carry a mirroring `type` field.

use serde_json::Value;

use super::{Protocol, StreamItem};
use crate::core::sse::SseEvent;

/// Responses decoder (`response.*` typed events + `[DONE]` sentinel).
#[derive(Clone, Copy, Debug, Default)]
pub struct Responses;

impl Protocol for Responses {
    fn decode(&self, event: &SseEvent) -> Vec<StreamItem> {
        decode_responses(event)
    }
}

pub fn decode_responses(event: &SseEvent) -> Vec<StreamItem> {
    if event.data == "[DONE]" {
        return vec![StreamItem::Done];
    }
    let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
        // Keep-alive or non-JSON data; the Raw view still shows it verbatim.
        return vec![StreamItem::Ignored];
    };
    // Wire payloads mirror the `event:` name in a `type` field; prefer the
    // payload (it is what the spec keys on) and fall back to the SSE field.
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .or(event.event.as_deref());
    match kind {
        Some("response.output_text.delta") => match value.get("delta").and_then(Value::as_str) {
            Some(text) if !text.is_empty() => vec![StreamItem::Delta(text.to_string())],
            _ => vec![StreamItem::Ignored],
        },
        // A function_call output item opens a tool call (`call_id` is the
        // handle echoed back in follow-up requests; older wires carry `id`).
        Some("response.output_item.added") => {
            match value.pointer("/item/type").and_then(Value::as_str) {
                Some("function_call") => vec![StreamItem::ToolStart {
                    index: value
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize,
                    id: value
                        .pointer("/item/call_id")
                        .or_else(|| value.pointer("/item/id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name: value
                        .pointer("/item/name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                }],
                _ => vec![StreamItem::Ignored],
            }
        }
        // Argument fragments; the `.done` twin carries the full string again
        // and stays Ignored so assembled fragments are not duplicated.
        Some("response.function_call_arguments.delta") => {
            match value.get("delta").and_then(Value::as_str) {
                Some(fragment) if !fragment.is_empty() => vec![StreamItem::ToolArgs {
                    index: value
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize,
                    fragment: fragment.to_string(),
                }],
                _ => vec![StreamItem::Ignored],
            }
        }
        // Terminal states carry the final response object; usage (when the
        // provider reports it) maps input/output onto prompt/completion.
        Some("response.completed") | Some("response.incomplete") => {
            vec![usage_item(value.pointer("/response/usage"))]
        }
        Some("response.failed") => {
            let error = value.pointer("/response/error");
            let message = error
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .or_else(|| error.and_then(|e| e.get("code")).and_then(Value::as_str))
                .unwrap_or("response failed");
            vec![StreamItem::Failed(message.to_string())]
        }
        Some("error") => {
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| value.get("code").and_then(Value::as_str))
                .unwrap_or("stream error");
            vec![StreamItem::Failed(message.to_string())]
        }
        // Non-streaming pseudo-event (the runner feeds the whole body as one
        // event with no `type`): assemble output_text parts like deltas.
        None => decode_non_stream(&value),
        // Structural events (created, in_progress, output_item.*, content_part.*,
        // output_text.done, …) stay visible in Timeline/Raw but render nothing.
        Some(_) => vec![StreamItem::Ignored],
    }
}

/// Non-streaming response body: `output[].content[].text` where the part type
/// is `output_text`, `function_call` output items as complete tool calls, plus
/// usage. A `failed` status surfaces the error.
fn decode_non_stream(value: &Value) -> Vec<StreamItem> {
    if value.pointer("/error/message").is_some() {
        let message = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("response failed");
        return vec![StreamItem::Failed(message.to_string())];
    }
    let mut items = Vec::new();
    let mut text = String::new();
    for (index, item) in value
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                for part in item
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if part.get("type").and_then(Value::as_str) == Some("output_text")
                        && let Some(chunk) = part.get("text").and_then(Value::as_str)
                    {
                        text.push_str(chunk);
                    }
                }
            }
            Some("function_call") => {
                items.push(StreamItem::ToolStart {
                    index,
                    id: item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
                if let Some(args) = item.get("arguments").and_then(Value::as_str)
                    && !args.is_empty()
                {
                    items.push(StreamItem::ToolArgs {
                        index,
                        fragment: args.to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    if !text.is_empty() {
        items.insert(0, StreamItem::Delta(text));
    }
    if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
        items.push(usage_item(Some(usage)));
    }
    if items.is_empty() {
        items.push(StreamItem::Ignored);
    }
    items
}

/// Responses usage: `input_tokens`/`output_tokens` onto the normalized
/// prompt/completion pair (`total_tokens` is derivable and dropped).
fn usage_item(usage: Option<&Value>) -> StreamItem {
    let usage = usage.unwrap_or(&Value::Null);
    StreamItem::Usage {
        prompt_tokens: usage.get("input_tokens").and_then(Value::as_u64),
        completion_tokens: usage.get("output_tokens").and_then(Value::as_u64),
    }
}
