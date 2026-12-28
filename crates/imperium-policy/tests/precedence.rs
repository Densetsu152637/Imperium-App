//! Stage 3 of the Claude Code parity plan: deny, then ask, then allow across every scope; the
//! read-only command set and its path checks; redirect targets; the repository's ask and deny
//! rules; bare-tool denies; and the order of the decision pipeline.

use std::path::Path;

use imperium_api::{PermissionMode, PermissionRule, RuleAction, SubagentPush};
use imperium_policy::permissions::{
    AutoAllowRules, CallKind, Caller, Decision, OptIns, Permissions, Refusal, SharedLists,
    SharedRules, Target, parse_lists, refuse_writes_under,
};
use imperium_policy::rules::RuleSet;

const RUN: Decision = Decision::Run;
const ASK: Decision = Decision::Ask { sticky: true };
const ASK_EVERY_TIME: Decision = Decision::Ask { sticky: false };

fn rule(tool: &str, pattern: &str, action: RuleAction) -> PermissionRule {
    PermissionRule {
        tool: tool.into(),
        pattern: pattern.into(),
        action,
    }
}

fn lists(allow: &[&str], ask: &[&str], deny: &[&str]) -> RuleSet {
    let owned = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    let (rules, skipped) = parse_lists(&owned(allow), &owned(ask), &owned(deny));
    assert!(skipped.is_empty(), "{skipped:?}");
    rules
}

fn command(line: &str) -> Target {
    Target::Command(line.into())
}

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A working directory and a home folder of its own, with `~/.ssh/id_ed25519`, `~/.aws/credentials`
/// and a `.env` in the working directory.
struct Machine {
    _root: tempfile::TempDir,
    home: std::path::PathBuf,
    work: std::path::PathBuf,
}

impl Machine {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let work = home.join("work");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join(".aws")).unwrap();
        std::fs::create_dir_all(work.join("src")).unwrap();
        std::fs::create_dir_all(work.join("secrets")).unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "key").unwrap();
        std::fs::write(home.join(".aws/credentials"), "key").unwrap();
        std::fs::write(work.join(".env"), "TOKEN=1").unwrap();
        std::fs::write(work.join("README.md"), "hello").unwrap();
        std::fs::write(work.join("other-facts.md"), "name").unwrap();
        std::fs::write(work.join("src/a.rs"), "fn main() {}").unwrap();
        std::fs::write(work.join("secrets/a.txt"), "x").unwrap();
        Machine {
            _root: root,
            home,
            work,
        }
    }

    fn permissions(&self, read_only_commands: bool) -> Permissions {
        Permissions::default()
            .with_working_dir(&slashes(&self.work), true)
            .with_home(&slashes(&self.home))
            .with_opt_ins(OptIns {
                read_only_commands,
                check_redirect_targets: false,
            })
    }
}

/// Whether a decision asks (with or without a session allowance on offer).
fn asks(decision: Decision) -> bool {
    matches!(decision, Decision::Ask { .. })
}

fn decision(permissions: &Permissions, line: &str) -> Decision {
    permissions
        .judge(
            Caller::ROOT,
            "run_command",
            &command(line),
            CallKind::Execute,
            None,
        )
        .decision
}

#[test]
fn deny_then_ask_then_allow_across_scopes_with_no_specificity_override() {
    // An environment allow no longer overrides a global deny or ask of equal specificity.
    let permissions = Permissions::new(
        SharedRules::new(vec![rule("run_command", "rm", RuleAction::Deny)]),
        SharedRules::new(vec![rule("run_command", "rm", RuleAction::Allow)]),
    );
    assert_eq!(
        permissions.evaluate("run_command", &command("rm notes.txt")),
        Some(RuleAction::Deny)
    );
    let permissions = Permissions::new(
        SharedRules::new(vec![rule("run_command", "git push", RuleAction::Ask)]),
        SharedRules::new(vec![rule(
            "run_command",
            "git push origin",
            RuleAction::Allow,
        )]),
    );
    assert_eq!(
        permissions.evaluate("run_command", &command("git push origin main")),
        Some(RuleAction::Ask)
    );
    // A broad environment deny beats a narrow global allow.
    let permissions = Permissions::new(
        SharedRules::new(vec![rule("run_command", "cargo test", RuleAction::Allow)]),
        SharedRules::new(vec![rule("run_command", "cargo", RuleAction::Deny)]),
    );
    assert_eq!(
        permissions.evaluate("run_command", &command("cargo test")),
        Some(RuleAction::Deny)
    );
    // The user's new lists merge with the older rules: an ask there beats an older allow.
    let permissions = Permissions::new(
        SharedRules::new(vec![rule("run_command", "git", RuleAction::Allow)]),
        SharedRules::default(),
    )
    .with_user_lists(SharedLists::new(lists(&[], &["Bash(git push *)"], &[])));
    assert_eq!(
        permissions.evaluate("run_command", &command("git push")),
        Some(RuleAction::Ask)
    );
    assert_eq!(
        permissions.evaluate("run_command", &command("git status")),
        Some(RuleAction::Allow)
    );
    // Allow rules from different scopes may cover different commands of one line.
    let permissions = Permissions::new(
        SharedRules::new(vec![rule("run_command", "git status", RuleAction::Allow)]),
        SharedRules::new(vec![rule("run_command", "cargo test", RuleAction::Allow)]),
    );
    assert_eq!(
        permissions.evaluate("run_command", &command("git status && cargo test")),
        Some(RuleAction::Allow)
    );
}

#[test]
fn the_read_only_set_runs_in_default_when_on_and_asks_when_off() {
    let machine = Machine::new();
    let mut lines = vec![
        "ls",
        "pwd",
        "date",
        "true",
        "which python3",
        "grep -n \"name\" other-facts.md",
        "cat README.md",
        "head -n 5 README.md",
        "wc -l src/a.rs",
        "ls src && cat src/a.rs | grep main",
        "find src -name \"*.rs\"",
        "git status",
        "git log --oneline -5",
        "git diff HEAD~1 -- src/a.rs",
        "echo hello",
        "cd src && cat a.rs",
        "diff README.md other-facts.md",
    ];
    // Plain arithmetic is pure compute; `sh` reads these, `cmd` would not run them.
    if !cfg!(windows) {
        lines.extend(["echo $((270 + 167))", "awk 'BEGIN {print 7305+166}'"]);
    }
    let on = machine.permissions(true);
    let off = machine.permissions(false);
    for line in lines {
        assert_eq!(decision(&on, line), RUN, "on: {line}");
        assert_eq!(decision(&off, line), ASK, "off: {line}");
    }
    // In plan mode the set runs like a read; in ask mode every command asks.
    on.set_mode(PermissionMode::Plan);
    assert_eq!(decision(&on, "git status"), RUN);
    assert_eq!(
        decision(&on, "cargo build"),
        Decision::Refuse(Refusal::Plan)
    );
    on.set_mode(PermissionMode::Ask);
    assert_eq!(decision(&on, "git status"), ASK_EVERY_TIME);
}

#[test]
fn interpreters_and_commands_that_write_are_not_in_the_set() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    for line in [
        "python -c \"print(270 + 167)\"",
        "python3 -c 'print(1)'",
        "node -e 1",
        "perl -e 'print 1'",
        "awk 'BEGIN {system(\"ls\")}'",
        "awk 'BEGIN {print 1 > \"out\"}'",
        "find . -delete",
        "find . -exec rm {} ;",
        "sort -o out.txt README.md",
        "tail -f README.md",
        "echo hi > out.txt",
        "cat README.md > copy.md",
        "git branch new-feature",
        "git -c core.pager=sh log",
        "git commit -m x",
        "sudo cat README.md",
        "env cat README.md",
        "timeout 5 cat README.md",
        "PAGER=x cat README.md",
        "./cat README.md",
        "/bin/cat README.md",
        "echo $(id)",
        "date -s 2020-01-01",
        "which -s ls",
        "cat README.md &&",
        "ps aux",
    ] {
        // Some of these the floor covers as well (`sudo`, `find -delete`): either way they ask.
        assert!(asks(decision(&on, line)), "{line}");
    }
    let long = format!("echo {}", "a".repeat(10_001));
    assert_eq!(decision(&on, &long), ASK);
}

#[test]
fn path_arguments_are_read_calls() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    for line in [
        "cat .env",
        "ls ~/.ssh",
        "cat ~/.ssh/id_ed25519",
        "grep -r key ~/.aws",
        "cat ../.ssh/id_ed25519",
        "head ~/.aws/credentials",
    ] {
        assert_eq!(decision(&on, line), ASK, "{line}");
    }
    // A `Read` deny refuses the command, whether the set is on or off; a `Read` ask asks.
    let rules = lists(&[], &["Read(./src/**)"], &["Read(./secrets/**)"]);
    for permissions in [machine.permissions(true), machine.permissions(false)] {
        let permissions = permissions.with_repository_rules(rules.clone());
        assert_eq!(
            decision(&permissions, "cat secrets/a.txt"),
            Decision::Refuse(Refusal::Rule)
        );
        assert_eq!(
            decision(&permissions, "cat README.md | grep x secrets/a.txt"),
            Decision::Refuse(Refusal::Rule)
        );
        assert_eq!(decision(&permissions, "cat src/a.rs"), ASK_EVERY_TIME);
    }
}

#[test]
fn path_bypasses_stay_out_of_the_set() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    std::fs::create_dir_all(machine.work.join("deep/er")).unwrap();
    std::fs::write(machine.work.join("deep/er/.env.local"), "x").unwrap();
    for line in [
        "cat $HOME/.ssh/id_ed25519",
        "cat ${HOME}/.ssh/id_ed25519",
        "cat ~/.ssh/*",
        "ls ~/.ssh/*",
        "cat ~/.ss?/id_ed25519",
        "grep -r token ~",
        "grep -R token ..",
        "find ~ -name x",
        "ls -R ~",
        "du ~",
        "git show HEAD:.env",
        "git show HEAD:config/.env.production",
        "git log -- .env",
        "cat *",
        "grep -r token deep",
        "cat ~root/.ssh/id_ed25519",
    ] {
        assert_eq!(decision(&on, line), ASK, "{line}");
    }
}

/// Flags are read from a list per command, exactly: an abbreviation GNU would accept, a value in
/// the next word, a flag that names a file or writes one, and an unknown `--x=` keep the line out.
#[test]
fn flags_off_a_commands_list_keep_it_out_of_the_set() {
    let machine = Machine::new();
    std::fs::create_dir_all(machine.work.join("emptydir")).unwrap();
    let on = machine.permissions(true);
    let key = slashes(&machine.home.join(".ssh/id_ed25519"));
    let bashrc = slashes(&machine.home.join(".bashrc"));
    let mut lines = vec![
        "grep --recur . ~".to_string(),
        "grep --recursiv token ~".into(),
        "grep --directories recurse . ~".into(),
        "grep --directories=recurse . ~".into(),
        "grep --dir=recurse . ~".into(),
        "grep -d rec . ~".into(),
        "grep -drecurse . ~".into(),
        "grep -D read . ~".into(),
        "grep --exclude-from=x token src".into(),
        "diff --recur -N ~ emptydir".into(),
        // A value some build does not take from the next word: that word is a path there.
        format!("diff -c {key} README.md"),
        format!("grep -C x {key} README.md"),
        format!("grep --context x {key} README.md"),
        "ls -T ~/.ssh".into(),
        "ls -I x ~/.ssh".into(),
        format!("du -t 1 {key}"),
        "diff -rN ~ emptydir".into(),
        format!("diff --from={key} README.md"),
        format!("diff --from-file={key} README.md"),
        format!("diff --to-file={key} README.md"),
        "diff -l README.md other-facts.md".into(),
        format!("wc --files0={key}"),
        format!("wc --files0-from={key}"),
        format!("du --files0={key}"),
        format!("sort --files0={key}"),
        format!("file --files={key}"),
        format!("file -f {key}"),
        format!("sort --o={bashrc} README.md"),
        format!("sort --output={bashrc} README.md"),
        format!("sort -o {bashrc} README.md"),
        format!("sort -bo{bashrc} README.md"),
        "sort --compress=sh -S 1K README.md".into(),
        "sort --compress-program=sh README.md".into(),
        "sort -T /tmp README.md".into(),
        "ls --recur ~".into(),
        "ls --recursive ~".into(),
        "dir --recursive ~".into(),
        "dir -R ~".into(),
        "tail --follow README.md".into(),
        "tail --fol README.md".into(),
        "head --lines 5 --unknown README.md".into(),
        "cat --unknown=x README.md".into(),
        "cat --show-all=x README.md".into(),
        "tree -o out.txt".into(),
        "tree --fromfile list.txt".into(),
        "find . -files0-from list.txt".into(),
        "find . -newer x".into(),
        "find . -fls out.txt".into(),
        "find . -fprint0 out.txt".into(),
        format!("findstr /d:{} key *", slashes(&machine.home.join(".ssh"))),
        "findstr /f:list.txt key".into(),
    ];
    // `cmd`'s reading: an unknown slash flag keeps Windows' own programs out. `where` takes the
    // same reading on every platform; `sort /o` is only a flag under `cmd` (elsewhere `/o` and
    // `out.txt` are files to read).
    lines.push("where /r . x".into());
    #[cfg(windows)]
    lines.push("sort /o out.txt README.md".into());
    for line in &lines {
        assert_eq!(decision(&on, line), ASK, "{line}");
    }
}

/// A flag whose value GNU takes from the next word, and another build does not take at all,
/// keeps the line out without an attached value: read GNU's way, the next word is the value and
/// the command reads the working directory it names no path for. That unnamed folder is checked
/// like a named one, recursively for a recursive command.
#[test]
fn an_unnamed_working_directory_is_checked_like_a_named_folder() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    for line in [
        // From the working directory, which holds `.env`.
        "grep -r -C 0 '^'",
        "grep -r -C 0 x",
        "grep -rC 0 x",
        "grep -r --context 0 x",
        "grep -r --after-context 0 x",
        "grep -r --before-context 0 x",
        "grep -r x",
        // A pattern file is not an operand: the working directory is still read.
        "grep -r -f README.md",
        "grep -rf README.md",
        "grep -r --file=README.md",
        "grep -f .env src/a.rs",
        "ls -T x",
        "ls -w 80 x",
        // From the home folder, above `~/.ssh` (`cd` alone goes there under `sh`).
        "cd && grep -r -C 0 '^'",
        "cd .. && grep -r -C 0 x",
        "cd .. && grep -r x",
        "cd && grep -r --file=.bashrc",
        "cd .. && grep -r -f work/README.md",
        "cd .. && ls -R -I x",
        "cd .. && du -a -B 1",
        "cd .. && du -t 1 x",
        "cd .. && tree --charset x",
        "cd .. && find -name x",
        // A listing of a credential folder it names no path for.
        "cd ../.ssh && ls",
        "cd ../.aws && ls -l",
    ] {
        assert_eq!(decision(&on, line), ASK, "{line}");
    }
    // An attached value keeps the line in the set.
    for line in [
        "grep -rC0 main src",
        "grep -r --context=1 main src",
        "ls -w80 src",
        "du -B1 src",
        "ls",
        "grep -f README.md src/a.rs",
        "grep -r -f README.md src",
    ] {
        assert_eq!(decision(&on, line), RUN, "{line}");
    }
}

/// `findstr /s` and `dir /s` match their file spec in every folder below the one it names: that
/// folder is checked as a recursive command's, so a secret anywhere below keeps the line out.
#[cfg(windows)]
#[test]
fn a_recursive_file_spec_is_checked_in_every_folder_below() {
    let machine = Machine::new();
    std::fs::create_dir_all(machine.work.join("clean/sub")).unwrap();
    std::fs::write(machine.work.join("clean/top.txt"), "x").unwrap();
    std::fs::write(machine.work.join("clean/sub/server.pem"), "key").unwrap();
    std::fs::write(machine.work.join("clean/sub/.env"), "TOKEN=1").unwrap();
    let on = machine.permissions(true);
    for line in [
        "findstr /s /r . clean\\*.pem",
        "findstr /s KEY clean\\*.env",
        "findstr /s KEY clean\\.env",
        "dir /s clean\\*.pem",
        "dir /s /b clean\\*.env",
        // From home, `credentials` matches `~/.aws/credentials`.
        "cd .. && findstr /s /c:key credentials",
    ] {
        assert_eq!(decision(&on, line), ASK, "{line}");
    }
    for line in [
        "findstr /s main src\\*.rs",
        "dir /s src\\*.rs",
        "dir /s src",
        "findstr main clean\\*.txt",
    ] {
        assert_eq!(decision(&on, line), RUN, "{line}");
    }
}

/// Git for Windows' POSIX programs strip single quotes `cmd` leaves in a word (`cat '.env'`
/// opens `.env`), and `where dir:pattern` lists the names in any folder: under `cmd` both keep
/// the line out.
#[cfg(windows)]
#[test]
fn single_quotes_and_where_folders_keep_a_cmd_line_out() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    let ssh = machine.home.join(".ssh").display().to_string();
    for line in [
        "cat '.env'".to_string(),
        "cat '.e'nv".into(),
        "cd .. && cat '.ssh/id_ed25519'".into(),
        "grep x '.env'".into(),
        format!("where {ssh}:*"),
        "where ..\\.ssh:*".into(),
        "where $env:USERPROFILE:*".into(),
    ] {
        assert_eq!(decision(&on, &line), ASK, "{line}");
    }
    assert_eq!(decision(&on, "where cargo"), RUN);
}

/// A word that may expand keeps a line out wherever it stands, not only in a path: an
/// environment variable's value would be printed without a prompt.
#[test]
fn a_word_that_expands_keeps_the_line_out_anywhere() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    let mut lines = vec![
        "basename \"$GITHUB_TOKEN\"",
        "dirname $GITHUB_TOKEN",
        "date \"+$OPENAI_API_KEY\"",
        "stat -c \"$AWS_SECRET_ACCESS_KEY\" .",
        "git log -1 --format=\"$X\"",
        "head -n \"$X\" README.md",
        "grep \"${TOKEN}\" README.md",
        "tr a \"$X\"",
        "uname `id`",
        "cut -d \"$X\" -f 1 README.md",
        "which $SHELL",
    ];
    // `cmd` expands `%VAR%` even inside double quotes, and `!VAR!` with delayed expansion.
    if cfg!(windows) {
        lines.extend([
            "echo \"%GITHUB_TOKEN%\"",
            "echo %GITHUB_TOKEN%",
            "echo !GITHUB_TOKEN!",
            "cat %USERPROFILE%",
            "where $env:PATH",
        ]);
    }
    for line in lines {
        assert_eq!(decision(&on, line), ASK, "{line}");
    }
}

/// `git`'s subcommands have their own flag lists: a flag naming a file to read or write, or
/// running a program, keeps the line out.
#[test]
fn git_flags_that_name_files_or_run_programs_are_not_in_the_set() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    let key = slashes(&machine.home.join(".ssh/id_ed25519"));
    for line in [
        format!("git blame --contents={key} README.md"),
        format!("git blame --contents {key} README.md"),
        format!("git blame --cont={key} README.md"),
        "git blame -S revs.txt README.md".to_string(),
        "git blame --ignore-revs-file=revs.txt README.md".into(),
        "git diff --output=out.txt".into(),
        "git diff --out=out.txt".into(),
        "git log -p --output=out.txt".into(),
        "git diff -Oorder.txt".into(),
        "git diff --ext-diff".into(),
        "git show --textconv HEAD".into(),
        "git log --show-signature".into(),
        "git log -L 1,2:README.md".into(),
        "git ls-files -X exclude.txt".into(),
        "git ls-files --exclude-from=exclude.txt".into(),
        "git status --unknown".into(),
        "git stash show --output=x".into(),
        "git branch -D main".into(),
        "git tag -d v1".into(),
        "git --git-dir=x log".into(),
        "git rev-parse --git-dir=x".into(),
        format!("git diff --no-index README.md {key}"),
    ] {
        assert!(asks(decision(&on, &line)), "{line}");
    }
}

/// The lists still hold the flags read-only work uses.
#[test]
fn listed_flags_keep_a_line_in_the_set() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    for line in [
        "grep -rn main src",
        "grep -i --include=*.rs -r main src",
        "grep -e main -e fn src/a.rs",
        "grep -A 2 -B1 main src/a.rs",
        "ls -la src",
        "ls --color=auto -1 src",
        "tail -n +2 README.md",
        "head -5 README.md",
        "sort -k 2 -t , README.md",
        "sort -rn README.md",
        "cut -d , -f 1 README.md",
        "diff -u README.md other-facts.md",
        "wc -lw README.md",
        "find src -type f -name \"*.rs\" -print",
        "git log -n 3 --stat",
        "git diff --cached --name-only",
        "git show HEAD --stat",
        "git blame -L 1,2 README.md",
        "git branch -vv",
        "git branch --list feat*",
        "git rev-parse --abbrev-ref HEAD",
        "git rev-parse --git-dir",
        "git ls-files -m",
        "git stash list",
    ] {
        assert_eq!(decision(&on, line), RUN, "{line}");
    }
}

/// `cmd`'s `tree /f` walks the working directory: `/f` is a flag, not the folder `C:\f`.
#[cfg(windows)]
#[test]
fn windows_tree_reads_slash_flags_as_flags() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    // From the home folder, above `~/.ssh`.
    assert_eq!(decision(&on, "cd .. && tree /f"), ASK);
    assert_eq!(decision(&on, "cd .. && tree /a /f"), ASK);
    assert_eq!(decision(&on, "tree /f src"), RUN);
    assert_eq!(decision(&on, "tree /x"), ASK);
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_to_a_secret_is_resolved_before_the_check() {
    let machine = Machine::new();
    std::os::unix::fs::symlink(
        machine.home.join(".ssh/id_ed25519"),
        machine.work.join("link"),
    )
    .unwrap();
    std::os::unix::fs::symlink(machine.home.join(".ssh"), machine.work.join("keys")).unwrap();
    let on = machine.permissions(true);
    assert_eq!(decision(&on, "cat link"), ASK);
    assert_eq!(decision(&on, "cat keys/id_ed25519"), ASK);
    assert_eq!(decision(&on, "ls keys"), ASK);
    // A recursive search that would follow a link into a credential folder.
    assert_eq!(decision(&on, "grep -r key ."), ASK);
}

#[cfg(windows)]
#[test]
fn a_junction_or_file_symlink_to_a_secret_is_resolved_before_the_check() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    // A junction needs no privilege.
    let junction = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(machine.work.join("keys"))
        .arg(machine.home.join(".ssh"))
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
    assert_eq!(decision(&on, "cat keys/id_ed25519"), ASK);
    assert_eq!(decision(&on, "type keys\\id_ed25519"), ASK);
    assert_eq!(decision(&on, "dir keys"), ASK);
    assert_eq!(decision(&on, "findstr /s key *"), ASK);
}

/// A file symbolic link needs the create-symbolic-link privilege (or developer mode), which CI's
/// runner has; without it the test says it skipped.
#[cfg(windows)]
#[test]
fn a_windows_file_symlink_to_a_secret_is_resolved_before_the_check() {
    let machine = Machine::new();
    let on = machine.permissions(true);
    match std::os::windows::fs::symlink_file(
        machine.home.join(".ssh/id_ed25519"),
        machine.work.join("link"),
    ) {
        Ok(()) => {
            assert_eq!(decision(&on, "cat link"), ASK);
            assert_eq!(decision(&on, "type link"), ASK);
            eprintln!("RAN: file symbolic link checked");
        }
        Err(error) => eprintln!("SKIPPED: file symbolic links are not available here: {error}"),
    }
}

/// With redirect targets checked, an allowed line that writes through a dangling link (whose
/// target outside the working directory does not exist yet) asks: the link's name is not
/// where the write lands.
fn a_redirect_through_a_dangling_link_asks(machine: &Machine) {
    let permissions = Permissions::default()
        .with_working_dir(&slashes(&machine.work), true)
        .with_home(&slashes(&machine.home))
        .with_user_lists(SharedLists::new(lists(&["Bash(echo *)"], &[], &[])))
        .with_opt_ins(OptIns {
            read_only_commands: true,
            check_redirect_targets: true,
        });
    assert_eq!(decision(&permissions, "echo key > plain.log"), RUN);
    assert_eq!(decision(&permissions, "echo key > out.log"), ASK);
    assert_eq!(
        decision(&permissions, "echo key > keys2/authorized_keys"),
        ASK
    );
    // Nor is a path through one in the read-only set.
    assert_eq!(decision(&permissions, "cat keys2/authorized_keys"), ASK);
}

#[cfg(unix)]
#[test]
fn a_dangling_link_does_not_pass_the_redirect_check() {
    let machine = Machine::new();
    std::os::unix::fs::symlink(
        machine.home.join(".ssh/authorized_keys"),
        machine.work.join("out.log"),
    )
    .unwrap();
    std::os::unix::fs::symlink(machine.home.join(".ssh2"), machine.work.join("keys2")).unwrap();
    a_redirect_through_a_dangling_link_asks(&machine);
}

#[cfg(windows)]
#[test]
fn a_dangling_link_does_not_pass_the_redirect_check() {
    let machine = Machine::new();
    // A junction to a folder that does not exist needs no privilege.
    let junction = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(machine.work.join("keys2"))
        .arg(machine.home.join(".ssh2"))
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
    match std::os::windows::fs::symlink_file(
        machine.home.join(".ssh/authorized_keys"),
        machine.work.join("out.log"),
    ) {
        Ok(()) => a_redirect_through_a_dangling_link_asks(&machine),
        Err(error) => {
            eprintln!(
                "SKIPPED (file link part): file symbolic links are not available here: {error}"
            );
            // The junction part alone.
            std::fs::write(machine.work.join("out.log"), "").unwrap();
            let permissions = Permissions::default()
                .with_working_dir(&slashes(&machine.work), true)
                .with_home(&slashes(&machine.home))
                .with_user_lists(SharedLists::new(lists(&["Bash(echo *)"], &[], &[])))
                .with_opt_ins(OptIns {
                    read_only_commands: true,
                    check_redirect_targets: true,
                });
            assert_eq!(
                decision(&permissions, "echo key > keys2/authorized_keys"),
                ASK
            );
            assert_eq!(decision(&permissions, "cat keys2/authorized_keys"), ASK);
        }
    }
}

#[test]
fn redirect_targets_pass_only_with_the_setting_on() {
    let machine = Machine::new();
    let allow = lists(&["Bash(echo *)", "Bash(sort *)"], &[], &[]);
    let with = |check_redirect_targets: bool| {
        Permissions::default()
            .with_working_dir(&slashes(&machine.work), true)
            .with_home(&slashes(&machine.home))
            .with_user_lists(SharedLists::new(allow.clone()))
            .with_opt_ins(OptIns {
                read_only_commands: false,
                check_redirect_targets,
            })
    };
    let (off, on) = (with(false), with(true));
    assert_eq!(decision(&off, "echo hi"), RUN);
    assert_eq!(decision(&off, "echo hi > out.txt"), ASK);
    assert_eq!(decision(&on, "echo hi > out.txt"), RUN);
    assert_eq!(decision(&on, "sort < README.md"), RUN);
    // A secret, outside the working directory, or not plainly named: still asks.
    for line in [
        "echo hi > .env",
        "echo hi > .git/config",
        "echo hi > ../outside.txt",
        "echo hi > ~/x.txt",
        "echo hi > $OUT",
        "sort < ../.ssh/id_ed25519",
    ] {
        assert!(asks(decision(&on, line)), "{line}");
    }
    // An ask or deny rule on a target applies whatever the setting.
    let denied = with(false).with_repository_rules(lists(&[], &[], &["Edit(./out.txt)"]));
    assert_eq!(
        decision(&denied, "echo hi > out.txt"),
        Decision::Refuse(Refusal::Rule)
    );
}

#[test]
fn the_opt_in_settings_default_to_off() {
    assert_eq!(
        OptIns::default(),
        OptIns {
            read_only_commands: false,
            check_redirect_targets: false
        }
    );
    assert_eq!(Permissions::default().opt_ins(), OptIns::default());
}

#[test]
fn an_agents_shell_cannot_turn_an_opt_in_setting_on() {
    for key in [
        "permissions.read_only_commands",
        "permissions.check_redirect_targets",
        "permissions.accept_edits_commands",
    ] {
        for line in [
            format!("imperium config set {key} true"),
            format!("imperium config unset {key}"),
            format!("\"/usr/bin/imperium\" config set {key} true"),
            format!("cd x && imperium config set {key}=true"),
        ] {
            for mode in PermissionMode::ALL {
                let permissions = Permissions::default()
                    .with_mode(mode)
                    .with_user_lists(SharedLists::new(lists(&["Bash"], &[], &[])))
                    .with_opt_ins(OptIns {
                        read_only_commands: true,
                        check_redirect_targets: true,
                    });
                assert_eq!(
                    decision(&permissions, &line),
                    Decision::Refuse(Refusal::Protected),
                    "{mode} {line}"
                );
            }
        }
    }
}

#[test]
fn the_repositorys_ask_and_deny_rules_apply_and_its_allow_rules_do_not() {
    let machine = Machine::new();
    // As `.claude/settings.json` gives them: `permissions.ask`, `permissions.deny` and an
    // `allow` that waits for the trust step.
    let repository = lists(
        &["Bash(git push *)", "Read(./.env)"],
        &["Bash(git push *)"],
        &["Read(./.env)"],
    );
    let permissions = machine.permissions(true).with_repository_rules(repository);
    assert_eq!(
        decision(&permissions, "git push origin main"),
        ASK_EVERY_TIME
    );
    let env = Target::Path {
        absolute: slashes(&machine.work.join(".env")),
        relative: Some(".env".into()),
    };
    for (tool, kind) in [
        ("read_file", CallKind::Read),
        ("write_file", CallKind::Edit),
    ] {
        assert_eq!(
            permissions
                .judge(Caller::ROOT, tool, &env, kind, None)
                .decision,
            Decision::Refuse(Refusal::Rule),
            "{tool}"
        );
    }
    // The allow rule changed nothing: a command it would allow still asks.
    let allowed_only =
        machine
            .permissions(false)
            .with_repository_rules(lists(&["Bash(cargo test *)"], &[], &[]));
    assert_eq!(decision(&allowed_only, "cargo test"), ASK);
    assert_eq!(
        allowed_only.evaluate("run_command", &command("cargo test")),
        None
    );
}

#[test]
fn a_read_deny_covers_edits_and_a_bare_deny_removes_the_tool() {
    let permissions = Permissions::default()
        .with_working_dir("/work", false)
        .with_user_lists(SharedLists::new(lists(
            &[],
            &[],
            &["Read(./.env)", "Bash", "WebFetch"],
        )));
    let env = Target::Path {
        absolute: "/work/.env".into(),
        relative: Some(".env".into()),
    };
    assert_eq!(
        permissions.evaluate("edit_file", &env),
        Some(RuleAction::Deny)
    );
    assert!(permissions.removes_tool("run_command"));
    assert!(permissions.removes_tool("web_fetch"));
    assert!(!permissions.removes_tool("read_file"));
    // An older patternless deny removes the tool too.
    let older = Permissions::new(
        SharedRules::new(vec![rule("web_search", "", RuleAction::Deny)]),
        SharedRules::default(),
    );
    assert!(older.removes_tool("web_search"));
    assert!(!older.removes_tool("web_fetch"));
}

/// Steps 1 to 9 of the decision pipeline decide before any allow rule, the read-only set or
/// a mode that would run the call: an allow rule for every tool and the read-only set are on in
/// every case below.
#[test]
fn the_pipeline_decides_steps_one_to_nine_before_any_allow_rule() {
    let machine = Machine::new();
    let everything = lists(
        &["Bash", "Read", "Edit", "WebFetch", "install_extension"],
        &[],
        &[],
    );
    let base = |mode: PermissionMode| {
        machine
            .permissions(true)
            .with_mode(mode)
            .with_user_lists(SharedLists::new(everything.clone()))
    };
    let path = |name: &str| Target::Path {
        absolute: slashes(&machine.work.join(name)),
        relative: Some(name.into()),
    };
    // Without any of the steps, the allow rules let these run.
    let open = base(PermissionMode::Default);
    assert_eq!(decision(&open, "cargo build"), RUN);
    assert_eq!(decision(&open, "git status"), RUN);
    assert_eq!(
        open.judge(
            Caller::ROOT,
            "write_file",
            &path("src/b.rs"),
            CallKind::Edit,
            None
        )
        .decision,
        RUN
    );

    // 1. The configuration refusal.
    let config = machine.work.join("config.toml");
    refuse_writes_under(&config);
    for mode in [PermissionMode::Default, PermissionMode::Full] {
        assert_eq!(
            base(mode)
                .judge(
                    Caller::ROOT,
                    "write_file",
                    &path("config.toml"),
                    CallKind::Edit,
                    None
                )
                .decision,
            Decision::Refuse(Refusal::Configuration),
            "{mode}"
        );
    }
    // 2. Profile narrowing hides and refuses tools before rules are read: the engine checks
    // the profile first, and no rule reaches a tool the profile refuses.
    let profile = imperium_policy::AgentProfile::default();
    profile.set(imperium_policy::ProfileRules {
        local_files_only: true,
        ..imperium_policy::ProfileRules::default()
    });
    assert!(!profile.allows_shell());
    assert!(
        profile
            .refusal(&imperium_policy::ToolSource::Shell)
            .is_some()
    );
    // 3. Deny rules.
    let denied =
        base(PermissionMode::Full).with_repository_rules(lists(&[], &[], &["Bash(git status)"]));
    assert_eq!(
        decision(&denied, "git status"),
        Decision::Refuse(Refusal::Rule)
    );
    // 4. Plan mode.
    assert_eq!(
        decision(&base(PermissionMode::Plan), "cargo build"),
        Decision::Refuse(Refusal::Plan)
    );
    // 5. An `always_asks` tool (an extension install) asks every time, whatever allows it.
    for mode in [PermissionMode::Default, PermissionMode::Full] {
        assert_eq!(
            base(mode)
                .judge(
                    Caller::ROOT,
                    "install_extension",
                    &Target::Other,
                    CallKind::Other { asks: true },
                    Some(true),
                )
                .decision,
            ASK_EVERY_TIME,
            "{mode}"
        );
    }
    // 6. The safety floor: a destructive command and a secret file.
    for mode in [PermissionMode::Default, PermissionMode::Full] {
        assert_eq!(
            decision(&base(mode), "rm -rf build"),
            ASK_EVERY_TIME,
            "{mode}"
        );
        assert_eq!(
            base(mode)
                .judge(
                    Caller::ROOT,
                    "write_file",
                    &path(".env"),
                    CallKind::Edit,
                    None
                )
                .decision,
            ASK_EVERY_TIME,
            "{mode}"
        );
    }
    // 7. A capped turn asks for all but reads, the read-only set included.
    let capped = base(PermissionMode::Full);
    capped.cap();
    assert_eq!(decision(&capped, "git status"), ASK_EVERY_TIME);
    assert_eq!(decision(&capped, "cargo build"), ASK_EVERY_TIME);
    // 8. A subagent's push is refused, and with `ask` asks every time.
    let subagent = base(PermissionMode::Full);
    let judged = |push| {
        subagent
            .judge(
                Caller::subagent(push),
                "run_command",
                &command("git push origin main"),
                CallKind::Execute,
                None,
            )
            .decision
    };
    assert_eq!(
        judged(SubagentPush::Deny),
        Decision::Refuse(Refusal::SubagentPush)
    );
    assert_eq!(judged(SubagentPush::Ask), ASK_EVERY_TIME);
    // 8. A user-only call asks every time, floored, with its question marked as the user's
    // alone, whatever allows it: a command reaching the Imperium Cloud account and a write to a
    // folder only the user may change. (A bridged call's question is marked the user's by the
    // engine, which knows it came through the bridge: crates/imperium-core/tests/it/bridge_tools.rs.)
    let users = machine.work.join("users-only");
    std::fs::create_dir_all(&users).unwrap();
    imperium_policy::permissions::protect_dir_for_user(&users);
    let limits = Target::Path {
        absolute: slashes(&users.canonicalize().unwrap().join("limits.json")),
        relative: Some("users-only/limits.json".into()),
    };
    for mode in [PermissionMode::Default, PermissionMode::Full] {
        for (target, kind, tool) in [
            (
                command("imperium cloud login"),
                CallKind::Execute,
                "run_command",
            ),
            (
                command("imperium secret set imperium.cloud"),
                CallKind::Execute,
                "run_command",
            ),
            (limits.clone(), CallKind::Edit, "write_file"),
        ] {
            let judged = base(mode).judge(Caller::ROOT, tool, &target, kind, None);
            assert_eq!(judged.decision, ASK_EVERY_TIME, "{mode} {target:?}");
            assert!(judged.floored, "{mode} {target:?}");
            assert!(
                imperium_policy::permissions::user_only_call(kind, &target),
                "{target:?}"
            );
        }
    }
    // 9. Ask rules ask every time, over an allow rule and the read-only set.
    let asked = base(PermissionMode::Full).with_repository_rules(lists(
        &[],
        &["Bash(git status)", "Bash(cargo *)"],
        &[],
    ));
    assert_eq!(decision(&asked, "git status"), ASK_EVERY_TIME);
    assert_eq!(decision(&asked, "cargo build"), ASK_EVERY_TIME);
}

/// Version 2 of the auto-mode classifier: broad allow rules wait while the session is in `auto`,
/// and decide again as soon as it leaves; deny and ask rules hold throughout.
#[test]
fn broad_allow_rules_wait_while_a_version_2_session_is_in_auto() {
    let with = |auto_allows| {
        Permissions::default()
            .with_user_lists(SharedLists::new(lists(
                &["Bash(python3 *)", "Bash(cargo test *)"],
                &["Bash(git push *)"],
                &["Bash(npm publish *)"],
            )))
            .with_auto_allows(auto_allows)
            .with_mode(PermissionMode::Auto)
    };
    // Version 1 changes nothing, and is what a session has unless it is told otherwise.
    assert_eq!(AutoAllowRules::default(), AutoAllowRules::All);
    let v1 = with(AutoAllowRules::All);
    assert_eq!(decision(&v1, "python3 tool.py"), RUN);
    assert_eq!(decision(&v1, "cargo test --all"), RUN);

    let narrow = with(AutoAllowRules::Narrow);
    assert_eq!(decision(&narrow, "python3 tool.py"), ASK);
    assert_eq!(decision(&narrow, "cargo test --all"), RUN);
    let none = with(AutoAllowRules::NoCommands);
    assert_eq!(decision(&none, "cargo test --all"), ASK);
    for permissions in [&narrow, &none] {
        assert_eq!(decision(permissions, "git push origin x"), ASK_EVERY_TIME);
        assert_eq!(
            decision(permissions, "npm publish ."),
            Decision::Refuse(Refusal::Rule)
        );
        permissions.set_mode(PermissionMode::Default);
        assert_eq!(decision(permissions, "python3 tool.py"), RUN);
        assert_eq!(decision(permissions, "cargo test --all"), RUN);
    }
}
