//! An effort in the form Anthropic's OpenAI-compatible endpoint takes: a thinking budget, which is
//! part of the reply's tokens, and so a reply limit above it.

use imperium_api::Effort;
use serde_json::{Value, json};

/// Thinking budget sent for each effort, in tokens.
const BUDGETS: [(Effort, u32); 4] = [
    (Effort::Low, 1024),
    (Effort::Medium, 4096),
    (Effort::High, 12_288),
    (Effort::Max, 24_000),
];
/// Smallest thinking budget Anthropic accepts.
const MIN_BUDGET: u32 = 1024;
/// Room for the answer beside the budget, for a model whose largest output is not known.
const ROOM: u32 = 32_000;
/// The same where the server refused more: with the largest budget it totals 32,000, the smallest
/// output limit among the Claude models that take a budget.
const LEAST_ROOM: u32 = 8_000;

/// The reply limit of a request that has none of its own. A budget needs one, and without
/// thinking the reply would have had all the provider allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplyLimit {
    /// The model's largest output where it is known, else the budget and [`ROOM`].
    Most,
    /// The budget and [`LEAST_ROOM`], which every Claude model takes.
    Least,
}

/// Adds `effort` to a request body. A `max_tokens` the body has is kept, and the budget fits
/// under it; one too small for the least budget leaves thinking off.
pub(super) fn add_thinking(body: &mut Value, effort: Effort, limit: ReplyLimit) {
    let budget = BUDGETS
        .iter()
        .find(|(level, _)| *level == effort)
        .map_or(MIN_BUDGET, |(_, budget)| *budget);
    let most = match body.get("max_tokens").and_then(Value::as_u64) {
        Some(own) => u32::try_from(own).unwrap_or(u32::MAX),
        None => {
            let known = body["model"].as_str().and_then(max_output);
            let most = match limit {
                ReplyLimit::Most => known.unwrap_or(budget + ROOM),
                ReplyLimit::Least => (budget + LEAST_ROOM).min(known.unwrap_or(u32::MAX)),
            };
            body["max_tokens"] = json!(most);
            most
        }
    };
    let budget = budget.min(most.saturating_sub(1));
    if budget >= MIN_BUDGET {
        body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
    }
}

/// The most tokens one reply of a Claude model may have, from Anthropic's table of all models
/// (platform.claude.com/docs/en/models/overview, read on 2026-12-27); `None` for a model that is
/// not in it.
fn max_output(model: &str) -> Option<u32> {
    let model = model.to_ascii_lowercase();
    let mut parts = model.strip_prefix("claude-")?.split('-');
    let family = parts.next()?;
    let version = parts.next()?;
    if (family, version) == ("mythos", "preview") {
        return Some(128_000);
    }
    let major: u32 = version.parse().ok()?;
    // The next part is the minor version or, in `claude-opus-4-20250514`, the date.
    let minor = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .filter(|minor| *minor < 100)
        .unwrap_or(0);
    match (family, major, minor) {
        ("fable" | "mythos", 5, 0..=2) | ("opus" | "sonnet", 5, 0 | 5 | 6) | ("haiku", 5, 5) => {
            Some(128_000)
        }
        ("opus", 4, 6..=8) | ("sonnet", 4, 6) => Some(128_000),
        ("opus" | "sonnet" | "haiku", 4, 5) | ("sonnet", 4, 0) => Some(64_000),
        ("opus", 4, 0 | 1) => Some(32_000),
        _ => None,
    }
}

/// Whether Anthropic's endpoint ignores an effort for `model`: from Claude 4.7 on, in the 5
/// family and in Mythos Preview, the model decides how much to think itself (adaptive thinking),
/// whatever the thinking budget says, so the level is not carried. Read from the id only; `false`
/// for an id not named so.
pub(super) fn ignores_effort(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    let version = model.strip_prefix("claude-").and_then(|rest| {
        let mut parts = rest.split('-');
        let family = parts.next()?;
        let major_part = parts.next()?;
        // Mythos Preview has no version number; it counts as the 5 family.
        if (family, major_part) == ("mythos", "preview") {
            return Some((5, 0));
        }
        let major = major_part.parse::<u32>().ok()?;
        // The next part is the minor version or, in `claude-opus-4-20250514`, the date.
        let minor = parts
            .next()
            .and_then(|part| part.parse::<u32>().ok())
            .filter(|minor| *minor < 100)
            .unwrap_or(0);
        Some((major, minor))
    });
    matches!(version, Some((major, minor)) if major >= 5 || (major == 4 && minor >= 7))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reply limit and the thinking budget of a request to `model`.
    fn sent(model: &str, own: Option<u32>, effort: Effort, limit: ReplyLimit) -> (u64, u64) {
        let mut body = json!({ "model": model });
        if let Some(own) = own {
            body["max_tokens"] = json!(own);
        }
        add_thinking(&mut body, effort, limit);
        (
            body["max_tokens"].as_u64().unwrap(),
            body["thinking"]["budget_tokens"].as_u64().unwrap_or(0),
        )
    }

    #[test]
    fn a_known_model_may_reply_as_long_as_it_can() {
        for (model, most) in [
            ("claude-opus-5-6", 128_000),
            ("claude-sonnet-4-6", 128_000),
            ("claude-haiku-4-5-20251001", 64_000),
            ("claude-sonnet-4-20250514", 64_000),
            ("claude-opus-4-1-20250805", 32_000),
        ] {
            let medium = sent(model, None, Effort::Medium, ReplyLimit::Most);
            assert_eq!(medium, (most, 4_096), "{model}");
            let max = sent(model, None, Effort::Max, ReplyLimit::Most);
            assert_eq!(max, (most, 24_000), "{model}");
        }
    }

    #[test]
    fn an_unknown_model_has_ample_room_beside_the_budget() {
        for model in ["claude-opus-9", "claude-sonnet-5-9", "claude", "m"] {
            let medium = sent(model, None, Effort::Medium, ReplyLimit::Most);
            assert_eq!(medium, (36_096, 4_096), "{model}");
            let max = sent(model, None, Effort::Max, ReplyLimit::Most);
            assert_eq!(max, (56_000, 24_000), "{model}");
        }
    }

    #[test]
    fn the_least_limit_is_the_budget_and_a_small_answer() {
        let least = |model| sent(model, None, Effort::Max, ReplyLimit::Least);
        assert_eq!(least("m"), (32_000, 24_000));
        assert_eq!(least("claude-opus-4-1"), (32_000, 24_000));
        let low = sent("claude-opus-5-6", None, Effort::Low, ReplyLimit::Least);
        assert_eq!(low, (9_024, 1_024));
    }

    #[test]
    fn a_limit_the_request_has_stays() {
        for limit in [ReplyLimit::Most, ReplyLimit::Least] {
            let own = |own| sent("claude-opus-5-6", Some(own), Effort::Max, limit);
            assert_eq!(own(5_000), (5_000, 4_999));
            assert_eq!(own(600), (600, 0), "too small for any budget");
        }
    }
}
