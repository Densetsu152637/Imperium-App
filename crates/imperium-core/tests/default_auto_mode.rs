//! `auto` as the default mode (PP/9): with the built-in (empty) passed-models list a new session
//! starts as before; with an injected entry it starts in `auto` only under the listed conditions.

mod common;

use std::path::Path;
use std::sync::Arc;

use imperium_api::PermissionMode;
use imperium_config::{Config, Layer, Source};
use imperium_core::{DaemonState, SessionOptions};
use imperium_engine::{CLASSIFIER_REVISION, PassedModel, Session};

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    let toml = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \
         \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let config = Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("test".into()), toml.parse().unwrap()),
    ]);
    let state = DaemonState::new(
        imperium_config::Paths::under(home),
        config.settings().unwrap(),
        None,
    );
    state.remember_config(&config);
    state
}

const CONTAINER: &str = "[isolation]\ntier = \"container\"\n";

fn list(state: &DaemonState) {
    state.set_passed_models(vec![PassedModel {
        model_digest: "m",
        endpoint_kind: "openai",
        classifier_revision: CLASSIFIER_REVISION,
        run: "test",
    }]);
}

fn start(state: &DaemonState, project: &Path, options: SessionOptions) -> Arc<Session> {
    state
        .create_session_with(&project.to_string_lossy(), None, options)
        .unwrap()
        .0
}

#[tokio::test]
async fn an_empty_list_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), CONTAINER);
    let session = start(&state, project.path(), SessionOptions::default());
    assert_eq!(session.permission_mode(), PermissionMode::Default);
    assert!(!session.is_default_auto());
}

#[tokio::test]
async fn a_listed_model_starts_in_auto_until_the_user_chooses() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), CONTAINER);
    list(&state);
    let session = start(&state, project.path(), SessionOptions::default());
    assert_eq!(session.permission_mode(), PermissionMode::Auto);
    assert!(session.is_default_auto());
    assert!(state.data_dir().join("auto-default-notice").exists());
    // Choosing auto by hand ends the default.
    state.set_permission_mode(&session, PermissionMode::Auto);
    assert!(!session.is_default_auto());
    assert_eq!(session.permission_mode(), PermissionMode::Auto);
}

#[tokio::test]
async fn any_missing_condition_keeps_the_usual_mode() {
    let unmet = [
        ("[isolation]\ntier = \"policy\"\n".to_string(), false),
        (
            format!("{CONTAINER}[permissions]\nmode = \"default\"\n"),
            false,
        ),
        (
            format!("{CONTAINER}[permissions]\ndisable_auto_mode = true\n"),
            false,
        ),
        (CONTAINER.to_string(), true),
    ];
    for (extra, background) in unmet {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), &extra);
        list(&state);
        let session = start(
            &state,
            project.path(),
            SessionOptions {
                background,
                ..SessionOptions::default()
            },
        );
        assert_ne!(session.permission_mode(), PermissionMode::Auto, "{extra}");
        assert!(!session.is_default_auto(), "{extra}");
    }
}
