//! What an agent may do during a review or on its own initiative: the sources it cites, the
//! sessions it starts and the tools it may call.

use crate::DaemonState;
use imperium_protocol::agents::EnvironmentAgent;
use imperium_protocol::initiative::{Initiative, NoticeKind};
use imperium_protocol::methods::EnvironmentInfo;
use std::path::{Component, Path};
use std::sync::Arc;

use super::REVIEW_TOOLS;
use super::limits::Ticket;
use super::schedule::{announce, notice, user_active};
use super::watch::follow_up_turn;

/// [`check_source`] for the agent's own call: an issue or pull request the running review showed
/// it (`owner/name#12`) is a source too. It was read by the daemon before the review started, so
/// the path check does not apply to it.
pub(crate) fn check_agent_source(
    daemon: &DaemonState,
    env: &EnvironmentInfo,
    agent_id: &str,
    source: &str,
) -> Result<(), String> {
    if daemon.initiative().is_forge_ref(agent_id, source) {
        return Ok(());
    }
    check_source(daemon, env, source)
}

/// Checks that `source` names something the agent could have read: a file or folder inside the
/// environment's folders (optionally with a `#heading` or `:line`), or a session of the
/// environment's it was shown. The daemon cannot check that it says what the agent claims.
pub(crate) fn check_source(
    daemon: &DaemonState,
    env: &EnvironmentInfo,
    source: &str,
) -> Result<(), String> {
    let source = source.trim();
    let refused = || {
        format!(
            "source {source:?} is not something you read in this environment: name a file or folder inside its folders (for example docs/backlog.md#next) or a session id from the list"
        )
    };
    if source.is_empty() {
        return Err(refused());
    }
    let path_part = path_of(source);
    if is_session_of(daemon, env, path_part) {
        return Ok(());
    }
    let candidate = Path::new(path_part);
    if path_part.is_empty()
        || candidate
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(refused());
    }
    // Folders on another machine cannot be looked at from here: a clean relative path will do.
    if env.runtime.is_remote() {
        return if candidate.is_relative() {
            Ok(())
        } else {
            Err(refused())
        };
    }
    if exists_in_folders(env, candidate) {
        return Ok(());
    }
    Err(refused())
}

/// The path in a source: without its `#heading` and its `:line`.
fn path_of(source: &str) -> &str {
    let path_part = source.split('#').next().unwrap_or_default();
    match path_part.rsplit_once(':') {
        Some((path, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) => path,
        _ => path_part,
    }
}

/// Whether `id` is a session (running or archived) of the environment.
fn is_session_of(daemon: &DaemonState, env: &EnvironmentInfo, id: &str) -> bool {
    daemon.session(id).is_some_and(|session| {
        daemon.summary(&session).environment_id.as_deref() == Some(env.id.as_str())
    }) || daemon.archived_sessions().iter().any(|archived| {
        archived.session_id == id && archived.environment_id.as_deref() == Some(env.id.as_str())
    })
}

/// Whether the path exists inside one of the environment's folders.
fn exists_in_folders(env: &EnvironmentInfo, candidate: &Path) -> bool {
    env.folders.iter().any(|folder| {
        let folder = Path::new(folder);
        let full = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            folder.join(candidate)
        };
        full.starts_with(folder) && full.exists()
    })
}

/// Checks a `start_session` the agent makes during an initiative turn and takes a slot for it.
/// Outside `act`, without a reason and a source, with a source that is not a file or session of
/// the environment, while the user is active, or past a limit, it is refused with a message the
/// agent reads.
pub(crate) fn permit_start(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
    reason: Option<&str>,
    source: Option<&str>,
    chat: Option<&str>,
) -> Result<Ticket, String> {
    let settings = daemon.settings();
    let book = daemon.initiative();
    let mode = book.review_mode(&agent.id).unwrap_or(agent.initiative);
    if agent.initiative != Initiative::Act || mode != Initiative::Act {
        return Err(
            "this is an initiative turn and you are not in act mode (or today's limit is reached): do not start sessions; record the work with suggest_work and the user starts it".to_string(),
        );
    }
    if reason.is_none_or(|text| text.trim().is_empty())
        || source.is_none_or(|text| text.trim().is_empty())
    {
        return Err(
            "during an initiative turn start_session needs `reason` (why now) and `source` (what you read: a file and heading, or a session id); without a source, do not start it".to_string(),
        );
    }
    // A review that was shown text other people wrote on a forge starts nothing, whatever it
    // cites: the source cannot tell what the agent was persuaded by. It can suggest, and the
    // user starts.
    if book.forge_shown(&agent.id) {
        return Err(
            "this review was shown issues or pull requests, which are text other people wrote, so you cannot start a session in it; record the work with suggest_work and the user starts it".to_string(),
        );
    }
    // The follow-up to a report runs in the chat, where a suggestion written from forge text
    // may have been read back.
    if chat.is_some_and(|session| book.session_read_forge(&agent.id, session)) {
        return Err(
            "this conversation has read a suggestion written from issues or pull requests, so \
             you cannot start a session from it; record the work with suggest_work in a review \
             and the user starts it"
                .to_string(),
        );
    }
    check_source(daemon, env, source.unwrap_or_default())?;
    if user_active(daemon, &env.id) {
        return Err(
            "the user is active in this environment, so you do not start work now; record it with suggest_work".to_string(),
        );
    }
    book.begin_start(
        &agent.id,
        settings.initiative.max_sessions_per_day,
        settings.initiative.max_concurrent,
    )
}

/// A brief with its source named, when the agent's wording does not already.
pub(crate) fn with_source(brief: &str, source: Option<&str>) -> String {
    match source.map(str::trim).filter(|source| !source.is_empty()) {
        Some(source) if !brief.to_lowercase().contains(&source.to_lowercase()) => {
            format!("{}\n\n(From {source}.)", brief.trim_end())
        }
        _ => brief.to_string(),
    }
}

/// Tells the user the agent started a session.
pub(crate) fn announce_started(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
    session_id: &str,
    reason: &str,
) {
    notice(
        daemon,
        env,
        agent,
        NoticeKind::Started,
        format!("{} started a session", agent.name),
        reason.to_string(),
        Some(session_id.to_string()),
    );
    announce(daemon, &agent.id);
}

/// The refusal the launcher gives a tool call during a review, or none when it is allowed.
pub(crate) fn review_restriction(
    daemon: &DaemonState,
    agent_id: &str,
    tool: &str,
    review: bool,
) -> Option<String> {
    if !review && !follow_up_turn(daemon, agent_id) {
        return None;
    }
    // The follow-up to a report is held to the same tools, except that it records nothing:
    // `start_session` is its only way to act, through the same checks and limits.
    let recording = matches!(tool, "suggest_work" | "work_digest");
    // `review` is true for a call made in the review's own session.
    if REVIEW_TOOLS.contains(&tool) && (review || !recording) {
        return None;
    }
    Some(if review {
        format!(
            "{tool} is not available during an initiative review: only reading, searching and recording suggestions (suggest_work, work_digest) are allowed"
        )
    } else {
        format!(
            "{tool} is not available while you follow up on a session you started on your own initiative: only reading and searching, and starting a session within your limits, are allowed"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_path_loses_its_heading_and_line() {
        assert_eq!(path_of("docs/a.md"), "docs/a.md");
        assert_eq!(path_of("docs/a.md#next"), "docs/a.md");
        assert_eq!(path_of("docs/a.md:12"), "docs/a.md");
        assert_eq!(path_of("docs/a.md:12#top"), "docs/a.md");
        // A colon that is not followed by digits only stays part of the path.
        assert_eq!(path_of("docs/a.md:x"), "docs/a.md:x");
        assert_eq!(path_of("docs/a.md:"), "docs/a.md:");
        assert_eq!(path_of("#only"), "");
    }
}
