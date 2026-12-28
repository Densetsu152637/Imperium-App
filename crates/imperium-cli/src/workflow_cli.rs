//! `imperium workflow list|run|status|resume|stop`: the `workflows.*` methods. A followed run
//! is printed as it goes, and its permission requests and questions are asked on a terminal;
//! without one they are refused, so a run never waits for someone who is not there.

use std::collections::VecDeque;
use std::io::IsTerminal as _;

use anyhow::{Context as _, bail};
use imperium_cli::client::{Client, ClientError};
use imperium_protocol::jsonrpc::codes;
use imperium_protocol::methods::{
    EnvironmentList, EnvironmentListParams, SessionAnswer, SessionAnswerParams, SessionRespond,
    SessionRespondParams, SessionSubscribe, SessionSubscribeParams, WORKFLOW_EVENT, WorkflowEvent,
    WorkflowEventParams, WorkflowLimits, WorkflowRun, WorkflowRunRef, WorkflowStatus, WorkflowsGet,
    WorkflowsList, WorkflowsListParams, WorkflowsRun, WorkflowsRunParams, WorkflowsStop,
};
use imperium_protocol::session::{
    AgentEvent, PermissionDecision, ROOT_AGENT, SESSION_EVENT, SessionEvent, SessionEventParams,
};
use serde_json::{Map, Value};

use crate::chat::{
    choose_answer, permission_answer, permission_choices, permission_prompt, read_lines, visible,
};
use crate::rpc::{block_on, connect};

pub(crate) struct Start {
    pub(crate) workflow: String,
    pub(crate) args: Vec<String>,
    pub(crate) env: Option<String>,
    pub(crate) budget: Option<u64>,
    pub(crate) wall: Option<String>,
    pub(crate) max_agents: Option<u32>,
    pub(crate) detach: bool,
    pub(crate) hosted_strong: bool,
    pub(crate) read_only: bool,
}

/// What a run nobody can be asked about is told.
const NOBODY: &str =
    "Nobody is at a terminal to answer. Do not do anything that needs this answer.";

/// `30s`, `10m`, `2h`, or a number of seconds.
fn seconds(text: &str) -> anyhow::Result<u64> {
    let (number, unit) = match text.char_indices().last() {
        Some((at, 's')) => (&text[..at], 1),
        Some((at, 'm')) => (&text[..at], 60),
        Some((at, 'h')) => (&text[..at], 3600),
        _ => (text, 1),
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|n| *n > 0)
        .with_context(|| format!("`{text}` is not a duration such as 30m or 2h"))
}

/// The `key=value` arguments as the object `schema` describes. An unknown or missing argument
/// fails here, before a run starts.
fn arguments(pairs: &[String], schema: Option<&Value>) -> anyhow::Result<Option<Value>> {
    let properties = schema.and_then(|s| s["properties"].as_object());
    let mut object = Map::new();
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .with_context(|| format!("`--arg {pair}` is not key=value"))?;
        let property = properties.and_then(|p| p.get(key));
        if properties.is_some() && property.is_none() {
            bail!("the workflow has no argument `{key}`");
        }
        let text = property.is_none_or(|p| p["type"] == "string");
        let value = if text {
            Value::String(value.to_owned())
        } else {
            serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_owned()))
        };
        object.insert(key.to_owned(), value);
    }
    let required = schema.and_then(|s| s["required"].as_array());
    for name in required.into_iter().flatten().filter_map(Value::as_str) {
        if !object.contains_key(name) {
            bail!("the workflow needs `--arg {name}=...`");
        }
    }
    Ok((!object.is_empty()).then_some(Value::Object(object)))
}

fn word(status: WorkflowStatus) -> &'static str {
    match status {
        WorkflowStatus::Queued => "queued",
        WorkflowStatus::Running => "running",
        WorkflowStatus::Completed => "completed",
        WorkflowStatus::Failed => "failed",
        WorkflowStatus::Stopped => "stopped",
        WorkflowStatus::BudgetExceeded => "budget exceeded",
        WorkflowStatus::Unknown => "unknown",
    }
}

fn over(status: WorkflowStatus) -> bool {
    !matches!(status, WorkflowStatus::Queued | WorkflowStatus::Running)
}

/// Ok for a run that is going or completed; the command exits non-zero otherwise.
fn outcome(status: WorkflowStatus) -> anyhow::Result<()> {
    if over(status) && status != WorkflowStatus::Completed {
        bail!("the run {}", word(status));
    }
    Ok(())
}

/// The run's state and tree. Names and labels are another program's text.
fn tree(run: &WorkflowRun) -> String {
    let mut out = format!(
        "{} {}: {}\n",
        visible(&run.session_id),
        visible(&run.workflow),
        word(run.status)
    );
    for phase in &run.phases {
        out.push_str(&format!("  {}\n", visible(&phase.name)));
        for agent in &phase.agents {
            out.push_str(&format!(
                "    {} {}: {} ({} tokens)\n",
                visible(&agent.agent_id),
                visible(&agent.label),
                word(agent.status),
                agent.tokens
            ));
        }
    }
    out
}

fn line(event: &WorkflowEvent) -> Option<String> {
    Some(match event {
        WorkflowEvent::Phase { name } => format!("== {}", visible(name)),
        WorkflowEvent::AgentQueued {
            agent_id, label, ..
        } => format!("  {} queued {}", visible(agent_id), visible(label)),
        WorkflowEvent::AgentStarted { agent_id, model } => format!(
            "  {} started {}",
            visible(agent_id),
            visible(model.as_deref().unwrap_or_default())
        ),
        WorkflowEvent::AgentFinished {
            agent_id,
            status,
            tokens,
            ..
        } => format!(
            "  {} {} ({tokens} tokens)",
            visible(agent_id),
            word(*status)
        ),
        WorkflowEvent::Log { text } => visible(text),
        WorkflowEvent::RunFinished { status } => format!("run {}", word(*status)),
        WorkflowEvent::RunStarted { .. } | WorkflowEvent::Unknown => return None,
    })
}

async fn get(client: &mut Client, id: &str) -> anyhow::Result<WorkflowRun> {
    let got = client
        .call::<WorkflowsGet>(WorkflowRunRef {
            session_id: id.to_owned(),
        })
        .await?;
    Ok(got.run)
}

/// Whether a run was stopped.
async fn stop_run(client: &mut Client, id: &str) -> anyhow::Result<bool> {
    let answer = client
        .call::<WorkflowsStop>(WorkflowRunRef {
            session_id: id.to_owned(),
        })
        .await?;
    Ok(answer.stopped)
}

enum Asking {
    Permission(SessionEvent),
    Questions(SessionEvent),
}

impl Asking {
    fn id(&self) -> Option<u64> {
        match self {
            Asking::Permission(SessionEvent::PermissionRequested { request_id, .. })
            | Asking::Questions(SessionEvent::QuestionsAsked { request_id, .. }) => {
                Some(*request_id)
            }
            _ => None,
        }
    }
}

/// Takes one event of the run's session into what waits for an answer. A request answered,
/// withdrawn or expired elsewhere leaves the list, as do all of them when a new turn of the run
/// begins. Returns whether another request is now first and is to be asked.
fn note(waiting: &mut VecDeque<Asking>, answers: &mut Vec<String>, event: AgentEvent) -> bool {
    let root = event.agent_id == ROOT_AGENT;
    let gone = match event.event {
        event @ SessionEvent::PermissionRequested { .. } => {
            waiting.push_back(Asking::Permission(event));
            return waiting.len() == 1;
        }
        event @ SessionEvent::QuestionsAsked { .. } => {
            waiting.push_back(Asking::Questions(event));
            return waiting.len() == 1;
        }
        SessionEvent::PermissionResolved { request_id }
        | SessionEvent::PermissionWithdrawn { request_id, .. }
        | SessionEvent::QuestionsAnswered { request_id } => request_id,
        SessionEvent::TurnStarted { .. } | SessionEvent::WorkStopped {} if root => {
            waiting.clear();
            answers.clear();
            return false;
        }
        _ => return false,
    };
    let Some(at) = waiting.iter().position(|asking| asking.id() == Some(gone)) else {
        return false;
    };
    waiting.remove(at);
    if at > 0 {
        return false;
    }
    answers.clear();
    !waiting.is_empty()
}

/// An answer the daemon no longer takes came too late: the run goes on, and so does this.
fn too_late<T>(answered: Result<T, ClientError>) -> anyhow::Result<()> {
    match answered {
        Err(ClientError::Rpc(error)) if error.code == codes::INVALID_PARAMS => {
            println!("too late: {}", visible(&error.message));
            Ok(())
        }
        other => {
            other?;
            Ok(())
        }
    }
}

/// Asks the first thing waiting.
fn ask(asking: &Asking, answered: usize) {
    match asking {
        Asking::Permission(SessionEvent::PermissionRequested {
            summary,
            options,
            suggested_rules,
            ..
        }) => println!(
            "{}",
            permission_prompt(summary, &permission_choices(options, suggested_rules))
        ),
        Asking::Questions(SessionEvent::QuestionsAsked { questions, .. }) => {
            if let Some(question) = questions.get(answered) {
                println!("{}", visible(&question.question));
                for (at, option) in question.options.iter().enumerate() {
                    println!("  {}. {}", at + 1, visible(option));
                }
                println!("(Enter: {})", visible(&question.recommended));
            }
        }
        _ => {}
    }
}

/// Answers `asking` with `typed`; `None` refuses it. Returns false while questions remain.
async fn reply(
    client: &mut Client,
    id: &str,
    asking: &Asking,
    typed: Option<&str>,
    answers: &mut Vec<String>,
) -> anyhow::Result<bool> {
    match asking {
        Asking::Permission(SessionEvent::PermissionRequested {
            request_id,
            options,
            suggested_rules,
            ..
        }) => {
            let decision = typed.map_or(PermissionDecision::Deny, |line| {
                permission_answer(line, options, suggested_rules)
            });
            let answered = client
                .call::<SessionRespond>(SessionRespondParams {
                    session_id: id.to_owned(),
                    request_id: *request_id,
                    decision,
                    caller_key: None,
                    site_choice: None,
                })
                .await;
            too_late(answered)?;
        }
        Asking::Questions(SessionEvent::QuestionsAsked {
            request_id,
            questions,
        }) => {
            match typed {
                Some(line) => {
                    if let Some(question) = questions.get(answers.len()) {
                        answers.push(choose_answer(question, line));
                    }
                    if answers.len() < questions.len() {
                        return Ok(false);
                    }
                }
                None => *answers = vec![NOBODY.to_owned(); questions.len()],
            }
            let answered = client
                .call::<SessionAnswer>(SessionAnswerParams {
                    session_id: id.to_owned(),
                    request_id: *request_id,
                    answers: std::mem::take(answers),
                })
                .await;
            too_late(answered)?;
        }
        _ => {}
    }
    Ok(true)
}

/// Prints run `id` until it ends. Ctrl-C stops it, which leaves it resumable.
async fn follow(client: &mut Client, id: &str) -> anyhow::Result<()> {
    let subscribed = client
        .call::<SessionSubscribe>(SessionSubscribeParams {
            session_id: id.to_owned(),
            after: None,
        })
        .await?;
    // It may have ended before this client was listening.
    let run = get(client, id).await?;
    if over(run.status) {
        print!("{}", tree(&run));
        return outcome(run.status);
    }
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut lines = terminal.then(read_lines);
    let mut waiting = VecDeque::<Asking>::new();
    let mut answers = Vec::new();
    // What the run asked before this client listened.
    for event in subscribed.history {
        note(&mut waiting, &mut answers, event);
    }
    if lines.is_some() {
        if let Some(first) = waiting.front() {
            ask(first, 0);
        }
    } else {
        for asking in waiting.drain(..) {
            eprintln!("refused: the run asked something and no terminal can answer");
            reply(client, id, &asking, None, &mut answers).await?;
        }
    }
    loop {
        tokio::select! {
            signal = tokio::signal::ctrl_c() => {
                signal?;
                stop_run(client, id).await?;
                bail!("the run was stopped; `imperium workflow resume {id}` continues it");
            }
            typed = async {
                match lines.as_mut() {
                    Some(lines) => lines.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(typed) = typed else {
                    lines = None;
                    continue;
                };
                if let Some(first) = waiting.front()
                    && reply(client, id, first, Some(&typed), &mut answers).await?
                {
                    waiting.pop_front();
                }
                if let Some(first) = waiting.front() {
                    ask(first, answers.len());
                }
            }
            notification = client.next_notification() => {
                let notification = notification?;
                if notification.method == WORKFLOW_EVENT {
                    let Ok(params) =
                        serde_json::from_value::<WorkflowEventParams>(notification.params)
                    else {
                        continue;
                    };
                    if params.session_id != id {
                        continue;
                    }
                    if let Some(line) = line(&params.event) {
                        println!("{line}");
                    }
                    if let WorkflowEvent::RunFinished { status } = params.event {
                        return outcome(status);
                    }
                    continue;
                }
                if notification.method != SESSION_EVENT {
                    continue;
                }
                let Ok(params) = serde_json::from_value::<SessionEventParams>(notification.params)
                else {
                    continue;
                };
                if params.session_id != id {
                    continue;
                }
                let next = note(&mut waiting, &mut answers, params.agent_event);
                if lines.is_some() {
                    if next {
                        ask(&waiting[0], answers.len());
                    }
                } else if let Some(asked) = waiting.pop_front() {
                    eprintln!("refused: the run asked something and no terminal can answer");
                    reply(client, id, &asked, None, &mut answers).await?;
                }
            }
        }
    }
}

pub(crate) fn list(json: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listed = client
            .call::<WorkflowsList>(WorkflowsListParams {
                environment_id: None,
            })
            .await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&listed)?);
            return Ok(());
        }
        for workflow in listed.workflows {
            let about = workflow
                .meta
                .as_ref()
                .and_then(|m| m["description"].as_str());
            println!(
                "{}  {}",
                visible(&workflow.name),
                visible(about.unwrap_or_default())
            );
        }
        Ok(())
    })
}

/// The environment whose folders hold the current directory.
async fn environment(client: &mut Client, named: Option<&str>) -> anyhow::Result<String> {
    if let Some(named) = named {
        return Ok(crate::env::resolve(client, named).await?.id);
    }
    // This computer's folders say nothing about another daemon's.
    if crate::rpc::REMOTE
        .get()
        .and_then(Option::as_deref)
        .is_some()
    {
        bail!("name the environment to run in with `--env`");
    }
    let here = std::env::current_dir()?;
    let listed = client
        .call::<EnvironmentList>(EnvironmentListParams {})
        .await?;
    let mut holding = listed
        .environments
        .into_iter()
        .filter(|env| env.folders.iter().any(|folder| here.starts_with(folder)));
    match (holding.next(), holding.next()) {
        (Some(only), None) => Ok(only.id),
        _ => bail!("name the environment to run in with `--env`"),
    }
}

pub(crate) fn start(start: Start) -> anyhow::Result<()> {
    let wall_seconds = start.wall.as_deref().map(seconds).transpose()?;
    block_on(async {
        let (mut client, _) = connect().await?;
        let environment_id = environment(&mut client, start.env.as_deref()).await?;
        let listed = client
            .call::<WorkflowsList>(WorkflowsListParams {
                environment_id: Some(environment_id.clone()),
            })
            .await?;
        let Some(info) = listed
            .workflows
            .into_iter()
            .find(|w| w.name == start.workflow)
        else {
            bail!(
                "`{}` is not an approved workflow. A package can be run once it is listed: add \
                 it to your own harness folder, or trust its project, then check `imperium \
                 workflow list`",
                visible(&start.workflow)
            );
        };
        let args = arguments(&start.args, info.args_schema.as_ref())?;
        let limits = WorkflowLimits {
            limit: None,
            max_agents: start.max_agents,
            budget_tokens: start.budget,
            wall_seconds,
        };
        let started = client
            .call::<WorkflowsRun>(WorkflowsRunParams {
                workflow: start.workflow,
                args,
                environment_id: Some(environment_id),
                limits: Some(limits),
                hosted_strong: start.hosted_strong,
                read_only: start.read_only,
                ..WorkflowsRunParams::default()
            })
            .await?;
        println!("{}", started.session_id);
        if start.detach {
            return Ok(());
        }
        follow(&mut client, &started.session_id).await
    })
}

pub(crate) fn status(id: String, json: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let run = get(&mut client, &id).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&run)?);
        } else {
            print!("{}", tree(&run));
        }
        outcome(run.status)
    })
}

pub(crate) fn resume(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<WorkflowsRun>(WorkflowsRunParams {
                resume: Some(id.clone()),
                ..WorkflowsRunParams::default()
            })
            .await?;
        follow(&mut client, &id).await
    })
}

pub(crate) fn stop(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let stopped = stop_run(&mut client, &id).await?;
        let run = get(&mut client, &id).await?;
        print!("{}", tree(&run));
        if stopped {
            return Ok(());
        }
        outcome(run.status)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn arguments_follow_the_schema_and_fail_before_a_run() {
        let schema = json!({
            "properties": {"n": {"type": "integer"}, "s": {"type": "string"}},
            "required": ["n"],
        });
        let given = ["n=3".to_owned(), "s=4".to_owned()];
        assert_eq!(
            arguments(&given, Some(&schema)).unwrap(),
            Some(json!({"n": 3, "s": "4"}))
        );
        assert!(arguments(&["x=1".to_owned()], Some(&schema)).is_err());
        assert!(arguments(&[], Some(&schema)).is_err());
        assert!(arguments(&["n".to_owned()], None).is_err());
    }

    #[test]
    fn durations_and_end_states() {
        assert_eq!(seconds("30m").unwrap(), 1800);
        assert_eq!(seconds("2h").unwrap(), 7200);
        assert_eq!(seconds("5").unwrap(), 5);
        assert!(seconds("0s").is_err());
        assert!(seconds("soon").is_err());
        assert!(outcome(WorkflowStatus::Running).is_ok());
        assert!(outcome(WorkflowStatus::Completed).is_ok());
        assert!(outcome(WorkflowStatus::Failed).is_err());
        assert!(outcome(WorkflowStatus::Stopped).is_err());
    }

    #[test]
    fn a_request_settled_elsewhere_makes_way_for_the_next() {
        let at = |event| AgentEvent {
            agent_id: ROOT_AGENT.into(),
            event,
        };
        let asked = |request_id| {
            at(SessionEvent::QuestionsAsked {
                request_id,
                questions: Vec::new(),
            })
        };
        let mut waiting = VecDeque::new();
        let mut answers = Vec::new();
        assert!(note(&mut waiting, &mut answers, asked(1)));
        assert!(!note(&mut waiting, &mut answers, asked(2)));
        let withdrawn = at(SessionEvent::PermissionWithdrawn {
            request_id: 1,
            reason: "expired".into(),
        });
        assert!(note(&mut waiting, &mut answers, withdrawn));
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].id(), Some(2));
    }
}
