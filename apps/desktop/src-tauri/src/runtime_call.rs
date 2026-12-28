//! The calls the daemon answers only to a process of the user's own on its local socket (not an
//! agent's shell, a mod, a phone, or anything over TCP) go through the app's own connection to
//! the daemon on that socket, not through the webview's own:
//!
//! - the Local models panel's downloads, its choice of `llama-server` and a package manager's
//!   upgrade of the user's own (`runtime.install`, `runtime.update`, `runtime.set_server`,
//!   `runtime.update_external`); the panel shows what will be downloaded (source, size and
//!   SHA-256 digests) before it calls;
//! - Connectors' and first run's reference packs (`lookup.install`, `lookup.remove`), pressed by
//!   the user;
//! - Settings → Web and browser's local search (`local_search.install`, `local_search.update`,
//!   `local_search.use`, `local_search.remove`); the card shows what will be downloaded and sends
//!   the commit it showed;
//! - the model dialog's save of a local model's `extra_args` (`models.set_config`), a command-line
//!   tail the daemon starts a model server with;
//! - Settings → API (`api.set`, `api.token`), which turns the OpenAI-compatible API on, chooses
//!   where it listens and which hosted models it serves, and shows or rotates its token;
//! - the Connectors window's changes (`mcp.save`, `mcp.install`, `mcp.set_enabled`, `mcp.remove`,
//!   `mcp.test`, `mcp.login`, `mcp.logout`): a connector is a command the daemon runs or a URL it
//!   sends a keychain secret to;
//! - the Imperium Cloud model picker's add of a catalogue model to the model table
//!   (`cloud.add_model`): a paid model is reached only through a row the user made;
//! - the Connectors window's Agents tab saves and deletes (`agent_files.save`, `agent_files.delete`): an agent
//!   file shapes what a subagent is told and may use;
//! - a plugin's secrets (`plugins.set_secret`, `plugins.delete_secret`);
//! - the Mods install dialog's install (`mods.install`), whose approval counts as given at a
//!   prompt and whose trust raises the operating system's own confirmation in the daemon;
//! - every answer or change that approves, escalates or widens what agents may do: allowing a
//!   permission request (`session.respond`), answering an agent's questions (`session.answer`),
//!   approving a request (`approvals.respond`), a session's permission mode (`session.control`
//!   `set_permission_mode`), a session in an environment whose own permissions allow more
//!   (`session.create`), the permission rules (`permissions.set`, `permissions.add_rule`,
//!   `permissions.scoped_set`, `permissions.approve_block`), the
//!   budgets (`budgets.set`), undoing an agent's change (`config.undo`), an environment's rules
//!   and its persistent agents (`environments.create`, `update`, `agent_create`, `agent_update`);
//! - starting or steering a turn in a session that reaches further than a plain one (a persistent
//!   or agent-started session, or one in an environment whose own permissions allow more:
//!   `session.send`, `session.builtin`, `session.agent_resume`, `session.agent_ask`,
//!   `session.compare`, `session.merge`, `session.queue`, `session.request_update`), confirming a commit or a pull request the rules do not
//!   already allow (`session.review_commit`, `session.review_pull_request` with `confirmed`), and the
//!   triggers that run agents' work (`initiative.start`, `schedules.run`, `projects.message`, and the Schedules panel's
//!   `schedules.list`, `history`, `create`, `update`, `enable`, `delete`, `approve`, `stop` and
//!   `kill_switch`, so that what it makes and approves is the user's own),
//! - handing a session to another of the user's computers and back (the `handover.*` calls the
//!   user makes; never the calls between the two daemons);
//! - sharing a session (`session.bundle`), importing one (`session.import`) and forking an
//!   imported one (`session.branch`);
//! - moving a session to another project (`session.move`), whose folders and rules it then has;
//! - the file pane's reads (`files.roots`, `files.read`, `files.list`, and `files.locate` and
//!   `files.stat`, which also place the links of a transcript, and `files.baseline`, the earlier text shown before a guarded save), which the daemon answers only to
//!   the user's own process, never to the window's loopback connection. Saving (`files.write`) is
//!   not one of them;
//! - the model dialog's other saved model settings (its Local models page included)
//!   (`models.set_config`: hidden and switched-off models, a row's settings), and moving the
//!   working folders (`workspaces.move`);
//! - the model choices that write `models.default` or `models.folders`: `models.use`,
//!   `models.add_folder`, `models.remove_folder`, and `models.add_endpoint` (an endpoint's URL and
//!   key, and maybe the default), and deleting a downloaded model's files (`models.remove`);
//! - the Worktrees panel's calls, which list and write the user's own files (`worktrees.list`,
//!   `worktrees.remove`, `worktrees.merge`, `worktrees.sync`), and Settings → Worktrees' report
//!   of where worktrees go with its move of the deprecated folder setting into `[worktrees]`
//!   (`worktrees.location`, which rewrites the user's `config.toml`);
//! - what else the daemon keeps for the user (the webview's `GATED_METHODS`): an environment's
//!   folders, its deletion and its agents', plugins and marketplaces, downloading, testing,
//!   benchmarking and unloading models, an agent's review, attaching a plain path, archiving,
//!   rewinding files, rejecting a hunk, acknowledging a pull request's untrusted text, and
//!   checking a session's harness as that session finds it (`harnesses.check`, which only reads), and reading a harness's source or replaying a
//!   recorded turn from its tape (`harnesses.source`, `harnesses.replay`);
//! - `config.set` of every setting that is not one an agent may set ([`AGENT_SETTABLE`]): the
//!   phone, API, terminal and runtime settings, the ones that widen what agents may do, where
//!   files are kept, which model runs, and any setting added later, and of no other key.
//!
//! Only the main window and the detached panels may call this command, and only for those.

use std::time::Duration;

use imperium_client::Client;
use serde_json::Value;
use tauri::{AppHandle, Runtime, WebviewWindow};

use crate::plugin_approval::{Guard, connect, local_endpoint, own_window};

/// The daemon methods this command makes (and `config.set`, for [`user_only_setting`] keys).
const METHODS: [&str; 191] = [
    "workflows.stop",
    "environments.agent_activity",
    "notices.mark_read",
    "phone.devices",
    "workflows.run",
    "remote.enable",
    "remote.disable",
    "remote.status",
    "browser.sites_revoke",
    "signing.pins",
    "signing.pin",
    "phone.revoke",
    "handover.preview",
    "handover.start",
    "handover.status",
    "handover.bring_back",
    "handover.close",
    "handover.branch_here",
    "handover.decide",
    "voice.consent_grant",
    "runtime.whisper_install",
    "runtime.whisper_update",
    "runtime.vllm_setup",
    "runtime.vllm_remove",
    "packs.check",
    "packs.accept",
    "packs.reject",
    "voice.consent_revoke",
    "config.export",
    "config.import",
    "config.proposals",
    "config.accept",
    "config.decline",
    "team.join",
    "team.pull",
    "team.leave",
    "team.status",
    "team.ignore",
    "team.bind",
    "team.push",
    "runtime.install",
    "runtime.update",
    "runtime.set_server",
    "runtime.update_external",
    "local_search.install",
    "local_search.update",
    "local_search.use",
    "local_search.remove",
    "lookup.install",
    "lookup.remove",
    "cas.setup",
    "cas.remove",
    "models.set_config",
    "api.set",
    "api.token",
    "mcp.list",
    "mcp.save",
    "mcp.install",
    "mcp.set_enabled",
    "mcp.remove",
    "mcp.test",
    "mcp.login",
    "mcp.logout",
    "agent_files.save",
    "agent_files.delete",
    "plugins.set_secret",
    "plugins.delete_secret",
    "mods.install",
    "approvals.respond",
    "session.respond",
    "session.answer",
    "session.plan_review_respond",
    "session.create",
    "session.control",
    "permissions.set",
    "permissions.scoped_set",
    "permissions.approve_block",
    "permissions.add_rule",
    "budgets.set",
    "config.undo",
    "environments.create",
    "environments.update",
    "environments.agent_create",
    "environments.agent_update",
    "daemon.autostart_set",
    "environments.agent_pause",
    "environments.agent_resume",
    "environments.agent_restart",
    "environments.agent_fresh_conversation",
    "environments.agent_notes",
    "environments.agent_note_write",
    "environments.agent_notes_clear",
    "environments.agent_note_decide",
    "session.bundle",
    "session.import",
    "session.branch",
    "session.send",
    "session.builtin",
    "session.agent_resume",
    "session.agent_ask",
    "session.compare",
    "session.merge",
    "session.move",
    "session.queue",
    "session.request_update",
    "session.review_commit",
    "session.review_pull_request",
    "initiative.start",
    "schedules.run",
    "schedules.list",
    "schedules.history",
    "schedules.create",
    "schedules.update",
    "schedules.enable",
    "schedules.delete",
    "schedules.approve",
    "schedules.stop",
    "schedules.kill_switch",
    "projects.message",
    "cloud.add_model",
    "cloud.sign_in_start",
    "cloud.sign_in_poll",
    "cloud.sign_out",
    "cloud.set_limits",
    "cloud.open_top_up",
    "files.roots",
    "files.read",
    "files.list",
    "files.locate",
    "files.stat",
    "files.baseline",
    "workspaces.move",
    "models.use",
    "models.add_folder",
    "models.remove_folder",
    "models.add_endpoint",
    "models.remove",
    "models.install_house",
    "worktrees.list",
    "worktrees.remove",
    "worktrees.merge",
    "worktrees.sync",
    "worktrees.location",
    "environments.add_folder",
    "environments.remove_folder",
    "environments.delete",
    "environments.delete_preview",
    "environments.agent_delete",
    "plugins.set_enabled",
    "plugins.update",
    "plugins.uninstall",
    "plugins.marketplace_add",
    "plugins.marketplace_remove",
    "models.download",
    "models.test",
    "models.bench",
    "models.check",
    "models.tune",
    "models.tune_cancel",
    "models.unload",
    "initiative.review",
    "session.attach",
    "session.rewind",
    "session.review_hunk",
    "pull_requests.set_monitor",
    "harnesses.check",
    "harnesses.source",
    "harnesses.replay",
    "scope.list",
    "scope.read",
    "scope.pin",
    "scope.unpin",
    "harnesses.candidates",
    "harnesses.evidence",
    "harnesses.evaluate",
    "harnesses.promotions",
    "harnesses.revert",
    "harnesses.range_revoke",
    "pool.pair_begin",
    "pool.pair_accept",
    "pool.peers",
    "pool.status",
    "pool.audit",
    "pool.dispatch_preview",
    "pool.dispatch_decide",
    "pool.revoke",
    "pool.worker.enable",
    "pool.worker.pause",
    "pool.worker.status",
    "pool.relay.set",
    "pool.relay.status",
];
/// How long the daemon may take to answer (it starts the work and answers at once).
const LIMIT: Duration = Duration::from_secs(60);
/// How long a confirmed commit, a push and `gh pr create`, or moving the working folders may
/// take: the daemon answers when they are done. A mod install, which fetches the source and can
/// wait on the operating system's prompt, gets the same, as do adding a marketplace and updating
/// a plugin (both fetch), a model test (it loads the model) and a file rewind.
const REVIEW_LIMIT: Duration = Duration::from_secs(600);
/// An approved speech runtime or model download answers when it is done: hundreds of MB.
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(6 * 3600);

/// How long `method` with `params` may take to answer. Moving the working folders
/// (`workspaces.move`, or `config.set` of `workspaces.root`) answers when the files are moved.
fn limit(method: &str, params: &Value) -> Duration {
    let moves_folders = method == "workspaces.move"
        || (method == "config.set"
            && params.get("key").and_then(Value::as_str) == Some("workspaces.root"));
    let downloads = matches!(method, "runtime.whisper_install" | "runtime.whisper_update")
        && params.get("approved").and_then(Value::as_bool) == Some(true);
    if downloads {
        DOWNLOAD_LIMIT
    } else if moves_folders
        || matches!(
            method,
            "session.review_commit"
                | "session.review_pull_request"
                | "session.rewind"
                | "handover.preview"
                | "handover.start"
                | "handover.bring_back"
                | "handover.close"
                | "mods.install"
                | "lookup.install"
                | "plugins.marketplace_add"
                | "plugins.update"
                | "models.test"
                | "models.check"
                | "packs.check"
                | "runtime.vllm_remove"
        )
    {
        REVIEW_LIMIT
    } else {
        LIMIT
    }
}

/// The settings an agent may change, and no other (imperium-policy `settings.rs`
/// `AGENT_SETTABLE`, mirrored here and in the webview's `userOnlySettings.ts`; a test below keeps
/// the three the same).
const AGENT_SETTABLE: &[&str] = &[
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

/// Whether `key` is a setting the daemon lets only the user change: every key not named in
/// [`AGENT_SETTABLE`], matched exactly, so a new setting is the user's until it is listed (the
/// daemon's own rule, `imperium_policy::settings::user_only`).
fn user_only_setting(key: &str) -> bool {
    !AGENT_SETTABLE.contains(&key)
}

/// Whether `method` with `params` is a call this command may make.
fn allowed(method: &str, params: &Value) -> bool {
    if method == "config.set" {
        return params
            .get("key")
            .and_then(Value::as_str)
            .is_some_and(user_only_setting)
            && params.is_object();
    }
    if method == "workflows.run" {
        return resumes_a_run(params);
    }
    METHODS.contains(&method)
}

/// Whether `params` only resume a stopped workflow run. Starting a run (with a permission
/// envelope, hosted models or a caller key) is not this command's.
fn resumes_a_run(params: &Value) -> bool {
    params.as_object().is_some_and(|fields| {
        fields.get("resume").is_some_and(Value::is_string)
            && fields
                .keys()
                .all(|key| key == "workflow" || key == "resume")
    })
}

#[tauri::command]
pub async fn runtime_user_call<R: Runtime>(
    window: WebviewWindow<R>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    method: String,
    params: Value,
    daemon: String,
) -> Result<Value, String> {
    if let Some(refused) = window_and_environment(
        window.label(),
        &guard,
        "these calls are made only from the app's own windows",
    )? {
        return Err(format!("{refused}. Nothing was sent."));
    }
    if !allowed(&method, &params) {
        return Err(format!("{method} is not a call the app makes this way"));
    }
    // The app's own connection is to the daemon on this computer's local socket; the webview
    // names the one it is attached to (its per-launch token), which may be another (a URL and
    // token typed in). A call meant for another daemon is refused, never made here: an approval
    // by number would answer an unrelated request.
    attached_daemon_is_local(&window, &daemon)?;
    if matches!(
        method.as_str(),
        "cloud.sign_in_start" | "cloud.sign_in_poll"
    ) {
        return sign_in_call(app.package_info().version.to_string(), &method, params).await;
    }
    let mut client = connect(app.package_info().version.to_string()).await?;
    let limit = limit(&method, &params);
    call_within(&mut client, &method, params, limit).await
}

/// One untyped call of `method` on `client`, waiting at most `limit` for the answer.
async fn call_within(
    client: &mut Client,
    method: &str,
    params: Value,
    limit: Duration,
) -> Result<Value, String> {
    match tokio::time::timeout(limit, client.call_value(method, params)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(format!("{method} did not answer in time")),
    }
}

/// The daemon answers a sign-in only on the connection that started it, and declines it when
/// that connection closes, so this one is kept from `cloud.sign_in_start` until the sign-in ends.
static SIGN_IN: tokio::sync::Mutex<Option<Client>> = tokio::sync::Mutex::const_new(None);

/// Makes `cloud.sign_in_start` or `cloud.sign_in_poll` on the sign-in's own connection. Starting
/// drops an earlier one, which the daemon declines.
async fn sign_in_call(version: String, method: &str, params: Value) -> Result<Value, String> {
    let mut held = SIGN_IN.lock().await;
    let starting = method == "cloud.sign_in_start";
    if starting {
        *held = None;
        *held = Some(connect(version).await?);
    }
    let Some(client) = held.as_mut() else {
        return Err("no sign-in is in progress: start again".into());
    };
    let result = call_within(client, method, params, LIMIT).await;
    if sign_in_over(starting, &result) {
        *held = None;
    }
    result
}

/// Whether the sign-in's connection has nothing left to do: a call failed, or a poll says it ended.
fn sign_in_over(starting: bool, result: &Result<Value, String>) -> bool {
    match result {
        Err(_) => true,
        Ok(value) => {
            !starting
                && matches!(
                    value.get("state").and_then(Value::as_str),
                    Some("signed_in" | "declined" | "failed")
                )
        }
    }
}

/// `Ok` when the daemon the webview is attached to (`daemon`, its per-launch token, which the
/// webview names on each call) is the one on this computer's local socket, the only one the app's
/// own connection reaches. Every own command that acts on the local daemon for the webview checks
/// it first (`runtime_user_call`, `session_erase`, `plugin_approve`, `auto_merge_enable`,
/// `browser_control`, `browser_act`, `browser_pane`, `mod_load_trusted`), so a session, plugin, pull request or
/// mod named for another daemon is never acted on here.
pub(crate) fn attached_daemon_is_local<R: Runtime>(
    window: &WebviewWindow<R>,
    daemon: &str,
) -> Result<(), String> {
    crate::remote_servers::refuse_local(window)?;
    let local = local_endpoint()?;
    attached_to_local(daemon, &local.token)
}

/// `Ok` when the daemon the webview names (`attached`, its per-launch token) is the one on this
/// computer's local socket (`local`); compared in constant time.
pub(crate) fn attached_to_local(attached: &str, local: &str) -> Result<(), String> {
    let same = attached.len() == local.len()
        && attached
            .bytes()
            .zip(local.bytes())
            .fold(0u8, |differ, (a, b)| differ | (a ^ b))
            == 0;
    if same && !attached.is_empty() {
        Ok(())
    } else {
        Err("this window is attached to another imperium-core than the one on this computer's              local socket, and the app makes these calls only to its own: nothing was sent.              Make the change on the computer that daemon runs on"
            .into())
    }
}

/// The window and environment checks an own command makes before anything is sent: `Err(denied)`
/// for a window that is not the app's own, `Ok(Some(why))` when the app's environment holds a
/// variable the daemon refuses in a peer. Each command reports that in its own way.
pub(crate) fn window_and_environment(
    window: &str,
    guard: &Guard,
    denied: &str,
) -> Result<Option<String>, String> {
    if !own_window(window) {
        return Err(denied.into());
    }
    Ok(guard.refused().map(|variable| {
        format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it"
        )
    }))
}

/// Why a session id that is not [`plain_id`] is refused.
pub(crate) const NOT_PLAIN_ID: &str = "the session id must be 1 to 256 characters of plain text";

/// Whether `session` is a plain-text session id: 1 to 256 characters, none a control character.
pub(crate) fn plain_id(session: &str) -> bool {
    !session.is_empty() && session.chars().count() <= 256 && !session.chars().any(char::is_control)
}

#[cfg(test)]
mod shared_check_tests {
    use super::*;

    #[test]
    fn a_window_that_is_not_the_apps_own_is_denied_with_the_commands_words() {
        let guard = Guard::from_names(["PATH"]);
        for window in ["main", "panel-browser"] {
            assert_eq!(window_and_environment(window, &guard, "no"), Ok(None));
        }
        for window in ["mod-frame", "panel-", "imperium-mod", ""] {
            assert_eq!(
                window_and_environment(window, &guard, "no"),
                Err("no".to_string()),
                "{window}"
            );
        }
    }

    #[test]
    fn a_refused_variable_is_named_and_the_window_is_checked_first() {
        let guard = Guard::from_names(["PATH", "LD_PRELOAD"]);
        assert_eq!(
            window_and_environment("main", &guard, "no"),
            Ok(Some(
                "LD_PRELOAD is set in this app's environment, which could change what the app \
                 loads: start Imperium without it"
                    .to_string()
            ))
        );
        assert_eq!(
            window_and_environment("mod-frame", &guard, "no"),
            Err("no".to_string())
        );
    }
}

#[cfg(test)]
mod workflow_tests {
    use super::*;

    #[test]
    fn a_run_is_stopped_and_resumed_but_not_started() {
        assert!(allowed(
            "workflows.stop",
            &serde_json::json!({"session_id": "s"})
        ));
        assert!(allowed(
            "environments.agent_activity",
            &serde_json::json!({})
        ));
        let resume = serde_json::json!({"workflow": "w", "resume": "s"});
        assert!(allowed("workflows.run", &resume));
        for params in [
            serde_json::json!({"workflow": "w"}),
            serde_json::json!({"workflow": "w", "resume": null}),
            serde_json::json!({"workflow": "w", "resume": "s", "permission_envelope_ref": "e"}),
            serde_json::json!({"workflow": "w", "resume": "s", "hosted_strong": true}),
        ] {
            assert!(!allowed("workflows.run", &params), "{params}");
        }
    }
}

#[cfg(test)]
mod handover_tests {
    use super::*;

    #[test]
    fn only_the_users_hand_over_calls_are_made() {
        for method in ["handover.preview", "handover.start", "handover.bring_back"] {
            assert!(allowed(method, &Value::Null), "{method}");
        }
        for method in ["handover.put", "handover.activate", "handover.release"] {
            assert!(!allowed(method, &Value::Null), "{method}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The quoted words between `start` and the next `];` of `text`.
    fn listed(text: &str, start: &str) -> Vec<String> {
        let from = text.find(start).expect("the list") + start.len();
        let body = &text[from..from + text[from..].find("];").expect("its end")];
        body.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    }

    /// The settings an agent may set are the same list in the daemon (imperium-policy), here and
    /// in the webview, so all three send the same keys through the app's own connection.
    #[test]
    fn the_pool_calls_of_settings_are_made_and_no_other_pool_call() {
        for method in [
            "pool.pair_begin",
            "pool.peers",
            "pool.revoke",
            "pool.worker.enable",
            "pool.relay.set",
            "pool.relay.status",
        ] {
            assert!(allowed(method, &serde_json::json!({})), "{method}");
        }
        for method in [
            "pool.infer",
            "pool.session_start",
            "pool.snapshot_put",
            "pool.relay.connect",
        ] {
            assert!(!allowed(method, &serde_json::json!({})), "{method}");
        }
    }

    #[test]
    fn the_sign_in_connection_is_kept_until_the_sign_in_ends() {
        let poll = |state: &str| Ok(serde_json::json!({ "state": state }));
        assert!(!sign_in_over(
            true,
            &Ok(serde_json::json!({ "sign_in_id": "s" }))
        ));
        assert!(!sign_in_over(false, &poll("pending")));
        assert!(!sign_in_over(false, &poll("awaiting_confirmation")));
        assert!(sign_in_over(false, &poll("signed_in")));
        assert!(sign_in_over(false, &poll("declined")));
        assert!(sign_in_over(true, &Err("refused".into())));
    }

    #[test]
    fn the_agents_settings_are_listed_the_same_in_all_three_places() {
        let policy = listed(
            include_str!("../../../../crates/imperium-policy/src/settings.rs"),
            "pub const AGENT_SETTABLE: &[&str] = &[",
        );
        let webview = listed(
            include_str!("../../src/settings/userOnlySettings.ts"),
            "export const AGENT_SETTABLE: readonly string[] = [",
        );
        let here: Vec<String> = AGENT_SETTABLE.iter().map(|key| key.to_string()).collect();
        assert!(!policy.is_empty());
        assert_eq!(here, policy, "runtime_call.rs and imperium-policy");
        assert_eq!(webview, policy, "userOnlySettings.ts and imperium-policy");
    }

    /// Every method the webview sends as gated is one this command makes, and a slow one is
    /// given the time it needs.
    #[test]
    fn every_gated_method_the_app_calls_is_made() {
        let webview = include_str!("../../src/daemon/userCall.ts");
        let start = "export const GATED_METHODS = [";
        let from = webview.find(start).expect("the list") + start.len();
        let body = &webview[from..from + webview[from..].find(']').expect("its end")];
        let gated: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
        assert!(!gated.is_empty());
        for method in gated {
            // `workflows.run` is gated for resuming a run only: starting one is not this call.
            let params = if method == "workflows.run" {
                assert!(!allowed(method, &serde_json::json!({})), "{method}");
                serde_json::json!({"workflow": "w", "resume": "r"})
            } else {
                serde_json::json!({})
            };
            assert!(allowed(method, &params), "{method}");
        }
        for method in ["plugins.marketplace_add", "models.test", "session.rewind"] {
            assert_eq!(limit(method, &serde_json::json!({})), REVIEW_LIMIT);
        }
        for method in ["runtime.whisper_install", "runtime.whisper_update"] {
            let approved = serde_json::json!({"approved": true});
            assert_eq!(limit(method, &approved), DOWNLOAD_LIMIT);
            assert_eq!(limit(method, &serde_json::json!({})), LIMIT);
        }
    }

    /// The calls of protocol 0.132 that only the user makes are on the webview's gated list and
    /// made by this command, and a fetch or a removal is given the time it needs.
    #[test]
    fn the_vllm_and_pack_decisions_are_forwarded() {
        let webview = include_str!("../../src/daemon/userCall.ts");
        let start = "export const GATED_METHODS = [";
        let from = webview.find(start).expect("the list") + start.len();
        let body = &webview[from..from + webview[from..].find(']').expect("its end")];
        let gated: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
        for method in [
            "runtime.vllm_setup",
            "runtime.vllm_remove",
            "packs.check",
            "packs.accept",
            "packs.reject",
        ] {
            assert!(gated.contains(&method), "{method}");
            assert!(allowed(method, &serde_json::json!({})), "{method}");
        }
        for method in ["packs.check", "runtime.vllm_remove"] {
            assert_eq!(limit(method, &serde_json::json!({})), REVIEW_LIMIT);
        }
    }

    /// `config.set` goes through the app's connection for every key but the agents', and a key
    /// nobody listed is the user's.
    #[test]
    fn config_set_is_made_for_the_users_settings_only() {
        for key in [
            "permissions.mode",
            "workspaces.root",
            "models.default",
            "agents.max_steps",
            "something.new",
            "Pets.fidget",
        ] {
            assert!(
                allowed("config.set", &serde_json::json!({"key": key, "value": 1})),
                "{key}"
            );
        }
        for key in ["pets.fidget", "models.effort", "policy.personality"] {
            assert!(
                !allowed("config.set", &serde_json::json!({"key": key, "value": 1})),
                "{key}"
            );
        }
        assert!(allowed("models.set_config", &serde_json::json!({})));
        assert!(allowed("workspaces.move", &serde_json::json!({})));
        for method in [
            "models.use",
            "models.add_folder",
            "models.remove_folder",
            "models.add_endpoint",
            "models.remove",
            "models.install_house",
        ] {
            assert!(allowed(method, &serde_json::json!({})), "{method}");
        }
    }

    /// A call is made only when the window is attached to the local daemon: another daemon's
    /// token, or none, is refused before anything is sent.
    #[test]
    fn a_call_for_another_daemon_is_refused() {
        assert!(attached_to_local("abc123", "abc123").is_ok());
        for (attached, local) in [
            ("abc124", "abc123"),
            ("abc12", "abc123"),
            ("", ""),
            ("", "x"),
        ] {
            let refused = attached_to_local(attached, local).unwrap_err();
            assert!(refused.contains("nothing was sent"), "{attached} {local}");
        }
    }

    /// The app's other own commands that act on the local daemon for the webview make the same
    /// attached-daemon check before they connect: each takes `daemon` and refuses another one's.
    #[test]
    fn every_own_command_checks_the_attached_daemon() {
        for (file, text, commands) in [
            ("session_erase.rs", include_str!("session_erase.rs"), 1),
            ("plugin_approval.rs", include_str!("plugin_approval.rs"), 1),
            ("auto_merge.rs", include_str!("auto_merge.rs"), 1),
            ("phone_pair.rs", include_str!("phone_pair.rs"), 1),
            ("declassify.rs", include_str!("declassify.rs"), 1),
            ("mod_frames.rs", include_str!("mod_frames.rs"), 1),
            (
                "browser_takeover.rs",
                include_str!("browser_takeover.rs"),
                7,
            ),
            (
                "harness_approval.rs",
                include_str!("harness_approval.rs"),
                1,
            ),
        ] {
            assert_eq!(
                text.matches("attached_daemon_is_local(&window, &daemon)")
                    .count(),
                commands,
                "{file}"
            );
            assert_eq!(
                text.matches("    daemon: String,").count(),
                commands,
                "{file}"
            );
        }
    }

    /// Tauri's access control lets a page call a command only through a capability that names
    /// its window and, for anything but the app's own pages, its origin (`remote`). Every
    /// capability that grants this command names only the main window and the detached panels
    /// and no remote origin, so a page on the `imperium-mod:` protocol (a mod frame, which is
    /// also sandboxed to an opaque origin, without `allow-same-origin`) is refused; this test
    /// fails if a capability ever opens it to another window, a webview or an origin.
    #[test]
    fn a_mod_frame_cannot_reach_this_command() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut granting = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let capability: serde_json::Value = serde_json::from_str(&text).unwrap();
            let grants = capability["permissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|permission| permission.as_str() == Some("allow-runtime-user-call"));
            if !grants {
                continue;
            }
            granting += 1;
            let windows: Vec<&str> = capability["windows"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect();
            assert_eq!(windows, ["main", "panel-*"], "{}", path.display());
            assert!(capability.get("remote").is_none(), "{}", path.display());
            assert!(capability.get("webviews").is_none(), "{}", path.display());
            assert!(
                !text.contains(crate::mod_frames::SCHEME),
                "{}",
                path.display()
            );
        }
        assert_eq!(granting, 1);
        assert_eq!(crate::mod_frames::SCHEME, "imperium-mod");
        let frame = include_str!("../../src/mods/ModFrame.tsx");
        assert!(frame.contains(r#"sandbox="allow-scripts""#));
        assert!(!own_window("imperium-mod"));
    }

    #[test]
    fn only_the_user_only_calls_are_made() {
        for method in [
            "runtime.install",
            "runtime.update",
            "runtime.set_server",
            "local_search.install",
            "local_search.update",
            "local_search.use",
            "local_search.remove",
            "lookup.install",
            "lookup.remove",
            "api.set",
            "api.token",
            "mcp.save",
            "mcp.install",
            "mcp.test",
            "mcp.list",
            "mcp.login",
            "agent_files.save",
            "agent_files.delete",
            "plugins.set_secret",
            "runtime.update_external",
            "models.set_config",
            "session.respond",
            "approvals.respond",
            "schedules.list",
            "schedules.history",
            "schedules.create",
            "schedules.update",
            "schedules.enable",
            "schedules.delete",
            "schedules.approve",
            "schedules.stop",
            "schedules.kill_switch",
            "permissions.add_rule",
            "environments.agent_update",
            "environments.agent_pause",
            "environments.agent_resume",
            "environments.agent_restart",
            "environments.agent_fresh_conversation",
            "environments.agent_notes",
            "environments.agent_note_write",
            "environments.agent_notes_clear",
            "environments.agent_note_decide",
            "session.compare",
            "session.merge",
            "session.move",
            "session.queue",
            "session.request_update",
            "session.review_commit",
            "session.review_pull_request",
            "mods.install",
            "remote.status",
            "browser.sites_revoke",
            "signing.pins",
            "signing.pin",
            "files.roots",
            "files.read",
            "files.list",
            "files.locate",
            "files.stat",
            "worktrees.list",
            "worktrees.remove",
            "worktrees.merge",
            "worktrees.sync",
            "worktrees.location",
        ] {
            assert!(allowed(method, &serde_json::json!({})), "{method}");
        }
        for key in [
            "phone.bind",
            "api.openai_compatible.allow_lan",
            "terminal.shell",
            "runtime.llamacpp.custom_path",
            "mcp.trusted_projects",
            "permissions.mode",
            "isolation.tier",
            "extensions.plugin_dirs",
            "mcp.servers",
            "hooks",
            "web",
            "web.search",
            "web.local.engines",
            "browser.cookies",
            "models.local.enabled",
            "daemon.port",
            "voice.local.binary",
        ] {
            let params = serde_json::json!({"key": key, "value": null});
            assert!(allowed("config.set", &params), "{key}");
        }
        // A key an agent may set is not this command's; an unknown key (a lookalike such as
        // `terminals.x` included) counts as the user's, like the daemon's own rule, and the
        // daemon then refuses it as unknown.
        for key in ["terminals.x", "phonebook", "runtimes.x"] {
            let params = serde_json::json!({"key": key, "value": 1});
            assert!(allowed("config.set", &params), "{key}");
        }
        for params in [
            serde_json::json!({"key": "pets.fidget", "value": false}),
            serde_json::json!(["phone.bind", "0.0.0.0:1"]),
            serde_json::json!({}),
        ] {
            assert!(!allowed("config.set", &params), "{params}");
        }
        for method in [
            "runtime.status",
            "local_search.status",
            "lookup.packs",
            "config.set",
            "models.hf_search",
            "plugins.approve",
            "runtime.check_update",
            "mods.inspect",
            "mods.load_trusted",
            "files.write",
            "",
        ] {
            assert!(!allowed(method, &serde_json::json!({})), "{method}");
        }
    }
}
