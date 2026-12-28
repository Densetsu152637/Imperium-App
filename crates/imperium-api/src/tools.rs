//! The interface between the agent loop and the tools it offers beyond its own, so web,
//! browser, media, and MCP tools (or new ones) are plugged in without the agent loop depending
//! on them. The agent runs hooks, the required-context check, and approvals around every call;
//! a provider only describes its tools, says how a call is checked, and runs it.

use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use serde::de::DeserializeOwned;

use crate::ToolSpec;
use crate::secrets::mask_keys;

/// A provider's call: the text the model sees, or an error (shown as `error: <text>`). A call
/// that may mark its result returns a [`ToolOutput`] in place of the text.
pub type ToolFuture<'a, T = String> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;
/// A provider's start-up: notices for the user about anything that is unavailable.
pub type StartFuture<'a> = Pin<Box<dyn Future<Output = Vec<String>> + Send + 'a>>;

/// A prompt's reply: the text of its messages, already framed as untrusted when it came from
/// outside, or why it could not be had.
pub type PromptFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

/// One argument a prompt template declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptArgument {
    /// The argument's name.
    pub name: String,
    /// What the argument is for.
    pub description: String,
    /// Whether the prompt cannot be used without it.
    pub required: bool,
}

/// A prompt template a provider offers the user as a slash command (an MCP server's prompt).
/// Everything in it comes from outside, so it is untrusted data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptInfo {
    /// What follows the `/`: `mcp__<server>__<prompt>`.
    pub command: String,
    /// The server's name in the configuration.
    pub server: String,
    /// The prompt's own name on the server.
    pub name: String,
    /// What the prompt does, as the server describes it.
    pub description: String,
    /// The arguments the prompt takes.
    pub arguments: Vec<PromptArgument>,
}

/// Where a provider's tools sit among those offered to the model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolGroup {
    /// Integrations shipped with Imperium (media, web, browser): offered after the agent's own
    /// tools and counted as built-in tools in context breakdowns.
    #[default]
    Builtin,
    /// Tools from outside servers (MCP): offered right after the file and command tools,
    /// counted as MCP tools in context breakdowns, and matched before other providers.
    External,
}

/// A successful call's result: its text, and whether the provider marks it as authoritative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    /// The text the model sees.
    pub text: String,
    /// The provider vouches for the text. The agent honours this only from a provider that is
    /// [registered as built in](ToolProvider::registered_builtin), and it changes only what the
    /// model is told: never a permission, a hook or an approval.
    pub authoritative: bool,
}

impl ToolOutput {
    /// A result without the mark, as every ordinary call returns.
    pub fn unmarked(text: impl Into<String>) -> Self {
        ToolOutput {
            text: text.into(),
            authoritative: false,
        }
    }

    /// A result with the mark. Only for text Imperium itself produced: never for text that came
    /// from a page, a file, a server or a model.
    pub fn authoritative(text: impl Into<String>) -> Self {
        ToolOutput {
            text: text.into(),
            authoritative: true,
        }
    }
}

/// How the agent checks a call before the provider runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCheck {
    /// What the call does, for the approval request and the `tool_started` event.
    pub summary: String,
    /// Ask the user first, unless they allowed the tool for the session.
    pub ask: bool,
    /// Refuse the call while required workflow context is unloaded (under
    /// `required-before-action`).
    pub needs_context: bool,
    /// For a call that runs a shell command (a preview's dev server): the command line. The
    /// session then treats the call exactly like `run_command` with that command: its
    /// permission rules and "always allow" suggestions, the safety floor, and permission
    /// modes (plan mode refuses it).
    pub command: Option<String>,
}

/// One call made inside another (see [`ToolProvider::contained_calls`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainedCall {
    /// The tool it calls, as its own permission rules name it.
    pub name: String,
    /// Whether it asks the user by default, as its own [`ToolCheck::ask`] says.
    pub ask: bool,
}

/// One open tab of the session's browser, as reported with [`ToolEvent::BrowserView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserTabView {
    /// The tab's identifier.
    pub id: String,
    /// The page's address.
    pub url: String,
    /// The page's title.
    pub title: String,
    /// Whether this is the tab the session is acting on.
    pub active: bool,
}

/// The most images of one call that reach the model.
pub const MAX_TOOL_IMAGES: usize = 8;
/// The longest base64 text of one [`ToolImage`]: about 1.5 MB of image, well under what the
/// providers take (Anthropic refuses an image over 5 MB).
pub const MAX_TOOL_IMAGE_CHARS: usize = 2_000_000;

/// An image a call made for the model to look at (a page screenshot). Its size and type are
/// checked when it is made, so whoever holds one may send it.
#[derive(Clone, PartialEq, Eq)]
pub struct ToolImage {
    name: String,
    data_url: String,
}

impl ToolImage {
    /// The image `base64` of type `media_type` (`image/jpeg`, `image/png` or `image/webp`), called
    /// `name` where the model is told what it is shown. `name` is the tool's own words, never text
    /// from outside. Refused when it is empty, too large, not base64 or of another type.
    pub fn new(name: &str, media_type: &str, base64: &str) -> Result<Self, String> {
        if !matches!(media_type, "image/jpeg" | "image/png" | "image/webp") {
            return Err(format!("{media_type} is not an image type models take"));
        }
        if base64.is_empty() {
            return Err("the image is empty".into());
        }
        if base64.len() > MAX_TOOL_IMAGE_CHARS {
            return Err(format!(
                "the image is too large ({} characters of base64, at most {MAX_TOOL_IMAGE_CHARS})",
                base64.len()
            ));
        }
        if !base64
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            return Err("the image is not base64".into());
        }
        Ok(ToolImage {
            name: name.to_string(),
            data_url: format!("data:{media_type};base64,{base64}"),
        })
    }

    /// What the image is, in the tool's words.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The image as a `data:` URL.
    pub fn data_url(&self) -> &str {
        &self.data_url
    }
}

impl fmt::Debug for ToolImage {
    /// Without the image itself: it can show whatever was on a page.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolImage")
            .field("name", &self.name)
            .field("chars", &self.data_url.len())
            .finish_non_exhaustive()
    }
}

/// Something a call produced besides its text: what the session reports to its clients, or an
/// image for the model.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolEvent {
    /// The agent asks the user to take the browser for a step it may not do.
    BrowserHandoff {
        /// Why the user is needed.
        reason: String,
    },
    /// Who drives the session's browser changed.
    BrowserControl {
        /// Whether the user drives it now.
        user: bool,
    },
    /// A media file was saved in the project (`kind` is `image`, `speech` or `video`).
    MediaCreated {
        /// The saved file's path in the project.
        path: String,
        /// What was made: `image`, `speech` or `video`.
        kind: String,
        /// The prompt it was made from.
        prompt: String,
    },
    /// The browser's page after an action, with a base64 JPEG screenshot, the tab it is and
    /// every open tab.
    BrowserView {
        /// The page's address.
        url: String,
        /// The page's title.
        title: String,
        /// A base64 JPEG screenshot of the page.
        screenshot: String,
        /// The identifier of the tab shown.
        tab: String,
        /// Every open tab.
        tabs: Vec<BrowserTabView>,
    },
    /// The live preview changed: `url` is the loopback page now shown, or `None` once it is
    /// closed. `command` is the process serving it, when the session started one.
    PreviewChanged {
        /// The loopback page now shown, or `None` once the preview is closed.
        url: Option<String>,
        /// The process serving the page, when the session started one.
        command: Option<String>,
    },
    /// Something to tell the session's clients while the call runs, such as what it waits for.
    Notice {
        /// The text to show.
        message: String,
    },
    /// An image for the model that made the call, not for the clients. A model that reads images
    /// is shown it after the tool results; for any other it is described in the call's result.
    ModelImage(ToolImage),
}

/// What a call may use from the session.
pub struct ToolContext<'a> {
    /// The project folder.
    pub root: &'a Path,
    /// Reports an event to the session's clients, attributed to the calling agent, or hands over
    /// an image for the model ([`ToolEvent::ModelImage`]).
    pub emit: &'a (dyn Fn(ToolEvent) + Send + Sync),
    /// Answers a sampling request an outside server (MCP) makes while the call runs, by asking
    /// the user and then the session's model; `None` where there is no one to ask.
    pub sampler: Option<&'a dyn Sampler>,
}

/// One message of a sampling request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplingMessage {
    /// Written by the assistant rather than the user.
    pub assistant: bool,
    /// The message text.
    pub text: String,
}

/// What an outside server asks the session's model to continue, already bounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplingRequest {
    /// The server's name in the configuration.
    pub server: String,
    /// The system prompt the server supplied, if any.
    pub system_prompt: Option<String>,
    /// The conversation to continue.
    pub messages: Vec<SamplingMessage>,
    /// Most tokens the reply may generate.
    pub max_tokens: u32,
}

/// The model's reply to a sampling request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplingReply {
    /// The reply text.
    pub text: String,
    /// The model that wrote it.
    pub model: String,
    /// The reply was cut at `max_tokens`.
    pub truncated: bool,
}

/// A sampling request's outcome: the reply, or why it was refused or failed.
pub type SamplingFuture<'a> =
    Pin<Box<dyn Future<Output = Result<SamplingReply, String>> + Send + 'a>>;

/// Runs a sampling request: asks the user to approve it, checks the budgets, and calls the
/// session's model. An error is the reason it was refused.
pub trait Sampler: Send + Sync {
    /// Asks the user, checks the budgets and, if all allow it, returns the model's reply to `request`.
    fn sample<'a>(&'a self, request: SamplingRequest) -> SamplingFuture<'a>;
}

/// A check made against the live state.
pub struct LiveCheck {
    /// The check the call must pass.
    pub check: ToolCheck,
    /// The site the call acts on, when it acts on one.
    pub site: Option<SiteCheck>,
    /// Asked about every time, whatever allow rules, approvals or the mode say.
    pub fresh: bool,
}

/// The site a call acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteCheck {
    /// The site pattern asked about.
    pub pattern: String,
    /// What the stored rules say about it.
    pub verdict: SiteVerdict,
}

/// Whether the session may act on a site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteVerdict {
    /// Already allowed.
    Granted,
    /// The user has to be asked.
    Ask,
    /// Not allowed, with the reason.
    Refused(String),
}

/// A yes to a site question, or a lasting no. A plain no stores nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteAnswer {
    /// Allow this call only.
    AllowOnce,
    /// Allow the site from now on.
    Always,
    /// Refuse the site from now on.
    Never,
}

/// A set of tools offered to every agent in a session.
pub trait ToolProvider: Send + Sync + fmt::Debug {
    /// Where the tools sit among those offered; [`ToolGroup::Builtin`] unless overridden.
    fn group(&self) -> ToolGroup {
        ToolGroup::Builtin
    }

    /// Whether this is one of Imperium's own providers, whose results may carry the
    /// authoritative mark ([`call_marked`](Self::call_marked)). Off unless overridden, unlike
    /// [`group`](Self::group), so a provider that says nothing cannot mark. A provider that
    /// passes on tools from outside must never turn it on.
    fn registered_builtin(&self) -> bool {
        false
    }

    /// Whether subagents are offered the tools too; false keeps them (and their instructions)
    /// to the root agent, the one that delegates.
    fn for_subagents(&self) -> bool {
        true
    }

    /// Whether writer subagents (which work in git worktrees of their own) are offered the
    /// tools; false keeps them to agents working in the session's own folders, for tools tied
    /// to the session's folders, such as the live preview.
    fn for_writers(&self) -> bool {
        true
    }

    /// Prepares the tools before the session's first turn (such as starting servers).
    fn start(&self) -> StartFuture<'_> {
        Box::pin(async { Vec::new() })
    }

    /// Whether the call to `name` is approved afresh every time: it asks even where the tool
    /// was allowed for the session, an allow rule covers it, the session was pre-approved or the
    /// permission mode is `full`, and offers no "always allow" rule. Deny rules and plan mode
    /// still refuse it. For a call that writes outside what a rule can describe (a download).
    fn always_asks(&self, _name: &str) -> bool {
        false
    }

    /// Whether the call to `name` is governed by per-site grants: no allow rule, session
    /// allowance or pre-approval answers it, and it is judged on the page it would act on
    /// ([`check_live`](Self::check_live)). Off unless overridden.
    fn site_gated(&self, _name: &str) -> bool {
        false
    }

    /// [`check`](Self::check), looking at the live state the call would act on (the target
    /// tab's URL). Called before approval, and again after it: a different site then refuses.
    fn check_live<'a>(&'a self, name: &'a str, arguments: &'a str) -> ToolFuture<'a, LiveCheck> {
        let check = self.check(name, arguments).map(|check| LiveCheck {
            check,
            site: None,
            fresh: false,
        });
        Box::pin(async move { check })
    }

    /// The site [`check_live`](Self::check_live) would judge the call on, looked at again after
    /// an approval. It records nothing as approved: a provider whose `check_live` does must
    /// override this.
    fn check_site<'a>(
        &'a self,
        name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a, Option<SiteCheck>> {
        Box::pin(async move { Ok(self.check_live(name, arguments).await?.site) })
    }

    /// Whether sites without a grant load unasked now (full mode): a provider that judges
    /// requests by itself, while no call asks, needs to know. Refused sites stay refused.
    fn site_unasked(&self, _unasked: bool) {}

    /// What the classifier reads of a call that writes on a page, which it judges in every
    /// mode; `None` for any other call. An error is why it cannot be told: the user is asked.
    fn write_input<'a>(
        &'a self,
        _name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    /// The user allowed a site asked about by [`check_live`](Self::check_live), or said never.
    fn site_answered(&self, _pattern: &str, _answer: SiteAnswer) {}

    /// The calls of a batch, which the engine then judges, asks about and runs one at a time.
    /// `None` when `name` is not a batch judged that way.
    fn batch_calls(&self, _name: &str, _arguments: &str) -> Option<Vec<(String, String)>> {
        None
    }

    /// Whether the call to `name` only reads: it changes nothing (in files, services or the
    /// session), does not depend on a call before it in the same step, and may run at the same
    /// time as other reads when `harness.parallel_reads` is on. Off (`false`) unless overridden:
    /// a provider opts each such tool in by name. The call still passes its check, hooks and
    /// permission judge in call order; it runs ahead only when none of them would ask or
    /// change it, with no events from the tool and no sampling while it runs ahead.
    fn read_only(&self, _name: &str) -> bool {
        false
    }

    /// Whether the user's own configuration marks `name`, an outside server's tool, read-only: a
    /// Ratio harness may then stop a call to it at once, and call it from a frame with fewer
    /// tools than the session. Never what the server says of itself. It skips no question.
    fn marked_read_only(&self, _name: &str) -> bool {
        false
    }

    /// Text the provider adds to every request of the root agent, rebuilt for each one and
    /// never kept in the conversation, with the data labels the conversation then holds.
    fn framed_context(&self) -> Option<(String, u32)> {
        None
    }

    /// Told before the root agent's tool calls run: whether outside text has entered the
    /// conversation, and the labels it holds.
    fn turn_state(&self, _tainted: bool, _labels: u32) {}

    /// Instructions added to the system prompt while the tools are offered.
    fn instructions(&self) -> Option<&str> {
        None
    }

    /// The prompt templates the user may invoke as slash commands, as listed when the provider
    /// started. None unless overridden.
    fn prompts(&self) -> Vec<PromptInfo> {
        Vec::new()
    }

    /// Fills in the prompt `command` (one of [`prompts`](Self::prompts)) with `arguments`
    /// (declared name, value) and returns its messages as text for the user's turn, framed as
    /// untrusted. Never runs a tool.
    fn get_prompt<'a>(
        &'a self,
        _command: &'a str,
        _arguments: Vec<(String, String)>,
    ) -> PromptFuture<'a> {
        Box::pin(async { Err("this provider has no prompts".to_string()) })
    }

    /// The tool definitions, in the order the model sees them.
    fn specs(&self) -> Vec<ToolSpec>;

    /// Whether this provider runs the tool called `name`.
    fn handles(&self, name: &str) -> bool;

    /// The outside server (MCP) the tool called `name` comes from, by the name in the
    /// configuration, so a persistent agent's permission profile can allow some servers and not
    /// others. `None` for tools that come from no server.
    fn server_of(&self, _name: &str) -> Option<String> {
        None
    }

    /// Reads a call's arguments and says how to check it. An error goes back to the model
    /// before any hook runs.
    fn check(&self, name: &str, arguments: &str) -> Result<ToolCheck, String>;

    /// The calls a call to `name` makes inside it (a batch's actions), each judged by the
    /// permission rules as a call of its own before the call itself is asked or run: a deny rule
    /// (or anything else that would refuse one of them) refuses the whole call. Called only for
    /// a call whose [`check`](Self::check) passed; an error refuses the call, as nothing inside
    /// it could be judged. None unless overridden.
    fn contained_calls(&self, _name: &str, _arguments: &str) -> Result<Vec<ContainedCall>, String> {
        Ok(Vec::new())
    }

    /// Runs a call that passed its checks.
    fn call<'a>(
        &'a self,
        context: &'a ToolContext<'a>,
        name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a>;

    /// Runs a call that passed its checks and says whether its result is authoritative. This is
    /// what the agent calls. It wraps [`call`](Self::call) without the mark unless overridden.
    fn call_marked<'a>(
        &'a self,
        context: &'a ToolContext<'a>,
        name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a, ToolOutput> {
        let call = self.call(context, name, arguments);
        Box::pin(async move { call.await.map(ToolOutput::unmarked) })
    }
}

/// Reads a call's JSON arguments; empty arguments are an empty object.
pub fn parse_arguments<T: DeserializeOwned>(arguments: &str) -> Result<T, String> {
    let arguments = if arguments.trim().is_empty() {
        "{}"
    } else {
        arguments
    };
    serde_json::from_str(arguments).map_err(|error| format!("invalid arguments: {error}"))
}

/// The first `limit` characters of `text`, with an ellipsis when it was longer. Any Imperium
/// key in `text` is masked first ([`mask_keys`]), so a cut never leaves part of a key's body in
/// the clear.
pub fn truncate_chars(text: &str, limit: usize) -> String {
    let text = mask_keys(text);
    if text.chars().count() <= limit {
        return text.into_owned();
    }
    let kept: String = text.chars().take(limit).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key cut by the truncation is masked before the cut, whatever the limit.
    #[test]
    fn truncation_masks_a_key_first() {
        let key = format!("imk_test_{}", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345abcdef");
        let text = format!("{{\"command\":\"curl -H 'Bearer {key}'\"}}");
        for limit in 0..text.len() + 2 {
            let cut = truncate_chars(&text, limit);
            assert!(!cut.contains("aB3dE5gH7jK9mN1p"), "limit {limit}");
            assert!(!cut.contains("pQ3sT5vW7yZ01234"), "limit {limit}");
        }
    }

    #[test]
    fn a_tool_image_is_checked_when_it_is_made() {
        let image = ToolImage::new("shot", "image/jpeg", "AAAA").unwrap();
        assert_eq!(image.data_url(), "data:image/jpeg;base64,AAAA");
        assert_eq!(image.name(), "shot");
        assert!(!format!("{image:?}").contains("AAAA"));
        assert!(ToolImage::new("shot", "text/html", "AAAA").is_err());
        assert!(ToolImage::new("shot", "image/jpeg", "").is_err());
        assert!(ToolImage::new("shot", "image/jpeg", "AA\"A").is_err());
        let largest = "A".repeat(MAX_TOOL_IMAGE_CHARS);
        assert!(ToolImage::new("shot", "image/png", &largest).is_ok());
        assert!(ToolImage::new("shot", "image/png", &format!("{largest}A")).is_err());
    }

    #[test]
    fn empty_arguments_are_an_empty_object() {
        #[derive(Debug, serde::Deserialize)]
        struct Args {
            #[serde(default)]
            n: u32,
        }
        let args: Args = parse_arguments("  ").unwrap();
        assert_eq!(args.n, 0);
        assert!(
            parse_arguments::<Args>("{")
                .unwrap_err()
                .starts_with("invalid arguments")
        );
    }

    #[test]
    fn truncation_counts_characters() {
        assert_eq!(truncate_chars("héllo", 5), "héllo");
        assert_eq!(truncate_chars("héllo", 2), "hé…");
    }
}
