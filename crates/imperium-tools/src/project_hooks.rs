//! What a host of long-running project readers (the language servers) is told before an agent
//! changes the project: before a file tool writes, and around a foreground command.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

pub trait ProjectHook: Send + Sync {
    /// A file tool is about to write `path`.
    fn before_write(&self, path: &Path);
    /// An agent's command is about to run in `root`.
    fn command_started(&self, root: &Path);
    /// That command ended, however it ended.
    fn command_ended(&self, root: &Path);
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
