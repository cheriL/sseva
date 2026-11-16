//! Incremental SSE parser: bytes in → [`SseEvent`]s out (no gpui; unit-testable).
//!
//! Handles LF and CRLF line endings, multi-line `data:` fields (joined with
//! `\n`), `:` comment lines, and unknown fields per the WHATWG spec. Partial
//! lines and split UTF-8 sequences are buffered between feeds — callers only
//! ever see complete events.

/// One dispatched SSE event (the block between blank lines).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseEvent {
    /// `event:` field, when the server set one.
    pub event: Option<String>,
    /// `data:` lines joined with `\n`.
    pub data: String,
    /// The event block as received (normalized to `\n` line endings, no
    /// trailing blank line) — feeds the Raw view.
    pub raw: String,
}

#[derive(Default)]
pub struct SseParser {
    /// Bytes not yet forming a complete line (may end mid-UTF-8).
    buf: Vec<u8>,
    cur_event: Option<String>,
    cur_data: Vec<String>,
    cur_raw: String,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed raw bytes; returns the events completed by this chunk.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop(); // \n
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.handle_line(&String::from_utf8_lossy(&line), &mut events);
        }
        events
    }

    /// Flush at EOF: a trailing event without a final blank line still dispatches.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut events = Vec::new();
        if !self.buf.is_empty() {
            let mut line = std::mem::take(&mut self.buf);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.handle_line(&String::from_utf8_lossy(&line), &mut events);
        }
        if let Some(event) = self.dispatch() {
            events.push(event);
        }
        events
    }

    fn handle_line(&mut self, line: &str, events: &mut Vec<SseEvent>) {
        self.cur_raw.push_str(line);
        self.cur_raw.push('\n');
        if line.is_empty() {
            if let Some(event) = self.dispatch() {
                events.push(event);
            }
        } else if line.starts_with(':') {
            // Comment / keep-alive.
        } else if let Some(value) = field(line, "event") {
            self.cur_event = Some(value.to_string());
        } else if let Some(value) = field(line, "data") {
            self.cur_data.push(value.to_string());
        }
        // id / retry / unknown fields: ignored.
    }

    /// Dispatch the accumulated event, if any. Raw loses the dispatching
    /// blank line; a blank line with nothing accumulated resets the block.
    fn dispatch(&mut self) -> Option<SseEvent> {
        let raw = std::mem::take(&mut self.cur_raw);
        let event = self.cur_event.take();
        let data = std::mem::take(&mut self.cur_data);
        if event.is_none() && data.is_empty() {
            return None;
        }
        let raw = raw.strip_suffix('\n').unwrap_or(&raw).to_string();
        Some(SseEvent {
            event,
            data: data.join("\n"),
            raw,
        })
    }
}

/// Field value per spec: the field name, one optional leading space.
/// `database: x` is an unknown field, not `data` + `base: x`.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(name)?;
    match rest.strip_prefix(':') {
        Some(value) => Some(value.strip_prefix(' ').unwrap_or(value)),
        None if rest.is_empty() => Some(""),
        None => None,
    }
}
