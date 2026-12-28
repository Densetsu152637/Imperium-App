//! Continuing a stopped or interrupted run from its journal, never with more authority than
//! it started with nor than its session has now.

use std::sync::Arc;
use std::time::Duration;

use imperium_engine::{RunJournal, Session, WorkflowGuard};
use imperium_protocol::methods::{
    WORKFLOW_DEFAULT_BUDGET_TOKENS, WORKFLOW_DEFAULT_LIMIT, WORKFLOW_DEFAULT_MAX_AGENTS,
    WorkflowEvent, WorkflowStatus,
};
use imperium_protocol::session::AgentStatus;

use super::journal::{self, MAX_AUTO_RESUMES};
use super::{Pending, Record, live, lock};
use crate::DaemonState;

/// What a child that was working when the daemon died is told.
const CONTINUE: &str =
    "The daemon stopped while you were working. Continue the task from where you were.";

/// Gives the interrupted children their follow-up, under the same task ids, before the replay
/// reaches the joins that wait for them.
pub(super) fn continue_children(session: &Session) {
    for agent in session.agents() {
        if agent.agent_id != "root"
            && matches!(agent.status, AgentStatus::Interrupted | AgentStatus::Paused)
            && let Err(error) = session.continue_agent(&agent.agent_id, CONTINUE.to_owned())
        {
            tracing::warn!(agent = %agent.agent_id, %error, "a workflow child was not resumed");
        }
    }
}

/// Cuts a tape after its last whole line: a write the power or a full disk cut short would
/// make the whole tape unreadable, and the next line would be appended to it.
fn cut_torn_line(tape: &std::path::Path) -> std::io::Result<()> {
    let bytes = match std::fs::read(tape) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let whole = bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |end| end + 1);
    if whole < bytes.len() {
        let file = std::fs::OpenOptions::new().write(true).open(tape)?;
        file.set_len(whole as u64)?;
        file.sync_all()?;
    }
    Ok(())
}

impl DaemonState {
    /// Continues run `id` from its journal; an error names why nothing was started.
    pub(crate) fn resume_workflow(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let _one_at_a_time = lock(&self.workflow_runs.resuming);
        if self
            .workflow_runs
            .get(id)
            .is_some_and(|record| live(lock(&record).run.status))
        {
            return Err("the run is still going".into());
        }
        if !self.settings().ratio.enabled {
            return Err("`ratio.enabled` is off".into());
        }
        let dir = journal::dir(self.paths().data_dir(), id).ok_or("no such workflow run")?;
        let mut header = journal::load(&dir)?;
        if !matches!(
            header.status,
            WorkflowStatus::Stopped | WorkflowStatus::Running | WorkflowStatus::Queued
        ) {
            return Err("only a stopped run can be resumed".into());
        }
        let session = self.session(id).ok_or("the run's session is not open")?;
        // The old turn's end would otherwise be read as the resumed run's.
        if session.turn_message().is_some() {
            return Err("the run is still stopping; try again in a moment".into());
        }
        let hash = self.workflow_package_hash(
            &header.workflow,
            self.summary(&session).environment_id.as_deref(),
        )?;
        let now = imperium_api::time::unix_ms();
        // A run that was still waiting for its turn starts afresh, its clock included.
        let never_began = header.never_began(&dir);
        if never_began {
            header.started_ms = now;
        }
        if let Some(why) = header.refusal(&dir, &hash, now) {
            return Err(why);
        }
        if !never_began && session.workspace().permissions().secrecy().is_some() {
            return Err("with `ratio.secrets` on a run cannot be resumed".into());
        }
        let folders = self.summary(&session).folders;
        if folders.iter().any(|f| !header.folders.contains(f)) {
            return Err("the run's environment now reaches folders it did not start with".into());
        }
        if header.read_only && !session.workspace().is_read_only() {
            return Err("the run started read only and its session is not".into());
        }
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| "the daemon cannot watch a run now")?;
        session.set_permission_mode(journal::narrower(header.mode, session.permission_mode()));

        let limits = header.limits.clone();
        let state = Arc::downgrade(self);
        let note_id = id.to_owned();
        let guard = Arc::new(WorkflowGuard::new(
            header.workflow.clone(),
            header.hosted_strong,
            limits.limit.unwrap_or(WORKFLOW_DEFAULT_LIMIT),
            limits.max_agents.unwrap_or(WORKFLOW_DEFAULT_MAX_AGENTS),
            limits
                .budget_tokens
                .unwrap_or(WORKFLOW_DEFAULT_BUDGET_TOKENS),
            Duration::from_secs(header.wall_left(now)),
            Box::new(move |note| {
                if let Some(state) = state.upgrade() {
                    state.workflow_note(&note_id, note);
                }
            }),
        ));
        guard.restore(header.tokens, header.agents);
        cut_torn_line(&journal::tape(&dir)).map_err(|_| "the run journal cannot be repaired")?;
        guard.set_journal(RunJournal {
            tape: journal::tape(&dir),
            resume_after: (!never_began)
                .then(|| Duration::from_millis(now.saturating_sub(header.started_ms))),
        });
        session.set_workflow_guard(Arc::clone(&guard));
        session.keep_turns(false);
        if session.is_stopped() {
            session.resume_work();
        }
        let events = session.subscribe();

        header.status = WorkflowStatus::Running;
        journal::save(&dir, &header).map_err(|_| "the run journal cannot be written")?;
        let mut record = Record::new(id, &header.workflow, limits, header.hosted_strong);
        record.parent = header.parent.clone();
        record.journal = Some(dir);
        // A client that shows the earlier attempt reads only higher event numbers.
        if let Some(earlier) = self.workflow_runs.get(id) {
            record.run.last_seq = lock(&earlier).run.last_seq;
        }
        self.workflow_runs.add(record);
        self.workflow_report(
            id,
            WorkflowEvent::RunStarted {
                workflow: header.workflow.clone(),
            },
        );
        self.queue_workflow(Pending {
            session,
            guard,
            events,
            args: header.args.to_string(),
            runtime,
            resume: !never_began,
        });
        Ok(())
    }

    /// After a restart: continues the runs the daemon was stopped under. A run the user
    /// stopped stays stopped.
    pub fn resume_workflows(self: &Arc<Self>) {
        let root = self
            .paths()
            .data_dir()
            .join(crate::state::protect::WORKFLOW_RUNS_DIR);
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        let on = self.settings().workflow.resume_on_start;
        for entry in entries.flatten() {
            let dir = entry.path();
            let (Some(id), Ok(mut header)) = (
                entry.file_name().to_str().map(str::to_owned),
                journal::load(&dir),
            ) else {
                continue;
            };
            if !matches!(
                header.status,
                WorkflowStatus::Running | WorkflowStatus::Queued
            ) {
                continue;
            }
            let attempt = on && header.auto_resumes < MAX_AUTO_RESUMES;
            // Counted before the try, so a resume that kills the daemon is counted too.
            header.auto_resumes += u32::from(attempt);
            if !attempt {
                header.status = WorkflowStatus::Stopped;
            }
            if journal::save(&dir, &header).is_err() || !attempt {
                continue;
            }
            if let Err(error) = self.resume_workflow(&id) {
                tracing::warn!(run = %id, %error, "a workflow run was not resumed");
                header.status = if header.wall_left(imperium_api::time::unix_ms()) == 0 {
                    WorkflowStatus::Failed
                } else {
                    WorkflowStatus::Stopped
                };
                let _ = journal::save(&dir, &header);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cut_torn_line;

    #[test]
    fn a_torn_last_line_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let tape = dir.path().join("tape.jsonl");
        for torn in [&b"{\"half\":"[..], &[0xe2u8, 0x82][..]] {
            std::fs::write(&tape, [&b"{}\n"[..], torn].concat()).unwrap();
            cut_torn_line(&tape).unwrap();
            assert_eq!(std::fs::read(&tape).unwrap(), b"{}\n");
        }
    }
}
