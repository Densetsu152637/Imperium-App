//! `imperium chat`: an interactive session in the terminal.

use std::collections::{HashSet, VecDeque};
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use anyhow::Context;
use imperium_cli::client::Client;
use imperium_protocol::methods::{
    BuiltinCommand, ContextFit, MODEL_RESIDENCY, ModelResidency, RewindMode, SessionAgentAsk,
    SessionAgentAskParams, SessionAgentAskResult, SessionAgentKnowledge,
    SessionAgentKnowledgeParams, SessionAgentResume, SessionAgentResumeParams, SessionAgents,
    SessionAgentsParams, SessionAnswer, SessionAnswerParams, SessionAttach, SessionAttachParams,
    SessionBranch, SessionBranchParams, SessionBuiltin, SessionBuiltinParams, SessionCheckpoints,
    SessionCheckpointsParams, SessionCheckpointsResult, SessionCompare, SessionCompareParams,
    SessionComparePick, SessionComparePickParams, SessionControl, SessionControlParams,
    SessionCreate, SessionCreateParams, SessionCreateResult, SessionFile, SessionFiles,
    SessionFilesParams, SessionInit, SessionInitParams, SessionMerge, SessionMergeParams,
    SessionMergeResult, SessionPlanReviewRespond, SessionPlanReviewRespondParams, SessionQueue,
    SessionQueueParams, SessionRespond, SessionRespondParams, SessionReview, SessionReviewParams,
    SessionReviewResult, SessionRewind, SessionRewindParams, SessionRewindResult, SessionSend,
    SessionSendParams, SessionSubscribe, SessionSubscribeParams, SessionSuggestionRespond,
    SuggestionRespondParams,
};
use imperium_protocol::permissions::{
    BlockedCall, PermissionRule, PermissionsApproveBlock, PermissionsApproveBlockParams,
    PermissionsBlocks, PermissionsBlocksParams,
};
use imperium_protocol::session::BrowserSiteChoice;
use imperium_protocol::session::{
    AgentEvent, AgentStatus, AgentSummary, Attachment, ContextCategory, ExtensionKind,
    HarnessAuthority, HarnessDecision, KnowledgeCard, KnowledgeStatus, LocalWaitReason, PauseCause,
    PermissionDecision, PermissionOption, Question, QuestionOutcome, QueuedMessage, ROOT_AGENT,
    SESSION_EVENT, SendMode, SessionEvent, SessionEventParams, StepStatus, TokenCountMethod,
};
use tokio::sync::mpsc;

use crate::rpc::{block_on, connect};
use crate::thinking;

/// A daemon older than session modes drops `mode` unread and starts the session in its own
/// default, which would pass for the mode asked for.
fn refuse_mode_on_old_daemon(
    mode: Option<imperium_protocol::methods::SessionMode>,
    protocol: imperium_protocol::ProtocolVersion,
) -> anyhow::Result<()> {
    if mode.is_some() && !imperium_protocol::methods::has_session_modes(protocol) {
        anyhow::bail!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and would ignore --mode: \
             restart or upgrade the daemon",
            protocol.major,
            protocol.minor,
            imperium_protocol::methods::SESSION_MODE_PROTOCOL.major,
            imperium_protocol::methods::SESSION_MODE_PROTOCOL.minor
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    env: Option<String>,
    project: Option<PathBuf>,
    model: Option<String>,
    context_summary: bool,
    worktree: Option<Option<String>>,
    subfolder: Option<String>,
    read_only: bool,
    show_thinking: bool,
    mode: Option<imperium_protocol::methods::SessionMode>,
) -> anyhow::Result<()> {
    // With neither --env nor --project the session starts in the built-in Home environment,
    // which has no project folders to put on a worktree.
    if worktree.is_some() && env.is_none() && project.is_none() {
        anyhow::bail!(
            "--worktree needs a project: give --project <dir> (or --env <name>); without one \
             the session starts in Home, which has no project folders"
        );
    }
    if (subfolder.is_some() || read_only) && env.is_none() && project.is_none() {
        anyhow::bail!(
            "--subfolder and --read-only need a project: give --project <dir> (or --env \
             <name>); without one the session starts in Home, which has no project folders"
        );
    }
    let project = match (&env, project) {
        (Some(_), _) => None,
        (None, project) => project,
    };
    let project = project
        .map(|project| {
            std::path::absolute(&project)
                .with_context(|| format!("project folder {}", project.display()))
        })
        .transpose()?;
    block_on(async {
        let (mut client, _) = connect().await?;
        refuse_mode_on_old_daemon(mode, client.daemon().protocol)?;
        let environment_id = match &env {
            Some(env) => Some(crate::env::resolve(&mut client, env).await?.id),
            None => None,
        };
        let session = client
            .call::<SessionCreate>(SessionCreateParams {
                environment_id,
                project_dir: project.map(|project| project.to_string_lossy().into_owned()),
                model,
                worktree: worktree.as_ref().map(|_| true),
                worktree_branch: worktree.flatten(),
                subfolder,
                read_only: read_only.then_some(true),
                harness: None,
                mode,
                caller_key: None,
                permission_envelope: None,
                permission_envelope_ref: None,
                temporary_environment: None,
                release_on_idle: None,
                worktree_strict: None,
                escalation: None,
            })
            .await?;
        let mut session_id = session.session_id.clone();
        if let Some(warning) = isolation_warning(&session) {
            eprintln!("{warning}");
        }
        if read_only {
            println!(
                "The session's folders are a read-only mount: the agent can read them but not \
                 change them."
            );
        }
        for tree in &session.worktrees {
            println!(
                "Worktree {} on branch {} (for {})",
                tree.path, tree.branch, tree.folder
            );
        }
        println!(
            "Session {} with {} in {}",
            session.session_id,
            session
                .model
                .as_deref()
                .unwrap_or("no model yet (pick one with /model <id>)"),
            session.folders.join(", ")
        );
        if session.environment_id.as_deref() == Some("home") {
            println!(
                "This is the Home environment: no project folders, only the scratch folder above. \
                 To work on a project, start with --project <dir> (or --project . for the current \
                 directory) or --env <name>."
            );
        }
        println!(
            "Type a message. While the agent works, messages queue and run in order; /steer \
             <text> adds a message to the running turn, /queue lists what waits. /context shows \
             what the model is reading, /model <id> switches models (add --summarize-with-previous to let the hosted model you \
             leave summarise for a local one), /effort <low|medium|high|max> \
             sets how hard a reasoning model thinks, /mode <ask|default|auto|accept_edits|plan|full> \
             sets how actions are approved, /mode <chat|code> switches between chat and the code harness, /compact summarises older turns, /rewind lists \
             checkpoints and puts files and the conversation back to one, /diff [n] shows what \
             the session changed (since checkpoint n); /branch continues in a copy of this \
             conversation, /compare <model> <model> -- <message> runs a message on several \
             models and /pick <n> keeps one; /merge [--dry-run] merges a branch made with a \
             worktree back into its source; /download, /dismiss, or /never answer a \
             model download suggestion; /init has the agent write or update the project's \
             AGENTS.md; /code-review and /security-review [low|medium|high|max] [PR number, \
             branch or path] review the pending changes, or that target, and report findings; \
             /files <text> searches the session's files, and an @path in a message attaches that file (an @folder is only named); an \
             empty line (when idle) or /exit quits."
        );
        let mut lines = read_lines();
        let mut chat = Chat {
            context_summary,
            show_thinking,
            tty: std::io::stdout().is_terminal(),
            ..Chat::default()
        };
        chat.prompt();
        loop {
            tokio::select! {
                line = lines.recv() => {
                    let Some(line) = line else { break };
                    match chat.on_line(&mut client, &session_id, line).await? {
                        Flow::Quit => break,
                        Flow::Switch(next) => session_id = next,
                        Flow::Continue => {}
                    }
                }
                notification = client.next_notification() => {
                    let notification = notification?;
                    if notification.method == MODEL_RESIDENCY {
                        if let Ok(moved) = serde_json::from_value::<ModelResidency>(notification.params) {
                            println!("\n{}", dim(&residency_line(&moved)));
                        }
                        continue;
                    }
                    if notification.method != SESSION_EVENT {
                        continue;
                    }
                    // A newer daemon may send an event this client does not know; skipping it
                    // keeps an older chat going (clients ignore unknown session events).
                    let params = match serde_json::from_value::<SessionEventParams>(notification.params) {
                        Ok(params) => params,
                        Err(error) => {
                            if std::env::var_os("IMPERIUM_DEBUG").is_some() {
                                eprintln!("debug: skipped a session event this client cannot read: {error}");
                            }
                            continue;
                        }
                    };
                    if params.session_id == session_id {
                        chat.on_event(params.agent_event);
                    }
                }
            }
        }
        Ok(())
    })
}

/// The `warning:` line `imperium chat` prints on stderr when the session's commands run with
/// the user's own rights because the OS sandbox is not available here.
fn isolation_warning(session: &SessionCreateResult) -> Option<String> {
    session
        .isolation_notice
        .as_ref()
        .map(|notice| format!("warning: {notice}"))
}

/// Reads standard input on its own thread, so the user can type while a turn runs. The
/// channel closes at end of input.
pub(crate) fn read_lines() -> mpsc::UnboundedReceiver<String> {
    let (sender, receiver) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

/// Something the agent waits on the user for; typed lines answer it.
enum Asking {
    /// A plan waiting for review (`plan.approval = "review"`).
    Plan { request_id: u64 },
    Permission {
        request_id: u64,
        summary: String,
        /// The answers the daemon offers; empty from one that predates them.
        options: Vec<PermissionOption>,
        /// The rules "always" saves.
        rules: Vec<PermissionRule>,
        /// The browser site asked about: it has choices of its own.
        site: Option<imperium_protocol::session::BrowserSiteAsk>,
    },
    /// An `ask_user` batch, answered one question per line.
    Questions {
        request_id: u64,
        tag: String,
        questions: Vec<Question>,
        answers: Vec<String>,
    },
    /// A `/merge` dry run that came out clean: the next line says whether to merge it.
    Merge { branch: String },
}

#[derive(Debug, PartialEq, Eq)]
enum Flow {
    Continue,
    Quit,
    /// Go on in another session (a conversation rewound into a fork).
    Switch(String),
}

/// The line for a started tool call; a call a program made indents under the program's own.
fn started_line(tag: &str, summary: &str, nested: bool) -> String {
    let indent = " ".repeat(if nested { 4 } else { 0 });
    format!("{indent}{tag}· {summary}")
}

/// The line for a failed tool call: the first line of its reason, indented as its start was.
fn failed_line(tag: &str, output: &str, nested: bool) -> String {
    let indent = " ".repeat(if nested { 6 } else { 2 });
    format!(
        "{indent}{tag}✗ {}",
        output.lines().next().unwrap_or_default()
    )
}

/// The terminal side of a chat: whether a turn runs, the permission questions waiting for an
/// answer, and the root agent's latest context breakdown.
#[derive(Default)]
struct Chat {
    context_summary: bool,
    /// `--show-thinking`: print a model's reasoning, not only its one-line summary.
    show_thinking: bool,
    /// A `thinking…` line is open: its text (`--show-thinking`) or its summary is still to come.
    thinking_open: bool,
    /// Ids of the calls a `run_script` program made, so their results indent under it.
    program_calls: HashSet<String>,
    /// Standard output is a terminal, so a line can be finished in place.
    tty: bool,
    busy: bool,
    /// Permission requests and question batches in the order asked; the next line answers the
    /// first.
    asking: VecDeque<Asking>,
    /// The user just sent a message to an idle agent, so its `turn_started` needs no echo.
    sent_while_idle: bool,
    latest: Option<Breakdown>,
    /// A model download suggestion waiting for /download, /dismiss, or /never.
    suggestion: Option<String>,
    /// The latest `/compare`: its id and the sessions it started, for `/pick`.
    comparison: Option<(String, Vec<imperium_protocol::methods::CompareBranch>)>,
}

impl Chat {
    fn prompt(&self) {
        match self.asking.front() {
            Some(Asking::Plan { .. }) => {
                print!(
                    "\nApprove the plan? [y]es, [n]o, `edit <new plan>`, or say what to change: "
                );
                // Without a flush the question stays in the buffer.
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            Some(Asking::Permission {
                summary,
                options,
                rules,
                site,
                ..
            }) => {
                let choices = match site {
                    Some(_) => SITE_CHOICES.to_string(),
                    None => permission_choices(options, rules),
                };
                print!(
                    "{}",
                    match site {
                        Some(_) => format!("\nAllow: {summary}? {choices}: "),
                        None => permission_prompt(summary, &choices),
                    }
                );
            }
            Some(Asking::Questions {
                tag,
                questions,
                answers,
                ..
            }) => {
                if answers.is_empty() {
                    println!("\n{tag}The agent has {} question(s):", questions.len());
                }
                if let Some(question) = questions.get(answers.len()) {
                    println!("\n{}. {}", answers.len() + 1, question.question);
                    for (number, option) in question.options.iter().enumerate() {
                        println!("   {}) {option}", number + 1);
                    }
                    print!("   [Enter = {}]: ", question.recommended);
                }
            }
            Some(Asking::Merge { .. }) => {
                print!(
                    "\nMerge these changes into the session this was branched from? [y]es / [n]o: "
                );
            }
            None if !self.busy => print!("\n> "),
            None => {}
        }
        std::io::stdout().flush().ok();
    }

    async fn on_line(
        &mut self,
        client: &mut Client,
        session_id: &str,
        line: String,
    ) -> anyhow::Result<Flow> {
        match self.asking.front_mut() {
            Some(Asking::Plan { request_id }) => {
                let request_id = *request_id;
                let (approved, plan, comment) = plan_answer(&line);
                self.asking.pop_front();
                client
                    .call::<SessionPlanReviewRespond>(SessionPlanReviewRespondParams {
                        session_id: session_id.to_string(),
                        request_id,
                        approved,
                        plan,
                        comment,
                    })
                    .await?;
                self.prompt();
                return Ok(Flow::Continue);
            }
            Some(Asking::Permission {
                request_id,
                options,
                rules,
                site,
                ..
            }) => {
                let request_id = *request_id;
                let (decision, site_choice) = match site {
                    Some(_) => {
                        let (decision, choice) = site_answer(&line);
                        (decision, Some(choice))
                    }
                    None => (permission_answer(&line, options, rules), None),
                };
                self.asking.pop_front();
                client
                    .call::<SessionRespond>(SessionRespondParams {
                        session_id: session_id.to_string(),
                        request_id,
                        decision,
                        caller_key: None,
                        site_choice,
                    })
                    .await?;
                self.prompt();
                return Ok(Flow::Continue);
            }
            Some(Asking::Questions {
                request_id,
                questions,
                answers,
                ..
            }) => {
                if let Some(question) = questions.get(answers.len()) {
                    answers.push(choose_answer(question, &line));
                }
                if answers.len() >= questions.len() {
                    let (request_id, answers) = (*request_id, std::mem::take(answers));
                    self.asking.pop_front();
                    client
                        .call::<SessionAnswer>(SessionAnswerParams {
                            session_id: session_id.to_string(),
                            request_id,
                            answers,
                        })
                        .await?;
                }
                self.prompt();
                return Ok(Flow::Continue);
            }
            Some(Asking::Merge { branch }) => {
                let branch = branch.clone();
                self.asking.pop_front();
                if matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
                    let result = client
                        .call::<SessionMerge>(SessionMergeParams {
                            session_id: branch,
                            dry_run: false,
                            archive_branch: false,
                        })
                        .await;
                    match result {
                        Ok(result) => print!("{}", describe_merge(&result, false)),
                        Err(error) => println!("{error}"),
                    }
                } else {
                    println!("Not merged.");
                }
                self.prompt();
                return Ok(Flow::Continue);
            }
            None => {}
        }
        let text = line.trim();
        if text == "/exit" || (text.is_empty() && !self.busy) {
            return Ok(Flow::Quit);
        }
        if text.is_empty() {
            return Ok(Flow::Continue);
        }
        match command(text) {
            Some(Command::Context) => match &self.latest {
                Some(breakdown) => print!("{}", render_breakdown(breakdown)),
                None => println!("No model call yet; send a message first."),
            },
            Some(Command::Queue) => {
                let queue = client
                    .call::<SessionQueue>(SessionQueueParams {
                        session_id: session_id.to_string(),
                        action: "list".into(),
                        agent_id: None,
                        id: None,
                        text: None,
                    })
                    .await?;
                print!("{}", describe_queue(&queue.messages));
            }
            Some(Command::Control(action)) => {
                let mut harness = None;
                let mut session_mode = None;
                let mut directory = None;
                let (action, model, effort, permission_mode) = match action {
                    Control::SetModel(model) => ("set_model", Some(model), None, None),
                    Control::SetEffort(effort) => ("set_effort", None, Some(effort), None),
                    Control::SetMode(mode) => ("set_permission_mode", None, None, Some(mode)),
                    Control::Compact => ("compact", None, None, None),
                    Control::AddDirectory(path) => {
                        directory = Some(absolute_folder(&path));
                        ("add_directory", None, None, None)
                    }
                    Control::SetHarness(name) => {
                        harness = Some(name);
                        ("set_harness", None, None, None)
                    }
                    Control::SetSessionMode(mode) => {
                        session_mode = Some(mode);
                        ("set_mode", None, None, None)
                    }
                };
                // `/model <id> --summarize-with-previous`: the hosted model being left is asked
                // for the summary, once.
                const SUMMARIZE: &str = " --summarize-with-previous";
                // `/model <id> --confirm <token>`: the token of the preview just shown.
                const CONFIRM: &str = " --confirm ";
                let (model, preview_token) = match model {
                    Some(model) => match model.split_once(CONFIRM) {
                        Some((model, token)) => (
                            Some(model.trim_end().to_string()),
                            Some(token.trim().to_string()),
                        ),
                        None => (Some(model), None),
                    },
                    None => (None, None),
                };
                let summarize_with_previous = model
                    .as_deref()
                    .is_some_and(|model| model.ends_with(SUMMARIZE));
                let model = model.map(|model| {
                    model
                        .strip_suffix(SUMMARIZE)
                        .map_or(model.as_str(), str::trim_end)
                        .to_string()
                });
                // A hosted model picked for a local session is shown first; nothing switches
                // until the pick is repeated with the preview's token.
                if action == "set_model" && preview_token.is_none() {
                    let preview = client
                        .call::<SessionControl>(SessionControlParams {
                            session_id: session_id.to_string(),
                            directory: None,
                            action: action.into(),
                            resume_policy: None,
                            repo: None,
                            pull_request: None,
                            model: model.clone(),
                            effort: None,
                            permission_mode: None,
                            pinned: None,
                            title: None,
                            harness: None,
                            mode: None,
                            summarize_with_previous,
                            dry_run: true,
                            preview_token: None,
                        })
                        .await;
                    match preview.map(|result| result.hosted_preview) {
                        Ok(Some(preview)) => {
                            let kept = if summarize_with_previous {
                                SUMMARIZE
                            } else {
                                ""
                            };
                            println!(
                                "{}",
                                describe_preview(
                                    &preview,
                                    model.as_deref().unwrap_or_default(),
                                    kept
                                )
                            );
                            self.prompt();
                            return Ok(Flow::Continue);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            println!("{error}");
                            self.prompt();
                            return Ok(Flow::Continue);
                        }
                    }
                }
                let result = client
                    .call::<SessionControl>(SessionControlParams {
                        session_id: session_id.to_string(),
                        directory,
                        action: action.into(),
                        resume_policy: None,
                        repo: None,
                        pull_request: None,
                        model,
                        effort,
                        permission_mode,
                        pinned: None,
                        title: None,
                        harness,
                        mode: session_mode,
                        summarize_with_previous,
                        dry_run: false,
                        preview_token,
                    })
                    .await;
                match result {
                    Ok(result) if action == "set_mode" => println!(
                        "Mode: {} (was {}); it applies from the next turn.",
                        result.mode.map_or("chat", |mode| mode.as_str()),
                        result.previous_mode.map_or("chat", |mode| mode.as_str())
                    ),
                    Ok(result) if action == "set_harness" => {
                        let shown = |h: Option<&imperium_protocol::methods::HarnessInfo>| {
                            h.map_or_else(
                                || "native".to_owned(),
                                |h| match &h.hash {
                                    Some(hash) => format!(
                                        "{} ({})",
                                        h.name,
                                        hash.chars().take(12).collect::<String>()
                                    ),
                                    None => h.name.clone(),
                                },
                            )
                        };
                        println!(
                            "Harness: {} (was {}); it runs from the next turn.",
                            shown(result.harness.as_ref()),
                            shown(result.previous_harness.as_ref())
                        );
                    }
                    Ok(_) if action == "add_directory" => {
                        println!("Folder added to this session's file tools until it ends.")
                    }
                    Ok(result) if action == "set_permission_mode" => println!(
                        "{}",
                        describe_mode(result.permission_mode.as_deref().unwrap_or_default())
                    ),
                    Ok(result) if action == "set_effort" => println!(
                        "{}",
                        describe_effort(
                            result.effort.as_deref().unwrap_or_default(),
                            result.effort_sent.as_deref(),
                            result.reasoning.unwrap_or(false)
                        )
                    ),
                    Ok(result) => println!(
                        "{}",
                        describe_fit(
                            action == "set_model",
                            result.model.as_deref().unwrap_or_default(),
                            result.context.as_ref()
                        )
                    ),
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Blocked(number)) => {
                let blocks = client
                    .call::<PermissionsBlocks>(PermissionsBlocksParams {
                        session_id: session_id.to_string(),
                    })
                    .await?
                    .blocks;
                match number.map(|number| number.checked_sub(1).and_then(|at| blocks.get(at))) {
                    None => print!("{}", describe_blocks(&blocks)),
                    Some(None) => println!("{BLOCKED_USAGE}"),
                    Some(Some(block)) => {
                        let result = client
                            .call::<PermissionsApproveBlock>(PermissionsApproveBlockParams {
                                session_id: session_id.to_string(),
                                block_id: block.id.clone(),
                            })
                            .await?;
                        println!(
                            "{}",
                            if result.approved {
                                "Approved once: ask the agent to run exactly that call again."
                            } else {
                                "That call is no longer listed."
                            }
                        );
                    }
                }
            }
            Some(Command::Agents) => {
                let result = client
                    .call::<SessionAgents>(SessionAgentsParams {
                        session_id: session_id.to_string(),
                    })
                    .await?;
                print!("{}", describe_agents(&result.agents));
            }
            Some(Command::Ask(agent_id, question)) => {
                println!("Asking {agent_id}…");
                let result = client
                    .call::<SessionAgentAsk>(SessionAgentAskParams {
                        session_id: session_id.to_string(),
                        agent_id,
                        question,
                        timeout_s: None,
                    })
                    .await;
                match result {
                    Ok(result) => print!("{}", describe_answer(&result)),
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Keep(agent_id, topic)) => {
                let result = client
                    .call::<SessionAgentKnowledge>(SessionAgentKnowledgeParams {
                        session_id: session_id.to_string(),
                        agent_id: agent_id.clone(),
                        topic: Some(topic),
                        retire: false,
                    })
                    .await;
                match result {
                    Ok(result) => match result.card {
                        Some(card) => println!(
                            "{agent_id} is kept as knowledge.\n{}",
                            describe_knowledge(&card)
                        ),
                        None => println!("{agent_id} is kept as knowledge."),
                    },
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Retire(agent_id)) => {
                let result = client
                    .call::<SessionAgentKnowledge>(SessionAgentKnowledgeParams {
                        session_id: session_id.to_string(),
                        agent_id: agent_id.clone(),
                        topic: None,
                        retire: true,
                    })
                    .await;
                match result {
                    Ok(_) => println!("{agent_id} is an ordinary idle subagent again."),
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::ResumeAgent(agent_id, text)) => {
                let result = client
                    .call::<SessionAgentResume>(SessionAgentResumeParams {
                        session_id: session_id.to_string(),
                        agent_id,
                        text,
                    })
                    .await;
                if let Err(error) = result {
                    println!("{error}");
                }
            }
            Some(Command::Diff(since)) => {
                let result = client
                    .call::<SessionReview>(SessionReviewParams {
                        session_id: session_id.to_string(),
                        since,
                    })
                    .await;
                match result {
                    Ok(review) => print!("{}", describe_review(&review)),
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Rewind(None)) => {
                let result = client
                    .call::<SessionCheckpoints>(SessionCheckpointsParams {
                        session_id: session_id.to_string(),
                    })
                    .await;
                match result {
                    Ok(result) => print!("{}", describe_checkpoints(&result)),
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Rewind(Some((checkpoint, mode)))) => {
                let result = client
                    .call::<SessionRewind>(SessionRewindParams {
                        session_id: session_id.to_string(),
                        checkpoint,
                        mode,
                    })
                    .await;
                match result {
                    Ok(result) => {
                        print!("{}", describe_rewind(&result));
                        if let Some(forked) = result.session_id {
                            client
                                .call::<SessionSubscribe>(SessionSubscribeParams {
                                    session_id: forked.clone(),
                                    after: None,
                                })
                                .await?;
                            self.prompt();
                            return Ok(Flow::Switch(forked));
                        }
                    }
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Branch(title)) => {
                let result = client
                    .call::<SessionBranch>(SessionBranchParams {
                        session_id: session_id.to_string(),
                        at: None,
                        title,
                        worktree: false,
                        environment_id: None,
                    })
                    .await;
                match result {
                    Ok(result) => {
                        println!(
                            "Branched into session {}; continuing there. The original is kept.",
                            result.session_id
                        );
                        client
                            .call::<SessionSubscribe>(SessionSubscribeParams {
                                session_id: result.session_id.clone(),
                                after: None,
                            })
                            .await?;
                        self.prompt();
                        return Ok(Flow::Switch(result.session_id));
                    }
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Merge { dry_run }) => {
                let result = client
                    .call::<SessionMerge>(SessionMergeParams {
                        session_id: session_id.to_string(),
                        dry_run: true,
                        archive_branch: false,
                    })
                    .await;
                match result {
                    Ok(result) => {
                        print!("{}", describe_merge(&result, true));
                        if !dry_run && mergeable(&result) {
                            self.asking.push_back(Asking::Merge {
                                branch: session_id.to_string(),
                            });
                        }
                    }
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Compare(models, message)) => {
                let result = client
                    .call::<SessionCompare>(SessionCompareParams {
                        session_id: session_id.to_string(),
                        message,
                        models,
                        worktree: None,
                        // The user typed it at the prompt.
                        typed: true,
                    })
                    .await;
                match result {
                    Ok(result) => {
                        println!("Comparing on {} branches:", result.branches.len());
                        for (number, branch) in result.branches.iter().enumerate() {
                            println!(
                                "  {} {} (session {})",
                                number + 1,
                                branch.model,
                                branch.session_id
                            );
                        }
                        println!("/pick <n> keeps one and archives the rest.");
                        self.comparison = Some((result.comparison_id, result.branches));
                    }
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Usage(usage)) => println!("{usage}"),
            Some(Command::Pick(number)) => {
                let Some((comparison_id, branches)) = self.comparison.clone() else {
                    println!("No comparison to pick from: start one with /compare.");
                    self.prompt();
                    return Ok(Flow::Continue);
                };
                let Some(branch) = number.checked_sub(1).and_then(|at| branches.get(at)) else {
                    println!("Pick a number from 1 to {}.", branches.len());
                    self.prompt();
                    return Ok(Flow::Continue);
                };
                let result = client
                    .call::<SessionComparePick>(SessionComparePickParams {
                        comparison_id,
                        session_id: branch.session_id.clone(),
                    })
                    .await;
                match result {
                    Ok(result) => {
                        println!(
                            "Kept session {}; archived {}.",
                            result.kept,
                            result.archived.len()
                        );
                        self.comparison = None;
                        client
                            .call::<SessionSubscribe>(SessionSubscribeParams {
                                session_id: result.kept.clone(),
                                after: None,
                            })
                            .await?;
                        self.prompt();
                        return Ok(Flow::Switch(result.kept));
                    }
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Init(guidance)) => {
                let result = client
                    .call::<SessionInit>(SessionInitParams {
                        session_id: session_id.to_string(),
                        guidance,
                        confirm_budget: None,
                    })
                    .await;
                match result {
                    Ok(_) => {
                        println!("Asking the agent to analyse the project and write AGENTS.md.");
                        if !self.busy {
                            self.busy = true;
                            self.sent_while_idle = true;
                        }
                    }
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Review(command, args)) => {
                let result = client
                    .call::<SessionBuiltin>(SessionBuiltinParams {
                        session_id: session_id.to_string(),
                        command,
                        args: (!args.is_empty()).then_some(args),
                        confirm_budget: None,
                    })
                    .await;
                match result {
                    Ok(_) => {
                        println!(
                            "Asking the agent for the review; it reports findings and edits nothing."
                        );
                        if !self.busy {
                            self.busy = true;
                            self.sent_while_idle = true;
                        }
                    }
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Files(query)) => {
                let result = client
                    .call::<SessionFiles>(SessionFilesParams {
                        session_id: session_id.to_string(),
                        query,
                        limit: Some(FILES_SHOWN),
                    })
                    .await;
                match result {
                    Ok(result) => print!("{}", describe_files(&result.files, result.truncated)),
                    Err(error) => println!("{error}"),
                }
            }
            Some(Command::Steer(text)) => {
                let attachments = self.attach_mentions(client, session_id, &text).await;
                self.send(client, session_id, text, true, attachments)
                    .await?
            }
            Some(Command::Suggestion(action)) => {
                self.answer_suggestion(client, session_id, action).await?
            }
            None => {
                let attachments = self.attach_mentions(client, session_id, text).await;
                self.send(client, session_id, text.to_string(), false, attachments)
                    .await?
            }
        }
        self.prompt();
        Ok(Flow::Continue)
    }

    /// Answers the waiting model download suggestion (`session.suggestion_respond`).
    async fn answer_suggestion(
        &mut self,
        client: &mut Client,
        session_id: &str,
        action: &'static str,
    ) -> anyhow::Result<()> {
        let Some(id) = self.suggestion.take() else {
            println!("No model suggestion is waiting.");
            return Ok(());
        };
        let result = client
            .call::<SessionSuggestionRespond>(SuggestionRespondParams {
                session_id: session_id.to_string(),
                suggestion_id: id.clone(),
                action: action.into(),
            })
            .await;
        match result {
            Ok(result) => match result.job {
                Some(job) => println!(
                    "Downloading {} {} ({}); you will be told when it is ready.",
                    job.repo, job.variant, job.job_id
                ),
                None if action == "never" => {
                    println!("Model download suggestions are off (models.suggest_downloads).")
                }
                None => println!("Not now."),
            },
            Err(error) => {
                println!("{error}");
                self.suggestion = Some(id);
            }
        }
        Ok(())
    }

    /// Attaches the files a message mentions with `@path` (`session.attach` with `mention`, so
    /// the daemon holds each to the session's folders and permission rules, in a remote
    /// session too). A word that names no file stays plain text, a folder is only named in the
    /// text, and a file the session may not read is reported and left unattached.
    async fn attach_mentions(
        &self,
        client: &mut Client,
        session_id: &str,
        text: &str,
    ) -> Vec<Attachment> {
        let mut attached = Vec::new();
        for path in mention_paths(text) {
            let result = client
                .call::<SessionAttach>(SessionAttachParams {
                    session_id: session_id.to_string(),
                    name: String::new(),
                    path: Some(path.clone()),
                    data: None,
                    mention: Some(true),
                })
                .await;
            match result {
                Ok(result) => attached.push(result.attachment),
                Err(error) => {
                    let reason = error.to_string();
                    if reason.contains("outside the workspace")
                        || reason.contains("permission rule")
                    {
                        println!("{}", dim(&format!("@{path} not attached: {reason}")));
                    }
                }
            }
        }
        attached
    }

    /// Sends a message: it starts a turn when the agent is idle and otherwise queues (or,
    /// steering, joins the running turn); the daemon's `message_queued` says which.
    async fn send(
        &mut self,
        client: &mut Client,
        session_id: &str,
        text: String,
        steer: bool,
        attachments: Vec<Attachment>,
    ) -> anyhow::Result<()> {
        client
            .call::<SessionSend>(SessionSendParams {
                session_id: session_id.to_string(),
                text,
                mode: steer.then_some(SendMode::Steer),
                agent_id: None,
                confirm_budget: None,
                attachments,
                // The user typed it at the prompt: a leading `/<skill>` is expanded.
                typed: true,
            })
            .await?;
        if !self.busy {
            self.busy = true;
            self.sent_while_idle = true;
        }
        Ok(())
    }

    /// The line for a started call; a call a program made is remembered, so its failure indents too.
    fn started(&mut self, tag: &str, call_id: String, summary: &str, nested: bool) -> String {
        if nested {
            self.program_calls.insert(call_id);
        }
        started_line(tag, summary, nested)
    }

    /// The line for a finished call: only a failure prints. A finish with no start is not known to
    /// be a program's (the event carries no parent), so it prints at the top level.
    fn finished(&mut self, tag: &str, call_id: &str, ok: bool, output: &str) -> Option<String> {
        let nested = self.program_calls.remove(call_id);
        (!ok).then(|| failed_line(tag, output, nested))
    }

    /// Prints one event. Subagent lines are prefixed with their task id.
    fn on_event(&mut self, AgentEvent { agent_id, event }: AgentEvent) {
        let root = agent_id == ROOT_AGENT;
        let tag = if root {
            String::new()
        } else {
            format!("[{agent_id}] ")
        };
        // Output of another kind never lands on a `thinking…` line still open.
        if thinking::closes_open_line(self.thinking_open, root, &event) {
            println!();
            self.thinking_open = false;
        }
        match event {
            SessionEvent::TurnStarted { text, .. } if root => {
                self.busy = true;
                if !std::mem::take(&mut self.sent_while_idle) {
                    println!("\n» {}", text.lines().next().unwrap_or_default());
                }
            }
            SessionEvent::TurnStarted { .. }
            | SessionEvent::ModelCallCompleted { .. }
            | SessionEvent::HarnessCallStarted { .. }
            | SessionEvent::HarnessCallCompleted { .. }
            | SessionEvent::ConversationLabelled { .. }
            | SessionEvent::ScopeEjected { .. }
            | SessionEvent::ConversationDeclassified {}
            | SessionEvent::BrowserHandoff { .. } => {}
            SessionEvent::HarnessAuthored {
                name,
                version,
                description,
                source,
                ..
            } => println!("\n{tag}{}", authored_block(&name, version, &description, &source)),
            SessionEvent::HarnessApproved {
                name,
                version,
                decision,
                authority,
                ..
            } => println!("\n{tag}{}", approval_line(&name, version, decision, &authority)),
            SessionEvent::ContextBreakdown {
                model,
                context_window,
                method,
                categories,
                cached_tokens,
                ..
            } if root => {
                self.latest = Some(Breakdown {
                    model,
                    context_window,
                    method,
                    categories,
                    cached_tokens,
                });
            }
            SessionEvent::ContextBreakdown { .. } => {}
            // Subagent replies arrive as their task report; only the root streams to the terminal.
            SessionEvent::TextDelta { text } if root => {
                print!("{text}");
                std::io::stdout().flush().ok();
            }
            SessionEvent::TextDelta { .. } => {}
            // Reasoning is one line (or, with --show-thinking, its text too); subagents' stay
            // out of the terminal, like their replies.
            SessionEvent::ThinkingDelta { .. } | SessionEvent::ThinkingFinished { .. } if root => {
                if let Some(output) = thinking::print_for(
                    self.show_thinking,
                    self.tty,
                    &mut self.thinking_open,
                    &event,
                ) {
                    print!("{output}");
                    std::io::stdout().flush().ok();
                }
            }
            SessionEvent::ThinkingDelta { .. } | SessionEvent::ThinkingFinished { .. } => {}
            SessionEvent::ToolStarted {
                call_id,
                summary,
                parent_call_id,
                ..
            } => println!(
                "\n{}",
                self.started(&tag, call_id, &summary, parent_call_id.is_some())
            ),
            SessionEvent::PermissionRequested {
                request_id,
                summary,
                options,
                suggested_rules,
                site,
                ..
            } => {
                self.asking.push_back(Asking::Permission {
                    site,
                    request_id,
                    summary: format!("{tag}{summary}"),
                    options,
                    rules: suggested_rules,
                });
                if self.asking.len() == 1 {
                    self.prompt();
                }
            }
            SessionEvent::PlanReviewRequested { request_id, plan } => {
                println!("\n{tag}Plan to review:\n{}", shown_plan(&plan));
                self.asking.push_back(Asking::Plan { request_id });
                if self.asking.len() == 1 {
                    self.prompt();
                }
            }
            SessionEvent::PlanReviewResolved { request_id } => {
                let was_first = matches!(
                    self.asking.front(),
                    Some(Asking::Plan { request_id: id }) if *id == request_id
                );
                self.asking.retain(|asking| {
                    !matches!(asking, Asking::Plan { request_id: id } if *id == request_id)
                });
                if was_first {
                    self.prompt();
                }
            }
            SessionEvent::QuestionsAsked {
                request_id,
                questions,
            } => {
                self.asking.push_back(Asking::Questions {
                    request_id,
                    tag,
                    questions,
                    answers: Vec::new(),
                });
                if self.asking.len() == 1 {
                    self.prompt();
                }
            }
            // Answered from another client: stop asking.
            SessionEvent::QuestionsAnswered { request_id } => {
                let was_first = matches!(
                    self.asking.front(),
                    Some(Asking::Questions { request_id: id, .. }) if *id == request_id
                );
                self.asking.retain(|asking| {
                    !matches!(asking, Asking::Questions { request_id: id, .. } if *id == request_id)
                });
                if was_first {
                    self.prompt();
                }
            }
            // The daemon took the request back unanswered: stop asking, and say why.
            SessionEvent::PermissionWithdrawn { request_id, reason } => {
                let was_first = matches!(
                    self.asking.front(),
                    Some(Asking::Permission { request_id: id, .. }) if *id == request_id
                );
                let had = self.asking.len();
                self.asking.retain(|asking| {
                    !matches!(asking, Asking::Permission { request_id: id, .. } if *id == request_id)
                });
                if self.asking.len() != had {
                    println!("\n{tag}Permission request withdrawn: {reason}");
                }
                if was_first {
                    self.prompt();
                }
            }
            SessionEvent::ToolFinished {
                call_id,
                ok,
                output,
                ..
            } => {
                if let Some(line) = self.finished(&tag, &call_id, ok, &output) {
                    println!("{line}");
                }
            }
            SessionEvent::PlanUpdated { plan } => {
                println!("\n{tag}Plan: {}", plan.goal);
                for step in plan.steps {
                    let mark = match step.status {
                        StepStatus::Done => "✓",
                        StepStatus::InProgress => "▸",
                        StepStatus::Blocked => "!",
                        StepStatus::Skipped => "–",
                        StepStatus::Pending => " ",
                    };
                    println!("  [{mark}] {}", step.title);
                }
            }
            SessionEvent::TaskSpawned {
                task_id,
                brief,
                model,
                title,
                ..
            } => println!(
                "\n{tag}→ {task_id} on {model}: {}",
                if title.is_empty() {
                    brief.lines().next().unwrap_or_default()
                } else {
                    title.as_str()
                }
            ),
            SessionEvent::TaskResumed {
                task_id,
                text,
                model,
                ..
            } => println!(
                "\n{tag}→ {task_id} resumed on {model}: {}",
                text.lines().next().unwrap_or_default()
            ),
            SessionEvent::TaskFinished {
                task_id,
                ok,
                cost_usd,
                ..
            } => {
                let cost = cost_usd.map_or(String::new(), |cost| format!(" (${cost:.4})"));
                let state = if ok { "finished" } else { "failed" };
                println!("\n← {task_id} {state}{cost}");
            }
            SessionEvent::TaskPaused { task_id, .. } => {
                println!("\n‖ {task_id} paused; /resume-agent continues it");
            }
            SessionEvent::WorkStopped {} => {
                println!("\n‖ session stopped; every agent halts at its next safe point");
            }
            SessionEvent::WorkResumed {} => println!("\n▶ session resumed"),
            SessionEvent::TurnCompleted {
                usage,
                cost_usd,
                steps,
                ..
            } if root => {
                let cost = cost_usd.map_or(String::new(), |cost| format!(", ${cost:.4}"));
                println!(
                    "\n[{} in ({} cached) / {} out tokens{cost}, {steps} model calls]",
                    usage.prompt_tokens, usage.cached_tokens, usage.completion_tokens
                );
                if self.context_summary
                    && let Some(breakdown) = &self.latest
                {
                    println!("{}", summary_line(breakdown));
                }
                self.turn_ended();
            }
            SessionEvent::TurnFailed {
                message, stopped, ..
            } if root => {
                if stopped == Some(imperium_protocol::session::StopCause::User) {
                    println!("\n{message}");
                } else {
                    println!("\nturn failed: {message}");
                }
                self.turn_ended();
            }
            SessionEvent::TurnCompleted { .. } => {}
            SessionEvent::TurnFailed {
                message,
                stopped: Some(imperium_protocol::session::StopCause::User),
                ..
            } => {
                println!("\n{tag}{message}");
            }
            SessionEvent::TurnFailed { message, .. } => println!("\n{tag}failed: {message}"),
            // Saved allow rules that are not applied are a warning: standard error says so too.
            SessionEvent::Notice { message }
                if message.starts_with(imperium_policy::permissions::RULES_NOT_APPLIED) =>
            {
                eprintln!("warning: {message}");
            }
            SessionEvent::Notice { message } => println!("\n{tag}note: {message}"),
            // These come only with `harness.task_scope` on.
            SessionEvent::ScopeOpened { id, title, .. } => {
                println!("\n{tag}· task {id}: {title}");
            }
            SessionEvent::ScopeClosed {
                id,
                ejected_tokens,
                summary_tokens,
            } if ejected_tokens > 0 => println!(
                "\n{tag}· task {id} set aside: {ejected_tokens} tokens kept as {summary_tokens}"
            ),
            SessionEvent::ScopeClosed { .. } => {}
            SessionEvent::ScopeRecalled { id, tokens } => {
                println!("\n{tag}· recalled task {id} ({tokens} tokens)");
            }
            SessionEvent::ItemsCulled {
                dropped,
                indexed,
                tokens,
                ..
            } => println!(
                "\n{tag}· culled results: {dropped} dropped, {indexed} indexed, {tokens} tokens"
            ),
            SessionEvent::CompactionFallback { reason } => {
                println!("\n{tag}note: compacting the plain way: {reason}");
            }
            SessionEvent::MemoryUsed { names } => {
                println!("\n{tag}· recalled {}", names.join(", "));
            }
            SessionEvent::MemorySaved { name, scope } => {
                println!("\n{tag}· saved memory {name} ({scope})");
            }
            SessionEvent::ContextManifest {
                role,
                items,
                documentation,
            } => {
                let required = items.iter().filter(|item| item.required).count();
                println!(
                    "\n{tag}· context for {role}: {required} required, {} documentation pointers",
                    documentation.len()
                );
            }
            SessionEvent::Paused {
                reason,
                cause: PauseCause::Load | PauseCause::Deferred,
                ..
            } => println!(
                "
{tag}· background work waiting: {reason}"
            ),
            SessionEvent::Paused {
                until_unix_ms,
                reason,
                ..
            } => {
                let until = chrono::DateTime::from_timestamp_millis(
                    i64::try_from(until_unix_ms).unwrap_or(0),
                )
                .map(|time| {
                    time.with_timezone(&chrono::Local)
                        .format("%H:%M")
                        .to_string()
                })
                .unwrap_or_default();
                println!("\n{tag}· usage limit; waiting until {until} ({reason})");
            }
            SessionEvent::Resumed {} => println!("\n{tag}· resuming"),
            SessionEvent::LocalModelWaiting {
                model,
                reason,
                slots_in_use,
                ..
            } => {
                let why = match reason {
                    LocalWaitReason::Loading => "loading it",
                    LocalWaitReason::GrowingPool => "growing its KV cache",
                    LocalWaitReason::KvRoom => "waiting for room in its KV cache",
                    LocalWaitReason::Slot => "waiting for a context slot",
                    LocalWaitReason::OtherModel => "waiting for another model",
                    LocalWaitReason::MakingRoom => "making room on the GPU",
                    LocalWaitReason::SavingContext => "saving the context of a model swapped out",
                    LocalWaitReason::RestoringContext => "restoring its context",
                };
                match slots_in_use {
                    Some(count) if reason == LocalWaitReason::Slot => {
                        println!("\n{tag}· {model}: {why}: {count} in use");
                    }
                    _ => println!("\n{tag}· {model}: {why}"),
                }
            }
            SessionEvent::StatusChanged { .. } => {}
            SessionEvent::MediaCreated { path, kind, .. } => {
                println!("\n{tag}· created {kind}: {path}");
            }
            SessionEvent::BrowserView { url, title, .. } => {
                println!("\n{tag}· browser: {title} ({url})");
            }
            SessionEvent::BrowserControl { user } => {
                let who = if user {
                    "you drive"
                } else {
                    "the agent drives"
                };
                println!("\n{tag}· browser: {who}");
            }
            SessionEvent::PreviewChanged { url, .. } => match url {
                Some(url) => println!("\n{tag}· preview: {url}"),
                None => println!("\n{tag}· preview closed"),
            },
            SessionEvent::ContextLoaded { references } => {
                println!("\n{tag}· loaded {}", references.join(", "));
            }
            SessionEvent::ExtensionLoaded { kind, name, tools } => match kind {
                ExtensionKind::Skill => println!("\n{tag}· loaded skill {name}"),
                ExtensionKind::Plugin => {
                    println!("\n{tag}· activated plugin {name} ({} tools)", tools.len());
                }
            },
            SessionEvent::ToolsLoaded { names, via } => {
                let how = match via {
                    imperium_protocol::session::ToolLoadVia::Search => "looked up tools",
                    imperium_protocol::session::ToolLoadVia::Call => "ran through call_tool",
                };
                println!("\n{tag}· {how}: {}", names.join(", "));
            }
            SessionEvent::MessageQueued { id, text, steer } => {
                let first = text.lines().next().unwrap_or_default();
                if steer {
                    println!("\n{tag}· steering {id} joins the running turn: {first}");
                } else {
                    println!("\n{tag}· queued {id}: {first}");
                }
            }
            SessionEvent::Steered { id, paused, .. } => {
                if paused.is_empty() {
                    println!("\n{tag}· steering {id} delivered");
                } else {
                    println!(
                        "\n{tag}· steering {id} delivered; paused {}",
                        paused.join(", ")
                    );
                }
            }
            SessionEvent::ModelSuggestion {
                id,
                repo,
                quant,
                size_bytes,
                fit,
                reason,
                ..
            } => {
                println!(
                    "\n{tag}· suggestion: download {repo} ({quant}, {:.1} GB, fits: {fit}) because \
                     {reason}.\n  /download to get it, /dismiss for not now, /never to stop \
                     suggesting downloads.",
                    size_bytes as f64 / 1e9
                );
                self.suggestion = Some(id);
            }
            SessionEvent::ModelSuggestionUpdate {
                state,
                model,
                message,
                ..
            } => match state.as_str() {
                "ready" => println!(
                    "\n{tag}· the suggested model is ready: /model {} switches to it",
                    model.unwrap_or_default()
                ),
                "failed" | "cancelled" => println!(
                    "\n{tag}· the suggested download {state}: {}",
                    message.unwrap_or_default()
                ),
                _ => {}
            },
            SessionEvent::CompactionStarted { model } => {
                println!("\n{tag}· compacting the conversation for {model}");
            }
            SessionEvent::KnowledgeChanged {
                agent_id,
                card,
                retired,
            } => match card {
                Some(card) if !retired && card.questions == 0 && card.usage.prompt_tokens == 0 => {
                    println!(
                        "\n{tag}· {agent_id} is kept as a knowledge agent: {}",
                        card.topic
                    );
                }
                None if retired => println!("\n{tag}· {agent_id} is no longer kept as knowledge"),
                _ => {}
            },
            SessionEvent::QuestionAsked { from, to, text, .. } => {
                println!(
                    "\n{tag}· {from} asks {to}: {}",
                    text.lines().next().unwrap_or_default()
                );
            }
            SessionEvent::QuestionAnswered {
                outcome,
                question_id,
                ..
            } => println!("\n{tag}· question {question_id} ended: {outcome:?}"),
            // This client prints the result of its own /model and /compact, and lists the
            // queue on /queue.
            SessionEvent::ModelChanged { .. }
            | SessionEvent::ContextCompacted { .. }
            | SessionEvent::QueueChanged { .. }
            // Nothing sends these yet; a client that shows plan reviews or resolved requests
            // handles them.
            | SessionEvent::PermissionResolved { .. }
            | SessionEvent::PlanReviewRequested { .. }
            | SessionEvent::PlanReviewResolved { .. } => {}
            // A model's words: printed as plain text, control characters dropped.
            SessionEvent::EscalationQuestion(asked) => {
                println!("\n{tag}Consul asks: {}", plain(&asked.question));
            }
            SessionEvent::EscalationHandback(back) => {
                let status = serde_json::to_value(back.status).unwrap_or_default();
                println!(
                    "\n{tag}note: Consul handed the task back: {}",
                    status.as_str().unwrap_or("done")
                );
            }
            // Escalation's ledger; a notice tells of a takeover or a skip.
            SessionEvent::AgentRejected { .. }
            | SessionEvent::CriticStarted { .. }
            | SessionEvent::CriticVerdict { .. }
            | SessionEvent::EscalationTakeover(_)
            | SessionEvent::EscalationSkipped(_) => {}
        }
    }

    fn turn_ended(&mut self) {
        self.busy = false;
        self.sent_while_idle = false;
        self.asking.clear();
        self.prompt();
    }
}

/// A chat command that the client handles rather than sending as a message.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// `/context`: the latest context breakdown.
    Context,
    /// `/queue`: the messages waiting for the agent.
    Queue,
    /// `/steer <text>`: a message for the running turn.
    Steer(String),
    /// `/init [guidance]`: the agent analyses the project and writes or updates `AGENTS.md`.
    Init(Option<String>),
    /// `/code-review` or `/security-review` with their arguments (an effort level, a target).
    Review(BuiltinCommand, String),
    /// `/files [text]`: the session's files and folders that match, as `@` mentions find them.
    Files(String),
    /// `/blocked [approve <number>]`: the calls auto mode blocked, or a yes to one of them.
    Blocked(Option<usize>),
    /// `/agents`: the session's agents and their kept state.
    Agents,
    /// `/resume-agent <id> <text>`: a follow-up for a finished subagent.
    ResumeAgent(String, String),
    /// `/ask <agent> <question>`: asks a knowledge agent, as `ask_agent` does.
    Ask(String, String),
    /// `/keep <id> <topic>`: keeps a finished subagent as a knowledge agent.
    Keep(String, String),
    /// `/retire <id>`: makes a knowledge agent an ordinary subagent again.
    Retire(String),
    /// `/download`, `/dismiss`, or `/never`: the answer to a model download suggestion, as
    /// `session.suggestion_respond` names it.
    Suggestion(&'static str),
    Control(Control),
    /// `/rewind`: the session's checkpoints. `/rewind <n> [files|conversation|both]`: rewinds
    /// to checkpoint `n` (both by default).
    Rewind(Option<(u32, RewindMode)>),
    /// `/branch [title]`: continue in a copy of the conversation as it is now.
    Branch(Option<String>),
    /// `/merge [--dry-run]`: in a branch with a worktree of its own, show what merging it into
    /// the session it was branched from would change, then (without `--dry-run`) ask.
    Merge {
        dry_run: bool,
    },
    /// `/compare <model> <model> [...] -- <message>`: the message on each model.
    Compare(Vec<String>, String),
    /// `/pick <n>`: keep branch `n` of the latest comparison.
    Pick(usize),
    /// A command typed in the wrong shape: its usage, printed instead of sending the line.
    Usage(&'static str),
    /// `/diff [n]`: what the session changed since its first checkpoint (or checkpoint `n`).
    Diff(Option<u32>),
}

const COMPARE_USAGE: &str =
    "Usage: /compare <model> <model> [<model> <model>] -- <message> (two to four models)";
const ASK_USAGE: &str =
    "Usage: /ask <agent id or title> <question> (a knowledge agent; see /agents)";
const KEEP_USAGE: &str =
    "Usage: /keep <id> <topic> (keeps a finished read-only subagent as a knowledge agent)";
const RETIRE_USAGE: &str = "Usage: /retire <id> (a knowledge agent)";
const MERGE_USAGE: &str = "Usage: /merge [--dry-run] (in a branch made with a worktree)";
const PICK_USAGE: &str = "Usage: /pick <n> (the number of a branch from the latest /compare)";

/// `/compare <model> <model> [...] -- <message>`: two to four models, then the message.
fn compare_command(rest: &str) -> Option<Command> {
    let (models, message) = rest.split_once("--")?;
    let models: Vec<String> = models.split_whitespace().map(str::to_string).collect();
    let message = message.trim();
    ((2..=4).contains(&models.len()) && !message.is_empty())
        .then(|| Command::Compare(models, message.to_string()))
}

/// `/rewind`, `/rewind <n>`, or `/rewind <n> <mode>`; `None` when malformed.
fn rewind_command(rest: &str) -> Option<Option<(u32, RewindMode)>> {
    let mut words = rest.split_whitespace();
    let Some(number) = words.next() else {
        return Some(None);
    };
    let number = number.trim_start_matches('#').parse().ok()?;
    let mode = match words.next() {
        None | Some("both") => RewindMode::Both,
        Some("files") => RewindMode::Files,
        Some("conversation") => RewindMode::Conversation,
        Some(_) => return None,
    };
    words.next().is_none().then_some(Some((number, mode)))
}

/// The checkpoints as `/rewind` lists them.
fn describe_checkpoints(result: &SessionCheckpointsResult) -> String {
    if !result.available {
        return format!(
            "No checkpoints: {}.\n",
            result.reason.as_deref().unwrap_or("not available")
        );
    }
    if result.checkpoints.is_empty() {
        return "No checkpoints yet: one is recorded before each turn that changes files.\n".into();
    }
    let mut out = String::new();
    for checkpoint in &result.checkpoints {
        let what = if checkpoint.kind == "rewind" {
            "(the files before a rewind)".to_string()
        } else {
            let line = checkpoint.prompt.lines().next().unwrap_or_default();
            let shown = imperium_api::truncate_chars(line, 70);
            format!("before \"{shown}\"")
        };
        out.push_str(&format!("  #{} {what}\n", checkpoint.number));
    }
    out.push_str(
        "/rewind <n> puts the files and the conversation back (the conversation in a new \
         session); add files or conversation for one of them.\n",
    );
    out
}

/// What a rewind did, as `/rewind <n>` reports it.
fn describe_rewind(result: &SessionRewindResult) -> String {
    let mut out = String::new();
    if let Some(undo) = result.undo_checkpoint {
        out.push_str(&format!(
            "Files rewound: {} restored, {} removed. /rewind {undo} files undoes it.\n",
            result.restored.len(),
            result.removed.len()
        ));
    }
    if let Some(session) = &result.session_id {
        out.push_str(&format!(
            "Conversation rewound into session {session}; continuing there.\n"
        ));
        if let Some(prompt) = result.prompt.as_deref().filter(|p| !p.is_empty()) {
            out.push_str(&format!("The rewound message was: {prompt}\n"));
        }
    }
    out
}

/// Whether a dry run found files to merge and nothing in the way.
fn mergeable(result: &SessionMergeResult) -> bool {
    result.nothing_to_merge.is_none()
        && result.repos.iter().any(|repo| !repo.changed.is_empty())
        && result.repos.iter().all(|repo| {
            repo.conflicts.is_empty() && repo.skipped_secrets.is_empty() && repo.error.is_none()
        })
}

/// What `/merge` prints: per repository the files that change, conflict, or are secrets, and
/// for a merge that was made, how to undo it.
fn describe_merge(result: &SessionMergeResult, dry_run: bool) -> String {
    let mut out = String::new();
    if let Some(reason) = &result.nothing_to_merge {
        out.push_str(&format!("Nothing to merge: {reason}.\n"));
    }
    for repo in &result.repos {
        out.push_str(&format!("{}\n", repo.repo));
        if let Some(error) = &repo.error {
            out.push_str(&format!("  could not be merged: {error}\n"));
        }
        for (label, files) in [
            ("changes", &repo.changed),
            ("conflicts", &repo.conflicts),
            ("secret file, never merged", &repo.skipped_secrets),
            ("submodule, not moved", &repo.skipped_submodules),
        ] {
            for file in files {
                out.push_str(&format!("  {label}: {file}\n"));
            }
        }
    }
    if dry_run && !mergeable(result) && result.nothing_to_merge.is_none() {
        out.push_str("Nothing was written: resolve the above first.\n");
    }
    if result.merged {
        let files: usize = result.repos.iter().map(|repo| repo.changed.len()).sum();
        out.push_str(&format!("Merged {files} files."));
        if let Some(checkpoint) = result.checkpoint {
            out.push_str(&format!(
                " /rewind {checkpoint} files in the source session undoes it."
            ));
        }
        out.push('\n');
    }
    out
}

/// The session's changes as `/diff` prints them: a unified diff per file.
fn describe_review(review: &SessionReviewResult) -> String {
    if !review.available {
        return format!(
            "No review: {}.\n",
            review.reason.as_deref().unwrap_or("not available")
        );
    }
    if review.files.is_empty() {
        return "The session has changed no files since its first checkpoint.\n".into();
    }
    let several = review.repos.len() > 1;
    let mut out = String::new();
    for file in &review.files {
        let shown = if several {
            format!("{}/{}", file.repo, file.path)
        } else {
            file.path.clone()
        };
        let (old, new) = match file.status.as_str() {
            "added" => ("/dev/null".to_string(), format!("b/{shown}")),
            "deleted" => (format!("a/{shown}"), "/dev/null".to_string()),
            _ => (format!("a/{shown}"), format!("b/{shown}")),
        };
        out.push_str(&format!("--- {old}\n+++ {new}\n"));
        if file.binary {
            out.push_str("Binary or large file changed\n");
        }
        for hunk in &file.hunks {
            out.push_str(&hunk.header);
            out.push('\n');
            for line in &hunk.lines {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

const BLOCKED_USAGE: &str = "Usage: /blocked, or /blocked approve <number from the list>";

/// The blocked calls, newest first, numbered for `/blocked approve`.
fn describe_blocks(blocks: &[BlockedCall]) -> String {
    if blocks.is_empty() {
        return "Auto mode has blocked no call that is still listed.\n".into();
    }
    // The arguments and reasons are a model's text: no control characters reach the terminal.
    let plain = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(200)
            .collect()
    };
    blocks
        .iter()
        .enumerate()
        .map(|(at, block)| {
            format!(
                "{}. {} {}\n   {}\n",
                at + 1,
                plain(&block.tool),
                plain(&block.arguments),
                plain(&block.reason)
            )
        })
        .collect()
}

fn command(text: &str) -> Option<Command> {
    if text == "/branch" || text.starts_with("/branch ") {
        let title = text["/branch".len()..].trim();
        return Some(Command::Branch(
            (!title.is_empty()).then(|| title.to_string()),
        ));
    }
    if text == "/merge" || text.starts_with("/merge ") {
        return Some(match text["/merge".len()..].trim() {
            "" => Command::Merge { dry_run: false },
            "--dry-run" => Command::Merge { dry_run: true },
            _ => Command::Usage(MERGE_USAGE),
        });
    }
    if text == "/compare" || text.starts_with("/compare ") {
        return Some(
            compare_command(&text["/compare".len()..]).unwrap_or(Command::Usage(COMPARE_USAGE)),
        );
    }
    if text == "/pick" || text.starts_with("/pick ") {
        return Some(
            text["/pick".len()..]
                .trim()
                .trim_start_matches('#')
                .parse()
                .ok()
                .map_or(Command::Usage(PICK_USAGE), Command::Pick),
        );
    }
    if text == "/diff" {
        return Some(Command::Diff(None));
    }
    if let Some(since) = text.strip_prefix("/diff ") {
        return since
            .trim()
            .trim_start_matches('#')
            .parse()
            .ok()
            .map(|since| Command::Diff(Some(since)));
    }
    if text == "/rewind" || text.starts_with("/rewind ") {
        return rewind_command(&text["/rewind".len()..]).map(Command::Rewind);
    }
    if text == "/init" || text.starts_with("/init ") {
        let guidance = text["/init".len()..].trim();
        return Some(Command::Init(
            (!guidance.is_empty()).then(|| guidance.to_string()),
        ));
    }
    for (name, command) in [
        ("/code-review", BuiltinCommand::CodeReview),
        ("/security-review", BuiltinCommand::SecurityReview),
    ] {
        if text == name || text.starts_with(&format!("{name} ")) {
            return Some(Command::Review(
                command,
                text[name.len()..].trim().to_string(),
            ));
        }
    }
    if text == "/files" || text.starts_with("/files ") {
        return Some(Command::Files(text["/files".len()..].trim().to_string()));
    }
    match text {
        "/context" => return Some(Command::Context),
        "/queue" => return Some(Command::Queue),
        "/agents" => return Some(Command::Agents),
        "/download" => return Some(Command::Suggestion("download")),
        "/dismiss" => return Some(Command::Suggestion("dismiss")),
        "/never" => return Some(Command::Suggestion("never")),
        _ => {}
    }
    if text == "/blocked" || text.starts_with("/blocked ") {
        let rest = text["/blocked".len()..].trim();
        if rest.is_empty() {
            return Some(Command::Blocked(None));
        }
        return Some(
            rest.strip_prefix("approve ")
                .and_then(|number| number.trim().parse().ok())
                .map_or(Command::Usage(BLOCKED_USAGE), |number| {
                    Command::Blocked(Some(number))
                }),
        );
    }
    if let Some(steer) = text.strip_prefix("/steer ") {
        let steer = steer.trim();
        return (!steer.is_empty()).then(|| Command::Steer(steer.to_string()));
    }
    for (prefix, usage) in [
        ("/ask", ASK_USAGE),
        ("/keep", KEEP_USAGE),
        ("/retire", RETIRE_USAGE),
    ] {
        if text == prefix || text.starts_with(&format!("{prefix} ")) {
            let (first, others) = agent_and_rest(&text[prefix.len()..]);
            return Some(match prefix {
                "/retire" if !first.is_empty() && others.is_empty() => {
                    Command::Retire(first.to_string())
                }
                "/ask" if !first.is_empty() && !others.is_empty() => {
                    Command::Ask(first.to_string(), others.to_string())
                }
                "/keep" if !first.is_empty() && !others.is_empty() => {
                    Command::Keep(first.to_string(), others.to_string())
                }
                _ => Command::Usage(usage),
            });
        }
    }
    if let Some(rest) = text.strip_prefix("/resume-agent ") {
        let (agent_id, follow_up) = rest.trim().split_once(char::is_whitespace)?;
        let follow_up = follow_up.trim();
        return (!follow_up.is_empty())
            .then(|| Command::ResumeAgent(agent_id.to_string(), follow_up.to_string()));
    }
    control_command(text).map(Command::Control)
}

/// Most matches `/files` shows.
const FILES_SHOWN: u32 = 20;
/// Most files one message may attach (the protocol's limit).
const MAX_MENTIONS: usize = 20;

/// The paths a message mentions: each `@path` (or `@"a path with spaces"`) that starts a word,
/// without the punctuation that ends a sentence, once each and at most [`MAX_MENTIONS`].
fn mention_paths(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found: Vec<String> = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] != '@' || (at > 0 && !chars[at - 1].is_whitespace()) {
            at += 1;
            continue;
        }
        let mut end = at + 1;
        let path: String = if chars.get(end) == Some(&'"') {
            let start = end + 1;
            end = start;
            while end < chars.len() && chars[end] != '"' {
                end += 1;
            }
            if end >= chars.len() {
                at += 1;
                continue;
            }
            let quoted = chars[start..end].iter().collect();
            end += 1;
            quoted
        } else {
            while end < chars.len() && !chars[end].is_whitespace() {
                end += 1;
            }
            chars[at + 1..end]
                .iter()
                .collect::<String>()
                .trim_end_matches([',', '.', ';', ':', '!', '?', ')'])
                .to_string()
        };
        if !path.is_empty() && !found.contains(&path) && found.len() < MAX_MENTIONS {
            found.push(path);
        }
        at = end;
    }
    found
}

/// The matches of `/files`, one per line (a folder ends in `/`).
fn describe_files(files: &[SessionFile], truncated: bool) -> String {
    if files.is_empty() {
        return "No files match.\n".into();
    }
    let mut out = String::new();
    for file in files {
        out.push_str(&file.relative);
        if file.directory {
            out.push('/');
        }
        out.push('\n');
    }
    if truncated {
        out.push_str("More match: type more of the name to narrow the list.\n");
    }
    out.push_str("Mention one in a message as @path to attach it.\n");
    out
}

/// The agents as `/agents` prints them.
fn describe_agents(agents: &[AgentSummary]) -> String {
    let mut out = String::new();
    for agent in agents {
        let status = match agent.status {
            AgentStatus::Running => "running",
            AgentStatus::Idle => "idle",
            AgentStatus::Failed => "failed",
            AgentStatus::Interrupted => "interrupted",
            AgentStatus::Paused => "paused",
        };
        let resumable = if agent.resumable && agent.status != AgentStatus::Running {
            ", resumable"
        } else {
            ""
        };
        let cost = agent
            .cost_usd
            .map_or(String::new(), |cost| format!(", ${cost:.4}"));
        let title = if agent.agent_id == ROOT_AGENT {
            "the session's agent"
        } else {
            agent.title.as_str()
        };
        out.push_str(&format!(
            "  {} ({status}{resumable}) {} · {} turns{cost}: {title}\n",
            agent.agent_id, agent.model, agent.turns
        ));
        if let Some(card) = &agent.knowledge {
            out.push_str(&describe_knowledge(card));
        }
    }
    if agents.iter().any(|agent| agent.agent_id != ROOT_AGENT) {
        out.push_str("  /resume-agent <id> <text> gives a finished subagent a follow-up.\n");
        out.push_str(
            "  /keep <id> <topic> keeps a finished reader as a knowledge agent; /ask <id> <question> asks one; /retire <id> ends it.\n",
        );
    } else {
        out.push_str("  No subagents yet.\n");
    }
    out
}

/// A knowledge agent's card as `/agents` prints it under the agent's line.
fn describe_knowledge(card: &KnowledgeCard) -> String {
    let status = match card.status {
        KnowledgeStatus::Ready => "ready".to_string(),
        KnowledgeStatus::Answering => format!("answering, {} waiting", card.queued),
        KnowledgeStatus::Busy => "busy with a follow-up".to_string(),
    };
    let stale = card.sources.iter().filter(|source| source.stale).count();
    let sources = card.sources.len() + card.more_sources as usize;
    let mut parts = vec![
        format!("knowledge: {} ({status})", card.topic),
        if stale > 0 {
            format!("{sources} sources, {stale} changed")
        } else {
            format!("{sources} sources")
        },
        format!("{} questions", card.questions),
    ];
    if let Some(cost) = &card.est_question_cost {
        parts.push(format!("about {} tokens a question", cost.tokens));
    }
    if let Some(ratio) = card.last_cached_ratio {
        parts.push(format!("{:.0} % cached last time", ratio * 100.0));
    }
    if card.untrusted.web {
        parts.push("holds web material".into());
    }
    if card.untrusted.tools {
        parts.push("holds tool results".into());
    }
    format!("      {}\n", parts.join(" · "))
}

/// An answer to `/ask`, with the marks it carries.
fn describe_answer(result: &SessionAgentAskResult) -> String {
    let mut out = match result.outcome {
        QuestionOutcome::Answered => format!("{}\n", result.answer),
        other => format!("The question ended ({other:?}): {}\n", result.answer),
    };
    let marks: Vec<&str> = [
        (
            result.degraded,
            "degraded: its sources changed since it read them",
        ),
        (result.untrusted_web, "may hold web material"),
        (result.untrusted_tools, "may hold tool results"),
    ]
    .into_iter()
    .filter_map(|(set, mark)| set.then_some(mark))
    .collect();
    if !marks.is_empty() {
        out.push_str(&format!("({})\n", marks.join("; ")));
    }
    out
}

/// Splits `/ask`'s argument into the agent (a word, or a title in double quotes) and the rest.
fn agent_and_rest(text: &str) -> (&str, &str) {
    let text = text.trim();
    if let Some(quoted) = text.strip_prefix('"')
        && let Some((title, rest)) = quoted.split_once('"')
    {
        return (title.trim(), rest.trim());
    }
    text.split_once(char::is_whitespace)
        .map_or((text, ""), |(first, rest)| (first, rest.trim()))
}

/// The queue as `/queue` prints it.
fn describe_queue(messages: &[QueuedMessage]) -> String {
    if messages.is_empty() {
        return "Nothing is queued.\n".into();
    }
    let mut out = String::new();
    for message in messages {
        let kind = if message.steer { " (steering)" } else { "" };
        out.push_str(&format!(
            "  {}{kind}: {}\n",
            message.id,
            message.text.lines().next().unwrap_or_default()
        ));
    }
    out
}

/// A chat command that controls the session rather than messaging it.
#[derive(Debug, PartialEq, Eq)]
enum Control {
    /// `/model <id>`: switch the session's model.
    SetModel(String),
    /// `/effort <level>`: how hard a model that can reason thinks.
    SetEffort(String),
    /// `/mode <mode>`: how the session's actions are approved.
    SetMode(String),
    /// `/compact`: summarise older turns now.
    Compact,
    /// `/add-dir <folder>`: open a folder to this session's file tools until it ends.
    AddDirectory(String),
    /// `/mode chat` or `/mode code`: the session's mode (the native loop, or the code harness).
    SetSessionMode(imperium_protocol::methods::SessionMode),
    /// `/harness <name>`: the loop the root agent runs from the next turn (`native`, a profile,
    /// a package or a `.ratio` file).
    SetHarness(String),
}

fn control_command(text: &str) -> Option<Control> {
    if text == "/compact" {
        return Some(Control::Compact);
    }
    if let Some(path) = text.strip_prefix("/add-dir ") {
        let path = path.trim();
        return (!path.is_empty()).then(|| Control::AddDirectory(path.to_string()));
    }
    if let Some(effort) = text.strip_prefix("/effort ") {
        let effort = effort.trim();
        return (!effort.is_empty()).then(|| Control::SetEffort(effort.to_ascii_lowercase()));
    }
    let harness = text
        .strip_prefix("/profile ")
        .or_else(|| text.strip_prefix("/harness "));
    if let Some(name) = harness {
        let name = name.trim();
        return (!name.is_empty()).then(|| Control::SetHarness(name.to_string()));
    }
    if let Some(mode) = text.strip_prefix("/mode ") {
        let mode = mode.trim().to_ascii_lowercase();
        // `chat` and `code` are the session's mode; every other value is a permission mode.
        if let Ok(session_mode) = mode.parse() {
            return Some(Control::SetSessionMode(session_mode));
        }
        return (!mode.is_empty()).then_some(Control::SetMode(mode));
    }
    let model = text.strip_prefix("/model ")?.trim();
    (!model.is_empty()).then(|| Control::SetModel(model.to_string()))
}

/// `path` against this process's folder: the daemon's differs, so it takes absolute paths only.
fn absolute_folder(path: &str) -> String {
    if path.starts_with('~') {
        return path.to_string();
    }
    std::path::absolute(path).map_or_else(|_| path.to_string(), |full| full.display().to_string())
}

/// One line on an effort change, saying when the model cannot use it.
/// What `/model` prints before a hosted model reads a local session. The daemon's text is
/// shown as plain text, without control characters.
fn describe_preview(
    preview: &imperium_protocol::methods::HostedPreview,
    spec: &str,
    flags: &str,
) -> String {
    let plain = |text: &str| text.replace(char::is_control, " ");
    let mut text = String::from("Before a hosted model reads this local session:\n");
    for line in &preview.lines {
        text.push_str(&format!("  {}\n", plain(line)));
    }
    text.push_str(&format!(
        "To use it: /model {}{flags} --confirm {}\nDo nothing to stay local.",
        plain(spec),
        plain(&preview.token)
    ));
    text
}

fn describe_effort(effort: &str, sent: Option<&str>, reasoning: bool) -> String {
    if reasoning {
        match sent {
            Some(sent) => format!(
                "Reasoning effort set to {effort}; this model does not know that level and is \
                 sent {sent}."
            ),
            None => format!("Reasoning effort set to {effort}."),
        }
    } else {
        format!(
            "Reasoning effort set to {effort}; the session's model cannot reason, so it applies \
             once the session is on one that can."
        )
    }
}

/// One line on a permission-mode change, saying what the mode does.
fn describe_mode(mode: &str) -> String {
    let what = match mode {
        "ask" => "every write, edit, and command asks, whatever the allow rules say",
        "accept_edits" => "file edits run without asking; commands follow the rules",
        "auto" => "a classifier decides the calls that would ask; when it is unsure, you are asked",
        "plan" => "agents only read and plan; writes and commands are refused",
        "full" => "everything runs without asking except what deny rules or the safety floor stop",
        _ => "writes, edits, and commands ask unless a rule allows them",
    };
    format!("Permission mode set to {mode}: {what}.")
}

/// One line on a model switch or compaction: `Switched to x:y; compacted 30.1k -> 9.2k tokens
/// (12 messages summarised by x:z).`
fn describe_fit(switched: bool, model: &str, fit: Option<&ContextFit>) -> String {
    let head = if switched {
        format!("Switched to {model}")
    } else {
        format!("Context of {model}")
    };
    let Some(fit) = fit else {
        return format!("{head}.");
    };
    let tokens = |tokens: u64| short(i64::try_from(tokens).unwrap_or(i64::MAX));
    match &fit.compaction {
        Some(compaction) => format!(
            "{head}; compacted {} -> {} tokens ({} messages summarised by {}).",
            tokens(compaction.before_tokens),
            tokens(compaction.after_tokens),
            compaction.summarised_messages,
            compaction.summary_model
        ),
        None => match fit.budget {
            // A switch is estimated: the model is loaded and the conversation fitted to it when
            // the next message is sent.
            Some(budget) if switched && fit.tokens > budget => format!(
                "{head}; the conversation (about {} tokens) is over its budget of {} tokens, so \
                 older turns are compacted when you send the next message.",
                tokens(fit.tokens),
                tokens(budget)
            ),
            Some(budget) if switched => format!(
                "{head}; the conversation (about {} tokens) fits its budget of {} tokens.",
                tokens(fit.tokens),
                tokens(budget)
            ),
            Some(budget) => format!(
                "{head}; the conversation ({} tokens) fits its budget of {} tokens; nothing \
                 older to compact.",
                tokens(fit.tokens),
                tokens(budget)
            ),
            None => format!(
                "{head}; its context window is unknown, so the conversation ({} tokens) was \
                 not checked.",
                tokens(fit.tokens)
            ),
        },
    }
}

/// The root agent's latest context breakdown: what its last model call read.
struct Breakdown {
    model: String,
    context_window: Option<u64>,
    method: TokenCountMethod,
    categories: Vec<ContextCategory>,
    cached_tokens: u64,
}

impl Breakdown {
    /// Tokens the request held: the categories add up to the provider's count when it gave one.
    fn used(&self) -> i64 {
        self.categories.iter().map(|category| category.tokens).sum()
    }
}

/// A token count as `12.3k`, `1.2M`, or as is below a thousand.
fn short(tokens: i64) -> String {
    let magnitude = tokens.unsigned_abs() as f64;
    if magnitude >= 1e6 {
        format!("{:.1}M", tokens as f64 / 1e6)
    } else if magnitude >= 1e3 {
        format!("{:.1}k", tokens as f64 / 1e3)
    } else {
        tokens.to_string()
    }
}

fn method_words(method: TokenCountMethod) -> &'static str {
    match method {
        TokenCountMethod::Exact => "exact, counted with the model's tokenizer",
        TokenCountMethod::Calibrated => "calibrated to the provider's count",
        TokenCountMethod::Estimated => "estimated; the provider reported no usage",
    }
}

/// One line for after a turn: `[context: 12.3k / 32.8k tokens (38%), exact]`.
fn summary_line(breakdown: &Breakdown) -> String {
    let used = breakdown.used();
    let method = match breakdown.method {
        TokenCountMethod::Exact => "exact",
        TokenCountMethod::Calibrated => "calibrated",
        TokenCountMethod::Estimated => "estimated",
    };
    match breakdown.context_window {
        Some(window) if window > 0 => format!(
            "[context: {} / {} tokens ({:.0}%), {method}]",
            short(used),
            short(i64::try_from(window).unwrap_or(i64::MAX)),
            used as f64 * 100.0 / window as f64
        ),
        _ => format!(
            "[context: {} tokens, window unknown, {method}]",
            short(used)
        ),
    }
}

/// The breakdown as a bar (used against free) and a table of categories with their share of the
/// window.
fn render_breakdown(breakdown: &Breakdown) -> String {
    const WIDTH: usize = 40;
    let used = breakdown.used();
    let window = breakdown
        .context_window
        .filter(|window| *window > 0)
        .map(|window| i64::try_from(window).unwrap_or(i64::MAX));
    let mut out = format!(
        "\nContext of {}: {}",
        breakdown.model,
        summary_line(breakdown)
    );
    out.push('\n');
    if let Some(window) = window {
        let filled = usize::try_from((used.clamp(0, window) * WIDTH as i64) / window).unwrap_or(0);
        out.push_str(&format!(
            "[{}{}]\n",
            "█".repeat(filled),
            "·".repeat(WIDTH - filled)
        ));
    }
    let share = |tokens: i64| {
        window.map_or(String::new(), |window| {
            format!("{:>6.1}%", tokens as f64 * 100.0 / window as f64)
        })
    };
    for category in &breakdown.categories {
        out.push_str(&format!(
            "  {:<30}{:>10}{}\n",
            category.label,
            category.tokens,
            share(category.tokens)
        ));
    }
    if let Some(window) = window {
        let free = (window - used).max(0);
        out.push_str(&format!(
            "  {:<30}{:>10}{}\n",
            "Free space",
            free,
            share(free)
        ));
    }
    out.push_str(&format!(
        "  {} cached of the prompt; {}.\n",
        breakdown.cached_tokens,
        method_words(breakdown.method)
    ));
    out
}

/// One `model.residency` move on one line: what moved, and why.
fn residency_line(moved: &ModelResidency) -> String {
    let model = moved.model_id.as_deref().unwrap_or("?");
    let holder = moved.holder.as_deref().unwrap_or("an agent");
    // What was done, what would have been, and to what.
    let (done, verb, what) = match moved.action.as_str() {
        "load" => ("loaded", "load", model.to_string()),
        "unload" => ("unloaded", "unload", model.to_string()),
        "save_slot" => ("saved", "save", format!("{holder}'s context on {model}")),
        "restore_slot" => (
            "restored",
            "restore",
            format!("{holder}'s context on {model}"),
        ),
        "resize_pool" => (
            "restarted",
            "restart",
            format!("{model} with a larger KV pool"),
        ),
        "set_budget" => (
            "set",
            "set",
            format!(
                "the memory budget to {} MiB of VRAM",
                moved.bytes / (1 << 20)
            ),
        ),
        other => (other, other, model.to_string()),
    };
    let reason = &moved.reason;
    let detail = moved
        .detail
        .as_deref()
        .map(|detail| format!(": {detail}"))
        .unwrap_or_default();
    if moved.ok {
        format!("· {done} {what} ({reason}){detail}")
    } else {
        format!("· could not {verb} {what} ({reason}){detail}")
    }
}

/// `text` dimmed when standard output is a terminal.
fn dim(text: &str) -> String {
    use std::io::IsTerminal;
    if std::io::stdout().is_terminal() {
        format!("\x1b[2m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

/// The answers a permission question takes, as its prompt lists them. A daemon that predates
/// `options` offers what it always took.
pub(crate) fn permission_choices(options: &[PermissionOption], rules: &[PermissionRule]) -> String {
    if options.is_empty() {
        return "[y]es / [a]lways this session / [n]o".into();
    }
    let mut choices = vec!["[y]es".to_string()];
    for option in options {
        match option {
            PermissionOption::AllowAlways => choices.push(format!(
                "[a]lways allow {}",
                rules.iter().map(rule_name).collect::<Vec<_>>().join(", ")
            )),
            PermissionOption::AllowForSession => choices.push("for this [s]ession".into()),
            PermissionOption::AllowAndSwitchMode => {
                choices.push("yes, and switch to auto [m]ode".into());
            }
            PermissionOption::DenyWithComment => {
                choices.push("or say what to do instead".into());
            }
            PermissionOption::Deny => choices.push("[n]o".into()),
            PermissionOption::Allow => {}
        }
    }
    choices.join(" / ")
}

/// What a rule covers, in a prompt: its pattern, or the tool when it has none.
fn rule_name(rule: &PermissionRule) -> &str {
    if rule.pattern.is_empty() {
        &rule.tool
    } else {
        &rule.pattern
    }
}

const SITE_CHOICES: &str = "[o]nce, [a]lways this site, ne[v]er this site, [d]eny";

/// The answer to a site question; anything unclear denies this once and saves nothing.
fn site_answer(line: &str) -> (PermissionDecision, BrowserSiteChoice) {
    match line.trim().to_ascii_lowercase().as_str() {
        "o" | "once" | "y" | "yes" => (PermissionDecision::Allow, BrowserSiteChoice::AllowOnce),
        "a" | "always" => (PermissionDecision::Allow, BrowserSiteChoice::Always),
        "v" | "never" => (PermissionDecision::Deny, BrowserSiteChoice::Never),
        _ => (PermissionDecision::Deny, BrowserSiteChoice::DenyOnce),
    }
}

/// The decision a typed answer to a permission question gives, among the `options` offered (none
/// from a daemon that predates them). Anything that is not one of the answers denies: with the
/// text as the comment where a comment is offered, else as a bare No.
/// Text of a harness or a request, safe to print: line breaks and tabs stay, every other control
/// character (terminal escapes) and each character that hides or reorders text shows as `\u{..}`.
pub(crate) fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = (c.is_control() && c != '\n' && c != '\t')
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{061C}'
                    | '\u{180E}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{FFF9}'..='\u{FFFB}'
                    | '\u{E0000}'..='\u{E007F}'
            );
        if hidden {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// The question for one permission request. A summary of several lines (a harness with its whole
/// source) is printed first and the answer is asked for below it, so the choices end on screen.
pub(crate) fn permission_prompt(summary: &str, choices: &str) -> String {
    let summary = visible(summary);
    if summary.contains('\n') {
        format!("\nAllow: {summary}\n\nAllow the request above? {choices}: ")
    } else {
        format!("\nAllow: {summary}? {choices}: ")
    }
}

fn authored_block(name: &str, version: u32, description: &str, source: &str) -> String {
    let mut out = visible(&format!(
        "Harness {name} v{version} written by the model: {description}"
    ));
    for line in visible(source).split('\n') {
        out.push_str("\n| ");
        out.push_str(line);
    }
    out
}

fn approval_line(
    name: &str,
    version: Option<u32>,
    decision: HarnessDecision,
    authority: &HarnessAuthority,
) -> String {
    let verdict = match decision {
        HarnessDecision::Once => "approved once",
        HarnessDecision::Session => "approved for this session",
        HarnessDecision::Denied => "denied",
    };
    let version = version.map_or_else(String::new, |version| format!(" v{version}"));
    let list = |items: &[String]| match items {
        [] => "none".to_owned(),
        items => items.join(", "),
    };
    visible(&format!(
        "Harness {name}{version} {verdict} (tools: {}; mode: {}; folders: {})",
        list(&authority.tools),
        authority.mode,
        list(&authority.folders),
    ))
}

pub(crate) fn permission_answer(
    answer: &str,
    options: &[PermissionOption],
    rules: &[PermissionRule],
) -> PermissionDecision {
    let offered = |option| options.contains(&option);
    let answer = answer.trim();
    match answer.to_ascii_lowercase().as_str() {
        "y" | "yes" => PermissionDecision::Allow,
        "a" | "always" if offered(PermissionOption::AllowAlways) => {
            PermissionDecision::AllowAlways {
                rules: rules.to_vec(),
            }
        }
        "a" | "always" if options.is_empty() => PermissionDecision::AllowForSession,
        "s" | "session" if offered(PermissionOption::AllowForSession) => {
            PermissionDecision::AllowForSession
        }
        "m" | "mode" if offered(PermissionOption::AllowAndSwitchMode) => {
            PermissionDecision::AllowAndSwitchMode
        }
        "" | "n" | "no" | "a" | "always" | "s" | "session" | "m" | "mode" => {
            PermissionDecision::Deny
        }
        _ if offered(PermissionOption::DenyWithComment) => PermissionDecision::deny_with(answer),
        _ => PermissionDecision::Deny,
    }
}

/// The answer a typed line gives a question: Enter takes the recommended answer, a number
/// picks an option, and anything else is the answer itself.
pub(crate) fn choose_answer(question: &Question, input: &str) -> String {
    let input = input.trim();
    if input.is_empty() {
        return question.recommended.clone();
    }
    input
        .parse::<usize>()
        .ok()
        .and_then(|number| question.options.get(number.checked_sub(1)?))
        .cloned()
        .unwrap_or_else(|| input.to_string())
}

/// `text` with no control characters but line breaks, so it cannot drive the terminal.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect()
}

#[cfg(test)]
mod plain_tests {
    #[test]
    fn markup_stays_text_and_escapes_are_dropped() {
        assert_eq!(
            super::plain("**a** [b](http://x)\u{1b}[2J"),
            "**a** [b](http://x)[2J"
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_harness_request_is_printed_whole_with_the_answer_below_it() {
        let prompt = super::permission_prompt("run it\n| \u{1b}[2J[x](y)", "y/n");
        assert_eq!(
            prompt,
            "\nAllow: run it\n| \\u{1b}[2J[x](y)\n\nAllow the request above? y/n: "
        );
        assert_eq!(super::permission_prompt("ls", "y/n"), "\nAllow: ls? y/n: ");
        assert_eq!(
            super::authored_block("t", 1, "d", "a\r\nb"),
            "Harness t v1 written by the model: d\n| a\\u{d}\n| b"
        );
    }

    use super::*;

    fn created(isolation_notice: Option<&str>) -> SessionCreateResult {
        SessionCreateResult {
            session_id: "s1".into(),
            model: None,
            isolation: "tier 0 · folder policy".into(),
            isolation_notice: isolation_notice.map(str::to_string),
            environment_id: None,
            folders: Vec::new(),
            worktrees: Vec::new(),
            warnings: Vec::new(),
            caller_key: None,
            permission_envelope_id: None,
        }
    }

    #[test]
    fn chat_warns_when_commands_run_with_the_users_own_rights() {
        let notice =
            "Commands run with your own rights: the OS sandbox is not available here (Windows)";
        assert_eq!(
            isolation_warning(&created(Some(notice))).as_deref(),
            Some(format!("warning: {notice}").as_str())
        );
        // A tier the user chose, or the OS sandbox: no warning.
        assert_eq!(isolation_warning(&created(None)), None);
    }
    use imperium_protocol::methods::{ReviewFile, ReviewHunk};

    #[test]
    fn a_programs_calls_indent_under_its_own() {
        assert_eq!(started_line("", "run_script", false), "· run_script");
        assert_eq!(
            started_line("[t1] ", "read a.txt", true),
            "    [t1] · read a.txt"
        );
        assert_eq!(
            failed_line("", "no such file\nmore", false),
            "  ✗ no such file"
        );
        assert_eq!(
            failed_line("", "no such file\nmore", true),
            format!("{}✗ no such file", " ".repeat(6))
        );
    }

    #[test]
    fn a_failed_call_of_a_program_indents_through_the_event_path() {
        let mut chat = Chat::default();
        assert_eq!(
            chat.started("", "c1".into(), "run a program", false),
            "· run a program"
        );
        assert_eq!(
            chat.started("", "c1:1".into(), "read a.txt", true),
            "    · read a.txt"
        );
        assert_eq!(chat.finished("", "c1:1", true, "ok"), None);
        assert_eq!(
            chat.started("", "c1:2".into(), "grep x", true),
            "    · grep x"
        );
        assert_eq!(
            chat.finished("", "c1:2", false, "no match"),
            Some(format!("{}✗ no match", " ".repeat(6)))
        );
        assert_eq!(
            chat.finished("", "c1", false, "boom"),
            Some("  ✗ boom".to_string())
        );
        assert!(chat.program_calls.is_empty());
    }

    #[test]
    fn residency_moves_print_what_moved_and_why() {
        let moved = ModelResidency {
            action: "unload".into(),
            model_id: Some("qwen".into()),
            holder: None,
            reason: "crashed".into(),
            ok: true,
            detail: Some("the server exited (exit code: 1)".into()),
            seconds: 0.0,
            bytes: 0,
        };
        assert_eq!(
            residency_line(&moved),
            "· unloaded qwen (crashed): the server exited (exit code: 1)"
        );
        let restore = ModelResidency {
            action: "restore_slot".into(),
            holder: Some("s/root".into()),
            reason: "resume".into(),
            ok: false,
            detail: Some("no file".into()),
            ..moved
        };
        assert_eq!(
            residency_line(&restore),
            "· could not restore s/root's context on qwen (resume): no file"
        );
    }

    #[test]
    fn answers_default_to_the_recommendation_and_numbers_pick_options() {
        let question = Question {
            question: "Which database?".into(),
            options: vec!["sqlite".into(), "postgres".into()],
            recommended: "sqlite".into(),
        };
        assert_eq!(choose_answer(&question, "\n"), "sqlite");
        assert_eq!(choose_answer(&question, "2\n"), "postgres");
        assert_eq!(choose_answer(&question, "0"), "0");
        assert_eq!(choose_answer(&question, "9"), "9");
        assert_eq!(choose_answer(&question, "duckdb\n"), "duckdb");
    }

    fn breakdown(window: Option<u64>) -> Breakdown {
        let category = |key: &str, label: &str, tokens| ContextCategory {
            key: key.into(),
            label: label.into(),
            tokens,
        };
        Breakdown {
            model: "llamacpp:q".into(),
            context_window: window,
            method: TokenCountMethod::Exact,
            categories: vec![
                category("system_base", "System prompt", 9_000),
                category("user", "User messages", 3_000),
                category("overhead", "Chat template and formatting", 288),
            ],
            cached_tokens: 0,
        }
    }

    #[test]
    fn init_and_files_are_commands() {
        assert_eq!(command("/init"), Some(Command::Init(None)));
        assert_eq!(
            command("/init  focus on the tests "),
            Some(Command::Init(Some("focus on the tests".into())))
        );
        assert_eq!(command("/files"), Some(Command::Files(String::new())));
        assert_eq!(
            command("/files lib rs"),
            Some(Command::Files("lib rs".into()))
        );
        assert_eq!(command("/initialise"), None);
    }

    /// A skill is invoked by sending `/<skill>` as an ordinary message (the daemon expands it);
    /// a built-in command keeps its name, so `/init` stays the built-in.
    #[test]
    fn a_skill_name_is_sent_as_a_message_and_a_built_in_keeps_its_name() {
        assert_eq!(command("/doctrine:debugging the parser fails"), None);
        assert_eq!(command("/deploy staging"), None);
        assert_eq!(control_command("/doctrine:debugging"), None);
        assert_eq!(command("/init"), Some(Command::Init(None)));
    }

    #[test]
    fn review_commands_take_their_arguments() {
        assert_eq!(
            command("/code-review"),
            Some(Command::Review(BuiltinCommand::CodeReview, String::new()))
        );
        assert_eq!(
            command("/code-review  high 123 "),
            Some(Command::Review(
                BuiltinCommand::CodeReview,
                "high 123".into()
            ))
        );
        assert_eq!(
            command("/security-review feat/x"),
            Some(Command::Review(
                BuiltinCommand::SecurityReview,
                "feat/x".into()
            ))
        );
        assert_eq!(command("/security-reviews"), None);
        assert_eq!(command("/code-reviewer"), None);
    }

    #[test]
    fn messages_mention_files_with_at_paths() {
        assert_eq!(
            mention_paths("explain @src/lib.rs and @README.md, then @src/lib.rs again."),
            ["src/lib.rs", "README.md"]
        );
        assert_eq!(
            mention_paths(r#"read @"my notes.md" (and @docs/)"#),
            ["my notes.md", "docs/"]
        );
        // An address, a lone @ and an unclosed quote are not mentions.
        assert!(mention_paths("mail me@example.com or @ or @\"open").is_empty());
        assert_eq!(mention_paths("@a.txt"), ["a.txt"]);
        let many: String = (0..30).map(|n| format!("@f{n} ")).collect();
        assert_eq!(mention_paths(&many).len(), MAX_MENTIONS);
    }

    #[test]
    fn files_list_one_per_line_with_folders_marked() {
        let file = |relative: &str, directory| SessionFile {
            path: format!("/work/{relative}"),
            folder: "/work".into(),
            relative: relative.into(),
            directory,
        };
        let text = describe_files(&[file("src", true), file("src/lib.rs", false)], true);
        assert!(text.starts_with("src/\nsrc/lib.rs\n"), "{text}");
        assert!(text.contains("More match"), "{text}");
        assert_eq!(describe_files(&[], false), "No files match.\n");
    }

    #[test]
    fn suggestion_answers_are_commands() {
        assert_eq!(command("/download"), Some(Command::Suggestion("download")));
        assert_eq!(command("/never"), Some(Command::Suggestion("never")));
        assert_ne!(command("/dismiss"), None);
    }

    #[test]
    fn model_and_compact_commands_are_recognised() {
        assert_eq!(
            control_command("/model hosted:big"),
            Some(Control::SetModel("hosted:big".into()))
        );
        assert_eq!(control_command("/compact"), Some(Control::Compact));
        assert_eq!(
            control_command("/add-dir ../other"),
            Some(Control::AddDirectory("../other".into()))
        );
        assert_eq!(control_command("/add-dir "), None);
        assert_eq!(control_command("/model "), None);
        assert_eq!(
            control_command("/effort High"),
            Some(Control::SetEffort("high".into()))
        );
        assert_eq!(control_command("/effort "), None);
        assert_eq!(
            control_command("/mode Plan"),
            Some(Control::SetMode("plan".into()))
        );
        assert_eq!(control_command("/mode "), None);
        // `chat` and `code` are the session's mode, not a permission mode.
        assert_eq!(
            control_command("/mode Code"),
            Some(Control::SetSessionMode(
                imperium_protocol::methods::SessionMode::Code
            ))
        );
        assert_eq!(
            control_command("/mode chat"),
            Some(Control::SetSessionMode(
                imperium_protocol::methods::SessionMode::Chat
            ))
        );
        // `--mode` against a daemon without session modes is refused, not ignored.
        let old = imperium_protocol::ProtocolVersion {
            major: 0,
            minor: imperium_protocol::methods::SESSION_MODE_PROTOCOL.minor - 1,
        };
        let code = Some(imperium_protocol::methods::SessionMode::Code);
        let error = refuse_mode_on_old_daemon(code, old)
            .unwrap_err()
            .to_string();
        assert!(error.contains("would ignore --mode: restart"), "{error}");
        assert!(refuse_mode_on_old_daemon(None, old).is_ok());
        assert!(refuse_mode_on_old_daemon(code, imperium_protocol::PROTOCOL_VERSION).is_ok());
        assert!(describe_mode("plan").contains("refused"));
        assert!(describe_effort("max", None, true).ends_with("max."));
        assert!(describe_effort("medium", Some("high"), true).ends_with("is sent high."));
        let preview = imperium_protocol::methods::HostedPreview {
            token: "t1".into(),
            provider: "cloudy".into(),
            model: "big".into(),
            lines: vec!["Provider cloudy\u{1b}[31m, model big.".into()],
        };
        let shown = describe_preview(&preview, "cloudy:big", "");
        assert!(!shown.contains('\u{1b}'));
        assert!(shown.contains("/model cloudy:big --confirm t1"));
        assert!(describe_effort("low", None, false).contains("cannot reason"));
        assert_eq!(control_command("tell me about /model x"), None);
    }

    #[test]
    fn branch_and_compare_commands() {
        assert_eq!(command("/branch"), Some(Command::Branch(None)));
        assert_eq!(
            command("/branch  try again "),
            Some(Command::Branch(Some("try again".into())))
        );
        assert_eq!(
            command("/compare fake:a fake:b -- fix the bug"),
            Some(Command::Compare(
                vec!["fake:a".into(), "fake:b".into()],
                "fix the bug".into()
            ))
        );
        // Two to four models and a message are needed.
        for bad in [
            "/compare",
            "/compare fake:a -- hi",
            "/compare fake:a fake:b",
        ] {
            assert_eq!(command(bad), Some(Command::Usage(COMPARE_USAGE)), "{bad}");
        }
        assert_eq!(command("/merge"), Some(Command::Merge { dry_run: false }));
        assert_eq!(
            command("/merge --dry-run"),
            Some(Command::Merge { dry_run: true })
        );
        for bad in ["/merge now", "/merge --dry-run x"] {
            assert_eq!(command(bad), Some(Command::Usage(MERGE_USAGE)), "{bad}");
        }
        assert_eq!(command("/pick #2"), Some(Command::Pick(2)));
        for bad in ["/pick", "/pick x"] {
            assert_eq!(command(bad), Some(Command::Usage(PICK_USAGE)), "{bad}");
        }
    }

    #[test]
    fn diff_prints_unified_diffs() {
        assert_eq!(command("/diff"), Some(Command::Diff(None)));
        assert_eq!(command("/diff 2"), Some(Command::Diff(Some(2))));
        assert_eq!(command("/diff x"), None);
        let review = SessionReviewResult {
            available: true,
            repos: vec!["/r".into()],
            files: vec![ReviewFile {
                repo: "/r".into(),
                id: "f".into(),
                path: "a.txt".into(),
                status: "added".into(),
                binary: false,
                hunks: vec![ReviewHunk {
                    id: "x".into(),
                    header: "@@ -0,0 +1,1 @@".into(),
                    old_start: 0,
                    old_lines: 0,
                    new_start: 1,
                    new_lines: 1,
                    lines: vec!["+hi".into()],
                }],
            }],
            ..SessionReviewResult::default()
        };
        assert_eq!(
            describe_review(&review),
            "--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1,1 @@\n+hi\n"
        );
    }

    #[test]
    fn rewind_commands_take_a_checkpoint_and_a_mode() {
        assert_eq!(command("/rewind"), Some(Command::Rewind(None)));
        assert_eq!(
            command("/rewind 3"),
            Some(Command::Rewind(Some((3, RewindMode::Both))))
        );
        assert_eq!(
            command("/rewind #2 files"),
            Some(Command::Rewind(Some((2, RewindMode::Files))))
        );
        assert_eq!(
            command("/rewind 2 conversation"),
            Some(Command::Rewind(Some((2, RewindMode::Conversation))))
        );
        assert_eq!(command("/rewind x"), None);
        assert_eq!(command("/rewind 2 all"), None);
    }

    #[test]
    fn knowledge_commands_are_recognised() {
        assert_eq!(
            command("/ask t1  where is the rounding done? "),
            Some(Command::Ask(
                "t1".into(),
                "where is the rounding done?".into()
            ))
        );
        assert_eq!(
            command("/keep t2 the billing crate"),
            Some(Command::Keep("t2".into(), "the billing crate".into()))
        );
        assert_eq!(command("/retire t2"), Some(Command::Retire("t2".into())));
        for malformed in ["/ask", "/ask t1", "/keep t1", "/retire", "/retire t1 now"] {
            assert!(
                matches!(command(malformed), Some(Command::Usage(_))),
                "{malformed}"
            );
        }
        assert_eq!(command("please /ask t1 this"), None);
        // A title with spaces is quoted.
        assert_eq!(
            command("/ask \"Billing crate reader\" where is rounding done?"),
            Some(Command::Ask(
                "Billing crate reader".into(),
                "where is rounding done?".into()
            ))
        );
        assert_eq!(
            command("/retire \"Billing crate reader\""),
            Some(Command::Retire("Billing crate reader".into()))
        );
        assert!(matches!(
            command("/ask \"Billing crate reader\""),
            Some(Command::Usage(_))
        ));
    }

    fn card(topic: &str) -> KnowledgeCard {
        use imperium_protocol::session::{
            KnowledgeSource, KnowledgeSourceKind, KnowledgeUntrusted, QuestionCost, TokenUsage,
        };
        KnowledgeCard {
            agent_id: "t1".into(),
            title: "Reader".into(),
            model: "m".into(),
            local: false,
            topic: topic.into(),
            sources: vec![
                KnowledgeSource {
                    kind: KnowledgeSourceKind::File,
                    target: "a.rs".into(),
                    size: Some(1),
                    modified_ms: Some(1),
                    stale: true,
                },
                KnowledgeSource {
                    kind: KnowledgeSourceKind::File,
                    target: "b.rs".into(),
                    size: Some(1),
                    modified_ms: Some(1),
                    stale: false,
                },
            ],
            more_sources: 3,
            untrusted: KnowledgeUntrusted {
                web: true,
                tools: false,
            },
            context_tokens: 100,
            context_window: Some(1000),
            est_question_cost: Some(QuestionCost {
                tokens: 800,
                cost_usd: None,
            }),
            last_cached_ratio: Some(0.5),
            questions: 4,
            usage: TokenUsage::default(),
            cost_usd: None,
            status: KnowledgeStatus::Answering,
            queued: 2,
            stale_fraction: 0.5,
        }
    }

    #[test]
    fn agents_show_a_knowledge_agents_card() {
        let text = describe_knowledge(&card("the parser"));
        assert_eq!(
            text,
            "      knowledge: the parser (answering, 2 waiting) · 5 sources, 1 changed · 4 questions · about 800 tokens a question · 50 % cached last time · holds web material\n"
        );
        let reply = |outcome, answer: &str| SessionAgentAskResult {
            question_id: "q1".into(),
            outcome,
            answer: answer.into(),
            degraded: false,
            untrusted_web: false,
            untrusted_tools: false,
        };
        assert_eq!(
            describe_answer(&reply(QuestionOutcome::Answered, "it is 42")),
            "it is 42\n"
        );
        assert!(describe_answer(&reply(QuestionOutcome::Timeout, "too slow")).contains("Timeout"));
        // The marks the answer carries are printed after it.
        let marked = SessionAgentAskResult {
            degraded: true,
            untrusted_web: true,
            untrusted_tools: true,
            ..reply(QuestionOutcome::Answered, "it is 42")
        };
        assert_eq!(
            describe_answer(&marked),
            "it is 42\n(degraded: its sources changed since it read them; may hold web material; may hold tool results)\n"
        );
    }

    #[test]
    fn steer_and_queue_commands_are_recognised() {
        assert_eq!(
            command("/steer use tabs"),
            Some(Command::Steer("use tabs".into()))
        );
        assert_eq!(command("/steer   "), None);
        assert_eq!(command("/queue"), Some(Command::Queue));
        assert_eq!(command("/agents"), Some(Command::Agents));
        assert_eq!(
            command("/resume-agent t2  now check the tests"),
            Some(Command::ResumeAgent(
                "t2".into(),
                "now check the tests".into()
            ))
        );
        assert_eq!(command("/resume-agent t2"), None);
        assert_eq!(command("/resume-agent t2   "), None);
        assert_eq!(command("/context"), Some(Command::Context));
        assert_eq!(
            command("/compact"),
            Some(Command::Control(Control::Compact))
        );
        assert_eq!(command("please /steer this"), None);
    }

    #[test]
    fn the_queue_lists_ids_and_marks_steering() {
        assert_eq!(describe_queue(&[]), "Nothing is queued.\n");
        let queue = [
            QueuedMessage {
                id: "q1".into(),
                text: "then add tests\nmore".into(),
                steer: false,
                attachments: Vec::new(),
                user_typed: true,
                priority: Default::default(),
                sender: Default::default(),
                count: Default::default(),
            },
            QueuedMessage {
                id: "q2".into(),
                text: "use tabs".into(),
                steer: true,
                attachments: Vec::new(),
                user_typed: true,
                priority: Default::default(),
                sender: Default::default(),
                count: Default::default(),
            },
        ];
        assert_eq!(
            describe_queue(&queue),
            "  q1: then add tests\n  q2 (steering): use tabs\n"
        );
    }

    #[test]
    fn a_typed_answer_gives_only_a_decision_the_request_offers() {
        use PermissionOption::{
            Allow, AllowAlways, AllowAndSwitchMode, AllowForSession, Deny, DenyWithComment,
        };
        let rules = [PermissionRule {
            tool: "run_command".into(),
            pattern: "cargo test".into(),
            action: imperium_protocol::permissions::RuleAction::Allow,
        }];
        let all = [
            Allow,
            AllowAlways,
            AllowForSession,
            AllowAndSwitchMode,
            Deny,
            DenyWithComment,
        ];
        let answer = |text: &str| permission_answer(text, &all, &rules);
        assert_eq!(answer("y"), PermissionDecision::Allow);
        assert_eq!(
            answer(" A "),
            PermissionDecision::AllowAlways {
                rules: rules.to_vec()
            }
        );
        assert_eq!(answer("s"), PermissionDecision::AllowForSession);
        assert_eq!(answer("m"), PermissionDecision::AllowAndSwitchMode);
        assert_eq!(answer(""), PermissionDecision::Deny);
        assert_eq!(answer("No"), PermissionDecision::Deny);
        assert_eq!(
            answer("Use pnpm"),
            PermissionDecision::DenyWithComment {
                comment: "Use pnpm".into()
            }
        );
        assert!(permission_choices(&all, &rules).contains("[a]lways allow cargo test"));

        // Asked one time only: this call or no.
        let once = [Allow, Deny];
        for text in ["a", "s", "m", "n", "why?"] {
            assert_eq!(
                permission_answer(text, &once, &[]),
                PermissionDecision::Deny,
                "{text}"
            );
        }
        assert_eq!(permission_choices(&once, &[]), "[y]es / [n]o");

        // An older daemon offers no list and takes what it always did.
        assert_eq!(
            permission_answer("a", &[], &[]),
            PermissionDecision::AllowForSession
        );
        assert_eq!(permission_answer("", &[], &[]), PermissionDecision::Deny);
    }

    #[test]
    fn switches_report_their_compaction() {
        let fit = ContextFit {
            tokens: 9_200,
            context_window: Some(16_384),
            budget: Some(13_926),
            method: TokenCountMethod::Exact,
            compaction: Some(imperium_protocol::methods::Compaction {
                before_tokens: 30_100,
                after_tokens: 9_200,
                summarised_messages: 12,
                summary_model: "hosted:big".into(),
            }),
        };
        assert_eq!(
            describe_fit(true, "local:small", Some(&fit)),
            "Switched to local:small; compacted 30.1k -> 9.2k tokens (12 messages summarised by \
             hosted:big)."
        );
        let unchanged = ContextFit {
            compaction: None,
            ..fit
        };
        assert!(describe_fit(true, "local:small", Some(&unchanged)).contains("fits its budget"));
    }

    #[test]
    fn the_summary_line_compares_use_with_the_window() {
        assert_eq!(
            summary_line(&breakdown(Some(32_768))),
            "[context: 12.3k / 32.8k tokens (38%), exact]"
        );
        assert_eq!(
            summary_line(&breakdown(None)),
            "[context: 12.3k tokens, window unknown, exact]"
        );
    }

    #[test]
    fn the_table_lists_every_category_and_the_free_space() {
        let text = render_breakdown(&breakdown(Some(32_768)));
        assert!(text.contains("System prompt"));
        assert!(text.contains("Chat template and formatting"));
        assert!(text.contains("Free space"));
        assert!(text.contains("20480"));
        assert!(text.contains("exact, counted with the model's tokenizer"));
        assert!(text.contains(&format!("[{}", "█".repeat(15))));
    }
    #[test]
    fn a_site_question_offers_once_always_never_and_deny() {
        use BrowserSiteChoice as C;
        assert_eq!(site_answer("o").1, C::AllowOnce);
        assert_eq!(site_answer("a").1, C::Always);
        assert_eq!(site_answer("never"), (PermissionDecision::Deny, C::Never));
        assert_eq!(site_answer(""), (PermissionDecision::Deny, C::DenyOnce));
    }
}

/// The answer a typed line gives a plan review: only a plain yes or an `edit` approves; an
/// empty line or `n` refuses, and any other text refuses with it as the comment.
fn plan_answer(line: &str) -> (bool, Option<String>, Option<String>) {
    let line = line.trim();
    if let Some(plan) = line.strip_prefix("edit ").map(str::trim)
        && !plan.is_empty()
    {
        return (true, Some(plan.to_string()), None);
    }
    match line.to_lowercase().as_str() {
        "y" | "yes" => (true, None, None),
        "" | "n" | "no" => (false, None, None),
        _ => (false, None, Some(line.to_string())),
    }
}

#[cfg(test)]
mod plan_answer_tests {
    use super::plan_answer;

    #[test]
    fn only_a_yes_or_an_edit_approves() {
        assert!(plan_answer("Yes").0);
        assert_eq!(plan_answer("edit do less").1.as_deref(), Some("do less"));
        for line in ["", "n", "edit ", "not yet"] {
            assert!(!plan_answer(line).0, "{line:?}");
        }
        assert_eq!(plan_answer("smaller").2.as_deref(), Some("smaller"));
    }
}

/// The plan without control characters, so it cannot redraw the terminal it is judged in.
fn shown_plan(plan: &str) -> String {
    plan.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}
