//! Speculative drafting tests.

use super::super::recovery_store::fixture::private_data;
use super::*;

/// `main` (6 GiB) with `small` (1 GiB) configured as its draft, on 10 GiB of VRAM.
fn drafting_supervisor(
    launcher: Arc<FakeLauncher>,
    models: Vec<LocalModel>,
    draft: &str,
) -> Arc<Supervisor> {
    let mut settings = settings();
    settings.models.insert(
        "main".into(),
        LocalModelSettings {
            draft_model: Some(draft.into()),
            draft_max: Some(8),
            draft_min: Some(2),
            draft_gpu_layers: Some(99),
            ..LocalModelSettings::default()
        },
    );
    Supervisor::start(models, settings, Runtimes::default(), &hardware(), launcher)
}

fn last_args(launcher: &FakeLauncher) -> String {
    let launched = lock(&launcher.launched);
    launched
        .last()
        .map(|(_, args)| args.join(" "))
        .unwrap_or_default()
}

#[test]
fn draft_flags_are_passed_only_when_a_draft_is_configured() {
    let spec = LaunchSpec {
        estimate_bytes: 0,
        cpu_moe_layers: 0,
        backend: Arc::new(LlamaCpp::default()),
        format: Format::Gguf,
        gpu_memory_utilization: 0.0,
        model_id: "m".into(),
        model_path: PathBuf::from("m.gguf"),
        mmproj: None,
        context: 4096,
        pool_tokens: 4096,
        slots: 1,
        gpu_layers: 99,
        cpu_only: false,
        cache_type_k: "f16".into(),
        cache_type_v: "f16".into(),
        flash_attn: "auto".into(),
        cache_ram_mb: 0,
        slot_save_path: None,
        draft: None,
        extra_args: vec!["--x".into()],
    };
    let plain = spec.args().join(" ");
    assert!(
        !plain.contains("draft") && !plain.contains("--spec-type"),
        "{plain}"
    );
    let drafted = LaunchSpec {
        estimate_bytes: 0,
        draft: Some(DraftSpec {
            path: PathBuf::from("d.gguf"),
            max: Some(8),
            min: Some(2),
            gpu_layers: Some(0),
        }),
        ..spec.clone()
    };
    let args = drafted.args().join(" ");
    assert!(
        args.ends_with(
            "--spec-draft-model d.gguf --spec-type draft-simple --spec-draft-n-max 8 \
             --spec-draft-n-min 2 --spec-draft-ngl 0 --x"
        ),
        "{args}"
    );
    // The environment cannot name a draft behind Imperium's back: llama.cpp's draft
    // variables are removed from every llama.cpp server, `LLAMA_ARG_SPEC_TYPE` too while
    // Imperium passes `--spec-type`.
    let drafted_env = backend::scrubbed_env(&drafted);
    assert!(
        drafted_env
            .iter()
            .any(|n| n == "LLAMA_ARG_SPEC_DRAFT_MODEL")
    );
    assert!(drafted_env.iter().any(|n| n == "LLAMA_ARG_SPEC_TYPE"));
    let plain_env = backend::scrubbed_env(&spec);
    assert!(
        plain_env
            .iter()
            .any(|n| n == "LLAMA_ARG_N_GPU_LAYERS_DRAFT")
    );
    assert!(!plain_env.iter().any(|n| n == "LLAMA_ARG_SPEC_TYPE"));
    // Any `LLAMA_ARG_SPEC_DRAFT_*` present goes, known to this build or not; others stay.
    let present = [
        "LLAMA_ARG_SPEC_DRAFT_SOMETHING_NEW",
        "LLAMA_ARG_HOST",
        "LLAMA_ARG_SPEC_NGRAM",
    ]
    .map(String::from);
    let names = backend::scrub_names(present, false);
    assert!(
        names
            .iter()
            .any(|n| n == "LLAMA_ARG_SPEC_DRAFT_SOMETHING_NEW")
    );
    assert!(
        !names
            .iter()
            .any(|n| n == "LLAMA_ARG_HOST" || n == "LLAMA_ARG_SPEC_NGRAM")
    );
    let vllm = LaunchSpec {
        estimate_bytes: 0,
        backend: Arc::new(Vllm::default()),
        ..spec.clone()
    };
    assert!(backend::scrubbed_env(&vllm).is_empty());
    // Unset parameters leave llama.cpp's own defaults.
    let bare = LaunchSpec {
        estimate_bytes: 0,
        draft: Some(DraftSpec {
            path: PathBuf::from("d.gguf"),
            max: None,
            min: None,
            gpu_layers: None,
        }),
        ..spec
    };
    let args = bare.args().join(" ");
    assert!(
        args.ends_with("--spec-draft-model d.gguf --spec-type draft-simple --x"),
        "{args}"
    );
}

#[test]
fn a_rescan_cannot_remove_a_draft_from_an_inventory_already_captured() {
    let mut main = model("main", 6);
    main.info.template_reasons = Some(true);
    let supervisor = drafting_supervisor(
        Arc::new(FakeLauncher::default()),
        vec![main.clone(), model("small", 1)],
        "small",
    );
    let with_draft = supervisor.footprint(&main);
    let with_placement = supervisor.estimate(&main);
    let previous = supervisor.inventory();

    main.info.template_reasons = Some(false);
    supervisor.set_models(vec![main.clone()]);
    let current = supervisor.inventory();
    let new = current.rows().next().unwrap();
    let old = previous.rows().next().unwrap();

    assert_eq!(old.reasoning, Some(true));
    assert_eq!(new.reasoning, Some(false));
    assert_eq!(old.footprint, with_draft);
    assert_eq!(old.estimate, with_placement);
    assert_eq!(new.footprint, supervisor.footprint(&main));
    assert_eq!(new.estimate, supervisor.estimate(&main));
    assert!(old.footprint.required_bytes() > new.footprint.required_bytes() + GIB);
}

#[tokio::test]
async fn a_usable_draft_is_launched_and_counted_in_the_memory_plan() {
    let launcher = Arc::new(FakeLauncher::default());
    let models = vec![model("main", 6), model("small", 1)];
    let drafted = drafting_supervisor(Arc::clone(&launcher), models.clone(), "small");
    let plain_launcher = Arc::new(FakeLauncher::default());
    let plain = Supervisor::start(
        models,
        settings(),
        Runtimes::default(),
        &hardware(),
        plain_launcher.clone(),
    );
    let main = drafted
        .models()
        .into_iter()
        .find(|m| m.id == "main")
        .unwrap();
    // The draft's weights, its KV cache and its buffers are part of what the model needs.
    let inventory = drafted.inventory();
    let row = inventory.rows().find(|row| row.model.id == "main").unwrap();
    assert_eq!(row.footprint, drafted.footprint(&main));
    assert_eq!(row.idle, drafted.placement_when_idle(&main));
    assert_eq!(row.estimate, drafted.estimate(&main));
    let extra = drafted.footprint(&main).required_bytes() - plain.footprint(&main).required_bytes();
    assert!(extra > GIB && extra < 3 * GIB, "{extra}");

    let _lease = drafted.acquire("main", "holder").await.unwrap();
    let args = last_args(&launcher);
    assert!(
        args.contains(
            "--spec-draft-model small.gguf --spec-type draft-simple --spec-draft-n-max 8 \
             --spec-draft-n-min 2 --spec-draft-ngl 99"
        ),
        "{args}"
    );
    let status = drafted.loaded().remove(0);
    assert_eq!(status.draft.as_deref(), Some("small"));
    assert_eq!(status.draft_notice, None);
    // The residency controller sees the draft's memory as the model's.
    let _plain_lease = plain.acquire("main", "holder").await.unwrap();
    assert!(!last_args(&plain_launcher).contains("--spec-draft-model"));
    let without = plain.loaded().remove(0);
    assert_eq!(
        status.vram_bytes - without.vram_bytes,
        extra,
        "loaded memory counts the draft"
    );
}

#[tokio::test]
async fn a_missing_or_incompatible_draft_loads_the_model_without_it_and_says_why() {
    for (draft, models, why) in [
        ("absent", vec![model("main", 6)], "not an installed model"),
        (
            "other",
            {
                let mut other = model("other", 1);
                other.info.tokenizer_model = Some("llama".into());
                let mut main = model("main", 6);
                main.info.tokenizer_model = Some("gpt2".into());
                vec![main, other]
            },
            "tokenizer",
        ),
        (
            "big-draft",
            // 3 GiB with its KV cache fits nowhere beside the 6 GiB model (no RAM to spill to).
            vec![model("main", 6), model("big-draft", 3)],
            "does not fit in memory beside the model",
        ),
    ] {
        let launcher = Arc::new(FakeLauncher::default());
        let supervisor = drafting_supervisor(Arc::clone(&launcher), models, draft);
        let main = supervisor
            .models()
            .into_iter()
            .find(|m| m.id == "main")
            .unwrap();
        // The notice is there before the model loads, for the settings view.
        let (used, notice) = supervisor.draft_state(&main, &supervisor.launch("main"));
        assert_eq!(used, None, "{draft}");
        assert!(
            notice.as_deref().unwrap().contains(why),
            "{draft}: {notice:?}"
        );
        let _lease = supervisor.acquire("main", "holder").await.unwrap();
        let args = last_args(&launcher);
        assert!(
            !args.contains("--spec-draft-model") && !args.contains("--spec-type"),
            "{draft}: {args}"
        );
        let status = supervisor.loaded().remove(0);
        assert_eq!(status.draft, None);
        assert!(status.draft_notice.unwrap().contains(why), "{draft}");
    }
}

fn big_machine() -> Hardware {
    Hardware {
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        ..hardware()
    }
}

/// Like [`drafting_supervisor`], on `hardware`, with the draft settings changed by `tweak`.
fn drafting_on(
    hardware: &Hardware,
    launcher: Arc<FakeLauncher>,
    models: Vec<LocalModel>,
    draft_settings: LocalModelSettings,
    context_auto: bool,
) -> Arc<Supervisor> {
    let mut settings = settings();
    if context_auto {
        settings.context = imperium_config::ContextLimit::Auto;
    }
    settings.models.insert("main".into(), draft_settings);
    Supervisor::start(models, settings, Runtimes::default(), hardware, launcher)
}

fn draft_of(id: &str) -> LocalModelSettings {
    LocalModelSettings {
        draft_model: Some(id.into()),
        ..LocalModelSettings::default()
    }
}

fn pair() -> Vec<LocalModel> {
    vec![model("main", 6), model("small", 1)]
}

fn plain_supervisor(hardware: &Hardware, models: Vec<LocalModel>) -> Arc<Supervisor> {
    Supervisor::start(
        models,
        settings(),
        Runtimes::default(),
        hardware,
        Arc::new(FakeLauncher::default()),
    )
}

fn the_main(supervisor: &Supervisor) -> LocalModel {
    supervisor
        .models()
        .into_iter()
        .find(|m| m.id == "main")
        .unwrap()
}

#[test]
fn a_pool_cut_to_fit_is_never_reported_as_no_context() {
    // A pool far larger than the GPU holds (as for a two-slot model with a 262144-token
    // pool): the placer cuts it, and the estimate must give back the tokens that fit, not
    // zero because the overhead of the whole pool was taken off the cut one.
    let mut llama = settings();
    llama.context = 131_072.into();
    llama.pool_tokens = Some(262_144);
    llama.slots = Some(2);
    llama.cache_type = "q8_0".into();
    let supervisor = plain_supervisor(&big_machine(), vec![model("main", 6)]);
    let supervisor = Supervisor::start(
        supervisor.models(),
        llama,
        Runtimes::default(),
        &big_machine(),
        Arc::new(FakeLauncher::default()),
    );
    let main = the_main(&supervisor);
    let (_, pool) = supervisor.estimate(&main).expect("the model fits");
    assert!(
        (context::MIN_WORKING_CONTEXT..262_144).contains(&pool),
        "pool {pool}"
    );
}

#[test]
fn the_dialog_estimate_is_for_the_pool_at_its_ceiling() {
    let mut llama = settings();
    llama.context = 32_768.into();
    let supervisor = Supervisor::start(
        vec![model("main", 2)],
        llama.clone(),
        Runtimes::default(),
        &big_machine(),
        Arc::new(FakeLauncher::default()),
    );
    let main = the_main(&supervisor);
    let (sized, footprint, _) = supervisor.config_estimate(&main, &llama.launch("main", None));
    assert!(
        sized.pool_max > sized.pool_tokens,
        "the pool starts below its ceiling ({} < {})",
        sized.pool_tokens,
        sized.pool_max
    );
    let per_token = main
        .info
        .kv_bytes_per_token_kv(
            crate::planner::cache_element_bytes("f16"),
            crate::planner::cache_element_bytes("f16"),
        )
        .unwrap();
    assert_eq!(footprint.kv_bytes, per_token * u64::from(sized.pool_max));
}

#[tokio::test]
async fn a_draft_the_server_refuses_twice_is_retried_without_and_then_left_out() {
    let launcher = Arc::new(FakeLauncher::default());
    launcher.refuse_drafts.store(true, Ordering::SeqCst);
    let supervisor = drafting_supervisor(Arc::clone(&launcher), pair(), "small");
    let lease = supervisor.acquire("main", "holder").await.unwrap();
    // The draft is tried twice (the first failure may be transient), then once without.
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
    let args = last_args(&launcher);
    assert!(!args.contains("--spec-draft-model"), "{args}");
    let status = supervisor.loaded().remove(0);
    assert_eq!(status.draft, None);
    let notice = status.draft_notice.unwrap();
    assert!(
        notice.contains("small") && notice.contains("did not start"),
        "{notice}"
    );
    // The next load goes straight to the launch without the draft ...
    drop(lease);
    supervisor.unload("main").await.unwrap();
    let _again = supervisor.acquire("main", "holder").await.unwrap();
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 4);
    drop(_again);
    supervisor.unload("main").await.unwrap();
    // ... until the settings change, which forgets the blame; so does a rescan.
    let main = the_main(&supervisor);
    let settings = |id: &str| BTreeMap::from([("main".to_string(), draft_of(id))]);
    supervisor.set_model_settings(settings("small"));
    let launch = supervisor.launch("main");
    assert_eq!(
        supervisor.draft_state(&main, &launch).0.as_deref(),
        Some("small")
    );
    launcher.refuse_drafts.store(true, Ordering::SeqCst);
    drop(supervisor.acquire("main", "holder").await.unwrap());
    assert_eq!(supervisor.draft_state(&main, &launch).0, None);
    supervisor.unload("main").await.unwrap();
    supervisor.set_models(pair());
    assert_eq!(
        supervisor.draft_state(&main, &launch).0.as_deref(),
        Some("small")
    );
}

#[tokio::test]
async fn a_transient_failure_with_a_draft_is_retried_with_the_draft() {
    let launcher = Arc::new(FakeLauncher::default());
    launcher.fail_first.store(1, Ordering::SeqCst);
    let supervisor = drafting_supervisor(Arc::clone(&launcher), pair(), "small");
    let lease = supervisor.acquire("main", "holder").await.unwrap();
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
    assert!(last_args(&launcher).contains("--spec-draft-model small.gguf"));
    let status = supervisor.loaded().remove(0);
    assert_eq!(status.draft.as_deref(), Some("small"));
    assert_eq!(status.draft_notice, None);
    // The draft was not blamed: the next load uses it again.
    drop(lease);
    supervisor.unload("main").await.unwrap();
    drop(supervisor.acquire("main", "holder").await.unwrap());
    assert!(last_args(&launcher).contains("--spec-draft-model small.gguf"));
}

#[tokio::test]
async fn a_model_that_fails_without_its_draft_too_does_not_blame_the_draft() {
    let launcher = Arc::new(FakeLauncher::default());
    launcher.fail_all.store(true, Ordering::SeqCst);
    let supervisor = drafting_supervisor(Arc::clone(&launcher), pair(), "small");
    let error = supervisor.acquire("main", "holder").await.unwrap_err();
    assert!(error.contains("refused"), "{error}");
    // The draft twice, then without it; all failed.
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
    launcher.fail_all.store(false, Ordering::SeqCst);
    drop(supervisor.acquire("main", "holder").await.unwrap());
    assert!(last_args(&launcher).contains("--spec-draft-model small.gguf"));
    assert_eq!(supervisor.loaded()[0].draft.as_deref(), Some("small"));
}

#[tokio::test]
async fn a_start_that_times_out_is_not_retried_and_does_not_blame_the_draft() {
    let launcher = Arc::new(FakeLauncher::default());
    launcher.time_out.store(true, Ordering::SeqCst);
    let supervisor = drafting_supervisor(Arc::clone(&launcher), pair(), "small");
    let error = supervisor.acquire("main", "holder").await.unwrap_err();
    assert!(error.contains("did not load"), "{error}");
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    launcher.time_out.store(false, Ordering::SeqCst);
    drop(supervisor.acquire("main", "holder").await.unwrap());
    assert!(last_args(&launcher).contains("--spec-draft-model small.gguf"));
}

#[tokio::test]
async fn a_server_that_runs_without_its_draft_is_noticed_and_its_memory_released() {
    let launcher = Arc::new(FakeLauncher::default());
    launcher.no_speculation.store(true, Ordering::SeqCst);
    let drafted = drafting_supervisor(Arc::clone(&launcher), pair(), "small");
    let plain = plain_supervisor(&hardware(), pair());
    let mut moves = drafted.moves();
    let lease = drafted.acquire("main", "holder").await.unwrap();
    // One start: llama-server came up, and said it does not speculate.
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    let status = drafted.loaded().remove(0);
    assert_eq!(status.draft, None);
    let notice = status.draft_notice.unwrap();
    assert!(notice.contains("without speculative decoding"), "{notice}");
    // What the plan reserved for the draft is given back.
    drop(plain.acquire("main", "holder").await.unwrap());
    let without = plain.loaded().remove(0);
    assert_eq!(
        (status.vram_bytes, status.ram_bytes),
        (without.vram_bytes, without.ram_bytes)
    );
    // The load's entry in the residency log says so.
    let load = moves.try_recv().unwrap();
    assert_eq!(load.action.name(), "load");
    assert!(
        load.detail
            .unwrap()
            .contains("without speculative decoding"),
        "the log says why"
    );
    // The next load leaves the draft out until the settings change.
    drop(lease);
    drafted.unload("main").await.unwrap();
    drop(drafted.acquire("main", "holder").await.unwrap());
    assert!(!last_args(&launcher).contains("--spec-draft-model"));
}

#[tokio::test]
async fn a_running_draft_is_named_in_the_residency_log() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = drafting_supervisor(Arc::clone(&launcher), pair(), "small");
    let mut moves = supervisor.moves();
    drop(supervisor.acquire("main", "holder").await.unwrap());
    let load = moves.try_recv().unwrap();
    assert!(load.detail.unwrap().contains("draft model small"));
}

#[test]
fn where_the_draft_sits_follows_its_gpu_layers_and_the_cpu_lane() {
    let hardware = big_machine();
    let plan = |settings: LocalModelSettings| {
        let supervisor = drafting_on(
            &hardware,
            Arc::new(FakeLauncher::default()),
            pair(),
            settings,
            false,
        );
        let main = the_main(&supervisor);
        let footprint = supervisor.footprint(&main);
        let (_, placement) = supervisor.plan_with(&main, &supervisor.launch("main"));
        (footprint, placement.unwrap(), supervisor)
    };
    // Unset layers: llama.cpp's auto, the whole draft on the GPU.
    let (footprint, placement, _) = plan(draft_of("small"));
    assert!(footprint.draft.bytes > GIB);
    assert_eq!(footprint.draft.ram_bytes, 0);
    assert!(placement.all_layers_on_gpu);
    let on_gpu = placement.vram_bytes;
    // 0 layers: the draft is in RAM and the GPU holds only the model.
    let (footprint, placement, _) = plan(LocalModelSettings {
        draft_gpu_layers: Some(0),
        ..draft_of("small")
    });
    assert_eq!(footprint.draft.ram_bytes, footprint.draft.bytes);
    assert_eq!(placement.ram_bytes, footprint.draft.bytes);
    assert_eq!(placement.vram_bytes, on_gpu - footprint.draft.bytes);
    // 8 of the draft's 32 layers: a quarter on the GPU, the rest of its weights and KV in RAM.
    let (footprint, placement, _) = plan(LocalModelSettings {
        draft_gpu_layers: Some(8),
        ..draft_of("small")
    });
    assert!(footprint.draft.ram_bytes > 0 && footprint.draft.ram_bytes < footprint.draft.bytes);
    assert_eq!(placement.ram_bytes, footprint.draft.ram_bytes);
    // On the CPU lane the draft follows the model into RAM.
    let (_, _, supervisor) = plan(draft_of("small"));
    supervisor.set_cpu_pinned(HashMap::from([("main".to_string(), CpuLane::default())]));
    let main = the_main(&supervisor);
    let footprint = supervisor.footprint(&main);
    assert_eq!(footprint.draft.ram_bytes, footprint.draft.bytes);
    let (_, placement) = supervisor.plan_with(&main, &supervisor.launch("main"));
    let placement = placement.unwrap();
    assert_eq!((placement.gpu_layers, placement.vram_bytes), (0, 0));
    assert!(placement.ram_bytes >= footprint.draft.bytes);
}

#[test]
fn the_context_ceiling_leaves_room_for_the_draft() {
    let drafted = drafting_on(
        &hardware(),
        Arc::new(FakeLauncher::default()),
        pair(),
        draft_of("small"),
        true,
    );
    let mut settings = settings();
    settings.context = imperium_config::ContextLimit::Auto;
    let plain = Supervisor::start(
        pair(),
        settings,
        Runtimes::default(),
        &hardware(),
        Arc::new(FakeLauncher::default()),
    );
    let (with, without) = (drafted.launch("main"), plain.launch("main"));
    assert!(with.context < without.context, "{with:?} {without:?}");
    assert!(with.context > 0);
}

#[test]
fn a_draft_that_would_push_the_models_layers_off_the_gpu_is_skipped() {
    // 8 GiB of weights and a 1 GiB pool fit the 10 GiB GPU alone; a draft beside them does
    // not, and there is RAM to spill to, so it would be the model's layers that move.
    let supervisor = drafting_on(
        &big_machine(),
        Arc::new(FakeLauncher::default()),
        vec![model("main", 8), model("small", 1)],
        draft_of("small"),
        false,
    );
    let main = the_main(&supervisor);
    let (used, notice) = supervisor.draft_state(&main, &supervisor.launch("main"));
    assert_eq!(used, None);
    assert!(
        notice.unwrap().contains("no longer fit on the GPU"),
        "the reason names the layers"
    );
    // Without the draft the model is wholly on the GPU.
    let (_, placement) = supervisor.plan_with(&main, &supervisor.launch("main"));
    assert!(placement.unwrap().all_layers_on_gpu);
}

#[tokio::test(start_paused = true)]
async fn an_automatically_loaded_parent_skips_a_paused_draft() {
    let dir = private_data();
    let launcher = Arc::new(FakeLauncher::default());
    let models = vec![model("main", 6), model("small", 1)];
    let supervisor = drafting_supervisor(launcher.clone(), models, "small");
    supervisor.use_recovery_store(dir.path());

    *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
    assert!(supervisor.acquire("small", "session/agent").await.is_err());
    *lock(&launcher.start_error) = None;
    drop(supervisor.acquire("main", "session/agent").await.unwrap());
    assert!(!last_args(&launcher).contains("--spec-draft-model"));
    let main = supervisor.loaded().remove(0);
    assert!(main.draft.is_none());
    assert!(
        main.draft_notice
            .unwrap()
            .contains("automatic loading is paused")
    );
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}
