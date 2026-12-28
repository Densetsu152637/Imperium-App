//! Tests on the whole command line: reserved secret names, the absence of any way to turn on
//! auto-merge, and the help snapshot.

/// `imperium secret set|delete` writes the keychain itself, not through the daemon, so the
/// reservation of Imperium's own names is in the name's parse, which refuses the argument.
#[cfg(test)]
mod reserved_secrets {
    use clap::Parser;

    use crate::cli::Cli;

    #[test]
    fn imperium_secret_set_refuses_imperiums_own_names() {
        for name in [
            "imperium.cloud",
            "imperium.keychain-probe",
            "api.openai-token",
        ] {
            for verb in ["set", "delete"] {
                let error = Cli::try_parse_from(["imperium", "secret", verb, name])
                    .expect_err(name)
                    .to_string();
                assert!(error.contains("Imperium's own"), "{verb} {name}: {error}");
            }
        }
        assert!(Cli::try_parse_from(["imperium", "secret", "set", "openrouter"]).is_ok());
    }
}

/// Auto-merge lands code without another look, so the command line must have no way to turn it
/// on. These tests read the command tree and the source.
#[cfg(test)]
mod no_enabling_path {
    use clap::CommandFactory;

    use crate::cli::Cli;

    /// Every subcommand path under `command`, as `pr automerge off`.
    fn paths(command: &clap::Command, prefix: &str, out: &mut Vec<(String, Vec<String>)>) {
        for sub in command.get_subcommands() {
            let path = format!("{prefix} {}", sub.get_name());
            let args = sub
                .get_arguments()
                .map(|arg| arg.get_id().to_string())
                .collect();
            out.push((path.clone(), args));
            paths(sub, &path, out);
        }
    }

    #[test]
    fn no_subcommand_can_ask_for_auto_merge() {
        let mut root = Cli::command();
        root.build();
        let mut all = Vec::new();
        paths(&root, "", &mut all);
        for (path, args) in &all {
            // `pr automerge` has exactly `status` and `off`, each taking only the session.
            if path.starts_with(" pr automerge ") && !path.contains(" help") {
                assert!(
                    matches!(path.as_str(), " pr automerge status" | " pr automerge off"),
                    "{path}"
                );
                let named: Vec<&str> = args
                    .iter()
                    .map(String::as_str)
                    .filter(|id| !matches!(*id, "help" | "version" | "remote"))
                    .collect();
                assert_eq!(named, ["session"], "{path}");
            }
            // No command or argument anywhere is about turning it on.
            let spelled = format!("{path} {}", args.join(" ")).to_ascii_lowercase();
            for word in ["enable-auto", "merge-method", "merge_method", "challenge"] {
                assert!(!spelled.contains(word), "{path} has {word}");
            }
        }
        assert!(all.iter().any(|(path, _)| path == " pr automerge off"));
    }

    /// Every `.rs` file under `dir`, the command modules in `commands/` included.
    fn rust_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(rust_files(&path));
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
        files
    }

    /// The only auto-merge call the command line makes is the one that turns it off, and it
    /// never asks for the challenge that turning it on needs.
    #[test]
    fn the_source_sends_no_enabling_call() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        for path in rust_files(&dir) {
            let source = std::fs::read_to_string(&path).unwrap();
            // This test's own text names them.
            let source = source.split("mod no_enabling_path").next().unwrap();
            assert!(
                !source.contains("AutoMergeChallenge") && !source.contains("auto_merge_challenge"),
                "{} asks for an auto-merge challenge",
                path.display()
            );
            if source.contains("PullRequestsSetAutoMerge") {
                seen += 1;
                assert!(
                    path.ends_with("pr.rs"),
                    "{} sends set_auto_merge",
                    path.display()
                );
                assert!(source.contains("enabled: false"));
                assert!(!source.contains("enabled: true"));
                assert!(!source.contains("enabled,"));
            }
        }
        assert_eq!(seen, 1);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod help_snapshot {
    use clap::CommandFactory;

    use crate::cli::Cli;

    /// Appends the long help of `command` and, under it, of each of its subcommands.
    fn collect(command: &clap::Command, out: &mut String) {
        let name = command.get_bin_name().unwrap_or_else(|| command.get_name());
        out.push_str(&format!("===== {name} =====\n"));
        out.push_str(command.clone().render_long_help().to_string().trim_end());
        out.push_str("\n\n");
        for subcommand in command.get_subcommands() {
            collect(subcommand, out);
        }
    }

    /// Writes the long help of every command to `snapshots/help.txt`. `scripts/check-rust.sh`
    /// fails when it differs from what is checked in, so a change to a flag or a help text
    /// shows in review. It runs on Linux only, so platform-specific arguments cannot make the
    /// file differ between machines.
    #[test]
    fn exports_the_command_line_help() {
        let mut root = Cli::command();
        root.build();
        let mut text = String::new();
        collect(&root, &mut text);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("snapshots");
        std::fs::create_dir_all(&dir).expect("create snapshots");
        let text = format!("{}\n", text.trim_end());
        std::fs::write(dir.join("help.txt"), text).expect("write the help snapshot");
    }
}

/// The test that writes `snapshots/help.txt` runs on Linux only, so a command added elsewhere can
/// miss from it. This one runs everywhere and names each command the checked-in file lacks.
#[cfg(test)]
mod help_snapshot_covers_commands {
    use clap::CommandFactory;

    use crate::cli::Cli;

    fn missing(command: &clap::Command, snapshot: &str, out: &mut Vec<String>) {
        let name = command.get_bin_name().unwrap_or_else(|| command.get_name());
        let header = format!("===== {name} =====");
        if !snapshot.lines().any(|line| line == header) {
            out.push(name.to_owned());
        }
        for subcommand in command.get_subcommands() {
            missing(subcommand, snapshot, out);
        }
    }

    #[test]
    fn help_snapshot_has_every_command() {
        let mut root = Cli::command();
        root.build();
        let mut out = Vec::new();
        missing(&root, include_str!("../snapshots/help.txt"), &mut out);
        assert!(out.is_empty(), "help.txt has no {out:?}");
    }
}

/// `imperium remote add` takes the remote's token from standard input only: no argument carries
/// one, so it is never in the process list.
#[cfg(test)]
mod remote_token_input {
    use clap::Parser;

    use crate::cli::Cli;

    #[test]
    fn remote_add_has_no_argument_for_the_token() {
        let base = ["imperium", "remote", "add", "box", "wss://h:7443"];
        assert!(Cli::try_parse_from(base).is_ok());
        for extra in [["--token", "x"], ["--password", "x"], ["--secret", "x"]] {
            let error = Cli::try_parse_from(base.into_iter().chain(extra)).unwrap_err();
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::UnknownArgument,
                "{extra:?}"
            );
        }
    }
}

/// The commands declared ahead of their features parse, and fail until something carries them out.
#[cfg(test)]
mod declared_commands {
    use clap::Parser;

    use crate::cli::Cli;

    #[test]
    fn declared_commands_parse_and_narrow_values_are_refused() {
        for line in [
            "workflows run std:x --arg a=b --detach",
            "env agent rm e a --yes",
            "env agent notes clear e a",
            "env agent notes edit e a --file n.md",
            "env agent status e a",
            "schedule add --env e --agent a --every 1h --prompt p",
            "session continue-on box s",
            "memory show n --at 1",
            "memory consolidate",
            "memory overlay list s",
            "memory overlay apply s c",
            "memory overlay drop s",
            "update --check --channel experimental",
            "team bind t --folder a=b",
            "run --headless --suite s.toml --harness std:default",
            "run --headless --task t --workspace w --root-model m --escalation std:consul_escalation",
        ] {
            let words = std::iter::once("imperium").chain(line.split(' '));
            Cli::try_parse_from(words).unwrap_or_else(|error| panic!("{line}: {error}"));
        }
        for line in [
            "update --channel nightly",
            "env agent add e a --mode anything",
            "run --headless --task t --workspace w --root-model m --escalation std:other",
            "run --headless --suite s.toml",
        ] {
            let words = std::iter::once("imperium").chain(line.split(' '));
            assert!(Cli::try_parse_from(words).is_err(), "{line}");
        }
    }
}
