//! A caller that may not widen access itself (the MCP server) asks the daemon to add a folder or
//! a memory entry to an environment. Nothing is added silently: the daemon refuses folders it
//! never hands out, applies what the user's rules allow, and queues the rest for the user.

use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, Response, codes};
use serde_json::{Value, json};

fn daemon(home: &std::path::Path, extra: &str) -> Arc<DaemonState> {
    let config = format!("[workflow]\nenabled = false\n{extra}");
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

async fn call(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(30), deferred)
            .await
            .expect("a reply within 30 s"),
        (None, None) => panic!("no reply to {method}"),
    };
    match response.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error),
    }
}

struct Fixture {
    _home: tempfile::TempDir,
    state: Arc<DaemonState>,
    connection: Connection,
    env: String,
    /// The environment's one folder.
    first: tempfile::TempDir,
}

async fn fixture(config: &str) -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), config);
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    )
    .await
    .unwrap();
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Work", "folders": [first.path()]}),
    )
    .await
    .unwrap();
    Fixture {
        _home: home,
        state,
        connection,
        env: env["id"].as_str().unwrap().to_string(),
        first,
    }
}

impl Fixture {
    async fn request_folder(
        &mut self,
        folder: &std::path::Path,
        wait_s: u64,
    ) -> Result<Value, ErrorObject> {
        call(
            &mut self.connection,
            "environments.request_folder",
            json!({"id": self.env, "folder": folder, "wait_s": wait_s}),
        )
        .await
    }

    async fn request_memory(
        &mut self,
        name: &str,
        body: &str,
        wait_s: u64,
    ) -> Result<Value, ErrorObject> {
        call(
            &mut self.connection,
            "environments.request_memory",
            json!({"id": self.env, "name": name, "description": "a note", "kind": "project",
                   "body": body, "wait_s": wait_s}),
        )
        .await
    }

    fn folders(&self) -> Vec<String> {
        self.state.environments().get(&self.env).unwrap().folders
    }

    fn waiting(&self) -> usize {
        self.state.approvals().list().len()
    }

    /// Answers the next request that waits, as the user in the app would.
    fn answer_later(&self, approve: bool) -> tokio::task::JoinHandle<()> {
        let state = Arc::clone(&self.state);
        tokio::spawn(async move {
            loop {
                if let Some(request) = state.approvals().list().first() {
                    state.approvals().respond(request.id, approve);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    }

    async fn rules(&mut self, rules: Value) {
        call(
            &mut self.connection,
            "environments.update",
            json!({"id": self.env, "permissions": {"rules": rules}}),
        )
        .await
        .unwrap();
    }
}

fn path_pattern(path: &std::path::Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// `path` resolved (links and short names followed, no `\\?\` prefix), as an allow rule must
/// name a folder: allow rules match only as written.
fn resolved_pattern(path: &std::path::Path) -> String {
    let shown = path.canonicalize().unwrap().display().to_string();
    let shown = shown
        .strip_prefix(r"\\?\")
        .map_or(shown.clone(), str::to_string);
    shown.replace('\\', "/")
}

async fn eventually(mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the change was not applied in time");
}

#[tokio::test]
async fn a_folder_waits_for_the_user_and_is_added_when_they_approve() {
    let mut fx = fixture("").await;
    let second = tempfile::tempdir().unwrap();
    let pending = fx.request_folder(second.path(), 0).await.unwrap();
    assert_eq!(pending["status"], "pending", "{pending}");
    let id = pending["approval_id"].as_u64().expect("an approval id");
    assert_eq!(fx.folders().len(), 1, "nothing is added before an answer");
    let listed = fx.state.approvals().list();
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].kind, "environment_access");
    assert!(listed[0].summary.contains("Work"), "{}", listed[0].summary);

    assert!(fx.state.approvals().respond(id, true));
    eventually(|| fx.folders().len() == 2).await;
    // The same request again changes nothing.
    let again = fx.request_folder(second.path(), 0).await.unwrap();
    assert_eq!(again["status"], "unchanged", "{again}");
    assert_eq!(fx.waiting(), 0);
}

#[tokio::test]
async fn an_answer_that_comes_while_the_call_waits_is_the_reply() {
    let mut fx = fixture("").await;
    let (yes, no) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let answer = fx.answer_later(true);
    let added = fx.request_folder(yes.path(), 10).await.unwrap();
    answer.await.unwrap();
    assert_eq!(added["status"], "applied", "{added}");
    assert_eq!(fx.folders().len(), 2);

    let answer = fx.answer_later(false);
    let declined = fx.request_folder(no.path(), 10).await.unwrap();
    answer.await.unwrap();
    assert_eq!(declined["status"], "denied", "{declined}");
    assert_eq!(fx.folders().len(), 2, "a declined folder is not added");
}

#[tokio::test]
async fn only_a_rule_that_names_the_tool_lets_a_folder_in_unasked() {
    let mut fx = fixture("").await;
    let (allowed, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // A wildcard allow is not enough.
    fx.rules(json!([{"tool": "environment_*", "pattern": "", "action": "allow"}]))
        .await;
    let asked = fx.request_folder(allowed.path(), 0).await.unwrap();
    assert_eq!(asked["status"], "pending", "{asked}");
    fx.state
        .approvals()
        .respond(asked["approval_id"].as_u64().unwrap(), false);

    // An allow written through a link (the temporary folder may be one) matches nothing.
    if !path_pattern(allowed.path()).eq_ignore_ascii_case(&resolved_pattern(allowed.path())) {
        fx.rules(json!([{"tool": "environment_add_folder",
                         "pattern": path_pattern(allowed.path()), "action": "allow"}]))
            .await;
        let asked = fx.request_folder(allowed.path(), 0).await.unwrap();
        assert_eq!(asked["status"], "pending", "{asked}");
        fx.state
            .approvals()
            .respond(asked["approval_id"].as_u64().unwrap(), false);
    }
    fx.rules(json!([{"tool": "environment_add_folder",
                     "pattern": resolved_pattern(allowed.path()), "action": "allow"}]))
        .await;
    let added = fx.request_folder(allowed.path(), 0).await.unwrap();
    assert_eq!(added["status"], "applied", "{added}");
    assert!(fx.folders().len() == 2 && fx.waiting() == 0);
    // The rule covers its own folder only.
    let asked = fx.request_folder(other.path(), 0).await.unwrap();
    assert_eq!(asked["status"], "pending", "{asked}");
}

#[tokio::test]
async fn a_deny_rule_refuses_a_folder_without_asking() {
    let mut fx = fixture("").await;
    let blocked = tempfile::tempdir().unwrap();
    fx.rules(json!([
        {"tool": "environment_add_folder", "pattern": "**", "action": "allow"},
        {"tool": "environment_add_folder", "pattern": path_pattern(blocked.path()), "action": "deny"},
    ]))
    .await;
    let denied = fx.request_folder(blocked.path(), 0).await.unwrap();
    assert_eq!(denied["status"], "denied", "{denied}");
    assert_eq!((fx.folders().len(), fx.waiting()), (1, 0));
}

#[tokio::test]
async fn folders_the_daemon_never_hands_out_are_refused_even_with_an_allow_rule() {
    let mut fx = fixture("").await;
    fx.rules(json!([{"tool": "environment_add_folder", "pattern": "**", "action": "allow"}]))
        .await;
    let root = if cfg!(windows) {
        std::path::PathBuf::from(r"C:\")
    } else {
        "/".into()
    };
    let data = fx.state.data_dir().to_path_buf();
    let config = fx.state.config_dir().to_path_buf();
    let home = std::path::PathBuf::from(imperium_policy::permissions::home_dir().unwrap());
    for refused in [
        root,
        data.clone(),
        data.join("..").join("data"),
        config,
        home,
    ] {
        std::fs::create_dir_all(&refused).ok();
        let error = fx.request_folder(&refused, 0).await.unwrap_err();
        assert_eq!(
            error.code,
            codes::FORBIDDEN,
            "{}: {error:?}",
            refused.display()
        );
    }
    assert_eq!((fx.folders().len(), fx.waiting()), (1, 0));

    // Not a folder, missing, and relative are plain bad requests.
    let file = fx.first.path().join("file.txt");
    std::fs::write(&file, "x").unwrap();
    for bad in [file, fx.first.path().join("missing"), "relative/dir".into()] {
        let error = fx.request_folder(&bad, 0).await.unwrap_err();
        assert_eq!(
            error.code,
            codes::INVALID_PARAMS,
            "{}: {error:?}",
            bad.display()
        );
    }
}

#[tokio::test]
async fn a_remote_environment_takes_no_folder_this_way() {
    let mut fx = fixture("").await;
    let remote = call(
        &mut fx.connection,
        "environments.create",
        json!({"name": "Box", "runtime": {"kind": "ssh", "host": "example.invalid"}}),
    )
    .await;
    let Ok(remote) = remote else {
        return; // the runtime's shape is not the point here
    };
    let folder = tempfile::tempdir().unwrap();
    let error = call(
        &mut fx.connection,
        "environments.request_folder",
        json!({"id": remote["id"], "folder": folder.path()}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, codes::INVALID_PARAMS, "{error:?}");
}

#[tokio::test]
async fn too_many_waiting_requests_are_refused_instead_of_queued() {
    let mut fx = fixture("").await;
    let folders: Vec<_> = (0..17).map(|_| tempfile::tempdir().unwrap()).collect();
    for folder in &folders[..16] {
        let pending = fx.request_folder(folder.path(), 0).await.unwrap();
        assert_eq!(pending["status"], "pending");
    }
    let error = fx.request_folder(folders[16].path(), 0).await.unwrap_err();
    assert_eq!(error.code, codes::FORBIDDEN, "{error:?}");
    assert_eq!(fx.waiting(), 16);
}

fn memory_text(fx: &Fixture) -> String {
    let file = fx.state.workspaces_root().join(&fx.env).join("Memory.md");
    std::fs::read_to_string(file).unwrap_or_default()
}

#[tokio::test]
async fn a_memory_entry_shows_the_user_the_whole_entry_and_is_written_when_they_approve() {
    let mut fx = fixture("").await;
    let pending = fx
        .request_memory("build-notes", "Run cargo test -q first.", 0)
        .await
        .unwrap();
    assert_eq!(pending["status"], "pending", "{pending}");
    assert_eq!(memory_text(&fx), "", "nothing is written before an answer");
    let shown = fx.state.approvals().list()[0].summary.clone();
    assert!(
        shown.contains("build-notes") && shown.contains("Run cargo test -q first."),
        "{shown}"
    );

    fx.state
        .approvals()
        .respond(pending["approval_id"].as_u64().unwrap(), true);
    eventually(|| memory_text(&fx).contains("Run cargo test -q first.")).await;
    assert!(memory_text(&fx).contains("## build-notes"));
    // The user approved the text, so it is not marked as an agent's conclusion.
    assert!(!memory_text(&fx).contains("inferred"));

    let answer = fx.answer_later(false);
    let declined = fx
        .request_memory("other-note", "kept out", 10)
        .await
        .unwrap();
    answer.await.unwrap();
    assert_eq!(declined["status"], "denied", "{declined}");
    assert!(!memory_text(&fx).contains("kept out"));
}

#[tokio::test]
async fn an_entry_memory_would_refuse_is_refused_before_anyone_is_asked() {
    let mut fx = fixture("").await;
    for (name, body) in [
        ("Not Kebab", "fine"),
        (
            "ok-name",
            "api key sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ),
        ("ok-name", &"x".repeat(2001)),
    ] {
        let error = fx.request_memory(name, body, 0).await.unwrap_err();
        assert_eq!(error.code, codes::INVALID_PARAMS, "{name}: {error:?}");
    }
    assert_eq!(fx.waiting(), 0);
}

#[tokio::test]
async fn the_memory_write_policy_decides_without_asking_when_it_is_auto_or_off() {
    let mut auto = fixture("[memory.write]\nenvironment = \"auto\"\n").await;
    let written = auto
        .request_memory("quick-note", "saved at once", 0)
        .await
        .unwrap();
    assert_eq!(written["status"], "applied", "{written}");
    assert!(memory_text(&auto).contains("saved at once") && auto.waiting() == 0);
    assert!(memory_text(&auto).contains("<!-- confidence: inferred -->"));

    let mut off = fixture("[memory.write]\nenvironment = \"off\"\n").await;
    let error = off
        .request_memory("quick-note", "never", 0)
        .await
        .unwrap_err();
    assert_eq!(error.code, codes::FORBIDDEN, "{error:?}");
    assert_eq!((memory_text(&off), off.waiting()), (String::new(), 0));

    let mut disabled = fixture("[memory]\nenabled = false\n").await;
    let error = disabled
        .request_memory("quick-note", "never", 0)
        .await
        .unwrap_err();
    assert_eq!(error.code, codes::FORBIDDEN, "{error:?}");
}

/// Makes `link` lead to `target`: a symbolic link, or a junction on Windows (no privilege).
fn link(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

fn unlink(link: &std::path::Path) {
    // A junction or a symbolic link to a folder is removed as a folder (the target stays).
    std::fs::remove_dir(link)
        .or_else(|_| std::fs::remove_file(link))
        .unwrap();
}

#[tokio::test]
async fn a_link_retargeted_while_the_request_waits_is_refused_on_approval() {
    let mut fx = fixture("").await;
    let (shown, other, holder) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let path = holder.path().join("project");
    link(shown.path(), &path);
    let pending = fx.request_folder(&path, 0).await.unwrap();
    assert_eq!(pending["status"], "pending", "{pending}");
    let card = fx.state.approvals().list()[0].summary.clone();
    let canonical = shown.path().canonicalize().unwrap();
    let canonical = canonical.display().to_string();
    let canonical = canonical.strip_prefix(r"\\?\").unwrap_or(&canonical);
    assert!(
        card.contains(canonical),
        "the card shows the resolved folder {canonical}: {card}"
    );

    // The caller retargets the link, then the user approves what the card showed.
    unlink(&path);
    link(other.path(), &path);
    fx.state
        .approvals()
        .respond(pending["approval_id"].as_u64().unwrap(), true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        fx.folders().len(),
        1,
        "neither folder was added: {:?}",
        fx.folders()
    );
}

#[tokio::test]
async fn a_deny_rule_added_while_the_request_waits_is_applied_on_approval() {
    let mut fx = fixture("").await;
    let folder = tempfile::tempdir().unwrap();
    let pending = fx.request_folder(folder.path(), 0).await.unwrap();
    assert_eq!(pending["status"], "pending", "{pending}");
    fx.rules(json!([{"tool": "environment_add_folder",
                     "pattern": path_pattern(folder.path()), "action": "deny"}]))
        .await;
    fx.state
        .approvals()
        .respond(pending["approval_id"].as_u64().unwrap(), true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fx.folders().len(), 1);
}
