//! DCT-LANES/I8 on the public headless CLI path, using only a loopback model.

use super::{Daemon, endpoint_with, run_args, text_body, tool_call_body, tool_results};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const HOST_REFERENCE: &str = "lane-fixture:IMPERIUM.md";
const ROOT_TASK: &str = "Delegate the paired lane checks.";
const NATIVE_BRIEF: &str = "Native lane acceptance.";
const AEDILE_BRIEF: &str = "Aedile lane acceptance.";

fn write_pack(pack: &Path) {
    let manifest = "iwc = '1.2'\nname = 'lane-fixture'\nskills_prefix = 'doctrine'\n\
        [hosts]\nimperium = 'IMPERIUM.md'\nclaude-code = 'CLAUDE.md'\n\
        [roles]\nroot = ['workflows/AGENTS.root.md']\nleaf = ['workflows/AGENTS.leaf.md']\n";
    for (path, text) in [
        ("imperium-workflow.toml", manifest),
        ("AGENTS.md", "# Shared workflow\n\nCore lane sentinel."),
        ("IMPERIUM.md", "Imperium lane sentinel."),
        ("CLAUDE.md", "Claude-only lane sentinel."),
        ("workflows/AGENTS.root.md", "Root lane sentinel."),
        ("workflows/AGENTS.leaf.md", "Leaf lane sentinel."),
        (
            "agents/validator.md",
            "---\nname: validator\ndescription: Validates work.\n---\nNative lane profile sentinel.",
        ),
    ] {
        let target = pack.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }
}

fn handback(task_id: &str) -> String {
    let result = json!({
        "schema": "doctrine-result/1",
        "task_id": task_id,
        "status": "ready for review",
        "verdicts": [{"goal": "Understands the task", "pass": true, "evidence": "fixture"}],
        "commits": [],
        "paths": [],
        "next_action": {"action": "review", "owner": "root"},
        "lessons": [],
    });
    text_body(&format!(
        "Done: reviewed work\nVerified: observed the fixture\nNot done: nothing\n\n```json\n{result}\n```"
    ))
}

fn last_user(body: &Value) -> &str {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default()
}

fn load_required(prompt: &str) -> String {
    let references: Vec<&str> = prompt
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split_once(" (required"))
        .map(|(reference, _)| reference)
        .collect();
    tool_call_body("context_load", &json!({"references": references}))
}

fn scripted_reply(body: &Value) -> String {
    let prompt = last_user(body);
    let stage = tool_results(body);
    let role = request_role(body);
    if role == "aedile" {
        return handback("t2");
    }
    if role == "native" {
        return if stage == 0 {
            load_required(prompt)
        } else {
            handback("t1")
        };
    }
    match stage {
        0 => load_required(prompt),
        1 => tool_call_body(
            "spawn_agent",
            &json!({"agent": "doctrine:validator", "brief": NATIVE_BRIEF}),
        ),
        2 => tool_call_body(
            "spawn_agent",
            &json!({"harness": "user:aedile", "brief": AEDILE_BRIEF}),
        ),
        3 => tool_call_body("await_tasks", &json!({})),
        _ => text_body("Both lane checks finished."),
    }
}

fn assert_journal(journal: &Path) {
    let mut loaded = std::collections::BTreeSet::new();
    let mut returned = std::collections::BTreeSet::new();
    for line in fs::read_to_string(journal).unwrap().lines() {
        let AgentEvent { agent_id, event } = serde_json::from_str(line).unwrap();
        match event {
            SessionEvent::ContextLoaded { references }
                if references
                    .iter()
                    .any(|reference| reference == HOST_REFERENCE) =>
            {
                loaded.insert(agent_id);
            }
            SessionEvent::TaskFinished {
                task_id,
                ok,
                result,
                report,
                ..
            } => {
                assert!(ok, "{task_id}: {report}");
                let result = result.unwrap_or_else(|| panic!("{task_id}: {report}"));
                assert_eq!(result.task_id, task_id);
                assert_eq!(result.verdicts[0].pass, Some(true));
                returned.insert(task_id);
            }
            _ => {}
        }
    }
    assert_eq!(
        returned.iter().map(String::as_str).collect::<Vec<_>>(),
        ["t1", "t2"]
    );
    assert_eq!(
        loaded.iter().map(String::as_str).collect::<Vec<_>>(),
        ["root", "t1", "t2"]
    );
}

fn request_role(body: &Value) -> &str {
    // Task text identifies the recipient independently of the installed context.
    // Tool results and assistant tool arguments can legitimately mention another task.
    let user_text = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect::<Vec<_>>();
    let roles = [
        ("root", ROOT_TASK),
        ("native", NATIVE_BRIEF),
        ("aedile", AEDILE_BRIEF),
    ]
    .into_iter()
    .filter_map(|(role, marker)| {
        user_text
            .iter()
            .any(|text| text.contains(marker))
            .then_some(role)
    })
    .collect::<Vec<_>>();
    assert_eq!(roles.len(), 1, "ambiguous or missing request role: {body}");
    roles[0]
}

fn assert_lane_prompts(requests: &[Value]) {
    let mut prompts = std::collections::BTreeMap::<&str, Vec<String>>::new();
    for request in requests {
        prompts
            .entry(request_role(request))
            .or_default()
            .push(request.to_string());
    }
    let sentinels: [(&str, &[&str]); 7] = [
        ("Core lane sentinel.", &["root", "native", "aedile"]),
        ("Imperium lane sentinel.", &["root", "native", "aedile"]),
        ("Root lane sentinel.", &["root"]),
        ("Leaf lane sentinel.", &["native", "aedile"]),
        ("Native lane profile sentinel.", &["native"]),
        ("You are Aedile", &["aedile"]),
        ("Claude-only lane sentinel.", &[]),
    ];
    for role in ["root", "native", "aedile"] {
        let requests = prompts
            .get(role)
            .unwrap_or_else(|| panic!("no model requests for {role}"));
        for (sentinel, expected_roles) in sentinels {
            let found = requests.iter().any(|prompt| prompt.contains(sentinel));
            assert_eq!(found, expected_roles.contains(&role), "{role}: {sentinel}");
        }
    }
}

#[tokio::test]
async fn explicit_workflow_pack_runs_native_and_aedile_leaves() {
    let daemon = Daemon::start(
        "[workflow]\nenforce = 'required-before-action'\n[harness]\noffered = ['user:aedile']\n",
    )
    .await;
    let workspace = tempfile::tempdir().unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let pack = fixture.path().join("pack");
    write_pack(&pack);
    let journal = fixture.path().join("journal.jsonl");
    let (url, seen) = endpoint_with(|_, body| scripted_reply(body)).await;
    let outcome = daemon
        .run(&run_args(
            ROOT_TASK,
            workspace.path(),
            &url,
            &[
                "--workflow-pack-dir",
                pack.to_str().unwrap(),
                "--journal",
                journal.to_str().unwrap(),
                "--context-tokens",
                "32768",
                "--timeout-s",
                "30",
            ],
        ))
        .await;

    assert_eq!(outcome.code, 0, "{:#}", outcome.json);
    assert_eq!(
        outcome.json["exit_reason"], "completed",
        "{:#}",
        outcome.json
    );
    assert_journal(&journal);
    let requests = seen.lock().unwrap();
    assert!(last_user(&requests[0]).contains(HOST_REFERENCE));
    assert_lane_prompts(&requests);
}

// DCT-LANES/S7: the bundled pinned pack, with Emperor as the root and an Aedile leaf.

const EMPEROR_TASK: &str = "Delegate the pinned lane check.";
const EMPEROR_BRIEF: &str = "Pinned pack leaf acceptance.";

/// The references every turn of `role` must be given from the bundled pack.
fn pinned_required(role_file: &str) -> [String; 3] {
    ["AGENTS.md", "IMPERIUM.md", role_file].map(|file| format!("imperium-doctrine:{file}"))
}

fn emperor_reply(body: &Value) -> String {
    // Consul's reviews run on their own conversations, with no tools.
    if body["tools"].as_array().is_none_or(Vec::is_empty) {
        return super::consul_reply(body);
    }
    if body.to_string().contains(EMPEROR_TASK) {
        match tool_results(body) {
            0 => load_required(last_user(body)),
            1 => tool_call_body(
                "spawn_agent",
                &json!({"harness": "user:aedile", "brief": EMPEROR_BRIEF}),
            ),
            2 => tool_call_body("await_tasks", &json!({})),
            _ => text_body("The leaf finished."),
        }
    } else {
        handback("t1")
    }
}

#[tokio::test]
async fn an_emperor_root_spawns_an_aedile_leaf_on_the_pinned_pack() {
    let daemon = Daemon::start(
        "[ratio]\nenabled = true\n[workflow]\nenforce = 'required-before-action'\n\
         [harness]\noffered = ['user:aedile']\n",
    )
    .await;
    let workspace = tempfile::tempdir().unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let pack = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
    let journal = fixture.path().join("journal.jsonl");
    let (url, seen) = endpoint_with(|_, body| emperor_reply(body)).await;
    let outcome = daemon
        .run(&run_args(
            EMPEROR_TASK,
            workspace.path(),
            &url,
            &[
                "--harness",
                "emperor",
                "--model-alias",
                "princeps=root",
                "--workflow-pack-dir",
                pack.to_str().unwrap(),
                "--journal",
                journal.to_str().unwrap(),
                "--context-tokens",
                "32768",
                "--timeout-s",
                "60",
            ],
        ))
        .await;
    assert_eq!(outcome.code, 0, "{:#}", outcome.json);

    let requests = seen.lock().unwrap();
    let agent_requests = requests
        .iter()
        .filter(|body| body["tools"].as_array().is_some_and(|t| !t.is_empty()));
    let (root, leaf): (Vec<&Value>, Vec<&Value>) =
        agent_requests.partition(|body| body.to_string().contains(EMPEROR_TASK));
    for (requests, role_file) in [
        (&root, "workflows/AGENTS.root.md"),
        (&leaf, "workflows/AGENTS.leaf.md"),
    ] {
        let first = requests.first().expect("a model request").to_string();
        for reference in pinned_required(role_file) {
            assert!(first.contains(&reference), "{reference}: {first}");
        }
        // The pack's entry text may link to CLAUDE.md; its own text must not be in the request.
        let claude = fs::read_to_string(pack.join("CLAUDE.md")).unwrap();
        for line in claude.lines().filter(|line| line.len() > 60) {
            let quoted = serde_json::to_string(line).unwrap();
            assert!(!first.contains(quoted.trim_matches('"')), "{line}: {first}");
        }
    }

    let mut loaded = std::collections::BTreeMap::<String, Vec<String>>::new();
    for line in fs::read_to_string(&journal).unwrap().lines() {
        let AgentEvent { agent_id, event } = serde_json::from_str(line).unwrap();
        if let SessionEvent::ContextLoaded { references } = event {
            loaded.entry(agent_id).or_default().extend(references);
        }
    }
    for (agent, role_file) in [
        ("root", "workflows/AGENTS.root.md"),
        ("t1", "workflows/AGENTS.leaf.md"),
    ] {
        let references = loaded.get(agent).cloned().unwrap_or_default();
        for reference in pinned_required(role_file) {
            assert!(references.contains(&reference), "{agent}: {references:?}");
        }
        assert!(
            !references
                .iter()
                .any(|r| r == "imperium-doctrine:CLAUDE.md"),
            "{agent}: {references:?}"
        );
    }
}
