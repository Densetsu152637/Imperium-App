//! The shared commit and push of what a fix session changed, in the stages of [`stages`]. Each stage either passes or ends the delivery with a [`Halt`], which says
//! what to tell the user and what [`Delivered`] to return.

use std::path::Path;
use std::sync::Arc;

use imperium_github::{GitHub, git};

use super::{
    announce_with, check_push_target, ci_config_paths, conflict, neutralise, push_approval,
    repository_allows,
};
use crate::DaemonState;
use crate::review::Step;

/// What a session's work became.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivered {
    /// The commit was pushed.
    Pushed,
    /// The session changed nothing.
    Nothing,
    /// The user declined the push; the commit stays where it was made.
    Declined,
    /// Something stopped the commit or the push.
    Failed,
}

/// A commit and push of what a session changed.
pub(crate) struct Delivery<'a> {
    pub repo: &'a str,
    pub number: u64,
    pub branch: &'a str,
    pub dir: &'a Path,
    pub session_id: Option<String>,
    pub summary: &'a str,
    /// The commit message's first line.
    pub title: String,
    /// `ci` or `review`, for the events.
    pub trigger: &'a str,
    pub ids: &'a [u64],
    /// A warning the push approval starts with.
    pub note: Option<String>,
    /// The push asks whatever `push` is set to.
    pub always_ask: bool,
    /// `dir` is a session's own folder, which must still be on `branch`.
    pub owner_checkout: bool,
    /// The change is a merge of `origin/<this branch>` into the pull request's branch (a
    /// conflict wake): it is concluded here, refused while paths are unresolved or when the
    /// result does not contain the base, and counted as one commit.
    pub merge_base: Option<&'a str>,
}

/// Why a delivery ended before the push: the status and text of the event to send, and the
/// result to return.
struct Halt {
    delivered: Delivered,
    status: &'static str,
    text: String,
}

impl Halt {
    fn failed(text: String) -> Self {
        Halt {
            delivered: Delivered::Failed,
            status: "failed",
            text,
        }
    }
}

/// Sends the events of one delivery.
struct Say<'a> {
    state: &'a DaemonState,
    job: &'a Delivery<'a>,
}

impl Say<'_> {
    fn say(&self, status: &str, text: String) {
        let job = self.job;
        announce_with(
            self.state,
            job.repo,
            job.number,
            status,
            job.session_id.clone(),
            text,
            job.trigger,
            job.ids.to_vec(),
        );
    }
}

/// What the daemon measured over `origin/<branch>..<commit>`.
struct Measured {
    /// Status letter and path of every changed file.
    changes: Vec<(String, String)>,
    /// The changed paths that configure CI or git hooks.
    flagged: Vec<String>,
    /// What the approval calls out.
    warnings: Vec<String>,
}

/// Commits what the session changed in `dir` and pushes it to the pull request's branch: after
/// the user approves, or unasked with `push = "auto"` when nothing is flagged and the job does
/// not always ask. What is pushed is the commit the approval measured, by its hash, whatever
/// `HEAD` is by then. Anything the session left untracked is taken with `git add -A`, and a
/// declined push leaves the commit where it was made. An accepted push resets the pull
/// request's attempt count. Never force-pushes.
pub(crate) async fn deliver(
    state: &Arc<DaemonState>,
    github: &dyn GitHub,
    job: Delivery<'_>,
) -> Delivered {
    let say = Say { state, job: &job };
    match stages(state, github, &job, &say).await {
        Ok(delivered) => delivered,
        Err(halt) => {
            say.say(halt.status, halt.text);
            halt.delivered
        }
    }
}

/// The stages in order: the checkout, the repository's config, the commit, the measurement, the
/// approval, then the push.
async fn stages(
    state: &Arc<DaemonState>,
    github: &dyn GitHub,
    job: &Delivery<'_>,
    say: &Say<'_>,
) -> Result<Delivered, Halt> {
    ensure_on_branch(job).await?;
    vet_commit(job).await?;
    let sha = commit(state, job).await?;
    let measured = measure(job, &sha).await;
    approve_push(state, job, say, &measured).await?;
    push(state, github, job, &sha).await?;
    say.say("pushed", job.summary.to_string());
    Ok(Delivered::Pushed)
}

/// The folder is the pull request's branch checkout, still: if the turn (or the user) moved it
/// elsewhere, nothing is committed on whatever branch it is on now.
async fn ensure_on_branch(job: &Delivery<'_>) -> Result<(), Halt> {
    if !job.owner_checkout {
        return Ok(());
    }
    match git::current_branch(job.dir).await {
        Ok(current) if current == job.branch => Ok(()),
        _ => Err(Halt::failed(
            "the folder is no longer on the pull request's branch, so nothing was committed"
                .to_string(),
        )),
    }
}

/// Nothing the repository's own config names may run in the daemon's commit (filters, signing
/// programs); hooks and fsmonitor are turned off in every daemon git call. The push address must
/// name the repository too.
async fn vet_commit(job: &Delivery<'_>) -> Result<(), Halt> {
    repository_allows(job.dir, Step::Commit, "commit and push the fix yourself")
        .await
        .map_err(Halt::failed)?;
    check_push_target(job.dir, job.repo)
        .await
        .map_err(Halt::failed)
}

/// The commit message: the title, the model's summary (capped) and the attribution trailer.
fn commit_message(job: &Delivery<'_>) -> String {
    format!(
        "{title}\n\n{summary}\n\nImperium-Auto-Fix: session {session}",
        title = job.title,
        summary = job.summary.chars().take(1500).collect::<String>(),
        session = job.session_id.as_deref().unwrap_or("unknown"),
    )
}

/// Commits the folder and returns the commit's hash. A merge is concluded only once every
/// conflict is resolved, and it must contain the base branch, or the pull request would stay in
/// conflict.
async fn commit(state: &DaemonState, job: &Delivery<'_>) -> Result<String, Halt> {
    let (dir, branch, merge_base) = (job.dir, job.branch, job.merge_base);
    if merge_base.is_some()
        && let Some(problem) = conflict::unresolved(dir).await
    {
        return Err(Halt::failed(problem));
    }
    git::stage_all(dir).await.map_err(Halt::failed)?;
    let credits = if let Some(session) = &job.session_id {
        let journal = state.journal_path(session);
        let mode = state.settings().harness.commit_coauthors;
        let root = dir.to_owned();
        tokio::task::spawn_blocking(move || crate::coauthors::staged(&root, &journal, mode, &[]))
            .await
            .map_err(|error| Halt::failed(error.to_string()))?
    } else {
        imperium_engine::coauthors::Credits::default()
    };
    match git::commit_staged(dir, &credits.message(&commit_message(job))).await {
        Ok(true) => credits.committed(),
        // The session may have concluded the merge itself (a command the user approved):
        // what it committed is what is delivered, if it is ahead of the remote branch.
        Ok(false)
            if merge_base.is_some()
                && git::commits_ahead(dir, branch).await.is_ok_and(|n| n > 0) => {}
        Ok(false) => {
            return Err(Halt {
                delivered: Delivered::Nothing,
                status: "nothing",
                text: format!("the session changed nothing: {}", job.summary),
            });
        }
        Err(error) => return Err(Halt::failed(error)),
    }
    // The approval shows what the daemon measured over `origin/<branch>..<commit>`: everything
    // that would leave the machine, including commits that were there before the session ran.
    let sha = git::head(dir).await.map_err(Halt::failed)?;
    if let Some(base) = merge_base
        && !git::contains_origin(dir, base, &sha).await
    {
        return Err(Halt::failed(format!(
            "the commit does not contain origin/{}, so the conflict is not resolved and nothing was pushed",
            neutralise(base, false)
        )));
    }
    Ok(sha)
}

/// Measures what the push would send, up to the commit that is pushed, whatever `HEAD` is by
/// then: the changed files, the CI configuration among them, and anything unusual about the
/// commits.
async fn measure(job: &Delivery<'_>, sha: &str) -> Measured {
    let (dir, branch) = (job.dir, job.branch);
    let mut warnings: Vec<String> = job.note.iter().cloned().collect();
    let changes = match git::changes_up_to(dir, branch, sha).await {
        Ok(changes) => changes,
        Err(error) => {
            warnings.push(format!("the changed files could not be listed: {error}"));
            Vec::new()
        }
    };
    let counted = if job.merge_base.is_some() {
        git::merge_commits_ahead_of(dir, branch, sha).await
    } else {
        git::commits_ahead_of(dir, branch, sha).await
    };
    match counted {
        Ok(1) => {}
        Ok(count) => warnings.push(format!("the push would send {count} commits, not one")),
        Err(error) => warnings.push(format!("the commits to push could not be counted: {error}")),
    }
    let paths: Vec<String> = changes.iter().map(|(_, path)| path.clone()).collect();
    let flagged = ci_config_paths(&paths);
    Measured {
        changes,
        flagged,
        warnings,
    }
}

/// Asks the user when it must: CI configuration or hooks, more than one commit, or a change
/// driven by text other people wrote make the push ask whatever `push` says.
async fn approve_push(
    state: &Arc<DaemonState>,
    job: &Delivery<'_>,
    say: &Say<'_>,
    measured: &Measured,
) -> Result<(), Halt> {
    let asks = job.always_ask
        || !measured.flagged.is_empty()
        || !measured.warnings.is_empty()
        || state.settings().github.autofix.push != "auto";
    if !asks {
        return Ok(());
    }
    let request = push_approval(
        job.repo,
        job.number,
        job.branch,
        &measured.changes,
        &measured.flagged,
        &measured.warnings,
        job.summary,
    );
    say.say("awaiting_approval", job.summary.to_string());
    let approved = state
        .approvals()
        .request(state, "push", request)
        .await
        .unwrap_or(false);
    if approved {
        return Ok(());
    }
    Err(Halt {
        delivered: Delivered::Declined,
        status: "declined",
        text: "the push was declined; the commit stays where it was made".to_string(),
    })
}

/// Pushes the measured commit. A push changes what the user confirmed when they turned GitHub's
/// auto-merge on, so it is turned off first and stays off until they confirm it again in the
/// desktop app; if it cannot be checked or turned off, nothing is pushed. The config and the
/// push address are checked again, as they may have changed while the approval waited. An
/// accepted push resets the pull request's attempt count.
async fn push(
    state: &Arc<DaemonState>,
    github: &dyn GitHub,
    job: &Delivery<'_>,
    sha: &str,
) -> Result<(), Halt> {
    let (dir, repo, number) = (job.dir, job.repo, job.number);
    repository_allows(dir, Step::AutofixPush, "push the fix yourself")
        .await
        .map_err(Halt::failed)?;
    check_push_target(dir, repo).await.map_err(Halt::failed)?;
    crate::pr_monitor::disable_before_push(state, github, repo, number)
        .await
        .map_err(Halt::failed)?;
    git::push_commit(dir, sha, job.branch)
        .await
        .map_err(Halt::failed)?;
    state
        .pr_monitor()
        .ledger()
        .accepted_push(state, repo, number);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job<'a>(summary: &'a str, session: Option<&str>) -> Delivery<'a> {
        Delivery {
            repo: "o/r",
            number: 3,
            branch: "feat",
            dir: Path::new("."),
            session_id: session.map(str::to_string),
            summary,
            title: "fix: x on #3".into(),
            trigger: "ci",
            ids: &[],
            note: None,
            always_ask: false,
            owner_checkout: false,
            merge_base: None,
        }
    }

    #[test]
    fn the_commit_message_has_the_title_summary_and_trailer() {
        assert_eq!(
            commit_message(&job("did it", Some("s1"))),
            "fix: x on #3

did it

Imperium-Auto-Fix: session s1"
        );
        assert!(commit_message(&job("x", None)).ends_with("session unknown"));
        let long = "y".repeat(2000);
        assert_eq!(commit_message(&job(&long, None)).matches('y').count(), 1500);
    }

    #[test]
    fn a_failure_halts_as_failed_and_nothing_halts_as_nothing() {
        let halt = Halt::failed("boom".into());
        assert_eq!(
            (halt.delivered, halt.status, halt.text.as_str()),
            (Delivered::Failed, "failed", "boom")
        );
    }

    #[tokio::test]
    async fn a_folder_not_on_the_branch_is_refused_only_for_an_owner_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let mut owned = job("s", None);
        owned.dir = dir.path();
        assert!(
            ensure_on_branch(&owned).await.is_ok(),
            "other folders are not checked"
        );
        owned.owner_checkout = true;
        let halt = ensure_on_branch(&owned)
            .await
            .expect_err("not a git folder");
        assert_eq!(halt.status, "failed");
        assert_eq!(
            halt.text,
            "the folder is no longer on the pull request's branch, so nothing was committed"
        );
    }
}
