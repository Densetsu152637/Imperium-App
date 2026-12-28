//! `imperium hooks`: approve the exact definition of a hook, so that its explicit allow counts.

use std::io::{IsTerminal as _, Write as _};

use anyhow::bail;
use clap::Subcommand;
use imperium_config::{AutoSecrets, Paths, hook_approvals};

#[derive(Debug, Subcommand)]
pub(crate) enum HooksCommand {
    /// Approve a hook's command line as your config.toml has it.
    Approve {
        /// The hook's working folder (default: the current one).
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        /// The hook has `args`: give the program, then each argument.
        #[arg(long)]
        exec: bool,
        /// Without --exec, the whole command line as one quoted word.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// List the approved definitions.
    List,
    /// Remove approvals by the start of their hash.
    Revoke { hash: String },
}

/// Runs one `imperium hooks` subcommand.
pub(crate) fn run(command: HooksCommand) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    match command {
        HooksCommand::Approve { cwd, exec, command } => {
            if !std::io::stdin().is_terminal() {
                bail!("approving a hook needs you at a terminal; nothing was approved");
            }
            let cwd = match cwd {
                Some(cwd) => cwd,
                None => std::env::current_dir()?,
            };
            let (program, args) = match command.split_first() {
                Some((program, rest)) if exec => (program, Some(rest)),
                Some((program, [])) => (program, None),
                _ => bail!("give the command line as one quoted word, or use --exec"),
            };
            let Some((hash, files)) = hook_approvals::definition(program, args, &cwd) else {
                bail!(why_never(program, args.is_none() && cfg!(windows)));
            };
            println!("Command: {}", command.join(" ").escape_default());
            for file in &files {
                println!("  covers {}", file.display());
            }
            print!("Let this hook's allow skip the question? [y/N] ");
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                println!("Nothing was approved.");
                return Ok(());
            }
            let secrets = AutoSecrets::open(&paths)?;
            hook_approvals::approve(paths.data_dir(), &secrets, program, args, &cwd)?;
            println!("Approved {hash}.");
        }
        HooksCommand::List => {
            for record in hook_approvals::list(paths.data_dir())? {
                let args = record.args.unwrap_or_default().join(" ");
                println!("{}  {} {args}", record.hash, record.command);
            }
        }
        HooksCommand::Revoke { hash } => {
            let removed = hook_approvals::revoke(paths.data_dir(), &hash)?;
            println!("Removed {removed} approval(s).");
        }
    }
    Ok(())
}

/// Why a command is refused for good. `windows_line`: it is one line for the Windows shell, where a
/// `~` is most often part of a short path.
fn why_never(command: &str, windows_line: bool) -> String {
    if windows_line && command.contains('~') {
        return "this command can never allow: it holds a `~`, as a short Windows path such as \
                C:\\Users\\RUNNER~1 does; use the long path"
            .into();
    }
    "this command can never allow: it uses shell syntax, names no program, or runs code that no \
     file it names covers (a script runner, a wrapper or inline code)"
        .into()
}

#[cfg(test)]
mod tests {
    use super::why_never;

    #[test]
    fn a_short_windows_path_is_named_as_the_reason() {
        let short = r"C:\Users\RUNNER~1\check.cmd";
        let why = why_never(short, true);
        assert!(
            why.contains('~') && why.contains("use the long path"),
            "{why}"
        );
        // Elsewhere a `~` is the home folder, which the shell expands.
        assert!(why_never(short, false).contains("shell syntax"));
        assert!(why_never("a; b", true).contains("shell syntax"));
    }
}
