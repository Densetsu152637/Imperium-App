//! Built-in agent tools. File tools are confined to a [`Workspace`] root (isolation tier 0:
//! a policy check, not an OS sandbox — commands run with the user's full rights). A remote
//! workspace runs them inside a Docker container, WSL, or over SSH ([`runtime`]).

#![warn(unreachable_pub)]

mod caps;
mod cas;
pub mod codeq;
mod command_shell;
pub mod confine;
mod control_text;
pub mod diagnostics;
pub mod edit_credit;
mod edit_match;
mod edit_result;
mod exec;
pub mod file_locks;
mod files;
pub mod hits;
pub mod internal;
mod invocation;
#[cfg(feature = "test-support")]
mod landlock_test;
mod last_read;
mod mentions;
mod move_file;
mod os_probe;
mod processes;
mod project_hooks;
mod project_worktrees;
mod remote_files;
pub mod runtime;
mod sandbox;
mod sandbox_landlock;
mod search;
mod syntax_note;
mod workspace;
mod writer_trees;

#[cfg(windows)]
pub use caps::BrowserTree;
pub use caps::{
    CapClass, CapScope, CapSource, CappedOutput, EndWatch, Ended, LimitNotice, McpCaps, Plan,
    RunSpec, SpawnIo, Started, Supervised, flush_container_removals, group_key as cap_group_key,
    groups_changed as cap_groups_changed, install as install_cap_source, run_capped,
    start_supervised,
};
pub use cas::CasTool;
pub use command_shell::{CommandShell, specs_for};
pub use control_text::check_host_command;
pub use exec::{SPAWNED_MARK, program, shell};
pub use files::HOSTED_UNKNOWN_WINDOW_TOKENS;
pub use files::without_content;
pub use invocation::{Access, Invocation, NOTHING_RAN, ToolError, read_literal_backslashes, specs};
#[cfg(feature = "test-support")]
pub use landlock_test::landlock_test_can_run;
pub use mentions::{
    FileMatch, FileSearch, MAX_MATCHES, find_files, fuzzy_score, mention_withheld, read_remote_file,
};
pub use move_file::{MAX_MOVE_ENTRIES, move_entries};
pub use os_probe::{OsTierUnavailable, probe_landlock_tier, probe_os_tier, probe_os_tier_at};
pub use processes::{Finished, Processes};
pub use project_hooks::{ProjectHook, add_project_hook};
pub use runtime::{ProcessRunner, ProcessSpec, Remote, RunOutput, Runner};
pub use sandbox::{
    Sandbox, Throwaway, guard_from_commands, guard_from_commands_if_made, hide_from_os_sandbox,
    hide_loopback_port, leave_writable_in_guards, reopen_read_grants_under, require_present,
};
#[cfg(feature = "test-support")]
pub use sandbox::{forget_daemon_paths, is_daemon_path_registered, is_reopenable_registered};
#[cfg(feature = "test-support")]
pub use search::pace_searches_of;
pub use search::{GrepQuery, Scope};
pub use workspace::{
    GrantedPath, NO_HOST_PROCESSES_REASON, Workspace, WorktreeGit, is_link,
    no_host_processes_message, plain as plain_path,
};
pub use writer_trees::{WriterStart, WriterTrees};

mod move_text;
pub use move_text::{file_digest, move_text};
