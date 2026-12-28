//! An environment's first folder is the agent's working directory, and the agent can list and
//! read it however it spells the path: relative, absolute with either separator, as the system
//! prompt shows it, and in the looser spellings models write (quoted, padded, a JSON string with
//! unescaped Windows backslashes, a Git Bash or WSL path on Windows). The folder's path has
//! spaces in it, like `D:\Git Repositories\Imperium-AI`.

use crate::common::http::tool_script as fake_model;

use crate::common::rpc::immediate_value as call;

use std::sync::Arc;

use imperium_core::DaemonState;
use serde_json::json;

fn daemon(home: &std::path::Path, base_url: &str, ratio: bool) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{base_url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = {ratio}"
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

fn path_args(path: &str) -> String {
    json!({ "path": path }).to_string()
}

#[tokio::test]
async fn the_first_folder_of_an_environment_is_listable_and_readable_however_it_is_spelled() {
    every_spelling_reaches_the_first_folder(false).await;
}

/// The same under the default Ratio profile.
#[tokio::test]
async fn a_ratio_profile_reaches_the_first_folder_however_it_is_spelled() {
    every_spelling_reaches_the_first_folder(true).await;
}

async fn every_spelling_reaches_the_first_folder(ratio: bool) {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let project = base.path().join("Git Repositories").join("Imperium AI");
    std::fs::create_dir_all(project.join("docs")).unwrap();
    std::fs::write(
        project.join("docs").join("notes.md"),
        "inside the project\n",
    )
    .unwrap();
    let second = tempfile::tempdir().unwrap();

    let written = project.display().to_string();
    let forward = written.replace('\\', "/");
    let mut calls: Vec<(&'static str, String)> = vec![
        ("list_dir", path_args(".")),
        ("list_dir", path_args(&written)),
        ("list_dir", path_args(&forward)),
        (
            "list_dir",
            path_args(&format!("{written}{}", std::path::MAIN_SEPARATOR)),
        ),
        ("list_dir", path_args(&format!("\"{written}\""))),
        ("list_dir", path_args(&format!(" {written} "))),
        ("read_file", path_args("docs/notes.md")),
        ("read_file", path_args(&format!("{forward}/docs/notes.md"))),
    ];
    if cfg!(windows) {
        // A JSON string with the backslashes left unescaped, as small models write it. Where
        // one of them starts an escape (`\n`, `\r`, a user's name), the call is refused.
        let escapes = [r"\n", r"\t", r"\r", r"\b", r"\f", r"\u"];
        if !escapes.iter().any(|escape| written.contains(escape)) {
            calls.push(("list_dir", format!("{{\"path\": \"{written}\"}}")));
        }
        let drive = written[..1].to_lowercase();
        let rest = forward[2..].to_string();
        // Git Bash and WSL spellings of the same folder.
        calls.push(("list_dir", path_args(&format!("/{drive}{rest}"))));
        calls.push(("list_dir", path_args(&format!("/mnt/{drive}{rest}"))));
        calls.push(("list_dir", path_args(&format!("/{}:{rest}", &written[..1]))));
    }
    let count = calls.len();
    let url = fake_model(calls).await;

    let state = daemon(home.path(), &url, ratio);
    let mut connection = crate::common::rpc::user_connection(&state, 2);
    let env = call(
        &mut connection,
        2,
        "environments.create",
        json!({"name": "Spaced", "folders": [written, second.path()]}),
    );
    let created = call(
        &mut connection,
        3,
        "session.create",
        json!({"environment_id": env["id"]}),
    );
    let session = state
        .session(created["session_id"].as_str().unwrap())
        .unwrap();
    let results = crate::common::events::tool_results(&session, "what can you see?").await;

    assert_eq!(results.len(), count, "{results:?}");
    for (index, (ok, output)) in results.iter().enumerate() {
        assert!(*ok, "call {index} failed: {output}");
        assert!(
            output.contains("docs/") || output.contains("inside the project"),
            "call {index}: {output}"
        );
    }
}
