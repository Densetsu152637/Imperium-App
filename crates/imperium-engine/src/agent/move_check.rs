//! The permission checks of `move_file`. A move reads and removes its source and writes its
//! destination, so it is judged as all three: the rules for `read_file` and `edit_file` on the
//! source and for `write_file` on the destination hold for it, as do deny and ask rules that
//! name `move_file` itself. A folder is checked entry by entry.

use super::tools::Unrun;
use super::*;

/// The strongest of the decisions of the calls a move is made of.
fn stricter(a: (Decision, bool), b: (Decision, bool)) -> (Decision, bool) {
    let decision = match (a.0, b.0) {
        (Decision::Ask { sticky: x }, Decision::Ask { sticky: y }) => {
            Decision::Ask { sticky: x && y }
        }
        (Decision::Ask { sticky }, _) | (_, Decision::Ask { sticky }) => Decision::Ask { sticky },
        (first, _) => first,
    };
    (decision, a.1 || b.1)
}

/// The calls a move of `source` to `destination` is judged as.
fn parts(source: &str, destination: &str) -> [Invocation; 3] {
    [
        Invocation::WriteFile {
            path: destination.to_owned(),
            content: String::new(),
        },
        Invocation::EditFile {
            path: source.to_owned(),
            old_string: String::new(),
            new_string: String::new(),
            replace_all: false,
        },
        Invocation::ReadFile {
            path: source.to_owned(),
            offset: None,
            limit: None,
        },
    ]
}

impl Agent {
    pub(super) fn move_check(
        &self,
        name: &str,
        source: &str,
        destination: &str,
    ) -> Result<(Decision, bool), Unrun> {
        let mut verdict = (Decision::Run, false);
        for part in parts(source, destination) {
            let target = self.target_of(&part);
            verdict = stricter(verdict, self.builtin_check(name, &part, &target)?);
        }
        for path in [source, destination] {
            let judged = self.workspace.permissions().judge(
                self.caller(),
                "move_file",
                &self.workspace.rule_target(path),
                CallKind::Edit,
                None,
            );
            match judged.decision {
                Decision::Refuse(why) => return Err(Unrun::Judged(why)),
                decision if matches!(judged.rule, Some(RuleAction::Ask | RuleAction::Deny)) => {
                    verdict = stricter(verdict, (decision, judged.floored));
                }
                _ => {}
            }
        }
        Ok(verdict)
    }

    /// `move_text` is judged as editing its target and reading its source, and editing the
    /// source too when the lines leave it: read and edit deny and ask rules all hold.
    pub(super) fn move_text_check(
        &self,
        name: &str,
        source: &str,
        target: &str,
        copy: bool,
    ) -> Result<(Decision, bool), Unrun> {
        let [_, edit_source, read_source] = parts(source, target);
        let [_, edit_target, _] = parts(target, source);
        let mut calls = vec![edit_target, read_source];
        if !copy {
            calls.push(edit_source);
        }
        let mut verdict = (Decision::Run, false);
        for part in calls {
            let judged = self.target_of(&part);
            verdict = stricter(verdict, self.builtin_check(name, &part, &judged)?);
        }
        for path in [source, target] {
            let judged = self.workspace.permissions().judge(
                self.caller(),
                "move_text",
                &self.workspace.rule_target(path),
                CallKind::Edit,
                None,
            );
            match judged.decision {
                Decision::Refuse(why) => return Err(Unrun::Judged(why)),
                decision if matches!(judged.rule, Some(RuleAction::Ask | RuleAction::Deny)) => {
                    verdict = stricter(verdict, (decision, judged.floored));
                }
                _ => {}
            }
        }
        Ok(verdict)
    }

    pub(super) async fn run_move_text(&self, call: &Invocation) -> Result<String, String> {
        let Invocation::MoveText { source, target, .. } = call else {
            return Err("not a move_text call".into());
        };
        let seen = |path: &str| {
            let full = self.seen_key(path);
            lock(&self.seen_files).get(&full).copied()
        };
        let done = imperium_tools::move_text(&self.workspace, call, seen(source), seen(target))
            .await
            .map_err(|error| error.to_string())?;
        // A move changes its source too (the target is noted with every write).
        if let Invocation::MoveText { copy: false, .. } = call
            && let Ok(resolved) = self.workspace.resolve_writable(source)
        {
            self.shared
                .activity
                .note_edit(&resolved, self.id != ROOT_AGENT);
        }
        Ok(done)
    }

    /// What `seen_files` holds a file under: where it resolves, or its spelling when it
    /// does not resolve on this machine (a remote runtime).
    fn seen_key(&self, path: &str) -> std::path::PathBuf {
        self.workspace.resolve(path).unwrap_or_else(|_| path.into())
    }

    /// Records the files a successful call read or wrote, as they are now.
    pub(super) async fn note_seen(&self, call: &Invocation) {
        let paths: Vec<&str> = match call {
            Invocation::ReadFile { path, .. }
            | Invocation::WriteFile { path, .. }
            | Invocation::EditFile { path, .. } => vec![path],
            Invocation::MoveText { source, target, .. } => vec![source, target],
            _ => return,
        };
        for path in paths {
            let full = self.seen_key(path);
            if let Some(digest) = imperium_tools::file_digest(&self.workspace, path).await {
                lock(&self.seen_files).insert(full, digest);
            }
        }
    }

    /// Refuses the move of a folder that holds anything a rule or the safety floor keeps from
    /// being read, changed or written where it goes: one question about the folder would not
    /// say what it covers. Anything else than a folder move passes.
    pub(super) async fn move_tree_check(&self, invocation: &Invocation) -> Result<(), String> {
        let Invocation::MoveFile {
            source,
            destination,
            ..
        } = invocation
        else {
            return Ok(());
        };
        let entries = imperium_tools::move_entries(&self.workspace, source)
            .await
            .map_err(|error| format!("error: {error}"))?;
        for entry in entries.unwrap_or_default() {
            let from = format!("{}/{entry}", source.trim_end_matches(['/', '\\']));
            let to = format!("{}/{entry}", destination.trim_end_matches(['/', '\\']));
            for part in parts(&from, &to) {
                let target = self.target_of(&part);
                let kind = match part.access() {
                    Access::Read => CallKind::Read,
                    _ => CallKind::Edit,
                };
                let path = part.path().unwrap_or_default().to_owned();
                let held = [part.tool_name(), "move_file"].iter().any(|tool| {
                    let judged = self.workspace.permissions().judge(
                        self.caller(),
                        tool,
                        &target,
                        kind,
                        None,
                    );
                    matches!(judged.decision, Decision::Refuse(_))
                        || matches!(judged.rule, Some(RuleAction::Ask | RuleAction::Deny))
                        || imperium_policy::permissions::safety_floor(kind, &target)
                        || (kind == CallKind::Read && judged.floored)
                });
                if held || (kind == CallKind::Read && self.withheld(&part).is_some()) {
                    return Err(format!(
                        "error: the folder was not moved: {path} is refused or asks under the \
                         permission rules"
                    ));
                }
            }
        }
        Ok(())
    }
}
