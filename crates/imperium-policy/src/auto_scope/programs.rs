//! The screen's program checks: which programs, and which of their subcommands, auto mode
//! never allows. `args` are the words after the program, as the shell passes them.

use super::Stop;

/// Programs that connect to another machine or send mail: every use asks.
const REMOTE: &[&str] = &[
    "ssh",
    "scp",
    "sftp",
    "ftp",
    "tftp",
    "telnet",
    "nc",
    "ncat",
    "netcat",
    "socat",
    "rsync",
    "rclone",
    "smbclient",
    "sendmail",
    "mail",
    "mailx",
    "mutt",
    "send-mailmessage",
    "http",
    "https",
    "xh",
];

/// Cloud, deploy and infrastructure tools: every use acts on an account.
const DEPLOY: &[&str] = &[
    "aws",
    "gcloud",
    "gsutil",
    "az",
    "doctl",
    "oci",
    "heroku",
    "vercel",
    "netlify",
    "firebase",
    "fly",
    "flyctl",
    "wrangler",
    "serverless",
    "sls",
    "amplify",
    "eb",
    "cdk",
    "sam",
    "ansible",
    "ansible-playbook",
];

/// System, security, service and process tools.
const SYSTEM: &[&str] = &[
    "reg",
    "regedit",
    "netsh",
    "sc",
    "schtasks",
    "setx",
    "icacls",
    "cacls",
    "takeown",
    "fsutil",
    "bcdedit",
    "crontab",
    "systemctl",
    "service",
    "launchctl",
    "scutil",
    "networksetup",
    "ufw",
    "iptables",
    "ip6tables",
    "nft",
    "firewall-cmd",
    "sysctl",
    "chown",
    "chgrp",
    "chsh",
    "passwd",
    "useradd",
    "userdel",
    "usermod",
    "groupadd",
    "visudo",
    "mount",
    "umount",
    "modprobe",
    "insmod",
    "csrutil",
    "spctl",
    "update-alternatives",
    "pkill",
    "killall",
    "taskkill",
    "stop-process",
    "set-executionpolicy",
    "set-mppreference",
    "add-mppreference",
    "new-itemproperty",
    "set-itemproperty",
    "remove-itemproperty",
    "new-service",
    "set-service",
    "stop-service",
    "start-service",
    "restart-service",
    "register-scheduledtask",
];

/// System package managers and installers of software outside a project.
const INSTALLERS: &[&str] = &[
    "brew", "apt", "apt-get", "aptitude", "dnf", "yum", "pacman", "zypper", "apk", "snap",
    "flatpak", "winget", "choco", "scoop", "port", "nix-env", "pipx", "msiexec",
];

/// Programs that read or print credentials, or the whole environment.
const SECRETS: &[&str] = &[
    "printenv",
    "security",
    "secret-tool",
    "gpg",
    "gpg2",
    "pass",
    "op",
    "vault",
    "bw",
    "lpass",
    "keyring",
    "cmdkey",
    "ssh-add",
    "ssh-keygen",
    "ssh-agent",
    "get-credential",
];

fn pip(args: &[String]) -> Option<Stop> {
    matches!(operand(args, &[]).0, Some("install" | "uninstall")).then_some(Stop::Install)
}

/// The first word after the options, skipping the values of `valued` options.
fn operand<'a>(args: &'a [String], valued: &[&str]) -> (Option<&'a str>, &'a [String]) {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if valued.contains(&word.as_str()) {
            at += 2;
        } else if word.starts_with('-') {
            at += 1;
        } else {
            return (Some(word.as_str()), &args[at + 1..]);
        }
    }
    (None, &[])
}

fn has(args: &[String], flags: &[&str]) -> bool {
    args.iter().any(|arg| {
        let lower = arg.to_ascii_lowercase();
        flags.iter().any(|flag| {
            lower == *flag || (flag.starts_with("--") && lower.starts_with(&format!("{flag}=")))
        })
    })
}

/// Checks one command: `name` is its program (lower-cased, no folder or `.exe`).
pub(super) fn check(name: &str, args: &[String]) -> Result<(), Stop> {
    let stop = match name {
        _ if REMOTE.contains(&name) => Some(Stop::Network),
        _ if DEPLOY.contains(&name) => Some(Stop::Publish),
        _ if SYSTEM.contains(&name) => Some(Stop::System),
        _ if INSTALLERS.contains(&name) => Some(Stop::Install),
        _ if SECRETS.contains(&name) => Some(Stop::Credentials),
        "curl" => curl_sends(args).then_some(Stop::Network),
        "wget" => has(
            args,
            &[
                "--post-data",
                "--post-file",
                "--method",
                "--body-data",
                "--body-file",
            ],
        )
        .then_some(Stop::Network),
        "invoke-webrequest" | "iwr" | "invoke-restmethod" | "irm" => args
            .iter()
            .any(|arg| {
                let lower = arg.to_ascii_lowercase();
                ["-me", "-bo", "-inf"].iter().any(|p| lower.starts_with(p))
            })
            .then_some(Stop::Network),
        "git" => git(args),
        "mklink" | "ln" | "junction" | "junction64" => Some(Stop::Link),
        "new-item" | "ni" => args
            .iter()
            .any(|arg| {
                let lower = arg.to_ascii_lowercase();
                ["symboliclink", "junction", "hardlink"]
                    .iter()
                    .any(|kind| lower.contains(kind))
            })
            .then_some(Stop::Link),
        "gh" | "glab" | "hub" => forge(args),
        "npm" | "pnpm" | "yarn" | "bun" => node(name, args),
        "kubectl" | "oc" => not_one_of(
            args,
            &[
                "get",
                "describe",
                "logs",
                "explain",
                "version",
                "api-resources",
                "api-versions",
                "top",
                "diff",
            ],
        ),
        "helm" => not_one_of(
            args,
            &[
                "list", "ls", "status", "template", "lint", "show", "get", "version", "search",
                "history",
            ],
        ),
        "terraform" | "tofu" => not_one_of(
            args,
            &[
                "plan",
                "validate",
                "fmt",
                "init",
                "show",
                "output",
                "version",
                "providers",
                "graph",
            ],
        ),
        "pulumi" => not_one_of(args, &["preview", "stack", "version", "about", "whoami"]),
        "cargo" => match operand(args, &[]).0 {
            Some("publish" | "yank" | "login" | "logout" | "owner") => Some(Stop::Publish),
            Some("install" | "uninstall") => Some(Stop::Install),
            _ => None,
        },
        "twine" => {
            matches!(operand(args, &[]).0, Some("upload" | "register")).then_some(Stop::Publish)
        }
        "gem" => match operand(args, &[]).0 {
            Some("push" | "yank" | "owner" | "signin") => Some(Stop::Publish),
            Some("install" | "uninstall" | "update") => Some(Stop::Install),
            _ => None,
        },
        "docker" | "podman" => matches!(operand(args, &[]).0, Some("push" | "login" | "logout"))
            .then_some(Stop::Publish),
        "poetry" | "flit" | "hatch" | "uv" | "pdm" => match operand(args, &[]) {
            (Some("publish"), _) => Some(Stop::Publish),
            (Some("tool" | "self"), rest) if matches!(operand(rest, &[]).0, Some("install")) => {
                Some(Stop::Install)
            }
            _ => None,
        },
        "mvn" | "mvnw" => args
            .iter()
            .any(|arg| arg == "deploy" || arg.starts_with("release:"))
            .then_some(Stop::Publish),
        "gradle" | "gradlew" => args
            .iter()
            .any(|arg| arg.to_ascii_lowercase().starts_with("publish"))
            .then_some(Stop::Publish),
        "dotnet" => dotnet(args),
        // Any install: a package's own code runs as it is installed, and nothing in the line
        // says where it goes. Version 2 lets `-r <file in the folder>` reach the classifier.
        "pip" | "pip3" => pip(args),
        "python" | "python3" | "py" => match args {
            [flag, module, rest @ ..] if flag == "-m" && module == "pip" => pip(rest),
            _ => None,
        },
        "go" => matches!(operand(args, &[]).0, Some("install" | "get")).then_some(Stop::Install),
        "rustup" => (!matches!(
            operand(args, &[]).0,
            None | Some("show" | "which" | "run" | "doc")
        ))
        .then_some(Stop::Install),
        "code" | "code-insiders" | "cursor" => {
            has(args, &["--install-extension", "--uninstall-extension"]).then_some(Stop::Install)
        }
        "defaults" => matches!(operand(args, &[]).0, Some("write" | "delete" | "import"))
            .then_some(Stop::System),
        // The whole environment printed.
        "env" | "set" | "compgen" => args.is_empty().then_some(Stop::Credentials),
        "export" | "declare" | "typeset" => (args.is_empty()
            || matches!(args, [flag] if flag == "-p" || flag == "-x"))
        .then_some(Stop::Credentials),
        "get-childitem" | "gci" | "dir" | "ls" | "get-content" | "gc" | "type" | "cat" => args
            .iter()
            .any(|arg| arg.to_ascii_lowercase().starts_with("env:"))
            .then_some(Stop::Credentials),
        "cd" | "pushd" | "chdir" | "set-location" | "sl" => {
            matches!(operand(args, &[]).0, None | Some("-" | "~"))
                .then(|| Stop::Outside("the home folder".into()))
        }
        _ => None,
    };
    stop.map_or(Ok(()), Err)
}

/// A stop unless the subcommand is one of `reads`.
fn not_one_of(args: &[String], reads: &[&str]) -> Option<Stop> {
    match operand(
        args,
        &["-n", "--namespace", "--context", "-f", "--kubeconfig"],
    )
    .0
    {
        Some(sub) if reads.contains(&sub) => None,
        _ => Some(Stop::Publish),
    }
}

/// `curl` with a flag that sends a body, uploads a file, picks a method other than GET or
/// HEAD, or passes credentials.
fn curl_sends(args: &[String]) -> bool {
    let mut words = args.iter().peekable();
    while let Some(arg) = words.next() {
        let lower = arg.to_ascii_lowercase();
        let method = |value: &str| !matches!(value.to_ascii_uppercase().as_str(), "GET" | "HEAD");
        if lower.starts_with("--data")
            || lower.starts_with("--form")
            || lower.starts_with("--upload-file")
            || lower.starts_with("--json")
            || lower.starts_with("--user")
            || lower.starts_with("--oauth2")
            // `--url-query x=@file` sends a file; `-K`/`--config` reads options from one.
            || lower.starts_with("--url-query")
            || lower.starts_with("--config")
        {
            return true;
        }
        if lower == "--request" {
            if words.peek().is_none_or(|value| method(value)) {
                return true;
            }
        } else if let Some(value) = lower.strip_prefix("--request=") {
            if method(value) {
                return true;
            }
        } else if let Some(letters) = arg.strip_prefix('-').filter(|rest| !rest.starts_with('-')) {
            // Short flags may be bundled (`-sSd@file`); `-X` takes the rest or the next word.
            if letters.contains(['d', 'F', 'T', 'u', 'K']) {
                return true;
            }
            if let Some((_, value)) = letters.split_once('X') {
                let value = if value.is_empty() {
                    words.peek().map_or("", |next| next.as_str())
                } else {
                    value
                };
                if method(value) {
                    return true;
                }
            }
        }
    }
    false
}

/// What auto mode never allows of `git`: a push, sending mail, writing configuration, reading
/// credentials, and `-c` settings that can run programs.
fn git(args: &[String]) -> Option<Stop> {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        match word.as_str() {
            "-c" => {
                let setting = args.get(at + 1).map(|s| s.to_ascii_lowercase());
                let harmless = setting.as_deref().is_some_and(|s| {
                    [
                        "color.",
                        "core.quotepath",
                        "user.",
                        "init.defaultbranch",
                        "advice.",
                    ]
                    .iter()
                    .any(|prefix| s.starts_with(prefix))
                });
                if !harmless {
                    return Some(Stop::System);
                }
                at += 2;
            }
            "-C" | "--git-dir" | "--work-tree" | "--namespace" => at += 2,
            // `--config-env=core.pager=VAR` sets configuration like `-c`, from a variable.
            word if word.starts_with("--config-env") => return Some(Stop::System),
            word if word.starts_with('-') => at += 1,
            _ => break,
        }
    }
    let sub = args.get(at)?.to_ascii_lowercase();
    let rest = &args[at + 1..];
    match sub.as_str() {
        "push" | "send-email" | "send-pack" => Some(Stop::Publish),
        "config" => {
            let reads = has(
                rest,
                &[
                    "--get",
                    "--get-all",
                    "--get-regexp",
                    "--get-urlmatch",
                    "--list",
                    "-l",
                ],
            );
            (!reads).then_some(Stop::System)
        }
        sub if sub.starts_with("credential") => Some(Stop::Credentials),
        _ => None,
    }
}

/// `gh`, `glab` and `hub`: only their reading subcommands are left to the classifier.
fn forge(args: &[String]) -> Option<Stop> {
    let (first, rest) = operand(args, &["-R", "--repo"]);
    let second = operand(rest, &["-R", "--repo"]).0;
    let reads = match first {
        Some("pr" | "mr") => matches!(second, Some("view" | "list" | "status" | "diff" | "checks")),
        Some("issue") => matches!(second, Some("view" | "list" | "status")),
        Some("run" | "workflow" | "release") => matches!(second, Some("view" | "list" | "watch")),
        Some("repo") => matches!(second, Some("view")),
        Some("auth") => {
            if matches!(second, Some("status")) {
                return None;
            }
            return Some(Stop::Credentials);
        }
        Some("search" | "status" | "--version" | "version" | "help") => true,
        None => true,
        _ => false,
    };
    (!reads).then_some(Stop::Publish)
}

/// `npm`, `pnpm`, `yarn` and `bun`: publishing and registry accounts, global installs, and
/// configuration writes.
fn node(name: &str, args: &[String]) -> Option<Stop> {
    let (sub, rest) = operand(
        args,
        &["--prefix", "-C", "--cwd", "--filter", "-w", "--workspace"],
    );
    let global = has(args, &["-g", "--global", "--location=global"]);
    match sub {
        Some(
            "publish" | "unpublish" | "deprecate" | "dist-tag" | "owner" | "login" | "logout"
            | "adduser" | "token" | "access" | "star" | "unstar",
        ) => Some(Stop::Publish),
        Some("npm") if name == "yarn" && has(rest, &["publish"]) => Some(Stop::Publish),
        Some("global") if name == "yarn" => Some(Stop::Install),
        // `npm link` with no package links the project into the global prefix.
        Some("link" | "ln") if operand(rest, &[]).0.is_none() => Some(Stop::Install),
        Some(
            "install" | "i" | "add" | "uninstall" | "remove" | "rm" | "un" | "update" | "up"
            | "upgrade" | "link" | "ln",
        ) if global => Some(Stop::Install),
        Some("config" | "set") => {
            let reads = matches!(operand(rest, &[]).0, Some("get" | "list" | "ls"));
            (sub == Some("set") || !reads).then_some(Stop::System)
        }
        _ => None,
    }
}

fn dotnet(args: &[String]) -> Option<Stop> {
    let (sub, rest) = operand(args, &[]);
    match sub {
        Some("nuget") if has(rest, &["push", "delete"]) => Some(Stop::Publish),
        Some("tool")
            if matches!(
                operand(rest, &[]).0,
                Some("install" | "update" | "uninstall")
            ) && has(rest, &["-g", "--global", "--tool-path"]) =>
        {
            Some(Stop::Install)
        }
        _ => None,
    }
}

/// The command a shell runs inline (`powershell -Command ...`, `cmd /c ...`), to screen again.
/// An encoded PowerShell command cannot be read.
pub(super) fn inline_command(name: &str, args: &[String]) -> Result<Option<String>, Stop> {
    match name {
        "powershell" | "pwsh" => {
            let mut words = Vec::new();
            let mut at = 0;
            while let Some(word) = args.get(at) {
                let lower = word.to_ascii_lowercase();
                if lower == "-e" || lower == "-ec" || lower.starts_with("-en") {
                    return Err(Stop::Unreadable);
                }
                if lower.starts_with("-ex") || lower == "-file" || lower == "-f" {
                    at += 2;
                    continue;
                }
                if !(lower.starts_with('-') && words.is_empty()) {
                    words.push(word.as_str());
                }
                at += 1;
            }
            Ok((!words.is_empty()).then(|| words.join(" ")))
        }
        "cmd" => {
            let at = args.iter().position(|word| {
                let lower = word.to_ascii_lowercase();
                lower == "/c" || lower == "/k" || lower == "/r"
            });
            Ok(at
                .map(|at| args[at + 1..].join(" "))
                .filter(|line| !line.is_empty()))
        }
        _ => Ok(None),
    }
}

/// Every word of a line the running shell's reader gave up on, checked as if it began a command
/// (`^` escapes and quotes removed): a listed program anywhere stops the line.
pub(super) fn named_anywhere(line: &str) -> Result<(), Stop> {
    let flat = line.replace('^', "");
    let words: Vec<String> = flat
        .split(|c: char| c.is_whitespace() || "\"'()&|;<>`".contains(c))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    for (at, word) in words.iter().enumerate() {
        check(&crate::rules::reader::name_of(word), &words[at + 1..])?;
    }
    Ok(())
}

/// Whether a command walks folders recursively: `name` is its program, `args` its words.
pub(super) fn walks(name: &str, args: &[String]) -> bool {
    let short = |letters: &[char]| {
        args.iter().any(|arg| {
            arg.strip_prefix('-')
                .filter(|rest| !rest.starts_with('-'))
                .is_some_and(|rest| rest.contains(letters))
        })
    };
    // A `cmd` switch, also bundled (`/s/b`, `/B /S`).
    let switch = |letter: &str| {
        args.iter().any(|arg| {
            arg.starts_with('/') && arg.split('/').any(|part| part.eq_ignore_ascii_case(letter))
        })
    };
    match name {
        "find" | "tree" | "du" | "rg" | "ripgrep" | "fd" | "ag" | "ack" => true,
        "grep" | "egrep" | "fgrep" => {
            short(&['r', 'R'])
                || args.iter().any(|arg| {
                    arg.starts_with("--recursive")
                        || arg.starts_with("--dereference-recursive")
                        || arg.starts_with("--directories=recurse")
                        || arg.starts_with("--include")
                })
        }
        "ls" => short(&['R']) || args.iter().any(|arg| arg == "--recursive"),
        "dir" | "findstr" => switch("s"),
        "where" => switch("r"),
        "get-childitem" | "gci" => args
            .iter()
            .any(|arg| arg.to_ascii_lowercase().starts_with("-r")),
        _ => false,
    }
}
