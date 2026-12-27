//! Tool calls in a remote workspace go through its runtime's runner: the right program and
//! arguments for Docker, WSL, and SSH, file contents through standard input, and paths outside
//! the workspace's folders refused before anything runs.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_tools::runtime::{RunFuture, sh_quote};
use imperium_tools::{
    Invocation, ProcessSpec, Remote, RunOutput, Runner, ToolError, Workspace, file_digest,
    move_text,
};

/// Records every process it is asked to run and answers with `stdout`.
#[derive(Debug, Default)]
struct Fake {
    calls: Mutex<Vec<(ProcessSpec, Option<Vec<u8>>)>>,
    stdout: Mutex<Vec<u8>>,
}

impl Fake {
    fn answer(&self, stdout: &str) {
        *self.stdout.lock().unwrap() = stdout.as_bytes().to_vec();
    }

    fn calls(&self) -> Vec<(ProcessSpec, Option<Vec<u8>>)> {
        self.calls.lock().unwrap().clone()
    }

    fn last(&self) -> (ProcessSpec, Option<Vec<u8>>) {
        self.calls().pop().expect("a process ran")
    }
}

impl Runner for Fake {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        self.calls
            .lock()
            .unwrap()
            .push((spec.clone(), stdin.map(<[u8]>::to_vec)));
        let stdout = self.stdout.lock().unwrap().clone();
        Box::pin(async move {
            Ok(RunOutput {
                code: Some(0),
                stdout,
                stderr: Vec::new(),
            })
        })
    }
}

/// The script that runs `command` in the foreground as `spec` did, under the name `spec` gave the
/// file of its process id.
fn foreground(spec: &ProcessSpec, command: &str) -> String {
    let script = spec.args.last().unwrap();
    let marker = script
        .split_once("/tmp}/")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(marker, _)| marker)
        .expect("the script names the file of its process id");
    Remote::foreground_script(command, marker)
}

async fn call(workspace: &Workspace, name: &str, arguments: &str) -> Result<String, ToolError> {
    Invocation::parse(name, arguments)
        .unwrap()
        .execute(workspace)
        .await
}

#[tokio::test]
async fn wsl_tools_run_through_wsl_exe_with_translated_paths() {
    let fake = Arc::new(Fake::default());
    let workspace = Workspace::remote(
        Remote::Wsl {
            distro: "Ubuntu".into(),
        },
        &[r"C:\work\app".into(), "/home/me/notes".into()],
        fake.clone(),
    )
    .unwrap();
    assert_eq!(
        workspace.folders_display(),
        ["/mnt/c/work/app", "/home/me/notes"]
    );
    assert_eq!(workspace.isolation_label(), "runtime · WSL Ubuntu");

    let output = call(&workspace, "run_command", r#"{"command":"cargo test"}"#)
        .await
        .unwrap();
    assert!(output.starts_with("exit code 0"), "{output}");
    let spec = fake.last().0;
    assert_eq!(
        spec.to_string(),
        format!(
            "wsl.exe -d Ubuntu --cd /mnt/c/work/app --exec sh -c {}",
            foreground(&spec, "cargo test")
        )
    );

    fake.answer("fn main() {}\n");
    let read = call(&workspace, "read_file", r#"{"path":"src/main.rs"}"#)
        .await
        .unwrap();
    assert_eq!(read, "     1\tfn main() {}\n");
    assert_eq!(
        fake.last().0.args.last().unwrap(),
        "cat -- '/mnt/c/work/app/src/main.rs'"
    );
    // A Windows path inside a folder is translated before it is checked.
    call(
        &workspace,
        "read_file",
        r#"{"path":"C:\\work\\app\\README.md"}"#,
    )
    .await
    .unwrap();
    assert_eq!(
        fake.last().0.args.last().unwrap(),
        "cat -- '/mnt/c/work/app/README.md'"
    );
}

#[tokio::test]
async fn ssh_writes_and_edits_send_the_content_on_standard_input() {
    let fake = Arc::new(Fake::default());
    let workspace = Workspace::remote(
        Remote::Ssh {
            host: "me@build:2222".into(),
        },
        &["/srv/app".into()],
        fake.clone(),
    )
    .unwrap();
    let wrote = call(
        &workspace,
        "write_file",
        r#"{"path":"docs/a.txt","content":"one two"}"#,
    )
    .await
    .unwrap();
    assert_eq!(wrote, "wrote 7 bytes to docs/a.txt");
    let (spec, stdin) = fake.last();
    assert_eq!(spec.program, "ssh");
    assert_eq!(
        &spec.args[..7],
        ["-o", "BatchMode=yes", "-T", "-p", "2222", "--", "me@build"]
    );
    assert!(
        spec.args[7].contains("mkdir -p -- ") && spec.args[7].contains("/srv/app/docs/a.txt"),
        "{spec}"
    );
    assert_eq!(stdin.as_deref(), Some(&b"one two"[..]));

    fake.answer("one two");
    call(
        &workspace,
        "edit_file",
        r#"{"path":"docs/a.txt","old_string":"two","new_string":"three"}"#,
    )
    .await
    .unwrap();
    assert_eq!(fake.last().1.as_deref(), Some(&b"one three"[..]));

    fake.answer("b.txt\nsrc/\n");
    assert_eq!(
        call(&workspace, "list_dir", r#"{"path":"."}"#)
            .await
            .unwrap(),
        "b.txt\nsrc/"
    );
}

#[tokio::test]
async fn docker_exec_runs_in_the_container_and_nothing_escapes_the_folders() {
    let fake = Arc::new(Fake::default());
    let workspace = Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        fake.clone(),
    )
    .unwrap();
    call(&workspace, "run_command", r#"{"command":"ls"}"#)
        .await
        .unwrap();
    let spec = fake.last().0;
    assert_eq!(
        spec.to_string(),
        format!(
            "docker exec -i -w /app -- web sh -c {}",
            foreground(&spec, "ls")
        )
    );
    let before = fake.calls().len();
    for outside in [r#"{"path":"../etc/passwd"}"#, r#"{"path":"/etc/passwd"}"#] {
        assert!(matches!(
            call(&workspace, "read_file", outside).await,
            Err(ToolError::OutsideWorkspace(_))
        ));
    }
    assert!(matches!(
        call(
            &workspace,
            "write_file",
            r#"{"path":"/app2/x","content":""}"#
        )
        .await,
        Err(ToolError::OutsideWorkspace(_))
    ));
    assert_eq!(fake.calls().len(), before, "nothing ran for refused paths");
    assert!(
        Workspace::remote(
            Remote::Docker {
                container: "web".into()
            },
            &["app".into()],
            fake
        )
        .is_err()
    );
}

/// Runs a command in a real WSL distribution: `cargo test -p imperium-tools -- --ignored` on a
/// Windows machine with WSL (`IMPERIUM_TEST_WSL_DISTRO` names the distribution; Ubuntu by
/// default).
#[tokio::test]
#[ignore = "needs WSL"]
async fn a_real_wsl_distribution_runs_commands_and_file_tools() {
    let distro = std::env::var("IMPERIUM_TEST_WSL_DISTRO").unwrap_or_else(|_| "Ubuntu".into());
    let workspace = Workspace::remote(
        Remote::Wsl { distro },
        &["/tmp".into()],
        Arc::new(imperium_tools::ProcessRunner),
    )
    .unwrap();
    let output = call(
        &workspace,
        "run_command",
        r#"{"command":"uname -s && pwd"}"#,
    )
    .await
    .unwrap();
    assert!(
        output.contains("Linux") && output.contains("/tmp"),
        "{output}"
    );
    call(
        &workspace,
        "write_file",
        r#"{"path":"imperium-wsl-test/a.txt","content":"from windows"}"#,
    )
    .await
    .unwrap();
    let read = call(
        &workspace,
        "read_file",
        r#"{"path":"imperium-wsl-test/a.txt"}"#,
    )
    .await
    .unwrap();
    assert!(read.contains("from windows"), "{read}");
}

#[tokio::test]
async fn a_long_remote_folder_listing_is_paged_with_offset() {
    let fake = Arc::new(Fake::default());
    let workspace = Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        fake.clone(),
    )
    .unwrap();
    let names: String = (0..620).map(|n| format!("f{n:04}.txt\n")).collect();
    fake.answer(&names);
    let first = call(&workspace, "list_dir", r#"{"path":"."}"#)
        .await
        .unwrap();
    assert!(first.starts_with("f0000.txt\n"), "{first}");
    assert!(first.contains("f0499.txt\n"), "{first}");
    assert!(!first.contains("f0500.txt"), "{first}");
    assert!(first.ends_with("[entries 1-500 of 620; use offset=500 to see more]"));
    let second = call(&workspace, "list_dir", r#"{"path":".","offset":500}"#)
        .await
        .unwrap();
    assert!(second.starts_with("f0500.txt\n"), "{second}");
    assert!(second.ends_with("f0619.txt"), "{second}");
    let past = call(&workspace, "list_dir", r#"{"path":".","offset":900}"#)
        .await
        .unwrap();
    assert_eq!(past, "[no entries past offset 900 (620 in all)]");
}

/// Answers by what the script does: the probe, the listing, the search.
#[derive(Debug, Default)]
struct Scripted {
    calls: Mutex<Vec<(ProcessSpec, Option<Vec<u8>>)>>,
    tools: Mutex<String>,
    listing: Mutex<Vec<u8>>,
    search: Mutex<String>,
}

impl Scripted {
    fn tools(&self, text: &str) {
        *self.tools.lock().unwrap() = text.to_string();
    }

    fn listing(&self, bytes: &[u8]) {
        *self.listing.lock().unwrap() = bytes.to_vec();
    }

    fn search(&self, text: &str) {
        *self.search.lock().unwrap() = text.to_string();
    }

    /// The scripts that ran, with what was sent to each.
    fn scripts(&self) -> Vec<(String, Option<Vec<u8>>)> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(spec, stdin)| (spec.args.last().unwrap().clone(), stdin.clone()))
            .collect()
    }

    /// The scripts that listed files.
    fn listings(&self) -> Vec<String> {
        self.scripts()
            .into_iter()
            .map(|(script, _)| script)
            .filter(|script| script.contains("printf 'find"))
            .collect()
    }

    /// The scripts that searched, with their standard input.
    fn searches(&self) -> Vec<(String, Option<Vec<u8>>)> {
        self.scripts()
            .into_iter()
            .filter(|(script, _)| script.contains("rg --json") || script.contains("grep -n -H"))
            .collect()
    }

    fn probes(&self) -> usize {
        self.scripts()
            .iter()
            .filter(|(script, _)| script.starts_with("for t in rg"))
            .count()
    }
}

impl Runner for Scripted {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        self.calls
            .lock()
            .unwrap()
            .push((spec.clone(), stdin.map(<[u8]>::to_vec)));
        let script = spec.args.last().unwrap().clone();
        let stdout = if script.starts_with("for t in rg") {
            self.tools.lock().unwrap().clone().into_bytes()
        } else if script.contains("printf 'find") || script.contains("printf 'file") {
            self.listing.lock().unwrap().clone()
        } else {
            self.search.lock().unwrap().clone().into_bytes()
        };
        Box::pin(async move {
            Ok(RunOutput {
                code: Some(0),
                stdout,
                stderr: Vec::new(),
            })
        })
    }
}

const ALL_TOOLS: &str =
    "has rg\nhas grep\nhas git\nhas setsid\nhas xargs0\nhas head_z\nhas head_c\n";

fn docker(fake: &Arc<Scripted>) -> Workspace {
    Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        fake.clone(),
    )
    .unwrap()
}

#[tokio::test]
async fn glob_lists_in_the_runtime_and_matches_here() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(
        b"git\0others\0src/nested/deep.rs\0README.md\0src/lib.rs\0docs/a b.md\0src/notes.md\0",
    );
    let workspace = docker(&fake);
    let found = call(&workspace, "glob", r#"{"pattern":"*.rs"}"#)
        .await
        .unwrap();
    assert_eq!(found, "src/lib.rs\nsrc/nested/deep.rs");
    let found = call(&workspace, "glob", r#"{"pattern":"src/*.{rs,md}"}"#)
        .await
        .unwrap();
    assert_eq!(found, "src/lib.rs\nsrc/notes.md");
    // Inside a git work tree git lists the files; the folder is the one quoted word.
    let script = fake.listings().remove(0);
    assert!(script.contains("cd -- '/app' || exit 3"), "{script}");
    assert!(
        script.contains(
            "{ git ls-files -z -s; printf 'others\\0'; git ls-files -z -o --exclude-standard; } \
             | head -z -n 200002"
        ),
        "{script}"
    );
    assert!(script.contains("printf 'find"), "{script}");
    // Asked once for what the runtime has, not on every search.
    assert_eq!(fake.probes(), 1);
}

#[tokio::test]
async fn include_ignored_and_a_folder_outside_git_list_with_find_and_say_so() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(b"find\0./a.rs\0./target/out.rs\0");
    let workspace = docker(&fake);
    let found = call(
        &workspace,
        "glob",
        r#"{"pattern":"*.rs","include_ignored":true}"#,
    )
    .await
    .unwrap();
    assert_eq!(found, "a.rs\ntarget/out.rs");
    let script = fake.listings().pop().unwrap();
    assert!(!script.contains("ls-files"), "{script}");
    assert!(
        script.contains("find . -name .git -prune -o -type f -print0 | head -z -n 200001"),
        "{script}"
    );

    // Without git in the runtime the ignore files cannot be applied, and the result says so.
    let bare = Arc::new(Scripted::default());
    bare.tools("has grep\n");
    bare.listing(b"find\0./a.rs\0");
    let workspace = docker(&bare);
    let found = call(&workspace, "glob", r#"{"pattern":"*.rs"}"#)
        .await
        .unwrap();
    assert!(found.starts_with("a.rs\n"), "{found}");
    assert!(found.contains("ignore files were not applied"), "{found}");
    let script = bare.listings().pop().unwrap();
    assert!(
        !script.contains("ls-files") && !script.contains("head"),
        "{script}"
    );
}

#[tokio::test]
async fn names_with_spaces_and_newlines_survive_the_listing() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(b"find\0./a b.txt\0./new\nline.txt\0");
    let workspace = docker(&fake);
    let found = call(&workspace, "glob", r#"{"pattern":"*.txt"}"#)
        .await
        .unwrap();
    // A `find` listing applies no ignore files, and the result says so after the names.
    assert!(
        found.starts_with("a b.txt\nnew\nline.txt\n[ignore files were not applied"),
        "{found}"
    );
}

#[tokio::test]
async fn glob_pages_exactly_as_the_local_tool_does() {
    let names = [
        "a.txt",
        "a/b.txt",
        "a/z/c.txt",
        "b.txt",
        "d d.txt",
        "e.txt",
        "src/lib.rs",
    ];
    let dir = tempfile::tempdir().unwrap();
    for name in names {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x\n").unwrap();
    }
    let local = Workspace::new(dir.path()).unwrap();
    // The runtime lists them in some other order, through git: a `find` listing would add a
    // note that ignore files were not applied, which the local tool has no reason to add.
    let mut listing = b"git\0others\0".to_vec();
    for name in [
        "e.txt",
        "src/lib.rs",
        "a/z/c.txt",
        "d d.txt",
        "a.txt",
        "b.txt",
        "a/b.txt",
    ] {
        listing.extend_from_slice(format!("{name}\0").as_bytes());
    }
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(&listing);
    let remote = docker(&fake);
    for arguments in [
        r#"{"pattern":"*.txt","max_results":2}"#,
        r#"{"pattern":"*.txt","max_results":2,"offset":2}"#,
        r#"{"pattern":"*.txt","max_results":2,"offset":4}"#,
        r#"{"pattern":"*.txt","offset":9}"#,
        r#"{"pattern":"*.md"}"#,
        r#"{"pattern":"a/**/*.txt"}"#,
    ] {
        let expected = call(&local, "glob", arguments).await.unwrap();
        let got = call(&remote, "glob", arguments).await.unwrap();
        assert_eq!(got, expected, "{arguments}");
    }
}

#[tokio::test]
async fn a_denied_file_is_withheld_and_counted() {
    use imperium_api::{PermissionRule, RuleAction};
    use imperium_policy::permissions::{Permissions, SharedRules};
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(b"find\0./.env\0./notes.md\0");
    fake.search(r#"{"type":"match","data":{"path":{"text":"notes.md"},"lines":{"text":"ALPHA\n"},"line_number":1}}"#);
    let workspace = docker(&fake).with_permissions(Permissions::new(
        SharedRules::new(vec![PermissionRule {
            tool: "*".into(),
            pattern: ".env".into(),
            action: RuleAction::Deny,
        }]),
        SharedRules::default(),
    ));
    let listed = call(&workspace, "glob", r#"{"pattern":".*"}"#)
        .await
        .unwrap();
    assert!(listed.starts_with("no files match"), "{listed}");
    assert!(listed.contains("1 matching file(s) left out"), "{listed}");
    let found = call(&workspace, "grep", r#"{"pattern":"ALPHA"}"#)
        .await
        .unwrap();
    assert!(found.contains("notes.md:1:ALPHA"), "{found}");
    assert!(found.contains("1 matching file(s) left out"), "{found}");
    // The withheld file is never handed to the search.
    let (_, stdin) = fake.searches().pop().unwrap();
    assert_eq!(stdin.as_deref(), Some(&b"notes.md\0"[..]));
}

#[tokio::test]
async fn grep_runs_rg_in_the_runtime_and_prints_the_local_form() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(b"git\0others\0src/lib.rs\0src/more.rs\0");
    // Recorded `rg --json` output, the files in the order rg's threads finished.
    fake.search(concat!(
        r#"{"type":"begin","data":{"path":{"text":"src/more.rs"}}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"src/more.rs"},"lines":{"text":"beta again\n"},"line_number":10,"submatches":[]}}"#,
        "\n",
        r#"{"type":"end","data":{"path":{"text":"src/more.rs"}}}"#,
        "\n",
        r#"{"type":"begin","data":{"path":{"text":"src/lib.rs"}}}"#,
        "\n",
        r#"{"type":"context","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"fn alpha() {}\n"},"line_number":1}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"fn beta() {}\n"},"line_number":2,"submatches":[]}}"#,
        "\n",
        r#"{"type":"summary","data":{"stats":{}}}"#,
        "\n",
    ));
    let workspace = docker(&fake);
    let found = call(
        &workspace,
        "grep",
        r#"{"pattern":"beta","context":1,"case_insensitive":true}"#,
    )
    .await
    .unwrap();
    assert_eq!(
        found,
        "src/lib.rs-1-fn alpha() {}\nsrc/lib.rs:2:fn beta() {}\n--\nsrc/more.rs:10:beta again\n--"
    );
    assert!(!found.contains("grep -E"), "{found}");
    let (script, stdin) = fake.searches().pop().unwrap();
    assert!(
        script.contains(
            "&& xargs -0 rg --json --no-config --max-depth 0 --max-filesize 10485760 -m 100 \
             -i -C 1 -e 'beta' -- | head -c 1600001"
        ),
        "{script}"
    );
    assert_eq!(stdin.as_deref(), Some(&b"src/lib.rs\0src/more.rs\0"[..]));
    // Paged like a local search.
    let one = call(&workspace, "grep", r#"{"pattern":"beta","max_results":1}"#)
        .await
        .unwrap();
    assert!(one.starts_with("src/lib.rs:2:fn beta() {}\n"), "{one}");
    assert!(one.contains("offset=1"), "{one}");
}

#[tokio::test]
async fn grep_never_reaches_into_submodules_nested_repositories_or_unlisted_paths() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    // Git lists a submodule's gitlink (tracked) and a nested repository as `nested/`
    // (untracked); neither is a file to search.
    fake.listing(
        b"git\0\
          100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 0\tsrc/lib.rs\0\
          160000 4b825dc642cb6eb9a060e54bf8d69288fbee4904 0\tvendor/sub\0\
          others\0nested/\0notes.md\0",
    );
    // Whatever rg prints for a path it was not given (a folder it walked into) is dropped.
    fake.search(concat!(
        r#"{"type":"match","data":{"path":{"text":"vendor/sub/.env"},"lines":{"text":"KEY=1\n"},"line_number":1}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"nested/secret.txt"},"lines":{"text":"KEY=2\n"},"line_number":1}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"KEY\n"},"line_number":3}}"#,
        "\n",
    ));
    let workspace = docker(&fake);
    let found = call(&workspace, "grep", r#"{"pattern":"KEY"}"#)
        .await
        .unwrap();
    assert_eq!(found, "src/lib.rs:3:KEY");
    let (_, stdin) = fake.searches().pop().unwrap();
    assert_eq!(stdin.as_deref(), Some(&b"notes.md\0src/lib.rs\0"[..]));
}

#[tokio::test]
async fn grep_output_from_the_runtime_is_capped_and_the_result_says_so() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(b"find\0./big.log\0");
    // More output than one call reads (as if the runtime had no `head -c`).
    let line = r#"{"type":"match","data":{"path":{"text":"big.log"},"lines":{"text":"hit\n"},"line_number":LINE}}"#;
    let mut output = String::new();
    let mut number = 0;
    while output.len() < 2_000_000 {
        number += 1;
        output.push_str(&line.replace("LINE", &number.to_string()));
        output.push('\n');
    }
    fake.search(&output);
    let workspace = docker(&fake);
    let found = call(&workspace, "grep", r#"{"pattern":"hit","max_results":5}"#)
        .await
        .unwrap();
    assert!(found.starts_with("big.log:1:hit\n"), "{found}");
    assert!(
        found.contains("the runtime's search output was cut at 1600000 bytes"),
        "{found}"
    );
    // The runtime is asked to stop early too: per file, and in bytes.
    let (script, _) = fake.searches().pop().unwrap();
    assert!(script.contains(" -m 5 "), "{script}");
    assert!(script.ends_with(" | head -c 1600001"), "{script}");
}

#[tokio::test]
async fn grep_falls_back_to_grep_e_and_says_which_dialect_ran() {
    let fake = Arc::new(Scripted::default());
    fake.tools("has grep\nhas xargs0\n");
    fake.listing(b"find\0./src/lib.rs\0./src/a-1.rs\0");
    // Recorded `grep -n -H` output with context.
    fake.search("src/a-1.rs-3-before\nsrc/a-1.rs:4:fn beta() {}\n--\nsrc/lib.rs:2:fn beta() {}\n");
    let workspace = docker(&fake);
    let found = call(&workspace, "grep", r#"{"pattern":"be(ta|ll)","context":1}"#)
        .await
        .unwrap();
    let mut lines = found.lines();
    assert!(
        lines.next().unwrap().contains("grep -E"),
        "the first line names the dialect: {found}"
    );
    assert_eq!(
        lines.collect::<Vec<_>>(),
        [
            "src/a-1.rs-3-before",
            "src/a-1.rs:4:fn beta() {}",
            "--",
            "src/lib.rs:2:fn beta() {}",
            "--",
            // No git there, so no ignore files were applied.
            "[ignore files were not applied: git is not available here, or this folder is not \
             in a git work tree; set include_ignored to search everything]"
        ]
    );
    let (script, _) = fake.searches().pop().unwrap();
    assert!(
        script.contains("xargs -0 grep -n -H -I -E -m 100 -C 1 -e 'be(ta|ll)' --"),
        "{script}"
    );
    // Neither program there: grep says so and runs nothing.
    let none = Arc::new(Scripted::default());
    none.tools("has git\n");
    none.listing(b"find\0./a\0");
    let workspace = docker(&none);
    let refused = call(&workspace, "grep", r#"{"pattern":"x"}"#).await;
    assert!(matches!(refused, Err(ToolError::Invalid(_))), "{refused:?}");
    assert!(none.searches().is_empty());
}

#[tokio::test]
async fn a_bad_pattern_is_refused_before_the_runtime_runs_a_search() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(b"find\0./a.rs\0");
    let workspace = docker(&fake);
    let refused = call(&workspace, "grep", r#"{"pattern":"("}"#).await;
    assert!(
        matches!(&refused, Err(ToolError::Invalid(message)) if message.contains("bad pattern")),
        "{refused:?}"
    );
    assert!(fake.searches().is_empty());
}

#[tokio::test]
async fn hostile_patterns_and_paths_stay_one_quoted_word() {
    let fake = Arc::new(Scripted::default());
    fake.tools(ALL_TOOLS);
    fake.listing(b"find\0./-rf\0./it's; id.rs\0./$(id).rs\0");
    fake.search("");
    let workspace = docker(&fake);
    let pattern = "x'; touch /tmp/pwn; echo '$(id)`id`";
    let hostile = serde_json::json!({"pattern": "(?i)x'|\\$\\(id\\)", "path": "d'ir; rm -rf x"});
    // The folder is quoted wherever it appears.
    let _ = call(&workspace, "grep", &hostile.to_string())
        .await
        .unwrap();
    let folder = sh_quote("/app/d'ir; rm -rf x");
    for (script, _) in fake.scripts() {
        if script.starts_with("for t in rg") {
            continue;
        }
        assert!(script.contains(&format!("cd -- {folder}")), "{script}");
        assert!(!script.contains("d'ir;"), "unquoted folder: {script}");
    }
    // Names go on standard input, never into the script; the pattern is quoted after -e.
    let (script, stdin) = fake.searches().pop().unwrap();
    assert!(
        script.contains(" -e '(?i)x'\\''|\\$\\(id\\)' --"),
        "{script}"
    );
    assert!(!script.contains("$(id).rs"), "{script}");
    assert_eq!(stdin.as_deref(), Some(&b"$(id).rs\0-rf\0it's; id.rs\0"[..]));
    // Without `xargs -0` the names are quoted words after `--`.
    let plain = Arc::new(Scripted::default());
    plain.tools("has rg\n");
    plain.listing(b"find\0./-rf\0./it's; id.rs\0./$(id).rs\0");
    plain.search("");
    let workspace = docker(&plain);
    let args = serde_json::json!({"pattern": pattern}).to_string();
    // A pattern valid for rg may still be hostile text: it stays quoted.
    call(&workspace, "grep", &args).await.unwrap();
    let (script, stdin) = plain.searches().pop().unwrap();
    assert!(stdin.is_none());
    assert!(
        script.ends_with(" -- '$(id).rs' '-rf' 'it'\\''s; id.rs'"),
        "{script}"
    );
    assert!(
        script.contains(" -e 'x'\\''; touch /tmp/pwn; echo '\\''$(id)`id`' --"),
        "{script}"
    );
}

/// Answers that the two names are one file, and records what is written.
#[derive(Debug, Default)]
struct OneFile {
    scripts: Mutex<Vec<String>>,
}

impl Runner for OneFile {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        _stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        let script = spec.args.last().unwrap().clone();
        let stdout = if script.contains(" -ef ") {
            b"same\n".to_vec()
        } else {
            b"keep\nmoved\nend\n".to_vec()
        };
        self.scripts.lock().unwrap().push(script);
        Box::pin(async move {
            Ok(RunOutput {
                code: Some(0),
                stdout,
                stderr: Vec::new(),
            })
        })
    }
}

/// `move_text` as the engine runs it: with the digests of both files as last read.
async fn move_after_reading(workspace: &Workspace, arguments: &str) -> Result<String, ToolError> {
    let call = Invocation::parse("move_text", arguments).unwrap();
    let source = file_digest(workspace, "a.md").await;
    let target = file_digest(workspace, "b.md").await;
    assert!(source.is_some() && target.is_some());
    move_text(workspace, &call, source, target).await
}

#[tokio::test]
async fn move_text_between_two_names_of_one_remote_file_writes_nothing() {
    let fake = Arc::new(OneFile::default());
    let workspace = Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        fake.clone(),
    )
    .unwrap();
    let refused = move_after_reading(
        &workspace,
        r#"{"source":"a.md","first_line":"moved","last_line":"moved","target":"b.md","anchor_line":"keep","position":"after"}"#,
    )
    .await
    .unwrap_err();
    assert!(refused.to_string().contains("are one file"), "{refused}");
    let scripts = fake.scripts.lock().unwrap();
    assert!(
        !scripts.iter().any(|script| script.contains("cat > ")),
        "{scripts:?}"
    );
}

/// Reads both files, then fails the first write, which may have cut its file short.
#[derive(Debug, Default)]
struct FailingWrite {
    writes: Mutex<Vec<(String, Vec<u8>)>>,
}

impl Runner for FailingWrite {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        let script = spec.args.last().unwrap().clone();
        let mut code = 0;
        let stdout = if script.contains(" -ef ") {
            b"distinct\n".to_vec()
        } else if let Some(content) = stdin {
            let mut writes = self.writes.lock().unwrap();
            code = i32::from(writes.is_empty());
            writes.push((script, content.to_vec()));
            Vec::new()
        } else if script.contains("a.md") {
            b"moved\n".to_vec()
        } else {
            b"keep\nend\n".to_vec()
        };
        Box::pin(async move {
            Ok(RunOutput {
                code: Some(code),
                stdout,
                stderr: Vec::new(),
            })
        })
    }
}

#[tokio::test]
async fn a_failed_first_remote_write_puts_the_target_back() {
    let fake = Arc::new(FailingWrite::default());
    let workspace = Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        fake.clone(),
    )
    .unwrap();
    move_after_reading(
        &workspace,
        r#"{"source":"a.md","first_line":"moved","last_line":"moved","target":"b.md","anchor_line":"keep","position":"after"}"#,
    )
    .await
    .unwrap_err();
    let writes = fake.writes.lock().unwrap();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert!(writes.iter().all(|(script, _)| script.contains("b.md")));
    assert_eq!(writes[1].1, b"keep\nend\n");
}
