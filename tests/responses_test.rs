//! Responses API: typed-event decoding, request building, raw-JSON round-trip.

use serde_json::json;
use sseva::core::curl;
use sseva::core::protocol::ProtocolKind;
use sseva::core::protocol::responses::decode_responses;
use sseva::core::request::{
    AuthHeaderKind, DraftMessage, GenParams, Role, build_body, build_url, parse_body,
    parse_responses_body, request_headers, responses_body, responses_url,
};
use sseva::core::runner::ConnConfig;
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
fn delta_event_decodes() {
    let items = decode_responses(&typed_event(
        "response.output_text.delta",
        json!({"type":"response.output_text.delta","item_id":"msg_0","output_index":0,"content_index":0,"delta":"Hello"}),
    ));
    assert_eq!(
        items,
        vec![sseva::core::protocol::StreamItem::Delta("Hello".into())]
    );

    // Empty delta is nothing, not an empty string.
    let items = decode_responses(&typed_event(
        "response.output_text.delta",
        json!({"type":"response.output_text.delta","delta":""}),
    ));
    assert_eq!(items, vec![sseva::core::protocol::StreamItem::Ignored]);
}

#[test]
fn done_sentinel_decodes() {
    assert_eq!(
        decode_responses(&data_event("[DONE]")),
        vec![sseva::core::protocol::StreamItem::Done]
    );
}

#[test]
fn completed_event_maps_usage() {
    let items = decode_responses(&typed_event(
        "response.completed",
        json!({"type":"response.completed","response":{"id":"r","status":"completed","usage":{"input_tokens":28,"output_tokens":57,"total_tokens":85}}}),
    ));
    assert_eq!(
        items,
        vec![sseva::core::protocol::StreamItem::Usage {
            prompt_tokens: Some(28),
            completion_tokens: Some(57),
        }]
    );

    // Incomplete still reports what was generated.
    let items = decode_responses(&typed_event(
        "response.incomplete",
        json!({"type":"response.incomplete","response":{"usage":{"input_tokens":3,"output_tokens":9,"total_tokens":12}}}),
    ));
    assert_eq!(
        items,
        vec![sseva::core::protocol::StreamItem::Usage {
            prompt_tokens: Some(3),
            completion_tokens: Some(9),
        }]
    );
}

#[test]
fn failed_and_error_events_decode() {
    let items = decode_responses(&typed_event(
        "response.failed",
        json!({"type":"response.failed","response":{"status":"failed","error":{"code":"server_error","message":"generation failed"}}}),
    ));
    assert_eq!(
        items,
        vec![sseva::core::protocol::StreamItem::Failed(
            "generation failed".into()
        )]
    );

    let items = decode_responses(&typed_event(
        "error",
        json!({"type":"error","code":"rate_limit_exceeded","message":"limit reached","param":null}),
    ));
    assert_eq!(
        items,
        vec![sseva::core::protocol::StreamItem::Failed(
            "limit reached".into()
        )]
    );
}

#[test]
fn structural_events_are_ignored() {
    for name in [
        "response.created",
        "response.in_progress",
        "response.output_item.added",
        "response.content_part.added",
        "response.output_text.done",
        "response.output_item.done",
    ] {
        let items = decode_responses(&typed_event(
            name,
            json!({"type": name, "sequence_number": 1}),
        ));
        assert_eq!(
            items,
            vec![sseva::core::protocol::StreamItem::Ignored],
            "{name}"
        );
    }
}

#[test]
fn non_stream_body_assembles_text_and_usage() {
    // The runner feeds the whole JSON body as one event with no `type` field.
    let body = json!({
        "id": "resp_1", "object": "response", "status": "completed",
        "output": [
            {"type":"reasoning","summary":[]},
            {"type":"message","role":"assistant","content":[
                {"type":"output_text","text":"The capital of France is ","annotations":[]},
                {"type":"output_text","text":"Paris."}
            ]}
        ],
        "usage": {"input_tokens": 12, "output_tokens": 6, "total_tokens": 18}
    });
    let items = decode_responses(&data_event(&body.to_string()));
    assert_eq!(
        items,
        vec![
            sseva::core::protocol::StreamItem::Delta("The capital of France is Paris.".into()),
            sseva::core::protocol::StreamItem::Usage {
                prompt_tokens: Some(12),
                completion_tokens: Some(6),
            },
        ]
    );
}

#[test]
fn non_stream_failed_body_decodes() {
    let body = json!({
        "id": "resp_1", "object": "response", "status": "failed",
        "output": [],
        "error": {"code": "invalid_prompt", "message": "bad prompt"}
    });
    let items = decode_responses(&data_event(&body.to_string()));
    assert_eq!(
        items,
        vec![sseva::core::protocol::StreamItem::Failed(
            "bad prompt".into()
        )]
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
fn body_maps_messages_to_typed_input() {
    let params = GenParams {
        temperature: Some(0.5),
        top_p: None,
        max_tokens: Some(256),
        stop: vec!["\n\n".into()], // no Responses equivalent — dropped
        stream: true,
    };
    let body = responses_body(
        "gpt-5.2",
        &[
            msg(Role::System, "be brief"),
            msg(Role::User, "hi"),
            msg(Role::Assistant, "hello"),
        ],
        &params,
        &[],
        None,
    );
    assert_eq!(body["model"], "gpt-5.2");
    assert_eq!(body["input"][0]["role"], "system");
    assert_eq!(body["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(body["input"][0]["content"][0]["text"], "be brief");
    assert_eq!(body["input"][2]["content"][0]["type"], "output_text");
    assert_eq!(body["max_output_tokens"], 256);
    assert_eq!(body["temperature"], 0.5);
    assert_eq!(body["stream"], true);
    for key in [
        "top_p",
        "stop",
        "max_tokens",
        "stream_options",
        "instructions",
    ] {
        assert!(body.get(key).is_none(), "{key} should be absent");
    }
}

#[test]
fn url_building() {
    assert_eq!(
        responses_url("https://api.openai.com"),
        "https://api.openai.com/v1/responses"
    );
    assert_eq!(
        responses_url("https://api.openai.com/"),
        "https://api.openai.com/v1/responses"
    );
    assert_eq!(
        responses_url("https://api.openai.com/v1"),
        "https://api.openai.com/v1/responses"
    );
    assert_eq!(
        responses_url("https://api.openai.com/v1/responses"),
        "https://api.openai.com/v1/responses"
    );
    assert_eq!(
        responses_url("http://localhost:8787"),
        "http://localhost:8787/v1/responses"
    );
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
    let messages = vec![msg(Role::User, "hi"), msg(Role::Assistant, "hello")];
    let body = responses_body("gpt-5.2", &messages, &params, &[], None);
    let draft = parse_responses_body(&body).expect("round-trip parses");
    assert_eq!(draft.model, "gpt-5.2");
    assert_eq!(draft.messages, messages);
    assert_eq!(draft.params, params);
}

#[test]
fn parse_accepts_string_input_and_developer_role() {
    let draft = parse_responses_body(&json!({
        "model": "gpt-5.2",
        "input": "hello there",
    }))
    .unwrap();
    assert_eq!(draft.model, "gpt-5.2");
    assert_eq!(
        draft.messages,
        vec![msg(Role::User, "hello there")],
        "bare string input = one user message"
    );
    assert_eq!(draft.params, GenParams::default());

    let draft = parse_responses_body(&json!({
        "model": "m",
        "input": [
            {"role": "developer", "content": "sys"},
            {"role": "user", "content": [{"type": "input_text", "text": "a"}, {"type": "input_image", "image_url": "x"}]},
        ]
    }))
    .unwrap();
    assert_eq!(
        draft.messages,
        vec![msg(Role::System, "sys"), msg(Role::User, "a")],
        "developer folds to system; parts without text are skipped"
    );
}

#[test]
fn parse_errors() {
    assert!(parse_responses_body(&json!({})).is_err());
    assert!(parse_responses_body(&json!({"model": "m", "input": 5})).is_err());
    let err =
        parse_responses_body(&json!({"model": "m", "input": [{"role": "tool"}]})).unwrap_err();
    assert!(err.contains("input[0].role"), "got: {err}");
    let err = parse_responses_body(&json!({"model": "m", "input": [], "temperature": "hot"}))
        .unwrap_err();
    assert!(err.contains("temperature"), "got: {err}");
    let err = parse_responses_body(&json!({
        "model": "m", "input": [], "max_output_tokens": 1.5
    }))
    .unwrap_err();
    assert!(err.contains("max_output_tokens"), "got: {err}");
}

#[test]
fn dispatch_by_protocol_kind() {
    let messages = vec![msg(Role::User, "hi")];
    let params = GenParams::default();

    // Bodies.
    assert!(
        build_body(
            ProtocolKind::ChatCompletions,
            "m",
            &messages,
            &params,
            &[],
            None
        )
        .get("messages")
        .is_some()
    );
    assert!(
        build_body(ProtocolKind::Responses, "m", &messages, &params, &[], None)
            .get("input")
            .is_some()
    );

    // URLs.
    assert_eq!(
        build_url(ProtocolKind::ChatCompletions, "https://x.example"),
        "https://x.example/v1/chat/completions"
    );
    assert_eq!(
        build_url(ProtocolKind::Responses, "https://x.example"),
        "https://x.example/v1/responses"
    );

    // Parse-back picks the schema that matches the body.
    let chat_body = build_body(
        ProtocolKind::ChatCompletions,
        "m",
        &messages,
        &params,
        &[],
        None,
    );
    assert!(parse_body(ProtocolKind::ChatCompletions, &chat_body).is_ok());
    assert!(parse_body(ProtocolKind::Responses, &chat_body).is_err());
}

#[test]
fn curl_export_uses_responses_url() {
    let messages = vec![msg(Role::User, "hi")];
    let params = GenParams::default();
    let body =
        serde_json::to_string(&responses_body("gpt-5.2", &messages, &params, &[], None)).unwrap();
    let command = curl::build(
        &responses_url("https://api.openai.com"),
        &request_headers(AuthHeaderKind::default(), "sk-abc", &[]),
        &body,
        &ConnConfig::default(),
    );
    assert!(command.starts_with("curl -N -X POST https://api.openai.com/v1/responses"));
    assert!(command.contains("-H 'Authorization: Bearer sk-abc'"));
}
