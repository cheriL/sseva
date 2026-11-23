//! Runner end-to-end against an in-process TcpListener mock (handwritten
//! HTTP): happy stream, HTTP error, cancel-by-flag, cancel-by-drop, refused.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use async_channel::{Receiver, unbounded};

use sseva::core::error::RunError;
use sseva::core::protocol::StreamItem;
use sseva::core::protocol::chat::ChatCompletions;
use sseva::core::protocol::messages::Anthropic;
use sseva::core::protocol::responses::Responses;
use sseva::core::request::BuiltRequest;
use sseva::core::runner::{ConnConfig, RunnerEvent, fetch_models, spawn_run};

fn request_for(port: u16) -> BuiltRequest {
    BuiltRequest {
        url: format!("http://127.0.0.1:{port}/v1/chat/completions"),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: r#"{"model":"m","messages":[],"stream":true}"#.into(),
    }
}

/// Serve exactly one HTTP request; `respond` writes the raw response bytes.
fn serve_once(respond: impl FnOnce(&mut TcpStream) + Send + 'static) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        drain_request(&mut stream);
        respond(&mut stream);
    });
    (port, handle)
}

/// Like `serve_once`, but hands the captured request head to `respond` so
/// tests can assert on what actually went over the wire.
fn serve_once_inspecting(
    respond: impl FnOnce(&mut TcpStream, &str) + Send + 'static,
) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let head = drain_request(&mut stream);
        respond(&mut stream, &head);
    });
    (port, handle)
}

/// Read the request head + body so the client is never blocked on write;
/// returns the request head for header assertions.
fn drain_request(stream: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).unwrap();
        seen.extend_from_slice(&buf[..n]);
        let Some(head_end) = seen.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&seen[..head_end]).to_string();
        let content_length = head
            .lines()
            .find_map(|l| {
                let (key, value) = l.split_once(':')?;
                key.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        if seen.len() >= head_end + 4 + content_length {
            return head;
        }
    }
}

/// SSE response head with chunked transfer encoding.
fn sse_head(stream: &mut TcpStream) {
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
        )
        .unwrap();
}

fn write_chunk(stream: &mut TcpStream, payload: &str) {
    stream
        .write_all(format!("{:x}\r\n{payload}\r\n", payload.len()).as_bytes())
        .unwrap();
}

fn end_chunks(stream: &mut TcpStream) {
    stream.write_all(b"0\r\n\r\n").unwrap();
}

/// Stream deltas forever-ish (until the client goes away), `delay` apart.
fn stream_forever(stream: &mut TcpStream, delay: Duration) {
    sse_head(stream);
    let payload = r#"data: {"choices":[{"delta":{"content":"x"}}]}"#.to_string() + "\n\n";
    for _ in 0..500 {
        if !stream
            .write_all(format!("{:x}\r\n{payload}\r\n", payload.len()).as_bytes())
            .is_ok()
        {
            break;
        }
        std::thread::sleep(delay);
    }
}

fn data_event(delta: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{delta}\"}}}}]}}\n\n")
}

/// try_recv with a deadline (async-channel has no blocking-with-timeout).
fn recv(rx: &Receiver<RunnerEvent>) -> RunnerEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match rx.try_recv() {
            Ok(event) => return event,
            Err(_) if Instant::now() > deadline => panic!("recv timed out"),
            Err(_) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

fn recv_until_done(rx: &Receiver<RunnerEvent>) -> Vec<RunnerEvent> {
    let mut events = Vec::new();
    loop {
        match recv(rx) {
            event @ RunnerEvent::Done { .. } => {
                events.push(event);
                return events;
            }
            event => events.push(event),
        }
    }
}

#[test]
fn happy_stream_end_to_end() {
    let (port, server) = serve_once(|stream| {
        sse_head(stream);
        write_chunk(
            stream,
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        );
        std::thread::sleep(Duration::from_millis(50));
        write_chunk(stream, &data_event("Hello "));
        std::thread::sleep(Duration::from_millis(50));
        write_chunk(stream, &data_event("world"));
        write_chunk(
            stream,
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
        );
        write_chunk(stream, "data: [DONE]\n\n");
        end_chunks(stream);
    });

    let (tx, rx) = unbounded();
    let handle = spawn_run(
        request_for(port),
        Box::new(ChatCompletions),
        true,
        ConnConfig::default(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let events = recv_until_done(&rx);
    handle.join().unwrap();
    server.join().unwrap();

    let RunnerEvent::Started { status, headers } = &events[0] else {
        panic!("first event must be Started: {:?}", events[0]);
    };
    assert_eq!(*status, 200);
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "content-type" && v.contains("event-stream"))
    );

    // Deltas carry text; TTFT reflects the server delay; usage + [DONE] decode.
    let deltas: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            RunnerEvent::Sse { items, .. } => items.iter().find_map(|i| match i {
                StreamItem::Delta(t) => Some(t.as_str()),
                _ => None,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, ["Hello ", "world"]);
    // TTFT = first event carrying text; the role chunk arrives immediately.
    let first_delta_elapsed = events
        .iter()
        .find_map(|e| match e {
            RunnerEvent::Sse {
                elapsed_ms, items, ..
            } if items.iter().any(|i| matches!(i, StreamItem::Delta(_))) => Some(*elapsed_ms),
            _ => None,
        })
        .unwrap();
    assert!(first_delta_elapsed >= 50, "ttft {first_delta_elapsed}ms");
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { items, .. } if items.contains(&StreamItem::Usage {
            prompt_tokens: Some(5),
            completion_tokens: Some(2),
        })
    )));
}

#[test]
fn responses_stream_end_to_end() {
    let (port, server) = serve_once(|stream| {
        sse_head(stream);
        write_chunk(
            stream,
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_mock\"}}\n\n",
        );
        write_chunk(
            stream,
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"message\",\"role\":\"assistant\"}}\n\n",
        );
        write_chunk(
            stream,
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_0\",\"output_index\":0,\"content_index\":0,\"delta\":\"Salut \"}\n\n",
        );
        write_chunk(
            stream,
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_0\",\"output_index\":0,\"content_index\":0,\"delta\":\"monde\"}\n\n",
        );
        write_chunk(
            stream,
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_mock\",\"usage\":{\"input_tokens\":28,\"output_tokens\":57,\"total_tokens\":85}}}\n\n",
        );
        write_chunk(stream, "data: [DONE]\n\n");
        end_chunks(stream);
    });

    let (tx, rx) = unbounded();
    let handle = spawn_run(
        BuiltRequest {
            url: format!("http://127.0.0.1:{port}/v1/responses"),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: r#"{"model":"m","input":[],"stream":true}"#.into(),
        },
        Box::new(Responses),
        true,
        ConnConfig::default(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let events = recv_until_done(&rx);
    handle.join().unwrap();
    server.join().unwrap();

    let deltas: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            RunnerEvent::Sse { items, .. } => items.iter().find_map(|i| match i {
                StreamItem::Delta(t) => Some(t.as_str()),
                _ => None,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, ["Salut ", "monde"]);
    // Structural events decode to Ignored but still reach Timeline/Raw.
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { event, items, .. }
            if event.event.as_deref() == Some("response.created")
                && items == &[StreamItem::Ignored]
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { items, .. } if items.contains(&StreamItem::Usage {
            prompt_tokens: Some(28),
            completion_tokens: Some(57),
        })
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { items, .. } if items.contains(&StreamItem::Done)
    )));
}

#[test]
fn anthropic_stream_end_to_end() {
    let (port, server) = serve_once_inspecting(|stream, request_head| {
        // The anthropic request carries the version header + key on the wire.
        assert!(
            request_head.starts_with("POST /v1/messages"),
            "got head: {request_head}"
        );
        assert!(
            request_head.contains("anthropic-version: 2023-06-01"),
            "got head: {request_head}"
        );
        assert!(
            request_head.contains("x-api-key: sk-ant-x"),
            "got head: {request_head}"
        );
        sse_head(stream);
        write_chunk(
            stream,
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_mock\",\"usage\":{\"input_tokens\":25,\"output_tokens\":1}}}\n\n",
        );
        write_chunk(stream, "event: ping\ndata: {\"type\":\"ping\"}\n\n");
        write_chunk(
            stream,
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Salut \"}}\n\n",
        );
        write_chunk(
            stream,
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"monde\"}}\n\n",
        );
        write_chunk(
            stream,
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":57}}\n\n",
        );
        write_chunk(
            stream,
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        end_chunks(stream);
    });

    // Built through the real request assembly (build_request — what Send
    // uses) so the wire asserts above cover the header chain.
    let mut doc = sseva::core::library::RequestDoc::new("anthropic");
    doc.protocol = sseva::core::protocol::ProtocolKind::Anthropic;
    doc.host = format!("http://127.0.0.1:{port}");
    doc.auth = "sk-ant-x".into();
    doc.auth_header = sseva::core::request::AuthHeaderKind::XApiKey;
    doc.model = "claude-sonnet-4-5".into();
    doc.messages = vec![sseva::core::request::DraftMessage {
        role: sseva::core::request::Role::User,
        content: "hi".into(),
    }];
    let request = sseva::core::request::build_request(&doc);
    let (tx, rx) = unbounded();
    let handle = spawn_run(
        request,
        Box::new(Anthropic::default()),
        true,
        ConnConfig::default(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let events = recv_until_done(&rx);
    handle.join().unwrap();
    server.join().unwrap();

    let deltas: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            RunnerEvent::Sse { items, .. } => items.iter().find_map(|i| match i {
                StreamItem::Delta(t) => Some(t.as_str()),
                _ => None,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, ["Salut ", "monde"]);
    // message_start reports the input side; message_delta completes the pair.
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { items, .. } if items.contains(&StreamItem::Usage {
            prompt_tokens: Some(25),
            completion_tokens: None,
        })
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { items, .. } if items.contains(&StreamItem::Usage {
            prompt_tokens: Some(25),
            completion_tokens: Some(57),
        })
    )));
    // message_stop (not [DONE]) is the terminal marker.
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { items, .. } if items.contains(&StreamItem::Done)
    )));
}

#[test]
fn chat_tool_stream_end_to_end() {
    let (port, server) = serve_once(|stream| {
        sse_head(stream);
        write_chunk(
            stream,
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        );
        write_chunk(
            stream,
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"city\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        );
        write_chunk(
            stream,
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Paris\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        );
        write_chunk(
            stream,
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        );
        write_chunk(stream, "data: [DONE]\n\n");
        end_chunks(stream);
    });

    let (tx, rx) = unbounded();
    let handle = spawn_run(
        request_for(port),
        Box::new(ChatCompletions),
        true,
        ConnConfig::default(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let events = recv_until_done(&rx);
    handle.join().unwrap();
    server.join().unwrap();

    // Tool items flow through the runner pipeline like any other decode.
    assert!(events.iter().any(|e| matches!(
        e,
        RunnerEvent::Sse { items, .. } if items.contains(&StreamItem::ToolStart {
            index: 0,
            id: "call_1".into(),
            name: "get_weather".into(),
        })
    )));
    let fragments: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            RunnerEvent::Sse { items, .. } => items.iter().find_map(|i| match i {
                StreamItem::ToolArgs { index: 0, fragment } => Some(fragment.as_str()),
                _ => None,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(fragments, ["{\"city\":", "\"Paris\"}"]);
}

#[test]
fn http_error_body_surfaces() {
    let body = r#"{"error":{"message":"Invalid API key","type":"invalid_request_error"}}"#;
    let (port, server) = serve_once(move |stream| {
        let head = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
    });

    let (tx, rx) = unbounded();
    let handle = spawn_run(
        request_for(port),
        Box::new(ChatCompletions),
        true,
        ConnConfig::default(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let event = recv(&rx);
    handle.join().unwrap();
    server.join().unwrap();

    assert_eq!(
        event,
        RunnerEvent::Failed(RunError::Http {
            status: 401,
            body: body.to_string()
        })
    );
    assert_eq!(
        RunError::Http {
            status: 401,
            body: body.to_string()
        }
        .summary(),
        "401 · Invalid API key"
    );
}

#[test]
fn cancel_flag_stops_worker_between_reads() {
    // Server keeps sending every 20ms; the worker checks the flag between reads.
    let (port, server) = serve_once(|stream| stream_forever(stream, Duration::from_millis(20)));

    let (tx, rx) = unbounded();
    let cancel = Arc::new(AtomicBool::new(false));
    let handle = spawn_run(
        request_for(port),
        Box::new(ChatCompletions),
        true,
        ConnConfig::default(),
        cancel.clone(),
        tx,
    );
    assert!(matches!(recv(&rx), RunnerEvent::Started { .. }));
    assert!(matches!(recv(&rx), RunnerEvent::Sse { .. }));
    cancel.store(true, Ordering::Relaxed);
    handle.join().unwrap(); // exits on the next read tick
    server.join().unwrap();
}

#[test]
fn dropping_receiver_cancels_worker() {
    let (port, server) = serve_once(|stream| stream_forever(stream, Duration::from_millis(20)));

    let (tx, rx) = unbounded();
    let cancel = Arc::new(AtomicBool::new(false));
    let handle = spawn_run(
        request_for(port),
        Box::new(ChatCompletions),
        true,
        ConnConfig::default(),
        cancel,
        tx,
    );
    assert!(matches!(recv(&rx), RunnerEvent::Started { .. }));
    drop(rx); // simulates the UI dropping the consumer Task
    handle.join().unwrap(); // send fails on the next chunk
    server.join().unwrap();
}

#[test]
fn connection_refused_is_transport_error() {
    // Bind to get a free port, then close the listener.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let (tx, rx) = unbounded();
    let handle = spawn_run(
        request_for(port),
        Box::new(ChatCompletions),
        true,
        ConnConfig::default(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let event = recv(&rx);
    handle.join().unwrap();
    assert!(matches!(event, RunnerEvent::Failed(RunError::Transport(_))));
}

#[test]
fn fetch_models_end_to_end() {
    let body = r#"{"data":[{"id":"glm-4.7"},{"id":"glm-4.7-flash"},{"id":"glm-4.7"}]}"#;
    let (port, server) = serve_once_inspecting(|stream, request_head| {
        // The fetch carries the configured auth header on the wire.
        assert!(
            request_head.starts_with("GET /v1/models"),
            "got head: {request_head}"
        );
        assert!(
            request_head.contains("x-api-key: sk-x"),
            "got head: {request_head}"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
    });

    let models = fetch_models(
        &format!("http://127.0.0.1:{port}/v1/models"),
        &[("x-api-key".into(), "sk-x".into())],
        &ConnConfig::default(),
    )
    .unwrap();
    server.join().unwrap();
    assert_eq!(models, ["glm-4.7", "glm-4.7-flash"]);
}

#[test]
fn fetch_models_http_error_surfaces() {
    let body = r#"{"error":{"message":"Invalid API key"}}"#;
    let (port, server) = serve_once(move |stream| {
        let head = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
    });

    let error = fetch_models(
        &format!("http://127.0.0.1:{port}/v1/models"),
        &[],
        &ConnConfig::default(),
    )
    .unwrap_err();
    server.join().unwrap();
    assert!(error.starts_with("HTTP 401"), "got: {error}");
}

#[test]
fn proxied_run_goes_through_the_proxy() {
    // The "target" is port 1 — nothing listens there, so a direct connection
    // is refused; success proves the request went via the proxy. The proxy
    // stub also asserts the absolute-form request line proxies carry.
    let (proxy_port, server) = serve_once_inspecting(|stream, head| {
        assert!(
            head.starts_with("CONNECT 127.0.0.1:1 HTTP/1.1"),
            "proxy tunnel CONNECT, got: {head}"
        );
        stream
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .unwrap();
        // The real request rides inside the tunnel, origin-form.
        let tunneled = drain_request(stream);
        assert!(
            tunneled.starts_with("POST /v1/chat/completions HTTP/1.1"),
            "tunneled request, got: {tunneled}"
        );
        sse_head(stream);
        write_chunk(stream, &data_event("via proxy"));
        end_chunks(stream);
    });
    let (tx, rx) = unbounded();
    let handle = spawn_run(
        BuiltRequest {
            url: "http://127.0.0.1:1/v1/chat/completions".into(),
            headers: Vec::new(),
            body: "{}".into(),
        },
        Box::new(ChatCompletions),
        true,
        ConnConfig {
            proxy: format!("http://127.0.0.1:{proxy_port}"),
            ..ConnConfig::default()
        },
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let events = recv_until_done(&rx);
    handle.join().unwrap();
    server.join().unwrap();
    assert!(matches!(
        events.first(),
        Some(RunnerEvent::Started { status: 200, .. })
    ));
    let delta = events.iter().find_map(|event| match event {
        RunnerEvent::Sse { items, .. } => items.iter().find_map(|item| match item {
            StreamItem::Delta(text) => Some(text.clone()),
            _ => None,
        }),
        _ => None,
    });
    assert_eq!(delta.as_deref(), Some("via proxy"));
}

#[test]
fn invalid_proxy_fails_the_run_loudly() {
    let (tx, rx) = unbounded();
    let handle = spawn_run(
        request_for(1),
        Box::new(ChatCompletions),
        true,
        ConnConfig {
            proxy: "http://".into(), // no authority — never parsed
            ..ConnConfig::default()
        },
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let event = recv(&rx);
    handle.join().unwrap();
    match event {
        RunnerEvent::Failed(RunError::Transport(message)) => {
            assert!(message.starts_with("proxy:"), "got: {message}");
        }
        other => panic!("expected transport failure, got: {other:?}"),
    }
}
