//! Request-facing core: URL building, header merge, raw-JSON parse round-trip, cURL export.

use serde_json::json;
use sseva::core::curl;
use sseva::core::library::HeaderRow;
use sseva::core::request::{
    DraftMessage, GenParams, Role, chat_completions_body, chat_completions_headers,
    chat_completions_url, parse_chat_completions_body,
};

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
    let headers = chat_completions_headers("", &[]);
    assert_eq!(
        headers,
        vec![("Content-Type".into(), "application/json".into())]
    );

    // Auth + enabled custom rows appended; disabled and empty-key rows dropped.
    let headers = chat_completions_headers(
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
    let headers = chat_completions_headers("sk-key", &[header("content-type", "text/plain", true)]);
    assert_eq!(
        headers,
        vec![
            ("Authorization".into(), "Bearer sk-key".into()),
            ("content-type".into(), "text/plain".into()),
        ]
    );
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
    let body = chat_completions_body("glm-4.7", &messages, &params);
    let (model, back_messages, back_params) =
        parse_chat_completions_body(&body).expect("round-trip parses");
    assert_eq!(model, "glm-4.7");
    assert_eq!(back_messages, messages);
    assert_eq!(back_params, params);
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
    let body =
        serde_json::to_string(&chat_completions_body("deepseek-chat", &messages, &params)).unwrap();

    // Masked variant.
    let masked = curl::build(
        &url,
        &chat_completions_headers(&curl::mask_secret("sk-1234567890"), &doc_headers),
        &body,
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
    let real = curl::build(&url, &chat_completions_headers("sk-1234567890", &[]), &body);
    assert!(real.contains("-H 'Authorization: Bearer sk-1234567890'"));
}

#[test]
fn curl_command_parses_back_with_shell_words() {
    // Guarantee the exported command re-parses into the same pieces (POSIX rules).
    let body =
        r#"{"model":"m","messages":[{"role":"user","content":"it's \"quoted\""}],"stream":true}"#;
    let command = curl::build(
        "https://api.openai.com/v1/chat/completions",
        &chat_completions_headers("sk-abc", &[]),
        body,
    );
    let words = shell_words::split(&command).unwrap();
    assert_eq!(words[0], "curl");
    assert_eq!(words[1], "-N");
    assert_eq!(words[4], "https://api.openai.com/v1/chat/completions");
    assert_eq!(words[6], "Authorization: Bearer sk-abc");
    assert_eq!(words.last().unwrap(), body);
}
