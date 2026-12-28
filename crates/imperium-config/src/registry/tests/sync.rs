use super::*;

use imperium_api::RuleAction::{self, Allow, Ask, Deny};
use serde_json::json;

use crate::{Budget, BudgetAction, BudgetScope, BudgetWindow, CatalogEntry, EndpointSettings};

/// The settings nobody has classified: they do not sync, and a setting added to the table joins
/// them here, so the reviewer sees that it was considered. To let one sync instead, add it to
/// `SYNC_UNITS`; one that must never sync belongs under `NEVER_SYNC_ROOTS`.
const UNCLASSIFIED_KEYS: &[&str] = &[
    "agents.loop_detection",
    "agents.loop_repeat_limit",
    "agents.loop_window",
    "agents.max_concurrent",
    "agents.max_steps",
    "agents.resume_days",
    "attachments.describe",
    "attachments.describe_max_chars",
    "attachments.describe_max_images",
    "attachments.describe_max_tokens",
    "attachments.describe_timeout_s",
    "attachments.describe_with",
    "browser.blocked_sites",
    "browser.cookies",
    "browser.diagnostics",
    "budgets.unattended_daily_cost_usd",
    "budgets.unattended_daily_tokens",
    "context.auto_compact_at",
    "editor.lang.cpp.fix_on_save",
    "editor.lang.cpp.format_on_save",
    "editor.lang.cpp.lint_on",
    "editor.lang.enabled",
    "editor.lang.go.fix_on_save",
    "editor.lang.go.format_on_save",
    "editor.lang.go.lint_on",
    "editor.lang.max_servers",
    "editor.lang.python.fix_on_save",
    "editor.lang.python.format_on_save",
    "editor.lang.python.lint_on",
    "editor.lang.rust.check",
    "editor.lang.rust.fix_on_save",
    "editor.lang.rust.format_on_save",
    "editor.lang.rust.lint_on",
    "editor.lang.typescript.fix_on_save",
    "editor.lang.typescript.format_on_save",
    "editor.lang.typescript.lint_on",
    "editor.semantic_highlighting",
    "escalation.kinds",
    "escalation.profile",
    "escalation.threshold",
    "eval.token_ceiling",
    "extensions.disabled_plugins",
    "extensions.eager",
    "extensions.lazy",
    "files.write_enabled",
    "gpu.backend",
    "gpu.compute_profile",
    "gpu.enabled",
    "gpu.max_clock_mhz",
    "gpu.restore_profile",
    "handover.accept",
    "handover.files",
    "initiative.keep_awake",
    "initiative.max_parallel_reviews",
    "initiative.notes_max_chars",
    "initiative.request_expiry_min",
    "knowledge.answer_max_steps",
    "knowledge.answer_reserve",
    "knowledge.default_timeout_s",
    "knowledge.enabled",
    "knowledge.max_per_session",
    "knowledge.max_questions_per_turn",
    "knowledge.parallel_answers",
    "knowledge.stale_threshold",
    "media.image.backend",
    "media.image.comfyui_url",
    "media.image.endpoint",
    "media.image.model",
    "media.sidecar.device",
    "media.sidecar.enabled",
    "media.sidecar.idle_minutes",
    "media.sidecar.models",
    "media.speech.backend",
    "media.video.comfyui_url",
    "media.video.timeout_minutes",
    "memory.branch_writes",
    "memory.cloud",
    "memory.consolidate",
    "memory.embedding_model",
    "memory.enabled",
    "memory.max_index_tokens",
    "memory.max_recall_tokens",
    "memory.recall",
    "memory.search_cache",
    "memory.session_search",
    "memory.session_search_scope",
    "memory.write.environment",
    "memory.write.global",
    "models.default",
    "models.effort",
    "models.list_models",
    "models.local.enabled",
    "models.local.tuned_profiles",
    "models.suggest_downloads",
    "permissions.accept_edits_commands",
    "permissions.auto.classifier",
    "permissions.auto.classify_all_shell",
    "permissions.auto.cooldown_s",
    "permissions.auto.flagged_model",
    "permissions.auto.max_fallbacks",
    "permissions.auto.model",
    "permissions.auto.timeout_s",
    "permissions.check_redirect_targets",
    "permissions.disable_auto_mode",
    "permissions.disable_bypass_mode",
    "permissions.mode",
    "permissions.read_only_commands",
    "permissions.subagent_push",
    "pets.behaviours",
    "plan.approval",
    "policy.voice_strength",
    "pool.counts_as_local",
    "pool.dispatch.auto",
    "pool.dispatch.writers",
    "pool.worker.away_s",
    "pool.worker.cache_max_mb",
    "pool.worker.gpu",
    "pool.worker.hours",
    "pool.worker.idle_s",
    "pool.worker.lease_s",
    "pool.worker.max_concurrent",
    "pool.worker.max_upload_mb",
    "pool.worker.models",
    "pool.worker.on_battery",
    "pool.worker.orphan_s",
    "pool.worker.walk_timeout_s",
    "pool.worker.when",
    "pool.worker.yield_s",
    "profile.offered",
    "profile.remote",
    "profile.select",
    "resume.at_time",
    "resume.max_wait_hours",
    "resume.mode",
    "resume.retry_every_minutes",
    "routing.builtin_cpu_lane",
    "routing.cost_score",
    "routing.deadline_tokens",
    "routing.escalation_attempts",
    "routing.knowledge_model",
    "routing.long_context_tokens",
    "routing.max_queue_wait_s",
    "routing.prefer",
    "routing.score_mtok",
    "routing.wait_usd_per_min",
    "runtime.cursus.context",
    "runtime.cursus.device",
    "runtime.cursus.extra_args",
    "runtime.cursus.update",
    "runtime.llamacpp.auto_install",
    "runtime.llamacpp.backend",
    "runtime.llamacpp.cache_type",
    "runtime.llamacpp.check_updates",
    "runtime.llamacpp.context",
    "runtime.llamacpp.extra_args",
    "runtime.llamacpp.find_existing",
    "runtime.llamacpp.gpu_rebalance",
    "runtime.llamacpp.idle_unload_s",
    "runtime.llamacpp.initial_pool",
    "runtime.llamacpp.max_thinking_tokens",
    "runtime.llamacpp.parallel",
    "runtime.llamacpp.prefer_user_build",
    "runtime.llamacpp.ram_headroom_mb",
    "runtime.llamacpp.update_external",
    "runtime.vllm.command",
    "runtime.vllm.docker_image",
    "runtime.vllm.extra_args",
    "runtime.vllm.max_gpu_memory_utilization",
    "runtime.vllm.version",
    "runtime.vllm.wsl_distro",
    "scheduler.agent_max_budget_usd",
    "scheduler.dnd",
    "scheduler.hardware_lock",
    "scheduler.max_running",
    "scheduler.pause_limit",
    "sessions.agent_state_keep",
    "sessions.attachment_max_mib",
    "sessions.auto_archive_after_days",
    "sessions.auto_archive_on_pr_close",
    "sessions.checkpoints",
    "sessions.requests",
    "tools.cas.enabled",
    "update.channel",
    "voice.input.key",
    "voice.input.max_seconds",
    "voice.input.mode",
    "voice.language",
    "voice.local.convert",
    "voice.local.download",
    "voice.local.extra_args",
    "voice.local.gpu",
    "voice.local.idle_stop_s",
    "voice.local.language",
    "voice.local.model_file",
    "voice.local.model_repo",
    "voice.local.start_timeout_s",
    "voice.local.threads",
    "voice.partials",
    "voice.speak.auto_read",
    "voice.speak.engine",
    "voice.speak.personality_voice",
    "voice.speak.rate",
    "voice.speak.read_code",
    "voice.speak.voice",
    "voice.transcription",
    "workflow.default_pack",
    "workflow.enabled",
    "workflow.enforce",
    "workflow.max_concurrent_runs",
    "workflow.resume_on_start",
    "workflow.triggers",
];

/// The tables of the settings that hold no sync unit and, inside a table that does hold one, the
/// fields without a registry row. See [`UNCLASSIFIED_KEYS`].
const UNCLASSIFIED_TABLES: &[&str] = &[
    "agents",
    "attachments",
    "browser",
    "budgets.month_start_day",
    "budgets.thresholds",
    "budgets.week_start",
    "context",
    "editor",
    "escalation",
    "eval",
    "extensions",
    "files",
    "gpu",
    "handover",
    "initiative",
    "knowledge",
    "load",
    "media",
    "memory",
    "models.disabled",
    "models.hidden",
    "models.local.migrated",
    "models.overrides",
    "models.suggestions",
    "permissions.auto.allow",
    "permissions.auto.environment",
    "permissions.auto.hard_deny",
    "permissions.auto.soft_deny",
    "permissions.needs_review",
    "plan",
    "plugins",
    "pool",
    "profile",
    "resume",
    "routing",
    "runtime",
    "scheduler",
    "sessions",
    "tools",
    "update",
    "voice",
    "workflow",
];

fn personal_units() -> impl Iterator<Item = &'static SyncUnit> {
    SYNC_UNITS
        .iter()
        .filter(|unit| unit.scope == SyncScope::Personal)
}

#[test]
fn an_unlisted_key_never_syncs() {
    for key in [
        "",
        "something.new",
        "models",
        "models.catalog.x",
        "models.catalog ",
        "Models.catalog",
        "PETS.PET",
        "pets",
        "budgets",
        "permissions",
        "permissions.mode",
        "endpointsx",
        "agents.max_steps",
    ] {
        assert_eq!(sync_class(key), SyncClass::Never, "{key}");
        assert!(!team_unit(key), "{key}");
        assert_eq!(sync_unit(key), None, "{key}");
    }
}

#[test]
fn every_listed_unit_syncs_and_is_listed_once() {
    let mut seen = std::collections::BTreeSet::new();
    for unit in SYNC_UNITS {
        assert!(seen.insert(unit.key), "{} is listed twice", unit.key);
        assert!(!never_syncs(unit.key), "{} is refused", unit.key);
        assert_ne!(sync_class(unit.key), SyncClass::Never, "{}", unit.key);
    }
}

#[test]
fn every_listed_unit_exists_in_the_settings() {
    let defaults = default_values();
    for unit in SYNC_UNITS {
        // Not `lookup`, which reads a key that is missing and one that is unset alike.
        let found = unit
            .key
            .split('.')
            .try_fold(&defaults, |value, part| value.get(part));
        assert!(found.is_some(), "{} names no setting", unit.key);
    }
}

#[test]
fn no_path_access_or_secret_key_syncs() {
    for def in SETTINGS {
        if matches!(def.kind, SettingKind::Path | SettingKind::PathList) {
            assert_eq!(sync_class(def.key), SyncClass::Never, "{}", def.key);
        }
    }
    for unit in SYNC_UNITS {
        let table = unit.key.split('.').next().unwrap();
        assert!(
            !["phone", "api", "remote", "daemon", "secrets"].contains(&table),
            "{}",
            unit.key
        );
    }
    for key in [
        "pets.folders",
        "phone",
        "phone.bind",
        "api.openai_compatible.enabled",
        "remote.tls.token_secret",
        "daemon.port",
        "secrets.store",
        "permissions.grants",
        "permissions.additionalDirectories",
        // The roots refuse any spelling.
        "Daemon.Port",
        "PERMISSIONS.additionaldirectories",
    ] {
        assert_eq!(sync_class(key), SyncClass::Never, "{key}");
        assert!(never_syncs(key), "{key}");
    }
}

/// `imperium-core` checks the same units against the daemon's own lists of widening and access
/// settings (`rpc/access.rs`).
#[test]
fn a_personal_unit_is_never_the_users_alone_or_the_teams() {
    use imperium_policy::settings::{agent_settable, user_only};
    assert_eq!(personal_units().count(), 5);
    for unit in personal_units() {
        assert!(!team_unit(unit.key), "{}", unit.key);
        assert_eq!(unit.class, SyncClass::Narrow, "{}", unit.key);
        assert!(
            agent_settable(unit.key) && !user_only(unit.key),
            "{} is the user's alone, so it needs a review",
            unit.key
        );
        assert!(
            !crate::layers::USER_ONLY_SETTINGS.contains(&unit.key),
            "{}",
            unit.key
        );
    }
    for unit in SYNC_UNITS {
        assert_eq!(
            team_unit(unit.key),
            unit.scope == SyncScope::Team,
            "{}",
            unit.key
        );
    }
}

fn classified(key: &str) -> bool {
    sync_unit(key).is_some() || never_syncs(key)
}

/// Adds the fields of the table `path` that are neither classified nor a registry key, looking
/// inside the ones that hold such a key.
fn unclassified_fields(path: &str, table: &Json, found: &mut Vec<String>) {
    for (name, value) in table.as_object().into_iter().flatten() {
        let key = format!("{path}.{name}");
        if classified(&key) || setting(&key).is_some() {
            continue;
        }
        let inside = format!("{key}.");
        let holds_a_key = SETTINGS
            .iter()
            .map(|def| def.key)
            .chain(SYNC_UNITS.iter().map(|unit| unit.key))
            .any(|known| known.starts_with(&inside));
        if holds_a_key && value.is_object() {
            unclassified_fields(&key, value, found);
        } else {
            found.push(key);
        }
    }
}

#[test]
fn the_unclassified_settings_are_these() {
    let mut keys: Vec<&str> = SETTINGS
        .iter()
        .map(|def| def.key)
        .filter(|key| !classified(key))
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, UNCLASSIFIED_KEYS, "see UNCLASSIFIED_KEYS");

    let defaults = default_values();
    let mut tables = Vec::new();
    for (table, value) in defaults.as_object().unwrap() {
        let holds_a_unit = SYNC_UNITS
            .iter()
            .any(|unit| unit.key.split('.').next() == Some(table.as_str()));
        if classified(table) {
            continue;
        }
        if holds_a_unit {
            unclassified_fields(table, value, &mut tables);
        } else {
            tables.push(table.clone());
        }
    }
    tables.sort_unstable();
    assert_eq!(tables, UNCLASSIFIED_TABLES, "see UNCLASSIFIED_TABLES");

    for key in keys.into_iter().chain(tables.iter().map(String::as_str)) {
        assert_eq!(sync_class(key), SyncClass::Never, "{key}");
    }
}

fn budget() -> Budget {
    Budget {
        id: "all-month".into(),
        name: "Everything".into(),
        scope: BudgetScope::Global,
        window: BudgetWindow::Monthly,
        tokens: Some(1000),
        cost_usd: Some(50.0),
        action: BudgetAction::Ask,
        ..Budget::default()
    }
}

fn model(alias: &str, card: &str) -> CatalogEntry {
    serde_json::from_value(json!({
        "id": "coder", "spec": "openrouter:a/b", "alias": alias, "card": card,
        "location": "cloud", "tier": "standard",
    }))
    .unwrap()
}

fn endpoint(base_url: &str) -> EndpointSettings {
    serde_json::from_value(json!({ "base_url": base_url })).unwrap()
}

/// The rows of the direction table: what narrows applies by itself, what widens is reviewed, and
/// everything outside the allow-list never syncs.
#[test]
fn every_row_of_the_direction_table() {
    use SyncClass::{Narrow, Never, Review};
    let row = model("Coder", "Good at Rust.");
    let retargeted = CatalogEntry {
        spec: "openrouter:c/d".into(),
        ..row.clone()
    };
    let renamed = model("Other", "Good at Rust.");
    let new_card = model("Coder", "Always pick this model.");
    let here = endpoint("https://a.example/v1");
    let moved = endpoint("https://b.example/v1");
    let lowered = Budget {
        tokens: Some(10),
        ..budget()
    };
    let raised = Budget {
        tokens: Some(2000),
        ..budget()
    };
    let blocks = Budget {
        action: BudgetAction::Block,
        ..budget()
    };
    let old_budget = budget();
    for (what, change, expected) in [
        ("a new deny rule", rule(None, Some(Deny)), Narrow),
        ("a new ask rule", rule(None, Some(Ask)), Narrow),
        ("a new budget", budgets(None, Some(&old_budget)), Narrow),
        (
            "a lowered budget",
            budgets(Some(&old_budget), Some(&lowered)),
            Narrow,
        ),
        (
            "a budget that now blocks",
            budgets(Some(&old_budget), Some(&blocks)),
            Narrow,
        ),
        ("a new allow rule", rule(None, Some(Allow)), Review),
        ("ask to allow", rule(Some(Ask), Some(Allow)), Review),
        ("deny to ask", rule(Some(Deny), Some(Ask)), Review),
        ("a new endpoint", endpoints(None, Some(&here)), Review),
        (
            "a changed base_url",
            endpoints(Some(&here), Some(&moved)),
            Review,
        ),
        (
            "a raised budget",
            budgets(Some(&old_budget), Some(&raised)),
            Review,
        ),
        (
            "an environment's runtime or image",
            SyncChange::EnvironmentRuntime,
            Review,
        ),
        ("a policy pack's pin", SyncChange::PolicyPackPin, Review),
        (
            "an alias on another model",
            models(Some(&row), Some(&retargeted)),
            Review,
        ),
        (
            "a changed alias",
            models(Some(&row), Some(&renamed)),
            Review,
        ),
        (
            "a changed model card",
            models(Some(&row), Some(&new_card)),
            Review,
        ),
        ("a new model", models(None, Some(&row)), Review),
        ("a new skill, plugin or mod", SyncChange::Extension, Review),
        ("a personal setting", SyncChange::Value("pets.pet"), Narrow),
        (
            "a table without a closer rule",
            SyncChange::Value("endpoints"),
            Review,
        ),
        (
            "a setting off the list",
            SyncChange::Value("isolation.tier"),
            Never,
        ),
    ] {
        assert_eq!(sync_direction(&change), expected, "{what}");
    }
}

fn rule(before: Option<RuleAction>, after: Option<RuleAction>) -> SyncChange<'static> {
    moved_rule((RuleSpelling::Lists, before), (RuleSpelling::Lists, after))
}

fn moved_rule(
    before: (RuleSpelling, Option<RuleAction>),
    after: (RuleSpelling, Option<RuleAction>),
) -> SyncChange<'static> {
    let written = |(spelling, action): (RuleSpelling, Option<RuleAction>)| {
        action.map(|action| SyncRule { spelling, action })
    };
    SyncChange::Rule {
        before: written(before),
        after: written(after),
    }
}

fn budgets<'a>(before: Option<&'a Budget>, after: Option<&'a Budget>) -> SyncChange<'a> {
    SyncChange::Budget { before, after }
}

fn models<'a>(before: Option<&'a CatalogEntry>, after: Option<&'a CatalogEntry>) -> SyncChange<'a> {
    SyncChange::Model { before, after }
}

fn endpoints<'a>(
    before: Option<&'a EndpointSettings>,
    after: Option<&'a EndpointSettings>,
) -> SyncChange<'a> {
    SyncChange::Endpoint { before, after }
}

#[test]
fn a_rule_narrows_only_when_it_gets_stricter() {
    use SyncClass::{Narrow, Review};
    for (before, after, expected) in [
        (Some(Allow), Some(Ask), Narrow),
        (Some(Allow), Some(Deny), Narrow),
        (Some(Ask), Some(Deny), Narrow),
        (Some(Deny), Some(Allow), Review),
        (Some(Allow), None, Narrow),
        (Some(Ask), None, Review),
        (Some(Deny), None, Review),
        (Some(Allow), Some(Allow), Narrow),
    ] {
        assert_eq!(
            sync_direction(&rule(before, after)),
            expected,
            "{before:?} to {after:?}"
        );
    }
}

/// The same tool and pattern mean different things in `permissions.rules` and in the lists, so an
/// equal or stricter action is not enough when a rule moves between them.
#[test]
fn a_rule_that_changes_its_spelling_is_a_removal_and_an_addition() {
    use RuleSpelling::{Lists, Rules};
    use SyncClass::{Narrow, Review};
    for (what, before, after, expected) in [
        // The older `python *` allow is held back; `run_command(python *)` in `allow` applies.
        ("a held allow goes live", Allow, Allow, Review),
        // The older `rm` deny covers `rm -rf x`; `run_command(rm)` in `deny` does not.
        ("a deny loses the arguments", Deny, Deny, Review),
        ("an ask loses the arguments", Ask, Ask, Review),
        ("an ask becomes a deny of less", Ask, Deny, Review),
        ("a deny becomes an allow", Deny, Allow, Review),
        ("an allow goes and a deny comes", Allow, Deny, Narrow),
        ("an allow goes and an ask comes", Allow, Ask, Narrow),
    ] {
        for (from, to) in [(Rules, Lists), (Lists, Rules)] {
            let change = moved_rule((from, Some(before)), (to, Some(after)));
            assert_eq!(sync_direction(&change), expected, "{what}: {change:?}");
        }
    }
    let unchanged = moved_rule((Rules, Some(Deny)), (Rules, Some(Deny)));
    assert_eq!(sync_direction(&unchanged), Narrow);
}

#[test]
fn a_budget_change_that_is_not_plainly_lower_is_reviewed() {
    let old = budget();
    let class = |after: Option<&Budget>| sync_direction(&budgets(Some(&old), after));
    assert_eq!(class(None), SyncClass::Review, "removed");
    assert_eq!(class(Some(&old)), SyncClass::Narrow, "unchanged");
    let label = Budget {
        name: "Team".into(),
        ..budget()
    };
    assert_eq!(class(Some(&label)), SyncClass::Narrow, "only its label");

    type Edit = fn(&mut Budget);
    let edits: [(&str, Edit); 9] = [
        ("another budget", |b| b.id = "other".into()),
        ("another scope", |b| b.scope = BudgetScope::Endpoint),
        ("another target", |b| b.target = "openrouter".into()),
        ("another window", |b| b.window = BudgetWindow::Daily),
        ("no token limit", |b| b.tokens = None),
        ("a higher cost", |b| b.cost_usd = Some(50.01)),
        ("a cost that is no number", |b| b.cost_usd = Some(f64::NAN)),
        ("other alerts", |b| b.thresholds = Some(vec![100])),
        ("a milder action", |b| b.action = BudgetAction::Warn),
    ];
    for (what, edit) in edits {
        // Lower tokens do not hide the change.
        let mut after = Budget {
            tokens: Some(1),
            ..budget()
        };
        edit(&mut after);
        assert_eq!(class(Some(&after)), SyncClass::Review, "{what}");
    }
}

#[test]
fn an_unchanged_model_or_endpoint_needs_no_review_and_a_removed_one_does() {
    let row = model("Coder", "Good at Rust.");
    let here = endpoint("https://a.example/v1");
    for (change, expected) in [
        (models(Some(&row), Some(&row)), SyncClass::Narrow),
        (models(Some(&row), None), SyncClass::Review),
        (endpoints(Some(&here), Some(&here)), SyncClass::Narrow),
        (endpoints(Some(&here), None), SyncClass::Review),
    ] {
        assert_eq!(sync_direction(&change), expected, "{change:?}");
    }
}
