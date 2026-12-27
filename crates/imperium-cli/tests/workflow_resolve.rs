//! `imperium workflow resolve`, aligned with the daemon's pack loader (docs/plans/cleanup.md,
//! decision 1): without `--pack` the packs are layered as the daemon layers them (the workflow
//! switch is honoured, an unreadable pack is skipped with a notice, a pinned pack cannot take a
//! listed pack's name, the bundled pack stands in and is named), and `--pack` stays exclusive.
//! Diagnostics go to standard error; standard output is the manifest.

use std::path::Path;
use std::process::{Command, Output, Stdio};

struct Env {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
    folders: tempfile::TempDir,
    /// `IMPERIUM_RESOURCE_DIR` for the command, when set.
    resources: Option<std::path::PathBuf>,
}

impl Env {
    fn new() -> Env {
        let env = Env {
            home: tempfile::tempdir().unwrap(),
            project: tempfile::tempdir().unwrap(),
            folders: tempfile::tempdir().unwrap(),
            resources: None,
        };
        std::fs::create_dir_all(env.home.path().join("config")).unwrap();
        env
    }

    /// A readable pack folder called `name`.
    fn pack(&self, name: &str) -> std::path::PathBuf {
        let dir = self.folders.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "# Index\n").unwrap();
        dir
    }

    fn configure(&self, toml: &str) {
        std::fs::write(self.home.path().join("config/config.toml"), toml).unwrap();
    }

    fn resolve(&self, extra: &[&Path]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_imperium"));
        command
            .env("IMPERIUM_HOME", self.home.path())
            .args(["workflow", "resolve", "fix the bug", "--project"])
            .arg(self.project.path());
        if let Some(resources) = &self.resources {
            command.env("IMPERIUM_RESOURCE_DIR", resources);
        }
        for pack in extra {
            command.arg("--pack").arg(pack);
        }
        command
            .stdin(Stdio::null())
            .output()
            .expect("the imperium binary runs")
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .stdout(Stdio::null())
        .status()
        .expect("git is installed");
    assert!(status.success(), "git {args:?}");
}

impl Env {
    fn imperium(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_imperium"))
            .env("IMPERIUM_HOME", self.home.path())
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("the imperium binary runs");
        assert!(
            output.status.success(),
            "imperium {args:?}: {}",
            text(&output.stderr)
        );
        text(&output.stdout)
    }

    /// Pins a pack called `name` from a local Git repository, the way `imperium pack` does.
    fn pin(&self, name: &str) {
        let repo = self.folders.path().join(format!("{name}-source"));
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("AGENTS.md"), "# Pinned index\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "v1"]);
        let path = repo.to_string_lossy().replace('\\', "/");
        let url = format!("file:///{}", path.trim_start_matches('/'));
        self.imperium(&["pack", "add-source", name, &url]);
        let checked = self.imperium(&["pack", "check", name]);
        let hash = checked
            .lines()
            .find_map(|line| line.trim().strip_prefix("new      sha256:"))
            .expect("the output names the new hash")
            .trim()
            .to_string();
        self.imperium(&["pack", "accept", name, "--hash", &hash[..16]]);
    }
}

fn listing(packs: &[&Path]) -> String {
    let quoted: Vec<String> = packs
        .iter()
        .map(|pack| format!("{:?}", pack.display().to_string()))
        .collect();
    format!("[workflow]\npacks = [{}]\n", quoted.join(", "))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_listed_pack_is_resolved_with_its_entry_index() {
    let env = Env::new();
    let pack = env.pack("mine");
    env.configure(&listing(&[&pack]));
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(
        printed.starts_with("<context-manifest role=\"root\">"),
        "{printed}"
    );
    assert!(
        printed.contains("- mine:AGENTS.md (required: entry index"),
        "{printed}"
    );
}

#[test]
fn an_explicit_pack_replaces_the_configured_ones_and_the_config_is_not_read() {
    let env = Env::new();
    let broken = env.folders.path().join("broken");
    env.configure(&listing(&[&broken]));
    let wanted = env.pack("wanted");
    let output = env.resolve(&[&wanted]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(
        printed.contains("- wanted:AGENTS.md (required: entry index"),
        "{printed}"
    );
    assert!(!printed.contains("broken"), "{printed}");
}

#[test]
fn a_pack_that_cannot_be_read_is_skipped_with_a_notice() {
    let env = Env::new();
    let good = env.pack("good");
    let missing = env.folders.path().join("missing");
    env.configure(&listing(&[&missing, &good]));
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        text(&output.stdout).contains("- good:AGENTS.md (required: entry index"),
        "{}",
        text(&output.stdout)
    );
    assert!(
        text(&output.stderr).contains("workflow pack skipped: "),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn the_bundled_pack_stands_in_and_is_named() {
    let env = Env::new();
    // A resource folder as the desktop lays it out: its bundled pack is found first.
    let resources = env.folders.path().join("resources");
    let bundled = resources.join("policy/imperium-doctrine");
    std::fs::create_dir_all(&bundled).unwrap();
    std::fs::write(bundled.join("AGENTS.md"), "# Bundled\n").unwrap();
    let mut env = env;
    env.resources = Some(resources);
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        text(&output.stdout).contains("- imperium-doctrine:AGENTS.md (required: entry index"),
        "{}",
        text(&output.stdout)
    );
    let notes = text(&output.stderr);
    assert!(
        notes.contains("using the bundled workflow pack ") && notes.contains("imperium-doctrine"),
        "{notes}"
    );
}

#[test]
fn the_adapter_pack_beside_the_bundled_one_stands_in_with_it() {
    let mut env = Env::new();
    let resources = env.folders.path().join("resources");
    let bundled = resources.join("policy/imperium-doctrine");
    let adapter = resources.join("policy/imperium-adapter");
    std::fs::create_dir_all(&bundled).unwrap();
    std::fs::create_dir_all(adapter.join("roles")).unwrap();
    std::fs::write(bundled.join("AGENTS.md"), "# Bundled\n").unwrap();
    std::fs::write(adapter.join("AGENTS.md"), "# Imperium adapter\n").unwrap();
    std::fs::write(
        adapter.join("imperium-workflow.toml"),
        "name = \"imperium-adapter\"\n[roles]\nroot = [\"roles/root.md\"]\nleaf = [\"roles/leaf.md\"]\n",
    )
    .unwrap();
    std::fs::write(adapter.join("roles/root.md"), "# Root\n").unwrap();
    std::fs::write(adapter.join("roles/leaf.md"), "# Leaf\n").unwrap();
    env.resources = Some(resources);
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(
        printed.contains("- imperium-doctrine:AGENTS.md (required: entry index"),
        "{printed}"
    );
    assert!(
        printed.contains("- imperium-adapter:roles/root.md (required: role: root"),
        "{printed}"
    );
    let notes = text(&output.stderr);
    assert!(
        notes.contains("imperium-doctrine") && notes.contains("imperium-adapter"),
        "{notes}"
    );
}

#[test]
fn a_doctrine_layout_pack_resolves_a_skill_for_a_leaf() {
    let env = Env::new();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../imperium-workflow/tests/fixtures/policy/doctrine");
    let output = Command::new(env!("CARGO_BIN_EXE_imperium"))
        .env("IMPERIUM_HOME", env.home.path())
        .args([
            "workflow",
            "resolve",
            "debug a failing test",
            "--role",
            "leaf",
        ])
        .arg("--project")
        .arg(env.project.path())
        .arg("--pack")
        .arg(&fixture)
        .stdin(Stdio::null())
        .output()
        .expect("the imperium binary runs");
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(
        printed.starts_with("<context-manifest role=\"leaf\">"),
        "{printed}"
    );
    assert!(
        printed.contains("- skill:doctrine:debugging (suggested: matches: Incorrect behavior"),
        "{printed}"
    );
    assert!(
        printed.contains("- doctrine:workflows/AGENTS.leaf.md (required: role: leaf"),
        "{printed}"
    );
    assert!(!printed.contains("AGENTS.root.md"), "{printed}");
}

#[test]
fn a_bundled_pack_that_cannot_load_is_skipped_without_saying_it_was_not_found() {
    let mut env = Env::new();
    let resources = env.folders.path().join("resources");
    let bundled = resources.join("policy/imperium-doctrine");
    std::fs::create_dir_all(&bundled).unwrap();
    std::fs::write(
        bundled.join("AGENTS.md"),
        "# Bundled
",
    )
    .unwrap();
    // Found, but its manifest is not valid TOML, so it does not load.
    std::fs::write(
        bundled.join("imperium-workflow.toml"),
        "this is = = not toml",
    )
    .unwrap();
    env.resources = Some(resources);
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let notes = text(&output.stderr);
    assert!(notes.contains("workflow pack skipped: "), "{notes}");
    assert!(
        !notes.contains("no bundled workflow pack was found"),
        "{notes}"
    );
    assert!(
        !text(&output.stdout).contains("entry index"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn without_the_default_pack_nothing_bundled_is_used_or_named() {
    let env = Env::new();
    env.configure("[workflow]\ndefault_pack = false\n");
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        !text(&output.stdout).contains("entry index"),
        "{}",
        text(&output.stdout)
    );
    assert!(
        !text(&output.stderr).contains("bundled"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_workflow_that_is_switched_off_resolves_nothing() {
    let env = Env::new();
    let pack = env.pack("mine");
    let mut config = listing(&[&pack]);
    config.push_str("enabled = false\n");
    env.configure(&config);
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).is_empty(), "{}", text(&output.stdout));
    assert!(
        text(&output.stderr).contains("workflow.enabled = false"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_pinned_pack_follows_the_configured_ones() {
    let env = Env::new();
    let pack = env.pack("mine");
    env.configure(&listing(&[&pack]));
    env.pin("acw");
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    let mine = printed.find("- mine:AGENTS.md").expect("the listed pack");
    let pinned = printed.find("- acw:AGENTS.md").expect("the pinned pack");
    assert!(mine < pinned, "{printed}");
}

#[test]
fn a_pinned_pack_cannot_take_a_listed_packs_name() {
    let env = Env::new();
    let same = env.pack("acw");
    // The command refuses a source name a listed pack already has, so pin before listing.
    env.pin("acw");
    env.configure(&listing(&[&same]));
    let output = env.resolve(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert_eq!(printed.matches("- acw:AGENTS.md").count(), 1, "{printed}");
    assert!(
        text(&output.stderr)
            .contains("pinned pack acw skipped: another pack already has that name"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn an_explicit_pack_shows_only_that_pack_with_the_switch_off_or_a_pinned_pack_present() {
    let env = Env::new();
    let wanted = env.pack("wanted");
    env.configure("[workflow]\nenabled = false\n");
    env.pin("acw");
    let output = env.resolve(&[&wanted]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(printed.contains("- wanted:AGENTS.md"), "{printed}");
    assert!(!printed.contains("acw:"), "{printed}");
}

#[test]
fn the_bundled_doctrine_requires_its_imperium_entry_for_every_role() {
    let env = Env::new();
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
    for role in ["root", "leaf", "critic"] {
        let entrance = if role == "root" { "root" } else { "leaf" };
        let printed = env.imperium(&[
            "workflow",
            "resolve",
            "fix the bug",
            "--role",
            role,
            "--project",
            &env.project.path().to_string_lossy(),
            "--pack",
            &bundled.to_string_lossy(),
        ]);
        for file in [
            "AGENTS.md".to_string(),
            "IMPERIUM.md".to_string(),
            format!("workflows/AGENTS.{entrance}.md"),
        ] {
            assert!(
                printed.contains(&format!("- imperium-doctrine:{file} (required: ")),
                "{role} {file}: {printed}"
            );
        }
        assert!(!printed.contains(":CLAUDE.md"), "{role}: {printed}");
        for (file, section) in claude_lane(&bundled, &bundled) {
            let reference = match section {
                true => "-claude-lane".to_string(),
                false => format!(":{file} ("),
            };
            assert!(!printed.contains(&reference), "{role} {file}: {printed}");
        }
    }
}

/// The pack's Claude-lane material under `folder`: files marked `Lane: claude`
/// (`false`), and files holding a `(Claude lane)` section (`true`).
fn claude_lane(root: &Path, folder: &Path) -> Vec<(String, bool)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(claude_lane(root, &path));
            continue;
        }
        if path.extension().is_none_or(|extension| extension != "md") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        // The lane line stands in the file's head, not where prose mentions one.
        if text
            .lines()
            .take(6)
            .any(|line| line.starts_with("Role:") && line.contains("Lane: claude"))
        {
            found.push((name, false));
        } else if text
            .lines()
            .any(|line| line.starts_with('#') && line.ends_with("(Claude lane)"))
        {
            found.push((name, true));
        }
    }
    found
}
