//! Permission rules and path grants: the `permissions.*` methods and the shapes environments
//! and approval requests carry (see docs/05-tools-and-isolation.md#permissions).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::methods::Method;

wire_copy!(
    /// How much a grant opens a path outside an environment's folders.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum PathMode {
        /// Readable and listable; writes and edits are refused.
        #[default]
        Read,
        /// Readable and writable, like one of the environment's folders.
        ReadWrite,
    }
);

wire_default!(
    /// A path outside the environment's folders the tools may use. `~` at the start means the home
    /// folder; for a remote runtime the path is inside it.
    pub struct PathGrant {
        pub path: String,
        #[serde(default)]
        pub mode: PathMode,
    }
);

wire_copy!(
    /// What a matching rule does with a tool call. Deny wins over ask, and ask over allow.
    #[serde(rename_all = "snake_case")]
    pub enum RuleAction {
        Allow,
        Ask,
        Deny,
    }
);

wire!(
    /// A rule on tool calls: the tool's name (`*` wildcards allowed; `*` alone is every tool) and a
    /// pattern: a command prefix for `run_command`, a path glob for the file tools. An empty pattern
    /// matches every call of the tool.
    pub struct PermissionRule {
        pub tool: String,
        #[serde(default)]
        pub pattern: String,
        pub action: RuleAction,
    }
);

wire_default!(
    /// Path grants and rules at one scope (global, or an environment's).
    pub struct PermissionSet {
        #[serde(default)]
        pub grants: Vec<PathGrant>,
        #[serde(default)]
        pub rules: Vec<PermissionRule>,
    }
);

wire!(
    /// A common path to grant in one click, resolved for the daemon's operating system.
    pub struct PathPreset {
        /// A stable id, such as `cargo`.
        pub id: String,
        pub label: String,
        /// The path on the daemon's machine.
        pub path: String,
        /// The mode the preset suggests: writable for caches, read-only for toolchains.
        pub mode: PathMode,
        /// Whether the path exists now (grants of missing paths are skipped).
        pub exists: bool,
    }
);

method!(
    /// `permissions.get`: the global grants and rules (from the user config) and the presets.
    pub PermissionsGet("permissions.get"): PermissionsGetParams => PermissionsResult
);

wire_default!(
    pub struct PermissionsGetParams {}
);

wire!(
    pub struct PermissionsResult {
        pub global: PermissionSet,
        pub presets: Vec<PathPreset>,
    }
);

method!(
    /// `permissions.set`: replaces the global grants and rules in the user config. Rules apply to
    /// running sessions from their next call; grants to sessions started afterwards.
    pub PermissionsSet("permissions.set"): PermissionSet => PermissionsResult
);

method!(
    /// `permissions.add_rule`: adds one rule (replacing a rule for the same tool and pattern), as
    /// "always allow" on an approval does. The scope is `environment_id` when given, else the
    /// environment of `session_id`, else global. A session moved out of every environment is refused.
    pub PermissionsAddRule("permissions.add_rule"): PermissionAddRuleParams => PermissionAddRuleResult
);

wire!(
    pub struct PermissionAddRuleParams {
        pub rule: PermissionRule,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub session_id: Option<String>,
    }
);

wire!(
    pub struct PermissionAddRuleResult {
        /// The environment the rule was added to; `None` for a global rule.
        pub environment_id: Option<String>,
    }
);

method!(
    /// `permissions.scoped_get`: the rules as written, by where they come from (protocol 0.131).
    pub PermissionsScopedGet("permissions.scoped_get"): PermissionsScopedGetParams => PermissionsScopedResult
);

method!(
    /// `permissions.scoped_set`: replace one scope's rules, keeping legacy rules it did not change.
    /// The user's own call.
    pub PermissionsScopedSet("permissions.scoped_set"): PermissionsScopedSetParams => PermissionsScopedResult
);

method!(
    /// `permissions.blocks`: the calls auto mode blocked in a session.
    pub PermissionsBlocks("permissions.blocks"): PermissionsBlocksParams => PermissionsBlocksResult
);

method!(
    /// `permissions.approve_block`: let exactly that call (same tool and arguments) run once, still
    /// bound by deny rules, the floor and plan mode. The user's own call.
    pub PermissionsApproveBlock("permissions.approve_block"): PermissionsApproveBlockParams => PermissionsApproveBlockResult
);

wire_copy!(
    /// Where a written rule comes from.
    #[serde(rename_all = "snake_case")]
    pub enum RuleScope {
        User,
        Environment,
        Repository,
    }
);

wire_default!(
    pub struct PermissionsScopedGetParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
    }
);

wire!(
    pub struct PermissionsScopedSetParams {
        pub scope: RuleScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        #[serde(default)]
        pub allow: Vec<String>,
        #[serde(default)]
        pub ask: Vec<String>,
        #[serde(default)]
        pub deny: Vec<String>,
    }
);

wire_default!(
    pub struct PermissionsScopedResult {
        pub scopes: Vec<ScopedRules>,
    }
);

wire!(
    pub struct ScopedRules {
        pub scope: RuleScope,
        #[serde(default)]
        pub allow: Vec<String>,
        #[serde(default)]
        pub ask: Vec<String>,
        #[serde(default)]
        pub deny: Vec<String>,
        /// Rules of this scope that are held back and do nothing.
        #[serde(default)]
        pub held: Vec<String>,
        /// Rules the user has to review.
        #[serde(default)]
        pub needs_review: Vec<String>,
    }
);

wire!(
    pub struct PermissionsBlocksParams {
        pub session_id: String,
    }
);

wire_default!(
    pub struct PermissionsBlocksResult {
        pub blocks: Vec<BlockedCall>,
    }
);

wire!(
    pub struct BlockedCall {
        pub id: String,
        pub tool: String,
        /// With secrets redacted.
        pub arguments: String,
        pub reason: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub at_ms: u64,
        /// Whether `arguments` is the whole call, neither cut nor redacted. Only such a call can be
        /// approved: the yes covers every byte of it.
        #[serde(default)]
        pub complete: bool,
    }
);

wire!(
    pub struct PermissionsApproveBlockParams {
        pub session_id: String,
        pub block_id: String,
    }
);

wire!(
    pub struct PermissionsApproveBlockResult {
        pub approved: bool,
    }
);
