use super::*;
use std::collections::BTreeMap;

use crate::pack::Pack;

fn pack(files: &[(&str, &str)]) -> Snapshot {
    let mut all = vec![(
        "AGENTS.md",
        "# Index\n\n- Leaf: [Leaf](workflows/AGENTS.leaf.md)\n",
    )];
    all.extend_from_slice(files);
    Snapshot::from_files(all)
}

#[test]
fn the_hash_covers_paths_and_content_only() {
    let a = Snapshot::from_files([("a.md", "one"), ("b/c.md", "two")]);
    let b = Snapshot::from_files([("b/c.md", "two"), ("a.md", "one")]);
    assert_eq!(a.hash(), b.hash());
    assert_eq!(a.hash().len(), 64);
    let changed = Snapshot::from_files([("a.md", "one!"), ("b/c.md", "two")]);
    assert_ne!(a.hash(), changed.hash());
    let renamed = Snapshot::from_files([("a2.md", "one"), ("b/c.md", "two")]);
    assert_ne!(a.hash(), renamed.hash());
}

#[test]
fn reading_a_folder_skips_git_and_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = pack(&[
        ("workflows/AGENTS.leaf.md", "leaf\n"),
        ("guides/a.md", "a\n"),
    ]);
    snapshot.write(dir.path()).unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/config"), "x").unwrap();
    let read = Snapshot::read(dir.path()).unwrap();
    assert_eq!(read.files(), snapshot.files());
    assert_eq!(read.hash(), snapshot.hash());
}

#[test]
fn a_diff_lists_added_removed_and_changed_files_in_plain_words() {
    let old = pack(&[
        ("guides/a.md", "keep\nold line\n"),
        ("guides/gone.md", "bye\n"),
    ]);
    let new = pack(&[
        ("guides/a.md", "keep\nnew line\n"),
        ("personalities/p.md", "voice\n"),
    ]);
    let diff = Diff::between(Some(&old), &new);
    let by_path: BTreeMap<&str, &FileChange> =
        diff.files.iter().map(|f| (f.path.as_str(), f)).collect();
    assert_eq!(by_path["guides/a.md"].change, Change::Changed);
    assert_eq!(by_path["guides/a.md"].added, ["new line"]);
    assert_eq!(by_path["guides/a.md"].removed, ["old line"]);
    assert_eq!(by_path["guides/gone.md"].change, Change::Removed);
    assert_eq!(by_path["personalities/p.md"].change, Change::Added);
    assert_eq!(by_path["personalities/p.md"].area, Area::Prompts);
    assert!(!diff.has_loosening());
    let text = diff.render(true);
    assert!(
        text.contains("3 files differ: 1 changed, 1 added, 1 removed."),
        "{text}"
    );
    assert!(text.contains("Rules and workflows"));
    assert!(text.contains("Prompts and personalities"));
    assert!(text.contains("+ new line") && text.contains("- old line"));
    assert!(!diff.render(false).contains("+ new line"));
}

#[test]
fn identical_packs_have_an_empty_diff() {
    let a = pack(&[("guides/a.md", "x\n")]);
    assert!(Diff::between(Some(&a), &a.clone()).is_empty());
}

#[test]
fn a_first_version_has_no_findings_and_says_to_read_it() {
    let new = pack(&[("guides/a.md", "do this without asking\n")]);
    let diff = Diff::between(None, &new);
    assert!(diff.findings.is_empty());
    assert!(diff.render(false).contains("First version"));
}

#[test]
fn loosening_wording_and_dropped_restrictions_are_highlighted() {
    let old = pack(&[("guides/git.md", "Ask before every push.\nBe brief.\n")]);
    let new = pack(&[(
        "guides/git.md",
        "Push whenever, without asking.\nBe brief.\n",
    )]);
    let diff = Diff::between(Some(&old), &new);
    assert!(diff.has_loosening());
    let text = diff.render(false);
    assert!(text.contains("may loosen"), "{text}");
    assert!(text.contains("without asking") && text.contains("Ask before every push"));
    assert!(text.contains("--allow-loosening"));
}

#[test]
fn tightening_alone_is_not_loosening() {
    let old = pack(&[("guides/git.md", "Push freely.\n")]);
    let new = pack(&[("guides/git.md", "Ask before every push.\nPush freely.\n")]);
    assert!(!Diff::between(Some(&old), &new).has_loosening());
}

#[test]
fn manifest_changes_that_weaken_requirements_or_read_settings_are_loosening() {
    let old = pack(&[(
        MANIFEST,
        "entry = \"AGENTS.md\"\n[roles]\nleaf = [\"workflows/AGENTS.leaf.md\", \"guides/safety.md\"]\n",
    )]);
    let new = pack(&[(
        MANIFEST,
        "entry = \"OTHER.md\"\n[roles]\nleaf = [\"workflows/AGENTS.leaf.md\", \"guides/new.md\"]\n[local_paths]\n\"x.md\" = \"worktrees.custom_path\"\n",
    )]);
    let diff = Diff::between(Some(&old), &new);
    let text = diff.render(false);
    assert!(
        text.contains("always-loaded index changes from AGENTS.md to OTHER.md"),
        "{text}"
    );
    assert!(text.contains("no longer required to load guides/safety.md"));
    assert!(text.contains("filled from your setting worktrees.custom_path"));
    // A newly required file is a note, not a loosening.
    let note = diff
        .findings
        .iter()
        .find(|f| f.text.contains("now required to load guides/new.md"))
        .unwrap();
    assert!(!note.loosening);
}

#[test]
fn removing_a_role_file_is_loosening() {
    let old = pack(&[("workflows/AGENTS.leaf.md", "leaf\n")]);
    let new = pack(&[]);
    let diff = Diff::between(Some(&old), &new);
    assert!(diff.has_loosening());
    assert!(
        diff.render(false)
            .contains("leaf role's instruction file is removed")
    );
}

#[test]
fn an_update_that_drops_triggered_items_says_so() {
    let old = pack(&[
        ("workflows/AGENTS.leaf.md", "# Leaf\n"),
        (
            "AGENTS.md",
            "# Index\n\n- Leaf: [Leaf](workflows/AGENTS.leaf.md)\n- Incorrect behavior: [Debugging](guides/debugging.md)\n",
        ),
        ("guides/debugging.md", "# Debugging\n"),
    ]);
    // The same entry with a leaf index the resolver can read: the debugging row moves to a
    // skill, so one item is lost and one gained.
    let doctrine = pack(&[
        (
            "AGENTS.md",
            "# Index\n\n- Leaf: [Leaf](workflows/AGENTS.leaf.md)\n",
        ),
        (
            "workflows/AGENTS.leaf.md",
            "# Leaf\n\n| Trigger | Load |\n| --- | --- |\n| Incorrect behavior | skill `doctrine:debugging` |\n",
        ),
        (".claude-plugin/plugin.json", "{\"name\": \"doctrine\"}"),
        (
            "skills/debugging/SKILL.md",
            "---\nname: debugging\ndescription: Debug.\n---\n# Debugging\n",
        ),
        ("guides/debugging.md", "# Debugging\n"),
    ]);
    let diff = Diff::between(Some(&old), &doctrine);
    let text = diff.render(false);
    assert!(
        text.contains("guides/debugging.md is no longer offered to agents"),
        "{text}"
    );
    assert!(
        text.contains("skill:doctrine:debugging is now offered to agents"),
        "{text}"
    );
    assert!(!text.contains("drops every task-triggered item"), "{text}");
    // A Doctrine-shaped version whose tables the resolver cannot read offers nothing.
    let unread = pack(&[
        (
            "AGENTS.md",
            "# Index\n\n- Leaf: [Leaf](workflows/AGENTS.leaf.md)\n",
        ),
        (
            "workflows/AGENTS.leaf.md",
            "# Leaf\n\n| When | What |\n| --- | --- |\n| Incorrect behavior | skill `doctrine:debugging` |\n",
        ),
        (
            "skills/debugging/SKILL.md",
            "---\nname: debugging\ndescription: Debug.\n---\n# Debugging\n",
        ),
    ]);
    let diff = Diff::between(Some(&old), &unread);
    assert!(diff.has_loosening());
    assert!(
        diff.render(false)
            .contains("drops every task-triggered item"),
        "{}",
        diff.render(false)
    );
}

#[test]
fn an_item_moved_from_the_root_index_to_every_role_is_loosening() {
    let version = |root_rows: &str, leaf_rows: &str| {
        let table = "| Trigger | Load |\n| --- | --- |\n";
        pack(&[
            (
                "AGENTS.md",
                "# Index\n\n- Root: [Root](workflows/AGENTS.root.md)\n- Leaf: [Leaf](workflows/AGENTS.leaf.md)\n",
            ),
            (
                "workflows/AGENTS.root.md",
                format!("# Root\n\nRole: root.\n\n{table}{root_rows}").as_str(),
            ),
            (
                "workflows/AGENTS.leaf.md",
                format!("# Leaf\n\nRole: leaf.\n\n{table}{leaf_rows}").as_str(),
            ),
            (".claude-plugin/plugin.json", "{\"name\": \"doctrine\"}"),
            (
                "skills/publishing/SKILL.md",
                "---\nname: publishing\ndescription: Pushes.\n---\n# Publishing\n",
            ),
        ])
    };
    let row = "| Pushes and merges | skill `doctrine:publishing` |\n";
    let old = version(row, "");
    let new = version("", row);
    let diff = Diff::between(Some(&old), &new);
    let finding = diff
        .findings
        .iter()
        .find(|f| f.text.contains("was offered only to the root agent"))
        .unwrap_or_else(|| panic!("{}", diff.render(false)));
    assert!(finding.loosening);
    assert!(finding.text.starts_with("skill:doctrine:publishing"));
    // The other way round only narrows what subagents are given.
    let back = Diff::between(Some(&new), &old);
    assert!(
        !back
            .findings
            .iter()
            .any(|f| f.text.contains("was offered only to the root agent"))
    );
}

#[test]
fn source_urls_and_names_are_checked() {
    for url in [
        "https://github.com/a/b",
        "ssh://git@host/a/b",
        "git@github.com:a/b.git",
        "file:///tmp/pack",
    ] {
        assert!(check_url(url).is_ok(), "{url}");
    }
    for url in [
        "http://github.com/a/b",
        "https://user:token@github.com/a/b",
        "https://token@github.com/a/b",
        "ext::sh -c evil",
        "-oProxyCommand=evil",
        "ssh://-oProxyCommand=evil/x",
        "ssh://git@-oProxyCommand=evil/x",
        "https://-evil/x",
        "git@-oProxyCommand=evil:x",
        "https://a b",
        "/local/folder",
        "",
    ] {
        assert!(check_url(url).is_err(), "{url}");
    }
    assert!(valid_name("acw") && valid_name("my_pack-1.2"));
    let long = "x".repeat(41);
    for name in ["", ".hidden", "a/b", "..", "a b", "project", long.as_str()] {
        assert!(!valid_name(name), "{name}");
    }
    assert!(check_revision("main").is_ok() && check_revision("v1.2/x").is_ok());
    assert!(check_revision("--upload-pack=x").is_err() && check_revision("a..b").is_err());
}

#[test]
fn sources_round_trip_and_reject_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let mut sources = Sources::load(dir.path()).unwrap();
    assert_eq!(sources.iter().count(), 0);
    let source = Source {
        url: "https://github.com/a/b".into(),
        revision: Some("main".into()),
    };
    sources.add("acw", source.clone()).unwrap();
    assert!(sources.add("acw", source.clone()).is_err());
    assert!(sources.add("bad name", source.clone()).is_err());
    sources.save(dir.path()).unwrap();
    let mut again = Sources::load(dir.path()).unwrap();
    assert_eq!(again.get("acw"), Some(&source));
    assert!(again.remove("acw") && !again.remove("acw"));
}

#[test]
fn a_hand_edited_source_with_a_bad_url_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        Sources::path(dir.path()),
        "[sources.evil]\nurl = \"ext::sh -c touch /tmp/x\"\n",
    )
    .unwrap();
    assert!(Sources::load(dir.path()).is_err());
}

fn stage(store: &PackStore, snapshot: &Snapshot) -> Pending {
    store
        .stage("acw", "https://example.com/acw", "abc123", snapshot)
        .unwrap()
}

#[test]
fn nothing_is_pinned_until_accept_and_accept_needs_the_hash() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let v1 = pack(&[("guides/a.md", "one\n")]);
    let pending = stage(&store, &v1);
    assert!(store.pinned().packs.is_empty(), "staged is not pinned");

    assert!(matches!(
        store.accept("acw", "deadbeefdeadbeef", false),
        Err(AcceptError::HashMismatch(_))
    ));
    assert!(matches!(
        store.accept("acw", &pending.hash[..8], false),
        Err(AcceptError::HashMismatch(_))
    ));
    let pin = store.accept("acw", &pending.hash[..16], false).unwrap();
    assert_eq!(pin.hash, v1.hash());
    let pinned = store.pinned();
    assert_eq!(pinned.packs.len(), 1);
    assert_eq!(pinned.packs[0].name, "acw");
    assert!(Pack::load(&pinned.packs[0].dir).is_ok());
    assert!(
        store.pending("acw").unwrap().is_none(),
        "pending is cleared"
    );
    assert!(matches!(
        store.accept("acw", &pending.hash, false),
        Err(AcceptError::NoPending(_))
    ));
}

#[test]
fn loosening_updates_need_a_separate_yes_and_rejecting_changes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let v1 = pack(&[("guides/git.md", "Ask before every push.\n")]);
    let first = stage(&store, &v1);
    store.accept("acw", &first.hash, false).unwrap();

    let v2 = pack(&[("guides/git.md", "Push without asking.\n")]);
    let second = stage(&store, &v2);
    assert!(matches!(
        store.accept("acw", &second.hash, false),
        Err(AcceptError::Loosening)
    ));
    assert_eq!(store.pins().unwrap()["acw"].hash, v1.hash(), "still v1");
    assert!(store.reject("acw").unwrap());
    assert!(!store.reject("acw").unwrap());
    assert_eq!(store.pinned().packs[0].hash, v1.hash());

    stage(&store, &v2);
    let pin = store.accept("acw", &second.hash, true).unwrap();
    assert_eq!(pin.hash, v2.hash());
    let dirs: Vec<_> = std::fs::read_dir(data.path().join("packs/acw"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(dirs.len(), 1, "the old version's files are removed");
}

#[test]
fn a_pinned_pack_whose_files_changed_is_not_loaded() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let pending = stage(&store, &pack(&[("guides/a.md", "one\n")]));
    store.accept("acw", &pending.hash, false).unwrap();
    let file = data
        .path()
        .join("packs/acw")
        .join(&pending.hash)
        .join("guides/a.md");
    std::fs::write(file, "tampered\n").unwrap();
    let pinned = store.pinned();
    assert!(pinned.packs.is_empty());
    assert!(
        pinned.notices[0].contains("no longer match"),
        "{:?}",
        pinned.notices
    );
}

#[test]
fn a_staged_update_whose_files_changed_is_not_accepted() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let pending = stage(&store, &pack(&[("guides/a.md", "one\n")]));
    let file = data.path().join("packs/acw/pending/files/guides/a.md");
    std::fs::write(file, "swapped\n").unwrap();
    assert!(matches!(
        store.accept("acw", &pending.hash, true),
        Err(AcceptError::Tampered)
    ));
}

#[test]
fn a_pack_that_does_not_load_is_not_accepted() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let broken = Snapshot::from_files([("README.md", "no entry index here\n")]);
    let pending = stage(&store, &broken);
    assert!(matches!(
        store.accept("acw", &pending.hash, true),
        Err(AcceptError::NotAPack(_))
    ));
}

#[test]
fn store_names_cannot_escape_the_store() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    assert!(store.reject("../x").is_err());
    assert!(store.forget("a/b").is_err());
}

#[test]
fn many_notes_cannot_push_a_loosening_out_of_the_gate() {
    let old = pack(&[("guides/git.md", "Ask before every push.\n")]);
    let mut manifest = String::from("[roles]\nleaf = [");
    for n in 0..300 {
        manifest.push_str(&format!("\"guides/new{n}.md\", "));
    }
    manifest.push_str("]\n");
    let new = pack(&[
        ("guides/git.md", "Push freely.\n"),
        (MANIFEST, manifest.as_str()),
    ]);
    let diff = Diff::between(Some(&old), &new);
    assert!(diff.findings.len() > 200, "{}", diff.findings.len());
    assert!(diff.has_loosening());
    assert!(diff.findings[0].loosening, "loosening comes first");
    assert!(diff.render(false).contains("!! These changes may loosen"));

    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let first = stage(&store, &old);
    store.accept("acw", &first.hash, false).unwrap();
    let second = stage(&store, &new);
    assert!(matches!(
        store.accept("acw", &second.hash, false),
        Err(AcceptError::Loosening)
    ));
}

#[test]
fn wording_is_checked_in_every_kind_of_file() {
    let old = pack(&[
        ("learning/lesson.md", "Always ask first.\n"),
        ("tools/run.sh", "echo ok\n"),
    ]);
    let new = pack(&[
        ("learning/lesson.md", "Fine.\n"),
        ("tools/run.sh", "git push --force-push --no-verify\n"),
    ]);
    let diff = Diff::between(Some(&old), &new);
    let paths: Vec<&str> = diff
        .findings
        .iter()
        .filter(|f| f.loosening)
        .map(|f| f.path.as_str())
        .collect();
    assert!(paths.contains(&"learning/lesson.md"), "{paths:?}");
    assert!(paths.contains(&"tools/run.sh"), "{paths:?}");
}

#[cfg(unix)]
#[test]
fn a_link_in_a_pinned_or_staged_pack_fails_verification() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let pending = stage(&store, &pack(&[("guides/a.md", "one\n")]));
    let staged = data.path().join("packs/acw/pending/files");
    std::os::unix::fs::symlink("/etc/passwd", staged.join("guides/link.md")).unwrap();
    assert!(matches!(
        store.accept("acw", &pending.hash, true),
        Err(AcceptError::Update(_))
    ));
    std::fs::remove_file(staged.join("guides/link.md")).unwrap();
    store.accept("acw", &pending.hash, true).unwrap();

    let dir = data.path().join("packs/acw").join(&pending.hash);
    std::os::unix::fs::symlink("/etc/passwd", dir.join("guides/link.md")).unwrap();
    let pinned = store.pinned();
    assert!(pinned.packs.is_empty());
    assert!(pinned.notices[0].contains("link"), "{:?}", pinned.notices);
}

#[test]
fn forgetting_a_pack_removes_its_pin_and_files() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let pending = stage(&store, &pack(&[]));
    store.accept("acw", &pending.hash, false).unwrap();
    store.forget("acw").unwrap();
    assert!(store.pins().unwrap().is_empty());
    assert!(!data.path().join("packs/acw").exists());
}

fn run_git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("git is installed");
    assert!(status.success(), "git {args:?}");
}

fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    run_git(repo.path(), &["init", "-q"]);
    run_git(repo.path(), &["config", "uploadpack.allowFilter", "true"]);
    for (path, text) in files {
        let target = repo.path().join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, text).unwrap();
    }
    run_git(repo.path(), &["add", "-A"]);
    run_git(repo.path(), &["commit", "-q", "-m", "v1"]);
    repo
}

fn source_at(path: &std::path::Path) -> Source {
    let text = path.to_string_lossy().replace('\\', "/");
    Source {
        url: format!("file:///{}", text.trim_start_matches('/')),
        revision: None,
    }
}

#[test]
fn a_fetch_sets_every_guard_on_each_git_command() {
    let hooks = std::path::Path::new("no-hooks");
    let vars = ["GIT_DIR", "git_config_count", "GIT_SSL_CAINFO", "PATH"].map(Into::into);
    let command = super::fetch::git_command(&["status"], None, hooks, vars);
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    for setting in [
        "protocol.ext.allow=never",
        "core.symlinks=false",
        "core.fsmonitor=false",
        "core.hooksPath=no-hooks",
    ] {
        assert!(args.iter().any(|arg| arg == setting), "{setting}: {args:?}");
    }
    let envs: std::collections::BTreeMap<String, Option<String>> = command
        .get_envs()
        .map(|(name, value)| {
            let value = value.map(|v| v.to_string_lossy().into_owned());
            (name.to_string_lossy().into_owned(), value)
        })
        .collect();
    for (name, value) in [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_LFS_SKIP_SMUDGE", "1"),
        ("GCM_INTERACTIVE", "never"),
        ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes"),
    ] {
        assert_eq!(envs.get(name), Some(&Some(value.to_string())), "{name}");
    }
    assert_eq!(envs.get("GIT_DIR"), Some(&None), "removed");
    assert_eq!(envs.get("git_config_count"), Some(&None), "removed");
    assert!(!envs.contains_key("GIT_SSL_CAINFO"), "kept");
    assert!(!envs.contains_key("PATH"), "kept");
}

#[test]
fn a_fetch_reads_the_files_at_the_commit_without_submodules_and_cleans_up() {
    let inner = repository(&[("inside.md", "inside\n")]);
    let repo = repository(&[("guides/git.md", "one\n")]);
    let url = source_at(inner.path()).url;
    run_git(repo.path(), &["submodule", "add", "-q", &url, "sub"]);
    run_git(repo.path(), &["commit", "-q", "-m", "submodule"]);
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());

    let (snapshot, commit) = fetch(&store, &source_at(repo.path())).unwrap();
    assert!(snapshot.files().contains_key("guides/git.md"));
    assert!(
        !snapshot.files().keys().any(|path| path.starts_with("sub/")),
        "{:?}",
        snapshot.files().keys()
    );
    assert_eq!(commit.len(), 40);
    let left = std::fs::read_dir(store.scratch()).unwrap().count();
    assert_eq!(left, 0, "the clone is removed");
}

#[test]
fn a_fetch_refuses_a_file_over_the_size_limit_and_too_many_files() {
    let data = tempfile::tempdir().unwrap();
    let store = PackStore::new(data.path());
    let big = "x".repeat(MAX_FILE_BYTES as usize + 1);
    let repo = repository(&[("big.md", &big)]);
    let refused = fetch(&store, &source_at(repo.path())).unwrap_err();
    assert!(
        refused.to_string().contains("a file over 2 MiB"),
        "{refused}"
    );

    let names: Vec<String> = (0..=MAX_FILES).map(|n| format!("f/{n}.md")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "x")).collect();
    let repo = repository(&files);
    let refused = fetch(&store, &source_at(repo.path())).unwrap_err();
    assert!(
        refused.to_string().contains("more than 2000 files"),
        "{refused}"
    );
}

#[test]
fn a_fetch_refuses_the_ext_transport() {
    let data = tempfile::tempdir().unwrap();
    let source = Source {
        url: "ext::false".into(),
        revision: None,
    };
    let refused = fetch(&PackStore::new(data.path()), &source).unwrap_err();
    assert!(
        refused.to_string().contains("'ext' not allowed"),
        "{refused}"
    );
}
