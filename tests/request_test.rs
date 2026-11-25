//! Request-facing core: URL building, header merge, raw-JSON parse round-trip, cURL export.

use serde_json::json;
use sseva::core::curl;
use sseva::core::library::HeaderRow;
use sseva::core::request::{
    AuthHeaderKind, DraftMessage, GenParams, Role, chat_completions_body, chat_completions_url,
    models_url, parse_chat_completions_body, parse_models_body, request_headers,
};
use sseva::core::runner::ConnConfig;

fn header(key: &str, value: &str, enabled: bool) -> HeaderRow {
    HeaderRow {
        key: key.into(),
        value: value.into(),
        enabled,
    }
}

#[test]
fn url_building() {
    assert_eq!(
        chat_completions_url("https://api.deepseek.com"),
        "https://api.deepseek.com/v1/chat/completions"
    );
    assert_eq!(
        chat_completions_url("https://api.openai.com/"),
        "https://api.openai.com/v1/chat/completions"
    );
    // Already has /v1 — don't double it.
    assert_eq!(
        chat_completions_url("https://api.openai.com/v1"),
        "https://api.openai.com/v1/chat/completions"
    );
    // Full endpoint passes through untouched.
    assert_eq!(
        chat_completions_url("https://api.openai.com/v1/chat/completions"),
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(
        chat_completions_url("http://localhost:8787"),
        "http://localhost:8787/v1/chat/completions"
    );
}

#[test]
fn header_merge() {
    // No auth → no Authorization header.
    let headers = request_headers(AuthHeaderKind::default(), "", &[]);
    assert_eq!(
        headers,
        vec![("Content-Type".into(), "application/json".into())]
    );

    // Auth + enabled custom rows appended; disabled and empty-key rows dropped.
    let headers = request_headers(
        AuthHeaderKind::default(),
        "sk-key ",
        &[
            header("X-Trace", "1", true),
            header("X-Off", "2", false),
            header("  ", "3", true),
        ],
    );
    assert_eq!(headers[0], ("Authorization".into(), "Bearer sk-key".into()));
    assert_eq!(
        headers[1],
        ("Content-Type".into(), "application/json".into())
    );
    assert_eq!(headers[2], ("X-Trace".into(), "1".into()));
    assert_eq!(headers.len(), 3);

    // Custom overrides built-ins by key.
    let headers = request_headers(
        AuthHeaderKind::default(),
        "sk-key",
        &[header("content-type", "text/plain", true)],
    );
    assert_eq!(
        headers,
        vec![
            ("Authorization".into(), "Bearer sk-key".into()),
            ("content-type".into(), "text/plain".into()),
        ]
    );
}

#[test]
fn auth_header_kinds() {
    // Bearer scheme for Authorization; raw key for the vendor-specific names.
    assert_eq!(AuthHeaderKind::Authorization.as_str(), "Authorization");
    assert_eq!(
        AuthHeaderKind::Authorization.value_for(" sk-x "),
        "Bearer sk-x"
    );
    for (kind, name) in [
        (AuthHeaderKind::XApiKey, "x-api-key"),
        (AuthHeaderKind::ApiKey, "api-key"),
    ] {
        assert_eq!(kind.as_str(), name);
        assert_eq!(kind.value_for(" sk-x "), "sk-x");
        let headers = request_headers(kind, "sk-x", &[]);
        assert_eq!(headers[0], (name.into(), "sk-x".into()));
    }

    // A custom row with the auth header's name replaces the built-in.
    let headers = request_headers(
        AuthHeaderKind::XApiKey,
        "sk-x",
        &[header("X-API-KEY", "custom", true)],
    );
    assert_eq!(
        headers,
        vec![
            ("Content-Type".into(), "application/json".into()),
            ("X-API-KEY".into(), "custom".into()),
        ]
    );

    // serde stays snake_case; old library.json defaults to Authorization.
    assert_eq!(
        serde_json::to_string(&AuthHeaderKind::XApiKey).unwrap(),
        "\"x_api_key\""
    );
    assert_eq!(
        serde_json::from_str::<AuthHeaderKind>("\"api_key\"").unwrap(),
        AuthHeaderKind::ApiKey
    );
    assert!(
        serde_json::from_str::<AuthHeaderKind>("\"nope\"")
            .unwrap_err()
            .to_string()
            .contains("unknown variant")
    );
}

#[test]
fn models_url_building() {
    assert_eq!(
        models_url("https://api.openai.com"),
        "https://api.openai.com/v1/models"
    );
    assert_eq!(
        models_url("https://api.openai.com/"),
        "https://api.openai.com/v1/models"
    );
    assert_eq!(
        models_url("https://api.openai.com/v1"),
        "https://api.openai.com/v1/models"
    );
    assert_eq!(
        models_url("http://localhost:11434"),
        "http://localhost:11434/v1/models"
    );
    // Full endpoint passes through untouched.
    assert_eq!(
        models_url("https://api.openai.com/v1/models"),
        "https://api.openai.com/v1/models"
    );
}

#[test]
fn models_parse() {
    // OpenAI shape: {"data":[{"id":…}]} — sorted + deduped, non-ids skipped.
    let body = serde_json::json!({
        "data": [
            {"id": "gpt-4o", "object": "model"},
            {"id": "gpt-4o-mini"},
            {"id": "gpt-4o"},
            {"object": "model"},
        ]
    });
    assert_eq!(parse_models_body(&body), ["gpt-4o", "gpt-4o-mini"]);
    // Bare array also accepted; anything else → empty.
    assert_eq!(
        parse_models_body(&serde_json::json!(["nope", {"id": "m1"}])),
        ["m1"]
    );
    assert!(parse_models_body(&serde_json::json!({"error": "x"})).is_empty());
    assert!(parse_models_body(&serde_json::json!("text")).is_empty());
}

#[test]
fn body_parse_roundtrip() {
    let params = GenParams {
        temperature: Some(0.5),
        top_p: None,
        max_tokens: Some(256),
        stop: vec!["\n\n".into()],
        stream: false,
    };
    let messages = vec![
        DraftMessage {
            role: Role::System,
            content: "be brief".into(),
        },
        DraftMessage {
            role: Role::User,
            content: "hi".into(),
        },
    ];
    let body = chat_completions_body("glm-4.7", &messages, &params, &[], None);
    let draft = parse_chat_completions_body(&body).expect("round-trip parses");
    assert_eq!(draft.model, "glm-4.7");
    assert_eq!(draft.messages, messages);
    assert_eq!(draft.params, params);
    assert!(draft.tools.is_empty());
    assert_eq!(draft.response_format, None);
}

#[test]
fn body_parse_errors() {
    assert!(parse_chat_completions_body(&json!({})).is_err());
    assert!(parse_chat_completions_body(&json!({"model": "m"})).is_err());
    let bad_role = json!({"model": "m", "messages": [{"role": "tool", "content": "x"}]});
    let err = parse_chat_completions_body(&bad_role).unwrap_err();
    assert!(err.contains("messages[0].role"), "got: {err}");
    let bad_type = json!({"model": "m", "messages": [], "temperature": "hot"});
    assert!(
        parse_chat_completions_body(&bad_type)
            .unwrap_err()
            .contains("temperature")
    );
}

#[test]
fn curl_export() {
    let params = GenParams::default();
    let messages = vec![DraftMessage {
        role: Role::User,
        content: "what's up?".into(),
    }];
    let doc_headers = [header("X-Trace", "a b", true)];
    let url = chat_completions_url("https://api.deepseek.com");
    let body = serde_json::to_string(&chat_completions_body(
        "deepseek-chat",
        &messages,
        &params,
        &[],
        None,
    ))
    .unwrap();

    // Masked variant.
    let masked = curl::build(
        &url,
        &request_headers(
            AuthHeaderKind::default(),
            &curl::mask_secret("sk-1234567890"),
            &doc_headers,
        ),
        &body,
        &ConnConfig::default(),
    );
    assert!(masked.starts_with("curl -N -X POST https://api.deepseek.com/v1/chat/completions"));
    assert!(masked.contains("-H 'Authorization: Bearer sk-1••••'"));
    assert!(masked.contains("-H 'Content-Type: application/json'"));
    assert!(masked.contains("-H 'X-Trace: a b'"));
    // Body's apostrophe is POSIX-escaped inside the quotes.
    let escaped_body = body.replace('\'', "'\\''");
    assert!(
        masked.contains(&format!("-d '{escaped_body}'")),
        "body quoted verbatim: {masked}"
    );

    // Real key, values with quotes survive quoting.
    let real = curl::build(
        &url,
        &request_headers(AuthHeaderKind::default(), "sk-1234567890", &[]),
        &body,
        &ConnConfig::default(),
    );
    assert!(real.contains("-H 'Authorization: Bearer sk-1234567890'"));
}

#[test]
fn curl_command_parses_back_with_shell_words() {
    // Guarantee the exported command re-parses into the same pieces (POSIX rules).
    let body =
        r#"{"model":"m","messages":[{"role":"user","content":"it's \"quoted\""}],"stream":true}"#;
    let command = curl::build(
        "https://api.openai.com/v1/chat/completions",
        &request_headers(AuthHeaderKind::default(), "sk-abc", &[]),
        body,
        &ConnConfig::default(),
    );
    let words = shell_words::split(&command).unwrap();
    assert_eq!(words[0], "curl");
    assert_eq!(words[1], "-N");
    assert_eq!(words[4], "https://api.openai.com/v1/chat/completions");
    assert_eq!(words[6], "Authorization: Bearer sk-abc");
    assert_eq!(words.last().unwrap(), body);
}

#[test]
fn prompt_token_estimate_counts_what_rides_the_request() {
    use sseva::core::library::{RequestDoc, ResponseFormat, ToolDef};
    use sseva::core::request::{DraftMessage, Role, estimate_prompt_tokens};

    let mut doc = RequestDoc::new("estimate");
    // Nothing to send yet.
    assert_eq!(estimate_prompt_tokens(&doc), 0);

    // One message: 12 ASCII bytes → 3 tokens, plus 4 framing + 3 reply primer.
    doc.messages.push(DraftMessage {
        role: Role::User,
        content: "Hello world!".into(),
    });
    assert_eq!(estimate_prompt_tokens(&doc), 3 + 4 + 3);

    // CJK counts its UTF-8 bytes (3 per char), not its chars: 8 chars = 24
    // bytes → 6 tokens, where a chars/4 estimate would read 2.
    doc.messages[0].content = "今天天气怎么样？".into();
    assert_eq!(estimate_prompt_tokens(&doc), 3 + 4 + 6);

    // Tools count only when they ride (enabled + named), schema text only
    // while it parses — the same rules as the body builder.
    doc.tools.push(ToolDef {
        name: " get_weather ".into(),              // trimmed: 11 bytes → 3
        description: "Current weather".into(),     // 15 bytes → 4
        parameters: r#"{"type":"object"}"#.into(), // 20 bytes compact → 5
        enabled: true,
    });
    doc.tools.push(ToolDef {
        name: "disabled".into(),
        description: "never counted".into(),
        parameters: "{}".into(),
        enabled: false,
    });
    doc.tools.push(ToolDef {
        name: "   ".into(),
        description: "never counted either".into(),
        parameters: "{}".into(),
        enabled: true,
    });
    let tool_tokens = 3 + 4 + 6 + 3 + 4 + 5;
    assert_eq!(estimate_prompt_tokens(&doc), tool_tokens);

    // Unparseable schema text is not sent — and not counted.
    doc.tools[0].parameters = "{not json".into();
    assert_eq!(estimate_prompt_tokens(&doc), tool_tokens - 5);

    // Structured output: the schema rides when it parses.
    doc.response_format = Some(ResponseFormat {
        name: "out".into(),
        strict: true,
        schema: "{ broken".into(),
    });
    assert_eq!(estimate_prompt_tokens(&doc), tool_tokens - 5);
    doc.response_format.as_mut().unwrap().schema = r#"{"a":1}"#.into(); // 7 bytes → 2
    assert_eq!(estimate_prompt_tokens(&doc), tool_tokens - 5 + 2);
}
