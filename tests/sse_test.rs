//! SSE incremental parser: byte-split feeds, CRLF, multi-line data, comments,
//! `[DONE]`, EOF flush.

use sseva::core::sse::{SseEvent, SseParser};

fn parse_all(bytes: &[u8]) -> Vec<SseEvent> {
    let mut parser = SseParser::new();
    let mut events = parser.feed(bytes);
    events.extend(parser.finish());
    events
}

#[test]
fn basic_lf_stream() {
    let events = parse_all(b"data: hello\n\ndata: [DONE]\n\n");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].data, "hello");
    assert_eq!(events[0].raw, "data: hello\n");
    assert_eq!(events[1].data, "[DONE]");
}

#[test]
fn crlf_and_mixed_endings() {
    let events = parse_all(b"data: one\r\n\r\ndata: two\n\r\n");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].data, "one");
    assert_eq!(events[1].data, "two");
}

#[test]
fn byte_by_byte_feed_matches_whole() {
    let stream =
        "data: {\"a\":1}\n\nevent: add\ndata: l1\ndata: l2\n\n: keep-alive\n\ndata: [DONE]\n\n";
    let whole = parse_all(stream.as_bytes());
    let mut parser = SseParser::new();
    let mut split = Vec::new();
    for byte in stream.bytes() {
        split.extend(parser.feed(&[byte]));
    }
    split.extend(parser.finish());
    assert_eq!(whole, split);
    assert_eq!(whole.len(), 3);
    assert_eq!(whole[1].event.as_deref(), Some("add"));
    // Multi-line data joins with \n.
    assert_eq!(whole[1].data, "l1\nl2");
    assert_eq!(whole[1].raw, "event: add\ndata: l1\ndata: l2\n");
}

#[test]
fn utf8_split_across_feeds() {
    let mut parser = SseParser::new();
    let mut events = parser.feed(b"data: a\xc3");
    assert!(events.is_empty());
    events.extend(parser.feed(b"\xa9b\n\n"));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "a\u{e9}b");
}

#[test]
fn comments_and_unknown_fields_ignored() {
    let events = parse_all(b": comment\nid: 7\nretry: 100\ndata: x\n\n");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "x");
}

#[test]
fn eof_flushes_event_without_trailing_blank_line() {
    let mut parser = SseParser::new();
    let mut events = parser.feed(b"data: tail");
    assert!(events.is_empty());
    events.extend(parser.finish());
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "tail");
}

#[test]
fn blank_lines_between_events_do_not_emit() {
    let events = parse_all(b"data: a\n\n\n\n\n");
    assert_eq!(events.len(), 1);
}

#[test]
fn data_field_without_colon_and_no_space() {
    // Spec: bare "data" is an empty-value field; "data:value" has no space to strip.
    let events = parse_all(b"data\n\ndata:value\n\n");
    assert_eq!(events[0].data, "");
    assert_eq!(events[1].data, "value");
}

#[test]
fn unknown_field_is_not_data() {
    // "database" must not parse as a data field.
    let events = parse_all(b"database: x\n\ndata: real\n\n");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "real");
}
