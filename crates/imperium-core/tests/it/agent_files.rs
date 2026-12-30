//! The desktop app's custom agent files: `agent_files.list`, `agent_files.save` and
//! `agent_files.delete` over the user's `agents/` folder and a project's. Saving checks a file as
//! a session would read it, a project's files are listed as not loaded until the folder is in
//! `mcp.trusted_projects`, nothing follows a symbolic link, and only the user's own process may
//! save or delete.

use std::path::Path;
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response, codes};
use serde_json::{Value, json};

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    let paths = imperium_config::Paths::under(home);
    write(&paths.user_config_file(), extra);
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let state = DaemonState::new(paths, loaded.settings().unwrap(), None);
    state.remember_config(&loaded);
    state
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    let mut connection = Connection::new(Arc::clone(state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 10}}),
    )
    .unwrap();
    connection
}

fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, i32> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let Some(Response { outcome, .. }) = handled.response else {
        panic!("no immediate reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.code),
    }
}

const REVIEWER: &str = "---\nname: reviewer\ndescription: Reviews a diff for bugs.\n\
                        tools: read_file, grep\n---\nYou review code.\n";

fn save(connection: &mut Connection, target: Value, text: &str, create: bool) -> Value {
    call(
        connection,
        "agent_files.save",
        json!({"target": target, "text": text, "create": create}),
    )
    .unwrap()
}

fn user(file: &str) -> Value {
    json!({"scope": "user", "file": file})
}

fn project(environment: &str, folder: &str, file: &str) -> Value {
    json!({"scope": "project", "environment": environment, "folder": folder, "file": file})
}

#[test]
fn agent_files_are_listed_checked_saved_and_deleted() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let agents = state.config_dir().join("agents");

    // Not the user's own process: listing is open, changing is refused and changes nothing.
    let mut stranger = connect(&state);
    let listed = call(&mut stranger, "agent_files.list", json!({})).unwrap();
    assert_eq!(listed["files"], json!([]));
    assert_eq!(
        call(
            &mut stranger,
            "agent_files.save",
            json!({"target": user("reviewer.md"), "text": REVIEWER, "create": true})
        ),
        Err(codes::FORBIDDEN)
    );
    write(&agents.join("old.md"), REVIEWER);
    assert_eq!(
        call(&mut stranger, "agent_files.delete", user("old.md")),
        Err(codes::FORBIDDEN)
    );
    assert!(agents.join("old.md").is_file());
    std::fs::remove_file(agents.join("old.md")).unwrap();

    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = connect(&state);

    // Create: validation problems are returned and nothing is written.
    for (text, expected) in [
        ("just text", "front matter"),
        (
            "---\nname: Bad Name\ndescription: d\n---\nbody\n",
            "kebab-case",
        ),
        ("---\nname: ok\n---\nbody\n", "description"),
        ("---\nname: ok\ndescription: d\n---\n", "instructions"),
    ] {
        let refused = save(&mut connection, user("a.md"), text, true);
        assert_eq!(refused["saved"], false, "{text}");
        let problems = refused["problems"].to_string();
        assert!(problems.contains(expected), "{text}: {problems}");
    }
    assert!(!agents.join("a.md").exists());
    for bad in ["../escape.md", "a.txt", ".hidden.md", "/abs.md"] {
        assert_eq!(
            call(
                &mut connection,
                "agent_files.save",
                json!({"target": user(bad), "text": REVIEWER, "create": true})
            ),
            Err(codes::INVALID_PARAMS),
            "{bad}"
        );
    }
    assert!(!home.path().join("escape.md").exists());

    // Create, then it is listed with what it says.
    let created = save(&mut connection, user("reviewer.md"), REVIEWER, true);
    assert_eq!(created["saved"], true, "{created}");
    assert_eq!(created["file"]["name"], "reviewer");
    assert_eq!(created["file"]["loaded"], true);
    assert_eq!(
        std::fs::read_to_string(agents.join("reviewer.md")).unwrap(),
        REVIEWER
    );
    assert!(!agents.join("reviewer.md.saving").exists());
    let listed = call(&mut connection, "agent_files.list", json!({})).unwrap();
    assert_eq!(listed["files"][0]["name"], "reviewer");
    assert_eq!(listed["files"][0]["tools"], json!(["read_file", "grep"]));
    assert_eq!(listed["files"][0]["text"], REVIEWER);
    assert_eq!(listed["project_dir"], Value::Null);

    // A second create of the same file, or of the same agent name in another file, is refused;
    // a change to a file that is not there too.
    let again = save(&mut connection, user("reviewer.md"), REVIEWER, true);
    assert!(
        again["problems"].to_string().contains("already exists"),
        "{again}"
    );
    let twin = save(&mut connection, user("twin.md"), REVIEWER, true);
    assert!(
        twin["problems"]
            .to_string()
            .contains("already defines an agent named reviewer")
    );
    let missing = save(&mut connection, user("ghost.md"), REVIEWER, false);
    assert!(
        missing["problems"]
            .to_string()
            .contains("no file named ghost.md"),
        "{missing}"
    );

    // Edit in place.
    let edited = REVIEWER.replace("Reviews a diff", "Reviews a change");
    let saved = save(&mut connection, user("reviewer.md"), &edited, false);
    assert_eq!(saved["saved"], true, "{saved}");
    assert_eq!(saved["file"]["description"], "Reviews a change for bugs.");

    // A broken file on disk is listed, with why, so it can be fixed.
    write(&agents.join("team/broken.md"), "no front matter");
    let listed = call(&mut connection, "agent_files.list", json!({})).unwrap();
    let broken = listed["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["file"] == "team/broken.md")
        .unwrap();
    assert_eq!(broken["name"], Value::Null);
    assert_eq!(broken["loaded"], false);
    assert!(
        broken["problem"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );

    // Delete: gone; again: not removed.
    let removed = call(&mut connection, "agent_files.delete", user("reviewer.md")).unwrap();
    assert_eq!(removed["removed"], true);
    assert!(!agents.join("reviewer.md").exists());
    let removed = call(&mut connection, "agent_files.delete", user("reviewer.md")).unwrap();
    assert_eq!(removed["removed"], false);

    // A project's files: listed as not loaded while the folder is not trusted; new ones go to
    // `.imperium/agents`; a folder that is not an agents folder is refused.
    let environment = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path().display().to_string()]}),
    )
    .unwrap();
    let id = environment["id"].as_str().unwrap().to_string();
    write(
        &repo.path().join(".claude/agents/planner.md"),
        &REVIEWER.replace("reviewer", "planner"),
    );
    let listed = call(
        &mut connection,
        "agent_files.list",
        json!({"environment": id}),
    )
    .unwrap();
    assert_eq!(listed["project_trusted"], false);
    let planner = listed["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["scope"] == "project")
        .unwrap();
    assert_eq!(planner["scope"], "project");
    assert_eq!(planner["folder"], ".claude/agents");
    assert_eq!(planner["loaded"], false);
    let made = save(
        &mut connection,
        json!({"scope": "project", "environment": id, "file": "helper.md"}),
        &REVIEWER.replace("reviewer", "helper"),
        true,
    );
    assert_eq!(made["saved"], true, "{made}");
    assert_eq!(made["file"]["folder"], ".imperium/agents");
    assert_eq!(made["file"]["loaded"], false);
    assert!(repo.path().join(".imperium/agents/helper.md").is_file());
    assert_eq!(
        call(
            &mut connection,
            "agent_files.save",
            json!({"target": project(&id, ".git/hooks", "x.md"), "text": REVIEWER, "create": true})
        ),
        Err(codes::INVALID_PARAMS)
    );
    assert_eq!(
        call(
            &mut connection,
            "agent_files.save",
            json!({"target": {"scope": "project", "file": "x.md"}, "text": REVIEWER, "create": true})
        ),
        Err(codes::INVALID_PARAMS)
    );

    // Trusting the folder (in the user's own config) makes the same files loaded.
    drop(connection);
    let trusted = daemon(
        home.path(),
        &format!(
            "[mcp]\ntrusted_projects = [{:?}]\n",
            repo.path().display().to_string()
        ),
    );
    // The switch is each daemon's own: the first daemon's does not reach this one.
    assert_eq!(
        call(
            &mut connect(&trusted),
            "agent_files.delete",
            user("reviewer.md")
        ),
        Err(codes::FORBIDDEN)
    );
    trusted.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = connect(&trusted);
    let environment = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo again", "folders": [repo.path().display().to_string()]}),
    )
    .unwrap();
    let id = environment["id"].as_str().unwrap().to_string();
    let listed = call(
        &mut connection,
        "agent_files.list",
        json!({"environment": id}),
    )
    .unwrap();
    assert_eq!(listed["project_trusted"], true);
    assert!(
        listed["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| file["scope"] == "project")
            .all(|file| file["loaded"] == true)
    );
    let removed = call(
        &mut connection,
        "agent_files.delete",
        project(&id, ".imperium/agents", "helper.md"),
    )
    .unwrap();
    assert_eq!(removed["removed"], true);
    assert!(!repo.path().join(".imperium/agents/helper.md").exists());
}

/// A repository can point an agents folder or a file anywhere on the machine: nothing is
/// written or removed through a link.
#[cfg(unix)]
#[test]
fn nothing_is_written_or_removed_through_a_symbolic_link() {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = connect(&state);
    let environment = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path().display().to_string()]}),
    )
    .unwrap();
    let id = environment["id"].as_str().unwrap().to_string();
    std::fs::create_dir_all(repo.path().join(".imperium")).unwrap();
    symlink(outside.path(), repo.path().join(".imperium/agents")).unwrap();
    write(&outside.path().join("victim.md"), REVIEWER);
    let refused = save(
        &mut connection,
        project(&id, ".imperium/agents", "new.md"),
        REVIEWER,
        true,
    );
    assert_eq!(refused["saved"], false, "{refused}");
    assert!(!outside.path().join("new.md").exists());
    assert!(
        call(
            &mut connection,
            "agent_files.delete",
            project(&id, ".imperium/agents", "victim.md")
        )
        .is_err()
    );
    assert!(outside.path().join("victim.md").is_file());
    let listed = call(
        &mut connection,
        "agent_files.list",
        json!({"environment": id}),
    )
    .unwrap();
    assert_eq!(listed["files"], json!([]));
    assert!(!listed["problems"].as_array().unwrap().is_empty());
}

/// A link planted where the save used to put its temporary file is not written through.
#[cfg(unix)]
#[test]
fn a_planted_temporary_file_link_is_not_written_through() {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let agents = state.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let victim = outside.path().join("victim");
    write(&victim, "untouched");
    symlink(&victim, agents.join("x.md.saving")).unwrap();
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = connect(&state);
    let saved = save(&mut connection, user("x.md"), REVIEWER, true);
    assert_eq!(saved["saved"], true, "{saved}");
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert_eq!(
        std::fs::read_to_string(agents.join("x.md")).unwrap(),
        REVIEWER
    );
}

/// A name Windows treats as a device is refused, on every platform.
#[test]
fn windows_device_names_are_not_written() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = connect(&state);
    for bad in ["con.md", "NUL.md", "com1.md", "a./b.md"] {
        assert_eq!(
            call(
                &mut connection,
                "agent_files.save",
                json!({"target": user(bad), "text": REVIEWER, "create": true})
            ),
            Err(codes::INVALID_PARAMS),
            "{bad}"
        );
    }
}

/// Tests share a process under plain `cargo test`: the switch that makes a caller the user is one
/// daemon's alone, so switching it in one test leaves another test's strangers refused.
#[test]
fn switching_one_daemons_callers_to_the_user_leaves_another_daemons_refused() {
    let (switched, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let users = daemon(switched.path(), "");
    let strangers = daemon(other.path(), "");
    let save = json!({"target": user("reviewer.md"), "text": REVIEWER, "create": true});

    users.treat_every_caller_as_the_user_for_tests(true);
    let saved = call(&mut connect(&users), "agent_files.save", save.clone()).unwrap();
    assert_eq!(saved["saved"], true, "{saved}");
    assert_eq!(
        call(&mut connect(&strangers), "agent_files.save", save),
        Err(codes::FORBIDDEN)
    );
    assert!(!strangers.config_dir().join("agents/reviewer.md").exists());
}

/// The switch that makes a caller count as the user's own process is one daemon's: these tests
/// share a program with others under plain `cargo test`, where it must not reach their daemons.
#[test]
fn the_user_switch_of_one_daemon_does_not_reach_another() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let switched = daemon(first.path(), "");
    let untouched = daemon(second.path(), "");
    switched.treat_every_caller_as_the_user_for_tests(true);
    let save = json!({"target": user("reviewer.md"), "text": REVIEWER, "create": true});
    assert_eq!(
        call(&mut connect(&untouched), "agent_files.save", save.clone()),
        Err(codes::FORBIDDEN)
    );
    assert!(!untouched.config_dir().join("agents/reviewer.md").exists());
    let saved = call(&mut connect(&switched), "agent_files.save", save).unwrap();
    assert_eq!(saved["saved"], true, "{saved}");
}
