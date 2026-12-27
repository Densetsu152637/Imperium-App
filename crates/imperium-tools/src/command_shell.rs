//! Which shell runs the commands of a workspace, and how a model is told: `sh` and `cmd` differ
//! enough that a command written for the wrong one fails.

use imperium_api::ToolSpec;

use crate::{Sandbox, Workspace};

/// The shell that runs a workspace's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandShell {
    /// `cmd.exe /C`, the host shell on Windows.
    Cmd,
    /// `sh -c`: the host shell elsewhere, and the shell of every OS sandbox, container and remote
    /// runtime.
    Sh,
}

impl CommandShell {
    /// The shell [`crate::shell`] starts on this system.
    pub const HOST: CommandShell = if cfg!(windows) {
        CommandShell::Cmd
    } else {
        CommandShell::Sh
    };

    /// The shell that runs `workspace`'s commands.
    pub fn of(workspace: &Workspace) -> Self {
        // A throwaway sandbox runs the host's shell inside its confinement.
        let host_shell = matches!(workspace.sandbox(), Sandbox::Policy | Sandbox::Throwaway(_));
        if workspace.runtime().is_some() || !host_shell {
            CommandShell::Sh
        } else {
            CommandShell::HOST
        }
    }

    /// The description of `run_command`.
    pub(crate) fn run_command_description(self) -> String {
        let shell = match self {
            CommandShell::Cmd => "Windows cmd.exe (not PowerShell or bash)",
            CommandShell::Sh => "sh (sh -c)",
        };
        format!(
            "Run a command in {shell} in the project root and return its exit code, stdout, and stderr. Find and search files with glob and grep instead. With background: true (for servers and watchers) it returns a process id at once; read its output with command_output and end it with command_stop."
        )
    }

    /// What the system prompt says about commands in this shell.
    pub fn prompt_sentence(self) -> &'static str {
        match self {
            CommandShell::Cmd => {
                "run_command uses Windows cmd.exe, so write cmd syntax, not PowerShell or bash. \
                 Find files with glob and search their text with grep, not with commands."
            }
            CommandShell::Sh => {
                "run_command uses sh. Find files with glob and search their text with grep, not \
                 with commands."
            }
        }
    }
}

/// [`crate::specs`] as `workspace`'s agents are offered them: `run_command` names the shell its
/// commands run in there.
pub fn specs_for(workspace: &Workspace) -> Vec<ToolSpec> {
    let mut specs = crate::specs();
    let shell = CommandShell::of(workspace);
    if shell != CommandShell::HOST
        && let Some(spec) = specs.iter_mut().find(|spec| spec.name == "run_command")
    {
        spec.description = shell.run_command_description();
    }
    specs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn description(specs: &[ToolSpec]) -> &str {
        specs
            .iter()
            .find(|spec| spec.name == "run_command")
            .map(|spec| spec.description.as_str())
            .unwrap()
    }

    #[test]
    fn each_shell_is_named_with_the_search_tools() {
        let cmd = CommandShell::Cmd.run_command_description();
        assert!(cmd.contains("cmd.exe (not PowerShell or bash)"), "{cmd}");
        let sh = CommandShell::Sh.run_command_description();
        assert!(sh.contains("sh -c") && !sh.contains("cmd"), "{sh}");
        for text in [&cmd, &sh] {
            assert!(text.contains("with glob and grep instead"), "{text}");
        }
        assert!(CommandShell::Cmd.prompt_sentence().contains("cmd.exe"));
        assert!(CommandShell::Sh.prompt_sentence().contains("uses sh."));
        for shell in [CommandShell::Cmd, CommandShell::Sh] {
            let text = shell.prompt_sentence();
            assert!(text.contains("glob") && text.contains("grep"), "{text}");
        }
    }

    #[test]
    fn the_host_shell_is_the_one_commands_start_in() {
        let program = crate::shell("echo hi")
            .as_std()
            .get_program()
            .to_string_lossy()
            .into_owned();
        let expected = match CommandShell::HOST {
            CommandShell::Cmd => "cmd",
            CommandShell::Sh => "sh",
        };
        assert_eq!(program, expected);
        assert_eq!(CommandShell::HOST == CommandShell::Cmd, cfg!(windows));
    }

    #[test]
    fn a_sandboxed_workspace_is_told_sh_on_every_system() {
        let dir = tempfile::tempdir().unwrap();
        let plain = Workspace::new(dir.path()).unwrap();
        assert_eq!(CommandShell::of(&plain), CommandShell::HOST);
        assert_eq!(specs_for(&plain), crate::specs());
        let container = plain.with_sandbox(Sandbox::Container {
            runtime: "docker".into(),
            image: "ubuntu:24.04".into(),
            network: false,
        });
        assert_eq!(CommandShell::of(&container), CommandShell::Sh);
        assert_eq!(
            description(&specs_for(&container)),
            CommandShell::Sh.run_command_description()
        );
    }
}
