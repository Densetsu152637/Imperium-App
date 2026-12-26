//! Fakes, fixtures and helpers shared by the test sections.

use axum::Router;
use axum::routing::post;
use imperium_api::LocalRequest;
use imperium_config::{ContextLimit, LlamaCppSettings, LocalModelSettings};
use imperium_engine::ResolvedModel;
use imperium_local::gguf::GgufInfo;
use imperium_local::hardware::{Gpu, Hardware};
use imperium_local::scan::{Format, LocalModel};
use imperium_local::supervisor::{
    KvTokensFuture, LaunchFuture, LaunchSpec, Launcher, Runtimes, Server, StopFuture, Supervisor,
};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub(crate) const GIB: u64 = 1024 * 1024 * 1024;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

/// What the fake servers were asked to do.
#[derive(Debug, Default)]
pub(crate) struct Log {
    /// `(model, arguments)` of each launch.
    pub(crate) launched: Mutex<Vec<(String, String)>>,
    pub(crate) stopped: Mutex<Vec<String>>,
    /// How long a launch takes, in milliseconds.
    pub(crate) launch_ms: AtomicU32,
    /// The tokens the servers report their slots hold in the KV cache.
    pub(crate) cached_tokens: AtomicU32,
}

impl Log {
    pub(crate) fn launches(&self, model: &str) -> usize {
        lock(&self.launched)
            .iter()
            .filter(|(id, _)| id == model)
            .count()
    }

    /// The arguments of the latest launch of `model`.
    pub(crate) fn args(&self, model: &str) -> String {
        lock(&self.launched)
            .iter()
            .rev()
            .find(|(id, _)| id == model)
            .map(|(_, args)| args.clone())
            .unwrap_or_default()
    }

    pub(crate) fn stopped(&self) -> Vec<String> {
        lock(&self.stopped).clone()
    }
}

pub(crate) fn sse(chunk: serde_json::Value) -> String {
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#
    )
}

/// Serves chat completions: two writes that need approval, then a reply.
pub(crate) async fn serve(calls: Arc<AtomicUsize>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                let body = match n {
                    0 | 1 => sse(serde_json::json!({"choices":[{"delta":{"tool_calls":[{
                        "index":0,"id":"c","function":{"name":"write_file",
                        "arguments":format!(r#"{{"path":"f{n}.txt","content":"x"}}"#)}}]}}]})),
                    _ => sse(serde_json::json!({"choices":[{"delta":{"content":"done"}}]})),
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

#[derive(Debug)]
pub(crate) struct FakeLauncher {
    pub(crate) log: Arc<Log>,
    pub(crate) calls: Arc<AtomicUsize>,
}

pub(crate) struct Running {
    pub(crate) model: String,
    pub(crate) url: String,
    pub(crate) log: Arc<Log>,
}

impl Server for Running {
    fn base_url(&self) -> &str {
        &self.url
    }

    fn kv_tokens(&self) -> KvTokensFuture<'_> {
        let tokens = u64::from(self.log.cached_tokens.load(Ordering::SeqCst));
        Box::pin(async move { Some(tokens) })
    }

    fn stop(&self) -> StopFuture<'_> {
        Box::pin(async move { lock(&self.log.stopped).push(self.model.clone()) })
    }
}

impl Launcher for FakeLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            lock(&self.log.launched).push((spec.model_id.clone(), spec.args().join(" ")));
            let delay = u64::from(self.log.launch_ms.load(Ordering::SeqCst));
            tokio::time::sleep(Duration::from_millis(delay)).await;
            Ok(Box::new(Running {
                model: spec.model_id.clone(),
                url: serve(Arc::clone(&self.calls)).await,
                log: Arc::clone(&self.log),
            }) as Box<dyn Server>)
        })
    }
}

/// A small model: 8 KiB of KV cache per token.
pub(crate) fn model(id: &str, format: Format) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.gguf")),
        parts: 1,
        size_bytes: 6 * GIB,
        info: GgufInfo {
            block_count: Some(8),
            embedding_length: Some(1024),
            head_count: Some(8),
            head_count_kv: Some(2),
            ..GgufInfo::default()
        },
        mmproj: None,
        repo: None,
        format,
    }
}

pub(crate) fn settings() -> LlamaCppSettings {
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
        slots: None,
        pool_tokens: None,
        initial_pool: imperium_config::ContextLimit::Tokens(imperium_config::INITIAL_POOL_TOKENS),
        flash_attn: "auto".into(),
        max_output_tokens: 256,
        models: BTreeMap::new(),
        max_thinking_tokens: 4096,
        ram_headroom_mb: 0,
        cache_ram_mb: 0,
        swap_cache_mb: 0,
        min_residency_s: 0,
        max_swaps_per_min: 100,
        swap_gain: 2.0,
        gpu_rebalance: true,
        max_wait_s: 600,
        extra_args: Vec::new(),
    }
}

pub(crate) fn start_with(
    models: Vec<LocalModel>,
    settings: LlamaCppSettings,
    vram_gib: u64,
    runtimes: Runtimes,
) -> (Arc<Supervisor>, Arc<Log>) {
    let log = Arc::new(Log::default());
    let hardware = Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: vram_gib * GIB,
            vram_free_bytes: vram_gib * GIB,
            driver: None,
        }],
        ram_total_bytes: 0,
        ram_available_bytes: 0,
        cpu_cores: 8,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let launcher = Arc::new(FakeLauncher {
        log: Arc::clone(&log),
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let supervisor = Supervisor::start(models, settings, runtimes, &hardware, launcher);
    (supervisor, log)
}

/// Models `a`, `b` and `c` that fit a 64 GiB GPU together.
pub(crate) fn start(settings: LlamaCppSettings) -> (Arc<Supervisor>, Arc<Log>) {
    let models = ["a", "b", "c"]
        .map(|id| model(id, Format::Gguf))
        .into_iter()
        .map(|mut model| {
            model.size_bytes = GIB;
            model
        })
        .collect();
    start_with(models, settings, 64, Runtimes::default())
}

pub(crate) fn small(prompt_tokens: u32) -> LocalRequest {
    LocalRequest {
        prompt_tokens: Some(prompt_tokens),
        ..LocalRequest::default()
    }
}

pub(crate) fn only(id: &str, own: LocalModelSettings) -> BTreeMap<String, LocalModelSettings> {
    BTreeMap::from([(id.to_string(), own)])
}

pub(crate) fn local_model(model: &str) -> ResolvedModel {
    ResolvedModel {
        spec: format!("llamacpp:{model}"),
        endpoint: Endpoint {
            base_url: String::new(),
            api_key: None,
        },
        model: model.into(),
        pricing: None,
        local: true,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

pub(crate) async fn next_event(
    events: &mut tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
) -> SessionEvent {
    let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("an event within 10 s")
        .unwrap()
        .event;
    // A failed turn will send nothing more: say why now instead of timing out.
    if let SessionEvent::TurnFailed { message, .. } = &event {
        panic!("the turn failed: {message}");
    }
    event
}

/// A model trained for 256k tokens with an `auto` context, 1 GiB of weights, on a GPU of
/// `vram_gib`.
pub(crate) fn start_auto(vram_gib: u64) -> (Arc<Supervisor>, Arc<Log>) {
    let mut settings = settings();
    settings.context = ContextLimit::Auto;
    settings.max_output_tokens = 1000;
    let mut a = model("a", Format::Gguf);
    a.size_bytes = GIB;
    a.info.context_length = Some(262_144);
    start_with(vec![a], settings, vram_gib, Runtimes::default())
}

/// [`start_auto`] with replies uncapped, as an agent's calls are: each call reserves 8192 tokens
/// for its reply beside its prompt.
pub(crate) fn start_agent() -> (Arc<Supervisor>, Arc<Log>) {
    let mut settings = settings();
    settings.context = ContextLimit::Auto;
    settings.max_output_tokens = 0;
    let mut a = model("a", Format::Gguf);
    a.size_bytes = GIB;
    a.info.context_length = Some(262_144);
    start_with(vec![a], settings, 64, Runtimes::default())
}

/// A 16 GB card with 8 GB free (other apps hold the rest) and 32 GB of RAM.
pub(crate) fn half_used_16gb_card(
    models: Vec<LocalModel>,
    settings: LlamaCppSettings,
) -> (Arc<Supervisor>, Arc<Log>) {
    let log = Arc::new(Log::default());
    let hardware = Hardware {
        gpus: vec![Gpu {
            name: "RTX 5080".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 16 * GIB,
            vram_free_bytes: 8 * GIB,
            driver: None,
        }],
        ram_total_bytes: 32 * GIB,
        ram_available_bytes: 32 * GIB,
        cpu_cores: 16,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    };
    let launcher = Arc::new(FakeLauncher {
        log: Arc::clone(&log),
        calls: Arc::new(AtomicUsize::new(0)),
    });
    let supervisor = Supervisor::start(models, settings, Runtimes::default(), &hardware, launcher);
    (supervisor, log)
}

/// Qwen3-4B-Instruct-2507 Q4_K_M: 36 layers, 8 KV heads of 128, about 2.5 GB.
pub(crate) fn qwen3_4b() -> LocalModel {
    let mut qwen = model("qwen3-4b", Format::Gguf);
    qwen.size_bytes = 2_500_000_000;
    qwen.info = GgufInfo {
        block_count: Some(36),
        embedding_length: Some(2560),
        head_count: Some(32),
        head_count_kv: Some(8),
        key_length: Some(128),
        value_length: Some(128),
        context_length: Some(262_144),
        ..GgufInfo::default()
    };
    qwen
}

/// The pinned shape of the report: 8 slots x 40960 tokens in one pool, q4_0 keys and values.
pub(crate) fn pinned_pool(settings: &mut LlamaCppSettings, id: &str) {
    settings.models = only(
        id,
        LocalModelSettings {
            context: Some(40_960.into()),
            pool_tokens: Some(8 * 40_960),
            slots: Some(8),
            cache_type_k: Some("q4_0".into()),
            cache_type_v: Some("q4_0".into()),
            ..LocalModelSettings::default()
        },
    );
}
