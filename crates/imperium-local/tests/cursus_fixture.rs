//! The checked-in CPU fixture is compiled and supplied by the Cursus fixture workflow.

#[path = "fixtures/cursus_server/contract.rs"]
mod contract;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_local::backend::Cursus;
use imperium_local::caller::Verdict;
use imperium_local::cursus_runtime::{self, approve, copy_dir, exe_name, inspect};
use imperium_local::process::ProcessLauncher;
use imperium_local::scan::Format;
use imperium_local::supervisor::{LaunchSpec, Launcher, Server};
use serde_json::Value;

const DEADLINE: Duration = Duration::from_secs(20);

#[tokio::test]
#[ignore = "requires the standalone cursus-server fixture built by Cursus fixture CI"]
async fn an_approved_cpu_fixture_runs_one_chat_from_the_verified_copy() {
    let fixture = PathBuf::from(
        std::env::var_os("IMPERIUM_TEST_CURSUS_FIXTURE").expect("fixture path from CI"),
    );
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    fs::create_dir(&data).unwrap();
    let builds = root.path().join("source");
    fs::create_dir(&builds).unwrap();
    let source = builds.join(exe_name());
    fs::copy(&fixture, &source).unwrap();
    let logs = root.path().join("logs");
    let launcher = ProcessLauncher::new(PathBuf::new(), PathBuf::new(), logs.clone())
        .with_cursus_data_dir(data.clone());
    let spec = launch_spec(root.path());

    let candidate = inspect(&source, &[]).unwrap();
    assert!(
        !data.join("runtimes").exists(),
        "inspection made an approval"
    );
    let no_approval = launch_error(&launcher, &spec).await;
    assert!(
        no_approval.contains(cursus_runtime::HOW_TO_INSTALL),
        "{no_approval}"
    );
    assert!(!logs.exists(), "an unapproved server reached process setup");
    #[cfg(any(windows, target_os = "linux"))]
    library_controls(&source, root.path(), &fixture).await;

    let approval = approve(
        &data,
        &candidate,
        1,
        Verdict::User,
        cursus_runtime::probe,
        |_| panic!("the fixture must report its CPU-only version"),
    )
    .unwrap();
    assert_eq!(approval.version.as_deref(), Some(contract::VERSION));
    assert!(!approval.cuda);
    assert_eq!(approval.sha256, candidate.sha256);
    let copy_dir = copy_dir(&data, &candidate.sha256);
    let copy = copy_dir.join(exe_name());
    assert_eq!(fs::read(&copy).unwrap(), fs::read(&source).unwrap());
    fs::write(&source, b"changed original").unwrap();

    let gpu = LaunchSpec {
        cpu_only: false,
        gpu_layers: 1,
        ..spec.clone()
    };
    let refused = launch_error(&launcher, &gpu).await;
    assert!(refused.contains("without CUDA"), "{refused}");
    assert!(!logs.exists(), "the GPU request reached process setup");

    assert_live_server(&launcher, &spec, &copy).await;

    let log = logs.join("cursus-fixture.log");
    let before = fs::read(&log).unwrap();
    fs::write(&copy, b"changed copy").unwrap();
    let refused = launch_error(&launcher, &spec).await;
    assert!(
        refused.contains("has changed since you approved it"),
        "{refused}"
    );
    assert_eq!(
        fs::read(log).unwrap(),
        before,
        "launch changed the process log"
    );
}

fn launch_spec(root: &Path) -> LaunchSpec {
    let model_path = root.join(contract::MODEL_FILE);
    fs::write(&model_path, contract::MODEL_CONTENTS).unwrap();
    LaunchSpec {
        backend: Arc::new(Cursus::default()),
        format: Format::CursusSafetensors,
        model_id: "fixture".into(),
        model_path,
        mmproj: None,
        context: 32,
        pool_tokens: 32,
        slots: 1,
        gpu_layers: 0,
        cpu_moe_layers: 0,
        cpu_only: true,
        cache_type_k: String::new(),
        cache_type_v: String::new(),
        flash_attn: String::new(),
        cache_ram_mb: 0,
        slot_save_path: None,
        gpu_memory_utilization: 0.0,
        draft: None,
        estimate_bytes: 0,
        extra_args: Vec::new(),
    }
}

async fn launch_error(launcher: &ProcessLauncher, spec: &LaunchSpec) -> String {
    match tokio::time::timeout(DEADLINE, launcher.launch(spec))
        .await
        .expect("launch returned")
    {
        Err(error) => error.message,
        Ok(server) => {
            stop_fixture(server.as_ref()).await;
            panic!("launch should have been refused");
        }
    }
}

async fn stop_fixture(server: &dyn Server) {
    tokio::time::timeout(DEADLINE, server.stop())
        .await
        .expect("fixture stopped");
}

async fn assert_live_server(launcher: &ProcessLauncher, spec: &LaunchSpec, copy: &Path) {
    #[cfg(windows)]
    let replacement = {
        let path = spec.model_path.with_file_name("replacement.exe");
        fs::write(&path, b"replacement").unwrap();
        path
    };

    let server = tokio::time::timeout(DEADLINE, launcher.launch(spec))
        .await
        .expect("fixture reached readiness")
        .unwrap();
    let observations = observe(server.base_url()).await;

    #[cfg(windows)]
    let blocked = {
        let overwrite = fs::OpenOptions::new().write(true).open(copy).is_err();
        let replace = fs::rename(&replacement, copy).is_err();
        let delete = fs::remove_file(copy).is_err();
        (overwrite, replace, delete)
    };

    stop_fixture(server.as_ref()).await;
    drop(server);
    #[cfg(windows)]
    {
        assert_eq!(
            blocked,
            (true, true, true),
            "the running copy could be changed"
        );
        // Move a different file into the tested path after the server releases its handle.
        fs::rename(replacement, copy).expect("copy replaceable after shutdown");
    }

    let (reported, chat) = observations.unwrap();
    let lines: Vec<_> = reported.lines().collect();
    let [program, cwd, loaded_library] = lines.as_slice() else {
        panic!("unexpected fixture health body: {reported}");
    };
    assert_eq!(
        dunce::canonicalize(program).unwrap(),
        dunce::canonicalize(copy).unwrap()
    );
    assert_eq!(
        dunce::canonicalize(cwd).unwrap(),
        dunce::canonicalize(copy.parent().unwrap()).unwrap()
    );
    assert_eq!(*loaded_library, "none");
    assert_eq!(chat["model"], "fixture");
    assert_eq!(chat["choices"][0]["message"]["content"], "Pong");
}

async fn observe(base: &str) -> Result<(String, Value), Box<dyn Error>> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(DEADLINE)
        .build()?;
    let root = base
        .strip_suffix("/v1")
        .ok_or("expected the fixture API base")?;
    let health = client
        .get(format!("{root}/health"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let chat = client
        .post(format!("{base}/chat/completions"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(contract::CHAT_REQUEST)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok((health, chat))
}

#[cfg(windows)]
fn windows_link_check(source: &Path, root: &Path) {
    let link = root.join("server-link.exe");
    match std::os::windows::fs::symlink_file(source, &link) {
        Ok(()) => {
            let error = inspect(&link, &[]).unwrap_err();
            assert!(error.contains("symbolic link"), "{error}");
        }
        Err(error) if error.raw_os_error() == Some(1314) => {
            eprintln!("this runner lacks permission to create Windows file symlinks");
        }
        Err(error) => panic!("creating Windows file symlink: {error}"),
    }
}

#[cfg(any(windows, target_os = "linux"))]
async fn library_controls(source: &Path, root: &Path, fixture: &Path) {
    #[cfg(windows)]
    windows_link_check(source, root);

    let library = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").expect("Windows root"))
            .join("System32")
            .join("version.dll")
    } else {
        fixture.with_file_name(contract::SENTINEL_LIBRARY)
    };
    assert_eq!(library_lookup(source, root).await, "none");
    fs::copy(library, source.with_file_name(contract::SENTINEL_LIBRARY)).unwrap();
    assert_eq!(
        library_lookup(source, root).await,
        contract::SENTINEL_LIBRARY
    );
}

#[cfg(any(windows, target_os = "linux"))]
async fn library_lookup(source: &Path, cwd: &Path) -> String {
    let mut control = tokio::process::Command::new(source);
    control
        .arg("--sentinel-control")
        .current_dir(cwd)
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("LD_PRELOAD")
        .env("LC_ALL", "C")
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        let system_root = PathBuf::from(std::env::var_os("SystemRoot").expect("Windows root"));
        control.env("PATH", system_root.join("System32"));
    }
    let output = tokio::time::timeout(DEADLINE, control.output())
        .await
        .expect("loader control returned")
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
