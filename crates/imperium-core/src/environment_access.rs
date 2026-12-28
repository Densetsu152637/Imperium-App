//! Requests to widen an environment on behalf of a caller that may not widen access itself (the
//! MCP server): `environments.request_folder` adds a folder and `environments.request_memory`
//! writes an entry to the environment's `Memory.md`.
//!
//! Nothing is widened silently. A request is checked first (a folder the daemon never hands out,
//! or an entry `memory_remember` would refuse, ends it), then decided by the user's own
//! configuration: a deny rule refuses; an `allow` rule for the tool `environment_add_folder`
//! (named exactly, never a `*` rule) applies a folder, `memory.write.environment = auto` applies
//! an entry; everything else is queued as an approval the user answers in `approvals.list`, and
//! applied when they approve. The caller cannot answer it: `approvals.respond` is the user's.
//! Every change is logged with who asked and how it was decided.

mod folders;

use std::sync::Arc;
use std::time::Duration;

use imperium_api::{PermissionRule, RuleAction};
use imperium_config::WritePolicy;
use imperium_memory::Confidence;
use imperium_memory::environment::EnvironmentMemory;
use imperium_policy::permissions::{Target, evaluate};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    AccessStatus, EnvironmentAccessResult, EnvironmentFolderRequest, EnvironmentInfo,
    EnvironmentMemoryRequest,
};
use imperium_tools::runtime::{normalize_posix, wsl_path};
use tokio::sync::oneshot;

use crate::state::DaemonState;

/// The tool name a rule uses to allow, ask about or deny adding a folder; its pattern is a path.
pub(crate) const FOLDER_TOOL: &str = "environment_add_folder";
/// The `kind` of the approvals these requests queue.
const APPROVAL_KIND: &str = "environment_access";
/// Requests that may wait for the user at once; more are refused rather than queued.
const MAX_WAITING: usize = 16;
/// The longest a call waits for an answer.
const MAX_WAIT_S: u64 = 600;

type Outcome = Result<EnvironmentAccessResult, ErrorObject>;

fn refuse(message: impl std::fmt::Display) -> ErrorObject {
    ErrorObject::new(codes::FORBIDDEN, format!("permission denied: {message}"))
}

fn invalid(message: impl std::fmt::Display) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.to_string())
}

fn result(status: AccessStatus, detail: String, env: Option<EnvironmentInfo>) -> Outcome {
    Ok(EnvironmentAccessResult {
        status,
        detail,
        approval_id: None,
        environment: env,
    })
}

/// How the user's configuration decides a folder.
#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Deny(String),
    Allow,
    Ask,
}

/// What the rules say about adding `folder` (an absolute path, `/` separators): any matching
/// deny refuses, and only an allow rule that names [`FOLDER_TOOL`] itself lets it through.
fn folder_decision(global: &[PermissionRule], env: &[PermissionRule], folder: &str) -> Decision {
    let target = Target::Path {
        absolute: folder.to_string(),
        relative: None,
    };
    if evaluate(global, env, FOLDER_TOOL, &target) == Some(RuleAction::Deny) {
        return Decision::Deny("a deny rule covers this folder".into());
    }
    let named = |rules: &[PermissionRule]| -> Vec<PermissionRule> {
        rules
            .iter()
            .filter(|rule| rule.tool.trim() == FOLDER_TOOL)
            .cloned()
            .collect()
    };
    match evaluate(&named(global), &named(env), FOLDER_TOOL, &target) {
        Some(RuleAction::Allow) => Decision::Allow,
        _ => Decision::Ask,
    }
}

/// Why the permission rules or the safety floor refuse `path` as an environment's worktree
/// folder: a deny rule for [`FOLDER_TOOL`], or a protected folder. The daemon's own
/// `<data>/worktrees` folder is the one protected place a worktree may be.
pub(crate) fn worktree_refusal(
    state: &DaemonState,
    env: &EnvironmentInfo,
    path: &str,
) -> Option<String> {
    let permissions = state
        .permissions()
        .for_session(Some((&env.id, &env.permissions.rules)));
    if let Decision::Deny(why) = folder_decision(
        &permissions.global.get(),
        &permissions.environment.get(),
        &path.replace('\\', "/"),
    ) {
        return Some(why.to_string());
    }
    let own = crate::worktrees::normalised(&state.paths().data_dir().join("worktrees"));
    if crate::worktrees::within(
        &crate::worktrees::normalised(std::path::Path::new(path)),
        &own,
    ) {
        return None;
    }
    protected_folder_refusal(state, path)
}

/// `environments.request_folder`.
pub(crate) async fn request_folder(
    state: &Arc<DaemonState>,
    request: EnvironmentFolderRequest,
) -> Outcome {
    let env = state
        .environments()
        .get(&request.id)
        .ok_or_else(|| invalid(format!("no environment has the id {}", request.id)))?;
    let folder = checked_folder(state, &env, &request.folder)?;
    if env
        .folders
        .iter()
        .any(|known| folders::same_folder(known, &folder))
    {
        return result(
            AccessStatus::Unchanged,
            format!("{folder} is already a folder of {}", env.name),
            Some(env),
        );
    }
    let permissions = state
        .permissions()
        .for_session(Some((&env.id, &env.permissions.rules)));
    let shown = folder.replace('\\', "/");
    match folder_decision(
        &permissions.global.get(),
        &permissions.environment.get(),
        &shown,
    ) {
        Decision::Deny(why) => {
            tracing::warn!(environment = %env.id, %folder, "a folder request was refused: {why}");
            result(AccessStatus::Denied, format!("{folder}: {why}"), Some(env))
        }
        Decision::Allow => {
            apply_folder(state, &env.id, (&request.folder, &folder), "an allow rule")
        }
        Decision::Ask => {
            let summary = format!(
                "Add the folder {folder} to the environment {} ({}), requested over MCP. Agents \
                 started in it afterwards can read and write inside that folder.",
                env.name, env.id
            );
            let (id, wait) = (env.id.clone(), request.wait_s);
            let (given, approved) = (request.folder, folder);
            ask(state, summary, wait, move |state| {
                apply_folder(&state, &id, (&given, &approved), "the user's approval")
            })
            .await
        }
    }
}

/// The folder's resolved path when an environment on this machine may have it.
fn checked_folder(
    state: &DaemonState,
    env: &EnvironmentInfo,
    folder: &str,
) -> Result<String, ErrorObject> {
    if env.runtime.is_remote() {
        return Err(invalid(
            "this environment runs elsewhere (WSL, SSH or a container); add its folders in the app",
        ));
    }
    let given = std::path::Path::new(folder.trim());
    if !given.is_absolute() {
        return Err(invalid(format!("{folder} is not an absolute path")));
    }
    let resolved = given
        .canonicalize()
        .map_err(|error| invalid(format!("{folder}: {error}")))?;
    if !resolved.is_dir() {
        return Err(invalid(format!("{folder} is not a folder")));
    }
    let list = folders::protected(state);
    if let Some(reason) = folders::refusal(folder.trim(), &resolved, &list) {
        tracing::warn!(environment = %env.id, folder, "a folder request was refused: {reason}");
        return Err(refuse(reason));
    }
    shown_path(&resolved)
}

/// The folders no environment may be given (filesystem roots, the home folder and any folder
/// holding it, system folders, credential stores, the daemon's own data, the policy floor), as a
/// guard for the environment store ([`crate::environments::FolderGuard`]). Each folder is judged
/// as the caller wrote it and as it resolves; one that does not resolve on this machine (a
/// remote runtime's path) is judged as written. A path that names a folder of this machine's own
/// drive as WSL sees it is judged as that folder too, again as written and as it resolves (as far
/// as it exists); one that exists and cannot be resolved is refused. Built once per call: the list
/// reads the filesystem.
pub(crate) fn protected_folder_guard(
    state: &DaemonState,
) -> impl Fn(&str, &str) -> Option<String> + use<> {
    let list = folders::protected(state);
    move |given: &str, stored: &str| {
        let resolved = std::path::Path::new(stored)
            .canonicalize()
            .unwrap_or_else(|_| std::path::PathBuf::from(stored));
        folders::refusal(given.trim(), &resolved, &list)
            .or_else(|| folders::refusal(stored, &resolved, &list))
            .or_else(|| {
                // A WSL folder under `/mnt/<drive>` is a folder of this machine's own drive.
                let windows = windows_form(stored)?;
                match resolved_form(&windows) {
                    Some(resolved) => folders::refusal(&windows, &resolved, &list),
                    None => Some(format!(
                        "{stored} is refused: {windows} cannot be resolved, so where it leads is \
                         unknown"
                    )),
                }
            })
    }
}

/// The Windows spelling of a WSL path under `/mnt/<drive>` (`/mnt/c/Users/me` is
/// `C:/Users/me`; the drive alone is `C:/`), the inverse of the runtime's path mapping: a
/// remote runtime's folder never resolves here, so it would otherwise be judged only as
/// written and match no entry of the protected list. A path into a distribution's share
/// (`\\wsl$\<distro>\mnt\c\…`) counts as the path inside it. `None` for any other path.
fn windows_form(path: &str) -> Option<String> {
    let path = wsl_path(&folders::plain(path.trim())).replace('\\', "/");
    let path = normalize_posix(&path).unwrap_or(path);
    let rest = path.strip_prefix("/mnt/")?;
    let (drive, inside) = rest.split_once('/').unwrap_or((rest, ""));
    let mut letters = drive.chars();
    match (letters.next(), letters.next()) {
        (Some(letter), None) if letter.is_ascii_alphabetic() => Some(format!(
            "{}:/{}",
            letter.to_ascii_uppercase(),
            inside.trim_matches('/')
        )),
        _ => None,
    }
}

/// A [`windows_form`] path as it resolves on this machine; as written where there are no drives.
/// `None` when it exists but cannot be resolved.
fn resolved_form(windows: &str) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(windows);
    if path.is_absolute() {
        folders::resolve_existing(path)
    } else {
        Some(path.to_path_buf())
    }
}

/// `path`, a folder of a WSL runtime, with the part on this machine's own drive resolved, so the
/// store keeps the folder that was judged (as it does a local one) and not a link that may lead
/// elsewhere later. `None` when it is not on such a drive or resolves to no drive path.
pub(crate) fn resolved_wsl_folder(path: &str) -> Option<String> {
    let resolved = std::path::PathBuf::from(windows_form(path)?);
    if !resolved.is_absolute() {
        return None;
    }
    let shown = folders::plain(&folders::resolve_existing(&resolved)?.display().to_string());
    (shown.as_bytes().get(1) == Some(&b':')).then(|| wsl_path(&shown))
}

/// Why `folder`, named by a caller that is not the user (a session's `project_dir`), may not
/// be used as an environment's folder: `None` when it may. A folder that does not exist is left
/// to the caller's own existence check.
pub(crate) fn protected_folder_refusal(state: &DaemonState, folder: &str) -> Option<String> {
    let guard = protected_folder_guard(state);
    guard(folder, folder.trim())
}

/// A resolved path as shown to the user and compared: without the verbatim prefix (a UNC
/// share becomes `\\server\share`), and refused when that leaves anything but an absolute path.
fn shown_path(resolved: &std::path::Path) -> Result<String, ErrorObject> {
    let shown = folders::plain(&resolved.display().to_string());
    if std::path::Path::new(&shown).is_absolute() {
        Ok(shown)
    } else {
        Err(invalid(format!(
            "{shown} does not resolve to an absolute path"
        )))
    }
}

/// Adds `approved` (the path resolved when the request was made, and the one the user was
/// shown) after every check again, since the answer may come long after the request: `given`,
/// the caller's own spelling, must still resolve to exactly `approved` (a link may have been
/// retargeted), the protected list and the deny rules are applied again, and only `approved`
/// is added.
fn apply_folder(
    state: &Arc<DaemonState>,
    id: &str,
    (given, approved): (&str, &str),
    by: &str,
) -> Outcome {
    let env = state
        .environments()
        .get(id)
        .ok_or_else(|| invalid("the environment no longer exists"))?;
    let now = checked_folder(state, &env, given)?;
    if !folders::same_folder(&now, approved) {
        tracing::warn!(environment = %id, %approved, %now, "a folder moved while its request waited");
        return Err(refuse(format!(
            "{given} resolved to {approved} when it was requested and to {now} now; nothing was \
             added, so request it again"
        )));
    }
    let permissions = state
        .permissions()
        .for_session(Some((&env.id, &env.permissions.rules)));
    let shown = approved.replace('\\', "/");
    if let Decision::Deny(why) = folder_decision(
        &permissions.global.get(),
        &permissions.environment.get(),
        &shown,
    ) {
        tracing::warn!(environment = %id, %approved, "a folder request was refused: {why}");
        return result(
            AccessStatus::Denied,
            format!("{approved}: {why}"),
            Some(env),
        );
    }
    let (env, stored, added) = state
        .environments()
        .add_folder_stored(id, approved, Some(&protected_folder_guard(state)))
        .map_err(|error| match error {
            crate::environments::EnvironmentError::Refused(reason) => refuse(reason),
            other => invalid(other),
        })?;
    // The store resolves the path once more: what this call kept must be what the user approved.
    if !folders::same_folder(&stored, approved) {
        if rolls_back(added) {
            if let Err(error) = state.environments().remove_folder(id, &stored) {
                tracing::warn!(environment = %id, folder = %stored, "the stray folder could not be removed: {error}");
            }
            state.announce_environments();
        }
        tracing::warn!(environment = %id, %approved, %stored, added, "the store resolved another folder than the approved one");
        return Err(refuse(format!(
            "{approved} became {stored} when it was stored; nothing was added, so request it again"
        )));
    }
    state.sync_environment_agent(id);
    state.announce_environments();
    tracing::info!(environment = %id, folder = %approved, by, "a folder was added to an environment over MCP");
    result(
        AccessStatus::Applied,
        format!("{approved} was added to {} by {by}", env.name),
        Some(env),
    )
}

/// Whether a mismatched folder is taken out again: only one this call added. A folder the
/// environment already had was the user's, and stays.
fn rolls_back(added: bool) -> bool {
    added
}

/// `environments.request_memory`.
pub(crate) async fn request_memory(
    state: &Arc<DaemonState>,
    request: EnvironmentMemoryRequest,
) -> Outcome {
    let env = state
        .environments()
        .get(&request.id)
        .ok_or_else(|| invalid(format!("no environment has the id {}", request.id)))?;
    let settings = state.settings();
    if !settings.memory.enabled {
        return Err(refuse("memory is turned off (memory.enabled)"));
    }
    let policy = settings.memory.write.environment;
    if policy == WritePolicy::Off {
        return Err(refuse(
            "writing environment memory is off (memory.write.environment = off)",
        ));
    }
    let memory = memory_of(state, &env.id)?;
    memory
        .check_fits(
            &request.name,
            &request.description,
            &request.kind,
            &request.body,
        )
        .map_err(invalid)?;
    if policy == WritePolicy::Auto {
        return write_memory(
            state,
            &env.id,
            &request,
            Confidence::Inferred,
            "memory.write.environment = auto",
        );
    }
    let summary = format!(
        "Write the memory entry {} to the environment {} ({})'s Memory.md, requested over MCP. \
         Every later session in that environment reads it. Type {}. {}\n\n{}",
        request.name, env.name, env.id, request.kind, request.description, request.body
    );
    let (id, wait) = (env.id.clone(), request.wait_s);
    ask(state, summary, wait, move |state| {
        write_memory(
            &state,
            &id,
            &request,
            Confidence::Confirmed,
            "the user's approval",
        )
    })
    .await
}

fn memory_of(state: &DaemonState, environment: &str) -> Result<EnvironmentMemory, ErrorObject> {
    if !crate::workspaces::safe_id(environment) {
        return Err(invalid("this environment has no Memory.md"));
    }
    crate::workspaces::memory_file(&state.workspaces_root(), environment)
        .map(EnvironmentMemory::new)
        .ok_or_else(|| invalid("this environment has no Memory.md"))
}

fn write_memory(
    state: &Arc<DaemonState>,
    id: &str,
    request: &EnvironmentMemoryRequest,
    confidence: Confidence,
    by: &str,
) -> Outcome {
    let env = state.environments().get(id);
    let replaced = memory_of(state, id)?
        .remember_as(
            &request.name,
            &request.description,
            &request.kind,
            &request.body,
            confidence,
        )
        .map_err(invalid)?;
    tracing::info!(environment = %id, entry = %request.name, replaced, by, "an environment memory entry was written over MCP");
    let verb = if replaced { "replaced" } else { "added" };
    result(
        AccessStatus::Applied,
        format!("the entry {} was {verb} in Memory.md by {by}", request.name),
        env,
    )
}

/// Queues `summary` for the user and applies `apply` when they approve, even after this call
/// has stopped waiting. Replies with the outcome when the answer comes within `wait_s`, else
/// `pending` with the approval's id.
async fn ask(
    state: &Arc<DaemonState>,
    summary: String,
    wait_s: Option<u64>,
    apply: impl FnOnce(Arc<DaemonState>) -> Outcome + Send + 'static,
) -> Outcome {
    let waiting = state
        .approvals()
        .list()
        .iter()
        .filter(|approval| approval.kind == APPROVAL_KIND)
        .count();
    if waiting >= MAX_WAITING {
        return Err(refuse(format!(
            "{waiting} requests are already waiting for the user to answer; they must answer or \
             clear some first"
        )));
    }
    let (approval, answer) = state
        .approvals()
        .request_with_id(state, APPROVAL_KIND, summary);
    let (done, outcome) = oneshot::channel();
    let daemon = Arc::clone(state);
    tokio::spawn(async move {
        let reply = if answer.await.unwrap_or(false) {
            apply(daemon)
        } else {
            result(
                AccessStatus::Denied,
                "the user declined the request".into(),
                None,
            )
        };
        let _ = done.send(reply);
    });
    let wait = Duration::from_secs(wait_s.unwrap_or(0).min(MAX_WAIT_S));
    match tokio::time::timeout(wait, outcome).await {
        Ok(Ok(reply)) => reply,
        _ => Ok(EnvironmentAccessResult {
            status: AccessStatus::Pending,
            detail: format!(
                "waiting for the user to approve request {approval} in Imperium; it is applied \
                 when they do, and list_environments shows it then"
            ),
            approval_id: Some(approval),
            environment: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mismatch_removes_only_what_the_call_added() {
        assert!(rolls_back(true));
        assert!(
            !rolls_back(false),
            "an entry the environment already had stays"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_unc_share_is_shown_as_an_absolute_unc_path() {
        let shown = shown_path(std::path::Path::new(r"\\?\UNC\srv\share\d")).unwrap();
        assert_eq!(shown, r"\\srv\share\d");
        assert!(shown_path(std::path::Path::new(r"UNC\srv\share")).is_err());
    }

    #[test]
    fn a_wsl_path_on_a_drive_has_one_windows_form_however_it_is_written() {
        for written in [
            "/mnt/d/work/app",
            "/mnt//d/./work/other/../app/",
            r"D:\work\app",
            r"\\wsl$\Ubuntu\mnt\d\work\app",
            r"\\?\UNC\wsl.localhost\Ubuntu\mnt\d\work\app",
        ] {
            assert_eq!(
                windows_form(written).as_deref(),
                Some("D:/work/app"),
                "{written}"
            );
        }
        assert_eq!(windows_form("/mnt/d").as_deref(), Some("D:/"));
        for other in ["/home/me/app", "/mnt/data/app", r"\\wsl$\Ubuntu\home\me"] {
            assert_eq!(windows_form(other), None, "{other}");
        }
    }

    /// WSL runtimes whose folders lie on this machine's own drives.
    #[cfg(windows)]
    mod on_a_drive {
        use std::path::{Path, PathBuf};
        use std::sync::Arc;

        use imperium_config::{Config, Layer, MemorySecrets, Paths};
        use imperium_protocol::methods::{EnvironmentCreateParams, EnvironmentRuntime};

        use super::super::folders::tests::{make_link, short_form};
        use super::super::{protected_folder_guard, wsl_path};
        use crate::environments::{EnvironmentError, FolderGuard};
        use crate::state::DaemonState;

        const MEMORY: &str = "0123456789ab";

        /// A daemon whose `workspaces.root` is a folder of its own, with an environment's working
        /// folder and two projects in it.
        struct Fixture {
            state: Arc<DaemonState>,
            root: PathBuf,
            dir: tempfile::TempDir,
        }

        fn fixture() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("working folders");
            for folder in [MEMORY, "smoke", "other"] {
                std::fs::create_dir_all(root.join(folder)).unwrap();
            }
            let paths = Paths::under(&dir.path().join("the daemon's own home"));
            std::fs::create_dir_all(paths.data_dir()).unwrap();
            let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
            settings.workspaces.root = Some(root.clone());
            let secrets = Arc::new(MemorySecrets::new());
            let state = DaemonState::with_secrets(paths, settings, None, secrets);
            Fixture { state, root, dir }
        }

        fn in_wsl(folder: &Path) -> String {
            wsl_path(&folder.display().to_string())
        }

        /// What the guard and the store, asked for a WSL environment, say to `folder`: the folder
        /// kept, or `None` when both refuse.
        fn kept(fixture: &Fixture, folder: &Path) -> Option<String> {
            let guard = protected_folder_guard(&fixture.state);
            let given = in_wsl(folder);
            let judged = guard(&given, &given);
            let made = fixture.state.environments().create_guarded(
                EnvironmentCreateParams {
                    name: "In WSL".into(),
                    folders: vec![given],
                    runtime: Some(EnvironmentRuntime::Wsl {
                        distro: "Ubuntu".into(),
                    }),
                    ..Default::default()
                },
                Some(&guard as FolderGuard<'_>),
            );
            match made {
                Ok(env) => {
                    assert_eq!(judged, None, "{}", folder.display());
                    Some(env.folders[0].clone())
                }
                Err(EnvironmentError::Refused(_)) => {
                    assert!(judged.is_some(), "{}", folder.display());
                    None
                }
                Err(error) => panic!("{}: {error}", folder.display()),
            }
        }

        fn real(folder: &Path) -> String {
            let real = folder.canonicalize().unwrap();
            wsl_path(&super::super::folders::plain(&real.display().to_string()))
        }

        #[test]
        fn a_wsl_folder_is_judged_and_kept_as_the_folder_its_links_lead_to() {
            let fixture = fixture();
            let project = fixture.root.join("smoke");
            let data = fixture.state.paths().data_dir().to_path_buf();
            let gone = fixture.dir.path().join("gone");
            std::fs::create_dir(&gone).unwrap();
            for (name, target) in [
                ("to-memory", &fixture.root.join(MEMORY)),
                ("to-data", &data),
                ("to-root", &fixture.root),
                ("to-other", &fixture.root.join("other")),
                ("to-nowhere", &gone),
            ] {
                make_link(target, &project.join(name));
            }
            std::fs::remove_dir(&gone).unwrap();
            for closed in [
                fixture.root.join(MEMORY),
                data,
                project.join("to-memory"),
                project.join("to-memory").join("not made yet"),
                project.join("to-data"),
                project.join("to-root"),
                project.join("to-nowhere"),
            ] {
                assert_eq!(kept(&fixture, &closed), None, "{}", closed.display());
            }

            // Ordinary projects stay allowed, one that WSL has yet to make too.
            assert_eq!(kept(&fixture, &project), Some(real(&project)));
            let new = kept(&fixture, &project.join("new")).expect("a new folder is allowed");
            assert_eq!(new, format!("{}/new", real(&project)));
            let other = real(&fixture.root.join("other"));
            assert_eq!(kept(&fixture, &project.join("to-other")), Some(other));
        }

        #[test]
        fn a_wsl_folder_given_by_its_short_name_is_judged_by_its_long_one() {
            let fixture = fixture();
            let data = fixture.state.paths().data_dir().to_path_buf();
            for (long, open) in [
                (fixture.root.join(MEMORY), false),
                (data, false),
                (fixture.root.join("smoke"), true),
            ] {
                // The last two are short through the folder that holds them.
                let Some(short) = short_form(&long).filter(|short| {
                    let long_name = |name: &str| name.contains('~');
                    short
                        .file_name()
                        .is_some_and(|name| long_name(&name.to_string_lossy()))
                        || short
                            .parent()
                            .and_then(Path::file_name)
                            .is_some_and(|name| long_name(&name.to_string_lossy()))
                }) else {
                    eprintln!(
                        "skipped: this volume makes no short names ({})",
                        long.display()
                    );
                    return;
                };
                let expected = open.then(|| real(&long));
                assert_eq!(kept(&fixture, &short), expected, "{}", short.display());
            }
        }

        #[test]
        fn a_wsl_folder_is_removed_by_the_link_it_was_added_by() {
            let fixture = fixture();
            let link = fixture.root.join("smoke").join("to-other");
            make_link(&fixture.root.join("other"), &link);
            let environments = fixture.state.environments();
            let env = environments
                .create(EnvironmentCreateParams {
                    name: "In WSL".into(),
                    folders: vec![in_wsl(&link)],
                    runtime: Some(EnvironmentRuntime::Wsl {
                        distro: "Ubuntu".into(),
                    }),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(env.folders, [real(&link)]);
            let sub = crate::environments::narrowed_folder(
                &env.runtime,
                &env.folders,
                &link.join("src").display().to_string(),
            );
            assert_eq!(sub.unwrap(), format!("{}/src", real(&link)));
            let left = environments.remove_folder(&env.id, &link.display().to_string());
            assert!(left.unwrap().folders.is_empty());
        }
    }

    fn rule(tool: &str, pattern: &str, action: RuleAction) -> PermissionRule {
        PermissionRule {
            tool: tool.into(),
            pattern: pattern.into(),
            action,
        }
    }

    #[test]
    fn a_folder_asks_unless_a_rule_names_the_tool_and_allows_it() {
        let allow = rule(FOLDER_TOOL, "/work/**", RuleAction::Allow);
        assert_eq!(folder_decision(&[], &[], "/work/a"), Decision::Ask);
        assert_eq!(
            folder_decision(std::slice::from_ref(&allow), &[], "/work/a"),
            Decision::Allow
        );
        assert_eq!(folder_decision(&[], &[allow], "/other/a"), Decision::Ask);
    }

    #[test]
    fn a_blanket_allow_rule_does_not_hand_out_folders() {
        for blanket in [
            rule("*", "", RuleAction::Allow),
            rule("environment_*", "", RuleAction::Allow),
        ] {
            assert_eq!(folder_decision(&[blanket], &[], "/work/a"), Decision::Ask);
        }
    }

    #[test]
    fn a_deny_rule_refuses_whatever_else_allows() {
        let allow = rule(FOLDER_TOOL, "/work/**", RuleAction::Allow);
        let deny = rule("*", "/work/secret/**", RuleAction::Deny);
        assert!(matches!(
            folder_decision(&[allow], &[deny], "/work/secret/x"),
            Decision::Deny(_)
        ));
    }
}
