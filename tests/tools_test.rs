//! Tool calls + structured outputs: three-protocol decode, wire building,
//! raw-JSON round-trip.

use serde_json::json;
use sseva::core::library::{ResponseFormat, ToolDef};
use sseva::core::protocol::StreamItem;
use sseva::core::protocol::chat::decode_chat;
use sseva::core::protocol::responses::decode_responses;
use sseva::core::request::{
    anthropic_body, build_body, chat_completions_body, parse_anthropic_body,
    parse_chat_completions_body, parse_responses_body, responses_body,
};
use sseva::core::sse::SseEvent;

fn data_event(data: &str) -> SseEvent {
    SseEvent {
        event: None,
        raw: format!("data: {data}"),
        data: data.to_string(),
    }
}

fn chat_event(value: serde_json::Value) -> SseEvent {
    data_event(&value.to_string())
}

fn typed_event(name: &str, data: serde_json::Value) -> SseEvent {
    let data = data.to_string();
    SseEvent {
        event: Some(name.to_string()),
        raw: format!("event: {name}\ndata: {data}"),
        data,
    }
}

fn tool(name: &str, description: &str, parameters: &str, enabled: bool) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: description.into(),
        parameters: parameters.into(),
        enabled,
    }
}

// ---- decoding --------------------------------------------------------------

#[test]
fn chat_streamed_tool_calls_decode() {
    // First fragment carries id + name (arguments may already start).
    assert_eq!(
        decode_chat(&chat_event(json!({
            "choices": [{"index": 0, "finish_reason": null, "delta": {
                "role": "assistant",
                "tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                                "function": {"name": "get_weather", "arguments": ""}}],
            }}],
        }))),
        vec![StreamItem::ToolStart {
            index: 0,
            id: "call_1".into(),
            name: "get_weather".into(),
        }]
    );
    // Later fragments carry only arguments (index-keyed).
    assert_eq!(
        decode_chat(&chat_event(json!({
            "choices": [{"index": 0, "finish_reason": null, "delta": {
                "tool_calls": [{"index": 0, "function": {"arguments": "{\"city\":"}}],
            }}],
        }))),
        vec![StreamItem::ToolArgs {
            index: 0,
            fragment: "{\"city\":".into(),
        }]
    );
    // The finish chunk stays structural.
    assert_eq!(
        decode_chat(&chat_event(json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
        }))),
        vec![StreamItem::Ignored]
    );
    // A first fragment with id + name AND arguments emits both items.
    assert_eq!(
        decode_chat(&chat_event(json!({
            "choices": [{"index": 0, "delta": {
                "tool_calls": [{"index": 1, "id": "call_2",
                                "function": {"name": "lookup", "arguments": "{}"}}],
            }}],
        }))),
        vec![
            StreamItem::ToolStart {
                index: 1,
                id: "call_2".into(),
                name: "lookup".into(),
            },
            StreamItem::ToolArgs {
                index: 1,
                fragment: "{}".into(),
            },
        ]
    );
}

#[test]
fn chat_non_stream_tool_calls_decode() {
    // The complete array has no per-entry index — array position is the call
    // index, so parallel calls do not clobber each other.
    assert_eq!(
        decode_chat(&chat_event(json!({
            "choices": [{"message": {
                "role": "assistant", "content": null,
                "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}},
                    {"id": "call_2", "type": "function",
                     "function": {"name": "lookup", "arguments": "{}"}},
                ],
            }}],
            "usage": {"prompt_tokens": 9, "completion_tokens": 3},
        }))),
        vec![
            StreamItem::ToolStart {
                index: 0,
                id: "call_1".into(),
                name: "get_weather".into(),
            },
            StreamItem::ToolArgs {
                index: 0,
                fragment: "{\"city\":\"Paris\"}".into(),
            },
            StreamItem::ToolStart {
                index: 1,
                id: "call_2".into(),
                name: "lookup".into(),
            },
            StreamItem::ToolArgs {
                index: 1,
                fragment: "{}".into(),
            },
            StreamItem::Usage {
                prompt_tokens: Some(9),
                completion_tokens: Some(3),
            },
        ]
    );
}

#[test]
fn responses_function_call_events_decode() {
    // A function_call output item opens the call (call_id preferred over id).
    assert_eq!(
        decode_responses(&typed_event(
            "response.output_item.added",
            json!({"type":"response.output_item.added","output_index":1,
                   "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"get_weather","arguments":""}}),
        )),
        vec![StreamItem::ToolStart {
            index: 1,
            id: "call_1".into(),
            name: "get_weather".into(),
        }]
    );
    // Message items stay structural (the pre-existing behavior).
    assert_eq!(
        decode_responses(&typed_event(
            "response.output_item.added",
            json!({"type":"response.output_item.added","output_index":0,
                   "item":{"type":"message","role":"assistant","id":"msg_0"}}),
        )),
        vec![StreamItem::Ignored]
    );
    // Argument fragments stream by output_index.
    assert_eq!(
        decode_responses(&typed_event(
            "response.function_call_arguments.delta",
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","output_index":1,"delta":"{\"city\":"}),
        )),
        vec![StreamItem::ToolArgs {
            index: 1,
            fragment: "{\"city\":".into(),
        }]
    );
    // The .done twin repeats the full string — ignored so assembled
    // fragments are not duplicated.
    assert_eq!(
        decode_responses(&typed_event(
            "response.function_call_arguments.done",
            json!({"type":"response.function_call_arguments.done","item_id":"fc_1","output_index":1,"arguments":"{\"city\":\"Paris\"}"}),
        )),
        vec![StreamItem::Ignored]
    );
}

#[test]
fn responses_non_stream_function_call_decodes() {
    let body = json!({
        "output": [
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":"let me check"}]},
            {"type":"function_call","id":"fc_1","call_id":"call_1","name":"get_weather","arguments":"{\"city\":\"Paris\"}"}
        ],
        "usage": {"input_tokens": 10, "output_tokens": 4}
    });
    assert_eq!(
        decode_responses(&data_event(&body.to_string())),
        vec![
            StreamItem::Delta("let me check".into()),
            StreamItem::ToolStart {
                index: 1,
                id: "call_1".into(),
                name: "get_weather".into(),
            },
            StreamItem::ToolArgs {
                index: 1,
                fragment: "{\"city\":\"Paris\"}".into(),
            },
            StreamItem::Usage {
                prompt_tokens: Some(10),
                completion_tokens: Some(4),
            },
        ]
    );
}

// ---- wire building ---------------------------------------------------------

const SCHEMA: &str = r#"{"type":"object","properties":{"city":{"type":"string"}}}"#;

#[test]
fn chat_body_wraps_tools_and_maps_schema() {
    let format = ResponseFormat {
        name: "weather_out".into(),
        strict: true,
        schema: SCHEMA.into(),
    };
    let body = chat_completions_body(
        "gpt-5.2",
        &[],
        &sseva::core::request::GenParams::default(),
        &[
            tool("get_weather", "Current weather", SCHEMA, true),
            tool("disabled", "off", SCHEMA, false), // not sent
            tool("", "no name", SCHEMA, true),      // not sent
            tool("no_args", "", "", true),          // no parameters key
        ],
        Some(&format),
    );
    assert_eq!(
        body["tools"],
        json!([
            {"type":"function","function":{
                "name":"get_weather","description":"Current weather",
                "parameters":{"type":"object","properties":{"city":{"type":"string"}}}}},
            {"type":"function","function":{"name":"no_args"}},
        ])
    );
    assert_eq!(
        body["response_format"],
        json!({
            "type":"json_schema",
            "json_schema":{"name":"weather_out","strict":true,
                           "schema":{"type":"object","properties":{"city":{"type":"string"}}}},
        })
    );
}

#[test]
fn invalid_schema_text_is_not_sent() {
    let body = chat_completions_body(
        "m",
        &[],
        &sseva::core::request::GenParams::default(),
        &[tool("t", "", "not json {", true)],
        None,
    );
    // The tool rides (name is valid) but its parameters key is dropped.
    assert_eq!(body["tools"][0]["function"]["name"], "t");
    assert!(body["tools"][0]["function"].get("parameters").is_none());

    // A structured output whose schema doesn't parse is omitted entirely.
    let format = ResponseFormat {
        name: "out".into(),
        strict: true,
        schema: "}".into(),
    };
    let body = chat_completions_body(
        "m",
        &[],
        &sseva::core::request::GenParams::default(),
        &[],
        Some(&format),
    );
    assert!(body.get("response_format").is_none());
}

#[test]
fn responses_body_tools_flat_and_text_format() {
    let format = ResponseFormat {
        name: "out".into(),
        strict: false,
        schema: "{}".into(),
    };
    let body = responses_body(
        "gpt-5.2",
        &[],
        &sseva::core::request::GenParams::default(),
        &[tool("get_weather", "Current weather", SCHEMA, true)],
        Some(&format),
    );
    assert_eq!(
        body["tools"],
        json!([{"type":"function","name":"get_weather","description":"Current weather",
                "parameters":{"type":"object","properties":{"city":{"type":"string"}}}}]),
        "responses tools are flat — no function wrapper"
    );
    assert_eq!(
        body["text"],
        json!({"format":{"type":"json_schema","name":"out","strict":false,"schema":{}}})
    );
}

#[test]
fn anthropic_body_tools_carry_input_schema() {
    let body = anthropic_body(
        "claude-sonnet-4-5",
        &[],
        &sseva::core::request::GenParams::default(),
        &[
            tool("get_weather", "Current weather", SCHEMA, true),
            // input_schema is required on this wire — invalid text degrades
            // to {} rather than dropping the key.
            tool("no_args", "", "not json {", true),
        ],
    );
    assert_eq!(
        body["tools"],
        json!([
            {"name":"get_weather","description":"Current weather",
             "input_schema":{"type":"object","properties":{"city":{"type":"string"}}}},
            {"name":"no_args","input_schema":{}},
        ])
    );
}

// ---- raw-JSON round-trips ---------------------------------------------------

/// Parsed-back parameters/schema come back as pretty text; compare the JSON
/// the text carries, not its formatting.
fn assert_same_schema(text: &str, expected: &str) {
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text).unwrap(),
        serde_json::from_str::<serde_json::Value>(expected).unwrap(),
        "text: {text}"
    );
}

#[test]
fn chat_parse_roundtrips_tools_and_schema() {
    let format = ResponseFormat {
        name: "out".into(),
        strict: false,
        schema: SCHEMA.into(),
    };
    let body = chat_completions_body(
        "gpt-5.2",
        &[],
        &sseva::core::request::GenParams::default(),
        &[tool("get_weather", "Current weather", SCHEMA, true)],
        Some(&format),
    );
    let draft = parse_chat_completions_body(&body).unwrap();
    assert_eq!(draft.tools.len(), 1);
    assert_eq!(draft.tools[0].name, "get_weather");
    assert_eq!(draft.tools[0].description, "Current weather");
    assert!(draft.tools[0].enabled);
    assert_same_schema(&draft.tools[0].parameters, SCHEMA);
    let back = draft.response_format.unwrap();
    assert_eq!(back.name, "out");
    assert!(!back.strict);
    assert_same_schema(&back.schema, SCHEMA);
}

#[test]
fn chat_parse_skips_non_function_entries() {
    let draft = parse_chat_completions_body(&json!({
        "model": "m",
        "messages": [],
        "tools": [
            {"type":"function","function":{"name":"f","parameters":{"type":"object"}}},
            {"type":"custom_thing"}
        ]
    }))
    .unwrap();
    assert_eq!(draft.tools.len(), 1);
    assert_eq!(draft.tools[0].name, "f");
    assert!(draft.tools[0].parameters.contains("\"type\": \"object\"")); // pretty text
}

#[test]
fn responses_parse_roundtrips_tools_and_schema() {
    let format = ResponseFormat {
        name: "out".into(),
        strict: true,
        schema: SCHEMA.into(),
    };
    let body = responses_body(
        "gpt-5.2",
        &[],
        &sseva::core::request::GenParams::default(),
        &[tool("get_weather", "", SCHEMA, true)],
        Some(&format),
    );
    let draft = parse_responses_body(&body).unwrap();
    assert_eq!(draft.tools.len(), 1);
    assert_eq!(draft.tools[0].name, "get_weather");
    assert!(draft.tools[0].enabled);
    assert_same_schema(&draft.tools[0].parameters, SCHEMA);
    let back = draft.response_format.unwrap();
    assert_eq!(back.name, "out");
    assert!(back.strict);
    assert_same_schema(&back.schema, SCHEMA);
}

#[test]
fn anthropic_parse_roundtrips_tools() {
    let body = anthropic_body(
        "claude-sonnet-4-5",
        &[],
        &sseva::core::request::GenParams::default(),
        &[tool("get_weather", "Current weather", SCHEMA, true)],
    );
    let draft = parse_anthropic_body(&body).unwrap();
    assert_eq!(draft.tools.len(), 1);
    assert_eq!(draft.tools[0].name, "get_weather");
    assert_eq!(draft.tools[0].description, "Current weather");
    assert_same_schema(&draft.tools[0].parameters, SCHEMA);
    assert_eq!(draft.response_format, None, "no such field on this wire");
}

#[test]
fn dispatch_carries_tools_for_every_protocol() {
    let tools = vec![tool("get_weather", "", "{}", true)];
    for kind in [
        sseva::core::protocol::ProtocolKind::ChatCompletions,
        sseva::core::protocol::ProtocolKind::Responses,
        sseva::core::protocol::ProtocolKind::Anthropic,
    ] {
        let body = build_body(
            kind,
            "m",
            &[],
            &sseva::core::request::GenParams::default(),
            &tools,
            None,
        );
        assert!(body.get("tools").is_some(), "{kind:?} must carry tools");
    }
}
