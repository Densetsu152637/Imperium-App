//! Types and traits shared between Imperium crates, so a crate can use another subsystem's
//! vocabulary without depending on its implementation. Its only Imperium dependency is
//! `imperium-cloud-client`, which supplies the API-key format behind [`secrets`],
//! [`mask_keys`] and [`mask_keys_in_window`]; everything else may depend on this crate.

#![warn(unreachable_pub, missing_docs)]

mod admission;
mod chat;
pub mod cloud_host;
mod effort;
pub mod encoding;
pub mod framing;
pub mod fs;
pub mod glob;
mod load;
mod local;
pub mod markdown;
mod permissions;
mod pricing;
pub mod secrets;
pub mod sync;
mod template_effort;
pub mod time;
mod tools;

pub use admission::{
    Admission, AdmitError, AdmitFuture, Lane, LaneKind, Permit, PermitHold, Placement, QueueFull,
    QueueScope, TicketId, TicketInfo, TicketState, TurnGate, TurnRequest,
};
pub use chat::{BillingCurrency, Charged, ChatMessage, FunctionCall, ToolCall, ToolSpec, Usage};
pub use effort::{Effort, UnknownEffort, reasoning_by_name, reasoning_from_tags, template_reasons};
pub use load::{Load, LoadView};
pub use local::{
    AcquireError, AcquireFuture, Availability, LoadedFuture, LocalFailureReporter, LocalLease,
    LocalModels, LocalPresence, LocalRequest, LocalWait, Priority, ResumeFuture, SuspendFuture,
    UNUSABLE_MODEL_MARKER, holder, holder_session,
};
pub use permissions::{
    PathGrant, PathMode, PermissionMode, PermissionRule, RuleAction, SubagentPush, UnknownMode,
};
pub use pricing::Pricing;
pub use secrets::{mask_keys, mask_keys_in_window};
pub use template_effort::TemplateEfforts;
pub use tools::{
    BrowserTabView, ContainedCall, LiveCheck, MAX_TOOL_IMAGE_CHARS, MAX_TOOL_IMAGES,
    PromptArgument, PromptFuture, PromptInfo, Sampler, SamplingFuture, SamplingMessage,
    SamplingReply, SamplingRequest, SiteAnswer, SiteCheck, SiteVerdict, StartFuture, ToolCheck,
    ToolContext, ToolEvent, ToolFuture, ToolGroup, ToolImage, ToolProvider, parse_arguments,
    truncate_chars,
};

/// Environment marker inherited by commands the daemon runs on an agent's behalf.
/// Its presence identifies a spawned caller. It is public and carries no authority.
pub const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";
