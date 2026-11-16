//! Run-facing errors: transport failures vs HTTP + provider body.

/// Why a run failed. The provider body is kept verbatim — it is usually JSON
/// and renders pretty-printed in the Raw view.
#[derive(Clone, Debug, PartialEq)]
pub enum RunError {
    Http { status: u16, body: String },
    Transport(String),
}

impl RunError {
    /// One-line summary for the status bar (`401 · Invalid API key`).
    pub fn summary(&self) -> String {
        match self {
            RunError::Http { status, body } => {
                let reason = serde_json::from_str::<serde_json::Value>(body)
                    .ok()
                    .and_then(|v| {
                        v.pointer("/error/message")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    });
                match reason {
                    Some(reason) => format!("{status} · {reason}"),
                    None => format!("{status}"),
                }
            }
            RunError::Transport(message) => message.clone(),
        }
    }
}
