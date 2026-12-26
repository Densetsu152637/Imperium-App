//! What each Claude model takes over the Messages API, by its id. Facts from
//! platform.claude.com/docs/en/build-with-claude/effort and
//! .../build-with-claude/thinking/reference/configuration and
//! .../agents-and-tools/tool-use/define-tools, read on 2026-12-27.

use imperium_api::Pricing;

/// How a model is asked to think.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Thinking {
    /// `{"type": "adaptive"}`: Claude 4.6 and later.
    Adaptive,
    /// `{"type": "enabled", "budget_tokens": N}`: Claude 4.5 and earlier.
    Budget,
}

/// What a model takes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Model {
    pub(crate) thinking: Thinking,
    /// Takes `output_config.effort`.
    pub(crate) supports_effort: bool,
    /// Takes the effort `max`.
    pub(crate) supports_max: bool,
    /// Thinks when the request has no `thinking` field.
    pub(crate) thinks_by_default: bool,
    /// Runs the prefix check on thinking blocks sent back
    /// (platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks).
    pub(crate) preserves_thinking: bool,
    /// Takes a `tool_choice` of `any` or `tool`.
    pub(crate) forced_tool_ok: bool,
    /// The most tokens one reply may have, where Anthropic's table names it.
    pub(crate) max_output: Option<u32>,
}

/// A model not in the table, newer than those in it: adaptive, with every effort, and sent no
/// forced tool choice, which the latest models refuse.
const NEWER: Model = Model {
    thinking: Thinking::Adaptive,
    supports_effort: true,
    supports_max: true,
    thinks_by_default: true,
    preserves_thinking: true,
    forced_tool_ok: false,
    max_output: None,
};

/// A model older than effort: a thinking budget and nothing else.
const OLD: Model = Model {
    thinking: Thinking::Budget,
    supports_effort: false,
    supports_max: false,
    thinks_by_default: false,
    preserves_thinking: false,
    forced_tool_ok: true,
    max_output: None,
};

/// What the model `id` takes.
pub(crate) fn lookup(id: &str) -> Model {
    let max_output = max_output(id);
    Model {
        max_output,
        ..kind(&id.to_ascii_lowercase())
    }
}

fn kind(id: &str) -> Model {
    let Some(rest) = id.strip_prefix("claude-") else {
        return NEWER;
    };
    let mut parts = rest.split('-');
    let family = parts.next().unwrap_or_default();
    if family.starts_with(|c: char| c.is_ascii_digit()) {
        // `claude-3-5-sonnet-...`: the version comes first in these.
        return OLD;
    }
    let version = parts.next();
    // Claude 5 and later think unless told not to.
    let five = Model {
        preserves_thinking: false,
        forced_tool_ok: true,
        ..NEWER
    };
    if (family, version) == ("mythos", Some("preview")) {
        return five;
    }
    let Some(major) = version.and_then(|part| part.parse::<u32>().ok()) else {
        return NEWER;
    };
    let minor = minor(parts.next());
    // Claude 4.6 to 4.8 are adaptive only when asked.
    let four = Model {
        thinks_by_default: false,
        ..five
    };
    match (family, major, minor) {
        ("fable" | "mythos", 5, 0) | ("opus" | "sonnet", 5, 0) => five,
        ("haiku", 5, 5) => Model {
            preserves_thinking: true,
            ..five
        },
        ("fable" | "mythos", 5, 1 | 2) | ("opus" | "sonnet", 5, 5 | 6) => NEWER,
        ("opus", 4, 6..=8) | ("sonnet", 4, 6) => four,
        ("opus", 4, 5) => Model {
            supports_effort: true,
            ..OLD
        },
        (_, 4, 0..=5) => OLD,
        (_, ..4, _) => OLD,
        _ => NEWER,
    }
}

/// The minor version from the part after the major one, which in `claude-opus-4-20250514` is
/// the date.
fn minor(part: Option<&str>) -> u32 {
    part.and_then(|part| part.parse::<u32>().ok())
        .filter(|minor| *minor < 100)
        .unwrap_or(0)
}

/// The most tokens one reply of a Claude model may have, from Anthropic's table of all models
/// (platform.claude.com/docs/en/models/overview, read on 2026-12-27); `None` for a model that is
/// not in it.
pub(crate) fn max_output(model: &str) -> Option<u32> {
    let model = model.to_ascii_lowercase();
    let mut parts = model.strip_prefix("claude-")?.split('-');
    let family = parts.next()?;
    let version = parts.next()?;
    if (family, version) == ("mythos", "preview") {
        return Some(128_000);
    }
    let major: u32 = version.parse().ok()?;
    match (family, major, minor(parts.next())) {
        ("fable" | "mythos", 5, 0..=2) | ("opus" | "sonnet", 5, 0 | 5 | 6) | ("haiku", 5, 5) => {
            Some(128_000)
        }
        ("opus", 4, 6..=8) | ("sonnet", 4, 6) => Some(128_000),
        ("opus" | "sonnet" | "haiku", 4, 5) | ("sonnet", 4, 0) => Some(64_000),
        ("opus", 4, 0 | 1) => Some(32_000),
        _ => None,
    }
}

/// `pricing` with the cache prices it leaves out set from Anthropic's multipliers of the input
/// price (platform.claude.com/docs/en/build-with-claude/prompt-caching#pricing): a 5-minute write
/// 1.25 times; a read 0.025 times on Fable and Mythos 5.1 and 5.2, 0.05 times on Opus and Sonnet
/// 5.5 and 5.6, else 0.1 times. A price the user set stays.
pub fn anthropic_cache_pricing(model: &str, pricing: Pricing) -> Pricing {
    let id = model.to_ascii_lowercase();
    let mut parts = id.strip_prefix("claude-").unwrap_or_default().split('-');
    let family = parts.next().unwrap_or_default();
    let major = parts.next().and_then(|part| part.parse::<u32>().ok());
    let read = match (family, major, minor(parts.next())) {
        ("fable" | "mythos", Some(5), 1 | 2) => 0.025,
        ("opus" | "sonnet", Some(5), 5 | 6) => 0.05,
        _ => 0.1,
    };
    let input = pricing.input_usd_per_mtok;
    Pricing {
        cached_input_usd_per_mtok: pricing.cached_input_usd_per_mtok.or(Some(input * read)),
        cache_write_usd_per_mtok: pricing.cache_write_usd_per_mtok.or(Some(input * 1.25)),
        ..pricing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_model_takes_what_the_documentation_says() {
        let row = |id: &str| {
            let m = lookup(id);
            (
                m.thinking == Thinking::Adaptive,
                m.supports_effort,
                m.supports_max,
                m.thinks_by_default,
                m.forced_tool_ok,
            )
        };
        for id in [
            "claude-fable-5",
            "claude-mythos-preview",
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-haiku-5-5",
        ] {
            assert_eq!(row(id), (true, true, true, true, true), "{id}");
        }
        for id in [
            "claude-fable-5-1",
            "claude-mythos-5-2",
            "claude-opus-5-5",
            "claude-opus-5-6",
            "claude-sonnet-5-5",
            "claude-sonnet-5-6",
            "claude-opus-9",
            "claude-nova-6",
            "my-gateway-model",
        ] {
            assert_eq!(row(id), (true, true, true, true, false), "{id}");
        }
        for id in [
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
            "claude-sonnet-4-6",
        ] {
            assert_eq!(row(id), (true, true, true, false, true), "{id}");
        }
        assert_eq!(
            row("claude-opus-4-5-20251101"),
            (false, true, false, false, true)
        );
        for id in [
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-5",
            "claude-opus-4-1-20250805",
            "claude-sonnet-4-20250514",
            "claude-3-5-sonnet-20241022",
        ] {
            assert_eq!(row(id), (false, false, false, false, true), "{id}");
        }
    }
}

#[cfg(test)]
mod price_tests {
    use super::*;

    #[test]
    fn cache_prices_left_out_follow_the_models_multipliers() {
        let plain = Pricing {
            input_usd_per_mtok: 4.0,
            output_usd_per_mtok: 20.0,
            cached_input_usd_per_mtok: None,
            cache_write_usd_per_mtok: None,
        };
        // The documented prices per million tokens of input at $4, $10 and $3.
        for (model, input, read, write) in [
            ("claude-opus-5-6", 4.0, 0.2, 5.0),
            ("claude-fable-5-1", 10.0, 0.25, 12.5),
            ("claude-sonnet-4-6", 3.0, 0.3, 3.75),
        ] {
            let priced = anthropic_cache_pricing(
                model,
                Pricing {
                    input_usd_per_mtok: input,
                    ..plain
                },
            );
            let near = |price: Option<f64>, want: f64| (price.unwrap() - want).abs() < 1e-9;
            assert!(near(priced.cached_input_usd_per_mtok, read), "{model}");
            assert!(near(priced.cache_write_usd_per_mtok, write), "{model}");
        }
        let own = Pricing {
            cached_input_usd_per_mtok: Some(1.0),
            cache_write_usd_per_mtok: Some(2.0),
            ..plain
        };
        assert_eq!(anthropic_cache_pricing("claude-opus-5-6", own), own);
    }
}
