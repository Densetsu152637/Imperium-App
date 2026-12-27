use super::*;

#[test]
fn set_writes_the_user_file_and_keeps_comments_and_unknown_keys() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let original = "# my settings\n[daemon]\nport = 7000 # fixed port\n\n[future]\nthing = 1\n";
    std::fs::write(paths.user_config_file(), original).unwrap();

    let state = set_user_setting(&paths, "daemon.port", &Json::from(7100), []).unwrap();
    assert_eq!(
        (state.value.clone(), state.source.kind()),
        (Json::from(7100), "user")
    );
    assert!(state.def.restart);
    let state =
        set_user_setting(&paths, "runtime.llamacpp.context", &Json::from(16384), []).unwrap();
    assert_eq!(state.value, Json::from(16384));
    set_user_setting(&paths, "web.api_key", &Json::from("tavily"), []).unwrap();
    set_user_setting(&paths, "models.folders", &serde_json::json!(["/m"]), []).unwrap();

    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(
        text.starts_with("# my settings\n[daemon]\nport = 7100 # fixed port\n"),
        "{text}"
    );
    assert!(text.contains("[future]\nthing = 1"), "{text}");
    assert!(
        text.contains("[runtime.llamacpp]\ncontext = 16384"),
        "{text}"
    );
    assert!(
        !text.contains("[runtime]\n"),
        "no empty parent header: {text}"
    );
    assert!(text.contains("api_key = { secret = \"tavily\" }"), "{text}");
    assert_eq!(
        entry(&paths, "web.api_key", &[]).value,
        Json::from("tavily")
    );
    assert_eq!(
        entry(&paths, "models.folders", &[]).value,
        serde_json::json!(["/m"])
    );
}

#[test]
fn local_is_the_default_search_provider_and_may_be_a_fallback() {
    let (_home, paths) = home();
    let web = |paths: &Paths| {
        load(paths, None, owned(&[]))
            .unwrap()
            .settings()
            .unwrap()
            .web
    };
    let fresh = web(&paths);
    assert_eq!(fresh.search, "local");
    assert!(
        fresh.search_fallback.is_empty(),
        "nothing hosted is tried unasked"
    );
    set_user_setting(&paths, "web.search", &Json::from("local"), []).unwrap();
    set_user_setting(
        &paths,
        "web.search_fallback",
        &Json::from(vec!["local"]),
        [],
    )
    .unwrap();
    let saved = web(&paths);
    assert_eq!(saved.search, "local");
    assert_eq!(saved.search_fallback, ["local"]);
}

/// The new default changes nothing a user chose: `none` written out stays off, and every provider
/// stays as it is, with its URL, key and fallbacks. The file is not rewritten.
#[test]
fn a_search_provider_the_user_chose_is_untouched_by_the_new_default() {
    let chosen: [(&str, &str, &[&str]); 9] = [
        ("", "local", &[]),
        ("[web]\nenabled = true\n", "local", &[]),
        ("[web]\nsearch = \"none\"\n", "none", &[]),
        (
            "[web]\nsearch = \"searxng\"\nsearxng_url = \"http://127.0.0.1:8888\"\n",
            "searxng",
            &[],
        ),
        (
            "[web]\nsearch = \"searxng\"\nsearxng_url = \"https://search.example\"\n",
            "searxng",
            &[],
        ),
        ("[web]\nsearch = \"brave\"\n", "brave", &[]),
        ("[web]\nsearch = \"tavily\"\n", "tavily", &[]),
        ("[web]\nsearch = \"kagi\"\n", "kagi", &[]),
        (
            "[web]\nsearch = \"exa\"\nsearch_fallback = [\"brave\"]\n",
            "exa",
            &["brave"],
        ),
    ];
    for (text, search, fallback) in chosen {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.user_config_file(), text).unwrap();
        let web = load(&paths, None, owned(&[]))
            .unwrap()
            .settings()
            .unwrap()
            .web;
        assert_eq!(web.search, search, "{text}");
        assert_eq!(web.search_fallback, fallback, "{text}");
        if text.contains("searxng_url") {
            assert!(text.contains(&web.searxng_url) && !web.searxng_url.is_empty());
        }
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            text
        );
    }
}

#[test]
fn local_search_engines_can_be_turned_off_and_refused_ones_never_on() {
    let (_home, paths) = home();
    let local = || {
        load(&paths, None, owned(&[]))
            .unwrap()
            .settings()
            .unwrap()
            .web
            .local
    };
    let engines = |names: &[&str]| Json::from(names.to_vec());
    let defaults = local().engines;
    for on in ["duckduckgo", "google", "bing", "brave"] {
        assert!(defaults.iter().any(|name| name == on), "{on}: {defaults:?}");
    }

    let key = "web.local.engines";
    set_user_setting(&paths, key, &engines(&["duckduckgo", "brave"]), []).unwrap();
    assert_eq!(local().usable_engines(), ["duckduckgo", "brave"]);
    let unusable: [(&[&str], &str); 4] = [
        (&["duckduckgo", "startpage"], "challenge page"),
        (&["wikipedia"], "contact address"),
        (&["no such engine"], "each entry must be one of"),
        (&[], "at least one engine"),
    ];
    for (names, why) in unusable {
        let error = set_user_setting(&paths, key, &engines(names), []).unwrap_err();
        assert!(error.to_string().contains(why), "{names:?}: {error}");
        assert_eq!(local().engines, ["duckduckgo", "brave"], "{names:?}");
    }
    for (key, value) in [
        ("web.local.timeout_s", Json::from(0)),
        ("web.local.timeout_s", Json::from(31)),
        ("web.local.safe_search", Json::from("on")),
        ("web.local.idle_stop_s", Json::from(604_801)),
    ] {
        set_user_setting(&paths, key, &value, []).unwrap_err();
    }

    // A name that a later pin no longer has does not stop Imperium: it is left out.
    std::fs::write(
        paths.user_config_file(),
        "[web.local]\nengines = [\"gone\", \"startpage\", \"bing\"]\n",
    )
    .unwrap();
    assert_eq!(local().usable_engines(), ["bing"]);
}

#[test]
fn search_fallbacks_and_provider_keys_are_settings_and_keys_are_secret_names() {
    let (_home, paths) = home();
    let web = |paths: &Paths| {
        load(paths, None, owned(&[]))
            .unwrap()
            .settings()
            .unwrap()
            .web
    };
    let fresh = web(&paths);
    assert!(fresh.search_fallback.is_empty() && !fresh.archive_fallback);
    assert!(fresh.brave_key.is_none() && fresh.exa_key.is_none());

    set_user_setting(
        &paths,
        "web.search_fallback",
        &Json::from(vec!["brave", "searxng"]),
        [],
    )
    .unwrap();
    set_user_setting(&paths, "web.brave_key", &Json::from("brave-main"), []).unwrap();
    set_user_setting(&paths, "web.archive_fallback", &Json::from(true), []).unwrap();
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(
        text.contains("brave_key = { secret = \"brave-main\" }"),
        "{text}"
    );
    let saved = web(&paths);
    assert_eq!(saved.search_fallback, ["brave", "searxng"]);
    assert_eq!(saved.brave_key.unwrap().secret.as_str(), "brave-main");
    assert!(saved.archive_fallback);
    // A key is only ever a name; a value that is not a valid secret name is refused.
    let error =
        set_user_setting(&paths, "web.tavily_key", &Json::from("Bad Name"), []).unwrap_err();
    assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
}

#[test]
fn set_creates_a_missing_user_file() {
    let (_home, paths) = home();
    set_user_setting(&paths, "pets.enabled", &Json::from(false), []).unwrap();
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert_eq!(text, "[pets]\nenabled = false\n");
}

#[test]
fn the_personality_defaults_to_marcus_aurelius_and_can_be_set() {
    let (_home, paths) = home();
    let state = entry(&paths, "policy.personality", &[]);
    assert_eq!(state.default, Json::from("marcus_aurelius"));
    assert_eq!(
        (state.value, state.source.kind()),
        (Json::from("marcus_aurelius"), "default")
    );
    for id in ["luxion", "none"] {
        let state = set_user_setting(&paths, "policy.personality", &Json::from(id), []).unwrap();
        assert_eq!((state.value, state.source.kind()), (Json::from(id), "user"));
    }
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert_eq!(text, "[policy]\npersonality = \"none\"\n");
}

#[test]
fn set_null_removes_the_key_so_the_default_applies() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[web]\n# keep\nsearch = \"brave\"\nenabled = false\n",
    )
    .unwrap();
    let state = set_user_setting(&paths, "web.search", &Json::Null, []).unwrap();
    assert_eq!(
        (state.value.clone(), state.source.kind()),
        (Json::from("local"), "default")
    );
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(!text.contains("search"), "{text}");
    assert!(text.contains("enabled = false"), "{text}");
    // Removing a key that is not there changes nothing.
    set_user_setting(&paths, "runtime.vllm.command", &Json::Null, []).unwrap();
    assert_eq!(
        std::fs::read_to_string(paths.user_config_file()).unwrap(),
        text
    );
}

#[test]
fn invalid_values_are_rejected_and_the_file_is_unchanged() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let original = "[daemon]\nport = 7000\n";
    std::fs::write(paths.user_config_file(), original).unwrap();
    let unchanged = || {
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            original
        );
    };

    let error = set_user_setting(&paths, "web.search", &Json::from("bing"), []).unwrap_err();
    assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
    unchanged();
    let error = set_user_setting(&paths, "daemon.port", &Json::from("high"), []).unwrap_err();
    assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
    unchanged();
    let error = set_user_setting(&paths, "web.api_key", &Json::from("Bad Name"), []).unwrap_err();
    assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
    unchanged();
    let error = set_user_setting(&paths, "nope.key", &Json::from(1), []).unwrap_err();
    assert!(matches!(error, SetError::UnknownKey(_)), "{error}");
    unchanged();

    // Well-typed but rejected by the loaded configuration: the file is restored.
    let error = set_user_setting(&paths, "daemon.port", &Json::from(70000), []).unwrap_err();
    assert!(matches!(error, SetError::Rejected(_)), "{error}");
    unchanged();
    let error =
        set_user_setting(&paths, "web.search_fallback", &Json::from(vec!["bing"]), []).unwrap_err();
    assert!(matches!(error, SetError::Rejected(_)), "{error}");
    assert!(error.to_string().contains("web.search_fallback"), "{error}");
    unchanged();
    let error =
        set_user_setting(&paths, "models.download_dir", &Json::from("relative"), []).unwrap_err();
    assert!(error.to_string().contains("absolute"), "{error}");
    unchanged();

    // A rejected change to a missing file leaves no file behind.
    let (_home, fresh) = home();
    set_user_setting(&fresh, "resume.mode", &Json::from("at_time"), []).unwrap_err();
    assert!(!fresh.user_config_file().exists());
}

#[test]
fn an_environment_variable_overrides_the_user_file() {
    let (_home, paths) = home();
    let env = [("IMPERIUM_DAEMON__PORT", "8080")];
    let before = entry(&paths, "daemon.port", &env);
    assert_eq!(
        (before.value.clone(), before.source.kind()),
        (Json::from(8080), "env")
    );
    assert!(before.overridden());

    let state = set_user_setting(&paths, "daemon.port", &Json::from(7000), owned(&env)).unwrap();
    assert_eq!(state.value, Json::from(8080), "the environment still wins");
    assert_eq!(state.source.kind(), "env");
    assert!(state.overridden());
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(text.contains("port = 7000"), "{text}");
    assert_eq!(entry(&paths, "daemon.port", &[]).value, Json::from(7000));
}

/// PROFILE-PICK: the Settings window edits Ratio's switch and the default profile; both apply to
/// new sessions at once (the daemon re-reads them on `config.set`).
#[test]
fn ratio_and_the_default_profile_are_settings_new_sessions_use_at_once() {
    let (_home, paths) = home();
    let enabled = entry(&paths, "ratio.enabled", &[]);
    assert_eq!(
        (enabled.value, enabled.def.kind),
        (Json::Bool(true), SettingKind::Bool)
    );
    assert!(!enabled.def.restart);
    let select = entry(&paths, "harness.select", &[]);
    assert_eq!(
        (select.value, select.def.kind),
        (Json::Null, SettingKind::String)
    );
    assert!(!select.def.restart);

    set_user_setting(&paths, "harness.select", &Json::from("emperor"), []).unwrap();
    set_user_setting(&paths, "ratio.enabled", &Json::Bool(false), []).unwrap();
    let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
    // Written under the new name.
    assert!(text.contains("[profile]\nselect = \"emperor\""), "{text}");
    assert!(text.contains("[ratio]\nenabled = false"), "{text}");
    let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
    assert_eq!(settings.harness.select.as_deref(), Some("emperor"));
    assert!(!settings.ratio.enabled);

    // Reset: the key leaves the file and native applies again.
    set_user_setting(&paths, "harness.select", &Json::Null, []).unwrap();
    assert_eq!(entry(&paths, "harness.select", &[]).value, Json::Null);
}
