//! What a Ratio program asks of a model's thinking (`effort`, `thinking`), as Imperium's clients
//! send it, and the most a local call may think.

use imperium_api::Effort;
use imperium_models::ReasoningStyle;

use super::*;
use crate::thinking::ThinkingAllowance;

/// The effort of the agent whose turn a program runs, read at each call.
pub(crate) type EffortNow = Arc<dyn Fn() -> Effort + Send + Sync>;

/// How one model call may think.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Thinking {
    /// The effort the request carries; `None` sends none.
    pub(super) effort: Option<Effort>,
    /// A local model answers without thinking first.
    pub(super) off: bool,
    /// The most a local model may think; `None` is no limit.
    pub(super) allowance: Option<ThinkingAllowance>,
}

/// What a program set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Off,
    At(Effort),
}

impl RatioHost {
    /// The thinking of a call to `entry`: the call's own `opts`, else the frame's settings, else
    /// the effort of the agent now, where the call has it ([`has_agents_effort`], for which
    /// `seam` and `max_tokens` are the request's). `cap` is the program's hard cap
    /// (`thinking.budget_tokens`, 0 is no thinking); a local call may think up to the lower of it
    /// and what its effort allows. An effort the model or its endpoint cannot take is left out,
    /// with a notice.
    pub(super) fn thinking_for(
        &self,
        frame: &FrameCtx,
        entry: &ModelEntry,
        opts: Option<&Value>,
        cap: Option<u64>,
        seam: &RequestSeam,
        max_tokens: Option<u64>,
    ) -> Thinking {
        let of_call = |field: &str| opts.and_then(|o| o.field(field));
        let asked = if cap == Some(0) {
            Some(Asked::Off)
        } else {
            self.asked(of_call("thinking"), of_call("effort"))
                .or_else(|| {
                    self.asked(
                        frame.settings.thinking.clone(),
                        frame.settings.effort.clone(),
                    )
                })
        };
        let reasons = entry.calls.runtime.reasons(&entry.model);
        let takes = reasons && takes_effort(entry);
        let effort = match asked {
            Some(Asked::Off) => takes.then_some(Effort::Low),
            Some(Asked::At(effort)) => takes.then_some(effort),
            None => (reasons && has_agents_effort(entry, opts, seam, max_tokens))
                .then(|| self.effort.as_ref().map(|now| now()))
                .flatten(),
        };
        // Off is met by a model that does not think, and by Anthropic's, which think only when
        // asked to.
        let met = match asked {
            None => true,
            Some(Asked::At(_)) => takes,
            Some(Asked::Off) => {
                takes
                    || !reasons
                    || entry.model.local
                    || style(entry) == ReasoningStyle::AnthropicThinking
            }
        };
        if !met {
            self.notice_unapplied("a reasoning effort", entry);
        }
        if !entry.model.local {
            return Thinking {
                effort,
                ..Thinking::default()
            };
        }
        let cap = cap
            .filter(|cap| *cap > 0)
            .map(|cap| u32::try_from(cap).unwrap_or(u32::MAX));
        let runtime = &entry.calls.runtime;
        // In force also for a model not known to reason, should it think all the same.
        let in_force = match asked {
            Some(Asked::At(effort)) => effort,
            _ => self.effort.as_ref().map(|now| now()).unwrap_or_default(),
        };
        Thinking {
            effort,
            off: asked == Some(Asked::Off),
            allowance: ThinkingAllowance::new(
                in_force,
                runtime.thinking_allowance(&entry.model),
                cap,
                runtime.reply_cap(&entry.model),
            ),
        }
    }

    /// What one place (a call's options, a frame's settings) asks: `thinking.off`, then
    /// `thinking.effort`, then `effort`.
    fn asked(&self, thinking: Option<Value>, effort: Option<Value>) -> Option<Asked> {
        let field = |name: &str| thinking.as_ref().and_then(|t| t.field(name));
        if field("off").and_then(|off| off.as_bool()) == Some(true) {
            return Some(Asked::Off);
        }
        field("effort")
            .and_then(|value| self.effort_of(&value))
            .or_else(|| effort.and_then(|value| self.effort_of(&value)))
            .map(Asked::At)
    }

    /// An `Effort` value as Imperium's: Ratio gives a host an enum's name only as JSON.
    fn effort_of(&self, value: &Value) -> Option<Effort> {
        let prepared = lock(&self.prepared).clone()?;
        let json = ::ratio::interp::to_json_text(&prepared, value);
        let name: String = serde_json::from_str(&json).ok()?;
        Effort::ALL.into_iter().find(|e| e.as_str() == name)
    }
}

fn style(entry: &ModelEntry) -> ReasoningStyle {
    ReasoningStyle::for_base_url(&entry.model.endpoint.base_url)
}

/// Whether the entry's endpoint takes an effort a program asks for. Anthropic's form is a
/// thinking budget, which refuses the temperature most programs set, so none is sent there.
fn takes_effort(entry: &ModelEntry) -> bool {
    entry.model.local
        || matches!(
            style(entry),
            ReasoningStyle::ReasoningEffort | ReasoningStyle::OpenRouter
        )
}

/// Whether a call for which the program asks no effort has the one of its agent: every call of a
/// local model, and of any other model the calls to the agent's own model that the native loop
/// could make as well, so that none is refused, cut short or priced otherwise than there:
///
/// - Not one the program caps (`max_tokens`): a reply shares its cap with the thinking, and more
///   of that would leave less for the answer.
/// - To a provider that takes the effort as a reasoning or thinking option of its own
///   (OpenRouter, Imperium Cloud, Anthropic), not one with a schema or sampling, which it may
///   refuse beside that option; to Anthropic, whose form is a budget out of the reply's tokens,
///   only one with no reply limit at all.
fn has_agents_effort(
    entry: &ModelEntry,
    opts: Option<&Value>,
    seam: &RequestSeam,
    max_tokens: Option<u64>,
) -> bool {
    if entry.model.local {
        return true;
    }
    // The frame's cap is not in `opts`: a limit below the model's own is one either way.
    let most = entry.card.max_output;
    let capped = caps_itself(opts, most)
        || max_tokens.is_some_and(|asked| most.is_none_or(|most| asked < most));
    if !entry.agents_own || capped {
        return false;
    }
    let cloud = entry.model.kind == imperium_config::IMPERIUM_KIND;
    match style(entry) {
        ReasoningStyle::ReasoningEffort => !cloud || seam.is_empty(),
        ReasoningStyle::OpenRouter => seam.is_empty(),
        ReasoningStyle::AnthropicThinking => seam.is_empty() && max_tokens.is_none(),
        ReasoningStyle::Unsupported => false,
    }
}

/// Whether the program's own `max_tokens` (`opts.sampling.max_tokens`, or `opts.max_tokens`) is
/// what bounds the reply, rather than the model's: Ratio fills in the model's when a program sets
/// none, so the request's number alone does not say.
pub(super) fn caps_itself(opts: Option<&Value>, most: Option<u64>) -> bool {
    opts.and_then(|o| {
        o.field("sampling")
            .and_then(|s| s.field("max_tokens"))
            .or_else(|| o.field("max_tokens"))
    })
    .and_then(|m| m.as_int())
    .and_then(|m| u64::try_from(m).ok())
    .is_some_and(|asked| most.is_none_or(|most| asked <= most))
}
