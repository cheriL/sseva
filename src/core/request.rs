//! Request draft types + body building (no gpui; unit-testable).
//! Host/auth/model live raw in the doc so `{{variable}}` stays renderable (env = V2).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Chat role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DraftMessage {
    pub role: Role,
    pub content: String,
}

/// Generation params. `None` = provider default (omitted from the request body).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
    #[serde(default = "default_stream")]
    pub stream: bool,
}

fn default_stream() -> bool {
    true
}

impl Default for GenParams {
    fn default() -> Self {
        Self {
            temperature: None,
            top_p: None,
            max_tokens: None,
            stop: Vec::new(),
            stream: default_stream(),
        }
    }
}

/// Chat Completions request body from draft data (Raw JSON preview and the runner).
pub fn chat_completions_body(model: &str, messages: &[DraftMessage], params: &GenParams) -> Value {
    let mut body = json!({
        "model": model,
        "messages": messages
            .iter()
            .map(|m| json!({ "role": m.role.as_str(), "content": m.content }))
            .collect::<Vec<_>>(),
        "stream": params.stream,
    });
    if let Some(v) = params.temperature {
        body["temperature"] = json!(v);
    }
    if let Some(v) = params.top_p {
        body["top_p"] = json!(v);
    }
    if let Some(v) = params.max_tokens {
        body["max_tokens"] = json!(v);
    }
    if !params.stop.is_empty() {
        body["stop"] = json!(params.stop);
    }
    if params.stream {
        // Ask the provider for a usage chunk so Metrics can show exact tokens.
        body["stream_options"] = json!({ "include_usage": true });
    }
    body
}

/// Everything the runner needs to execute one request.
#[derive(Clone, Debug)]
pub struct BuiltRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Assemble the full Chat Completions request from a request doc's parts.
pub fn chat_completions_request(
    host: &str,
    auth: &str,
    custom: &[super::library::HeaderRow],
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
) -> BuiltRequest {
    BuiltRequest {
        url: chat_completions_url(host),
        headers: request_headers(auth, custom),
        body: serde_json::to_string(&chat_completions_body(model, messages, params))
            .unwrap_or_default(),
    }
}

/// POST URL for Chat Completions from a base host. A full endpoint or a host
/// already ending in `/v1` is not doubled.
pub fn chat_completions_url(host: &str) -> String {
    let host = host.trim();
    if host.ends_with("/chat/completions") {
        return host.to_string();
    }
    let base = host.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

/// Final request headers: auth (when set) + content type + enabled custom rows.
/// A custom row with a built-in key replaces the built-in.
pub fn request_headers(auth: &str, custom: &[super::library::HeaderRow]) -> Vec<(String, String)> {
    let custom_keys = || {
        custom
            .iter()
            .filter(|h| h.enabled && !h.key.trim().is_empty())
            .map(|h| h.key.trim().to_ascii_lowercase())
    };
    let mut headers = Vec::new();
    if !auth.trim().is_empty() && !custom_keys().any(|k| k == "authorization") {
        headers.push(("Authorization".into(), format!("Bearer {}", auth.trim())));
    }
    if !custom_keys().any(|k| k == "content-type") {
        headers.push(("Content-Type".into(), "application/json".into()));
    }
    for header in custom {
        if header.enabled && !header.key.trim().is_empty() {
            headers.push((header.key.trim().to_string(), header.value.clone()));
        }
    }
    headers
}

/// Parse a Chat Completions body back into draft data (Raw JSON → form).
pub fn parse_chat_completions_body(
    body: &Value,
) -> Result<(String, Vec<DraftMessage>, GenParams), String> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| "model: expected string".to_string())?
        .to_string();
    let raw_messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "messages: expected array".to_string())?;
    let mut messages = Vec::with_capacity(raw_messages.len());
    for (i, message) in raw_messages.iter().enumerate() {
        let role = match message.get("role").and_then(Value::as_str) {
            Some("system") => Role::System,
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            _ => {
                return Err(format!(
                    "messages[{i}].role: expected system|user|assistant"
                ));
            }
        };
        let content = message
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("messages[{i}].content: expected string"))?
            .to_string();
        messages.push(DraftMessage { role, content });
    }
    let mut params = GenParams::default();
    if let Some(v) = body.get("stream") {
        params.stream = v
            .as_bool()
            .ok_or_else(|| "stream: expected bool".to_string())?;
    }
    if let Some(v) = body.get("temperature") {
        params.temperature = Some(
            v.as_f64()
                .ok_or_else(|| "temperature: expected number".to_string())?,
        );
    }
    if let Some(v) = body.get("top_p") {
        params.top_p = Some(
            v.as_f64()
                .ok_or_else(|| "top_p: expected number".to_string())?,
        );
    }
    if let Some(v) = body.get("max_tokens") {
        params.max_tokens = Some(
            v.as_u64()
                .ok_or_else(|| "max_tokens: expected integer".to_string())?,
        );
    }
    if let Some(v) = body.get("stop") {
        params.stop = v
            .as_array()
            .ok_or_else(|| "stop: expected array".to_string())?
            .iter()
            .map(|s| {
                s.as_str()
                    .map(String::from)
                    .ok_or_else(|| "stop: expected strings".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
    }
    Ok((model, messages, params))
}

// ---- Responses -----------------------------------------------------------

/// Responses request body from draft data. Messages map onto typed `input`
/// items (assistant history uses `output_text` parts, the rest `input_text`).
/// `stop` has no Responses equivalent and is dropped; usage arrives in the
/// `response.completed` event without a `stream_options` opt-in.
pub fn responses_body(model: &str, messages: &[DraftMessage], params: &GenParams) -> Value {
    let mut body = json!({
        "model": model,
        "input": messages
            .iter()
            .map(|m| {
                let part_type = if m.role == Role::Assistant {
                    "output_text"
                } else {
                    "input_text"
                };
                json!({
                    "role": m.role.as_str(),
                    "content": [{ "type": part_type, "text": m.content }],
                })
            })
            .collect::<Vec<_>>(),
        "stream": params.stream,
    });
    if let Some(v) = params.temperature {
        body["temperature"] = json!(v);
    }
    if let Some(v) = params.top_p {
        body["top_p"] = json!(v);
    }
    if let Some(v) = params.max_tokens {
        body["max_output_tokens"] = json!(v);
    }
    body
}

/// Assemble the full Responses request from a request doc's parts.
pub fn responses_request(
    host: &str,
    auth: &str,
    custom: &[super::library::HeaderRow],
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
) -> BuiltRequest {
    BuiltRequest {
        url: responses_url(host),
        headers: request_headers(auth, custom),
        body: serde_json::to_string(&responses_body(model, messages, params)).unwrap_or_default(),
    }
}

/// POST URL for Responses from a base host (same shape rules as chat).
pub fn responses_url(host: &str) -> String {
    let host = host.trim();
    if host.ends_with("/responses") {
        return host.to_string();
    }
    let base = host.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/responses")
    } else {
        format!("{base}/v1/responses")
    }
}

/// Parse a Responses body back into draft data (Raw JSON → form).
pub fn parse_responses_body(
    body: &Value,
) -> Result<(String, Vec<DraftMessage>, GenParams), String> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| "model: expected string".to_string())?
        .to_string();
    let raw_input = body
        .get("input")
        .ok_or_else(|| "input: expected array or string".to_string())?;
    let mut messages = Vec::new();
    match raw_input {
        // A bare string is shorthand for one user message.
        Value::String(text) => messages.push(DraftMessage {
            role: Role::User,
            content: text.clone(),
        }),
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let role = match item.get("role").and_then(Value::as_str) {
                    Some("system") => Role::System,
                    Some("user") => Role::User,
                    Some("assistant") => Role::Assistant,
                    Some("developer") => Role::System,
                    _ => {
                        return Err(format!("input[{i}].role: expected system|user|assistant"));
                    }
                };
                let content = item
                    .get("content")
                    .ok_or_else(|| format!("input[{i}].content: expected string or array"))?;
                let text = match content {
                    Value::String(text) => text.clone(),
                    Value::Array(parts) => parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => {
                        return Err(format!("input[{i}].content: expected string or array"));
                    }
                };
                messages.push(DraftMessage {
                    role,
                    content: text,
                });
            }
        }
        _ => return Err("input: expected array or string".to_string()),
    }
    let mut params = GenParams::default();
    if let Some(v) = body.get("stream") {
        params.stream = v
            .as_bool()
            .ok_or_else(|| "stream: expected bool".to_string())?;
    }
    if let Some(v) = body.get("temperature") {
        params.temperature = Some(
            v.as_f64()
                .ok_or_else(|| "temperature: expected number".to_string())?,
        );
    }
    if let Some(v) = body.get("top_p") {
        params.top_p = Some(
            v.as_f64()
                .ok_or_else(|| "top_p: expected number".to_string())?,
        );
    }
    if let Some(v) = body.get("max_output_tokens") {
        params.max_tokens = Some(
            v.as_u64()
                .ok_or_else(|| "max_output_tokens: expected integer".to_string())?,
        );
    }
    Ok((model, messages, params))
}

// ---- protocol dispatch ----------------------------------------------------

use super::protocol::ProtocolKind;

/// Body for the doc's protocol (Raw JSON preview, cURL export, the runner).
pub fn build_body(
    kind: ProtocolKind,
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
) -> Value {
    match kind {
        ProtocolKind::ChatCompletions => chat_completions_body(model, messages, params),
        ProtocolKind::Responses => responses_body(model, messages, params),
    }
}

/// Full request for the doc's protocol.
pub fn build_request(
    kind: ProtocolKind,
    host: &str,
    auth: &str,
    custom: &[super::library::HeaderRow],
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
) -> BuiltRequest {
    match kind {
        ProtocolKind::ChatCompletions => {
            chat_completions_request(host, auth, custom, model, messages, params)
        }
        ProtocolKind::Responses => responses_request(host, auth, custom, model, messages, params),
    }
}

/// URL for the doc's protocol.
pub fn build_url(kind: ProtocolKind, host: &str) -> String {
    match kind {
        ProtocolKind::ChatCompletions => chat_completions_url(host),
        ProtocolKind::Responses => responses_url(host),
    }
}

/// Parse a protocol body back into draft data (Raw JSON → form).
pub fn parse_body(
    kind: ProtocolKind,
    body: &Value,
) -> Result<(String, Vec<DraftMessage>, GenParams), String> {
    match kind {
        ProtocolKind::ChatCompletions => parse_chat_completions_body(body),
        ProtocolKind::Responses => parse_responses_body(body),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: Role, content: &str) -> DraftMessage {
        DraftMessage {
            role,
            content: content.into(),
        }
    }

    #[test]
    fn role_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&Role::System).unwrap(), "\"system\"");
        assert_eq!(serde_json::to_string(&Role::User).unwrap(), "\"user\"");
        assert_eq!(
            serde_json::from_str::<Role>("\"assistant\"").unwrap(),
            Role::Assistant
        );
        assert_eq!(Role::Assistant.as_str(), "assistant");
    }

    #[test]
    fn body_includes_only_set_params() {
        let params = GenParams {
            temperature: Some(0.7),
            top_p: None,
            max_tokens: Some(1024),
            stop: vec!["\n\n".into()],
            stream: true,
        };
        let body = chat_completions_body(
            "glm-4.7",
            &[msg(Role::System, "be brief"), msg(Role::User, "hi")],
            &params,
        );
        assert_eq!(body["model"], "glm-4.7");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "hi");
        assert_eq!(body["temperature"], 0.7);
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["stop"][0], "\n\n");
        assert!(body.get("top_p").is_none());
        assert_eq!(body["stream"], true);
    }

    #[test]
    fn default_params_omit_all_optionals() {
        let body = chat_completions_body("m", &[], &GenParams::default());
        assert_eq!(body["stream"], true);
        for key in ["temperature", "top_p", "max_tokens", "stop"] {
            assert!(body.get(key).is_none(), "{key} should be absent");
        }
    }

    #[test]
    fn stream_options_only_when_streaming() {
        let mut params = GenParams::default();
        assert_eq!(
            chat_completions_body("m", &[], &params)["stream_options"]["include_usage"],
            true
        );
        params.stream = false;
        assert!(
            chat_completions_body("m", &[], &params)
                .get("stream_options")
                .is_none()
        );
    }
}
