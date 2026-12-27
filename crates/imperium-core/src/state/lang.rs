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
        // A folder that holds the project, or lies in it: what may write there counts.
        let overlaps = |folder: &Path| {
            imperium_lsp::inside(folder, root) || imperium_lsp::inside(root, folder)
        };
        let mut strictest: Option<Sandbox> = None;
        for session in self.sessions() {
            let workspace = session.workspace();
            if !workspace.roots().into_iter().any(overlaps) {
                continue;
            }
            if workspace.runtime().is_some() {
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
