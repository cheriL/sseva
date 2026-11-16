//! Built-in vendor host presets for the connection-row combobox.
//! Free input stays first-class; these are just quick picks.

pub struct HostPreset {
    pub name: &'static str,
    pub host: &'static str,
}

pub const HOST_PRESETS: &[HostPreset] = &[
    HostPreset {
        name: "OpenAI",
        host: "https://api.openai.com",
    },
    HostPreset {
        name: "Anthropic",
        host: "https://api.anthropic.com",
    },
    HostPreset {
        name: "DeepSeek",
        host: "https://api.deepseek.com",
    },
    HostPreset {
        name: "GLM",
        host: "https://api.open.bigmodel.cn",
    },
    HostPreset {
        name: "Kimi",
        host: "https://api.moonshot.cn",
    },
    HostPreset {
        name: "Ollama",
        host: "http://localhost:11434",
    },
    // Local dev server (scripts/mock_sse.py default port).
    HostPreset {
        name: "localhost",
        host: "http://localhost:8787",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_unique_nonempty_hosts() {
        let mut hosts: Vec<&str> = HOST_PRESETS.iter().map(|preset| preset.host).collect();
        hosts.sort_unstable();
        assert!(hosts.windows(2).all(|pair| pair[0] != pair[1]));
        assert!(
            HOST_PRESETS
                .iter()
                .all(|preset| !preset.host.is_empty() && !preset.name.is_empty())
        );
    }
}
