//! Backend selection and Cursus serving tests.

use super::*;

#[tokio::test]
async fn claims_of_another_session_count_as_busy() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let _turn = supervisor.attach("a", "first/root");
    drop(supervisor.acquire("a", "first/root").await.unwrap());
    let use_of = |requester: Option<&str>| {
        let state = lock(&supervisor.state);
        let users = lock(&supervisor.presence.users);
        let (residents, _) = supervisor.residents(&state, &users, None, requester);
        residents.into_iter().find(|r| r.id == "a").unwrap().use_
    };
    // The session's own claim can be outwaited; another session's never.
    assert_eq!(use_of(Some("first")), Use::Claimed);
    assert_eq!(use_of(Some("second")), Use::Busy);
    assert_eq!(use_of(None), Use::Busy);
    assert!(matches!(
        supervisor.availability_for("b", "first"),
        Availability::Swap { .. }
    ));
    assert_eq!(
        supervisor.availability_for("b", "second"),
        Availability::Unavailable
    );
    assert_eq!(supervisor.availability("b"), Availability::Unavailable);
}

#[test]
fn llama_server_shares_one_kv_pool() {
    let spec = LaunchSpec {
        estimate_bytes: 0,
        cpu_moe_layers: 0,
        draft: None,
        backend: Arc::new(LlamaCpp::default()),
        format: Format::Gguf,
        gpu_memory_utilization: 0.9,
        model_id: "m".into(),
        model_path: PathBuf::from("m.gguf"),
        mmproj: None,
        context: 8192,
        pool_tokens: 32768,
        slots: 4,
        gpu_layers: 20,
        cpu_only: false,
        cache_type_k: "q8_0".into(),
        cache_type_v: "q4_0".into(),
        flash_attn: "on".into(),
        cache_ram_mb: 1024,
        slot_save_path: None,
        extra_args: Vec::new(),
    };
    // The pool, the unified flag, the per-slot cap, the slots, and the idle-slot flag come
    // in this order, then the layers, the cache types, flash attention, and the prompt cache.
    assert_eq!(
        spec.args().join(" "),
        "--model m.gguf --host 127.0.0.1 --ctx-size 32768 --kv-unified \
         --kv-unified-per-slot 8192 --parallel 4 --no-cache-idle-slots --n-gpu-layers 20 \
         --cache-type-k q8_0 --cache-type-v q4_0 --flash-attn on --cache-ram 1024 --jinja"
    );
    // With the whole pool as the context the cap cannot bind, so it is left out.
    let whole = LaunchSpec {
        estimate_bytes: 0,
        context: 32768,
        ..spec.clone()
    };
    let args = whole.args().join(" ");
    assert!(!args.contains("--kv-unified-per-slot"), "{args}");
    assert!(
        args.contains("--ctx-size 32768 --kv-unified --parallel 4"),
        "{args}"
    );
    // vLLM takes the per-session context and the slots; it has no pool.
    let vllm = LaunchSpec {
        estimate_bytes: 0,
        backend: Arc::new(Vllm::default()),
        format: Format::Safetensors,
        ..spec
    };
    let args = vllm.args().join(" ");
    assert!(
        args.contains("--max-model-len 8192 --max-num-seqs 4"),
        "{args}"
    );
}

#[tokio::test]
async fn hugging_face_models_need_vllm() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut hf = model("hf", 2);
    hf.format = Format::Safetensors;
    let hardware = hardware();
    let without = Supervisor::start(
        vec![hf.clone()],
        settings(),
        Runtimes::default(),
        &hardware,
        launcher.clone(),
    );
    assert_eq!(without.availability("hf"), Availability::Unavailable);
    let with = Supervisor::start(
        vec![hf],
        settings(),
        Runtimes {
            vllm_available: true,
            ..Runtimes::default()
        },
        &hardware,
        launcher.clone(),
    );
    assert_eq!(with.availability("hf"), Availability::Fits);
    let lease = with.acquire("hf", "holder").await.unwrap();
    assert_eq!(lease.base_url, "http://fake/hf/v1");
    let launched = lock(&launcher.launched);
    assert_eq!(launched[0].0, "vllm");
    assert_eq!(launched[0].1[0], "serve");
}

/// A runtime that serves Hugging Face folders anywhere, splitting them like llama.cpp.
#[derive(Debug)]
struct Custom;

impl RuntimeBackend for Custom {
    fn id(&self) -> &str {
        "custom"
    }

    fn accepts(&self, format: Format) -> bool {
        format == Format::Safetensors
    }

    fn available(&self) -> bool {
        true
    }

    fn place(&self, footprint: Footprint, budget: Budget) -> Option<Placement> {
        crate::planner::place(footprint, budget)
    }

    fn gpu_memory_utilization(&self, _placement: &Placement, _budget: Budget) -> f64 {
        0.0
    }

    fn extra_args(&self) -> Vec<String> {
        vec!["--custom".into()]
    }

    fn launch_args(&self, spec: &LaunchSpec) -> Vec<String> {
        let mut args = vec!["run".into(), spec.model_id.clone()];
        args.extend(spec.extra_args.iter().cloned());
        args
    }
}

#[tokio::test]
async fn a_registered_backend_serves_the_formats_it_accepts() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut hf = model("hf", 2);
    hf.format = Format::Safetensors;
    // Ahead of the built-ins, where vLLM is unavailable.
    let mut backends: Vec<Arc<dyn RuntimeBackend>> = vec![Arc::new(Custom)];
    backends.extend(backend::builtin(&settings(), Runtimes::default()));
    let supervisor = Supervisor::with_backends(
        vec![hf, model("gguf", 2)],
        settings(),
        backends,
        &hardware(),
        launcher.clone(),
    );
    assert_eq!(supervisor.availability("hf"), Availability::Fits);
    drop(supervisor.acquire("hf", "holder").await.unwrap());
    drop(supervisor.acquire("gguf", "holder").await.unwrap());
    let launched = lock(&launcher.launched);
    assert_eq!(
        launched[0],
        (
            "custom".into(),
            vec!["run".into(), "hf".into(), "--custom".into()]
        )
    );
    assert_eq!(launched[1].0, "llamacpp");
}

fn cursus_model(id: &str) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.safetensors")),
        parts: 1,
        size_bytes: GIB / 2,
        info: GgufInfo {
            architecture: Some("looped".into()),
            context_length: Some(crate::cursus::CURSUS_MAX_CONTEXT),
            cursus: Some(crate::cursus::CursusShape {
                vocab: 32000,
                width: 512,
                heads: 8,
                kv_heads: 2,
                head_dim: 64,
                ff: 1408,
                middle_passes: 4,
                untied: false,
                window: None,
            }),
            ..GgufInfo::default()
        },
        mmproj: None,
        repo: None,
        format: Format::CursusSafetensors,
    }
}

#[tokio::test]
async fn a_cursus_model_is_served_by_one_cursus_server_with_one_slot_and_capped_replies() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = Supervisor::start(
        vec![cursus_model("princeps"), model("gguf", 2)],
        settings(),
        Runtimes {
            cursus_cuda: true,
            ..Runtimes::default()
        },
        &hardware(),
        launcher.clone(),
    );
    assert_eq!(supervisor.availability("princeps"), Availability::Fits);
    let first = supervisor.acquire("princeps", "emperor").await.unwrap();
    // cursus-server generates to the end of its context without a cap, and has no slots to pin.
    assert!(first.max_tokens.is_some());
    assert_eq!(first.slot, None);
    // One request at a time: a second caller (another profile) queues in Imperium.
    let waiting = tokio::time::timeout(
        Duration::from_millis(200),
        supervisor.acquire("princeps", "consul"),
    )
    .await;
    assert!(waiting.is_err(), "a second call got the only slot");
    drop(first);
    let second = supervisor.acquire("princeps", "consul").await.unwrap();
    assert!(second.max_tokens.is_some());
    drop(second);
    let launched = lock(&launcher.launched);
    assert_eq!(launched.len(), 1, "{launched:?}");
    let (runtime, args) = &launched[0];
    assert_eq!(runtime, backend::CURSUS);
    for pair in [
        ["--host", "127.0.0.1"],
        ["--parallel", "1"],
        ["--alias", "princeps"],
        ["--device", "cuda"],
        ["--ctx-size", "4096"],
    ] {
        assert!(args.windows(2).any(|w| w == pair), "{pair:?} in {args:?}");
    }
    // llama.cpp's global extra arguments are not passed to cursus-server.
    assert!(!args.iter().any(|arg| arg == "--kv-unified"), "{args:?}");
}

#[tokio::test]
async fn a_cursus_file_with_a_problem_is_listed_but_never_launched() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut broken = cursus_model("broken");
    broken.info.cursus = None;
    broken.info.load_problem = Some("its header is too large to read".into());
    let supervisor = Supervisor::start(
        vec![broken],
        settings(),
        Runtimes::default(),
        &hardware(),
        launcher.clone(),
    );
    assert_eq!(supervisor.models().len(), 1);
    let error = supervisor.acquire("broken", "a").await.unwrap_err();
    assert!(error.to_string().contains("too large"), "{error}");
    assert!(lock(&launcher.launched).is_empty());
}
