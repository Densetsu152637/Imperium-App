//! The opt-in permission settings (`permissions.read_only_commands`,
//! `permissions.check_redirect_targets`, `permissions.accept_edits_commands`): off by default,
//! and `user_only`, so only the user's own process turns one on.

use std::path::Path;
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, Response};
use serde_json::{Value, json};

const KEYS: [&str; 3] = [
    "permissions.read_only_commands",
    "permissions.check_redirect_targets",
    "permissions.accept_edits_commands",
];

fn daemon(home: &Path) -> Arc<DaemonState> {
    let config = "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \
                  \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n[memory]\nenabled = false\n";
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

fn try_call(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let Some(Response { outcome, .. }) =
        crate::common::rpc::request(connection, 1, method, params).response
    else {
        panic!("no reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error),
    }
}

fn handshake(mut connection: Connection) -> Connection {
    try_call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    )
    .unwrap();
    connection
}

#[test]
fn the_opt_in_settings_are_off_and_only_the_user_turns_them_on() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let permissions = &state.settings().permissions;
    assert!(!permissions.read_only_commands);
    assert!(!permissions.check_redirect_targets);
    assert!(!permissions.accept_edits_commands);
    assert_eq!(
        imperium_config::PermissionSettings::default(),
        imperium_config::PermissionSettings {
            read_only_commands: false,
            check_redirect_targets: false,
            accept_edits_commands: false,
            ..imperium_config::PermissionSettings::default()
        }
    );

    // A token holder that is not the user's own process (the MCP bridge, a harness client, an
    // agent's command) is refused as `user_only`, and nothing is written.
    let mut stranger = handshake(Connection::new(Arc::clone(&state)));
    for key in KEYS {
        for value in [json!(true), Value::Null] {
            let refused = try_call(
                &mut stranger,
                "config.set",
                json!({"key": key, "value": value}),
            )
            .unwrap_err();
            assert_eq!(refused.code, -32013, "{key}: {}", refused.message);
        }
    }
    assert!(
        !imperium_config::Paths::under(home.path())
            .user_config_file()
            .exists(),
        "nothing was written"
    );

    // The user's own window turns each on.
    let mut user = handshake(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests());
    for key in KEYS {
        try_call(&mut user, "config.set", json!({"key": key, "value": true}))
            .unwrap_or_else(|error| panic!("{key}: {}", error.message));
    }
    // Saved to the user's file, which the daemon reads back when it reloads its settings.
    let saved =
        std::fs::read_to_string(imperium_config::Paths::under(home.path()).user_config_file())
            .unwrap();
    let saved: toml::Table = saved.parse().unwrap();
    for key in KEYS {
        let name = key.strip_prefix("permissions.").unwrap();
        assert_eq!(
            saved["permissions"][name].as_bool(),
            Some(true),
            "{key}: {saved}"
        );
    }
}

/// The classifier override is set by the user's own process alone, like the opt-ins: a token holder
/// that is not one (the MCP bridge, a client over TCP, an agent's command) is refused, and so is
/// its unset.
#[test]
fn the_flagged_classifier_setting_is_the_users_alone() {
    const KEY: &str = "permissions.auto.flagged_model";
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    assert_eq!(state.settings().permissions.auto.flagged_model, None);
    let mut stranger = handshake(Connection::new(Arc::clone(&state)));
    for value in [json!("llamacpp:x-abliterated"), Value::Null] {
        let refused = try_call(
            &mut stranger,
            "config.set",
            json!({"key": KEY, "value": value}),
        )
        .unwrap_err();
        assert_eq!(refused.code, -32013, "{}", refused.message);
    }
    let file = imperium_config::Paths::under(home.path()).user_config_file();
    assert!(!file.exists(), "nothing was written");
    let mut user = handshake(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests());
    try_call(
        &mut user,
        "config.set",
        json!({"key": KEY, "value": "llamacpp:x-abliterated"}),
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    let saved: toml::Table = std::fs::read_to_string(file).unwrap().parse().unwrap();
    assert_eq!(
        saved["permissions"]["auto"]["flagged_model"].as_str(),
        Some("llamacpp:x-abliterated")
    );
}

/// The classifier's version and whether it judges every command are off until the user's own
/// process sets them; nobody else may, in either direction.
#[test]
fn the_classifiers_version_is_the_users_alone_and_version_1_until_they_change_it() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let auto = state.settings().permissions.auto.clone();
    assert_eq!(auto.classifier, imperium_config::AutoClassifier::V1);
    assert!(!auto.classify_all_shell);
    let settings = [
        ("permissions.auto.classifier", json!("v2")),
        ("permissions.auto.classify_all_shell", json!(true)),
    ];
    let mut stranger = handshake(Connection::new(Arc::clone(&state)));
    let mut user = handshake(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests());
    for (key, wanted) in settings {
        for value in [wanted.clone(), Value::Null] {
            let set = json!({"key": key, "value": value});
            let refused = try_call(&mut stranger, "config.set", set).unwrap_err();
            assert_eq!(refused.code, -32013, "{key}: {}", refused.message);
        }
        try_call(
            &mut user,
            "config.set",
            json!({"key": key, "value": wanted}),
        )
        .unwrap_or_else(|error| panic!("{key}: {}", error.message));
    }
    let file = imperium_config::Paths::under(home.path()).user_config_file();
    let saved: toml::Table = std::fs::read_to_string(file).unwrap().parse().unwrap();
    let auto = &saved["permissions"]["auto"];
    assert_eq!(auto["classifier"].as_str(), Some("v2"));
    assert_eq!(auto["classify_all_shell"].as_bool(), Some(true));
}
