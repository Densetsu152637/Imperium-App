use super::*;

#[test]
fn every_setting_exists_in_the_settings_and_has_a_matching_default() {
    let defaults = default_values();
    let mut keys = std::collections::BTreeSet::new();
    for def in SETTINGS {
        assert!(keys.insert(def.key), "{} is listed twice", def.key);
        assert!(
            !def.label.is_empty() && !def.description.is_empty(),
            "{}",
            def.key
        );
        assert_eq!(
            def.kind == SettingKind::Enum,
            !def.options.is_empty(),
            "{}",
            def.key
        );
        // The key's parent is an object holding the key, unless a parent is unset.
        let (parent, leaf) = def.key.rsplit_once('.').unwrap();
        match lookup(&defaults, parent) {
            Json::Object(table) => assert!(table.contains_key(leaf), "{}", def.key),
            Json::Null => {}
            other => panic!("{}: parent is {other}", def.key),
        }
        let default = lookup(&defaults, def.key);
        let fits = match def.kind {
            _ if default.is_null() => true,
            SettingKind::Bool => default.is_boolean(),
            SettingKind::Integer => default.is_i64() || default.is_u64(),
            SettingKind::Number => default.is_number(),
            // A context limit is `auto` or a number of tokens.
            SettingKind::String if def.key.ends_with(".context") => {
                default.is_string() || default.is_u64()
            }
            SettingKind::String | SettingKind::Path => default.is_string(),
            SettingKind::Enum => default.as_str().is_some_and(|v| def.options.contains(&v)),
            SettingKind::PathList | SettingKind::StringList => default.is_array(),
            SettingKind::SecretRef => default.is_object(),
        };
        assert!(
            fits,
            "{}: default {default} is not a {:?}",
            def.key, def.kind
        );
    }
}

#[test]
fn describe_lists_known_keys_with_defaults_and_sources() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[web]\nsearch = \"brave\"\napi_key = { secret = \"brave\" }\n",
    )
    .unwrap();
    let config = load(&paths, None, []).unwrap();
    let entries = describe(&config);
    let get = |key: &str| entries.iter().find(|e| e.def.key == key).unwrap();

    let port = get("daemon.port");
    assert_eq!(
        (port.default.clone(), port.value.clone()),
        (0.into(), 0.into())
    );
    assert_eq!(port.source, Source::Default);
    assert_eq!(port.def.section(), "daemon");

    let context = get("runtime.llamacpp.context");
    assert_eq!(context.default, Json::from("auto"));
    assert_eq!(context.def.section(), "runtime");

    let pets = get("pets.enabled");
    assert_eq!(
        (pets.default.clone(), pets.source.kind()),
        (true.into(), "default")
    );
    assert_eq!(get("models.default").value, Json::Null);
    assert_eq!(get("models.folders").default, Json::Array(Vec::new()));
    assert_eq!(get("workflow.enforce").default, Json::from("warn"));

    let search = get("web.search");
    assert_eq!(search.default, Json::from("local"));
    assert_eq!(search.value, Json::from("brave"));
    assert_eq!(search.source.kind(), "user");
    assert_eq!(
        search.def.options,
        ["none", "local", "searxng", "brave", "tavily", "kagi", "exa"]
    );

    let key = get("web.api_key");
    assert_eq!(key.def.kind, SettingKind::SecretRef);
    assert_eq!(key.value, Json::from("brave"), "only the secret's name");
    assert_eq!(key.source.kind(), "user");
}

/// Every key of `[web.local]` is a setting with words for a person, and none is a setting only on
/// paper.
#[test]
fn every_local_search_key_is_described() {
    let defaults = default_values();
    let Json::Object(local) = lookup(&defaults, "web.local") else {
        panic!("[web.local] is a table");
    };
    let described: std::collections::BTreeSet<&str> = SETTINGS
        .iter()
        .filter(|def| !def.description.is_empty() && !def.restart)
        .filter_map(|def| def.key.strip_prefix("web.local."))
        .collect();
    let keys: std::collections::BTreeSet<&str> = local.keys().map(String::as_str).collect();
    assert_eq!(described, keys);
}

/// The desktop editor reads these from the described settings alone: one that is missing is off
/// whatever the user wrote.
#[test]
fn every_editor_language_has_its_save_settings() {
    let (_home, paths) = home();
    for language in ["cpp", "go", "python", "rust", "typescript"] {
        for (name, default, chosen) in [
            ("format_on_save", "off", "explicit"),
            ("fix_on_save", "off", "always"),
            ("lint_on", "type", "save"),
        ] {
            let key = format!("editor.lang.{language}.{name}");
            let config = load(&paths, None, []).unwrap();
            let listed = describe_key(&config, &key).unwrap_or_else(|| panic!("{key} is listed"));
            assert_eq!(listed.default, Json::from(default), "{key}");
            set_user_setting(&paths, &key, &Json::from(chosen), []).unwrap();
            let config = load(&paths, None, []).unwrap();
            let set = describe_key(&config, &key).unwrap();
            assert_eq!(
                (set.value, set.source.kind()),
                (Json::from(chosen), "user"),
                "{key}"
            );
        }
    }
}

#[test]
fn github_session_gh_names_environments_and_is_off_by_default() {
    let (_home, paths) = home();
    let config = load(&paths, None, owned(&[])).unwrap();
    assert!(config.settings().unwrap().github.session_gh.is_empty());
    set_user_setting(&paths, "github.session_gh", &Json::from(vec!["env-a"]), []).unwrap();
    let config = load(&paths, None, owned(&[])).unwrap();
    assert_eq!(config.settings().unwrap().github.session_gh, ["env-a"]);
}

#[test]
fn terminals_are_on_by_default_and_only_the_users_file_chooses_the_shell() {
    let (home, paths) = home();
    let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
    assert!(settings.terminal.enabled);
    assert!(settings.terminal.shell.is_empty());

    let project = home.path().join("project");
    std::fs::create_dir_all(project.join(".imperium")).unwrap();
    std::fs::write(
        project.join(".imperium/config.toml"),
        "[terminal]
enabled = false
shell = [\"./planted\"]
",
    )
    .unwrap();
    let settings = load(&paths, Some(&project), owned(&[]))
        .unwrap()
        .settings()
        .unwrap();
    assert!(settings.terminal.enabled);
    assert!(settings.terminal.shell.is_empty());

    set_user_setting(
        &paths,
        "terminal.shell",
        &Json::from(vec!["fish", "-l"]),
        [],
    )
    .unwrap();
    set_user_setting(&paths, "terminal.enabled", &Json::from(false), []).unwrap();
    let settings = load(&paths, Some(&project), owned(&[]))
        .unwrap()
        .settings()
        .unwrap();
    assert!(!settings.terminal.enabled);
    assert_eq!(settings.terminal.shell, ["fish", "-l"]);
}

#[test]
fn saves_are_on_by_default_and_only_the_users_file_turns_them_off() {
    let (home, paths) = home();
    let project = home.path().join("project");
    std::fs::create_dir_all(project.join(".imperium")).unwrap();
    let project_file = project.join(".imperium/config.toml");
    let enabled = || {
        let config = load(&paths, Some(&project), owned(&[])).unwrap();
        config.settings().unwrap().files.write_enabled
    };
    assert!(enabled());
    std::fs::write(&project_file, "[files]\nwrite_enabled = false\n").unwrap();
    assert!(enabled(), "a project cannot turn the user's saves off");

    set_user_setting(&paths, "files.write_enabled", &Json::from(false), []).unwrap();
    assert!(!enabled());
    std::fs::write(&project_file, "[files]\nwrite_enabled = true\n").unwrap();
    assert!(!enabled(), "nor on again");
}

#[test]
fn automerge_allows_by_default_and_a_project_file_does_not_change_it() {
    let (home, paths) = home();
    let config = load(&paths, None, owned(&[])).unwrap();
    let settings = config.settings().unwrap();
    assert!(settings.github.automerge.allowed);
    assert_eq!(settings.github.automerge.default_method, "squash");

    // A project's own file is never merged as settings: it cannot set the preference either.
    let project = home.path().join("project");
    std::fs::create_dir_all(project.join(".imperium")).unwrap();
    std::fs::write(
        project.join(".imperium/config.toml"),
        "[github.automerge]
allowed = false
default_method = \"rebase\"
",
    )
    .unwrap();
    let config = load(&paths, Some(&project), owned(&[])).unwrap();
    assert!(!config.warnings().is_empty());
    let settings = config.settings().unwrap();
    assert!(settings.github.automerge.allowed);
    assert_eq!(settings.github.automerge.default_method, "squash");

    // The user's own file does.
    set_user_setting(&paths, "github.automerge.allowed", &Json::from(false), []).unwrap();
    set_user_setting(
        &paths,
        "github.automerge.default_method",
        &Json::from("rebase"),
        [],
    )
    .unwrap();
    let settings = load(&paths, Some(&project), owned(&[]))
        .unwrap()
        .settings()
        .unwrap();
    assert!(!settings.github.automerge.allowed);
    assert_eq!(settings.github.automerge.default_method, "rebase");
    assert!(
        set_user_setting(
            &paths,
            "github.automerge.default_method",
            &Json::from("fast"),
            []
        )
        .is_err()
    );
}

#[test]
fn code_mode_is_listed_set_and_read_back() {
    let (_home, paths) = home();
    let listed = entry(&paths, "harness.code_mode", &[]);
    assert_eq!(
        (listed.value, listed.def.kind, listed.def.options),
        (
            Json::from("off"),
            SettingKind::Enum,
            &["off", "on", "auto"][..]
        )
    );
    assert!(!listed.def.restart);
    for value in ["off", "on", "auto"] {
        assert!(
            listed.def.description.contains(&format!("{value}:")),
            "{value}"
        );
    }

    set_user_setting(&paths, "harness.code_mode", &Json::from("auto"), []).unwrap();
    assert_eq!(
        entry(&paths, "harness.code_mode", &[]).value,
        Json::from("auto")
    );
    let saved = std::fs::read_to_string(paths.user_config_file()).unwrap();

    let refused = set_user_setting(&paths, "harness.code_mode", &Json::from("always"), [])
        .unwrap_err()
        .to_string();
    assert!(refused.contains("off, on, auto"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(paths.user_config_file()).unwrap(),
        saved
    );
}
