//! A read-only subagent that runs as a whole on a pool worker (`run_there`). The daemon's pool
//! makes the snapshot and talks to the worker; here the user is asked before a project first
//! leaves this computer, and this computer's rules judge what the worker asks to run.

use std::path::Path;

use imperium_models::{RemoteAsk, RemoteEvent, RemoteTask};
use imperium_policy::permissions::Permissions;
use serde_json::Value;

use crate::agent::*;

use super::task::Abandonment;

/// Most paths of each list the question names.
const LISTED: usize = 500;
/// The longest arguments a question shows whole; a longer request is denied, since the user
/// could not read what they allow.
const SHOWN: usize = 4000;

/// What this computer's rules say about a worker's request.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Allow,
    Deny,
    Ask,
}

/// `relative` as the rules see a file of this project.
fn path_target(root: &Path, relative: &str) -> Target {
    let relative = relative.trim_start_matches("./").to_string();
    Target::Path {
        absolute: root.join(&relative).to_string_lossy().replace('\\', "/"),
        relative: Some(relative),
    }
}

/// Only an allow rule of the user's runs a call without asking; no mode does, since the request
/// comes from another computer.
fn verdict(permissions: &Permissions, root: &Path, tool: &str, arguments: &Value) -> Verdict {
    let field = |key: &str| arguments.get(key).and_then(Value::as_str);
    let target = match (tool, field("command"), field("path")) {
        ("run_command", Some(command), _) => Target::Command(command.to_string()),
        (_, None, Some(path)) => path_target(root, path),
        _ => return Verdict::Deny,
    };
    let reads = matches!(tool, "read_file" | "list_files");
    if !reads
        && matches!(
            permissions.mode.get(),
            PermissionMode::Plan | PermissionMode::DontAsk
        )
    {
        return Verdict::Deny;
    }
    match permissions.evaluate(tool, &target) {
        Some(RuleAction::Deny) => Verdict::Deny,
        Some(RuleAction::Allow) => Verdict::Allow,
        _ => Verdict::Ask,
    }
}

fn question(worker: &str, sent: &[String], left_out: &[(String, String)]) -> String {
    let mut text = format!(
        "Send a copy of this project to the pool worker \"{worker}\" and run the task there?\n\
         \nSent ({} files):\n",
        sent.len()
    );
    for path in sent.iter().take(LISTED) {
        text.push_str(&format!("  {path}\n"));
    }
    if sent.len() > LISTED {
        text.push_str(&format!("  and {} more\n", sent.len() - LISTED));
    }
    text.push_str(&format!("\nLeft out ({}):\n", left_out.len()));
    for (path, why) in left_out.iter().take(LISTED) {
        text.push_str(&format!("  {path} ({why})\n"));
    }
    if left_out.len() > LISTED {
        text.push_str(&format!("  and {} more\n", left_out.len() - LISTED));
    }
    text
}

impl Agent {
    /// Starts the subagent `agent` on the worker `worker` with its local model `model`. A task
    /// that fails or is lost there is reported as it is and never retried.
    pub(super) fn launch_remote(
        &mut self,
        agent: Agent,
        brief: String,
        task_id: &str,
        worker: (String, String),
        model: String,
    ) {
        let end = Abandonment::of(&agent);
        let handle = tokio::spawn(end.or(run_remote(agent, brief, worker, model)));
        self.tasks.insert(task_id.to_string(), handle);
        self.pausable_tasks.insert(task_id.to_string());
    }

    /// Whether one request of the worker may run.
    async fn allows_remote(&self, worker: &str, tool: &str, arguments: &Value) -> bool {
        let verdict = verdict(
            self.workspace.permissions(),
            self.workspace.root(),
            tool,
            arguments,
        );
        match verdict {
            Verdict::Allow => true,
            Verdict::Deny => false,
            Verdict::Ask => {
                let shown = arguments
                    .get("command")
                    .or_else(|| arguments.get("path"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if shown.len() > SHOWN {
                    return false;
                }
                let question = format!("The pool worker \"{worker}\" asks to {tool}:\n{shown}");
                matches!(
                    self.confirm_with_user(tool, &question).await,
                    Some(Approval::Allowed)
                )
            }
        }
    }

    /// The report of the task, or why there is none.
    async fn work_there(
        &mut self,
        brief: String,
        (id, name): (String, String),
        model: String,
    ) -> Result<String, String> {
        let placer = self
            .shared
            .runtime
            .placer()
            .cloned()
            .ok_or("this daemon has no pool")?;
        let root = self.workspace.root().to_path_buf();
        let (rules, project) = (self.workspace.permissions().clone(), root.clone());
        let guarded = Arc::new(move |path: &str| {
            matches!(
                rules.evaluate("read_file", &path_target(&project, path)),
                Some(RuleAction::Deny | RuleAction::Ask)
            )
        });
        let offer = placer
            .offer(RemoteAsk {
                worker: id,
                model,
                project: root,
                guarded,
            })
            .await?;
        if !offer.approved() {
            let question = question(&name, offer.sent(), &offer.left_out());
            let answer = self.confirm_with_user("pool_dispatch", &question).await;
            if answer != Some(Approval::Allowed) {
                return Err("the user did not allow this project to be sent".into());
            }
        }
        let mut task: Box<dyn RemoteTask> = offer.start(brief).await?;
        loop {
            match task.next().await {
                RemoteEvent::Ran { tool, arguments } => self.emit(SessionEvent::Notice {
                    message: format!(
                        "{} on the pool worker {name}: {tool} {}",
                        self.id,
                        truncate(&arguments.to_string(), 200)
                    ),
                }),
                RemoteEvent::Permission {
                    call_id,
                    tool,
                    arguments,
                    refused,
                } => {
                    let allow = match refused {
                        Some(why) => {
                            self.emit(SessionEvent::Notice {
                                message: format!(
                                    "a request of the pool worker {name} was denied: {why}"
                                ),
                            });
                            false
                        }
                        None => self.allows_remote(&name, &tool, &arguments).await,
                    };
                    task.decide(&call_id, allow).await;
                }
                RemoteEvent::Done(text) => return Ok(text),
                RemoteEvent::Failed(error) => {
                    return Err(format!("the pool worker {name} failed the task: {error}"));
                }
                RemoteEvent::Lost => {
                    return Err(format!(
                        "interrupted: the connection to the pool worker {name} was lost, and \
                         the task was not retried"
                    ));
                }
            }
        }
    }
}

async fn run_remote(
    mut agent: Agent,
    brief: String,
    worker: (String, String),
    model: String,
) -> TaskReport {
    let (ok, text) = match agent.work_there(brief, worker, model).await {
        Ok(text) => (true, text),
        Err(error) => (false, error),
    };
    let id = agent.id.clone();
    agent.shared.inboxes.close(&id);
    agent.shared.emitter.emit(
        &id,
        SessionEvent::TaskFinished {
            task_id: id.clone(),
            ok,
            report: truncate(&text, EVENT_OUTPUT_CHARS),
            usage: TokenUsage::default(),
            cost_usd: None,
            result: None,
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    TaskReport {
        task_id: id,
        model: agent.model.spec.clone(),
        ok,
        paused: false,
        report: truncate(&text, REPORT_CHARS),
        unfinished: false,
        transcript: String::new(),
        budget_stopped: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_policy::permissions::SharedRules;
    use serde_json::json;

    fn rules(tool: &str, pattern: &str, action: RuleAction) -> Permissions {
        let rule = PermissionRule {
            tool: tool.into(),
            pattern: pattern.into(),
            action,
        };
        Permissions::new(SharedRules::new(vec![rule]), SharedRules::default())
            .with_working_dir("/home/u/project", true)
    }

    #[test]
    fn an_edit_rule_for_a_folder_matches_the_pool_relative_path() {
        let rules = rules("edit_file", "src/**", RuleAction::Allow);
        let root = Path::new("/home/u/project");
        let said = |path: &str| verdict(&rules, root, "edit_file", &json!({"path": path}));
        assert_eq!(said("src/x.rs"), Verdict::Allow);
        assert_eq!(said("docs/x.md"), Verdict::Ask);
    }

    #[test]
    fn a_command_asks_unless_a_rule_of_the_user_decides() {
        let root = Path::new("/home/u/project");
        let run = json!({"command": "cargo test"});
        let denied = rules("run_command", "cargo", RuleAction::Deny);
        assert_eq!(verdict(&denied, root, "run_command", &run), Verdict::Deny);
        assert_eq!(
            verdict(&Permissions::default(), root, "run_command", &run),
            Verdict::Ask
        );
        assert_eq!(
            verdict(&Permissions::default(), root, "browse", &json!({})),
            Verdict::Deny
        );
    }

    #[test]
    fn the_question_names_what_is_sent_and_what_is_left_out() {
        let text = question(
            "desk",
            &["src/x.rs".into()],
            &[(".env".into(), "a secret".into())],
        );
        assert!(text.contains("src/x.rs") && text.contains(".env (a secret)"));
    }
}
