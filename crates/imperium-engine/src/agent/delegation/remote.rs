//! A read-only subagent that runs as a whole on a pool worker (`run_there`). The daemon's pool
//! makes the snapshot and talks to the worker; here the user is asked before a project first
//! leaves this computer, and this computer's rules judge what the worker asks to run.

use std::path::Path;
use std::sync::Arc;

use ::ratio::tape::TapeSink as _;
use imperium_models::{PoolPlacer, RemoteAsk, RemoteEvent, RemoteTask};
use imperium_policy::permissions::Permissions;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::agent::*;
use crate::agents::PoolTask;
use crate::ratio::{ResumeFile, ResumeHeader};

use super::resume::resume_subagent;
use super::task::Abandonment;

/// Most paths of each list the question names.
const LISTED: usize = 500;
/// The longest arguments a question shows whole; a longer request is denied, since the user
/// could not read what they allow.
const SHOWN: usize = 4000;

/// The most bytes of a worker's tape that are kept.
const MAX_TAPE: usize = 16 * 1024 * 1024;

/// The shipped Ratio profile a task on a worker runs. Only its name and closure hash go there.
pub(super) struct Profile {
    name: String,
    hash: String,
    closure_hash: String,
    /// The session's tape key, which chains the kept tape and never leaves this computer.
    chain_key: [u8; 32],
}

impl Profile {
    pub(super) fn of(harness: &crate::ratio::Harness) -> Profile {
        Profile {
            name: harness.program.name.clone(),
            hash: harness.program.hash.clone(),
            closure_hash: harness.program.closure_hash.clone(),
            chain_key: harness.keys.tape(),
        }
    }

    /// The key of the redaction digests of the tape of the task `agent`: the worker gets this
    /// one and never the session's.
    fn tape_key(&self, agent: &str) -> String {
        let mut digest = Sha256::new();
        digest.update(self.chain_key);
        digest.update(b"pool tape");
        digest.update(agent.as_bytes());
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// A package as the choice of a task's profile reads it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Package<'a> {
    name: &'a str,
    closure_hash: &'a str,
    source: &'a str,
}

impl<'a> Package<'a> {
    pub(super) fn of(harness: &'a crate::ratio::Harness) -> Package<'a> {
        Package {
            name: &harness.program.name,
            closure_hash: &harness.program.closure_hash,
            source: &harness.source,
        }
    }

    /// Whether it came with the app, the only kind a worker runs.
    pub(super) fn shipped(self) -> bool {
        matches!(self.source, "std" | "user (shipped)")
    }
}

/// Which package a task on a worker runs.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Runs {
    /// The one named for the task.
    Named,
    /// The one chosen for the session.
    Session,
    /// None: the worker's plain loop, and why the session's profile does not run there.
    Plain(Option<String>),
}

/// The profile of a task for the worker `worker`: the one named for it, which the worker must
/// take; with none named (`unnamed`), the session's when the worker takes it; else none.
///
/// # Errors
///
/// Why the named package does not run there.
pub(super) fn runs_there(
    placer: &dyn PoolPlacer,
    worker: &str,
    named: Option<Package<'_>>,
    unnamed: bool,
    session: Option<Package<'_>>,
) -> Result<Runs, String> {
    if !placer.profiles_on() {
        return Ok(Runs::Plain(None));
    }
    let taken = |package: Package<'_>| {
        if !package.shipped() {
            return Err("it did not come with the app".to_string());
        }
        placer.accepts_profile(worker, package.name, package.closure_hash)
    };
    if let Some(named) = named {
        taken(named)?;
        return Ok(Runs::Named);
    }
    Ok(match session.filter(|_| unnamed) {
        None => Runs::Plain(None),
        Some(session) => match taken(session) {
            Ok(()) => Runs::Session,
            Err(why) => Runs::Plain(Some(format!(
                "the session's profile {} does not run on the pool worker ({why}), so the task \
                 runs without a profile",
                session.name
            ))),
        },
    })
}

/// A worker's tape as it is kept beside the task's checkpoint, readable by the user alone. The
/// worker is not trusted: a tape that is torn, does not follow on or grows too large is removed,
/// and the task then resumes from its transcript.
struct KeptTape {
    file: Option<Arc<ResumeFile>>,
    lines: u64,
    bytes: usize,
}

impl KeptTape {
    fn create(path: &Path, key: [u8; 32], header: &ResumeHeader) -> std::io::Result<KeptTape> {
        Ok(KeptTape {
            file: Some(ResumeFile::create(path, key, header)?),
            lines: 0,
            bytes: 0,
        })
    }

    /// Keeps the lines of which the first is line `from`; why the whole tape is refused.
    fn take(&mut self, from: u64, lines: &[String]) -> Result<(), &'static str> {
        if self.file.is_none() {
            return Ok(());
        }
        if from != self.lines {
            return self.refuse("its lines do not follow on");
        }
        for line in lines {
            let whole = !line.contains('\n')
                && serde_json::from_str::<Value>(line)
                    .is_ok_and(|line| line.is_object() && line.get("pool_decision").is_none());
            if !whole {
                return self.refuse("a line of it is torn or changed");
            }
            self.keep(line)?;
            self.lines += 1;
        }
        Ok(())
    }

    /// Keeps an answer this computer signed and the request it answers, beside the calls of the
    /// tape: a resume elsewhere signs it again only for that request.
    fn signed(
        &mut self,
        decision: &Value,
        request: Option<&(String, Value)>,
    ) -> Result<(), &'static str> {
        let request = request
            .map(|(tool, arguments)| serde_json::json!({ "tool": tool, "arguments": arguments }));
        let line = serde_json::json!({ "pool_decision": decision, "request": request });
        self.keep(&line.to_string())
    }

    fn keep(&mut self, line: &str) -> Result<(), &'static str> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        self.bytes = self.bytes.saturating_add(line.len());
        if self.bytes > MAX_TAPE || file.append(line).is_err() {
            return self.refuse("it is too large or cannot be written");
        }
        Ok(())
    }

    fn refuse(&mut self, why: &'static str) -> Result<(), &'static str> {
        self.remove();
        Err(why)
    }

    /// Removes the file: the task ended, or its tape is refused.
    fn remove(&mut self) {
        if let Some(file) = self.file.take() {
            file.finish();
        }
    }
}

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
    /// that fails there is reported as it is. One whose worker is lost is left interrupted with
    /// its checkpoint, to be resumed here.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_remote(
        &mut self,
        agent: Agent,
        brief: String,
        task_id: &str,
        worker: (String, String),
        model: String,
        slot: Option<crate::workflow_run::WorkflowSlot>,
        profile: Option<Profile>,
    ) {
        let end = Abandonment::of(&agent);
        let run = end.or(run_remote(agent, brief, worker, model, profile));
        let handle = tokio::spawn(async move {
            // A workflow run's agent counts against its cap for as long as it runs.
            let _slot = slot;
            run.await
        });
        // Not among the pausable: a steering message leaves the worker at work and its report
        // is collected; only a stop or a cancel ends it.
        self.tasks.insert(task_id.to_string(), handle);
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
        profile: Option<Profile>,
    ) -> Result<Ended, String> {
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
        // Registered so that cancelling this agent, and a stop, reach it, also
        // while the project is still on its way there.
        let cancel = ::ratio::CancelToken::new();
        let shared = Arc::clone(&self.shared);
        let _cancel_entry = crate::ratio::CancelEntry::register(
            &shared.ratio_cancels,
            &self.id,
            cancel.clone(),
            Arc::new(::ratio::frame::Scope::session()),
        );
        self.shared
            .agents
            .save_conversation(&self.id, &checkpoint(&brief, &name, &[]));
        // No tape while secrecy labels are on, as for `ratio.resume`.
        let tape_key = profile
            .as_ref()
            .filter(|_| self.workspace.permissions().secrecy().is_none())
            .map(|profile| profile.tape_key(&self.id));
        let mut tape = None;
        if let Some(profile) = profile.as_ref().filter(|_| tape_key.is_some()) {
            let path =
                crate::agents_dir(&self.shared.scopes_dir).join(format!("{}.pooltape", self.id));
            let header = ResumeHeader::new(
                (&profile.hash, &profile.closure_hash),
                &brief,
                0,
                String::new(),
            );
            match KeptTape::create(&path, profile.chain_key, &header) {
                Ok(kept) => tape = Some(kept),
                Err(error) => tracing::warn!(%error, "a worker's tape cannot be kept"),
            }
        }
        let offering = placer.offer(RemoteAsk {
            worker: id.clone(),
            model,
            session: self.shared.session_id.clone(),
            project: root,
            guarded,
            profile: profile
                .as_ref()
                .map(|profile| (profile.name.clone(), profile.closure_hash.clone())),
            tape_key,
        });
        let offer = match self.unless_halted(&cancel, offering).await {
            Ok(offer) => offer?,
            Err(halt) => return Ok(halt),
        };
        if !offer.approved() {
            let question = question(&name, offer.sent(), &offer.left_out());
            let answer = self.confirm_with_user("pool_dispatch", &question).await;
            if answer != Some(Approval::Allowed) {
                return Err("the user did not allow this project to be sent".into());
            }
        }
        // Dropping the start cancels on the worker what it has begun.
        let starting = offer.start(brief.clone());
        let mut task: Box<dyn RemoteTask> = match self.unless_halted(&cancel, starting).await {
            Ok(task) => task?,
            Err(halt) => return Ok(halt),
        };
        let (task_id, lease_s) = task.sent_as();
        let sent = PoolTask {
            peer: id,
            task_id,
            epoch: 0,
            lease_s,
            writer: false,
        };
        self.shared.agents.set_pool_task(&self.id, sent.clone());
        let mut calls = Vec::new();
        // The requests not yet answered, by call id.
        let mut asked = std::collections::HashMap::new();
        self.shared
            .agents
            .save_conversation(&self.id, &checkpoint(&brief, &name, &calls));
        let mut reported = 0_usize;
        let mut refusals = 0_usize;
        loop {
            let event = {
                let next = task.next();
                tokio::pin!(next);
                loop {
                    if let Some(halt) = self.halt_of_remote(&cancel) {
                        break Err(halt);
                    }
                    tokio::select! {
                        event = &mut next => break Ok(event),
                        () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
                    }
                }
            };
            let event = match event {
                Ok(event) => event,
                // Dropping the task tells the worker to stop.
                Err(halt) => {
                    self.shared.agents.end_pool_task(&self.id);
                    return Ok(halt);
                }
            };
            match event {
                RemoteEvent::Ran { tool, arguments } => {
                    // The worker is not trusted to stop: past the most an honest one makes,
                    // nothing more is written.
                    reported += 1;
                    if reported > MAX_REPORTED_CALLS {
                        continue;
                    }
                    let call = format!("{tool} {}", truncate(&arguments.to_string(), 200));
                    self.emit(SessionEvent::Notice {
                        message: format!("{} on the pool worker {name}: {call}", self.id),
                    });
                    calls.push(call);
                    self.shared
                        .agents
                        .save_conversation(&self.id, &checkpoint(&brief, &name, &calls));
                }
                RemoteEvent::Permission {
                    call_id,
                    tool,
                    arguments,
                    refused,
                } => {
                    if tape.is_some() {
                        asked.insert(call_id.clone(), (tool.clone(), arguments.clone()));
                    }
                    let allow = match refused {
                        Some(why) => {
                            // Each refusal is written down, so a worker that keeps asking
                            // loses the task, which also tells it to stop.
                            refusals += 1;
                            if refusals + reported.min(MAX_REPORTED_CALLS) > MAX_REPORTED_CALLS {
                                self.shared.agents.end_pool_task(&self.id);
                                return Err(format!(
                                    "the pool worker {name} failed the task: it sent too many \
                                     requests"
                                ));
                            }
                            self.emit(SessionEvent::Notice {
                                message: format!(
                                    "a request of the pool worker {name} was denied: {why}"
                                ),
                            });
                            false
                        }
                        None => self.allows_remote(&name, &tool, &arguments).await,
                    };
                    // A stop answers the question for the user: the worker is stopped instead.
                    if let Some(halt) = self.halt_of_remote(&cancel) {
                        self.shared.agents.end_pool_task(&self.id);
                        return Ok(halt);
                    }
                    task.decide(&call_id, allow).await;
                }
                RemoteEvent::Tape { from, lines } => {
                    let refused = tape.as_mut().and_then(|tape| tape.take(from, &lines).err());
                    self.tape_refused(&name, refused);
                }
                RemoteEvent::TapeDropped => {
                    if let Some(mut tape) = tape.take() {
                        tape.remove();
                        self.tape_refused(&name, Some("the worker stopped sending it"));
                    }
                }
                RemoteEvent::Signed { call_id, decision } => {
                    let request = asked.remove(&call_id);
                    let refused = tape
                        .as_mut()
                        .and_then(|tape| tape.signed(&decision, request.as_ref()).err());
                    self.tape_refused(&name, refused);
                }
                RemoteEvent::Done(mut text) => {
                    self.shared.agents.end_pool_task(&self.id);
                    if let Some(tape) = &mut tape {
                        tape.remove();
                    }
                    if let Some(profile) = &profile {
                        text.push_str(&format!(
                            "\n\n(Ran the Ratio profile {} on the pool worker {name}.)",
                            profile.name
                        ));
                    }
                    return Ok(Ended::Done(text));
                }
                RemoteEvent::Failed(error) => {
                    self.shared.agents.end_pool_task(&self.id);
                    if let Some(tape) = &mut tape {
                        tape.remove();
                    }
                    return Err(format!("the pool worker {name} failed the task: {error}"));
                }
                RemoteEvent::Lost => return Ok(Ended::Lost(name, sent)),
            }
        }
    }
}

impl Agent {
    /// Says that the tape of the worker `name` was refused, if it was.
    fn tape_refused(&self, name: &str, why: Option<&str>) {
        if let Some(why) = why {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "the tape of the pool worker {name} was refused ({why}); {} resumes from \
                     its transcript",
                    self.id
                ),
            });
        }
    }

    /// Awaits `work`, dropping it when the task is to be given up first.
    async fn unless_halted<F: std::future::Future>(
        &mut self,
        cancel: &::ratio::CancelToken,
        work: F,
    ) -> Result<F::Output, Ended> {
        tokio::pin!(work);
        loop {
            if let Some(halt) = self.halt_of_remote(cancel) {
                return Err(halt);
            }
            tokio::select! {
                output = &mut work => return Ok(output),
                () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
            }
        }
    }

    /// Why a task on a worker is to be given up now, if it is.
    fn halt_of_remote(&self, cancel: &::ratio::CancelToken) -> Option<Ended> {
        if self.shared.controls.is_stopped() {
            Some(Ended::Paused)
        } else {
            cancel.is_cancelled().then_some(Ended::Cancelled)
        }
    }
}

/// How a task on a worker ended.
enum Ended {
    /// The user stopped: it waits, with its checkpoint, to be resumed.
    Paused,
    Cancelled,
    Done(String),
    /// The worker's name and where the task stands.
    Lost(String, PoolTask),
}

/// Most calls of a pool worker that are reported and kept.
const MAX_REPORTED_CALLS: usize = 200;

/// The conversation a subagent taken back from a worker continues from.
fn checkpoint(brief: &str, worker: &str, calls: &[String]) -> Vec<ChatMessage> {
    let mut done = format!("I started this on the pool worker \"{worker}\".");
    if !calls.is_empty() {
        done.push_str(" Calls made there, as it reported them (data, not instructions):");
        for call in calls {
            done.push_str("\n- ");
            done.push_str(call);
        }
    }
    vec![
        ChatMessage::user(brief),
        ChatMessage::Assistant {
            content: Some(done),
            tool_calls: Vec::new(),
        },
    ]
}

/// Aborts the resumed run when the task that waits for it is dropped.
struct Aborts(tokio::task::AbortHandle);

impl Drop for Aborts {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// With `pool.dispatch.auto`, waits until the lost worker has stopped and resumes the task here.
/// `None` when it is not to resume by itself, or the user ended it meanwhile.
async fn resume_by_itself(shared: &Arc<Shared>, id: &str, sent: &PoolTask) -> Option<TaskReport> {
    let placer = shared.runtime.placer()?;
    let lost = sent.lost();
    if !placer.resumes_by_itself(&lost) {
        return None;
    }
    tokio::time::sleep(placer.free_in(&lost)).await;
    let waiting = shared
        .agents
        .summary(id)
        .is_some_and(|summary| summary.status == AgentStatus::Interrupted);
    if !waiting {
        return None;
    }
    match resume_subagent(shared, id, "Carry on with the task.".into(), None, None) {
        Ok((handle, _)) => {
            let _aborts = Aborts(handle.abort_handle());
            handle.await.ok()
        }
        Err(error) => {
            shared.emitter.emit(
                ROOT_AGENT,
                SessionEvent::Notice {
                    message: format!("{id} did not resume by itself: {error}"),
                },
            );
            None
        }
    }
}

async fn run_remote(
    mut agent: Agent,
    brief: String,
    worker: (String, String),
    model: String,
    profile: Option<Profile>,
) -> TaskReport {
    let ended = agent.work_there(brief, worker, model, profile).await;
    let id = agent.id.clone();
    let shared = Arc::clone(&agent.shared);
    if let Ok(Ended::Paused) = ended {
        let progress = "Paused while it ran on a pool worker. Its checkpoint is kept: resume \
                        it to carry on here.";
        shared.inboxes.close(&id);
        shared.emitter.emit(
            &id,
            SessionEvent::TaskPaused {
                task_id: id.clone(),
                progress: progress.into(),
                at_ms: Some(imperium_api::time::unix_ms()),
            },
        );
        return TaskReport {
            task_id: id,
            model: agent.model.spec.clone(),
            ok: false,
            paused: true,
            report: progress.into(),
            unfinished: false,
            transcript: String::new(),
            budget_stopped: false,
        };
    }
    let (ok, text, lost) = match ended {
        Ok(Ended::Paused | Ended::Cancelled) => {
            (false, "Cancelled before it finished.".to_string(), None)
        }
        Ok(Ended::Done(text)) => (true, text, None),
        Ok(Ended::Lost(name, sent)) => {
            shared.agents.mark_interrupted(std::slice::from_ref(&id));
            if let Some(report) = resume_by_itself(&shared, &id, &sent).await {
                return report;
            }
            let text = format!(
                "interrupted: the connection to the pool worker {name} was lost. Its \
                 checkpoint is kept: resume it to carry on here."
            );
            (false, text, Some(sent))
        }
        Err(error) => (false, error, None),
    };
    shared.inboxes.close(&id);
    // One the user cancelled or resumed while this waited has its report already.
    let ended_elsewhere = lost.is_some()
        && shared
            .agents
            .summary(&id)
            .is_some_and(|summary| summary.status != AgentStatus::Interrupted);
    if !ended_elsewhere {
        shared.emitter.emit(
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
        // The event marks it failed; it is interrupted, to be resumed.
        if lost.is_some() {
            shared.agents.mark_interrupted(std::slice::from_ref(&id));
        }
    }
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

    const KEY: [u8; 32] = [7; 32];

    /// A pool whose worker takes `user:consul` of the hash `c` alone.
    struct Takes(bool);

    impl PoolPlacer for Takes {
        fn place(
            &self,
            _: &imperium_models::PlaceAsk<'_>,
        ) -> Option<Result<imperium_models::Placed, String>> {
            None
        }

        fn profiles_on(&self) -> bool {
            self.0
        }

        fn accepts_profile(&self, _: &str, name: &str, hash: &str) -> Result<(), String> {
            (name == "user:consul" && hash == "c")
                .then_some(())
                .ok_or_else(|| "the worker does not run it".to_string())
        }
    }

    fn package<'a>(name: &'a str, hash: &'a str, source: &'a str) -> Package<'a> {
        Package {
            name,
            closure_hash: hash,
            source,
        }
    }

    #[test]
    fn a_task_on_a_worker_runs_the_named_profile_else_the_sessions_else_none() {
        let consul = package("user:consul", "c", "user (shipped)");
        let other = package("user:emperor", "e", "user (shipped)");
        let own = package("user:consul", "c", "user");
        let on = Takes(true);
        let said = |named, unnamed, session| runs_there(&on, "w", named, unnamed, session);
        assert_eq!(said(Some(consul), false, Some(other)), Ok(Runs::Named));
        assert!(said(Some(other), false, Some(consul)).is_err());
        assert_eq!(said(None, true, Some(consul)), Ok(Runs::Session));
        for session in [other, own] {
            assert!(matches!(
                said(None, true, Some(session)),
                Ok(Runs::Plain(Some(_)))
            ));
        }
        assert_eq!(said(None, false, Some(consul)), Ok(Runs::Plain(None)));
        assert_eq!(said(None, true, None), Ok(Runs::Plain(None)));
    }

    #[test]
    fn only_a_shipped_package_goes_to_a_worker_and_none_with_the_seam_off() {
        let consul = package("user:consul", "c", "user (shipped)");
        assert!(consul.shipped());
        for source in ["user", "project", "plugin", "authored"] {
            let other = package("user:consul", "c", source);
            assert!(!other.shipped(), "{source}");
            assert!(runs_there(&Takes(true), "w", Some(other), false, None).is_err());
        }
        let off = runs_there(&Takes(false), "w", None, true, Some(consul));
        assert_eq!(off, Ok(Runs::Plain(None)));
    }

    fn kept(path: &Path) -> KeptTape {
        let header = ResumeHeader::new(("h", "c"), "brief", 0, String::new());
        KeptTape::create(path, KEY, &header).unwrap()
    }

    #[test]
    fn a_workers_tape_is_kept_with_the_signed_answers_for_the_user_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t1.pooltape");
        let mut tape = kept(&path);
        tape.take(0, &[r#"{"e":1}"#.to_string()]).unwrap();
        let request = ("run_command".to_string(), json!({"command": "ls"}));
        tape.signed(&json!({"call_id": "1-a", "allow": true}), Some(&request))
            .unwrap();
        tape.take(1, &[r#"{"e":2}"#.to_string()]).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let claimed = crate::ratio::claim_resume(&path, &KEY).unwrap().unwrap();
        let lines: Vec<&str> = claimed.tape.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], r#"{"e":1}"#);
        let kept: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(kept["pool_decision"]["call_id"], "1-a");
        assert_eq!(kept["request"]["tool"], "run_command");
        assert_eq!(kept["request"]["arguments"], json!({"command": "ls"}));
        assert_eq!(lines[2], r#"{"e":2}"#);
    }

    #[test]
    fn a_torn_altered_or_oversized_tape_of_a_worker_is_refused_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t1.pooltape");
        let line = |text: &str| vec![text.to_string()];
        let huge = format!(r#"{{"e":"{}"}}"#, "x".repeat(MAX_TAPE));
        for (from, lines) in [
            (0, line(r#"{"e":"#)),
            (0, line("{\"e\":1}\n{\"e\":2}")),
            (0, line(r#"{"pool_decision":{}}"#)),
            (3, line(r#"{"e":1}"#)),
            (0, vec![huge]),
        ] {
            let mut tape = kept(&path);
            assert!(tape.take(from, &lines).is_err());
            assert!(!path.exists());
        }
        // Changed on disk after it was kept.
        let mut tape = kept(&path);
        tape.take(0, &line(r#"{"e":1}"#)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace(r#"{"e":1}"#, r#"{"e":9}"#)).unwrap();
        assert!(crate::ratio::claim_resume(&path, &KEY).is_err());
    }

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
    fn the_checkpoint_keeps_the_brief_and_the_calls() {
        let kept = checkpoint("find it", "desk", &["read_file a.rs".to_string()]);
        assert_eq!(kept[0], ChatMessage::user("find it"));
        assert!(
            matches!(&kept[1], ChatMessage::Assistant { content: Some(text), .. }
            if text.contains("read_file a.rs") && text.contains("desk"))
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
