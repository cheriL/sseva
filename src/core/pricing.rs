//! Per-model pricing (USD per 1M tokens), persisted to pricing.json. Prices
//! are the user's own — hosts serve the same model id at different rates, so
//! nothing is bundled. A run's cost is always computed live from its reported
//! usage × the current price; history stores no cost.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{metrics::MetricsAccumulator, paths};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelPrice {
    /// Model id exactly as the request sends it.
    pub model: String,
    /// USD per 1M prompt tokens (None = not counted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    /// USD per 1M completion tokens (None = not counted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
}

impl ModelPrice {
    /// Cost of one call from its token counts. A side counts only when both
    /// its price and its count are known; `None` when neither does.
    pub fn cost(&self, prompt_tokens: Option<u64>, completion_tokens: Option<u64>) -> Option<f64> {
        let side = |price: Option<f64>, tokens: Option<u64>| {
            price
                .zip(tokens)
                .map(|(price, tokens)| price * tokens as f64 / 1e6)
        };
        let (input, output) = (
            side(self.input, prompt_tokens),
            side(self.output, completion_tokens),
        );
        match (input, output) {
            (None, None) => None,
            (input, output) => Some(input.unwrap_or(0.) + output.unwrap_or(0.)),
        }
    }

    /// `in $2.50 · out $10.00` — `—` for an unset side.
    pub fn describe(&self) -> String {
        let side = |price: Option<f64>| price.map(fmt_price).unwrap_or_else(|| "—".into());
        format!("in {} · out {}", side(self.input), side(self.output))
    }
}

/// A configured unit price as typed, padded to cents: `$2.50`, `$0.125`.
pub fn fmt_price(price: f64) -> String {
    let text = format!("{price}");
    let (whole, mut frac) = match text.split_once('.') {
        Some((whole, frac)) => (whole, frac.to_string()),
        None => (text.as_str(), String::new()),
    };
    while frac.len() < 2 {
        frac.push('0');
    }
    format!("${whole}.{frac}")
}

/// A call cost: cents from $1 up, below that two significant digits (never
/// fewer than two decimals) so sub-cent calls stay readable — `$1.23`,
/// `$0.084`, `$0.0036`.
pub fn fmt_cost(cost: f64) -> String {
    if !cost.is_finite() || cost <= 0. {
        return "$0".into();
    }
    if cost >= 1. {
        return format!("${cost:.2}");
    }
    // Floor at the smallest printed unit so a real cost never reads as $0.
    let cost = cost.max(1e-6);
    let decimals = (2..=6)
        .find(|&d| (cost * 10f64.powi(d as i32)).round() >= 10.)
        .unwrap_or(6);
    format!("${cost:.decimals$}")
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PricingStore {
    #[serde(default)]
    pub prices: Vec<ModelPrice>,
}

impl PricingStore {
    pub fn path() -> PathBuf {
        paths::data_dir().join("pricing.json")
    }

    /// Missing or malformed file falls back to empty.
    pub fn load() -> Self {
        Self::load_at(&Self::path())
    }

    pub fn load_at(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Write-through save (same policy as library.json).
    pub fn save(&self) {
        if paths::ensure_data_dir().is_err() {
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), json);
        }
    }

    pub fn save_at(&self, path: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn get(&self, model: &str) -> Option<&ModelPrice> {
        self.prices.iter().find(|price| price.model == model)
    }

    /// Upsert by model; an entry with no side set is removed instead.
    pub fn set(&mut self, model: &str, input: Option<f64>, output: Option<f64>) {
        self.prices.retain(|price| price.model != model);
        if input.is_some() || output.is_some() {
            self.prices.push(ModelPrice {
                model: model.to_string(),
                input,
                output,
            });
        }
    }

    /// Cost of a call on `model`; `None` while it has no price.
    pub fn cost(
        &self,
        model: &str,
        prompt_tokens: Option<u64>,
        completion_tokens: Option<u64>,
    ) -> Option<f64> {
        self.get(model)?.cost(prompt_tokens, completion_tokens)
    }

    /// Cost of a run from its metrics — provider-reported usage only: an
    /// estimated completion count has no price, so that side is left out.
    pub fn run_cost(&self, model: &str, metrics: &MetricsAccumulator) -> Option<f64> {
        let (completion, estimated) = metrics.completion_tokens();
        self.cost(
            model,
            metrics.prompt_tokens(),
            (!estimated).then_some(completion),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::metrics::Usage;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("sseva-pricing-{name}-{}", std::process::id()))
    }

    #[test]
    fn set_upserts_and_removes_when_both_sides_unset() {
        let mut store = PricingStore::default();
        assert!(store.get("gpt-4o").is_none());
        store.set("gpt-4o", Some(2.5), None);
        store.set("gpt-4o", Some(2.5), Some(10.));
        // One entry per model — the second set replaced the first.
        assert_eq!(store.prices.len(), 1);
        assert_eq!(store.get("gpt-4o").unwrap().output, Some(10.));
        store.set("gpt-4o", None, None);
        assert!(store.prices.is_empty());
        // Exact model ids only: a dated snapshot is its own model.
        store.set("gpt-4o", Some(2.5), Some(10.));
        assert!(store.get("gpt-4o-2024-08-06").is_none());
    }

    #[test]
    fn cost_counts_only_known_sides() {
        let price = ModelPrice {
            model: "m".into(),
            input: Some(2.5),
            output: Some(10.),
        };
        // 1M prompt tokens at $2.50 + 100k completion tokens at $10.
        assert_eq!(price.cost(Some(1_000_000), Some(100_000)), Some(2.5 + 1.));
        // An unset side, or an unknown count, drops out of the sum.
        assert_eq!(price.cost(Some(1_000_000), None), Some(2.5));
        let input_only = ModelPrice {
            model: "m".into(),
            input: Some(2.5),
            output: None,
        };
        assert_eq!(input_only.cost(Some(200_000), Some(100_000)), Some(0.5));
        // Nothing known on either side.
        assert_eq!(input_only.cost(None, Some(100_000)), None);
        assert_eq!(price.cost(None, None), None);
    }

    #[test]
    fn run_cost_needs_reported_usage() {
        let mut store = PricingStore::default();
        store.set("m", Some(2.5), Some(10.));
        let mut metrics = MetricsAccumulator::default();
        // No usage yet: the chars/4 estimate has no price.
        metrics.note_delta("hello world", 10);
        assert_eq!(store.run_cost("m", &metrics), None);
        assert_eq!(store.run_cost("unpriced", &metrics), None);
        metrics.note_usage(Usage {
            prompt_tokens: Some(400_000),
            completion_tokens: Some(50_000),
        });
        assert_eq!(store.run_cost("m", &metrics), Some(1. + 0.5));
    }

    #[test]
    fn cost_and_price_formatting() {
        assert_eq!(fmt_cost(0.), "$0");
        assert_eq!(fmt_cost(f64::NAN), "$0");
        assert_eq!(fmt_cost(1.234), "$1.23");
        assert_eq!(fmt_cost(12.), "$12.00");
        // Below $1: two significant digits, never fewer than two decimals.
        assert_eq!(fmt_cost(0.5), "$0.50");
        assert_eq!(fmt_cost(0.084), "$0.084");
        assert_eq!(fmt_cost(0.0036), "$0.0036");
        assert_eq!(fmt_cost(0.0000123), "$0.000012");
        // A real cost never rounds away.
        assert_eq!(fmt_cost(5e-9), "$0.000001");

        assert_eq!(fmt_price(2.5), "$2.50");
        assert_eq!(fmt_price(10.), "$10.00");
        assert_eq!(fmt_price(0.125), "$0.125");
        assert_eq!(fmt_price(0.07), "$0.07");
        let price = ModelPrice {
            model: "m".into(),
            input: Some(0.125),
            output: None,
        };
        assert_eq!(price.describe(), "in $0.125 · out —");
    }

    #[test]
    fn serde_and_disk_roundtrip() {
        let mut store = PricingStore::default();
        store.set("gpt-4o", Some(2.5), Some(10.));
        store.set("kimi-k2", Some(0.6), None);
        let json = serde_json::to_string(&store).unwrap();
        assert!(json.contains(r#""model":"gpt-4o""#));
        assert!(json.contains(r#""input":2.5"#));
        let back: PricingStore = serde_json::from_str(&json).unwrap();
        assert_eq!(back, store);

        let path = temp_path("roundtrip.json");
        store.save_at(&path);
        assert_eq!(PricingStore::load_at(&path), store);
        let _ = std::fs::remove_file(&path);

        // Malformed or missing file loads empty, never panics.
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(PricingStore::load_at(&path), PricingStore::default());
        let _ = std::fs::remove_file(&path);
        assert_eq!(PricingStore::load_at(&path), PricingStore::default());
        // A file from before `output` existed still loads.
        let legacy: PricingStore =
            serde_json::from_str(r#"{"prices":[{"model":"m","input":1.0}]}"#).unwrap();
        assert_eq!(legacy.get("m").unwrap().output, None);
    }
}
