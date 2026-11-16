//! Metric accumulation: caller-relative ms timestamps in → numbers out.
//! No clocks inside, so tests are deterministic.

/// Provider-reported token usage.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

/// chars/4 token estimate (OpenAI-style rough heuristic).
pub fn est_tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(4)
}

/// Streaming run metrics, fed by the UI consumer as events arrive.
#[derive(Clone, Debug, Default)]
pub struct MetricsAccumulator {
    /// Time of the first text delta (connect + TTFT included).
    pub first_delta_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    /// SSE data events received (content or not).
    pub chunk_count: u64,
    pub chars: usize,
    pub usage: Option<Usage>,
}

impl MetricsAccumulator {
    pub fn note_chunk(&mut self) {
        self.chunk_count += 1;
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

    /// Completion tokens: provider usage when present, else the chars/4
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
