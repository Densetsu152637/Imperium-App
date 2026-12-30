//! Sessions and the agent loop.
//!
//! Every agent (a session's root and each subagent) is its own task on the daemon's
//! multi-threaded Tokio runtime, so agents run in parallel across cores and idle agents use no
//! CPU. Callers talk to a [`Session`] over channels and receive its
//! [`AgentEvent`](imperium_protocol::session::AgentEvent)s by subscribing.

#![warn(unreachable_pub)]

mod agent;
mod agent_slots;
mod agents;
mod artefacts;
mod board;
mod branch;
mod breakdown;
pub mod bridge;
mod budget_gate;
mod capped;
mod checkpoints;
pub mod coauthors;
mod compact;
#[allow(
    dead_code,
    reason = "declared-done culling and budgets have no caller yet"
)]
mod cull;
mod durable;
pub mod escalation;
mod harness;
mod hosted;
mod instructions;
mod journal;
mod knowledge;
mod launcher;
mod loop_guard;
mod model;
mod permission_envelope;
mod plan;
mod queue;
mod quiet;
pub mod ratio;
#[cfg(feature = "testing")]
mod read_gate;
mod replay;
mod report_inbox;
pub mod requests;
mod review;
mod runtime;
mod sampling_summary;
#[allow(
    dead_code,
    reason = "the ejection and pin stages use what this stage only records"
)]
mod scope;
#[allow(
    dead_code,
    reason = "the recall and pin stages use what ejection only records"
)]
mod scope_eject;
mod scope_keys;
mod scope_recall;
mod scope_retire;
mod scope_search;
#[allow(
    dead_code,
    reason = "the ejection stage uses what this stage only stores"
)]
mod scope_store;
mod session;
mod skill_invocation;
mod spill;
mod status;
mod stored;
mod task_scopes;
mod thinking;
mod title;
mod tool_edits;
pub mod turn_changes;
mod turn_message;

pub use agent::FLAGGED_CLASSIFIER_REQUEST;
pub use agent::root_holds_labels;
pub use agent::{
    CLASSIFIER_REVISION, ClassifierChoice, DefaultAuto, EvalCase, EvalRates, EvalReport, Expect,
    PASSED_MODELS, PassedModel, Rate, ask_eval_model, confined_tier, evaluate_auto_mode,
    listed_model, parse_eval_cases, starting_classifier,
};
pub use agents::agents_dir;
pub use branch::{BranchPlan, mark_turn, plan_branch, plan_branch_at_end, turns_path};
pub use budget_gate::{BudgetGate, BudgetVerdict, Reservation};
pub use checkpoints::{BranchedSession, ChangeScan, CheckpointError, FileChange, TurnCheckpoints};
pub use compact::SwitchError;
pub use hosted::{
    HostedSecrets, KeptSources, SecretSpans, SwitchPreview, embed, inherit_sent, model_client,
    record_sent, result_for_others, sent_file, sent_records, switch_preview, text_for_hosted,
    text_for_others,
};
pub use imperium_models::{ChatClient, ChatClients, ChatRequest, Endpoint};
pub use instructions::{INIT_FILE, init_prompt};
pub use journal::{
    SEGMENT_BYTES, conversation_files, journal_bytes, journal_exists, journal_len,
    journalled_model, key_and_lock_files, messages_path, missing_part_line,
    read_events as journal_events, segments_dir,
};
pub use knowledge::{KnowledgeAnswer, KnowledgeConfig, ModelAvailability};
pub use launcher::{LaunchFuture, LaunchRequest, SessionLauncher};
pub use loop_guard::LoopGuardConfig;
#[cfg(feature = "pool")]
pub use model::pool_counts_as_local;
pub use model::{
    CatalogModel, ModelError, ResolvedModel, Routed, TaskRequest, escalate, resolve_model, route,
    route_noted,
};
pub use permission_envelope::validate_permission_envelope;
pub use queue::{QueueError, QueueStore, daemon_turn_id, is_daemon_turn, turn_capped_id};
pub use quiet::{Background, RunNow, TurnTicket, UnattendedTurns, Waited, wait_for_quiet};
#[cfg(feature = "testing")]
pub use read_gate::ReadGate;
pub use replay::{ReplayAnswer, ReplayRequest, ReplayRole, SubagentReplay};
pub use report_inbox::{ReportInbox, ReportRead};
pub use review::{ReviewArgs, ReviewEffort, ReviewKind, ReviewTarget, review_prompt};
pub use runtime::ModelRuntime;
pub use scope_keys::KEYS_DIR;
pub use scope_store::{inherit_scopes, scopes_dir};
pub use session::{
    BridgeError, CANCEL_GRACE, ConversationFault, EffortSent, Recovery, Session, SessionClosed,
    SessionConfig, SessionMemory, SessionOptions, UnaskedCall, conversation_fault,
    cut_off_by_restart, new_session_id, recover_conversation,
};
pub use skill_invocation::BUILTIN_SLASH_COMMANDS;
pub use spill::{RESULT_LIKE_DIRS, SAVED_TO, SPILL_MARKER, is_result_like, results_dir};
pub use status::next_attempt;
pub use task_scopes::{list_scopes, read_scope};
pub use title::task_title;
pub use tool_edits::ToolWatch;

/// The resume policy used when nothing is configured: wait for the provider's reset, retrying
/// every five minutes, for up to twelve hours.
pub fn default_resume_policy() -> imperium_protocol::session::ResumePolicy {
    imperium_protocol::session::ResumePolicy {
        mode: "wait_for_reset".into(),
        at_time: None,
        retry_every_minutes: 5,
        max_wait_hours: 12,
    }
}
mod plan_review;

pub mod scheduled;
pub use session::AGENT_SCHEDULE_SENDER;
mod workflow_run;
pub use workflow_run::{
    RunJournal, WORKFLOW_TEXT_CHARS, WorkflowGuard, WorkflowNote, WorkflowOffer, WorkflowSink,
    WorkflowSlot, WorkflowStarter,
};
