//! What a host of long-running project readers (the language servers) is told before an agent
//! changes the project: before a file tool writes, and around a command.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

pub trait ProjectHook: Send + Sync {
    /// A file tool is about to write `path`.
    fn before_write(&self, path: &Path);
    /// The same for many paths of one change, so that a host reads its records once.
    fn before_writes(&self, paths: &[PathBuf]) {
        paths.iter().for_each(|path| self.before_write(path));
    }
    /// An agent's command is about to run in `root`.
    fn command_started(&self, root: &Path);
    /// That command ended, however it ended.
    fn command_ended(&self, root: &Path);
    /// A background command started in `root`; it may change the project for as long as it lives.
    fn background_started(&self, _root: &Path) {}
    /// Its last process ended.
    fn background_ended(&self, _root: &Path) {}
}

static HOOKS: RwLock<Vec<Arc<dyn ProjectHook>>> = RwLock::new(Vec::new());

pub fn add_project_hook(hook: Arc<dyn ProjectHook>) {
    HOOKS
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .push(hook);
}

fn hooks() -> Vec<Arc<dyn ProjectHook>> {
    HOOKS.read().unwrap_or_else(PoisonError::into_inner).clone()
}

pub(crate) fn before_write(path: &Path) {
    hooks().iter().for_each(|hook| hook.before_write(path));
}

pub(crate) fn before_writes(paths: &[PathBuf]) {
    hooks().iter().for_each(|hook| hook.before_writes(paths));
}

/// Held while a command runs; dropping it says the command ended.
pub(crate) struct CommandRun(Vec<PathBuf>);

/// `roots`: every folder the command may write in.
pub(crate) fn command(roots: &[PathBuf]) -> CommandRun {
    for root in roots {
        hooks().iter().for_each(|hook| hook.command_started(root));
    }
    CommandRun(roots.to_vec())
}

impl Drop for CommandRun {
    fn drop(&mut self) {
        for root in &self.0 {
            hooks().iter().for_each(|hook| hook.command_ended(root));
        }
    }
}

/// Held while a background command and what it left running live.
pub(crate) struct BackgroundRun(Vec<PathBuf>);

pub(crate) fn background(roots: &[PathBuf]) -> BackgroundRun {
    for root in roots {
        hooks()
            .iter()
            .for_each(|hook| hook.background_started(root));
    }
    BackgroundRun(roots.to_vec())
}

impl Drop for BackgroundRun {
    fn drop(&mut self) {
        for root in &self.0 {
            hooks().iter().for_each(|hook| hook.background_ended(root));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Records only the calls for its own root: other tests share the hook list.
    struct Seen(PathBuf, Mutex<Vec<&'static str>>);

    impl Seen {
        fn note(&self, root: &Path, what: &'static str) {
            if root == self.0 {
                self.1.lock().unwrap().push(what);
            }
        }
    }

    impl ProjectHook for Seen {
        fn before_write(&self, _: &Path) {}
        fn command_started(&self, root: &Path) {
            self.note(root, "started");
        }
        fn command_ended(&self, root: &Path) {
            self.note(root, "ended");
        }
        fn background_started(&self, root: &Path) {
            self.note(root, "background started");
        }
        fn background_ended(&self, root: &Path) {
            self.note(root, "background ended");
        }
    }

    #[test]
    fn a_guard_tells_the_start_and_the_end_apart_for_each_kind() {
        let root = PathBuf::from("hook-test-root");
        let seen = Arc::new(Seen(root.clone(), Mutex::new(Vec::new())));
        add_project_hook(seen.clone());
        drop(command(std::slice::from_ref(&root)));
        drop(background(std::slice::from_ref(&root)));
        assert_eq!(
            *seen.1.lock().unwrap(),
            ["started", "ended", "background started", "background ended"]
        );
    }

    #[test]
    fn a_command_over_several_folders_is_told_for_each() {
        let roots = [PathBuf::from("hook-first"), PathBuf::from("hook-second")];
        let second = Arc::new(Seen(roots[1].clone(), Mutex::new(Vec::new())));
        add_project_hook(second.clone());
        drop(command(&roots));
        drop(background(&roots));
        assert_eq!(
            *second.1.lock().unwrap(),
            ["started", "ended", "background started", "background ended"]
        );
    }
}
