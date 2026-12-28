//! Supervisor tests and the fakes they share.

use super::*;

mod backends;
mod balanced;
mod balanced_day;
mod balanced_failures;
mod balanced_room;
mod claims;
mod drafting;
mod loading;
mod logged_35b;
mod moe_sizing;
mod queue;
mod recovery;
mod residency;
mod tuned;

use crate::backend::{LlamaCpp, Vllm};
use crate::gguf::GgufInfo;
use crate::hardware::Gpu;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Default)]
struct FakeLauncher {
    launches: AtomicUsize,
    running: Arc<AtomicUsize>,
    /// The runtime id and arguments of each launch.
    launched: Mutex<Vec<(String, Vec<String>)>>,
    /// A server given a draft model refuses to start (an incompatible draft).
    refuse_drafts: std::sync::atomic::AtomicBool,
    start_error: Mutex<Option<String>>,
    unexplained_start: std::sync::atomic::AtomicBool,
    exit_reason: Arc<Mutex<Option<String>>>,
    /// A start with fewer layers' experts in RAM than this runs out of GPU memory.
    least_cpu_moe: AtomicU32,
    /// A start with a larger KV pool than this fails; 0 for no limit.
    most_pool: AtomicU32,
    /// Replies running now, as a test counts them, and the starts made while any ran.
    replies: AtomicUsize,
    starts_under_a_reply: AtomicUsize,
    /// Every start fails.
    fail_all: std::sync::atomic::AtomicBool,
    /// The next this many starts fail (a transient failure).
    fail_first: AtomicUsize,
    /// Every start runs out of time.
    time_out: std::sync::atomic::AtomicBool,
    /// The server starts but reports that it does not speculate.
    no_speculation: std::sync::atomic::AtomicBool,
}

struct FakeServer {
    url: String,
    running: Arc<AtomicUsize>,
    speculating: Option<bool>,
    exit_reason: Arc<Mutex<Option<String>>>,
}

impl Server for FakeServer {
    fn base_url(&self) -> &str {
        &self.url
    }

    fn exited(&self) -> Option<String> {
        lock(&self.exit_reason).clone()
    }

    fn speculating(&self) -> SpeculatingFuture<'_> {
        let answer = self.speculating;
        Box::pin(async move { answer })
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.running.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Launcher for FakeLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            self.launches.fetch_add(1, Ordering::SeqCst);
            lock(&self.launched).push((spec.backend.id().to_string(), spec.args()));
            if self.unexplained_start.load(Ordering::SeqCst) {
                return Err(LaunchError::unexplained_exit(
                    "the server exited before it was ready".into(),
                    "exit status: 1".into(),
                ));
            }
            if spec.cpu_moe_layers < self.least_cpu_moe.load(Ordering::SeqCst) {
                return Err(LaunchError::exited(
                    "could not start".into(),
                    "error loading model: unable to allocate CUDA0 buffer".into(),
                ));
            }
            if self.replies.load(Ordering::SeqCst) > 0 {
                self.starts_under_a_reply.fetch_add(1, Ordering::SeqCst);
            }
            let most_pool = self.most_pool.load(Ordering::SeqCst);
            if most_pool > 0 && spec.pool_tokens > most_pool {
                return Err(LaunchError::exited(
                    "could not start".into(),
                    "error loading model: the context could not be made".into(),
                ));
            }
            if let Some(reason) = lock(&self.start_error).clone() {
                return Err(LaunchError::exited("could not start".into(), reason));
            }
            if self.time_out.load(Ordering::SeqCst) {
                return Err(LaunchError::timed_out(
                    "the model did not load within 600 s".to_string(),
                ));
            }
            if self.fail_all.load(Ordering::SeqCst) {
                return Err(LaunchError::from("the server refused to start"));
            }
            let transient =
                self.fail_first
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                        left.checked_sub(1)
                    });
            if transient.is_ok() {
                return Err(LaunchError::from("the server exited while starting"));
            }
            if spec.draft.is_some() && self.refuse_drafts.load(Ordering::SeqCst) {
                return Err(LaunchError::from("draft vocabulary does not match"));
            }
            self.running.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(Box::new(FakeServer {
                url: format!("http://fake/{}/v1", spec.model_id),
                running: Arc::clone(&self.running),
                exit_reason: Arc::clone(&self.exit_reason),
                speculating: (spec.draft.is_some() && self.no_speculation.load(Ordering::SeqCst))
                    .then_some(false),
            }) as Box<dyn Server>)
        })
    }
}

/// A model of `gib` GiB of weights with 32 layers and a small KV cache.
pub(super) fn model(id: &str, gib: u64) -> LocalModel {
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
        max_wait_s: 600,
        extra_args: Vec::new(),
    }
}

/// 10 GiB of VRAM, no spare system memory.
fn hardware() -> Hardware {
    Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 10 * GIB,
            vram_free_bytes: 10 * GIB,
            driver: None,
        }],
        ram_total_bytes: 0,
        ram_available_bytes: 0,
        cpu_cores: 8,
        unified_memory: false,
        overridden: true,
        vram_overridden: false,
    }
}

/// Room for one 6 GiB model at a time.
fn supervisor(launcher: Arc<FakeLauncher>) -> Arc<Supervisor> {
    Supervisor::start(
        vec![model("a", 6), model("b", 6), model("huge", 40)],
        settings(),
        Runtimes::default(),
        &hardware(),
        launcher,
    )
}

#[tokio::test]
async fn an_effort_the_models_template_does_not_know_is_reported_as_the_one_sent() {
    use imperium_api::{Effort, LocalModels, TemplateEfforts};
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let refusing = |list: &str| {
        TemplateEfforts::declared(&format!(
            "{{% if reasoning_effort not in {list} %}}{{{{ raise_exception('no') }}}}{{% endif %}}"
        ))
    };
    let mut listing = model("listing", 1);
    listing.info.template_efforts = refusing("('xhigh', 'high', 'low', 'off')");
    let mut only_off = model("only-off", 1);
    only_off.info.template_efforts = refusing("('off',)");
    supervisor.set_models(vec![listing, only_off, model("free", 1)]);
    let sent = |id: &str| Effort::ALL.map(|effort| supervisor.effort_sent(id, effort));
    assert_eq!(sent("listing"), [None, Some("high".into()), None, None]);
    assert_eq!(
        sent("only-off"),
        Effort::ALL.map(|_| Some("default".into()))
    );
    assert_eq!(sent("free"), Effort::ALL.map(|_| None));
}
