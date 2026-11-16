//! ureq blocking read loop on a `std::thread`, bridged to the UI via
//! `async-channel` (the UI owns the consumer loop). No tokio.
//!
//! Cancellation is triple: the `AtomicBool` is checked between reads, dropping
//! the receiver (i.e. the consumer `Task`) closes the channel and fails the
//! next send, and `timeout_per_read` bounds a hung connection. A cancelled
//! worker exits silently — the UI marks the run Cancelled itself.

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use async_channel::Sender;

use super::error::RunError;
use super::protocol::{Protocol, StreamItem};
use super::request::{BuiltRequest, parse_models_body};
use super::sse::{SseEvent, SseParser};

/// What the worker reports back. `elapsed_ms` is measured from run start
/// (just before the HTTP call), so timestamps line up across views.
#[derive(Clone, Debug, PartialEq)]
pub enum RunnerEvent {
    /// 2xx response received; headers feed the Raw view.
    Started {
        status: u16,
        headers: Vec<(String, String)>,
    },
    /// One parsed SSE event + its decoded items.
    Sse {
        elapsed_ms: u64,
        event: SseEvent,
        items: Vec<StreamItem>,
    },
    /// Clean end: `[DONE]` seen or EOF.
    Done {
        elapsed_ms: u64,
    },
    Failed(RunError),
}

const READ_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ERROR_BODY: usize = 64 * 1024;

/// Spawn the worker thread for one run. Returns the thread handle (the thread
/// always ends on its own; the handle is for tests).
pub fn spawn_run(
    request: BuiltRequest,
    protocol: Box<dyn Protocol>,
    stream: bool,
    cancel: Arc<AtomicBool>,
    tx: Sender<RunnerEvent>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let start = Instant::now();
        let elapsed = || start.elapsed().as_millis() as u64;
        run(&request, protocol.as_ref(), stream, &cancel, &tx, elapsed);
    })
}

fn run(
    request: &BuiltRequest,
    protocol: &dyn Protocol,
    stream: bool,
    cancel: &AtomicBool,
    tx: &Sender<RunnerEvent>,
    elapsed: impl Fn() -> u64,
) {
    // No tokio: one agent per run is fine — runs are interactive, not pooled.
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .new_agent();
    let mut builder = agent.post(&request.url);
    for (key, value) in &request.headers {
        builder = builder.header(key, value);
    }
    let response = match builder.send(request.body.as_str()) {
        Ok(response) => response,
        Err(error) => {
            send_failed(tx, RunError::Transport(error.to_string()));
            return;
        }
    };
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let mut body = String::new();
        let mut reader = response.into_parts().1.into_reader();
        let _ = reader
            .by_ref()
            .take(MAX_ERROR_BODY as u64)
            .read_to_string(&mut body);
        send_failed(tx, RunError::Http { status, body });
        return;
    }
    let headers = response
        .headers()
        .iter()
        .map(|(key, value)| {
            (
                key.to_string(),
                String::from_utf8_lossy(value.as_bytes()).to_string(),
            )
        })
        .collect::<Vec<_>>();
    if tx
        .send_blocking(RunnerEvent::Started { status, headers })
        .is_err()
    {
        return;
    }

    if stream {
        let mut parser = SseParser::new();
        let mut reader = response.into_parts().1.into_reader();
        let mut buf = [0u8; 16384];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for event in parser.feed(&buf[..n]) {
                        if !send_event(tx, protocol, &event, elapsed()) {
                            return;
                        }
                    }
                }
                Err(error) => {
                    send_failed(tx, RunError::Transport(format!("read: {error}")));
                    return;
                }
            }
        }
        for event in parser.finish() {
            if !send_event(tx, protocol, &event, elapsed()) {
                return;
            }
        }
    } else {
        // Non-streaming: the whole JSON body is one pseudo-event; the decoder
        // reads choices[0].message.content the same way it reads deltas.
        let mut body = String::new();
        let mut reader = response.into_parts().1.into_reader();
        if let Err(error) = reader.read_to_string(&mut body) {
            send_failed(tx, RunError::Transport(format!("read: {error}")));
            return;
        }
        let event = SseEvent {
            event: None,
            raw: body.clone(),
            data: body,
        };
        if !send_event(tx, protocol, &event, elapsed()) {
            return;
        }
    }
    let _ = tx.send_blocking(RunnerEvent::Done {
        elapsed_ms: elapsed(),
    });
}

/// One-shot GET of the model list (the connection row's fetch button).
/// Blocking — run it on a background thread/executor, not the UI thread.
pub fn fetch_models(url: &str, headers: &[(String, String)]) -> Result<Vec<String>, String> {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .new_agent();
    let mut builder = agent.get(url);
    for (key, value) in headers {
        builder = builder.header(key, value);
    }
    let response = builder.call().map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let mut body = String::new();
    let reader = response.into_parts().1.into_reader();
    reader
        .take(MAX_ERROR_BODY as u64)
        .read_to_string(&mut body)
        .map_err(|e| format!("read: {e}"))?;
    if !(200..300).contains(&status) {
        let brief: String = body
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        return Err(if brief.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status} · {brief}")
        });
    }
    let value: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(parse_models_body(&value))
}

/// Send one decoded event. `false` = receiver gone (cancelled): stop.
fn send_event(
    tx: &Sender<RunnerEvent>,
    protocol: &dyn Protocol,
    event: &SseEvent,
    elapsed_ms: u64,
) -> bool {
    let items = protocol.decode(event);
    tx.send_blocking(RunnerEvent::Sse {
        elapsed_ms,
        event: event.clone(),
        items,
    })
    .is_ok()
}

fn send_failed(tx: &Sender<RunnerEvent>, error: RunError) {
    let _ = tx.send_blocking(RunnerEvent::Failed(error));
}
