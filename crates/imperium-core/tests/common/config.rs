use std::path::Path;
use std::sync::Arc;

use imperium_config::{Config, Layer, Settings, Source};
use imperium_core::DaemonState;
use imperium_protocol::methods::EnvironmentCreateParams;

/// Load the daemon's default configuration for an isolated test.
pub(crate) fn default_settings() -> Settings {
    Config::from_layers([Layer::defaults()]).settings().unwrap()
}

/// Overlay the given TOML onto the daemon's defaults as the test's user configuration.
pub(crate) fn settings(toml: impl AsRef<str>) -> Settings {
    Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("test".into()), toml.as_ref().parse().unwrap()),
    ])
    .settings()
    .unwrap()
}

/// Start a daemon with a fake model and workflow and memory disabled.
pub(crate) fn fake_daemon(home: &Path, url: &str) -> Arc<DaemonState> {
    fake_daemon_with_settings(home, url, "")
}

/// Create test settings for a configured model that is never contacted.
pub(crate) fn unreachable_model_settings(extra: &str) -> imperium_config::Settings {
    settings(format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n{extra}"
    ))
}

/// Start a test daemon with the given model URL and additional settings.
pub(crate) fn fake_daemon_with_settings(home: &Path, url: &str, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let settings = settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

/// Start a daemon with the model endpoint used by steering and skill tests.
pub(crate) fn steering_daemon(home: &std::path::Path, url: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false"
    );
    let settings = settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

/// Load a user configuration from a test home and preserve it for reloads.
/// The caller can supply an in-memory secret store for headless runners.
pub(crate) fn configured_daemon(
    home: &Path,
    config: &str,
    secrets: Arc<dyn imperium_config::SecretStore>,
) -> Arc<DaemonState> {
    let paths = imperium_config::Paths::under(home);
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let state = DaemonState::with_secrets(paths, loaded.settings().unwrap(), None, secrets);
    state.remember_config(&loaded);
    state
}

/// Create a single-folder environment and return its id.
pub(crate) fn environment(state: &DaemonState, name: &str, folder: &Path) -> String {
    state
        .environments()
        .create(EnvironmentCreateParams {
            name: name.into(),
            folders: vec![folder.display().to_string()],
            ..EnvironmentCreateParams::default()
        })
        .unwrap()
        .id
}
