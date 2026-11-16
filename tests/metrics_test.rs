//! Metric accumulation: TTFT, totals, usage vs. estimate, tokens/s.

use sseva::core::metrics::{MetricsAccumulator, Usage, est_tokens};

#[test]
fn ttft_set_on_first_delta_only() {
    let mut metrics = MetricsAccumulator::default();
    assert_eq!(metrics.ttft_ms(), None);
    metrics.note_delta("Hello", 214);
    assert_eq!(metrics.ttft_ms(), Some(214));
    metrics.note_delta(" world", 300);
    assert_eq!(metrics.ttft_ms(), Some(214));
    assert_eq!(metrics.chars, 11);
}

#[test]
fn estimate_until_usage_arrives() {
    let mut metrics = MetricsAccumulator::default();
    metrics.note_delta("12345678", 100); // 8 chars
    let (tokens, estimated) = metrics.completion_tokens();
    assert_eq!((tokens, estimated), (2, true));
    // Later usage wins, estimate flag clears.
    metrics.note_usage(Usage {
        prompt_tokens: Some(10),
        completion_tokens: Some(7),
    });
    assert_eq!(metrics.completion_tokens(), (7, false));
    assert_eq!(metrics.prompt_tokens(), Some(10));
}

#[test]
fn total_and_tokens_per_sec() {
    let mut metrics = MetricsAccumulator::default();
    metrics.note_chunk(80);
    metrics.note_delta("12345678", 100);
    metrics.note_chunk(150);
    assert_eq!(metrics.chunk_count, 2);
    // Chunk marks feed the interval chart: first mark as-is, then gaps.
    assert_eq!(metrics.chunk_gaps(), vec![80, 70]);
    // While running: total = wall clock.
    assert_eq!(metrics.total_ms(500), 500);
    // Finish pins it.
    metrics.finish(2000);
    assert_eq!(metrics.total_ms(9000), 2000);
    // 8 chars → est. 2 tokens in 2s = 1.0 tok/s.
    assert_eq!(metrics.tokens_per_sec(0), 1.0);
}

#[test]
fn est_tokens_rounds_up() {
    assert_eq!(est_tokens(0), 0);
    assert_eq!(est_tokens(1), 1);
    assert_eq!(est_tokens(8), 2);
    assert_eq!(est_tokens(9), 3);
}

#[test]
fn decode_chat_chunks() {
    use sseva::core::protocol::StreamItem;
    use sseva::core::protocol::chat::decode_chat;
    use sseva::core::sse::SseEvent;

    let event = |data: &str| SseEvent {
        event: None,
        data: data.to_string(),
        raw: String::new(),
    };

    // Role-only chunk.
    assert_eq!(
        decode_chat(&event(r#"{"choices":[{"delta":{"role":"assistant"}}]}"#)),
        vec![StreamItem::Ignored]
    );
    // Delta + empty-choices usage chunk.
    assert_eq!(
        decode_chat(&event(r#"{"choices":[{"delta":{"content":"Hi"}}]}"#)),
        vec![StreamItem::Delta("Hi".into())]
    );
    assert_eq!(
        decode_chat(&event(
            r#"{"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#
        )),
        vec![StreamItem::Usage {
            prompt_tokens: Some(5),
            completion_tokens: Some(2)
        }]
    );
    // [DONE] sentinel, non-JSON keep-alive, mid-stream error.
    assert_eq!(decode_chat(&event("[DONE]")), vec![StreamItem::Done]);
    assert_eq!(decode_chat(&event(": ping")), vec![StreamItem::Ignored]);
    assert_eq!(
        decode_chat(&event(r#"{"error":{"message":"rate limited"}}"#)),
        vec![StreamItem::Failed("rate limited".into())]
    );
    // Non-streaming shape: choices[0].message.content + top-level usage.
    assert_eq!(
        decode_chat(&event(
            r#"{"choices":[{"message":{"content":"full reply"}}],"usage":{"prompt_tokens":1,"completion_tokens":9}}"#
        )),
        vec![
            StreamItem::Delta("full reply".into()),
            StreamItem::Usage {
                prompt_tokens: Some(1),
                completion_tokens: Some(9)
            }
        ]
    );
}
