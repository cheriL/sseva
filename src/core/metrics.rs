//! Metric accumulation: caller-relative ms timestamps in → numbers out.
//! No clocks inside, so tests are deterministic.

use serde::{Deserialize, Serialize};

/// Provider-reported token usage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

/// Token estimate from a text's UTF-8 byte length: bytes ÷ 4. ASCII averages
/// ~4 chars per token on the common BPE vocabularies; CJK is 3 bytes per char,
/// so it lands near 0.75 tokens/char — between DeepSeek's ~0.6 and OpenAI's
/// ~1. Always an estimate (`est.` / `≈` in the UI); provider-reported usage is
/// exact.
pub fn est_tokens(bytes: usize) -> u64 {
    (bytes as u64).div_ceil(4)
}

/// [`est_tokens`] over a text.
pub fn estimate_tokens(text: &str) -> u64 {
    est_tokens(text.len())
}

/// Chunk marks kept for the Metrics chart; plenty for a legible bar row.
const MARK_CAP: usize = 1000;

/// Streaming run metrics, fed by the UI consumer as events arrive. Persisted
/// with each history entry, so new fields need serde defaults.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MetricsAccumulator {
    /// Time of the first text delta (connect + TTFT included).
    pub first_delta_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    /// SSE data events received (content or not).
    pub chunk_count: u64,
    /// UTF-8 byte length of the assembled text (feeds the est. token count).
    pub chars: usize,
    pub usage: Option<Usage>,
    /// Tool calls the model started (ToolStart items).
    pub tool_calls: u64,
    /// Elapsed ms at each received data event (first `MARK_CAP` kept).
    pub chunk_marks: Vec<u64>,
}

impl MetricsAccumulator {
    pub fn note_chunk(&mut self, now_ms: u64) {
        self.chunk_count += 1;
        if self.chunk_marks.len() < MARK_CAP {
            self.chunk_marks.push(now_ms);
        }
    }

    pub fn note_tool_call(&mut self) {
        self.tool_calls += 1;
    }

    /// Inter-chunk intervals for the Metrics chart: the first mark as-is
    /// (the wait for the first chunk), then each gap to the previous chunk.
    pub fn chunk_gaps(&self) -> Vec<u64> {
        let mut prev = 0;
        self.chunk_marks
            .iter()
            .map(|&ms| {
                let gap = ms - prev;
                prev = ms;
                gap
            })
            .collect()
    }

    pub fn note_delta(&mut self, text: &str, now_ms: u64) {
        if self.first_delta_ms.is_none() {
            self.first_delta_ms = Some(now_ms);
        }
        self.chars += text.len();
    }

    /// Later usage wins — the include_usage chunk arrives after the deltas.
    pub fn note_usage(&mut self, usage: Usage) {
        self.usage = Some(usage);
    }

    pub fn finish(&mut self, now_ms: u64) {
        self.ended_ms = Some(now_ms);
    }

    pub fn ttft_ms(&self) -> Option<u64> {
        self.first_delta_ms
    }

    /// Ended time while running, wall clock otherwise.
    pub fn total_ms(&self, now_ms: u64) -> u64 {
        self.ended_ms.unwrap_or(now_ms)
    }

    /// Completion tokens: provider usage when present, else the bytes/4
    /// estimate. The bool marks estimated.
    pub fn completion_tokens(&self) -> (u64, bool) {
        match self.usage.and_then(|u| u.completion_tokens) {
            Some(tokens) => (tokens, false),
            None => (est_tokens(self.chars), true),
        }
    }

    pub fn prompt_tokens(&self) -> Option<u64> {
        self.usage.and_then(|u| u.prompt_tokens)
    }

    pub fn tokens_per_sec(&self, now_ms: u64) -> f64 {
        let (tokens, _) = self.completion_tokens();
        let secs = self.total_ms(now_ms).max(1) as f64 / 1000.;
        tokens as f64 / secs
    }
}
