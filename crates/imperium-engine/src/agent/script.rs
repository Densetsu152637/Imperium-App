//! Code mode: the `run_script` tool.
//!
//! The agent writes a short Python program whose functions are its own tools. The program runs
//! in a confined worker ([`imperium_script`]) that suspends at every call and every name it
//! reads; this driver answers each one on the agent's own task. A call is built into an
//! ordinary [`ToolCall`] and runs through [`Agent::run_call`], the path of a direct call, so the
//! same refusals, hooks, permission rules, approvals and events apply to it. Only what the
//! program prints (bounded), a traceback when it failed, and a one-line summary of the calls
//! it made go back to the model.
//!
//! The worker is untrusted. Every call it reports is admitted against the tools the program
//! may call *now* ([`Agent::script_resolve`]), and [`Agent::program_refusal`] checks the call
//! again at dispatch, before anything else looks at it.

use std::time::Duration;

use imperium_protocol::methods::{EvalInnerCall, EvalProgram};
use imperium_script::{
    Admission, Call, HandleTable, Limits, MontyObject, ObjectRef, ScriptError, ScriptEvent,
    ScriptRunner,
};
use serde_json::{Map, Value};

use super::*;

/// The tool's name.
pub(super) const RUN_SCRIPT: &str = "run_script";

/// What an approval request for a call a program made starts with (after the bridge's marker).
pub(super) const SUMMARY_PREFIX: &str = "From a program: ";

/// What the system prompt says about the tool while it is offered.
pub(super) const SCRIPT_SENTENCE: &str = "For counting, filtering, arithmetic or combining many results, write a run_script program that calls your tools and prints only the answer.";

/// Most characters of an inner call's failure the program sees as its exception message.
const ERROR_CHARS: usize = 2_000;
/// Most characters of a traceback in the result.
const TRACEBACK_CHARS: usize = 2_000;
/// Most characters of the summary line.
const SUMMARY_CHARS: usize = 300;
/// Largest inner result passed into a program, in bytes.
const MAX_INNER_RESULT: usize = 4 * 1024 * 1024;
/// How deep a Python value may nest on its way into a tool's arguments.
const MAX_DEPTH: usize = 32;
/// The function a program calls to reach a tool by any name: `tool("name", **arguments)`.
const TOOL_FUNCTION: &str = "tool";
/// How often an inner call that is waiting for an approval looks again at the program's wall
/// deadline (the wait does not count against it, so the deadline moves while it lasts).
const WAIT_RECHECK: Duration = Duration::from_millis(250);

/// Tools a program may not call: ones that act on the agent's own conversation or tool list,
/// that wait on people or other agents, that write memory, that install or remove extensions,
/// and the tool itself and the two loader tools (a program calls tools directly).
const REFUSED: [&str; 33] = [
    RUN_SCRIPT,
    TOOL_SEARCH,
    CALL_TOOL,
    "spawn_agent",
    "await_tasks",
    "steer_agent",
    "queue_agent",
    "list_agents",
    "resume_agent",
    "delegate_chunks",
    crate::board::RUN_BOARD,
    crate::board::BOARD_READ,
    crate::board::BOARD_POST,
    crate::ratio::WRITE_HARNESS,
    crate::ratio::RUN_HARNESS,
    "keep_as_knowledge",
    "ask_agent",
    "list_knowledge_agents",
    "ask_user",
    crate::plan_review::SUBMIT_PLAN,
    "request_clarification",
    "start_session",
    "run_workflow",
    "update_plan",
    "update_state",
    LOAD_SKILL,
    ACTIVATE_PLUGIN,
    "context_load",
    "memory_remember",
    "memory_edit",
    "memory_forget",
    "install_extension",
    "uninstall_extension",
];

/// Whether a program may not call the tool `name`.
pub(super) fn script_refused(name: &str) -> bool {
    REFUSED.contains(&name)
}

mod convert;
mod output;
mod program;
mod run;

use convert::*;
use output::*;
pub(in crate::agent) use program::Program;
use program::WaitClock;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refused_tool_is_named_once_and_the_loader_tools_are_among_them() {
        let mut names = REFUSED.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), REFUSED.len());
        for name in [
            RUN_SCRIPT,
            TOOL_SEARCH,
            CALL_TOOL,
            "memory_remember",
            "ask_user",
            "submit_plan",
        ] {
            assert!(script_refused(name), "{name}");
        }
        for name in ["read_file", "run_command", "memory_search", "web_fetch"] {
            assert!(!script_refused(name), "{name}");
        }
    }
}
