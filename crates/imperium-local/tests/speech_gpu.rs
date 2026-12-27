//! A real whisper-server on a real GPU. Never run in CI: run it by hand, holding the `gpu` and
//! `vram` hardware leases for the whole run and releasing them after:
//!
//! `IMPERIUM_TEST_WHISPER_SERVER=<path> IMPERIUM_TEST_WHISPER_MODEL=<ggml file> \
//!  cargo test -p imperium-local --test speech_gpu -- --ignored`

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use imperium_local::speech::{ProcessSpeechLauncher, SpeechConfig, SpeechServer, WATCH};

fn from_env(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("set {name}"))
        .into()
}

#[tokio::test]
#[ignore = "needs a GPU, whisper-server and a model; run under the gpu and vram leases"]
async fn a_real_whisper_server_starts_on_the_gpu_and_stops() {
    let folder = tempfile::tempdir().unwrap();
    let config = SpeechConfig {
        binary: from_env("IMPERIUM_TEST_WHISPER_SERVER"),
        model: from_env("IMPERIUM_TEST_WHISPER_MODEL"),
        gpu: true,
        threads: 4,
        language: "en".into(),
        convert: false,
        extra_args: Vec::new(),
        idle_stop: Duration::from_secs(60),
        start_timeout: Duration::from_secs(120),
        log: folder.path().join("whisper.log"),
        watch: WATCH,
    };
    let server = SpeechServer::new(config, Arc::new(ProcessSpeechLauncher::new()));
    let lease = server.acquire().await.unwrap();
    assert!(server.status().gpu);
    drop(lease);
    server.shutdown().await;
    assert!(!server.status().running);
}
