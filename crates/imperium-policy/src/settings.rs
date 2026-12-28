//! Which settings only the user changes (`user_only`), and which an agent may.
//!
//! A setting that widens what agents may do (a permission rule or mode, the isolation tier, a
//! hook, an MCP server, an extension, a web or browser setting, a runtime binary, ...) must never
//! be set by the agent it would widen. The daemon's `config.set` and the safety floor (an agent's
//! `imperium config set|unset`) both ask this module.
//!
//! The rule fails closed: a key is `user_only` unless it is **named** in [`AGENT_SETTABLE`], so a
//! setting added later (or a misspelt, re-cased or padded key, which the registry would not
//! accept either) is the user's until someone lists it. The listing is exact and case-sensitive,
//! because it grants; the class roots in [`USER_ONLY_ROOTS`] are matched case-insensitively,
//! because they only ever refuse. A normalised form of a key never feeds a grant.

/// The setting groups only the user changes. A root names the key itself and everything under
/// it (`web` is `web` and `web.search`; `models.local` is `models.local.enabled`).
///
/// `limits.*` and `hardware.*` are user-only at the daemon (they are in no [`AGENT_SETTABLE`]
/// entry, so `config.set` answers them only to the user's own process), but the floor asks about
/// an agent's `imperium config set` of them rather than refusing it (except `limits.mode`, which
/// it refuses), so they are not roots here.
pub const USER_ONLY_ROOTS: &[&str] = &[
    "permissions",
    "isolation",
    "hooks",
    "mcp",
    "extensions",
    "web",
    "browser",
    "runtime",
    "models.local",
    "github.session_gh",
    // Auto-fix runs agents unattended on the user's pull requests, with a model and a budget.
    "github.autofix",
    "github.automerge.allowed",
    "github.token_source",
    // Running the code of a pet package in the daemon.
    "pets.behaviours",
    "daemon",
    "phone",
    "api",
    "terminal",
    // Whether the user's own editor may save files.
    "files",
    // A program the daemon launches (`gpu.afterburner_path`) and the clock profile the GPU runs.
    "gpu",
    "ratio",
    "harness",
    "profile",
    // Where conversations move to and what is taken in from another computer.
    "handover",
    "pool",
    // Unattended runs, project language servers and the media sidecar and video workflows.
    "scheduler",
    "editor.lang",
    "media.sidecar",
    "media.video",
    // What starts unasked and what it may spend, how many agents run at once, and what a
    // recording or spoken answer does.
    "initiative",
    "budgets.unattended_daily_tokens",
    "budgets.unattended_daily_cost_usd",
    "eval.token_ceiling",
    "agents.max_concurrent",
    "tools.cas",
    "voice.language",
    "voice.input",
    "voice.speak",
    "voice.partials",
    "media.speech",
    // Whether plans wait for approval, how memory is rewritten, how updates arrive.
    "plan",
    "memory.consolidate",
    "memory.branch_writes",
    "update",
    "editor.semantic_highlighting",
    "secrets",
    "trust",
    // A binary the voice service launches, and its arguments.
    "voice.local.binary",
    "voice.local.extra_args",
    // What the voice service and the image backend fetch or call.
    "voice.local.model_repo",
    "voice.local.model_file",
    "voice.local.download",
    // Local or hosted: an agent must not send the microphone to a server.
    "voice.transcription",
    "media.image.comfyui_url",
    "media.image.endpoint",
    "media.image.workflow",
    // Where files are kept and moved to: an agent must not point them at the configuration.
    "workspaces.root",
    // Where worktrees are made (a custom path can be anywhere the daemon may write), what they
    // start from, when they are removed and how many; `sessions.worktree_dir` is the deprecated
    // spelling of `worktrees.location`'s folder.
    "worktrees",
    "sessions.worktree_dir",
    "sessions.checkpoints",
    "models.folders",
    "models.download_dir",
    // Which model runs, and so which provider is sent the work and paid.
    "models.default",
    "routing.prefer",
    "routing.knowledge_model",
    // Weighing price against waiting decides when a paid row beats a local one.
    "routing.cost_score",
    "routing.score_mtok",
    "routing.wait_usd_per_min",
    "attachments.describe_with",
    "memory.embedding_model",
    // Which memories may be sent to a hosted service.
    "memory.cloud",
    // What agents remember across sessions and environments, and what they search.
    "memory.write",
    "memory.session_search_scope",
    // Whether a second copy of memory text is kept on disk.
    "memory.search_cache",
    // The workflow packs agents follow, and whether they are enforced.
    "workflow",
    // Whether the pack's voice rules reach every session's personality.
    "policy.voice_strength",
    // How long and how widely agents run.
    "agents.max_steps",
    "agents.loop_detection",
    "agents.loop_repeat_limit",
    "agents.loop_window",
    "knowledge.max_per_session",
    "knowledge.parallel_answers",
    "knowledge.answer_max_steps",
    "knowledge.max_questions_per_turn",
    "knowledge.answer_reserve",
    "knowledge.default_timeout_s",
    // When a stopped session starts again by itself.
    "resume",
    // Holds a turn that would end over one of the user's open requests; off, an agent escapes it.
    "sessions.requests",
];

/// Every setting an agent may change, and no other. Checked by a test in `imperium-core`
/// against the daemon's settings table, so a key cannot be in neither list.
///
/// Mirrored in the desktop app's `userOnlySettings.ts` and `runtime_call.rs`, which treat every
/// other key as the user's; a test in `runtime_call.rs` keeps the three lists the same.
pub const AGENT_SETTABLE: &[&str] = &[
    "agents.resume_days",
    "models.effort",
    "models.suggest_downloads",
    "models.list_models",
    "routing.builtin_cpu_lane",
    "routing.max_queue_wait_s",
    "routing.deadline_tokens",
    "routing.long_context_tokens",
    "routing.escalation_attempts",
    "knowledge.enabled",
    "knowledge.stale_threshold",
    "memory.enabled",
    "memory.recall",
    "memory.max_index_tokens",
    "memory.max_recall_tokens",
    "memory.session_search",
    "policy.personality",
    "github.automerge.default_method",
    "media.image.backend",
    "media.image.model",
    "voice.local.model",
    "voice.local.gpu",
    "voice.local.threads",
    "voice.local.language",
    "voice.local.idle_stop_s",
    "voice.local.start_timeout_s",
    "voice.local.convert",
    "pets.enabled",
    "pets.pet",
    "pets.folders",
    "pets.sleep_after_minutes",
    "pets.fidget",
    "context.auto_compact_at",
    "sessions.auto_archive_after_days",
    "sessions.auto_archive_on_pr_close",
    "sessions.agent_state_keep",
    "attachments.describe",
    "attachments.describe_max_tokens",
    "attachments.describe_timeout_s",
    "attachments.describe_max_images",
    "attachments.describe_max_chars",
    "sessions.attachment_max_mib",
];

/// Whether `key` is named by [`USER_ONLY_ROOTS`] (a root itself, or inside one), whatever its
/// case. Only ever used to refuse or ask.
pub fn user_only_class(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    USER_ONLY_ROOTS.iter().any(|root| {
        key == *root
            || key
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Whether an agent may change `key`: named exactly in [`AGENT_SETTABLE`] and in no user-only
/// root. Case and spelling are not normalised.
pub fn agent_settable(key: &str) -> bool {
    AGENT_SETTABLE.contains(&key) && !user_only_class(key)
}

/// Whether only the user changes `key`: everything an agent may not (see [`agent_settable`]), so
/// a key nobody has classified is the user's.
pub fn user_only(key: &str) -> bool {
    !agent_settable(key)
}

/// Whether the glob `key` (`perm*`, `permissions.m?de`, `*`) could name a user-only setting: its
/// literal text before the first wildcard is a start of a root, or lies inside one. A false
/// alarm only refuses a glob key, which names no real setting an agent should write.
pub fn glob_may_be_user_only(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let Some(wild) = key.find(['*', '?', '[']) else {
        return user_only_class(&key);
    };
    let prefix = &key[..wild];
    USER_ONLY_ROOTS.iter().any(|root| {
        root.starts_with(prefix)
            || prefix
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('.') || rest.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_covers_what_widens_agents() {
        for key in [
            "permissions.mode",
            "permissions.default_mode",
            "permissions.auto.model",
            "files.write_enabled",
            "permissions.auto.flagged_model",
            "permissions.auto.classifier",
            "permissions.auto.hard_deny",
            "isolation.tier",
            "hooks",
            "mcp.servers.x",
            "mcp.trusted_projects",
            "extensions.plugin_dirs",
            "web.search",
            "browser.cookies",
            "runtime.llamacpp.context",
            "models.local.enabled",
            "github.session_gh",
            "daemon.port",
            "phone.bind",
            "api.openai_compatible.enabled",
            "pets.behaviours",
            "sessions.requests",
            "Permissions.Mode",
            "ISOLATION.TIER",
        ] {
            assert!(user_only_class(key), "{key}");
            assert!(user_only(key), "{key}");
            assert!(!agent_settable(key), "{key}");
        }
    }

    #[test]
    fn an_unlisted_key_is_the_users() {
        for key in [
            "something.new",
            "pets.fidget ",
            " pets.fidget",
            "Pets.fidget",
            "PETS.FIDGET",
            "pets.fidget\u{0}",
            "pets.fidget.x",
            "pets",
            "",
            ".",
            "models",
        ] {
            assert!(user_only(key), "{key:?}");
            assert!(!agent_settable(key), "{key:?}");
        }
    }

    #[test]
    fn named_keys_are_the_agents() {
        for key in [
            "pets.fidget",
            "models.effort",
            "github.automerge.default_method",
            "policy.personality",
            "context.auto_compact_at",
        ] {
            assert!(agent_settable(key), "{key}");
            assert!(!user_only(key), "{key}");
        }
    }

    /// Where files are kept, what the daemon fetches or calls, which model runs, what an agent may
    /// remember or run unattended, and how long it may run are the user's.
    #[test]
    fn places_models_memory_and_unattended_work_are_the_users() {
        for key in [
            "workspaces.root",
            "sessions.worktree_dir",
            "worktrees.mode",
            "worktrees.custom_path",
            "worktrees.max_disk_gb",
            "sessions.checkpoints",
            "models.default",
            "models.folders",
            "models.download_dir",
            "routing.prefer",
            "routing.knowledge_model",
            "attachments.describe_with",
            "memory.embedding_model",
            "memory.cloud",
            "memory.write.global",
            "memory.write.environment",
            "memory.session_search_scope",
            "workflow.enforce",
            "workflow.enabled",
            "workflow.packs",
            "workflow.default_pack",
            "github.autofix.enabled",
            "github.autofix.responders",
            "github.autofix.max_attempts_per_pr",
            "github.autofix.poll_s",
            "github.autofix.budget_usd_per_day",
            "github.autofix.model",
            "agents.max_steps",
            "agents.loop_detection",
            "agents.loop_repeat_limit",
            "agents.loop_window",
            "knowledge.max_per_session",
            "knowledge.parallel_answers",
            "knowledge.answer_max_steps",
            "knowledge.max_questions_per_turn",
            "knowledge.answer_reserve",
            "knowledge.default_timeout_s",
            "media.image.comfyui_url",
            "media.image.endpoint",
            "media.image.workflow",
            "voice.local.model_repo",
            "voice.local.model_file",
            "voice.local.download",
            "resume.mode",
            "resume.at_time",
            "resume.retry_every_minutes",
            "resume.max_wait_hours",
        ] {
            assert!(user_only_class(key), "{key}");
            assert!(user_only(key), "{key}");
            assert!(!agent_settable(key), "{key}");
        }
        // A root is not a prefix of a longer word: the agents' keys beside one stay theirs.
        for key in [
            "memory.session_search",
            "knowledge.enabled",
            "agents.resume_days",
        ] {
            assert!(!user_only_class(key), "{key}");
            assert!(agent_settable(key), "{key}");
        }
    }

    #[test]
    fn the_two_lists_never_overlap_and_hold_no_duplicate() {
        for key in AGENT_SETTABLE {
            assert!(!user_only_class(key), "{key}");
            assert_eq!(
                AGENT_SETTABLE.iter().filter(|other| *other == key).count(),
                1,
                "{key}"
            );
            assert_eq!(*key, key.trim(), "{key}");
        }
    }

    #[test]
    fn a_glob_that_could_name_a_user_only_key_is_told() {
        for key in [
            "*",
            "perm*",
            "permissions.m*",
            "permissions.m?de",
            "[p]ermissions.mode",
            "iso*",
            "models.l*",
            "models.*",
            "mcp.*",
            "Web.*",
            "runtime.llamacpp.*",
            "agents.*",
            "work*",
            "models.d*",
            "pets.*",
        ] {
            assert!(glob_may_be_user_only(key), "{key}");
        }
        for key in ["pets.f*", "pets.fidget", "sessions.auto_*"] {
            assert!(!glob_may_be_user_only(key), "{key}");
        }
    }
}
