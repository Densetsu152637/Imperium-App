//! What the language host needs to know about a project: its sessions, environments and tier.

use std::path::{Path, PathBuf};

use imperium_protocol::methods::EnvironmentRuntime;
use imperium_tools::Sandbox;

use super::DaemonState;
use super::helpers::sandbox_for;

/// How a project's servers would run.
#[derive(Debug, Clone)]
pub(crate) struct LangRuntime {
    /// The strictest tier of the open sessions, else the environment's: 0 or 1.
    pub tier: u8,
    pub sandbox: Sandbox,
}

fn tier_of(sandbox: &Sandbox) -> u8 {
    match sandbox {
        Sandbox::Policy => 0,
        Sandbox::Os { .. } | Sandbox::OsLandlock { .. } => 1,
        Sandbox::Container { .. } | Sandbox::Throwaway(_) => 2,
    }
}

impl DaemonState {
    /// The project folder a session or environment request names.
    pub(crate) fn lang_root(
        &self,
        session_id: Option<&str>,
        environment_id: Option<&str>,
        path: &Path,
    ) -> Result<PathBuf, String> {
        if let Some(id) = session_id {
            let session = self.session(id).ok_or("no such session")?;
            if session.workspace().runtime().is_some() {
                return Err("a remote session starts no language server".into());
            }
            return Ok(session.workspace().root().to_path_buf());
        }
        let environment = environment_id
            .and_then(|id| self.environments().get(id))
            .ok_or("name a session or an environment")?;
        if !matches!(environment.runtime, EnvironmentRuntime::Local) {
            return Err("a remote or container environment starts no language server".into());
        }
        environment
            .folders
            .iter()
            .map(PathBuf::from)
            .find(|folder| imperium_lsp::inside(folder, &folder.join(path)))
            .ok_or_else(|| "the file is outside the environment's folders".into())
    }

    /// How a server for `root` would run, or why none may. Only a folder of an open session or
    /// of an environment is a project.
    pub(crate) fn lang_runtime(&self, root: &Path) -> Result<LangRuntime, String> {
        let mut strictest: Option<Sandbox> = None;
        for session in self.sessions() {
            let workspace = session.workspace();
            let remote = workspace.runtime().is_some();
            if !workspace
                .roots()
                .into_iter()
                .any(|folder| writes_project(folder, root, remote))
            {
                continue;
            }
            if remote {
                return Err("a remote or container session is open on this project".into());
            }
            let sandbox = workspace.sandbox().clone();
            if strictest
                .as_ref()
                .is_none_or(|held| tier_of(&sandbox) > tier_of(held))
            {
                strictest = Some(sandbox);
            }
        }
        let sandbox = match strictest {
            Some(sandbox) => sandbox,
            None => {
                let environment = self.environments().list().into_iter().find(|environment| {
                    environment.folders.iter().any(|folder| {
                        let folder = Path::new(folder);
                        imperium_lsp::inside(folder, root) && imperium_lsp::inside(root, folder)
                    })
                });
                let environment = environment.ok_or("this folder is not an open project")?;
                if !matches!(environment.runtime, EnvironmentRuntime::Local) {
                    return Err("a remote or container environment".into());
                }
                let own = self.environment_settings(Some(&environment.id));
                sandbox_for(&own.settings.isolation)
            }
        };
        let tier = tier_of(&sandbox);
        if tier >= 2 {
            return Err("a container session starts no language server on the host".into());
        }
        // Windows has no OS sandbox: tier 0, and the status says so.
        let tier = if cfg!(windows) { 0 } else { tier };
        Ok(LangRuntime { tier, sandbox })
    }
}

/// Whether a session with `folder` may write in the project `root`: a folder that holds it or
/// lies in it. A remote or container session names its folders in its own file system, where
/// holding says nothing, so only the same name counts.
fn writes_project(folder: &Path, root: &Path, remote: bool) -> bool {
    let holds = imperium_lsp::inside(folder, root);
    let held = imperium_lsp::inside(root, folder);
    if remote { holds && held } else { holds || held }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_folder_counts_only_when_it_is_the_project() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        assert!(writes_project(home.path(), &project, false));
        assert!(!writes_project(home.path(), &project, true));
        assert!(writes_project(&project, &project, true));
    }

    #[tokio::test]
    async fn a_session_over_a_folder_that_holds_the_project_counts() {
        let home = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let paths = imperium_config::Paths::under(home.path());
        // A session needs a model; nothing listens here and none is called.
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[models]\ndefault = \"a:m\"\n[endpoints.a]\nbase_url = \"http://127.0.0.1:9/v1\"\n",
        )
        .unwrap();
        let settings = imperium_config::load(&paths, None, Vec::new())
            .unwrap()
            .settings()
            .unwrap();
        let state = DaemonState::new(paths, settings, None);
        assert!(state.lang_runtime(&project).is_err());
        state
            .create_session(&parent.path().display().to_string(), None)
            .unwrap();
        assert!(state.lang_runtime(&project).is_ok());
    }
}
