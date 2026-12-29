use super::*;

/// A worktree value that is bad already (two here) never blocks another write, and each can
/// be repaired on its own; only a value the edit itself makes bad is refused.
#[test]
fn a_bad_worktree_value_already_there_blocks_no_write() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[worktrees]
branch_prefix = 'no-slash'
[sessions]
worktree_dir = 'relative'
",
    )
    .unwrap();
    // An unrelated write works while both are bad.
    set_user_setting(&paths, "daemon.port", &Json::from(7000), []).unwrap();
    // Making another worktree value bad is still refused, and nothing is kept.
    let refused =
        set_user_setting(&paths, "worktrees.custom_path", &Json::from("x"), []).unwrap_err();
    assert!(refused.to_string().contains("custom_path"), "{refused}");
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(!text.contains("custom_path"), "{text}");
    // Fixed one at a time.
    set_user_setting(&paths, "worktrees.branch_prefix", &Json::from("team/"), []).unwrap();
    assert!(
        !load(&paths, None, owned(&[]))
            .unwrap()
            .worktree_warnings()
            .is_empty()
    );
    set_user_setting(&paths, "sessions.worktree_dir", &Json::Null, []).unwrap();
    assert!(
        load(&paths, None, owned(&[]))
            .unwrap()
            .worktree_warnings()
            .is_empty()
    );
}

fn trees() -> &'static str {
    if cfg!(windows) { "C:/trees" } else { "/trees" }
}

/// The move rewrites the user file so worktrees keep going to the same folders, and takes
/// the old key out; a dry run and a second run write nothing.
#[test]
fn moving_the_legacy_worktree_dir_keeps_the_same_folders() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let file = format!("# mine\n[sessions]\nworktree_dir = '{}/'\n", trees());
    std::fs::write(paths.user_config_file(), &file).unwrap();
    let before = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
    let before = before.worktrees.effective_location(&before.sessions);

    let report = move_legacy_worktree_dir(&paths, [], true).unwrap();
    assert_eq!(
        report.dir.as_deref(),
        Some(format!("{}/", trees()).as_str())
    );
    assert_eq!(report.source.as_ref().map(Source::kind), Some("user"));
    assert!(report.in_effect && report.refused.is_none() && !report.moved);
    assert_eq!(
        std::fs::read_to_string(paths.user_config_file()).unwrap(),
        file
    );

    let moved = move_legacy_worktree_dir(&paths, [], false).unwrap();
    assert!(moved.moved);
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(!text.contains("worktree_dir"), "{text}");
    assert!(text.contains("# mine"), "{text}");
    let after = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
    assert_eq!(after.worktrees.location, crate::WorktreeLocation::Custom);
    assert_eq!(after.worktrees.effective_location(&after.sessions), before);

    let again = move_legacy_worktree_dir(&paths, [], false).unwrap();
    assert!(again.dir.is_none() && !again.moved);
}

#[test]
fn moving_the_legacy_worktree_dir_beside_a_pending_custom_location_keeps_its_folder() {
    // `location = "custom"` with no path yet counts as in-repo, so the old key still
    // decides where worktrees go: it is in effect, and moving it keeps the same folders.
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        format!(
            "[worktrees]\nlocation = 'custom'\n[sessions]\nworktree_dir = '{}'\n",
            trees()
        ),
    )
    .unwrap();
    let effective = |paths: &Paths| {
        let settings = load(paths, None, owned(&[])).unwrap().settings().unwrap();
        settings.worktrees.effective_location(&settings.sessions)
    };
    let before = effective(&paths);
    assert_eq!(before.location, crate::WorktreeLocation::Custom);
    let report = move_legacy_worktree_dir(&paths, [], true).unwrap();
    assert!(report.in_effect, "{report:?}");
    assert!(report.custom_path.is_some(), "{report:?}");
    let moved = move_legacy_worktree_dir(&paths, [], false).unwrap();
    assert!(moved.moved);
    assert_eq!(effective(&paths), before);
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(!text.contains("worktree_dir"), "{text}");
}

/// Beside a chosen `worktrees.location` the old key has no effect: the move only removes it.
#[test]
fn moving_a_superseded_legacy_worktree_dir_only_removes_it() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    // Setting a location while the old key is there is allowed (only reported).
    std::fs::write(
        paths.user_config_file(),
        format!("[sessions]\nworktree_dir = '{}'\n", trees()),
    )
    .unwrap();
    set_user_setting(&paths, "worktrees.location", &Json::from("sibling"), []).unwrap();
    let moved = move_legacy_worktree_dir(&paths, [], false).unwrap();
    assert!(moved.moved && !moved.in_effect && moved.custom_path.is_none());
    let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
    assert_eq!(settings.sessions.worktree_dir, None);
    assert_eq!(
        settings.worktrees.location,
        crate::WorktreeLocation::Sibling
    );
}

/// Only the user file is rewritten: a value from an environment variable or the app
/// settings file is refused with where to change it, and a project's file is never a layer.
#[test]
fn moving_the_legacy_worktree_dir_from_another_layer_is_refused() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let variable = [(
        "IMPERIUM_SESSIONS__WORKTREE_DIR".to_string(),
        trees().to_string(),
    )];
    let refused = move_legacy_worktree_dir(&paths, variable.clone(), false).unwrap();
    assert_eq!(refused.source.as_ref().map(Source::kind), Some("env"));
    assert!(!refused.moved);
    let reason = refused.refused.unwrap();
    assert!(
        reason.contains("IMPERIUM_SESSIONS__WORKTREE_DIR"),
        "{reason}"
    );
    assert!(!paths.user_config_file().exists());

    let app = paths.app_models_file();
    std::fs::create_dir_all(app.parent().unwrap()).unwrap();
    std::fs::write(&app, format!("[sessions]\nworktree_dir = '{}'\n", trees())).unwrap();
    let refused = move_legacy_worktree_dir(&paths, [], false).unwrap();
    assert_eq!(refused.source.as_ref().map(Source::kind), Some("app"));
    assert!(refused.refused.is_some() && !refused.moved);
    assert!(
        std::fs::read_to_string(&app)
            .unwrap()
            .contains("worktree_dir")
    );
    assert!(!paths.user_config_file().exists());
    std::fs::remove_file(&app).unwrap();

    // In the user file, but the location it would become is overridden by a variable.
    std::fs::write(
        paths.user_config_file(),
        format!("[sessions]\nworktree_dir = '{}'\n", trees()),
    )
    .unwrap();
    let overridden = [("IMPERIUM_WORKTREES__CUSTOM_PATH".to_string(), String::new())];
    let refused = move_legacy_worktree_dir(&paths, overridden, false).unwrap();
    assert!(refused.refused.unwrap().contains("worktrees.custom_path"));

    // A project's own file is never merged, so it is never moved or written.
    let project = tempfile::tempdir().unwrap();
    let own = project.path().join(".imperium").join("config.toml");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    let text = format!("[sessions]\nworktree_dir = '{}'\n", trees());
    std::fs::write(&own, &text).unwrap();
    std::fs::remove_file(paths.user_config_file()).unwrap();
    let nothing = move_legacy_worktree_dir(&paths, [], false).unwrap();
    assert!(nothing.dir.is_none() && !nothing.moved);
    assert_eq!(std::fs::read_to_string(&own).unwrap(), text);
}

/// The user's report: a plain folder for `worktrees.custom_path` was refused with "must
/// contain {branch}, {session} or {task}". Both keys now go in either order, one
/// `config.set` each, and the folder is stored as given.
#[test]
fn a_custom_location_and_a_plain_folder_are_set_in_either_order() {
    let folder = if cfg!(windows) {
        r"D:\My Worktrees"
    } else {
        "/srv/My Worktrees"
    };
    let orders = [
        [
            ("worktrees.location", Json::from("custom")),
            ("worktrees.custom_path", Json::from(folder)),
        ],
        [
            ("worktrees.custom_path", Json::from(folder)),
            ("worktrees.location", Json::from("custom")),
        ],
    ];
    for order in orders {
        let (_home, paths) = home();
        for (key, value) in &order {
            set_user_setting(&paths, key, value, [])
                .unwrap_or_else(|error| panic!("{key}: {error}"));
        }
        let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
        assert_eq!(settings.worktrees.custom_path, folder);
        let effective = settings.worktrees.effective_location(&settings.sessions);
        assert_eq!(effective.location, crate::WorktreeLocation::Custom);
        assert_eq!(
            effective.custom_path,
            format!("{folder}/{{repo}}/{{branch}}")
        );
    }
}

/// The task-scope sizes read and write through `config get/set`, and they are user-only in the
/// policy list (the daemon lets an agent only narrow them: `HarnessSettings::narrows`).
#[test]
fn the_task_scope_sizes_round_trip_and_are_the_users_alone() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    for (key, default) in [
        ("harness.task_scope_summary_tokens", 300),
        ("harness.task_scope_min_tokens", 1500),
        ("harness.task_scope_store_mib", 512),
        ("harness.task_scope_max_mib", 64),
    ] {
        assert_eq!(entry(&paths, key, &[]).value, Json::from(default), "{key}");
        let set = set_user_setting(&paths, key, &Json::from(7), []).unwrap();
        assert_eq!(set.value, Json::from(7), "{key}");
        assert_eq!(entry(&paths, key, &[]).value, Json::from(7), "{key}");
        set_user_setting(&paths, key, &Json::Null, []).unwrap();
        assert_eq!(entry(&paths, key, &[]).value, Json::from(default), "{key}");
        assert!(imperium_policy::settings::user_only(key), "{key}");
    }
    assert!(imperium_policy::settings::user_only("harness.task_scope"));
}

#[test]
fn git_coauthors_default_to_models_and_only_the_user_can_change_them() {
    let (_home, paths) = home();
    let key = "harness.commit_coauthors";
    assert_eq!(entry(&paths, key, &[]).value, Json::from("models"));
    assert!(imperium_policy::settings::user_only(key));
    for choice in ["imperium", "off", "models"] {
        set_user_setting(&paths, key, &Json::from(choice), []).unwrap();
        assert_eq!(entry(&paths, key, &[]).value, Json::from(choice));
    }
    assert!(set_user_setting(&paths, key, &Json::from("unknown"), []).is_err());
}
