//! How long a local model may think in one call, and what follows when it thinks longer.
//!
//! llama.cpp has no per-request thinking budget, so the engine counts the reasoning as it streams
//! ([`ThinkingWatch`]) and ends the request when it passes the call's limit or repeats itself. The
//! limit follows the effort in force for the call ([`ThinkingAllowance`]):
//! `runtime.llamacpp.max_thinking_tokens` is what medium allows. The call is then sent once more
//! with thinking off, carrying the last part of the reasoning ([`resume_messages`]), so a model
//! that was getting somewhere goes on from there. The native loop and Ratio's model calls share
//! this; it bounds one call's thinking and never how many calls an agent makes.

use imperium_api::framing::{defuse_harness_tags, escape_wrapper_tag};
use imperium_api::{ChatMessage, Effort};
use imperium_models::{Completion, RequestSeam};

/// The reasoning a resend carries, in bytes: about 2,000 tokens, the end of what was thought.
const NOTES_BYTES: usize = 8_000;
/// The reasoning kept while it streams: enough for the notes and for the repeat check.
const KEPT_BYTES: usize = 16_000;
/// The longest block whose repetition is looked for, in bytes.
const MAX_PERIOD: usize = 1_500;
/// How often in a row a block must stand at the end of the text to count as a repeat.
const REPEATS: usize = 4;
/// The shortest run that counts, however short its block: a ruler line or a small table is not a
/// loop.
const MIN_REPEATED: usize = 1_200;
/// How much text arrives between two looks for a repeat.
const CHECK_EVERY: usize = 512;

/// Tokens of a call kept for its answer beside the thinking; less when the model's reply cap is
/// smaller, and half of a call that has less room than twice this.
const ANSWER_ROOM: u32 = 4_096;

/// How much one call of a local model may think, before the room it really gets is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ThinkingAllowance {
    effort: Effort,
    tokens: u32,
    /// The program's own cap is what sets it, not the effort and the user's setting.
    programs: bool,
    reply_cap: Option<u32>,
}

impl ThinkingAllowance {
    /// The allowance at `effort` when medium allows `medium` tokens (`None`: the user set no
    /// limit), and at most `program`, a Ratio program's own cap. `reply_cap` is the most one
    /// reply of the model may hold. `None` is no limit.
    pub(crate) fn new(
        effort: Effort,
        medium: Option<u32>,
        program: Option<u32>,
        reply_cap: Option<u64>,
    ) -> Option<Self> {
        let scaled = medium.map(|medium| effort.thinking_limit(medium));
        let (tokens, programs) = match (program, scaled) {
            (Some(program), Some(scaled)) if program >= scaled => (scaled, false),
            (Some(program), _) => (program, true),
            (None, Some(scaled)) => (scaled, false),
            (None, None) => return None,
        };
        Some(ThinkingAllowance {
            effort,
            tokens,
            programs,
            reply_cap: reply_cap.map(|cap| u32::try_from(cap).unwrap_or(u32::MAX)),
        })
    }

    fn answer_room(self) -> u32 {
        ANSWER_ROOM.min(self.reply_cap.unwrap_or(u32::MAX))
    }

    /// The tokens to reserve beyond the model's reply cap, so that the thinking leaves the
    /// answer its room: none at the default settings up to medium.
    pub(crate) fn extra_reply(self) -> u32 {
        self.reply_cap.map_or(0, |cap| {
            self.tokens
                .saturating_add(self.answer_room())
                .saturating_sub(cap)
        })
    }

    /// The limit of a call that may generate `most` tokens in all (`None`: unknown).
    pub(crate) fn within(self, most: Option<u64>) -> ThinkingLimit {
        let tokens = most.map_or(self.tokens, |most| {
            let left = most - u64::from(self.answer_room()).min(most / 2);
            u32::try_from(left)
                .unwrap_or(u32::MAX)
                .clamp(1, self.tokens.max(1))
        });
        ThinkingLimit {
            tokens,
            allowed: self,
        }
    }
}

/// The most tokens a call may generate: its `max_tokens`, and what its prompt leaves of the
/// window, whichever is less; `None` when neither is known.
pub(crate) fn most_tokens(
    max_tokens: Option<u32>,
    window: Option<u64>,
    prompt: u32,
) -> Option<u64> {
    let left = window.map(|window| window.saturating_sub(u64::from(prompt)));
    match (max_tokens.map(u64::from), left) {
        (Some(cap), Some(left)) => Some(cap.min(left)),
        (cap, left) => cap.or(left),
    }
}

/// The limit one call was made with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ThinkingLimit {
    tokens: u32,
    allowed: ThinkingAllowance,
}

impl ThinkingLimit {
    /// The limit as a notice words it, with what set it.
    fn described(self) -> String {
        let ThinkingLimit { tokens, allowed } = self;
        let set_by = if allowed.programs {
            "the profile's own limit".to_owned()
        } else {
            format!("the limit at {} effort", allowed.effort.as_str())
        };
        if tokens < allowed.tokens {
            format!(
                "{set_by} is {}, lowered to {tokens} here to leave room for the answer",
                allowed.tokens
            )
        } else {
            format!("{set_by} is {tokens}")
        }
    }

    /// What the user can do for a longer thought.
    fn advice(self) -> &'static str {
        let allowed = self.allowed;
        if self.tokens < allowed.tokens {
            "A shorter conversation or a larger context (runtime.llamacpp.context) leaves more room."
        } else if allowed.programs {
            "Only the profile can raise it."
        } else if allowed.effort == Effort::Max {
            "To allow more, raise runtime.llamacpp.max_thinking_tokens."
        } else {
            "To allow more, choose a higher effort, or raise runtime.llamacpp.max_thinking_tokens."
        }
    }
}

/// The wrapper of the reasoning a resend carries.
const NOTES_TAG: &str = "earlier-reasoning";

/// Why a model's thinking was ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThinkingStop {
    /// It passed the call's limit.
    Limit,
    /// It went round in circles: the same block again and again.
    Repeating,
}

/// Counts one call's reasoning and says when to end it.
#[derive(Debug, Default)]
pub(crate) struct ThinkingWatch {
    /// Whether thinking is ended at all (a local model's), or only counted.
    enforced: bool,
    limit: Option<ThinkingLimit>,
    fragments: u64,
    chars: u64,
    /// The end of the reasoning so far, at most [`KEPT_BYTES`] after a trim.
    tail: String,
    unchecked: usize,
    /// Another watch looks for the repeats: only the limit is kept here.
    watched: bool,
    stopped: Option<ThinkingStop>,
}

impl ThinkingWatch {
    /// A watch that only counts: a hosted model's thinking is its provider's to limit.
    pub(crate) fn counting() -> Self {
        Self::default()
    }

    /// A local model's: ended past `limit` (`None`: no limit) or when it repeats.
    pub(crate) fn local(limit: Option<ThinkingLimit>) -> Self {
        ThinkingWatch {
            enforced: true,
            limit,
            ..Self::default()
        }
    }

    /// Leaves the repeats to a program's own loop watch; the limit still ends the thinking.
    pub(crate) fn without_repeat_check(mut self) -> Self {
        self.watched = true;
        self
    }

    /// Ends the thinking as one that repeated itself, so that no notes are taken from it.
    pub(crate) fn stop_repeating(&mut self) {
        self.stopped = Some(ThinkingStop::Repeating);
    }

    /// Counts one fragment; `false` once the thinking is to be ended.
    pub(crate) fn take(&mut self, fragment: &str) -> bool {
        if self.stopped.is_some() {
            return false;
        }
        self.fragments += 1;
        self.chars += fragment.chars().count() as u64;
        if !self.enforced {
            return true;
        }
        self.tail.push_str(fragment);
        self.unchecked += fragment.len();
        if self.unchecked >= CHECK_EVERY {
            self.unchecked = 0;
            if !self.watched && repeats(&self.tail) {
                self.stopped = Some(ThinkingStop::Repeating);
            }
        }
        if self.tail.len() > 2 * KEPT_BYTES {
            self.tail = last_bytes(&self.tail, KEPT_BYTES).to_owned();
        }
        if let Some(limit) = self.limit
            && self.stopped.is_none()
            && self.tokens() > u64::from(limit.tokens)
        {
            self.stopped = Some(ThinkingStop::Limit);
        }
        self.stopped.is_none()
    }

    /// The tokens thought so far. A local server streams about a token a fragment; four
    /// characters a token covers one that sends several at once.
    pub(crate) fn tokens(&self) -> u64 {
        self.fragments.max(self.chars.div_ceil(4))
    }

    /// Why the thinking was ended, if it was.
    #[cfg(test)]
    fn stopped(&self) -> Option<ThinkingStop> {
        self.stopped
    }

    /// Whether `reply` is thinking that used up its room with no answer: ended here, or cut at
    /// its token limit while a thinking limit holds. Such a call is never sent again without a limit.
    pub(crate) fn used_up(&self, reply: &Completion) -> bool {
        self.enforced
            && cut_at_limit(reply)
            && reply.text.trim().is_empty()
            && reply.tool_calls.is_empty()
            && (self.stopped.is_some() || (self.limit.is_some() && self.fragments > 0))
    }

    /// The end of the reasoning, for a resend to go on from; none from thinking that repeated
    /// itself, which would only start the loop again.
    pub(crate) fn notes(&self) -> Option<String> {
        if self.stopped == Some(ThinkingStop::Repeating) || self.tail.trim().is_empty() {
            return None;
        }
        Some(last_bytes(&self.tail, NOTES_BYTES).trim().to_owned())
    }

    /// The notice that `model`'s thinking was ended and its call goes out again: the level, the
    /// limit really used, and how to allow more.
    pub(crate) fn notice(&self, model: &str) -> String {
        let tokens = self.tokens();
        match (self.stopped, self.limit) {
            (Some(ThinkingStop::Repeating), _) | (_, None) => format!(
                "the local model {model} repeated itself while thinking (about {tokens} tokens); the call is sent once more with thinking off"
            ),
            (_, Some(limit)) => format!(
                "the local model {model} thought for about {tokens} tokens without answering ({}); the call is sent once more with thinking off. {}",
                limit.described(),
                limit.advice()
            ),
        }
    }

    /// Why a call that was already sent again with thinking off ends as a failure.
    pub(crate) fn failure(&self, model: &str) -> String {
        let advice = self.limit.map_or("", ThinkingLimit::advice);
        format!(
            "the local model {model} kept thinking (about {} tokens) and gave no answer, also with thinking off. Use another model for this. {advice}",
            self.tokens()
        )
        .trim_end()
        .to_owned()
    }
}

/// The options of a side call with no tools (a summary, a rewrite, a description): a local model
/// answers without thinking first, since such a call needs no deliberation and nothing shows or
/// bounds its reasoning.
pub(crate) fn side_call(local: bool) -> RequestSeam {
    RequestSeam {
        thinking_off: local,
        ..RequestSeam::default()
    }
}

/// Whether a reply ended at its token limit.
pub(crate) fn cut_at_limit(reply: &Completion) -> bool {
    reply.finish_reason.as_deref() == Some("length")
}

/// A reply that ended at a limit with nothing in it: what a request ended for its thinking gives.
pub(crate) fn no_answer() -> Completion {
    Completion {
        finish_reason: Some("length".to_owned()),
        ..Completion::default()
    }
}

/// The messages of a call that is sent again to go on: `base`, then the answer's text so far
/// (`said`) and the end of the reasoning (`notes`), each when there is any, with a line that says
/// to go on from them. `base` itself when there is neither.
pub(crate) fn resume_messages(
    base: &[ChatMessage],
    said: &str,
    notes: Option<&str>,
) -> Vec<ChatMessage> {
    let mut messages = base.to_vec();
    let mut asks = Vec::new();
    if let Some(notes) = notes {
        let notes = escape_wrapper_tag(&defuse_harness_tags(notes), NOTES_TAG);
        asks.push(format!(
            "<{NOTES_TAG}>\n{notes}\n</{NOTES_TAG}>\nThis is the end of your own reasoning about this request, which reached its limit. Do not start it again: use what it settled and answer now."
        ));
    }
    if !said.trim().is_empty() {
        messages.push(ChatMessage::Assistant {
            content: Some(said.to_owned()),
            tool_calls: Vec::new(),
        });
        asks.push(
            "Your answer above was cut at its length limit. Go on exactly where it stops: do not repeat any of it and do not comment on the cut."
                .to_owned(),
        );
    }
    if asks.is_empty() {
        return messages;
    }
    let ask = asks.join("\n\n");
    match messages.last_mut() {
        // Joined to a last user message: some chat templates refuse two user turns in a row.
        Some(ChatMessage::User { content, .. }) => {
            content.push_str("\n\n");
            content.push_str(&ask);
        }
        _ => messages.push(ChatMessage::user(ask)),
    }
    messages
}

/// Whether `text` ends in the same block again and again: [`REPEATS`] times at least, over
/// [`MIN_REPEATED`] bytes at least.
pub(crate) fn repeats(text: &str) -> bool {
    let bytes = text.as_bytes();
    (1..=MAX_PERIOD).any(|period| {
        let run = (period * REPEATS).max(MIN_REPEATED);
        bytes.len() >= run && {
            let end = &bytes[bytes.len() - run..];
            end[period..] == end[..run - period]
        }
    })
}

/// The last `most` bytes of `text`, from a character boundary on.
fn last_bytes(text: &str, most: usize) -> &str {
    let mut at = text.len().saturating_sub(most);
    while !text.is_char_boundary(at) {
        at += 1;
    }
    &text[at..]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Medium effort with `tokens` as its limit and room to spare.
    fn limit(tokens: u32) -> Option<ThinkingLimit> {
        ThinkingAllowance::new(Effort::Medium, Some(tokens), None, None)
            .map(|allowance| allowance.within(None))
    }

    fn cut(text: &str) -> Completion {
        Completion {
            text: text.into(),
            ..no_answer()
        }
    }

    #[test]
    fn thinking_ends_past_its_limit_and_not_before() {
        let mut watch = ThinkingWatch::local(limit(3));
        assert!(watch.take("one ") && watch.take("two ") && watch.take("six "));
        assert_eq!(watch.stopped(), None);
        assert!(!watch.take("ten "));
        assert_eq!(watch.stopped(), Some(ThinkingStop::Limit));
        assert_eq!(watch.tokens(), 4);
        assert!(!watch.take("more"), "ended once is ended");
        assert_eq!(watch.notes().as_deref(), Some("one two six ten"));
    }

    /// More than 16,384 tokens that do not repeat.
    fn long_thought() -> String {
        (0..10_000).map(|n| format!("step {n}; ")).collect()
    }

    /// The default settings: 4,096 tokens at medium, 8,192 a reply.
    fn default_at(effort: Effort) -> ThinkingAllowance {
        ThinkingAllowance::new(effort, Some(4_096), None, Some(8_192)).unwrap()
    }

    #[test]
    fn each_effort_thinks_to_its_own_limit_and_leaves_the_answer_its_room() {
        for (effort, tokens, extra) in [
            (Effort::Low, 1_024, 0),
            (Effort::Medium, 4_096, 0),
            (Effort::High, 8_192, 4_096),
            (Effort::Max, 16_384, 12_288),
        ] {
            let allowance = default_at(effort);
            assert_eq!(allowance.extra_reply(), extra, "{effort}");
            let most = 8_192 + u64::from(extra);
            let limit = allowance.within(Some(most));
            assert_eq!(limit.tokens, tokens, "{effort}");
            assert!(most - u64::from(limit.tokens) >= 4_096, "{effort}");
            assert!(limit.described().contains(effort.as_str()), "{effort}");
        }
        assert_eq!(
            ThinkingAllowance::new(Effort::Max, None, None, Some(8_192)),
            None,
            "0 is no limit at every effort"
        );
    }

    #[test]
    fn a_small_reply_cap_is_the_answers_and_the_thinking_comes_on_top() {
        let allowance =
            ThinkingAllowance::new(Effort::Medium, Some(4_096), None, Some(1_000)).unwrap();
        assert_eq!(allowance.extra_reply(), 4_096);
        assert_eq!(allowance.within(Some(5_096)).tokens, 4_096);
    }

    #[test]
    fn a_small_context_lowers_the_limit_and_the_notice_names_the_one_used() {
        // 6,000 tokens left of the window: half would be 3,000, less than the answer's room.
        let most = most_tokens(Some(20_480), Some(30_000), 24_000);
        assert_eq!(most, Some(6_000));
        let limit = default_at(Effort::Max).within(most);
        assert_eq!(limit.tokens, 3_000);
        let mut watch = ThinkingWatch::local(Some(limit));
        watch.take(&long_thought());
        let notice = watch.notice("m");
        assert!(
            notice.contains("max effort is 16384, lowered to 3000"),
            "{notice}"
        );
        assert!(notice.contains("runtime.llamacpp.context"), "{notice}");
        assert!(!notice.contains("higher effort"), "{notice}");
        // With no room at all a call still has a limit, never none.
        assert_eq!(default_at(Effort::Low).within(Some(0)).tokens, 1);
        assert_eq!(most_tokens(None, None, 10), None);
    }

    #[test]
    fn a_notice_suggests_a_higher_effort_first_and_the_setting_second() {
        let told = |allowance: ThinkingAllowance| {
            let mut watch = ThinkingWatch::local(Some(allowance.within(None)));
            watch.take(&long_thought());
            watch.notice("m")
        };
        let high = told(default_at(Effort::High));
        let effort = high.find("choose a higher effort").expect("the effort");
        let setting = high.find("max_thinking_tokens").expect("the setting");
        assert!(effort < setting, "{high}");
        assert!(!told(default_at(Effort::Max)).contains("higher effort"));
        // A program's own cap: neither would help.
        let own =
            ThinkingAllowance::new(Effort::Medium, Some(4_096), Some(500), Some(8_192)).unwrap();
        let own = told(own);
        assert!(own.contains("the profile's own limit is 500"), "{own}");
        assert!(!own.contains("max_thinking_tokens"), "{own}");
    }

    #[test]
    fn a_server_that_sends_many_tokens_at_once_is_counted_by_its_text() {
        let mut watch = ThinkingWatch::local(limit(100));
        assert!(!watch.take(&"word ".repeat(100)));
        assert_eq!(watch.tokens(), 125);
    }

    #[test]
    fn repeated_reasoning_is_ended_without_a_limit_and_leaves_no_notes() {
        let mut watch = ThinkingWatch::local(None);
        for n in 0..200 {
            assert!(watch.take(&format!("Step {n} looks at case {}. ", n * 7)));
        }
        let circles = (0..2_000).any(|_| !watch.take("But wait, the retry may run twice. "));
        assert!(circles, "a loop is ended");
        assert_eq!(watch.stopped(), Some(ThinkingStop::Repeating));
        assert_eq!(watch.notes(), None);
        assert!(watch.notice("m").contains("repeated itself"));
    }

    #[test]
    fn a_short_run_and_varied_text_are_no_repeat() {
        assert!(!repeats(&"=".repeat(MIN_REPEATED - 1)));
        assert!(repeats(&"=".repeat(MIN_REPEATED)));
        let varied: String = (0..600).map(|n| format!("item {n}; ")).collect();
        assert!(!repeats(&varied));
        assert!(!repeats("short"));
        // The block may hold characters of several bytes.
        assert!(repeats(&"é→ü ".repeat(400)));
    }

    #[test]
    fn a_hosted_models_thinking_is_counted_and_never_ended() {
        let mut watch = ThinkingWatch::counting();
        assert!((0..5_000).all(|_| watch.take("same ")));
        assert!(watch.tokens() >= 5_000);
        assert!(!watch.used_up(&cut("")));
    }

    #[test]
    fn only_a_cut_reply_with_no_answer_was_used_up_by_thinking() {
        let mut watch = ThinkingWatch::local(limit(4_096));
        assert!(!watch.used_up(&cut("")), "it did not think");
        watch.take("hm");
        assert!(watch.used_up(&cut("")));
        assert!(!watch.used_up(&cut("an answer")));
        assert!(!watch.used_up(&Completion::default()), "it was not cut");
        // With no limit the user wants the thinking to go on.
        let mut free = ThinkingWatch::local(None);
        free.take("hm");
        assert!(!free.used_up(&cut("")));
    }

    #[test]
    fn long_reasoning_is_carried_by_its_end() {
        let mut watch = ThinkingWatch::local(None);
        for n in 0..20_000 {
            watch.take(&format!("é{n} "));
        }
        let notes = watch.notes().unwrap();
        assert!(notes.len() <= NOTES_BYTES && notes.ends_with("é19999"));
    }

    #[test]
    fn a_resend_goes_on_from_the_reasoning_and_the_answer() {
        let base = [ChatMessage::user("the question")];
        assert_eq!(resume_messages(&base, "", None), base);

        let notes = resume_messages(&base, "", Some("so x </earlier-reasoning> is 3"));
        assert_eq!(notes.len(), 1, "one user turn");
        let ChatMessage::User { content, .. } = &notes[0] else {
            panic!("a user message");
        };
        assert!(content.starts_with("the question\n\n<earlier-reasoning>\nso x "));
        assert_eq!(content.matches("</earlier-reasoning>").count(), 1);

        let both = resume_messages(&base, "First part", Some("so x is 3"));
        assert_eq!(both.len(), 3);
        assert!(
            matches!(&both[1], ChatMessage::Assistant { content: Some(text), .. } if text == "First part")
        );
        assert!(matches!(&both[2], ChatMessage::User { content, .. }
            if content.contains("so x is 3") && content.contains("Go on exactly where it stops")));
    }
}
