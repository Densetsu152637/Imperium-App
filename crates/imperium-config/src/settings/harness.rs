use super::*;

/// Whether a harness aid is on: `auto` turns it on for a root agent whose model runs on this
/// machine, which is the small model the aids are for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessMode {
    /// On when the root agent's model runs on this machine; off for hosted models.
    #[default]
    Auto,
    On,
    Off,
}

/// Whom Imperium may credit in Git commit messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitCoauthors {
    /// Each identifiable model whose edits are included.
    #[default]
    Models,
    /// A single application credit.
    Imperium,
    /// Leave the commit message alone.
    Off,
}

/// `[harness]`: aids that let a small model handle references and ambiguity (see
/// docs/03-agent-engine.md#harness-aids-for-small-models).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct HarnessSettings {
    /// The user's choice for new Git coauthor trailers.
    pub commit_coauthors: CommitCoauthors,
    /// Whether a small preprocessing call rewrites each message into a standalone prompt.
    pub dereference: HarnessMode,
    /// Most tokens the rewriting call may write.
    pub dereference_max_tokens: u32,
    /// Seconds the rewriting call may take before the original message is used.
    pub dereference_timeout_s: u64,
    /// Characters of earlier conversation the rewriting call reads.
    pub dereference_history_chars: u32,
    /// Keep the structured state (entities, goals, constraints) outside the free-text history
    /// and put it at the top of each turn; offers the root `update_state`.
    pub state: HarnessMode,
    /// Most characters the state may take when rendered; the oldest entries go first.
    pub state_max_chars: u32,
    /// Repeat the state at the top of a turn when its newest copy is this many user turns back,
    /// so a small model reads it near the end of its context; 0 repeats it only when it changes.
    pub state_reemit_turns: u32,
    /// Put the guidance of the ambiguity patterns that match a message at the top of its turn
    /// (see `imperium_protocol::patterns`).
    pub hints: HarnessMode,
    /// Offer the root `request_clarification` and tell it when to ask instead of guessing.
    pub clarify: HarnessMode,
    /// Confidence (0 to 1) below which the root agent is told to ask with
    /// `request_clarification` rather than guess.
    pub clarify_below: f64,
    /// Offer a small fixed tool list (the core file and command tools, `tool_search` and
    /// `call_tool`) and reach every other tool on demand, instead of sending every tool's
    /// schema on every call. `auto`, the default, is on for an agent whose own model runs on
    /// this machine with a context of at most 65,536 tokens (or an unknown one).
    pub tool_loading: HarnessMode,
    /// Require only a short core of the workflow's rules (its safety rules, at most 5,000 tokens)
    /// and name every other rule, for the agent to load when its task needs one. `auto`, the
    /// default, is on under the same condition as `tool_loading`: a model on this machine with a
    /// context of at most 65,536 tokens (or an unknown one).
    pub workflow_core: HarnessMode,
    /// Tag the material each unit of work (a plan step, a finished subagent task) loads, so it
    /// can leave the conversation when the unit ends. `auto` is on for an agent whose own model
    /// runs on this machine, never for a knowledge agent. Off by default; with it off the
    /// conversation is unchanged. A project's files cannot set it (they ignore every
    /// `[harness]` key); an agent may only lower it (see [`HarnessSettings::narrows`]).
    pub task_scope: HarnessMode,
    /// Most tokens a scope's summary may take once the scope is ejected. A project's files
    /// cannot set it (they ignore every `[harness]` key); an agent may only lower it.
    pub task_scope_summary_tokens: u32,
    /// A scope whose results are smaller than this many tokens is not ejected: a summary would
    /// save little. A project's files cannot set it; an agent may only raise it (fewer scopes
    /// leave).
    pub task_scope_min_tokens: u32,
    /// Most MiB the scope store may take in all, for one session: it bounds what leaves the
    /// session. A project's files cannot set it; an agent may only lower it.
    pub task_scope_store_mib: u32,
    /// Most MiB one scope may take in the store; a scope past it is not ejected.
    /// [`HarnessSettings::task_scope_per_scope_bytes`] never reports more than the whole store.
    /// A project's files cannot set it; an agent may only lower it.
    pub task_scope_max_mib: u32,
    /// Save a tool result too large for the conversation to a file in the session's results
    /// folder and show the agent a preview and the path (docs/03-agent-engine.md#large-tool-results).
    pub result_spill: bool,
    /// The fewest characters of a tool result the conversation keeps whole before it is saved:
    /// the threshold is a sixteenth of the agent's context window in tokens (four characters
    /// each), never below this.
    pub result_spill_min_chars: u32,
    /// Think at `low` effort on a call that follows a tool result that worked, and at the
    /// session's effort on a turn's first call and after a failure (docs/04-models-and-routing.md#per-call-effort).
    /// Off by default: every call then carries the session's effort.
    pub adaptive_effort: bool,
    /// When a conversation reaches `context.auto_compact_at`, first replace the results of
    /// repeatable read-only tool calls (file reads, searches, fetches) from older turns with a
    /// short stub, and skip the summary when that frees enough room. Nothing changes below the
    /// compaction threshold.
    pub clear_stale_results: bool,
    /// How many of the latest user turns keep their tool results when stale ones are cleared
    /// (at least 1).
    pub clear_after_turns: u32,
    /// Seconds one call that summarises a conversation may take before it is ended and the
    /// conversation is fitted without a summary (older tool results give way, then the oldest
    /// messages). At least 1 and at most 3600.
    pub summary_timeout_s: u64,
    /// Most read-only file calls (`read_file`, `list_dir`, `glob`, `grep`) of one model step that
    /// run at the same time; 0 or 1 runs every call one after another. Results always go back
    /// in call order. Capped at 8.
    pub parallel_reads: u32,
    /// Most agents one `run_board` call may put on a shared board, each on its own slot of the
    /// session's local model; also the number used when the call names none. 0 (the default)
    /// leaves the tool out. More than the runtime grants slots for is refused.
    pub peer_board: u32,
    /// Offer the agent `run_script`: a short Python program whose functions are the agent's
    /// own tools, so it counts, filters and computes in a sandbox and only what it prints
    /// comes back. `auto` is on for an agent whose own model runs on this machine; a hosted
    /// model gets it only with `on`. Off by default; a change applies to sessions made after it.
    pub code_mode: HarnessMode,
    /// Most tool calls one program makes.
    pub script_calls: u32,
    /// Most requests of any kind (tool calls, name lookups, OS calls) one program makes.
    pub script_suspensions: u32,
    /// Seconds in all a program may wait for the user to answer its approval requests; the
    /// pending request and every later one in the program are then denied.
    pub script_approval_wait_secs: u64,
    /// Seconds of interpreter time a program may use (time spent waiting on tools is not
    /// counted).
    pub script_exec_secs: u32,
    /// Seconds a program may run in all, not counting its waits for approvals; the time its
    /// tool calls take counts, and a call still running when it runs out is stopped.
    pub script_wall_secs: u64,
    /// Memory limit of a program's interpreter, in MiB.
    pub script_memory_mb: u32,
    /// Programs that run at once across the daemon; others wait for a free worker. Read once,
    /// when the first session uses code mode: a change takes effect after a daemon restart.
    pub script_workers: u32,
    /// Most characters of a program's printed output that go back to the model.
    pub script_output_chars: u32,
    /// Longest program the engine accepts, in characters.
    pub script_code_chars: u32,
    /// `[harness.settings."<package>"]`: short text values a Ratio package reads with
    /// `meta.setting(key)`, by its qualified name (`user:consul`); from the user's own
    /// configuration only.
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    /// The harness code mode runs (`std:default` when unset or `native`): a harness profile, a
    /// package name or the absolute path of a `.ratio` file. Needs `ratio.enabled`; the user's own to set.
    pub select: Option<String>,
    /// The packages a model may name (patterns such as `std:*`), the user's own to set.
    pub offered: Vec<String>,
    /// Refuse an agent's write over a file that changed since it read it.
    pub stale_write_check: bool,
    /// Tell the next turn which files the user saved.
    pub user_edit_notes: bool,
    /// Offer agents the language servers' diagnostics tool.
    pub diagnostics_tool: bool,
    /// Offer agents the tool that queries the code index.
    pub code_query: bool,
}

impl Default for HarnessSettings {
    fn default() -> Self {
        HarnessSettings {
            commit_coauthors: CommitCoauthors::default(),
            dereference: HarnessMode::Auto,
            dereference_max_tokens: 400,
            dereference_timeout_s: 20,
            dereference_history_chars: 6000,
            state: HarnessMode::Auto,
            state_max_chars: 1200,
            state_reemit_turns: 8,
            hints: HarnessMode::Auto,
            clarify: HarnessMode::Auto,
            clarify_below: 0.7,
            tool_loading: HarnessMode::Auto,
            workflow_core: HarnessMode::Auto,
            task_scope: HarnessMode::On,
            task_scope_summary_tokens: 300,
            task_scope_min_tokens: 1_500,
            task_scope_store_mib: 512,
            task_scope_max_mib: 64,
            result_spill: true,
            result_spill_min_chars: 4000,
            adaptive_effort: false,
            clear_stale_results: true,
            clear_after_turns: 2,
            summary_timeout_s: 300,
            parallel_reads: 4,
            peer_board: 0,
            code_mode: HarnessMode::Off,
            script_calls: 40,
            script_suspensions: 200,
            script_approval_wait_secs: 600,
            script_exec_secs: 10,
            script_wall_secs: 300,
            script_memory_mb: 256,
            script_workers: 8,
            script_output_chars: 6000,
            script_code_chars: 20_000,
            settings: BTreeMap::new(),
            select: None,
            offered: vec!["std:*".into()],
            stale_write_check: true,
            user_edit_notes: true,
            diagnostics_tool: true,
            code_query: true,
        }
    }
}

pub(super) const MIB: u64 = 1024 * 1024;

impl HarnessSettings {
    /// Whether setting `key` to `value` (null: back to the default) only narrows what the
    /// task-scope settings let leave the session, so an agent may do it: `task_scope` no higher
    /// than now (`off` < `auto` < `on`), the summary size and the two store sizes no higher,
    /// the smallest scope to eject no lower. Any other key, or a value of another kind, is
    /// not a narrowing.
    pub fn narrows(&self, key: &str, value: &serde_json::Value) -> bool {
        let defaults = HarnessSettings::default();
        let number = |default: u32| -> Option<u32> {
            match value {
                serde_json::Value::Null => Some(default),
                other => other.as_u64().and_then(|n| u32::try_from(n).ok()),
            }
        };
        let rank = |mode: HarnessMode| match mode {
            HarnessMode::Off => 0,
            HarnessMode::Auto => 1,
            HarnessMode::On => 2,
        };
        match key {
            "harness.task_scope" => {
                let new = match value {
                    serde_json::Value::Null => Some(defaults.task_scope),
                    serde_json::Value::String(text) => match text.as_str() {
                        "off" => Some(HarnessMode::Off),
                        "auto" => Some(HarnessMode::Auto),
                        "on" => Some(HarnessMode::On),
                        _ => None,
                    },
                    _ => None,
                };
                new.is_some_and(|new| rank(new) <= rank(self.task_scope))
            }
            "harness.task_scope_summary_tokens" => number(defaults.task_scope_summary_tokens)
                .is_some_and(|new| new <= self.task_scope_summary_tokens),
            "harness.task_scope_store_mib" => number(defaults.task_scope_store_mib)
                .is_some_and(|new| new <= self.task_scope_store_mib),
            "harness.task_scope_max_mib" => number(defaults.task_scope_max_mib)
                .is_some_and(|new| new <= self.task_scope_max_mib),
            "harness.task_scope_min_tokens" => number(defaults.task_scope_min_tokens)
                .is_some_and(|new| new >= self.task_scope_min_tokens),
            _ => false,
        }
    }

    /// Most bytes the scope store may take for one session.
    pub fn task_scope_store_bytes(&self) -> u64 {
        u64::from(self.task_scope_store_mib) * MIB
    }

    /// Most bytes one scope may take in the store: `task_scope_max_mib`, never above the whole
    /// store.
    pub fn task_scope_per_scope_bytes(&self) -> u64 {
        u64::from(self.task_scope_max_mib)
            .min(u64::from(self.task_scope_store_mib))
            .saturating_mul(MIB)
    }
}

/// `[attachments]`: what happens to an attached image (or a scanned PDF's pages) when the
/// session's model cannot see images (see docs/07-desktop-ui.md#attachments-and-voice-input-implemented).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct AttachmentSettings {
    /// Describe images for a model without vision, with a vision-capable model, and give the
    /// description to the model in place of the image.
    pub describe: bool,
    /// The model that describes them: a model table `id` or `<endpoint>:<model>` spec of a row
    /// in the table, used as given: naming a hosted row sends the image to that provider even
    /// when the session's model runs on this machine. Unset, a row tagged `vision` is picked by
    /// the routing rules: on this machine when the session's model is local (an image never
    /// leaves it unasked), and in a hosted session possibly another provider's.
    pub describe_with: Option<String>,
    /// Most tokens one description may take.
    pub describe_max_tokens: u32,
    /// Seconds one description may take, a local model's loading included. A message's
    /// descriptions take twice this at most, and a model that timed out or failed is not asked
    /// again for the message's other images.
    pub describe_timeout_s: u64,
    /// Most images described for one message; the rest are noted as not described.
    pub describe_max_images: u32,
    /// Most characters of descriptions one message may carry in all.
    pub describe_max_chars: u32,
}

impl Default for AttachmentSettings {
    fn default() -> Self {
        AttachmentSettings {
            describe: true,
            describe_with: None,
            describe_max_tokens: 400,
            describe_timeout_s: 60,
            describe_max_images: 8,
            describe_max_chars: 6000,
        }
    }
}

/// The kinds of rejection a subagent task can collect (`agent_rejected`).
pub const ESCALATION_KINDS: [&str; 3] = ["approval_declined", "tool_failed", "critic_rejected"];

/// The most rejections `escalation.threshold` may name.
pub const ESCALATION_MAX_THRESHOLD: u32 = 10;

/// `[escalation]`: the binding of the escalation hook (docs/03, "Escalation takeover"). Every key
/// is the user's alone: it is read only from the user's own `config.toml` (the app settings file,
/// the environment, a project's files and an environment's config cannot set it), and changing
/// one needs a person's approval in every permission mode.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EscalationSettings {
    /// The harness profile that takes over a task, a name from the user's own agent files or the
    /// built-in profiles (never a project's or a plugin's). Empty (the default): nothing is bound
    /// and the engine behaves as if escalation did not exist.
    pub profile: String,
    /// The rejection kinds that count (`approval_declined`, `tool_failed`, `critic_rejected`).
    /// Default: `critic_rejected` only.
    pub kinds: Vec<String>,
    /// Counted rejections of one task within one turn that fire the hook. Default 2 (1 to 10).
    pub threshold: u32,
}

impl Default for EscalationSettings {
    fn default() -> Self {
        EscalationSettings {
            profile: String::new(),
            kinds: vec!["critic_rejected".into()],
            threshold: 2,
        }
    }
}

impl EscalationSettings {
    /// Whether the user bound escalation to a profile.
    pub fn bound(&self) -> bool {
        !self.profile.trim().is_empty()
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        for kind in &self.kinds {
            if !ESCALATION_KINDS.contains(&kind.as_str()) {
                return Err(format!(
                    "escalation.kinds names {kind:?}; the kinds are {}",
                    ESCALATION_KINDS.join(", ")
                ));
            }
        }
        if self.bound() && self.kinds.is_empty() {
            return Err(
                "escalation.kinds must name at least one kind when a profile is bound".into(),
            );
        }
        if !(1..=ESCALATION_MAX_THRESHOLD).contains(&self.threshold) {
            return Err(format!(
                "escalation.threshold must be between 1 and {ESCALATION_MAX_THRESHOLD}, not {}",
                self.threshold
            ));
        }
        Ok(())
    }
}
