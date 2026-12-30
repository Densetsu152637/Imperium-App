use std::time::Duration;

use imperium_api::LocalModels;
use imperium_config::{Config, Layer, Source};
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::Gpu;
use imperium_local::scan::LocalModel;
use imperium_local::supervisor::{LaunchFuture, LaunchSpec, Launcher, Server};
use imperium_protocol::session::SessionEvent;

use super::*;

#[test]
fn a_server_never_starts_docker_mode_vllm() {
    use imperium_local::vllm_env::{DEFAULT_COMMAND, Launch};
    let docker = || Launch::Docker {
        docker: PathBuf::from("docker"),
        image: "vllm/vllm-openai:v0.11.0".into(),
    };
    assert_eq!(
        vllm_launch(docker(), true),
        Launch::Command(PathBuf::from(DEFAULT_COMMAND))
    );
    assert_eq!(vllm_launch(docker(), false), docker());
    let command = Launch::Command(PathBuf::from("/opt/vllm/bin/vllm"));
    assert_eq!(vllm_launch(command.clone(), true), command);
}

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug)]
struct FakeLauncher;

struct FakeServer(String);

impl Server for FakeServer {
    fn base_url(&self) -> &str {
        &self.0
    }
}

impl Launcher for FakeLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            Ok(
                Box::new(FakeServer(format!("http://fake/{}/v1", spec.model_id)))
                    as Box<dyn Server>,
            )
        })
    }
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

fn settings(table: &str) -> Settings {
    Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("u".into()), table.parse().unwrap()),
    ])
    .settings()
    .unwrap()
}

#[test]
fn cpu_lane_pins_come_from_the_model_table() {
    let settings = settings(
        r#"
        [[models.catalog]]
        id = "critic"
        spec = "llamacpp:qwen3-30b"
        location = "local"
        tier = "strong"
        placement = "cpu"
        parallel = 2
        context = 32768
        max_wait_s = 7200

        [[models.catalog]]
        id = "lane"
        spec = "llamacpp:consul"
        location = "local"
        tier = "strong"
        placement = "cpu"

        [[models.catalog]]
        id = "coder"
        spec = "llamacpp:coder"
        location = "local"
        tier = "standard"
        "#,
    );
    assert_eq!(
        cpu_pins(&settings),
        HashMap::from([
            (
                "qwen3-30b".to_string(),
                CpuLane {
                    slots: 2,
                    context: Some(32768),
                    max_wait_s: Some(7200),
                }
            ),
            ("consul".to_string(), CpuLane::default()),
        ])
    );
}

#[tokio::test]
async fn cpu_lane_listing_reports_the_lane_and_the_measured_speed() {
    let hardware = Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 24 * GIB,
            vram_free_bytes: 24 * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        cpu_cores: 16,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let settings = settings("");
    let supervisor = Supervisor::start(
        vec![model("coder", 6), model("critic", 18)],
        settings.runtime.llamacpp.clone(),
        Runtimes::default(),
        &hardware,
        Arc::new(FakeLauncher),
    );
    supervisor.set_cpu_pinned(HashMap::from([("critic".to_string(), CpuLane::default())]));
    let runtime = LocalRuntime {
        residency: ResidencyController::new(&supervisor, None),
        supervisor: Arc::clone(&supervisor),
        scanned: Mutex::new((Vec::new(), Vec::new())),
        hardware,
        server: Arc::new(Mutex::new(("cpu".into(), PathBuf::from("llama-server")))),
        launcher: None,
        vllm_available: VLLM_NATIVE,
        cursus_data: None,
        tuning: Arc::new(tune::Tuning::new(None)),
        support: Arc::default(),
    };
    let row = |listing: &LocalModelListResult, id: &str| {
        listing
            .models
            .iter()
            .find(|row| row.id == id)
            .cloned()
            .unwrap()
    };

    let listing = runtime.listing();
    let (coder, critic) = (row(&listing, "coder"), row(&listing, "critic"));
    assert_eq!(coder.placement, "gpu");
    assert!(!coder.cpu_lane);
    assert_eq!(
        (critic.placement.as_str(), critic.gpu_layers),
        ("cpu", Some(0))
    );
    assert!(critic.cpu_lane);
    assert_eq!(critic.slots, 1, "a lane serves one call at a time");
    assert_eq!(
        coder.slots,
        settings.runtime.llamacpp.default_launch().slots,
        "a model without settings gets the default slots, not `parallel`"
    );
    // The default context is `auto`: a model whose header does not say what it was trained
    // for gets a modest ceiling, and the default `initial_pool = "auto"` starts the pool at
    // that ceiling, so one agent never makes it grow.
    assert!(coder.context_auto);
    assert_eq!(
        (coder.context, coder.pool_tokens, coder.pool_reserved_tokens),
        (
            Some(imperium_local::context::UNKNOWN_TRAINED_CONTEXT),
            imperium_local::context::UNKNOWN_TRAINED_CONTEXT,
            0
        )
    );
    assert_eq!((coder.tokens_per_s, critic.tokens_per_s), (None, None));

    // A call that finished on the lane: 120 tokens generated over 10 s.
    let lease = supervisor.acquire("critic", "reviewer").await.unwrap();
    supervisor.record_throughput("critic", 120, Duration::from_secs(10));
    drop(lease);
    let listing = runtime.listing();
    let critic = row(&listing, "critic");
    assert!(critic.loaded);
    assert_eq!(critic.tokens_per_s, Some(12.0));
    assert_eq!(row(&listing, "coder").tokens_per_s, None);
}

#[tokio::test]
async fn a_hugging_face_folder_without_vllm_gets_the_exact_unavailable_message() {
    let hardware = Hardware {
        gpus: Vec::new(),
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        cpu_cores: 16,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let supervisor = Supervisor::start(
        Vec::new(),
        settings("").runtime.llamacpp.clone(),
        Runtimes::default(),
        &hardware,
        Arc::new(FakeLauncher),
    );
    let runtime = LocalRuntime {
        residency: ResidencyController::new(&supervisor, None),
        supervisor,
        scanned: Mutex::new((Vec::new(), Vec::new())),
        hardware,
        server: Arc::new(Mutex::new(("cpu".into(), PathBuf::from("llama-server")))),
        launcher: None,
        vllm_available: false,
        cursus_data: None,
        tuning: Arc::new(tune::Tuning::new(None)),
        support: Arc::default(),
    };
    let mut folder = model("folder", 6);
    folder.format = Format::Safetensors;
    let expected = if cfg!(windows) {
        "vLLM, which serves Hugging Face folders, runs inside WSL2 on Windows: run `imperium runtime vllm setup --wsl`, or use a GGUF build of this model"
    } else {
        "vLLM, which serves Hugging Face folders, runs on Linux or WSL2 only; use a GGUF build of this model here"
    };
    assert_eq!(runtime.model_problem(&folder).as_deref(), Some(expected));

    // The listing flags a model whose refusals were removed, with the reason, and no other.
    for (id, flag) in [
        (
            "Qwen4-35B-A3B-abliterated-UD-Q3_K_XL",
            Some("the file name says \"abliterated\""),
        ),
        (
            "Qwen3.5-9B-Uncensored-HauhauCS-Aggressive-Q8_0",
            Some("the file name says \"uncensored\""),
        ),
        ("Qwen4-35B-A3B-UD-Q3_K_XL", None),
        ("Qwen3.5-9B-Q8_0", None),
    ] {
        runtime.supervisor.set_models(vec![model(id, 6)]);
        let row = runtime.listing().models.remove(0);
        assert_eq!(row.refusals_removed.as_deref(), flag, "{id}");
    }
}

/// A machine with one 24 GB GPU.
fn gpu_machine() -> Hardware {
    Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 24 * GIB,
            vram_free_bytes: 24 * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        cpu_cores: 16,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    }
}

fn runtime_of(models: Vec<LocalModel>) -> LocalRuntime {
    let hardware = gpu_machine();
    let supervisor = Supervisor::start(
        models,
        settings("").runtime.llamacpp.clone(),
        Runtimes::default(),
        &hardware,
        Arc::new(FakeLauncher),
    );
    LocalRuntime::with_supervisor(supervisor, hardware)
}

/// The Qwen4 model file whose tokenizer llama.cpp learned in b12969.
fn qwen4(id: &str) -> LocalModel {
    let mut qwen4 = model(id, 6);
    qwen4.info.architecture = Some("qwen4exp".into());
    qwen4.info.pre_tokenizer = Some("qwen4".into());
    qwen4
}

#[tokio::test]
async fn a_model_llama_cpp_is_too_old_for_is_listed_off_with_the_remedy() {
    let runtime = runtime_of(vec![qwen4("qwen4"), model("coder", 6)]);
    let on = settings("[models.local]\nenabled = true\n");
    let rows = |build: u64| {
        runtime.supervisor.mark_support(Some(build));
        runtime.listing_with(&on).models
    };
    let old = rows(12_180);
    assert_eq!(
        old[0].problem.as_deref(),
        Some(
            "needs llama.cpp b12969 (commit 74e7f4465) or newer with the qwen4 tokenizer; run \
             `imperium runtime update`"
        )
    );
    assert!(!old[0].enabled);
    assert!(old[0].own_enabled, "the user's own switch is left alone");
    assert_eq!((old[1].problem.as_ref(), old[1].enabled), (None, true));

    let new = rows(12_969);
    assert_eq!((new[0].problem.as_ref(), new[0].enabled), (None, true));
}

#[test]
fn each_placement_has_its_label() {
    let hardware = gpu_machine();
    let placed = |gpu_layers: u32, all: bool, moe: u32| Placement {
        gpu_layers,
        all_layers_on_gpu: all,
        vram_bytes: 0,
        ram_bytes: 0,
        required_bytes: 0,
        cpu_moe_layers: moe,
    };
    for (placement, label) in [
        (Some(placed(u32::MAX, true, 0)), "gpu"),
        (Some(placed(u32::MAX, true, 12)), "gpu (experts in RAM)"),
        (Some(placed(20, false, 12)), "gpu (experts in RAM)"),
        (Some(placed(20, false, 0)), "partial"),
        (Some(placed(0, false, 0)), "cpu"),
        (Some(placed(0, false, 12)), "cpu"),
        (None, "none"),
    ] {
        assert_eq!(placement_name(placement.as_ref(), &hardware), label);
    }
}

#[tokio::test]
async fn a_row_with_experts_in_ram_says_so_and_counts_the_layers() {
    // 40 GiB of weights, 30 of them experts: the rest fits the 24 GB GPU.
    let mut moe = model("moe", 40);
    moe.info.expert_layer_bytes = vec![30 * GIB / 32; 32];
    let runtime = runtime_of(vec![moe, model("dense", 6)]);
    let rows = runtime.listing().models;
    assert_eq!(rows[0].placement, "gpu (experts in RAM)");
    assert!(rows[0].cpu_moe_layers.is_some_and(|layers| layers > 0));
    assert_eq!(rows[1].placement, "gpu");
    assert_eq!(rows[1].cpu_moe_layers, None);
}

/// A daemon with local models on, whose default model is the Qwen4 one.
fn daemon_defaulting_to_qwen4(home: &Path) -> Arc<crate::DaemonState> {
    let paths = Paths::under(home);
    let default = serde_json::json!("llamacpp:qwen4");
    imperium_config::set_user_setting(&paths, "models.default", &default, []).unwrap();
    let settings =
        settings("[models]\ndefault = \"llamacpp:qwen4\"\n[models.local]\nenabled = true\n");
    let runtime = runtime_of(vec![qwen4("qwen4"), model("coder", 6)]);
    crate::DaemonState::new(paths, settings, Some(runtime))
}

fn saved_default(home: &Path) -> Option<String> {
    imperium_config::load(&Paths::under(home), None, [])
        .unwrap()
        .settings()
        .unwrap()
        .models
        .default
}

#[tokio::test]
async fn an_unsupported_default_stays_set_and_is_skipped_until_it_can_run() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon_defaulting_to_qwen4(home.path());
    let supervisor = Arc::clone(&state.local_runtime().unwrap().supervisor);
    let check = |state: &Arc<crate::DaemonState>| {
        state.report_unsupported_default();
        let listing = state.local_models();
        assert_eq!(listing.default_model.as_deref(), Some("llamacpp:qwen4"));
        assert_eq!(
            saved_default(home.path()).as_deref(),
            Some("llamacpp:qwen4")
        );
        listing.default_notice
    };
    let resolved = |state: &Arc<crate::DaemonState>| state.resolve_model(None).map(|m| m.spec);

    supervisor.mark_support(Some(12_969));
    assert_eq!(check(&state), None);
    assert_eq!(resolved(&state).unwrap(), "llamacpp:qwen4");

    // A rollback to an older llama.cpp.
    supervisor.mark_support(Some(12_180));
    let notice = check(&state).unwrap();
    assert!(notice.contains("llamacpp:qwen4"), "{notice}");
    assert!(notice.contains("b12969"), "{notice}");
    assert!(notice.contains("setting is kept"), "{notice}");
    let error = resolved(&state).unwrap_err().to_string();
    assert!(error.contains("llamacpp:qwen4"), "{error}");
    assert!(error.contains("b12969"), "{error}");
    // A model named for the session is not replaced.
    let named = state.resolve_model(Some("llamacpp:qwen4")).unwrap();
    assert_eq!(named.spec, "llamacpp:qwen4");

    // After a restart: a new daemon on the same files.
    let restarted = daemon_defaulting_to_qwen4(home.path());
    let fresh = Arc::clone(&restarted.local_runtime().unwrap().supervisor);
    fresh.mark_support(Some(12_180));
    assert!(check(&restarted).is_some());
    assert!(resolved(&restarted).is_err());

    // The runtime is updated: the default is used again, with nothing done.
    fresh.mark_support(Some(12_969));
    assert_eq!(check(&restarted), None);
    assert_eq!(resolved(&restarted).unwrap(), "llamacpp:qwen4");
}

#[tokio::test]
async fn a_session_skips_an_unsupported_default_and_never_takes_a_cloud_model() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let settings = settings(
        "[models]\ndefault = \"llamacpp:qwen4\"\n[models.local]\nenabled = true\n\
         [endpoints.cloud]\nbase_url = \"http://127.0.0.1:9\"\n\
         [[models.catalog]]\nid = \"big\"\nspec = \"cloud:big\"\ntier = \"strong\"\nlocation = \"cloud\"\n",
    );
    let runtime = runtime_of(vec![qwen4("qwen4"), model("coder", 6)]);
    let state = crate::DaemonState::new(paths, settings, Some(runtime));
    state
        .local_runtime()
        .unwrap()
        .supervisor
        .mark_support(Some(12_180));
    let project = tempfile::tempdir().unwrap();
    let wait = || crate::SessionOptions {
        may_wait_for_model: true,
        ..crate::SessionOptions::default()
    };
    let told = |mut events: tokio::sync::broadcast::Receiver<
        imperium_protocol::session::AgentEvent,
    >| async move {
        let mut seen = Vec::new();
        while let Ok(Ok(event)) =
            tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        {
            if let SessionEvent::Notice { message } = event.event
                && message.contains("default model")
            {
                seen.push(message);
            }
        }
        seen
    };

    let (first, events) = state
        .create_session_with(project.path().to_str().unwrap(), None, wait())
        .unwrap();
    assert_eq!(first.model(), None);
    let notices = told(events).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("llamacpp:qwen4"), "{notices:?}");
    assert!(notices[0].contains("b12969"), "{notices:?}");

    // Told once since this daemon started.
    let (second, events) = state
        .create_session_with(project.path().to_str().unwrap(), None, wait())
        .unwrap();
    assert_eq!(second.model(), None);
    assert_eq!(told(events).await, Vec::<String>::new());

    // A session that cannot wait is refused with the reason.
    let path = project.path().to_str().unwrap();
    let Err(refused) = state.create_session_with(path, None, crate::SessionOptions::default())
    else {
        panic!("no session without a model");
    };
    let refused = refused.to_string();
    assert!(refused.contains("b12969"), "{refused}");
}

#[tokio::test]
async fn a_model_with_a_problem_is_refused_as_the_default() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon_defaulting_to_qwen4(home.path());
    let refuse = |key: &str, model: &str| {
        refuse_unusable_default(&state, key, &serde_json::json!(model)).map_err(|e| e.message)
    };
    let supervisor = Arc::clone(&state.local_runtime().unwrap().supervisor);
    supervisor.mark_support(Some(12_180));
    for named in ["llamacpp:qwen4", "qwen4"] {
        let error = refuse("models.default", named).unwrap_err();
        assert!(error.contains("not made the default"), "{error}");
        assert!(error.contains("imperium runtime update"), "{error}");
    }
    assert_eq!(refuse("models.default", "llamacpp:coder"), Ok(()));
    assert_eq!(refuse("models.other", "llamacpp:qwen4"), Ok(()));
    supervisor.mark_support(Some(12_969));
    assert_eq!(refuse("models.default", "llamacpp:qwen4"), Ok(()));
}
