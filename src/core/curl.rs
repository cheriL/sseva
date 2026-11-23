//! Copy-as-cURL export (POSIX single-quoting, `-N` for streaming).

use super::runner::ConnConfig;

/// Mask a secret for sharing: keep a short prefix, hide the rest.
pub fn mask_secret(secret: &str) -> String {
    let trimmed = secret.trim();
    let prefix: String = trimmed.chars().take(4).collect();
    if trimmed.chars().count() <= 8 {
        "••••".to_string()
    } else {
        format!("{prefix}••••")
    }
}

/// POSIX shell quoting: leave safe words bare, single-quote everything else
/// (embedded quotes via the `'\''` escape).
pub fn sh_quote(text: &str) -> String {
    let safe = !text.is_empty()
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | '=' | ':' | ',' | '@' | '+')
        });
    if safe {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Build a runnable cURL command from a ready request. Body should be compact
/// JSON. Connection settings ride along (`--proxy` / `--cacert`) so the export
/// reproduces what sseva would send.
pub fn build(url: &str, headers: &[(String, String)], body: &str, conn: &ConnConfig) -> String {
    let mut lines = vec![format!("curl -N -X POST {}", sh_quote(url))];
    if !conn.proxy.trim().is_empty() {
        lines.push(format!("  --proxy {}", sh_quote(conn.proxy.trim())));
    }
    if !conn.ca_path.trim().is_empty() {
        lines.push(format!("  --cacert {}", sh_quote(conn.ca_path.trim())));
    }
    for (key, value) in headers {
        lines.push(format!("  -H {}", sh_quote(&format!("{key}: {value}"))));
    }
    lines.push(format!("  -d {}", sh_quote(body)));
    lines.join(" \\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_words_stay_unquoted() {
        assert_eq!(sh_quote("sk-abc123"), "sk-abc123");
        assert_eq!(sh_quote("a/b=c:d"), "a/b=c:d");
    }

    #[test]
    fn special_chars_get_quoted() {
        assert_eq!(sh_quote("hello world"), "'hello world'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn mask_keeps_prefix() {
        assert_eq!(mask_secret("sk-1234567890abc"), "sk-1••••");
        assert_eq!(mask_secret("short"), "••••");
        assert_eq!(mask_secret(""), "••••");
    }

    #[test]
    fn build_shape() {
        let out = build(
            "https://api.openai.com/v1/chat/completions",
            &[("Authorization".into(), "Bearer sk-1••••".into())],
            "{\"model\":\"gpt\"}",
            &ConnConfig::default(),
        );
        assert!(out.starts_with("curl -N -X POST https://api.openai.com/v1/chat/completions"));
        assert!(out.contains("-H 'Authorization: Bearer sk-1••••'"));
        assert!(out.ends_with("-d '{\"model\":\"gpt\"}'"));
        assert_eq!(out.matches(" \\\n").count(), 2);
    }

    #[test]
    fn build_carries_connection_settings() {
        let out = build(
            "https://api.openai.com/v1/chat/completions",
            &[],
            "{}",
            &ConnConfig {
                proxy: "socks5://127.0.0.1:7890".into(),
                timeout_secs: 30,
                ca_path: "/tmp/mitm ca.pem".into(),
            },
        );
        // Connection flags sit right after the URL, before headers/body.
        let second_line = out.lines().nth(1).unwrap();
        assert!(second_line.starts_with("  --proxy socks5://127.0.0.1:7890"));
        assert!(out.contains("  --cacert '/tmp/mitm ca.pem'"));
    }
}
