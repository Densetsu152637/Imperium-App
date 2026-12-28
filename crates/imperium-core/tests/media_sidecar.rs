//! What the media sidecar promises outside the daemon's own code: the config check, the clear
//! error without `uv`, and the offline, scrubbed environment. Speech through the sidecar and the
//! setup approval are tested beside their code in `src/media_sidecar.rs`.

use std::path::Path;

use imperium_config::{Config, Layer, Source};
use imperium_local::media_sidecar::{DOCS_PAGE, is_ready, launch_env, runtime_dir, setup_with};
use imperium_local::searxng_env::Runner;
use imperium_local::vllm_env::RunResult;

struct NoUv;

impl Runner for NoUv {
    fn run(
        &self,
        _program: &str,
        _args: &[String],
        _env: &[(String, String)],
        _dir: &Path,
        _on_line: &mut dyn FnMut(&str),
    ) -> RunResult {
        RunResult::Missing
    }
}

#[test]
fn an_image_sidecar_backend_is_ignored_on_load_and_refused_on_write_naming_the_supported_ones() {
    let home = tempfile::tempdir().unwrap();
    let paths = imperium_config::Paths::under(home.path());
    let file = paths.user_config_file();
    std::fs::create_dir_all(paths.config_dir()).unwrap();

    let sidecar = serde_json::json!("sidecar");
    let error = imperium_config::set_user_setting(&paths, "media.image.backend", &sidecar, [])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("openai") && error.contains("comfyui"),
        "{error}"
    );
    assert!(!file.exists(), "nothing was written");

    // A file that an older version accepted still starts the daemon, which says what it left out.
    std::fs::write(&file, "[media.image]\nbackend = \"sidecar\"\n").unwrap();
    let config = imperium_config::load(&paths, None, []).unwrap();
    assert!(config.settings().unwrap().media.image.is_none());
    let warnings = config.warnings();
    assert!(
        warnings.iter().any(|warning| {
            warning.contains("media.image")
                && warning.contains("openai")
                && warning.contains("comfyui")
        }),
        "{warnings:?}"
    );
}

#[test]
fn without_uv_the_error_names_the_docs_page_and_nothing_is_marked_ready() {
    let data = tempfile::tempdir().unwrap();
    let error = setup_with(data.path(), "torch-cpu", &NoUv, Vec::new()).unwrap_err();
    assert!(error.contains(DOCS_PAGE), "{error}");
    assert!(!is_ready(data.path()));
}

#[test]
fn the_sidecar_is_offline_and_inherits_no_secret() {
    let vars = [("PATH", "p"), ("OPENAI_API_KEY", "k"), ("HTTPS_PROXY", "x")];
    let env = launch_env(
        Path::new("runtime"),
        vars.map(|(name, value)| (name.to_string(), value.to_string())),
    );
    let get = |wanted: &str| env.iter().find(|(name, _)| name == wanted);
    assert_eq!(
        get("HF_HUB_OFFLINE").map(|found| found.1.as_str()),
        Some("1")
    );
    assert!(get("PATH").is_some());
    assert!(get("OPENAI_API_KEY").is_none() && get("HTTPS_PROXY").is_none());
}

#[test]
fn speech_settings_without_a_backend_stay_openai() {
    let table = "[media.speech]\nendpoint = \"tts\"\nmodel = \"tts-1\"\n"
        .parse()
        .unwrap();
    let layer = Layer::new(Source::User("config.toml".into()), table);
    let settings = Config::from_layers([Layer::defaults(), layer])
        .settings()
        .unwrap();
    assert_eq!(settings.media.speech.unwrap().backend, "openai");
}

struct Succeeds;

impl Runner for Succeeds {
    fn run(
        &self,
        _program: &str,
        _args: &[String],
        _env: &[(String, String)],
        _dir: &Path,
        _on_line: &mut dyn FnMut(&str),
    ) -> RunResult {
        RunResult::Ok
    }
}

#[test]
fn setup_needs_no_source_checkout() {
    let data = tempfile::tempdir().unwrap();
    setup_with(data.path(), "torch-cpu", &Succeeds, Vec::new()).unwrap();
    let dir = runtime_dir(data.path());
    for name in [
        "pyproject.toml",
        "uv.lock",
        "src/imperium_media/server.py",
        "src/imperium_media/pipelines/kokoro.py",
    ] {
        assert!(dir.join(name).is_file(), "{name}");
    }
    assert!(is_ready(data.path()));
}
