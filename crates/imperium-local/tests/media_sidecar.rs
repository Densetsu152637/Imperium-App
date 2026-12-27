//! The media sidecar's supervision, with an in-process fake speaking its protocol: a lease keeps
//! it alive, it stops when idle, a crash is restarted after a backoff, and a supervisor needing
//! room stops an idle sidecar and not a busy one.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::LocalModels;
use imperium_config::LlamaCppSettings;
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::{Gpu, Hardware};
use imperium_local::media_sidecar::{
    Launcher as SidecarLauncher, Link, MediaSidecar, SidecarError,
};
use imperium_local::scan::{Format, LocalModel};
use imperium_local::supervisor::{
    LaunchFuture as ModelLaunchFuture, LaunchSpec, Launcher, Runtimes, Server, SideLoad,
    SlotFuture, SlotTransfer, StopFuture as ModelStopFuture, Supervisor,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

#[derive(Debug, Default)]
struct Log {
    launches: AtomicU32,
    stops: AtomicU32,
    crash: AtomicBool,
    /// The next job is never answered.
    hang: AtomicBool,
    cancels: AtomicU32,
}

#[derive(Debug, Clone, Default)]
struct Fake(Arc<Log>);

impl SidecarLauncher for Fake {
    fn launch(&self, output_dir: &Path) -> Result<Link, String> {
        self.0.launches.fetch_add(1, Ordering::SeqCst);
        let (requests, mut incoming) = mpsc::unbounded_channel::<String>();
        let (outgoing, replies) = mpsc::unbounded_channel();
        let log = self.0.clone();
        let dir = output_dir.to_path_buf();
        tokio::spawn(async move {
            while let Some(line) = incoming.recv().await {
                let request: Value = serde_json::from_str(&line).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "pipelines.list" => json!({"pipelines": [{"id": "fake-speech",
                        "vram_bytes": 5 * GIB, "ram_bytes": 0}]}),
                    "job.cancel" => {
                        log.cancels.fetch_add(1, Ordering::SeqCst);
                        continue;
                    }
                    "job.run" => {
                        if log.crash.swap(false, Ordering::SeqCst) {
                            return;
                        }
                        if log.hang.swap(false, Ordering::SeqCst) {
                            continue;
                        }
                        let output = request["params"]["output"].as_str().unwrap();
                        std::fs::write(dir.join(output), b"RIFF").unwrap();
                        json!({"output": output})
                    }
                    _ => json!({}),
                };
                let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
                let _ = outgoing.send(reply.to_string());
            }
        });
        let log = self.0.clone();
        Ok(Link {
            requests,
            replies,
            stop: Box::new(move || {
                log.stops.fetch_add(1, Ordering::SeqCst);
            }),
        })
    }
}

fn sidecar() -> (Arc<MediaSidecar>, Arc<Log>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::default();
    let log = fake.0.clone();
    let sidecar = MediaSidecar::new(
        Box::new(fake),
        dir.path().join("out"),
        Duration::from_secs(60),
    );
    (sidecar, log, dir)
}

async fn speak(sidecar: &Arc<MediaSidecar>) -> Result<PathBuf, SidecarError> {
    sidecar
        .run("fake-speech", "a.wav", json!({"text": "hi"}))
        .await
}

async fn pass(seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

fn model(id: &str, gib: u64) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.gguf")),
        parts: 1,
        size_bytes: gib * GIB,
        info: GgufInfo {
            block_count: Some(32),
            embedding_length: Some(4096),
            head_count: Some(32),
            head_count_kv: Some(8),
            ..GgufInfo::default()
        },
        mmproj: None,
        repo: None,
        format: Format::Gguf,
    }
}

#[derive(Debug)]
struct FakeLlamaLauncher;

struct FakeLlama;

impl Server for FakeLlama {
    fn base_url(&self) -> &str {
        "http://fake/v1"
    }

    fn save_slot<'a>(&'a self, _slot: u32, _file: &'a str) -> SlotFuture<'a> {
        Box::pin(async { Ok(SlotTransfer::default()) })
    }

    fn restore_slot<'a>(&'a self, _slot: u32, _file: &'a str) -> SlotFuture<'a> {
        Box::pin(async { Ok(SlotTransfer::default()) })
    }

    fn erase_slot(&self, _slot: u32) -> SlotFuture<'_> {
        Box::pin(async { Ok(SlotTransfer::default()) })
    }

    fn stop(&self) -> ModelStopFuture<'_> {
        Box::pin(async {})
    }
}

impl Launcher for FakeLlamaLauncher {
    fn launch<'a>(&'a self, _spec: &'a LaunchSpec) -> ModelLaunchFuture<'a> {
        Box::pin(async {
            let server: Box<dyn Server> = Box::new(FakeLlama);
            Ok(server)
        })
    }
}

fn supervisor(vram_gib: u64, ram_gib: u64, models: Vec<LocalModel>) -> Arc<Supervisor> {
    Supervisor::start(
        models,
        settings(),
        Runtimes::default(),
        &hardware(vram_gib, ram_gib),
        Arc::new(FakeLlamaLauncher),
    )
}

fn hardware(vram_gib: u64, ram_gib: u64) -> Hardware {
    Hardware {
        gpus: if vram_gib == 0 {
            Vec::new()
        } else {
            vec![Gpu {
                name: "test".into(),
                vendor: "nvidia".into(),
                vram_total_bytes: vram_gib * GIB,
                vram_free_bytes: vram_gib * GIB,
                driver: None,
            }]
        },
        ram_total_bytes: ram_gib * GIB,
        ram_available_bytes: ram_gib * GIB,
        cpu_cores: 8,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    }
}

fn settings() -> LlamaCppSettings {
    LlamaCppSettings {
        backend: "auto".into(),
        custom_path: None,
        find_existing: true,
        auto_install: false,
        update_external: "off".into(),
        check_updates: false,
        prefer_user_build: false,
        idle_unload_s: 900,
        context: 4096.into(),
        parallel: 2,
        cache_type: "f16".into(),
        slots: Some(2),
        pool_tokens: None,
        initial_pool: imperium_config::ContextLimit::Tokens(imperium_config::INITIAL_POOL_TOKENS),
        flash_attn: "auto".into(),
        max_output_tokens: 8192,
        models: Default::default(),
        max_thinking_tokens: 4096,
        ram_headroom_mb: 0,
        cache_ram_mb: 0,
        swap_cache_mb: 0,
        min_residency_s: 30,
        max_swaps_per_min: 6,
        swap_gain: 2.0,
        gpu_rebalance: true,
        max_wait_s: 2,
        extra_args: Vec::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn a_lease_keeps_it_alive_and_it_stops_when_idle() {
    let (sidecar, log, _dir) = sidecar();
    let lease = sidecar.lease();
    assert_eq!(
        std::fs::read(speak(&sidecar).await.unwrap()).unwrap(),
        b"RIFF"
    );
    pass(600).await;
    assert_eq!(log.stops.load(Ordering::SeqCst), 0, "a lease holds it");
    drop(lease);
    pass(61).await;
    assert_eq!(log.stops.load(Ordering::SeqCst), 1);
    speak(&sidecar).await.unwrap();
    assert_eq!(log.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_crash_is_restarted_after_a_backoff() {
    let (sidecar, log, _dir) = sidecar();
    log.crash.store(true, Ordering::SeqCst);
    assert!(matches!(speak(&sidecar).await, Err(SidecarError::Stopped)));
    assert!(matches!(
        speak(&sidecar).await,
        Err(SidecarError::BackingOff(_))
    ));
    pass(3).await;
    speak(&sidecar).await.unwrap();
    assert_eq!(log.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn dropping_a_job_cancels_it() {
    let (sidecar, log, _dir) = sidecar();
    log.hang.store(true, Ordering::SeqCst);
    let dropped = tokio::time::timeout(Duration::from_secs(5), speak(&sidecar)).await;
    assert!(dropped.is_err());
    pass(1).await;
    assert_eq!(log.cancels.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_model_needing_room_stops_an_idle_sidecar_and_adds_to_other_holders() {
    let supervisor = supervisor(10, 0, vec![model("m", 6)]);
    let (sidecar, log, _dir) = sidecar();
    sidecar.attach(&supervisor);
    supervisor.set_side_load_for("whisper", 100 * MIB, 0);
    speak(&sidecar).await.unwrap();
    assert_eq!(
        supervisor.side_load(),
        (5 * GIB + 100 * MIB, 0),
        "holders add up"
    );
    supervisor.acquire("m", "s/root").await.map(drop).unwrap();
    assert_eq!(log.stops.load(Ordering::SeqCst), 1);
    assert_eq!(supervisor.side_load(), (100 * MIB, 0));
}

#[tokio::test]
async fn a_busy_sidecar_is_not_stopped_to_make_room() {
    let (sidecar, log, _dir) = sidecar();
    let lease = sidecar.lease();
    speak(&sidecar).await.unwrap();
    sidecar.yield_now();
    assert_eq!(log.stops.load(Ordering::SeqCst), 0);
    drop(lease);
    assert!(sidecar.stop_if_unused());
}
