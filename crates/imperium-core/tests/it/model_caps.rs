//! The daemon's `limits.models` settings reach a model server's launch. A file of its own: the
//! daemon's caps are installed once per process.

use std::time::Duration;

use imperium_config::Paths;
use imperium_core::limits::{LimitsState, install};
use imperium_limits::{Mechanism, delegation::Outcome};
use imperium_local::speech::{ProcessSpeechLauncher, SpeechLaunch, SpeechLauncher};

#[tokio::test]
async fn enforce_reaches_a_model_launch_and_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let config = paths.user_config_file();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[limits.models]\nmode = \"enforce\"\n").unwrap();
    let outcome = Outcome {
        mechanism: Mechanism::RlimitPoll,
        root: None,
        via: None,
        reasons: Vec::new(),
    };
    // With no cap units, `enforce` has nothing to put the server in.
    install(LimitsState::start_without_units(&paths, outcome).expect("the daemon's caps"));

    let model = dir.path().join("model.bin");
    std::fs::write(&model, b"weights").unwrap();
    let spec = SpeechLaunch {
        binary: dir.path().join("whisper-server"),
        model,
        gpu: false,
        threads: 0,
        language: "en".into(),
        convert: false,
        extra_args: Vec::new(),
        start_timeout: Duration::from_secs(1),
        log: dir.path().join("logs").join("whisper.log"),
    };
    let error = match ProcessSpeechLauncher::new().launch(&spec).await {
        Ok(_) => panic!("a server started uncapped under enforce"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("no cap units"), "{error}");
}
