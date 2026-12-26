use serde::{Deserialize, Serialize};

use crate::Usage;

/// Prices in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Pricing {
    /// Price of a million prompt tokens, in US dollars.
    pub input_usd_per_mtok: f64,
    /// Price of a million completion tokens, in US dollars.
    pub output_usd_per_mtok: f64,
    /// Price of prompt tokens served from the provider's cache; defaults to the input price.
    #[serde(default)]
    pub cached_input_usd_per_mtok: Option<f64>,
    /// Price of prompt tokens written into the provider's cache; defaults to the input price.
    #[serde(default)]
    pub cache_write_usd_per_mtok: Option<f64>,
}

impl Pricing {
    /// What `usage` costs at these prices, in US dollars.
    pub fn cost_usd(&self, usage: &Usage) -> f64 {
        let cached = usage.cached_tokens.min(usage.prompt_tokens);
        let written = usage.cache_write_tokens.min(usage.prompt_tokens - cached);
        let uncached = usage.prompt_tokens - cached - written;
        let write_price = self
            .cache_write_usd_per_mtok
            .unwrap_or(self.input_usd_per_mtok);
        let cached_price = self
            .cached_input_usd_per_mtok
            .unwrap_or(self.input_usd_per_mtok);
        (uncached as f64 * self.input_usd_per_mtok
            + cached as f64 * cached_price
            + written as f64 * write_price
            + usage.completion_tokens as f64 * self.output_usd_per_mtok)
            / 1_000_000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_prompt_tokens_use_the_cached_price() {
        let pricing = Pricing {
            input_usd_per_mtok: 2.0,
            output_usd_per_mtok: 10.0,
            cached_input_usd_per_mtok: Some(0.5),
            cache_write_usd_per_mtok: None,
        };
        let usage = Usage {
            prompt_tokens: 1_000_000,
            completion_tokens: 100_000,
            cached_tokens: 400_000,
            cache_write_tokens: 0,
            charged: None,
            cost_unknown: false,
        };
        // 600k × $2 + 400k × $0.5 + 100k × $10, per million.
        assert!((pricing.cost_usd(&usage) - 2.4).abs() < 1e-9);

        let no_cache_price = Pricing {
            cached_input_usd_per_mtok: None,
            cache_write_usd_per_mtok: None,
            ..pricing
        };
        assert!((no_cache_price.cost_usd(&usage) - 3.0).abs() < 1e-9);

        // 100k of the prompt written at $2.5: 500k × $2 + 100k × $2.5 + 400k × $0.5 + 100k × $10.
        let written = Usage {
            cache_write_tokens: 100_000,
            ..usage
        };
        let with_write_price = Pricing {
            cache_write_usd_per_mtok: Some(2.5),
            ..pricing
        };
        assert!((with_write_price.cost_usd(&written) - 2.45).abs() < 1e-9);
        assert!((pricing.cost_usd(&written) - 2.4).abs() < 1e-9);
    }
}
