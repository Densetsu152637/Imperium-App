use super::*;

fn pack_dir() -> tempfile::TempDir {
    pack::tests::sample_pack()
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "Use pnpm.\n").unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    std::fs::write(
            dir.path().join("docs/ci.md"),
            "# CI\n\n## Runtime packs\n\nBuilt by `scripts/ci/build-llama-runtime.sh` for each backend.\n\n## Releases\n\nTagged from main.\n",
        )
        .unwrap();
    dir
}

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn pack_only_uses_the_selected_pack_and_never_reads_project_references() {
    let project = project();
    let root = project.path().join("selected");
    write(
        &root,
        "imperium-workflow.toml",
        "name = 'selected'\nskills_prefix = 'selected'\n",
    );
    write(
        &root,
        "AGENTS.md",
        "# Selected\n@guide.md\n@../ambient.md\n",
    );
    write(&root, "guide.md", "# Selected guide\n");
    write(&root, "skills/demo/SKILL.md", "# Selected skill\n");
    write(project.path(), "ambient.md", "# Ambient content\n");
    write(
        project.path(),
        ".imperium/policy/extra.md",
        "# Extra policy\n",
    );

    let pack = Pack::load_local_checked(&root).unwrap();
    assert!(!pack.trusted);
    let index =
        ContextIndex::pack_only(project.path(), pack.trusted()).with_skills(Arc::new(|_, _| {
            panic!("isolated skill used an external loader")
        }));
    assert_eq!(index.project_dir(), project.path());
    assert_eq!(index.packs().len(), 1);
    assert!(!index.packs()[0].trusted);
    let manifest = index.resolve("root", "runtime packs");
    assert!(manifest.documentation.is_empty());
    assert_eq!(
        manifest.required().collect::<Vec<_>>(),
        ["selected:AGENTS.md"]
    );
    for reference in ["project:AGENTS.md", "project:ambient.md", "other:AGENTS.md"] {
        assert!(matches!(
            index.load(reference),
            Err(LoadError::UnknownPack(_))
        ));
    }
    assert!(matches!(
        index.load("selected:../ambient.md"),
        Err(LoadError::Outside(_))
    ));
    let entry = index.load("selected:AGENTS.md").unwrap();
    assert!(entry.contains("Selected guide"));
    assert!(!entry.contains("Ambient content"));
    assert!(
        index
            .load("skill:selected:demo")
            .unwrap()
            .contains("Selected skill")
    );
}

#[test]
fn checked_pack_rejects_an_escaping_entry_and_an_unreadable_manifest() {
    let project = project();
    let root = project.path().join("selected");
    write(&root, "AGENTS.md", "# Local entry\n");
    write(project.path(), "outside.md", "# Outside entry\n");
    write(&root, "imperium-workflow.toml", "entry = '../outside.md'\n");
    // A manifest path must exist in the pack it names, so a file outside it is refused by
    // both loaders, not only the checked one.
    for loaded in [Pack::load_local_checked(&root), Pack::load(&root)] {
        assert!(matches!(
            loaded,
            Err(PackError::MissingPaths { paths, .. }) if paths == ["../outside.md"]
        ));
    }

    std::fs::write(root.join("imperium-workflow.toml"), [0xff]).unwrap();
    assert!(matches!(
        Pack::load_local_checked(&root),
        Err(PackError::Manifest(..))
    ));
    assert_eq!(Pack::load(&root).unwrap().entry, "AGENTS.md");

    write(&root, "imperium-workflow.toml", "entry =");
    assert!(matches!(
        Pack::load_local_checked(&root),
        Err(PackError::Manifest(..))
    ));
}

#[cfg(unix)]
#[test]
fn checked_pack_excludes_linked_content_and_rejects_linked_agents() {
    use std::os::unix::fs::symlink;

    let project = project();
    let root = project.path().join("selected");
    write(
        &root,
        "AGENTS.md",
        "# Local entry\n- [External guide](guide.md)\n",
    );
    write(&root, "skills/local/SKILL.md", "# Local skill\n");
    write(project.path(), "outside.md", "# Outside guide\n");
    write(
        project.path(),
        "outside-skills/SKILL.md",
        "# Outside skill\n",
    );
    symlink(project.path().join("outside.md"), root.join("guide.md")).unwrap();
    symlink(
        project.path().join("outside-skills"),
        root.join("skills/outside"),
    )
    .unwrap();
    symlink(
        project.path().join("outside.md"),
        root.join("skills/local/extra.md"),
    )
    .unwrap();

    let pack = Pack::load_local_checked(&root).unwrap();
    assert!(pack.candidates.is_empty());
    assert_eq!(pack.skills.len(), 1);
    assert!(pack.skills[0].files.is_empty());

    let index = ContextIndex::pack_only(project.path(), pack);
    assert!(matches!(
        index.load("selected:guide.md"),
        Err(LoadError::Outside(_))
    ));
    assert!(matches!(
        index.load("skill:local/extra.md"),
        Err(LoadError::Outside(_))
    ));

    symlink(project.path(), root.join("agents")).unwrap();
    assert!(matches!(
        Pack::load_local_checked(&root),
        Err(PackError::Manifest(..))
    ));
    std::fs::remove_file(root.join("agents")).unwrap();
    std::fs::create_dir(root.join("agents")).unwrap();
    symlink(
        project.path().join("outside.md"),
        root.join("agents/linked.md"),
    )
    .unwrap();
    assert!(matches!(
        Pack::load_local_checked(&root),
        Err(PackError::Manifest(..))
    ));
}

#[test]
fn pack_entry_files_load_with_their_imports() {
    let pack = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "shared.md", "Shared outside the pack.\n");
    let shared = imports::display_path(&outside.path().join("shared.md"));
    write(
        pack.path(),
        "AGENTS.md",
        "Entry.\n@guides/style.md\n@guides/loop-a.md\n",
    );
    write(
        pack.path(),
        "CLAUDE.md",
        &format!("@AGENTS.md\nClaude only.\n@{shared}\n"),
    );
    write(pack.path(), "guides/style.md", "Style.\n");
    write(pack.path(), "guides/loop-a.md", "A.\n@loop-b.md\n");
    write(pack.path(), "guides/loop-b.md", "B.\n@loop-a.md\n");
    let project = project();
    let load = |trusted: bool| {
        let mut pack = Pack::load(pack.path()).unwrap();
        pack.trusted = trusted;
        let index = ContextIndex::new(vec![pack], project.path());
        let name = index.packs()[0].name.clone();
        let refs: Vec<String> = index
            .resolve("leaf", "anything")
            .items
            .into_iter()
            .map(|item| item.reference)
            .collect();
        assert_eq!(
            refs[1..3],
            [format!("{name}:AGENTS.md"), format!("{name}:CLAUDE.md")]
        );
        (
            index.load(&format!("{name}:AGENTS.md")).unwrap(),
            index.load(&format!("{name}:CLAUDE.md")).unwrap(),
        )
    };

    let (entry, claude) = load(false);
    assert!(entry.contains("Style.") && entry.contains("B."));
    assert_eq!(entry.matches("A.\n").count(), 1);
    assert!(entry.contains("not imported") && entry.contains("cycle"));
    // CLAUDE.md imports the entry, which was served already: not repeated.
    assert!(claude.contains("Claude only.") && !claude.contains("Entry."));
    // An import outside the pack is refused for a pack that is not trusted...
    assert!(!claude.contains("Shared outside") && claude.contains("outside the allowed"));
    // ...and followed for one the user configured.
    let (_, claude) = load(true);
    assert!(claude.contains("Shared outside the pack."));
}

#[test]
fn symlinks_leading_outside_are_refused_for_untrusted_sources() {
    let pack = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.md", "secret\n");
    write(pack.path(), "AGENTS.md", "Entry.\n");
    let linked = imports::tests::try_symlink(
        &outside.path().join("secret.md"),
        &pack.path().join("CLAUDE.md"),
    ) && imports::tests::try_symlink(
        &outside.path().join("secret.md"),
        &pack.path().join("notes.md"),
    );
    if !linked {
        return;
    }
    let project = project();
    let load = |trusted: bool, path: &str| {
        let mut pack = Pack::load(pack.path()).unwrap();
        pack.trusted = trusted;
        let index = ContextIndex::new(vec![pack], project.path());
        let name = index.packs()[0].name.clone();
        index.load(&format!("{name}:{path}"))
    };
    assert!(load(false, "CLAUDE.md").is_err());
    assert!(matches!(
        load(false, "notes.md"),
        Err(LoadError::Outside(_))
    ));
    assert!(load(true, "CLAUDE.md").unwrap().contains("secret"));
    assert!(load(true, "notes.md").unwrap().contains("secret"));
}

#[test]
fn a_pack_import_chain_stops_at_the_depth_cap() {
    let pack = tempfile::tempdir().unwrap();
    write(pack.path(), "AGENTS.md", "Entry.\n@d1.md\n");
    for level in 1..=8 {
        write(
            pack.path(),
            &format!("d{level}.md"),
            &format!("Depth {level}.\n@d{}.md\n", level + 1),
        );
    }
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let name = index.packs()[0].name.clone();
    let text = index.load(&format!("{name}:AGENTS.md")).unwrap();
    assert!(text.contains("Depth 5.") && !text.contains("Depth 6."));
    assert!(text.contains("imports nest at most 5 levels"));
}

#[test]
fn manifests_follow_role_and_task() {
    let pack = pack_dir();
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let name = &index.packs()[0].name;

    let leaf = index.resolve("leaf", "Debug why the parser crashes on empty input");
    let refs: Vec<_> = leaf.items.iter().map(|i| i.reference.clone()).collect();
    assert_eq!(
        refs,
        [
            "project:AGENTS.md".to_string(),
            format!("{name}:AGENTS.md"),
            format!("{name}:workflows/AGENTS.leaf.md"),
            format!("{name}:workflows/AGENTS.debugging.md"),
        ]
    );
    // The entry and role files are required; the debugging file shares one word with the
    // task ("debug"), so it is only suggested.
    assert!(leaf.items.iter().all(|item| item.tokens > 0));
    assert!(
        leaf.items
            .iter()
            .filter(|item| item.required)
            .all(|item| !item.reason.starts_with("matches:"))
    );
    assert!(leaf.items.last().is_some_and(|item| !item.required));
    // Same role and task, same manifest; a different role gets its own role file.
    assert_eq!(
        index.resolve("leaf", "Debug why the parser crashes on empty input"),
        leaf
    );
    let root = index.resolve("root", "push the branch");
    assert!(root.required().any(|r| r.ends_with("AGENTS.root.md")));
    // One shared word ("push"): offered, not required.
    assert!(
        root.items
            .iter()
            .any(|item| item.reference.ends_with("git-publication.md"))
    );
    assert!(!root.required().any(|r| r.ends_with("AGENTS.leaf.md")));
    assert!(root.render().contains("context_load"));
}

#[test]
fn a_file_the_index_names_but_the_pack_lost_is_skipped_with_a_notice() {
    let pack = pack_dir();
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let name = index.packs()[0].name.clone();
    // The pack changed under the loaded index: the guide is gone.
    std::fs::remove_file(pack.path().join("guides/git-publication.md")).unwrap();
    let manifest = index.resolve("root", "push the branch");
    assert!(
        !manifest
            .required()
            .any(|r| r.ends_with("git-publication.md"))
    );
    assert_eq!(
        manifest.skipped,
        [format!("{name}:guides/git-publication.md")]
    );
    assert!(manifest.render().contains("Skipped"));
    assert!(manifest.render().contains("git-publication.md"));
    // What is left still loads.
    assert!(manifest.required().all(|r| index.load(r).is_ok()));
}

#[test]
fn required_context_is_cut_to_the_budget_and_the_rest_is_suggested() {
    let pack = pack_dir();
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let full = index.resolve("root", "push the branch");
    let required: Vec<&Item> = full.items.iter().filter(|item| item.required).collect();
    let total: u32 = required.iter().map(|item| item.tokens).sum();
    assert!(required.len() > 2);

    // A budget that holds everything changes nothing.
    let mut roomy = full.clone();
    roomy.fit(total);
    assert_eq!(roomy, full);

    // A budget for the first two items keeps them required, in listed order, and offers the
    // rest as suggestions that are still listed with their sizes.
    let two = required[0].tokens + required[1].tokens;
    let mut small = full.clone();
    small.fit(two);
    assert_eq!(small.required().count(), 2);
    assert_eq!(small.items.len(), full.items.len());
    assert!(
        small
            .required()
            .eq(required[..2].iter().map(|item| item.reference.as_str()))
    );
    assert_eq!(small.demoted.len(), required.len() - 2);
    assert!(small.render().contains("would not fit"));

    // Nothing fits: nothing is required, so no call waits on context.
    let mut none = full.clone();
    none.fit(0);
    assert_eq!(none.required().count(), 0);
}

#[test]
fn documentation_pointers_match_paths_and_words() {
    let pack = pack_dir();
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let manifest = index.resolve("leaf", "Edit scripts/ci/build-llama-runtime.sh to add ROCm");
    assert_eq!(
        manifest.documentation[0].reference,
        "project:docs/ci.md#runtime-packs"
    );
    assert!(
        manifest.documentation[0]
            .reason
            .contains("build-llama-runtime.sh")
    );
    assert!(
        index
            .resolve("leaf", "how are releases tagged from main")
            .documentation
            .iter()
            .any(|p| p.reference == "project:docs/ci.md#releases")
    );
}

/// An index over the Doctrine-shaped fixture, with a skill loader standing in for the
/// session's: it reads `skills/<name>/` and, like the extension loader, expands
/// `${CLAUDE_PLUGIN_ROOT}` to the pack folder when `expand` is set.
fn doctrine_index(project: &Path, loader: Option<bool>) -> ContextIndex {
    let root = pack::tests::doctrine_fixture();
    let index = ContextIndex::new(vec![Pack::load(&root).unwrap()], project);
    let Some(expand) = loader else {
        return index;
    };
    index.with_skills(Arc::new(
        move |name: &str, file: Option<&str>| -> Result<String, String> {
            let bare = name
                .strip_prefix("doctrine:")
                .ok_or("not a doctrine skill")?;
            let dir = root.join("skills").join(bare);
            let text = std::fs::read_to_string(dir.join(file.unwrap_or("SKILL.md")))
                .map_err(|error| error.to_string())?;
            let (_, body) = imperium_api::markdown::front_matter(&text);
            let body = format!("# Skill: {name}\n\n{body}");
            Ok(if expand {
                body.replace("${CLAUDE_PLUGIN_ROOT}", &root.display().to_string())
            } else {
                body
            })
        },
    ))
}

/// Every reference the manifest offers, required or suggested.
fn references(manifest: &LoadManifest) -> Vec<&str> {
    manifest
        .items
        .iter()
        .map(|item| item.reference.as_str())
        .collect()
}

#[test]
fn a_leaf_debugging_a_failing_test_is_given_the_debugging_skill() {
    let project = project();
    let index = doctrine_index(project.path(), None);
    let manifest = index.resolve("leaf", "debug a failing test");
    let refs = references(&manifest);
    assert!(refs.contains(&"skill:doctrine:debugging"), "{refs:?}");
    assert!(
        refs.contains(&"doctrine:workflows/AGENTS.leaf.md"),
        "{refs:?}"
    );
    assert!(
        !refs.iter().any(|r| r.contains("AGENTS.root.md")),
        "{refs:?}"
    );
    let item = manifest
        .items
        .iter()
        .find(|item| item.reference == "skill:doctrine:debugging")
        .unwrap();
    assert!(!item.required && item.tokens > 0);
    assert!(item.reason.contains("Incorrect behavior or incidents"));
    assert!(
        manifest
            .render()
            .contains("- skill:doctrine:debugging (suggested: ")
    );
    // Deterministic.
    assert_eq!(index.resolve("leaf", "debug a failing test"), manifest);
}

/// A task that names an index row outright (two of its words) makes the file required,
/// so "load the matching owner before editing" holds; a row that shares one word with the
/// task is only suggested, so a common word does not make an agent load twenty files.
#[test]
fn an_index_row_the_task_names_is_required_and_one_shared_word_only_suggests() {
    let pack = pack_dir();
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let debugging = |task: &str| {
        index
            .resolve("leaf", task)
            .items
            .into_iter()
            .find(|item| item.reference.ends_with("AGENTS.debugging.md"))
            .unwrap()
    };
    let named = debugging("Investigate incorrect behavior in the parser");
    assert!(named.required, "{named:?}");
    let loose = debugging("Debug why the parser crashes on empty input");
    assert!(!loose.required, "{loose:?}");
    assert!(loose.reason.starts_with("matches:"));
}

#[test]
fn a_task_of_common_words_still_offers_matches_as_suggestions() {
    let project = project();
    let index = doctrine_index(project.path(), None);
    let task = "Fix the desktop bug where the composer's Send button stays enabled while disconnected; add a test and check the data";
    let manifest = index.resolve("leaf", task);
    assert!(manifest.required().any(|r| r == "project:AGENTS.md"));
    assert!(
        manifest
            .items
            .iter()
            .any(|item| !item.required && item.reason.starts_with("matches:"))
    );
}

#[test]
fn what_only_the_root_index_offers_reaches_only_the_root() {
    let project = project();
    let index = doctrine_index(project.path(), None);
    let task = "push the branch, set the agent pool cap and write a checkpoint";
    for role in ["leaf", "critic"] {
        let refs: Vec<String> = references(&index.resolve(role, task))
            .into_iter()
            .map(str::to_string)
            .collect();
        assert!(
            !refs.iter().any(|r| r.contains("git-publication")
                || r.contains("root-dispatch")
                || r.contains("context-recovery")),
            "{role}: {refs:?}"
        );
    }
    let root = index.resolve("root", task);
    let refs = references(&root);
    assert!(refs.contains(&"skill:doctrine:git-publication"), "{refs:?}");
    assert!(
        refs.contains(&"doctrine:workflows/root-dispatch.md#agent-pool"),
        "{refs:?}"
    );
    assert!(refs.contains(&"skill:doctrine:recovery#context-recovery"));
    assert!(refs.contains(&"doctrine:workflows/AGENTS.root.md"));
}

#[test]
fn root_only_references_are_refused_to_a_leaf_and_a_profile_role() {
    let project = project();
    let index = doctrine_index(project.path(), Some(true));
    let refused = [
        "doctrine:workflows/root-dispatch.md#agent-pool",
        "doctrine:workflows/root-dispatch.md",
        "doctrine:workflows/AGENTS.root.md",
        "doctrine:workflows/AGENTS.root.md#owner-index",
        "skill:doctrine:recovery",
        "skill:doctrine:recovery#context-recovery",
        "skill:doctrine:git-publication",
        "skill:doctrine:implementation-planning#pickup",
        "skill:doctrine:research/dispatch.md",
        "skill:doctrine:security-assessment#specialized-capability-ceiling",
        // Other spellings of what only the root's index lists: a section of it, the
        // skill's file named after it, the file by its path in the pack, a doubled slash.
        "skill:doctrine:git-publication#root-session-end-push",
        "skill:doctrine:git-publication/SKILL.md",
        "doctrine:skills/git-publication/SKILL.md",
        "skill:doctrine:research/dispatch.md#specialized-capability-ceiling",
        "doctrine:skills/research/dispatch.md",
        "doctrine:workflows//root-dispatch.md",
    ];
    // Spellings in another case or with backslashes, which a filesystem that ignores case
    // (or Windows) reads as the same file.
    let respelled = [
        "skill:doctrine:Git-Publication",
        "skill:doctrine:git-publication/skill.md",
        "doctrine:Skills/Git-Publication/SKILL.md",
        "doctrine:workflows/Root-Dispatch.md",
        r"doctrine:workflows\root-dispatch.md",
    ];
    for role in ["leaf", "critic"] {
        for reference in refused.into_iter().chain(respelled) {
            let error = index.load_as(role, reference).unwrap_err();
            assert!(
                matches!(error, LoadError::RootOnly(..)),
                "{role} {reference}: {error}"
            );
            assert!(error.to_string().contains("root agent only"));
        }
        // What the leaf index offers is served, even a section of a root skill.
        let stalls = index
            .load_as(role, "skill:doctrine:recovery#stalls-and-recovery")
            .unwrap();
        assert!(
            stalls.contains("A child reports missing inputs"),
            "{stalls}"
        );
        // A whole skill is served without its root-only section.
        let security = index
            .load_as(role, "skill:doctrine:security-assessment")
            .unwrap();
        assert!(security.contains("trust boundaries"), "{security}");
        assert!(!security.contains("Bounded difficult threat modeling"));
        assert!(security.contains("is for the root agent only and is left out"));
        assert!(
            index
                .load_as(role, "doctrine:workflows/AGENTS.leaf.md")
                .is_ok()
        );
        // A shared skill is still served by its file name.
        assert!(
            index
                .load_as(role, "skill:doctrine:debugging/SKILL.md")
                .is_ok()
        );
    }
    // The root is refused nothing and served everything.
    for reference in refused {
        assert!(index.load_as("root", reference).is_ok(), "{reference}");
    }
    let security = index.load("skill:doctrine:security-assessment").unwrap();
    assert!(security.contains("Bounded difficult threat modeling"));
}

#[test]
fn imports_of_the_entry_files_withhold_what_is_for_the_root() {
    let pack = tempfile::tempdir().unwrap();
    write(
        pack.path(),
        "AGENTS.md",
        "# Pack\n\n- Root: [root workflow](workflows/AGENTS.root.md)\n- Leaf: [leaf entrance](workflows/AGENTS.leaf.md)\n\n@workflows/AGENTS.root.md\n@guides/mixed.md\n",
    );
    write(
        pack.path(),
        "CLAUDE.md",
        "@workflows/AGENTS.root.md\nClaude only.\n",
    );
    write(
        pack.path(),
        "workflows/AGENTS.root.md",
        "# Root\n\nRole: root.\n\nRoot secret.\n",
    );
    write(
        pack.path(),
        "workflows/AGENTS.leaf.md",
        "# Leaf\n\nRole: leaf.\n",
    );
    write(
        pack.path(),
        "guides/mixed.md",
        "# Mixed\n\nShared part.\n\n## Ceiling\n\nRoot only.\n\nCeiling secret.\n",
    );
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let name = index.packs()[0].name.clone();
    for role in ["leaf", "critic"] {
        let entry = index.load_as(role, &format!("{name}:AGENTS.md")).unwrap();
        assert!(entry.contains("Shared part."), "{entry}");
        assert!(!entry.contains("Root secret.") && !entry.contains("Ceiling secret."));
        assert!(entry.contains("for the root agent only"), "{entry}");
        let claude = index.load_as(role, &format!("{name}:CLAUDE.md")).unwrap();
        assert!(claude.contains("Claude only.") && !claude.contains("Root secret."));
    }
    let entry = index.load(&format!("{name}:AGENTS.md")).unwrap();
    assert!(entry.contains("Root secret.") && entry.contains("Ceiling secret."));
}

#[test]
fn pack_skills_and_files_are_recognised_however_they_are_reached() {
    let project = project();
    let index = doctrine_index(project.path(), Some(true));
    let root = pack::tests::doctrine_fixture();
    // A plugin skill is the pack's when its folder or its namespaced name is.
    assert_eq!(
        index
            .pack_skill("other:name", &root.join("skills/debugging"))
            .as_deref(),
        Some("skill:doctrine:debugging")
    );
    assert_eq!(
        index
            .pack_skill("doctrine:git-publication", Path::new("elsewhere"))
            .as_deref(),
        Some("skill:doctrine:git-publication")
    );
    assert_eq!(index.pack_skill("pdf", Path::new("elsewhere")), None);
    // Served through the pack, the plugin's copy keeps the root's parts from a subagent.
    assert!(matches!(
        index.load_as("leaf", "skill:doctrine:git-publication"),
        Err(LoadError::RootOnly(..))
    ));
    // A file tool reads for a subagent only the pack files it would be served whole.
    for file in [
        "workflows/root-dispatch.md",
        "workflows/AGENTS.root.md",
        "skills/git-publication/SKILL.md",
        "skills/research/dispatch.md",
        "skills/security-assessment/SKILL.md",
    ] {
        let why = index.withheld_file("leaf", &root.join(file));
        assert!(
            why.as_deref()
                .is_some_and(|why| why.contains("context_load")),
            "{file}: {why:?}"
        );
        assert_eq!(index.withheld_file("root", &root.join(file)), None);
    }
    for file in ["skills/debugging/SKILL.md", "workflows/AGENTS.leaf.md"] {
        assert_eq!(
            index.withheld_file("leaf", &root.join(file)),
            None,
            "{file}"
        );
    }
    assert_eq!(
        index.withheld_file("leaf", &project.path().join("AGENTS.md")),
        None
    );
}

#[test]
fn a_section_only_the_root_index_lists_is_left_out_of_the_whole_file() {
    let project = project();
    let index = doctrine_index(project.path(), Some(true));
    let root = pack::tests::doctrine_fixture();
    for role in ["leaf", "critic"] {
        // The section itself is refused...
        assert!(matches!(
            index.load_as(role, "doctrine:learning/failure-catalog.md#index"),
            Err(LoadError::RootOnly(..))
        ));
        // ...and the whole file is served without it.
        let whole = index
            .load_as(role, "doctrine:learning/failure-catalog.md")
            .unwrap();
        assert!(whole.contains("Retry a flaky check"), "{whole}");
        assert!(!whole.contains("Root triages candidate lessons"), "{whole}");
        assert!(
            whole.contains("\"Index\" is for the root agent only"),
            "{whole}"
        );
        // A file tool does not read it past context_load either.
        let why = index
            .withheld_file(role, &root.join("learning/failure-catalog.md"))
            .unwrap();
        assert!(
            why.contains("doctrine:learning/failure-catalog.md"),
            "{why}"
        );
    }
    let whole = index.load("doctrine:learning/failure-catalog.md").unwrap();
    assert!(whole.contains("Root triages candidate lessons"));
    assert_eq!(
        index.withheld_file("root", &root.join("learning/failure-catalog.md")),
        None
    );
}

#[test]
fn stubs_are_served_as_their_skill_or_its_section() {
    let project = project();
    let index = doctrine_index(project.path(), Some(true));
    let section = index
        .load_as(
            "leaf",
            "doctrine:guides/validation.md#shared-hardware-tests",
        )
        .unwrap();
    assert!(
        section.starts_with("## Shared hardware tests") && section.contains("Lock shared hardware"),
        "{section}"
    );
    assert!(!section.contains("CI-first"), "{section}");
    // The rest of a partly stubbed file is served as written.
    let rules = index
        .load_as(
            "leaf",
            "doctrine:guides/validation.md#shared-validation-rules",
        )
        .unwrap();
    assert!(rules.contains("Distinguish passed, failed, and unrun checks."));
    // A whole-file stub is the whole skill, its plugin-root links made pack references.
    let whole = index
        .load_as("leaf", "doctrine:workflows/AGENTS.debugging.md")
        .unwrap();
    assert!(whole.contains("Reproduce the failure"), "{whole}");
    assert!(whole.contains("(doctrine:guides/validation.md)"), "{whole}");
    assert!(!whole.contains("CLAUDE_PLUGIN_ROOT"));
    // Without a skill loader a skill cannot be served, and says why.
    let bare = doctrine_index(project.path(), None);
    assert!(matches!(
        bare.load("doctrine:workflows/AGENTS.debugging.md"),
        Err(LoadError::NoSkills(_))
    ));
    assert!(matches!(
        index.load("skill:doctrine:nope"),
        Err(LoadError::UnknownSkill(_))
    ));
    assert!(matches!(
        index.load("skill:doctrine:debugging/../SKILL.md"),
        Err(LoadError::Outside(_))
    ));
}

#[test]
fn served_links_skip_code_and_resume_after_the_matching_fence() {
    let pack = pack_dir();
    let project = project();
    let examples = concat!(
        "````markdown\n",
        "```\n",
        "[Short fence](../guides/git-usage.md)\n",
        "~~~~\n",
        "[Mismatched fence](../guides/git-usage.md)\n",
        "````\n",
    );
    let source = format!(
        "Use `[label]` then [Guide](../guides/git-usage.md) ![Logo](logo.png).\n\
         {examples}[After](../guides/git-usage.md)\n"
    );
    write(pack.path(), "workflows/example.md", &source);
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let name = &index.packs()[0].name;
    let served = index.load(&format!("{name}:workflows/example.md")).unwrap();
    assert_eq!(
        served,
        format!(
            "Use `[label]` then [Guide]({name}:guides/git-usage.md) ![Logo](logo.png).\n\
             {examples}[After]({name}:guides/git-usage.md)\n"
        )
    );
}

#[test]
fn served_scripts_are_not_rewritten_as_markdown() {
    let pack = pack_dir();
    let project = project();
    let script = "const x = rows[g](p, r)\nmine.push(gateRow[g](p, r, ctx))\n";
    write(pack.path(), "workflows/gates.js", script);
    write(pack.path(), "workflows/UPPER.MD", "[Guide](gates.js)\n");
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let name = &index.packs()[0].name;
    assert_eq!(
        index.load(&format!("{name}:workflows/gates.js")).unwrap(),
        script
    );
    assert_eq!(
        index.load(&format!("{name}:workflows/UPPER.MD")).unwrap(),
        format!("[Guide]({name}:workflows/gates.js)\n")
    );
}

#[test]
fn plugin_root_placeholders_become_pack_references() {
    let project = project();
    // A loader that leaves the placeholder as written.
    let index = doctrine_index(project.path(), Some(false));
    let stalls = index
        .load("skill:doctrine:recovery#stalls-and-recovery")
        .unwrap();
    assert!(
        stalls.contains("(doctrine:workflows/root-dispatch.md#agent-pool)"),
        "{stalls}"
    );
    assert!(!stalls.contains("${CLAUDE_PLUGIN_ROOT}"));
}

#[test]
fn an_adapter_pack_beside_the_doctrine_gives_every_role_its_role_file() {
    let project = project();
    let adapter = tempfile::tempdir().unwrap();
    write(
        adapter.path(),
        "imperium-workflow.toml",
        "iwc = \"1.1\"\nname = \"imperium-adapter\"\n[roles]\nroot = [\"roles/root.md\"]\nleaf = [\"roles/leaf.md\"]\n",
    );
    write(adapter.path(), "AGENTS.md", "# Imperium adapter\n");
    write(adapter.path(), "roles/root.md", "# Root in Imperium\n");
    write(adapter.path(), "roles/leaf.md", "# Leaf in Imperium\n");
    let packs = vec![
        Pack::load(&pack::tests::doctrine_fixture()).unwrap(),
        Pack::load(adapter.path()).unwrap(),
    ];
    let index = ContextIndex::new(packs, project.path());
    for (role, file) in [
        ("root", "imperium-adapter:roles/root.md"),
        ("leaf", "imperium-adapter:roles/leaf.md"),
        ("critic", "imperium-adapter:roles/leaf.md"),
    ] {
        let manifest = index.resolve(role, "debug a failing test");
        let refs = references(&manifest);
        assert!(refs.contains(&file), "{role}: {refs:?}");
        assert!(
            refs.contains(&"imperium-adapter:AGENTS.md"),
            "{role}: {refs:?}"
        );
        assert!(refs.contains(&"doctrine:AGENTS.md"), "{role}: {refs:?}");
    }
}

#[test]
fn references_load_files_and_sections_inside_their_folders() {
    let pack = pack_dir();
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let name = index.packs()[0].name.clone();
    let section = index
        .load(&format!(
            "{name}:guides/validation.md#shared-validation-rules"
        ))
        .unwrap();
    assert!(section.contains("Run the checks.") && !section.contains("## Other"));
    assert_eq!(index.load("project:AGENTS.md").unwrap(), "Use pnpm.\n");
    assert!(matches!(
        index.load("project:../secret"),
        Err(LoadError::Outside(_))
    ));
    assert!(matches!(
        index.load("nope:AGENTS.md"),
        Err(LoadError::UnknownPack(_))
    ));
    assert!(matches!(
        index.load("AGENTS.md"),
        Err(LoadError::BadReference(_))
    ));
    assert!(matches!(
        index.load("project:docs/ci.md#missing"),
        Err(LoadError::NoSection(..))
    ));
}

#[test]
fn links_use_the_source_file_for_entries_imports_skills_roles_and_agents() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (file, body) in [
        (
            "imperium-workflow.toml",
            "name = 'sample'\nskills_prefix = 'test'\n",
        ),
        (
            "AGENTS.md",
            "# Core\n@roles/import.md\n[Leaf](roles/AGENTS.leaf.md)\n",
        ),
        (
            "roles/import.md",
            "[Skill](../skills/first/SKILL.md#overview)\n[Rooted](${CLAUDE_PLUGIN_ROOT}/skills/first/notes/example.md)\n",
        ),
        ("roles/AGENTS.leaf.md", "[Core](../AGENTS.md)\n"),
        ("agents/critic.md", "[Guide](../roles/import.md)\n"),
        (
            "skills/first/SKILL.md",
            "---\nname: first\ndescription: First\n---\n# First\n\n## Overview\n\n[Here](#overview) [Other](../second/SKILL.md) [File](notes/example.md)\n\n[Outside](../../../outside.md)\n[Web](https://example.com)\n",
        ),
        (
            "skills/first/notes/example.md",
            "[Core](../../../AGENTS.md)\n",
        ),
        (
            "skills/second/SKILL.md",
            "---\nname: second\ndescription: Second\n---\n# Second\n",
        ),
    ] {
        write(root, file, body);
    }
    let loader_root = root.to_path_buf();
    let project = project();
    let index = ContextIndex::new(vec![Pack::load(root).unwrap()], project.path()).with_skills(
        Arc::new(move |name, file| {
            let name = name.strip_prefix("test:").unwrap();
            std::fs::read_to_string(
                loader_root
                    .join("skills")
                    .join(name)
                    .join(file.unwrap_or("SKILL.md")),
            )
            .map_err(|err| err.to_string())
        }),
    );
    let entry = index.load("sample:AGENTS.md").unwrap();
    assert!(entry.contains("(sample:roles/AGENTS.leaf.md)"), "{entry}");
    assert!(entry.contains("(skill:test:first#overview)"), "{entry}");
    assert!(
        entry.contains("[Rooted](skill:test:first/notes/example.md)"),
        "{entry}"
    );
    let leaf = index
        .load_as("leaf", "sample:roles/AGENTS.leaf.md")
        .unwrap();
    assert!(leaf.contains("(sample:AGENTS.md)"), "{leaf}");
    let skill = index.load_as("leaf", "skill:test:first#overview").unwrap();
    for target in [
        "(skill:test:first#overview)",
        "(skill:test:second)",
        "(skill:test:first/notes/example.md)",
        "(../../../outside.md) (outside workflow pack)",
        "(https://example.com)",
    ] {
        assert!(skill.contains(target), "{target}: {skill}");
    }
    let file = index.load("skill:test:first/notes/example.md").unwrap();
    assert!(file.contains("(sample:AGENTS.md)"), "{file}");
    let agent = index
        .serve_pack_agent(
            &root.join("agents/critic.md"),
            "[Guide](../roles/import.md)",
        )
        .unwrap();
    assert_eq!(agent, "[Guide](sample:roles/import.md)");
}

#[test]
fn an_explicit_host_entry_replaces_the_legacy_companion_and_precedes_role_files() {
    let project = project();
    let dir = pack_dir();
    let root = dir.path();
    write(root, "CLAUDE.md", "legacy instructions");
    write(root, "IMPERIUM.md", "@AGENTS.md\n@adapter.md\nhost");
    write(root, "adapter.md", "host adapter");
    for (hosts, expected) in [
        ("[hosts]\nimperium = 'IMPERIUM.md'\n", Some("IMPERIUM.md")),
        ("[hosts]\nclaude = 'CLAUDE.md'\n", None),
        ("[hosts]\n", None),
        ("", Some("CLAUDE.md")),
    ] {
        write(
            root,
            "imperium-workflow.toml",
            &format!("iwc = '1.2'\nname = 'hosted'\n{hosts}"),
        );
        let index = ContextIndex::new(vec![Pack::load(root).unwrap()], project.path());
        let mut manifest = index.resolve("leaf", "");
        let expected = expected.map(|file| format!("hosted:{file}"));
        let refs: Vec<_> = manifest.required().collect();
        let mut pack_refs = refs
            .into_iter()
            .filter(|reference| reference.starts_with("hosted:"));
        assert_eq!(pack_refs.next(), Some("hosted:AGENTS.md"));
        if let Some(host) = expected.as_deref() {
            assert_eq!(pack_refs.next(), Some(host));
        }
        assert_eq!(pack_refs.next(), Some("hosted:workflows/AGENTS.leaf.md"));
        assert_eq!(pack_refs.next(), None);
        if expected.as_deref() == Some("hosted:IMPERIUM.md") {
            let text = index.load_as("leaf", "hosted:IMPERIUM.md").unwrap();
            assert!(text.contains("host adapter"), "{text}");
            assert!(!text.contains("# Agent instructions"), "{text}");
            let floor = manifest
                .items
                .iter()
                .take_while(|item| item.reference != "hosted:workflows/AGENTS.leaf.md")
                .map(|item| item.tokens)
                .sum();
            manifest.fit(floor);
            assert!(
                manifest
                    .required()
                    .any(|reference| reference == "hosted:IMPERIUM.md")
            );
            assert_eq!(manifest.demoted, ["hosted:workflows/AGENTS.leaf.md"]);
        }
    }
}

#[test]
fn claude_lane_is_withheld_from_every_role_and_import_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let project = project();
    let mixed = "# Mixed\n\n## Shared\nvisible rules\n\n## Hidden (Claude lane)\nhidden rules\n\n### Descendant\nhidden nested rules\n\n## Last\nstill visible\n";
    for (file, contents) in [
        (
            "imperium-workflow.toml",
            "iwc = '1.2'\nname = 'sample'\nskills_prefix = 'test'\n[hosts]\nimperium = 'IMPERIUM.md'\nclaude-code = 'CLAUDE.md'\n",
        ),
        (
            "AGENTS.md",
            "# Core\n\n- [Claude-only trigger](CLAUDE.md)\n- [Secret nested trigger](mixed.md#descendant)\n- [Shared trigger](mixed.md#shared)\n- [Skill trigger](skills/demo/SKILL.md)\n- [Hidden skill](skills/private/SKILL.md)\n",
        ),
        (
            "IMPERIUM.md",
            "# Host\n@CLAUDE.md\n@mixed.md\n\
             [Shared guide](${CLAUDE_PLUGIN_ROOT}/skills/demo/SKILL.md#shared)\n\
             [Hidden guide](${CLAUDE_PLUGIN_ROOT}/skills/demo/SKILL.md#descendant)\n",
        ),
        ("CLAUDE.md", "# Claude\n\nhidden host rules\n"),
        ("mixed.md", mixed),
        ("agents/demo.md", mixed),
        (
            "agents/private.md",
            "# Private\n\nLane: claude\n\nhidden agent rules",
        ),
        ("skills/demo/SKILL.md", mixed),
        (
            "skills/private/SKILL.md",
            "---\nname: private\ndescription: Private\nlane: claude\n---\nhidden skill rules",
        ),
    ] {
        write(root, file, contents);
    }
    let original = std::fs::canonicalize(root.join("CLAUDE.md")).unwrap();
    write(
        project.path(),
        "CLAUDE.md",
        &format!(
            "# Project\n\nproject rules\n@{}\n",
            slashed_absolute(&original)
        ),
    );
    let loader_root = root.to_path_buf();
    let index = ContextIndex::new(vec![Pack::load(root).unwrap()], project.path()).with_skills(
        Arc::new(move |name, file| {
            let name = name.strip_prefix("test:").unwrap();
            std::fs::read_to_string(
                loader_root
                    .join("skills")
                    .join(name)
                    .join(file.unwrap_or("SKILL.md")),
            )
            .map_err(|err| err.to_string())
        }),
    );
    for role in ["root", "leaf", "critic"] {
        let manifest = index.resolve(role, "Claude-only secret nested shared skill trigger");
        let refs = references(&manifest);
        assert!(refs.contains(&"sample:IMPERIUM.md"), "{role}: {refs:?}");
        assert!(refs.contains(&"project:CLAUDE.md"), "{role}: {refs:?}");
        assert!(refs.contains(&"sample:mixed.md#shared"), "{role}: {refs:?}");
        assert!(refs.contains(&"skill:test:demo"), "{role}: {refs:?}");
        let host = index.load_as(role, "sample:IMPERIUM.md").unwrap();
        assert!(
            host.contains("[Shared guide](skill:test:demo#shared)"),
            "{host}"
        );
        assert!(
            host.contains("[Hidden guide](skill:test:demo#descendant)"),
            "{host}"
        );
        let shared = index.load_as(role, "skill:test:demo#shared").unwrap();
        assert!(shared.contains("visible rules"), "{role}: {shared}");
        for reference in [
            "sample:CLAUDE.md",
            "sample:mixed.md#descendant",
            "skill:test:private",
        ] {
            assert!(!refs.contains(&reference), "{role}: {refs:?}");
            assert!(!manifest.skipped.iter().any(|item| item == reference));
            assert!(
                matches!(
                    index.load_as(role, reference),
                    Err(LoadError::ClaudeOnly(_))
                ),
                "{role}: {reference}"
            );
        }
        assert!(matches!(
            index.load_as(role, "skill:test:demo#descendant"),
            Err(LoadError::ClaudeOnly(_))
        ));
        for file in [
            "CLAUDE.md",
            "mixed.md",
            "skills/demo/SKILL.md",
            "agents/demo.md",
        ] {
            let why = index.withheld_file(role, &root.join(file)).unwrap();
            assert!(why.contains("Claude lane"), "{role}: {why}");
        }
        for reference in [
            "sample:IMPERIUM.md",
            "sample:mixed.md",
            "skill:test:demo",
            "project:CLAUDE.md",
        ] {
            let served = index.load_as(role, reference).unwrap();
            assert!(
                !served.contains("hidden host rules") && !served.contains("hidden nested rules"),
                "{role}: {served}"
            );
            assert!(served.contains("Claude lane"), "{role}: {served}");
        }
    }
    let body = index
        .serve_pack_agent(&root.join("agents/demo.md"), mixed)
        .unwrap();
    assert!(body.contains("visible rules"));
    assert!(!body.contains("hidden nested rules"));
    let file = root.join("agents/private.md");
    assert!(
        index
            .serve_pack_agent(&file, &std::fs::read_to_string(&file).unwrap())
            .is_err()
    );
}

#[test]
fn lane_classification_follows_registered_files_through_project_references() {
    let project = project();
    let root = project.path().join("registered");
    let mixed = "# Mixed\n\n## Shared\nvisible rules\n\n## Hidden (Claude lane)\nhidden rules\n\n### Descendant\nhidden nested rules\n";
    let claude = "# Private\n\nLane: claude\n\n## Details\nhidden file rules\n";
    for (file, contents) in [
        (
            "imperium-workflow.toml",
            "iwc = '1.2'\nname = 'sample'\n[hosts]\nimperium = 'IMPERIUM.md'\nclaude-code = 'CLAUDE.md'\n",
        ),
        ("AGENTS.md", "# Core\n"),
        ("IMPERIUM.md", "# Host\n@mixed.md\n"),
        ("CLAUDE.md", "# Claude\n\n## Details\nhidden host rules\n"),
        ("mixed.md", mixed),
        ("private.md", claude),
        ("agents/profile.md", claude),
    ] {
        write(&root, file, contents);
    }
    write(project.path(), "ordinary.md", mixed);
    write(project.path(), "private.md", claude);

    let index = ContextIndex::new(vec![Pack::load(&root).unwrap()], project.path());
    for role in ["root", "leaf", "critic"] {
        for prefix in ["sample:", "project:registered/"] {
            for path in [
                "CLAUDE.md",
                "CLAUDE.md#details",
                "private.md",
                "private.md#details",
                "agents/profile.md",
                "agents/profile.md#details",
                "mixed.md#descendant",
            ] {
                let reference = format!("{prefix}{path}");
                assert!(
                    matches!(
                        index.load_as(role, &reference),
                        Err(LoadError::ClaudeOnly(_))
                    ),
                    "{role}: {reference}"
                );
            }
            for path in ["mixed.md", "mixed.md#shared", "IMPERIUM.md"] {
                let served = index.load_as(role, &format!("{prefix}{path}")).unwrap();
                assert!(served.contains("visible rules"), "{role}: {served}");
                assert!(!served.contains("hidden rules"), "{role}: {served}");
                assert!(!served.contains("hidden nested rules"), "{role}: {served}");
            }
        }
        assert_eq!(index.load_as(role, "project:ordinary.md").unwrap(), mixed);
        assert_eq!(index.load_as(role, "project:private.md").unwrap(), claude);
        assert!(
            index
                .load_as(role, "project:ordinary.md#descendant")
                .unwrap()
                .contains("hidden nested rules")
        );
    }
}

#[test]
fn nested_pack_owns_its_files_through_every_reference() {
    let project = project();
    let outer = project.path().join("outer");
    let inner = outer.join("nested");
    write(&outer, "imperium-workflow.toml", "name = 'outer'\n");
    write(&outer, "AGENTS.md", "# Outer\n@nested/CLAUDE.md\n");
    write(&outer, "guide.md", "# Outer guide\n");
    write(
        &inner,
        "imperium-workflow.toml",
        "name = 'inner'\n[hosts]\nimperium = 'IMPERIUM.md'\nclaude-code = 'CLAUDE.md'\n",
    );
    write(&inner, "AGENTS.md", "# Inner\n");
    write(&inner, "IMPERIUM.md", "# Inner host\n@guide.md\n");
    write(
        &inner,
        "CLAUDE.md",
        "# Hidden host\n\n## Details\nsecret rules\n",
    );
    write(&inner, "guide.md", "# Inner guide\n");
    write(&inner, "private.md", "# Private\n\nRole: root\n");
    let definition = "[Guide](../guide.md)";
    let agent = inner.join("agents/profile.md");
    write(&inner, "agents/profile.md", definition);

    let outer = Pack::load(&outer).unwrap();
    let inner = Pack::load(&inner).unwrap();
    for packs in [
        vec![outer.clone(), inner.clone()],
        vec![inner.clone(), outer.clone()],
    ] {
        let index = ContextIndex::new(packs, project.path());
        assert_eq!(
            index.serve_pack_agent(&agent, definition).unwrap(),
            "[Guide](inner:guide.md)"
        );
        let withheld = index
            .serve_pack_agent(&inner.root.join("CLAUDE.md"), "# Hidden host")
            .unwrap_err();
        assert!(withheld.contains(lane::CLAUDE_ONLY), "{withheld}");
        let unowned = index.serve_pack_agent(&project.path().join("AGENTS.md"), definition);
        assert!(unowned.is_err());

        for role in ["root", "leaf", "critic"] {
            for prefix in ["inner:", "outer:nested/", "project:outer/nested/"] {
                for host in ["CLAUDE.md", "CLAUDE.md#details"] {
                    assert!(matches!(
                        index.load_as(role, &format!("{prefix}{host}")),
                        Err(LoadError::ClaudeOnly(_))
                    ));
                }
                let served = index
                    .load_as(role, &format!("{prefix}IMPERIUM.md"))
                    .unwrap();
                assert!(served.contains("Inner guide"), "{served}");
                let private = index.load_as(role, &format!("{prefix}private.md"));
                if role == "root" {
                    assert!(private.unwrap().contains("# Private"));
                } else {
                    assert!(matches!(private, Err(LoadError::RootOnly(..))));
                }
            }
            assert!(
                index
                    .load_as(role, "outer:guide.md")
                    .unwrap()
                    .contains("Outer guide")
            );
            let served = index.load_as(role, "outer:AGENTS.md").unwrap();
            assert!(!served.contains("secret rules"), "{served}");
            assert!(served.contains("Claude lane"), "{served}");
        }
    }

    let mut conflicting = inner.clone().trusted();
    conflicting.name = "conflicting".into();
    for packs in [
        vec![outer.clone(), inner.clone(), conflicting.clone()],
        vec![conflicting, inner, outer],
    ] {
        let index = ContextIndex::new(packs, project.path());
        let ambiguous = index.serve_pack_agent(&agent, definition).unwrap_err();
        assert!(
            ambiguous.contains("has ambiguous workflow pack ownership"),
            "{ambiguous}"
        );
        for reference in [
            "inner:IMPERIUM.md",
            "conflicting:IMPERIUM.md",
            "outer:nested/IMPERIUM.md",
            "project:outer/nested/IMPERIUM.md",
        ] {
            assert!(matches!(
                index.load(reference),
                Err(LoadError::AmbiguousPack(_))
            ));
        }
        assert!(
            index
                .load("outer:guide.md")
                .unwrap()
                .contains("Outer guide")
        );
    }
}

fn slashed_absolute(path: &Path) -> String {
    let shown = imports::display_path(path).replace('\\', "/");
    shown.replace(' ', "\\ ")
}

#[test]
fn the_bundled_doctrine_uses_the_imperium_entry_for_root_and_leaves() {
    let project = tempfile::tempdir().unwrap();
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
    let index = ContextIndex::new(vec![Pack::load(&bundled).unwrap()], project.path());
    for role in ["root", "leaf", "critic"] {
        let manifest = index.resolve(role, "dispatch a subagent");
        let required: Vec<_> = manifest.required().collect();
        let entrance = if role == "root" { "root" } else { "leaf" };
        assert_eq!(
            required[..3],
            [
                "imperium-doctrine:AGENTS.md",
                "imperium-doctrine:IMPERIUM.md",
                &format!("imperium-doctrine:workflows/AGENTS.{entrance}.md"),
            ],
        );
        assert!(
            manifest
                .items
                .iter()
                .all(|item| !item.reference.ends_with(":CLAUDE.md"))
        );
        assert!(matches!(
            index.load_as(role, "imperium-doctrine:CLAUDE.md"),
            Err(LoadError::ClaudeOnly(_))
        ));
        assert!(
            index
                .withheld_file(role, &bundled.join("CLAUDE.md"))
                .is_some()
        );
    }
}

#[test]
fn a_manifest_naming_a_missing_path_is_refused_with_its_version() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "AGENTS.md", "# Core\n");
    write(
        root,
        ".claude-plugin/plugin.json",
        r#"{"name": "sample", "version": "1.2.3"}"#,
    );
    write(
        root,
        "imperium-workflow.toml",
        "iwc = '1.2'\n[roles]\nleaf = ['workflows/AGENTS.leaf.md']\n",
    );

    let error = Pack::load(root).unwrap_err().to_string();

    assert!(error.contains("imperium-workflow.toml"), "{error}");
    assert!(error.contains("workflows/AGENTS.leaf.md"), "{error}");
    assert!(error.contains("pack version 1.2.3"), "{error}");
    assert!(error.contains("not active"), "{error}");

    write(root, "workflows/AGENTS.leaf.md", "# Leaf\n");
    assert_eq!(Pack::load(root).unwrap().version.as_deref(), Some("1.2.3"));
}

/// DG6 (DSA/I2): the bundled Doctrine's root skills are refused to every other role, whole, while
/// the shared files inside them and the shared skills are served.
#[test]
fn the_bundled_doctrine_keeps_root_skills_from_leaves_and_serves_the_shared_ones() {
    let project = tempfile::tempdir().unwrap();
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
    // A skill is served by the session's skill loader, here one that reads the pack itself.
    let skills = bundled.join("skills");
    let index = ContextIndex::new(vec![Pack::load(&bundled).unwrap()], project.path()).with_skills(
        Arc::new(move |name: &str, file: Option<&str>| {
            let bare = name
                .strip_prefix("doctrine:")
                .ok_or("not a doctrine skill")?;
            std::fs::read_to_string(skills.join(bare).join(file.unwrap_or("SKILL.md")))
                .map_err(|error| error.to_string())
        }),
    );
    for role in ["leaf", "critic"] {
        for skill in [
            "implementation-planning",
            "review-gates",
            "recovery",
            "git-publication",
            "dispatch",
        ] {
            let reference = format!("skill:doctrine:{skill}");
            let served = index.load_as(role, &reference);
            assert!(
                matches!(served, Err(LoadError::RootOnly(..))),
                "{role} {reference}: {served:?}"
            );
        }
        for reference in [
            "skill:doctrine:recovery/stalls.md",
            "skill:doctrine:review-gates/critic-rounds.md",
            "skill:doctrine:debugging",
        ] {
            index
                .load_as(role, reference)
                .unwrap_or_else(|error| panic!("{role} {reference}: {error}"));
        }
    }
    for skill in [
        "implementation-planning",
        "review-gates",
        "recovery",
        "git-publication",
        "dispatch",
        "debugging",
    ] {
        let reference = format!("skill:doctrine:{skill}");
        index
            .load_as("root", &reference)
            .unwrap_or_else(|error| panic!("root {reference}: {error}"));
    }
}

/// Loading refuses a manifest that names a missing file and lists each one, so a re-pin that
/// moves files fails here.
#[test]
fn every_path_the_bundled_doctrine_requires_exists() {
    let project = tempfile::tempdir().unwrap();
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
    let pack = Pack::load(&bundled).unwrap_or_else(|error| panic!("{error}"));
    assert!(pack.version.is_some(), "the snapshot names its release");
    let index = ContextIndex::new(vec![pack], project.path());
    for role in ["root", "leaf"] {
        for reference in index.resolve(role, "").required() {
            index
                .estimate(role, reference)
                .unwrap_or_else(|error| panic!("{role} {reference}: {error}"));
        }
    }
}
