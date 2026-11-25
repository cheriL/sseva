//! Request draft types + body building (no gpui; unit-testable).
//! Host/auth/model live raw in the doc so `{{variable}}` stays renderable (env = V2).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::library::{ResponseFormat, ToolDef};
use super::metrics::estimate_tokens;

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

/// Which header carries the API key (the Headers tab's built-in auth row).
/// `Authorization` uses the Bearer scheme; the others send the key as-is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthHeaderKind {
    #[default]
    Authorization,
    XApiKey,
    ApiKey,
}

impl AuthHeaderKind {
    /// Header name (also the dropdown label).
    pub fn as_str(self) -> &'static str {
        match self {
            AuthHeaderKind::Authorization => "Authorization",
            AuthHeaderKind::XApiKey => "x-api-key",
            AuthHeaderKind::ApiKey => "api-key",
        }
    }

    /// Header value for a raw key.
    pub fn value_for(self, key: &str) -> String {
        match self {
            AuthHeaderKind::Authorization => format!("Bearer {}", key.trim()),
            AuthHeaderKind::XApiKey | AuthHeaderKind::ApiKey => key.trim().to_string(),
        }
    }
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

/// Chat Completions request body from draft data (Raw JSON preview and the
/// runner). Tools ride as `tools[].function`; the structured-output schema as
/// `response_format.json_schema`.
pub fn chat_completions_body(
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
    tools: &[ToolDef],
    response_format: Option<&ResponseFormat>,
) -> Value {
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
    let tools = chat_tools(tools);
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if let Some((name, strict, schema)) = format_parts(response_format) {
        body["response_format"] = json!({
            "type": "json_schema",
            "json_schema": { "name": name, "strict": strict, "schema": schema },
        });
    }
    body
}

/// Chat wire shape: `{"type":"function","function":{name,description?,parameters?}}`.
fn chat_tools(tools: &[ToolDef]) -> Vec<Value> {
    sendable_tools(tools)
        .map(|tool| {
            let mut function = json!({ "name": tool.name.trim() });
            if !tool.description.trim().is_empty() {
                function["description"] = json!(tool.description.trim());
            }
            if let Some(schema) = parse_schema(&tool.parameters) {
                function["parameters"] = schema;
            }
            json!({ "type": "function", "function": function })
        })
        .collect()
}

/// The structured-output fields shared by `response_format` (chat) and
/// `text.format` (responses); None while the schema text doesn't parse.
fn format_parts(response_format: Option<&ResponseFormat>) -> Option<(String, bool, Value)> {
    let format = response_format?;
    Some((
        format.name.trim().to_string(),
        format.strict,
        parse_schema(&format.schema)?,
    ))
}

/// Everything the runner needs to execute one request.
#[derive(Clone, Debug)]
pub struct BuiltRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Draft data parsed back out of a protocol body (Raw JSON → form).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedBody {
    pub model: String,
    pub messages: Vec<DraftMessage>,
    pub params: GenParams,
    pub tools: Vec<ToolDef>,
    pub response_format: Option<ResponseFormat>,
}

// ---- tools & structured outputs -------------------------------------------

/// JSON Schema text → wire value. Empty or invalid text is not sent — the
/// editors flag invalid text so the omission is never silent.
fn parse_schema(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        serde_json::from_str(text).ok()
    }
}

/// Wire value → JSON Schema text for the editors (pretty = readable diffs).
fn schema_text(schema: &Value) -> String {
    serde_json::to_string_pretty(schema).unwrap_or_default()
}

/// Tools that actually ride the request: enabled, with a name.
fn sendable_tools(tools: &[ToolDef]) -> impl Iterator<Item = &ToolDef> {
    tools
        .iter()
        .filter(|tool| tool.enabled && !tool.name.trim().is_empty())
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

/// Final request headers: the auth header (when a key is set), content type,
/// and enabled custom rows. A custom row with a built-in key replaces the
/// built-in.
pub fn request_headers(
    auth_kind: AuthHeaderKind,
    auth: &str,
    custom: &[super::library::HeaderRow],
) -> Vec<(String, String)> {
    let custom_keys = || {
        custom
            .iter()
            .filter(|h| h.enabled && !h.key.trim().is_empty())
            .map(|h| h.key.trim().to_ascii_lowercase())
    };
    let mut headers = Vec::new();
    if !auth.trim().is_empty()
        && !custom_keys().any(|k| k == auth_kind.as_str().to_ascii_lowercase())
    {
        headers.push((auth_kind.as_str().into(), auth_kind.value_for(auth)));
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
pub fn parse_chat_completions_body(body: &Value) -> Result<ParsedBody, String> {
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
    Ok(ParsedBody {
        model,
        messages,
        params,
        tools: parse_chat_tools(body),
        response_format: parse_json_schema_format(body.pointer("/response_format/json_schema")),
    })
}

/// Chat `tools[]` → tool defs (entries without a `function` object are skipped).
fn parse_chat_tools(body: &Value) -> Vec<ToolDef> {
    body.get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            let function = tool.get("function")?;
            Some(ToolDef {
                name: function
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                description: function
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                parameters: function
                    .get("parameters")
                    .map(schema_text)
                    .unwrap_or_default(),
                enabled: true,
            })
        })
        .collect()
}

/// A `response_format.json_schema` / `text.format` object → structured-output
/// config (requires a `schema` to round-trip).
fn parse_json_schema_format(format: Option<&Value>) -> Option<ResponseFormat> {
    let format = format?;
    Some(ResponseFormat {
        name: format
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        strict: format
            .get("strict")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        schema: schema_text(format.get("schema")?),
    })
}

// ---- Responses -----------------------------------------------------------

/// Responses request body from draft data. Messages map onto typed `input`
/// items (assistant history uses `output_text` parts, the rest `input_text`).
/// `stop` has no Responses equivalent and is dropped; usage arrives in the
/// `response.completed` event without a `stream_options` opt-in.
pub fn responses_body(
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
    tools: &[ToolDef],
    response_format: Option<&ResponseFormat>,
) -> Value {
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
    let tools: Vec<_> = sendable_tools(tools)
        .map(|tool| {
            let mut wire = json!({ "type": "function", "name": tool.name.trim() });
            if !tool.description.trim().is_empty() {
                wire["description"] = json!(tool.description.trim());
            }
            if let Some(schema) = parse_schema(&tool.parameters) {
                wire["parameters"] = schema;
            }
            wire
        })
        .collect();
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if let Some((name, strict, schema)) = format_parts(response_format) {
        body["text"] = json!({ "format": { "type": "json_schema", "name": name, "strict": strict, "schema": schema } });
    }
    body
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
pub fn parse_responses_body(body: &Value) -> Result<ParsedBody, String> {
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
    Ok(ParsedBody {
        model,
        messages,
        params,
        tools: parse_flat_tools(body),
        response_format: parse_json_schema_format(body.pointer("/text/format")),
    })
}

/// Responses `tools[]` → tool defs (flat shape; non-function entries skipped).
fn parse_flat_tools(body: &Value) -> Vec<ToolDef> {
    body.get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| tool.get("type").and_then(Value::as_str) == Some("function"))
        .map(|tool| ToolDef {
            name: tool
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            description: tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            parameters: tool.get("parameters").map(schema_text).unwrap_or_default(),
            enabled: true,
        })
        .collect()
}

// ---- Anthropic Messages ---------------------------------------------------

/// API version the Anthropic protocol pins (`anthropic-version` header).
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// `max_tokens` default when the doc leaves it unset — the Messages API
/// rejects the request without one.
pub const ANTHROPIC_MAX_TOKENS_DEFAULT: u64 = 4096;

/// Anthropic Messages request body. System messages lift into the top-level
/// `system` param (the API rejects a system role inside `messages`);
/// `max_tokens` is required and defaults; `stop` maps onto `stop_sequences`.
/// Usage rides the message events — no `stream_options` opt-in exists. Tools
/// carry `input_schema` (required on this wire — `{}` when the editor text
/// doesn't parse); there is no structured-output equivalent.
pub fn anthropic_body(
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
    tools: &[ToolDef],
) -> Value {
    let system = messages
        .iter()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut body = json!({
        "model": model,
        "messages": messages
            .iter()
            .filter(|m| m.role != Role::System)
            .map(|m| json!({ "role": m.role.as_str(), "content": m.content }))
            .collect::<Vec<_>>(),
        "max_tokens": params.max_tokens.unwrap_or(ANTHROPIC_MAX_TOKENS_DEFAULT),
        "stream": params.stream,
    });
    if !system.is_empty() {
        body["system"] = json!(system);
    }
    if let Some(v) = params.temperature {
        body["temperature"] = json!(v);
    }
    if let Some(v) = params.top_p {
        body["top_p"] = json!(v);
    }
    if !params.stop.is_empty() {
        body["stop_sequences"] = json!(params.stop);
    }
    let tools: Vec<_> = sendable_tools(tools)
        .map(|tool| {
            let mut wire = json!({
                "name": tool.name.trim(),
                "input_schema": parse_schema(&tool.parameters).unwrap_or(json!({})),
            });
            if !tool.description.trim().is_empty() {
                wire["description"] = json!(tool.description.trim());
            }
            wire
        })
        .collect();
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    body
}

/// POST URL for Anthropic Messages from a base host (same shape rules as chat).
pub fn anthropic_url(host: &str) -> String {
    let host = host.trim();
    if host.ends_with("/messages") {
        return host.to_string();
    }
    let base = host.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

/// Headers for Anthropic Messages: the standard set plus the required
/// `anthropic-version` (a custom row with that name overrides it). The API
/// accepts the key under `x-api-key` or `Authorization: Bearer` — the doc's
/// header choice stands.
pub fn anthropic_headers(
    auth_kind: AuthHeaderKind,
    auth: &str,
    custom: &[super::library::HeaderRow],
) -> Vec<(String, String)> {
    let mut headers = request_headers(auth_kind, auth, custom);
    if !headers
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("anthropic-version"))
    {
        headers.push(("anthropic-version".into(), ANTHROPIC_VERSION.into()));
    }
    headers
}

/// Parse an Anthropic body back into draft data (Raw JSON → form). The
/// top-level `system` (and any system-role messages) becomes the leading
/// system message; content block arrays join their text blocks. Tools carry
/// `input_schema`; there is no structured-output field on this wire.
pub fn parse_anthropic_body(body: &Value) -> Result<ParsedBody, String> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| "model: expected string".to_string())?
        .to_string();
    let mut messages = Vec::new();
    // `system` is a string or an array of `{type:"text", text}` blocks.
    let system = match body.get("system") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Array(blocks)) => Some(
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
        _ => return Err("system: expected string or array".to_string()),
    };
    if let Some(system) = system.filter(|s| !s.is_empty()) {
        messages.push(DraftMessage {
            role: Role::System,
            content: system,
        });
    }
    let raw_messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "messages: expected array".to_string())?;
    for (i, message) in raw_messages.iter().enumerate() {
        let content = message_text(message)
            .ok_or_else(|| format!("messages[{i}].content: expected string or array"))?;
        match message.get("role").and_then(Value::as_str) {
            // The API only allows user/assistant here; a stray system message
            // folds into the leading system message.
            Some("system") => {
                if let Some(first) = messages.first_mut()
                    && first.role == Role::System
                {
                    first.content.push_str("\n\n");
                    first.content.push_str(&content);
                } else {
                    messages.insert(
                        0,
                        DraftMessage {
                            role: Role::System,
                            content,
                        },
                    );
                }
            }
            Some("user") => messages.push(DraftMessage {
                role: Role::User,
                content,
            }),
            Some("assistant") => messages.push(DraftMessage {
                role: Role::Assistant,
                content,
            }),
            _ => return Err(format!("messages[{i}].role: expected user|assistant")),
        }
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
    params.max_tokens = Some(
        body.get("max_tokens")
            .and_then(Value::as_u64)
            .ok_or_else(|| "max_tokens: expected integer".to_string())?,
    );
    if let Some(v) = body.get("stop_sequences") {
        params.stop = v
            .as_array()
            .ok_or_else(|| "stop_sequences: expected array".to_string())?
            .iter()
            .map(|s| {
                s.as_str()
                    .map(String::from)
                    .ok_or_else(|| "stop_sequences: expected strings".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
    }
    let tools = body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|tool| ToolDef {
            name: tool
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            description: tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            parameters: tool
                .get("input_schema")
                .map(schema_text)
                .unwrap_or_default(),
            enabled: true,
        })
        .collect();
    Ok(ParsedBody {
        model,
        messages,
        params,
        tools,
        response_format: None,
    })
}

/// Message content as one string: a bare string, or an array of content
/// blocks with the text blocks joined (tool_use/tool_result blocks carry no
/// `text` and are skipped — tool editing is a later V1.1 item).
fn message_text(message: &Value) -> Option<String> {
    match message.get("content")? {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => Some(
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

// ---- protocol dispatch ----------------------------------------------------

use super::protocol::ProtocolKind;

/// Body for the doc's protocol (Raw JSON preview, cURL export, the runner).
pub fn build_body(
    kind: ProtocolKind,
    model: &str,
    messages: &[DraftMessage],
    params: &GenParams,
    tools: &[ToolDef],
    response_format: Option<&ResponseFormat>,
) -> Value {
    match kind {
        ProtocolKind::ChatCompletions => {
            chat_completions_body(model, messages, params, tools, response_format)
        }
        ProtocolKind::Responses => responses_body(model, messages, params, tools, response_format),
        // No structured-output equivalent on this wire.
        ProtocolKind::Anthropic => anthropic_body(model, messages, params, tools),
    }
}

/// Full request for a request doc's protocol: its URL, its protocol-aware
/// headers (what Send posts and what the models fetch carries), and the body.
pub fn build_request(doc: &super::library::RequestDoc) -> BuiltRequest {
    BuiltRequest {
        url: build_url(doc.protocol, &doc.host),
        headers: doc_headers(doc),
        body: serde_json::to_string(&build_body(
            doc.protocol,
            &doc.model,
            &doc.messages,
            &doc.params,
            &doc.tools,
            doc.response_format.as_ref(),
        ))
        .unwrap_or_default(),
    }
}

/// Headers for the doc's protocol — what Send posts and what the models
/// fetch carries (auth + content type + custom, plus `anthropic-version`
/// when that protocol is selected).
pub fn doc_headers(doc: &super::library::RequestDoc) -> Vec<(String, String)> {
    match doc.protocol {
        ProtocolKind::ChatCompletions | ProtocolKind::Responses => {
            request_headers(doc.auth_header, &doc.auth, &doc.headers)
        }
        ProtocolKind::Anthropic => anthropic_headers(doc.auth_header, &doc.auth, &doc.headers),
    }
}

/// Estimated prompt-side tokens for a request doc: every message's content
/// plus chat framing, the tool definitions that ride, and the structured-
/// output schema — the text the provider tokenizes as input. A bytes/4
/// estimate ([`estimate_tokens`]); the run's reported usage is the exact count.
pub fn estimate_prompt_tokens(doc: &super::library::RequestDoc) -> u64 {
    if doc.messages.is_empty() {
        return 0;
    }
    // Chat framing: ~4 tokens per message (role + delimiters) and the reply
    // primer.
    let mut tokens = 3 + 4 * doc.messages.len() as u64;
    for message in &doc.messages {
        tokens += estimate_tokens(&message.content);
    }
    for tool in sendable_tools(&doc.tools) {
        tokens += estimate_tokens(tool.name.trim()) + estimate_tokens(tool.description.trim());
        if let Some(schema) = parse_schema(&tool.parameters) {
            tokens += estimate_tokens(&schema.to_string());
        }
    }
    if let Some((_, _, schema)) = format_parts(doc.response_format.as_ref()) {
        tokens += estimate_tokens(&schema.to_string());
    }
    tokens
}

// ---- model list -----------------------------------------------------------

/// GET URL for the model list (the connection row's fetch-models button).
/// Same shape rules as the chat/responses URLs.
pub fn models_url(host: &str) -> String {
    let host = host.trim();
    if host.ends_with("/models") {
        return host.to_string();
    }
    let base = host.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    }
}

/// Model ids out of a `/v1/models` response (`{"data":[{"id":…}]}` or a bare
/// array), sorted + deduped. Entries without a string `id` are skipped.
pub fn parse_models_body(body: &Value) -> Vec<String> {
    let items: &[Value] = if let Value::Array(items) = body {
        items
    } else {
        body.get("data")
            .and_then(Value::as_array)
            .map(|items| items.as_slice())
            .unwrap_or(&[])
    };
    let mut ids: Vec<String> = items
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str))
        .map(String::from)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// URL for the doc's protocol.
pub fn build_url(kind: ProtocolKind, host: &str) -> String {
    match kind {
        ProtocolKind::ChatCompletions => chat_completions_url(host),
        ProtocolKind::Responses => responses_url(host),
        ProtocolKind::Anthropic => anthropic_url(host),
    }
}

/// Parse a protocol body back into draft data (Raw JSON → form).
pub fn parse_body(kind: ProtocolKind, body: &Value) -> Result<ParsedBody, String> {
    match kind {
        ProtocolKind::ChatCompletions => parse_chat_completions_body(body),
        ProtocolKind::Responses => parse_responses_body(body),
        ProtocolKind::Anthropic => parse_anthropic_body(body),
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
            &[],
            None,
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
        let body = chat_completions_body("m", &[], &GenParams::default(), &[], None);
        assert_eq!(body["stream"], true);
        for key in [
            "temperature",
            "top_p",
            "max_tokens",
            "stop",
            "tools",
            "response_format",
        ] {
            assert!(body.get(key).is_none(), "{key} should be absent");
        }
    }

    #[test]
    fn stream_options_only_when_streaming() {
        let mut params = GenParams::default();
        assert_eq!(
            chat_completions_body("m", &[], &params, &[], None)["stream_options"]["include_usage"],
            true
        );
        params.stream = false;
        assert!(
            chat_completions_body("m", &[], &params, &[], None)
                .get("stream_options")
                .is_none()
        );
    }
}
