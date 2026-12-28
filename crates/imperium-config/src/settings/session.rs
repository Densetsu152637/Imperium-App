use super::*;

/// `[sessions]`: how sessions are started, and when they are archived on their own (see
/// docs/14-projects-and-automation.md#archiving-sessions). An archived session stops running but
/// keeps its journal; unarchiving resumes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SessionSettings {
    /// Where sessions started on a git worktree put it: `<worktree_dir>/<repo>/<branch>`. When
    /// unset, worktrees go in `<repo>/.worktrees/<branch>` (excluded from git).
    ///
    /// Deprecated in favour of `worktrees.location`: while `worktrees.location` is left at its
    /// default, a set `worktree_dir` still applies, as [`WorktreeSettings::effective_location`]
    /// says.
    pub worktree_dir: Option<PathBuf>,
    /// Archive an idle session after this many days without activity; 0 turns it off.
    pub auto_archive_after_days: u32,
    /// Archive a session once the pull request it watches is merged or closed.
    pub auto_archive_on_pr_close: bool,
    /// Keep every agent's state (a subagent's conversation, plan, and usage) in
    /// `<data>/sessions/<id>.agents/`, so finished subagents can be resumed after a restart.
    pub agent_state_keep: bool,
    /// Record a git checkpoint of a session's files before each root turn that changes them, so
    /// the files and the conversation can be rewound (folders in git repositories only).
    pub checkpoints: bool,
    /// The largest file that can be attached to a message, in MiB.
    pub attachment_max_mib: u32,
    /// Keep every request of the user's messages until it is settled, and hold a turn that
    /// would end over an open one.
    pub requests: bool,
}

impl SessionSettings {
    /// Forgets a `worktree_dir` that [`Self::validate_worktree_dir`] would refuse, so a bad value
    /// in the user's file costs only that setting. Returns the warning, if any.
    pub(crate) fn drop_invalid_worktree_dir(&mut self) -> Option<String> {
        let message = self.validate_worktree_dir().err()?;
        self.worktree_dir = None;
        Some(format!(
            "ignored sessions.worktree_dir: {message}; worktrees go in the repository"
        ))
    }

    /// Checks the deprecated `worktree_dir`: it stands in for `worktrees.custom_path`
    /// ([`WorktreeSettings::effective_location`]), so it must be absolute and must not hold a
    /// brace, which the template would read as a placeholder.
    pub fn validate_worktree_dir(&self) -> Result<(), String> {
        let Some(dir) = self
            .worktree_dir
            .as_ref()
            .filter(|dir| !dir.as_os_str().is_empty())
        else {
            return Ok(());
        };
        if !dir.is_absolute() {
            return Err(format!(
                "sessions.worktree_dir {} must be an absolute path",
                dir.display()
            ));
        }
        if dir.to_string_lossy().contains(['{', '}']) {
            return Err(format!(
                "sessions.worktree_dir {} must not contain {{ or }}: use worktrees.custom_path \
                 for a template",
                dir.display()
            ));
        }
        Ok(())
    }
}

impl Default for SessionSettings {
    fn default() -> Self {
        SessionSettings {
            worktree_dir: None,
            auto_archive_after_days: 0,
            auto_archive_on_pr_close: true,
            agent_state_keep: true,
            checkpoints: true,
            attachment_max_mib: 10,
            requests: true,
        }
    }
}

/// How sessions wait when a provider's usage or rate limit is hit (each session can override).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ResumeSettings {
    /// `wait_for_reset`, `at_time`, `retry_every`, or `stop`.
    pub mode: String,
    /// `HH:MM` local time, for `at_time`.
    pub at_time: Option<String>,
    pub retry_every_minutes: u32,
    pub max_wait_hours: u32,
}

impl Default for ResumeSettings {
    fn default() -> Self {
        ResumeSettings {
            mode: "wait_for_reset".into(),
            at_time: None,
            retry_every_minutes: 5,
            max_wait_hours: 12,
        }
    }
}
