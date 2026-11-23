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

const MAX_ERROR_BODY: usize = 64 * 1024;

/// Connection settings shared by every request sseva makes (Send and the
/// models fetch). Mirrors the status-bar gear popover; lives here so the
/// transport layer owns its own config shape.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnConfig {
    /// Proxy URL ("" = direct) — `http://`, `https://`, `socks5://`, …
    pub proxy: String,
    /// Connect + per-read timeout in seconds (streams stay unbounded overall).
    pub timeout_secs: u32,
    /// PEM bundle path ("" = built-in roots; curl `--cacert` semantics).
    pub ca_path: String,
}

impl Default for ConnConfig {
    fn default() -> Self {
        Self {
            proxy: String::new(),
            timeout_secs: 60,
            ca_path: String::new(),
        }
    }
}

/// First configuration error in the connection settings, if any — the popover
/// shows it inline and the run fails with it, so a typo never silently goes
/// direct.
pub fn conn_error(conn: &ConnConfig) -> Option<String> {
    let proxy = conn.proxy.trim();
    if !proxy.is_empty()
        && let Err(error) = ureq::Proxy::new(proxy)
    {
        return Some(format!("proxy: {error}"));
    }
    let ca_path = conn.ca_path.trim();
    if !ca_path.is_empty() {
        match std::fs::read(ca_path) {
            Err(error) => return Some(format!("CA bundle {ca_path}: {error}")),
            Ok(pem) if pem_certs(&pem).next().is_none() => {
                return Some(format!("CA bundle {ca_path}: no PEM certificate found"));
            }
            Ok(_) => {}
        }
    }
    None
}

/// Every parseable certificate in a PEM bundle (private keys etc. are skipped).
fn pem_certs(pem: &[u8]) -> impl Iterator<Item = ureq::tls::Certificate<'static>> + '_ {
    ureq::tls::parse_pem(pem).filter_map(|item| match item {
        Ok(ureq::tls::PemItem::Certificate(cert)) => Some(cert),
        _ => None,
    })
}

/// One agent per run is fine — runs are interactive, not pooled. Invalid
/// settings fail loudly (never a silent direct connection).
fn agent_for(conn: &ConnConfig) -> Result<ureq::Agent, String> {
    if let Some(error) = conn_error(conn) {
        return Err(error);
    }
    let timeout = Duration::from_secs(conn.timeout_secs.max(1) as u64);
    let mut builder = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(timeout))
        .timeout_per_read(Some(timeout));
    let proxy = conn.proxy.trim();
    if !proxy.is_empty() {
        // conn_error already validated the URL.
        builder = builder.proxy(Some(ureq::Proxy::new(proxy).expect("validated proxy")));
    }
    let ca_path = conn.ca_path.trim();
    if !ca_path.is_empty()
        && let Ok(pem) = std::fs::read(ca_path)
    {
        let certs: Vec<_> = pem_certs(&pem).collect();
        if !certs.is_empty() {
            builder = builder.tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::new_with_certs(&certs))
                    .build(),
            );
        }
    }
    Ok(builder.build().new_agent())
}

/// Spawn the worker thread for one run. Returns the thread handle (the thread
/// always ends on its own; the handle is for tests).
pub fn spawn_run(
    request: BuiltRequest,
    protocol: Box<dyn Protocol>,
    stream: bool,
    conn: ConnConfig,
    cancel: Arc<AtomicBool>,
    tx: Sender<RunnerEvent>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let start = Instant::now();
        let elapsed = || start.elapsed().as_millis() as u64;
        run(
            &request,
            protocol.as_ref(),
            stream,
            &conn,
            &cancel,
            &tx,
            elapsed,
        );
    })
}

fn run(
    request: &BuiltRequest,
    protocol: &dyn Protocol,
    stream: bool,
    conn: &ConnConfig,
    cancel: &AtomicBool,
    tx: &Sender<RunnerEvent>,
    elapsed: impl Fn() -> u64,
) {
    let agent = match agent_for(conn) {
        Ok(agent) => agent,
        Err(error) => {
            send_failed(tx, RunError::Transport(error));
            return;
        }
    };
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
pub fn fetch_models(
    url: &str,
    headers: &[(String, String)],
    conn: &ConnConfig,
) -> Result<Vec<String>, String> {
    let agent = agent_for(conn)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conn_error_validates_proxy_and_ca() {
        // Direct + defaults: clean.
        assert_eq!(conn_error(&ConnConfig::default()), None);
        // Proxy schemes Proxy::new accepts (socks needs the ureq feature).
        for proxy in ["http://127.0.0.1:7890", "socks5://h:1080", "localhost"] {
            assert_eq!(
                conn_error(&ConnConfig {
                    proxy: proxy.into(),
                    ..ConnConfig::default()
                }),
                None,
                "{proxy}"
            );
        }
        // No authority part → invalid.
        let error = conn_error(&ConnConfig {
            proxy: "http://".into(),
            ..ConnConfig::default()
        })
        .unwrap();
        assert!(error.starts_with("proxy:"), "{error}");

        // Missing CA file.
        let error = conn_error(&ConnConfig {
            ca_path: "/nonexistent/sseva-ca.pem".into(),
            ..ConnConfig::default()
        })
        .unwrap();
        assert!(error.starts_with("CA bundle"), "{error}");
    }

    #[test]
    fn conn_error_reads_pem_bundles() {
        let path = std::env::temp_dir().join(format!("sseva-ca-{}.pem", std::process::id()));
        std::fs::write(&path, "").unwrap();
        let error = conn_error(&ConnConfig {
            ca_path: path.to_string_lossy().into_owned(),
            ..ConnConfig::default()
        })
        .unwrap();
        assert!(error.contains("no PEM certificate"), "{error}");

        // A bundle with two certificate blocks parses as two certs (DER
        // validity is the TLS provider's job at handshake time).
        let pem = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n\
                   -----BEGIN CERTIFICATE-----\nBBBB\n-----END CERTIFICATE-----\n";
        std::fs::write(&path, pem).unwrap();
        assert_eq!(
            conn_error(&ConnConfig {
                ca_path: path.to_string_lossy().into_owned(),
                ..ConnConfig::default()
            }),
            None
        );
        assert_eq!(pem_certs(pem.as_bytes()).count(), 2);
        // Private-key blocks are skipped, not counted.
        let with_key =
            format!("{pem}-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n");
        assert_eq!(pem_certs(with_key.as_bytes()).count(), 2);
        let _ = std::fs::remove_file(&path);
    }
}
