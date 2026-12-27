//! What a host of long-running project readers (the language servers) is told before an agent
//! changes the project: before a file tool writes, and around a command.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

pub trait ProjectHook: Send + Sync {
    /// A file tool is about to write `path`.
    fn before_write(&self, path: &Path);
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

/// Held while a command runs; dropping it says the command ended.
pub(crate) struct CommandRun(PathBuf);

pub(crate) fn command(root: &Path) -> CommandRun {
    hooks().iter().for_each(|hook| hook.command_started(root));
    CommandRun(root.to_path_buf())
}

impl Drop for CommandRun {
    fn drop(&mut self) {
        hooks().iter().for_each(|hook| hook.command_ended(&self.0));
    }
}

/// Held while a background command and what it left running live.
pub(crate) struct BackgroundRun(PathBuf);

pub(crate) fn background(root: &Path) -> BackgroundRun {
    hooks()
        .iter()
        .for_each(|hook| hook.background_started(root));
    BackgroundRun(root.to_path_buf())
}

impl Drop for BackgroundRun {
    fn drop(&mut self) {
        hooks()
            .iter()
            .for_each(|hook| hook.background_ended(&self.0));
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
        drop(command(&root));
        drop(background(&root));
        assert_eq!(
            *seen.1.lock().unwrap(),
            ["started", "ended", "background started", "background ended"]
        );
    }
}
