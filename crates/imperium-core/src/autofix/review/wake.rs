//! One wake: the owning session's turn or a replacement session in the pull request's own
//! worktree, then the shared commit and push, then the replies in the review threads.

use imperium_protocol::session::StopCause;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_github::git::MergeStart;
use imperium_github::{GitHub, git};

use super::entry::Entry;
use super::ledger::Running;
use super::replies::{Replies, reply_to_threads};
use super::turn::{
    Owned, Settled, WAKE_TIMEOUT, deny_waiting, owner_turn, settle_agents, untag_later,
};
use super::work::{Place, Voice, Wake, Work, not_woken};
use crate::DaemonState;
use crate::autofix::{
    Delivered, Delivery, check_fetch_target, conflict, deliver, neutralise, prepare_worktree,
    repository_allows, worktree_path,
};

/// What a conflict wake says when there is nothing to merge.
pub(super) fn already_merged(base: &str) -> String {
    format!(
        "this branch already has everything origin/{} has, so there is nothing to merge (GitHub's answer about conflicts may be out of date)",
        neutralise(base, false)
    )
}

/// Fetches the base branch into `dir` and starts merging it (no commit), as the daemon's own
/// safe git. [`fetch_base`] first checks that the repository's config names no program the fetch
/// or the merge would run (a credential helper, a merge driver, a filter).
pub(super) async fn begin_merge(dir: &Path, repo: &str, base: &str) -> Result<MergeStart, String> {
    fetch_base(dir, repo, base).await?;
    git::start_merge(dir, base).await
}

/// Fetches the base branch into `dir` after the checks that come before any git call that
/// reaches the remote: the repository's own config names no program the fetch would run, and
/// `origin` fetches from this repository.
pub(super) async fn fetch_base(dir: &Path, repo: &str, base: &str) -> Result<(), String> {
    repository_allows(dir, crate::review::Step::AutofixPush, "work in it yourself").await?;
    check_fetch_target(dir, repo).await?;
    conflict::fetch_base(dir, base).await
}

/// Where a wake's work ended up, for the commit and the replies.
struct Ran {
    /// The folder to commit in.
    dir: PathBuf,
    session_id: Option<String>,
    /// The session's final text.
    summary: String,
}

/// Runs one wake: the session's turn, then the shared commit and push, then the replies in the
/// review threads the comments were in.
pub(super) async fn wake(
    state: Arc<DaemonState>,
    github: Arc<dyn GitHub>,
    wake: Wake,
    running: Running,
) {
    let _running = running;
    let Wake {
        entry,
        before,
        branch,
        head,
        work,
        ids,
        place,
    } = wake;
    let (repo, number) = (entry.repo.clone(), entry.number);
    let voice = Voice {
        state: &state,
        repo: &repo,
        number,
        trigger: work.trigger(),
        ids: &ids,
    };
    let brief = work.brief(number, &branch);
    let owner_checkout = matches!(place, Place::Owner(_));
    let ran = match place {
        Place::Owner(session) => {
            run_owner(
                &voice,
                &before,
                &work,
                brief.prompt,
                &brief.doing,
                &session,
                &branch,
            )
            .await
        }
        Place::Replacement(why) => {
            let site = Site {
                project: &entry.project,
                branch: &branch,
                head: &head,
            };
            run_replacement(&voice, &work, &site, brief.prompt, &brief.doing, &why).await
        }
    };
    let Some(ran) = ran else {
        return;
    };
    let finish = Finish {
        voice: &voice,
        work: &work,
        branch: &branch,
        title: brief.title,
        owner_checkout,
    };
    conclude(&state, github.as_ref(), &finish, ran).await;
}

/// How a wake's work is delivered.
struct Finish<'a> {
    voice: &'a Voice<'a>,
    work: &'a Work,
    branch: &'a str,
    /// The commit's first line.
    title: String,
    /// The folder is the owning session's own.
    owner_checkout: bool,
}

/// Commits and pushes what the session changed, then replies in the review threads the comments
/// were in, saying what was done (or why not).
async fn conclude(state: &Arc<DaemonState>, github: &dyn GitHub, finish: &Finish<'_>, ran: Ran) {
    let Finish {
        voice,
        work,
        branch,
        owner_checkout,
        ..
    } = finish;
    let Ran {
        dir,
        session_id,
        summary,
    } = ran;
    let delivered = deliver(
        state,
        github,
        Delivery {
            repo: voice.repo,
            number: voice.number,
            branch,
            dir: &dir,
            session_id: session_id.clone(),
            summary: &summary,
            title: finish.title.clone(),
            trigger: voice.trigger,
            ids: voice.ids,
            note: Some(work.push_note(voice.ids)),
            always_ask: true,
            owner_checkout: *owner_checkout,
            merge_base: work.merge_base(),
        },
    )
    .await;
    if matches!(work, Work::Review(_))
        && matches!(delivered, Delivered::Pushed | Delivered::Nothing)
    {
        reply_to_threads(
            state,
            github,
            Replies {
                repo: voice.repo,
                number: voice.number,
                inline: &work.inline_ids(),
                summary: &summary,
                session_id,
                ids: voice.ids,
            },
        )
        .await;
    }
}

/// Starts the merge a conflict wake asks the session to resolve (the daemon fetches the base
/// branch and starts the merge itself; the session only resolves what conflicts). `Err` carries
/// the event to send: the status and text.
async fn start_merge(dir: &Path, repo: &str, base: &str) -> Result<(), (&'static str, String)> {
    match begin_merge(dir, repo, base).await {
        Ok(MergeStart::UpToDate) => Err(("nothing", already_merged(base))),
        Ok(_) => Ok(()),
        Err(error) => Err(("failed", error)),
    }
}

/// The prompt, with the checkout named when the session's own folder is not it (a parent of
/// several repositories): the turn runs in the session's folder and the daemon commits only in
/// `dir`, so the session is told where its edits must go.
pub(super) fn in_checkout(prompt: String, dir: &Path, session_folder: &str) -> String {
    if dir == Path::new(session_folder) {
        return prompt;
    }
    format!(
        "Your working folder holds more than one repository. This pull request is the checkout at \
         {}: make every change, and run every command, inside that folder only, and touch no \
         other repository.\n\n{prompt}",
        neutralise(&dir.display().to_string(), false)
    )
}

/// Runs the wake as a turn of the owning session. `None` when the wake ended without work to
/// commit; what happened has been reported (or, for a race, handed back).
async fn run_owner(
    voice: &Voice<'_>,
    before: &Entry,
    work: &Work,
    prompt: String,
    doing: &str,
    session: &Arc<imperium_engine::Session>,
    branch: &str,
) -> Option<Ran> {
    let (state, repo, number) = (voice.state, voice.repo, voice.number);
    let ledger = state.pr_monitor().ledger();
    let id = session.id().to_string();
    let dir = match crate::pr_monitor::work_folder(
        Arc::clone(session),
        repo.to_string(),
        Some(branch.to_string()),
    )
    .await
    {
        Ok(dir) => PathBuf::from(dir),
        Err(reason) => {
            // The checkout is gone since the wake was chosen: nothing runs in the parent folder.
            ledger.clear_raced(repo, number);
            voice.say("failed", Some(id), reason);
            return None;
        }
    };
    let prompt = in_checkout(prompt, &dir, session.project_dir());
    let merge_base = work.merge_base();
    if let Some(base) = merge_base
        && let Err((status, text)) = start_merge(&dir, repo, base).await
    {
        ledger.clear_raced(repo, number);
        voice.say(status, Some(id), text);
        return None;
    }
    let on_start = || voice.say("started", Some(id.clone()), doing.to_string());
    let outcome = owner_turn(state, session, &prompt, &on_start).await;
    match outcome {
        Owned::Done(summary) => {
            ledger.clear_raced(repo, number);
            Some(Ran {
                dir,
                session_id: Some(id),
                summary,
            })
        }
        Owned::Raced => {
            // Not woken: the merge that was started is put back, and the work is looked at
            // again at the next pass.
            if merge_base.is_some() {
                let _ = git::abort_merge(&dir).await;
            }
            ledger.give_back(state, before);
            state.pr_monitor().announce_flags(state, repo, number);
            not_woken(state, repo, number, &id, voice.trigger, voice.ids);
            None
        }
        Owned::Failed(message) => {
            ledger.clear_raced(repo, number);
            voice.say("failed", Some(id), message);
            None
        }
        Owned::NotStarted(message) => {
            // Nothing ran, so the user's checkout is not left in the middle of a merge.
            if merge_base.is_some() {
                let _ = git::abort_merge(&dir).await;
            }
            ledger.clear_raced(repo, number);
            voice.say("failed", Some(id), message);
            None
        }
    }
}

/// Where a replacement session's worktree comes from.
struct Site<'a> {
    /// The owner's folder, where the worktree is made from unless the repository is watched.
    project: &'a Path,
    /// The pull request's branch.
    branch: &'a str,
    /// The commit GitHub reported as the pull request's head.
    head: &'a str,
}

/// Makes the replacement session's worktree and, for a conflict, starts the merge in it. `None`
/// when that failed or there is nothing to merge; the user has been told.
async fn prepare_replacement(voice: &Voice<'_>, work: &Work, site: &Site<'_>) -> Option<PathBuf> {
    let (state, repo, number) = (voice.state, voice.repo, voice.number);
    let settings = state.settings();
    let project = settings
        .github
        .watch
        .iter()
        .find(|watch| watch.repo.eq_ignore_ascii_case(repo))
        .map_or_else(|| site.project.to_path_buf(), |watch| watch.project.clone());
    let worktree = worktree_path(&settings, state.data_dir(), repo, number);
    if let Err(error) = prepare_worktree(
        &project,
        repo,
        &worktree,
        site.branch,
        &work.local_branch(number),
        site.head,
    )
    .await
    {
        voice.say("failed", None, error);
        return None;
    }
    if let Some(base) = work.merge_base()
        && let Err((status, text)) = start_merge(&worktree, repo, base).await
    {
        voice.say(status, None, text);
        return None;
    }
    Some(worktree)
}

/// Runs the wake as a new unattended session in the pull request's own worktree.
async fn run_replacement(
    voice: &Voice<'_>,
    work: &Work,
    site: &Site<'_>,
    prompt: String,
    doing: &str,
    why: &str,
) -> Option<Ran> {
    let state = voice.state;
    voice.say(
        "started",
        None,
        format!("{why}; a new unattended session is {doing}"),
    );
    // Read before the worktree is made: a settings change during that wait must not change
    // which model this wake uses.
    let model = state.settings().github.autofix.model.clone();
    let worktree = prepare_replacement(voice, work, site).await?;
    let timeout = WAKE_TIMEOUT;
    let (ok, summary, session_id) = state
        .run_prompt(
            &worktree.display().to_string(),
            model.as_deref(),
            prompt,
            work.session_options(),
            timeout,
        )
        .await;
    // Its later model calls (a user who takes it over) are not auto-fix's.
    if let Some(id) = &session_id {
        untag_later(state, id);
    }
    let worker = session_id.as_deref().and_then(|id| state.session(id));
    if !ok {
        // Nobody answers its requests any more: a late "allow" must not run a call in a
        // session already reported as failed.
        if let Some(worker) = worker {
            worker.stop_for(StopCause::Other);
            deny_waiting(state, &worker);
        }
        voice.say("failed", session_id, summary);
        return None;
    }
    // Its subagents share its permissions and edit the same worktree: the commit waits for them.
    if let Some(worker) = worker {
        let failure = match settle_agents(state, &worker, Some(timeout)).await {
            Settled::Done => None,
            Settled::TimedOut => {
                worker.stop_for(StopCause::Timeout);
                deny_waiting(state, &worker);
                Some(
                    "subagents were still working when the wake ended; the session was stopped"
                        .to_string(),
                )
            }
            Settled::Gone(why) => Some(why),
        };
        if let Some(failure) = failure {
            voice.say("failed", session_id, failure);
            return None;
        }
    }
    Some(Ran {
        dir: worktree,
        session_id,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nothing_to_merge_notice_is_exact() {
        assert_eq!(
            already_merged("ma`in"),
            "this branch already has everything origin/ma'in has, so there is nothing to merge (GitHub's answer about conflicts may be out of date)"
        );
    }
}
