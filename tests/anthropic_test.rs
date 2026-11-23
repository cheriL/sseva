//! Anthropic Messages: typed-event decoding, request building, raw-JSON
//! round-trip.

use serde_json::json;
use sseva::core::curl;
use sseva::core::library::HeaderRow;
use sseva::core::protocol::Protocol as _;
use sseva::core::protocol::ProtocolKind;
use sseva::core::protocol::StreamItem;
use sseva::core::protocol::messages::Anthropic;
use sseva::core::request::{
    ANTHROPIC_VERSION, AuthHeaderKind, DraftMessage, GenParams, Role, anthropic_body,
    anthropic_headers, anthropic_url, build_body, build_request, build_url, parse_anthropic_body,
    parse_body,
};
use sseva::core::sse::SseEvent;

fn typed_event(name: &str, data: serde_json::Value) -> SseEvent {
    let data = data.to_string();
    SseEvent {
        event: Some(name.to_string()),
        raw: format!("event: {name}\ndata: {data}"),
        data,
    }
}

fn data_event(data: &str) -> SseEvent {
    SseEvent {
        event: None,
        raw: format!("data: {data}"),
        data: data.to_string(),
    }
}

#[test]
fn text_delta_decodes() {
    let decoder = Anthropic::default();
    assert_eq!(
        decoder.decode(&typed_event(
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello"}}),
        )),
        vec![StreamItem::Delta("Hello".into())]
    );

    // Empty delta is nothing, not an empty string.
    assert_eq!(
        decoder.decode(&typed_event(
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":""}}),
        )),
        vec![StreamItem::Ignored]
    );

    // Tool-argument JSON fragments decode as ToolArgs for the assembler.
    assert_eq!(
        decoder.decode(&typed_event(
            "content_block_delta",
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"city\":"}}),
        )),
        vec![StreamItem::ToolArgs {
            index: 1,
            fragment: "{\"city\":".into(),
        }]
    );
    // Empty fragments are nothing.
    assert_eq!(
        decoder.decode(&typed_event(
            "content_block_delta",
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":""}}),
        )),
        vec![StreamItem::Ignored]
    );
}

#[test]
fn tool_use_block_decodes() {
    let decoder = Anthropic::default();
    assert_eq!(
        decoder.decode(&typed_event(
            "content_block_start",
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_weather"}}),
        )),
        vec![StreamItem::ToolStart {
            index: 1,
            id: "toolu_1".into(),
            name: "get_weather".into(),
        }]
    );
}

#[test]
fn usage_pair_completes_across_events() {
    let decoder = Anthropic::default();
    // message_start knows the input side; its output_tokens is a placeholder.
    assert_eq!(
        decoder.decode(&typed_event(
            "message_start",
            json!({"type":"message_start","message":{"id":"msg_1","role":"assistant","usage":{"input_tokens":25,"output_tokens":1}}}),
        )),
        vec![StreamItem::Usage {
            prompt_tokens: Some(25),
            completion_tokens: None,
        }]
    );
    // message_delta repeats only the output side — the remembered input
    // completes the pair.
    assert_eq!(
        decoder.decode(&typed_event(
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":57}}),
        )),
        vec![StreamItem::Usage {
            prompt_tokens: Some(25),
            completion_tokens: Some(57),
        }]
    );
    // An event carrying both sides stands on its own.
    assert_eq!(
        decoder.decode(&typed_event(
            "message_delta",
            json!({"type":"message_delta","delta":{},"usage":{"input_tokens":9,"output_tokens":11}}),
        )),
        vec![StreamItem::Usage {
            prompt_tokens: Some(9),
            completion_tokens: Some(11),
        }]
    );
}

#[test]
fn message_stop_and_done_sentinel_end_the_stream() {
    let decoder = Anthropic::default();
    assert_eq!(
        decoder.decode(&typed_event("message_stop", json!({"type":"message_stop"}))),
        vec![StreamItem::Done]
    );
    // Anthropic sends no [DONE]; anthropic-compatible gateways might.
    assert_eq!(
        decoder.decode(&data_event("[DONE]")),
        vec![StreamItem::Done]
    );
}

#[test]
fn error_event_decodes() {
    let decoder = Anthropic::default();
    assert_eq!(
        decoder.decode(&typed_event(
            "error",
            json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
        )),
        vec![StreamItem::Failed("Overloaded".into())]
    );
}

#[test]
fn structural_events_are_ignored() {
    let decoder = Anthropic::default();
    for (name, data) in [
        ("ping", json!({"type":"ping"})),
        (
            "content_block_start",
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        ),
        (
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ),
    ] {
        assert_eq!(
            decoder.decode(&typed_event(name, data)),
            vec![StreamItem::Ignored],
            "{name}"
        );
    }
}

#[test]
fn non_stream_body_assembles_text_and_usage() {
    // The runner feeds the whole JSON body as one event; the body's
    // top-level type is "message".
    let body = json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-mock",
        "content": [
            {"type":"text","text":"The capital of France is "},
            {"type":"text","text":"Paris."},
            {"type":"tool_use","id":"toolu_1","name":"get_weather","input":{"city":"Paris"}}
        ],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 12, "output_tokens": 6}
    });
    assert_eq!(
        Anthropic::default().decode(&data_event(&body.to_string())),
        vec![
            StreamItem::Delta("The capital of France is Paris.".into()),
            StreamItem::ToolStart {
                index: 2,
                id: "toolu_1".into(),
                name: "get_weather".into(),
            },
            StreamItem::ToolArgs {
                index: 2,
                fragment: "{\"city\":\"Paris\"}".into(),
            },
            StreamItem::Usage {
                prompt_tokens: Some(12),
                completion_tokens: Some(6),
            },
        ]
    );
}

#[test]
fn non_stream_failed_body_decodes() {
    let body = json!({
        "type": "error",
        "error": {"type": "authentication_error", "message": "invalid x-api-key"}
    });
    assert_eq!(
        Anthropic::default().decode(&data_event(&body.to_string())),
        vec![StreamItem::Failed("invalid x-api-key".into())]
    );
}

// ---- request building ------------------------------------------------------

fn msg(role: Role, content: &str) -> DraftMessage {
    DraftMessage {
        role,
        content: content.into(),
    }
}

#[test]
fn body_lifts_system_and_maps_params() {
    let params = GenParams {
        temperature: Some(0.5),
        top_p: None,
        max_tokens: None, // required by the API — defaults
        stop: vec!["\n\n".into()],
        stream: true,
    };
    let body = anthropic_body(
        "claude-sonnet-4-5",
        &[
            msg(Role::System, "be brief"),
            msg(Role::User, "hi"),
            msg(Role::Assistant, "hello"),
            msg(Role::System, "stay brief"),
        ],
        &params,
        &[],
    );
    assert_eq!(body["model"], "claude-sonnet-4-5");
    // System messages lift into the top-level param (joined), never inline.
    assert_eq!(body["system"], "be brief\n\nstay brief");
    assert_eq!(
        body["messages"],
        json!([{"role":"user","content":"hi"},{"role":"assistant","content":"hello"}])
    );
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(body["temperature"], 0.5);
    assert_eq!(body["stop_sequences"], json!(["\n\n"]));
    assert_eq!(body["stream"], true);
    for key in ["top_p", "stop"] {
        assert!(body.get(key).is_none(), "{key} should be absent");
    }
}

#[test]
fn body_without_system_or_optionals_is_minimal() {
    let body = anthropic_body(
        "claude-sonnet-4-5",
        &[msg(Role::User, "hi")],
        &GenParams {
            stream: false,
            ..GenParams::default()
        },
        &[],
    );
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(body["stream"], false);
    for key in ["system", "temperature", "top_p", "stop_sequences"] {
        assert!(body.get(key).is_none(), "{key} should be absent");
    }
}

#[test]
fn url_building() {
    assert_eq!(
        anthropic_url("https://api.anthropic.com"),
        "https://api.anthropic.com/v1/messages"
    );
    assert_eq!(
        anthropic_url("https://api.anthropic.com/"),
        "https://api.anthropic.com/v1/messages"
    );
    assert_eq!(
        anthropic_url("https://api.anthropic.com/v1"),
        "https://api.anthropic.com/v1/messages"
    );
    assert_eq!(
        anthropic_url("https://api.anthropic.com/v1/messages"),
        "https://api.anthropic.com/v1/messages"
    );
    assert_eq!(
        anthropic_url("http://localhost:8787"),
        "http://localhost:8787/v1/messages"
    );
}

#[test]
fn headers_pin_the_version_and_honor_overrides() {
    let headers = anthropic_headers(AuthHeaderKind::XApiKey, "sk-ant-1", &[]);
    assert!(headers.contains(&("x-api-key".into(), "sk-ant-1".into())));
    assert!(headers.contains(&("anthropic-version".into(), ANTHROPIC_VERSION.into())));

    // Bearer auth also works — the doc's header choice stands.
    let headers = anthropic_headers(AuthHeaderKind::Authorization, "sk-ant-1", &[]);
    assert!(headers.contains(&("Authorization".into(), "Bearer sk-ant-1".into())));

    // A custom anthropic-version row overrides the pinned one (no duplicate).
    let custom = [HeaderRow {
        key: "anthropic-version".into(),
        value: "2024-01-01".into(),
        enabled: true,
    }];
    let headers = anthropic_headers(AuthHeaderKind::XApiKey, "sk-ant-1", &custom);
    assert_eq!(
        headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("anthropic-version"))
            .count(),
        1
    );
    assert!(headers.contains(&("anthropic-version".into(), "2024-01-01".into())));
}

#[test]
fn parse_roundtrip() {
    let params = GenParams {
        temperature: None,
        top_p: Some(0.9),
        max_tokens: Some(128),
        stop: vec![],
        stream: false,
    };
    let messages = vec![
        msg(Role::System, "be brief"),
        msg(Role::User, "hi"),
        msg(Role::Assistant, "hello"),
    ];
    let body = anthropic_body("claude-sonnet-4-5", &messages, &params, &[]);
    let draft = parse_anthropic_body(&body).expect("round-trip parses");
    assert_eq!(draft.model, "claude-sonnet-4-5");
    assert_eq!(draft.messages, messages);
    assert_eq!(draft.params, params);
}

#[test]
fn parse_accepts_block_content_and_stray_system() {
    let draft = parse_anthropic_body(&json!({
        "model": "claude-sonnet-4-5",
        "system": [{"type":"text","text":"be brief"}],
        "messages": [
            {"role": "user", "content": [
                {"type":"text","text":"what's the weather"},
                {"type":"tool_result","tool_use_id":"toolu_1","content":"21C"}
            ]},
            {"role": "assistant", "content": "let me check"},
            {"role": "system", "content": "stray system"},
        ],
        "max_tokens": 1024,
    }))
    .unwrap();
    assert_eq!(draft.model, "claude-sonnet-4-5");
    // System param + stray system message fold into the leading system
    // message; block arrays join their text blocks (tool_result skipped).
    assert_eq!(
        draft.messages,
        vec![
            msg(Role::System, "be brief\n\nstray system"),
            msg(Role::User, "what's the weather"),
            msg(Role::Assistant, "let me check"),
        ]
    );
    assert_eq!(draft.params.max_tokens, Some(1024));
    assert!(draft.params.stream); // GenParams default
}

#[test]
fn parse_errors() {
    assert!(parse_anthropic_body(&json!({})).is_err());
    assert!(parse_anthropic_body(&json!({"model": "m"})).is_err()); // no messages
    // max_tokens is required on this wire.
    let err = parse_anthropic_body(&json!({"model": "m", "messages": []})).unwrap_err();
    assert!(err.contains("max_tokens"), "got: {err}");
    let err = parse_anthropic_body(&json!({
        "model": "m", "messages": [{"role": "tool", "content": "x"}], "max_tokens": 8
    }))
    .unwrap_err();
    assert!(err.contains("messages[0].role"), "got: {err}");
    let err = parse_anthropic_body(&json!({
        "model": "m", "messages": [], "max_tokens": 8, "temperature": "hot"
    }))
    .unwrap_err();
    assert!(err.contains("temperature"), "got: {err}");
}

#[test]
fn dispatch_by_protocol_kind() {
    let messages = vec![msg(Role::User, "hi")];
    let params = GenParams::default();
    let body = build_body(ProtocolKind::Anthropic, "m", &messages, &params, &[], None);
    assert!(body.get("system").is_none()); // no system message to lift
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(
        build_url(ProtocolKind::Anthropic, "https://x.example"),
        "https://x.example/v1/messages"
    );
    let draft = parse_body(ProtocolKind::Anthropic, &body).unwrap();
    assert_eq!(draft.model, "m");
    assert_eq!(draft.messages, messages);
    assert_eq!(draft.params.max_tokens, Some(4096));
    // The Responses schema (typed `input`) rejects an anthropic body. (The
    // chat schema is a subset here — `messages` parses under both.)
    assert!(parse_body(ProtocolKind::Responses, &body).is_err());
}

#[test]
fn curl_export_uses_messages_url_and_version_header() {
    // Through the real Send chain (build_request) so the asserts cover the
    // header assembly the app uses.
    let mut doc = sseva::core::library::RequestDoc::new("anthropic");
    doc.protocol = ProtocolKind::Anthropic;
    doc.host = "https://api.anthropic.com".into();
    doc.auth = "sk-ant-1".into();
    doc.auth_header = AuthHeaderKind::XApiKey;
    doc.model = "claude-sonnet-4-5".into();
    doc.messages = vec![msg(Role::User, "hi")];
    let built = build_request(&doc);
    assert_eq!(built.url, "https://api.anthropic.com/v1/messages");
    let command = curl::build(
        &built.url,
        &built.headers,
        &built.body,
        &sseva::core::runner::ConnConfig::default(),
    );
    assert!(command.starts_with("curl -N -X POST https://api.anthropic.com/v1/messages"));
    assert!(command.contains("-H 'x-api-key: sk-ant-1'"));
    assert!(command.contains(&format!("-H 'anthropic-version: {ANTHROPIC_VERSION}'")));
}
