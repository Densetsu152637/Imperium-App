//! Model downloads from Hugging Face: listing what a repository offers, download jobs running
//! in the background with `models.download_progress` notifications, and a rescan of the model
//! folders when one finishes so the model appears in `models.local`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use imperium_local::context::{CacheType, KvShape};
use imperium_local::hf::{
    Choice, HfError, Hub, RepoFile, Search, SearchSort, Weights, choose, default_variant,
    projectors,
};
use imperium_local::suggest::{Need, Ranked, Source};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    DownloadJob, HfCardParams, HfCardResult, HfFile, HfFilesParams, HfFilesResult, HfModelSummary,
    HfSearchParams, HfSearchResult, HfVariant, KvBytesPerToken, KvEstimate, LocalModelRow,
    MODEL_DOWNLOAD_PROGRESS, ModelDownloadParams, ModelRecommendParams, ModelRecommendResult,
    ModelRecommendation, ModelRemoveParams, ModelRemoveResult,
};
use serde::{Deserialize, Serialize};
use tokio::task::AbortHandle;

use crate::DaemonState;
use crate::hub_tags::{self, CardTags};

/// Progress notifications are sent at most this often per job, plus one as each file ends.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const DEFAULT_REVISION: &str = "main";

/// Free space kept on the download drive beyond what a download needs.
pub(crate) const DISK_MARGIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Search results a recommendation draws on, repositories whose files it lists in all, and
/// how many listings run at once.
const RECOMMEND_SEARCH: u32 = 30;
const RECOMMEND_LISTINGS: usize = 10;
const RECOMMEND_PARALLEL: usize = 3;
/// Curated repositories a recommendation lists before search results.
const RECOMMEND_CURATED: usize = 4;
/// The record of finished downloads in the data folder: what `models.remove` may delete.
const MANIFEST: &str = "model-downloads.json";
/// The KV layouts read from Hub GGUF headers, in the data folder, and the most kept.
const LAYOUTS: &str = "hub-kv-layouts.json";
const MAX_LAYOUTS: usize = 2000;

/// Download jobs since the daemon started.
#[derive(Debug, Default)]
pub struct Downloads {
    jobs: Mutex<Vec<Entry>>,
    next_id: AtomicU64,
    /// Serialises reads and writes of the manifest, and writes of the card tags' record
    /// ([`hub_tags`]).
    manifest: Mutex<()>,
    /// The layouts read from Hub headers ([`LAYOUTS`]), loaded on first use.
    layouts: Mutex<Option<std::collections::BTreeMap<String, Layout>>>,
}

/// What one GGUF header on the Hub says about the KV cache, kept by the file's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Layout {
    shape: Option<KvShape>,
    /// A mixture-of-experts model's experts, as a share of the tensor bytes.
    #[serde(default)]
    experts: Option<imperium_local::suggest::ExpertShare>,
    /// The context the model was trained for.
    trained: Option<u64>,
    /// Why there is no shape.
    reason: Option<String>,
}

/// One finished download, as the manifest records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Downloaded {
    /// `<runtime>:<id>`, as the job named it.
    model: String,
    repo: String,
    variant: String,
    /// The folder the files went in.
    dir: String,
    /// Paths relative to `dir`, as the repository names them.
    files: Vec<String>,
    size_bytes: u64,
}

#[derive(Debug)]
struct Entry {
    job: DownloadJob,
    /// Stops the job's task; `None` once it has ended.
    abort: Option<AbortHandle>,
}

impl Downloads {
    /// The bytes running jobs still have to write.
    fn coming(&self) -> u64 {
        self.lock()
            .iter()
            .filter(|entry| entry.job.state == "running")
            .map(|entry| entry.job.total_bytes.saturating_sub(entry.job.done_bytes))
            .sum()
    }

    /// Whether a job is downloading `repo`.
    pub(crate) fn running(&self, repo: &str) -> bool {
        self.lock()
            .iter()
            .any(|entry| entry.job.repo == repo && entry.job.state == "running")
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        // Every update is a single assignment, so the list stays consistent across a panic.
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every job, oldest first.
    pub fn list(&self) -> Vec<DownloadJob> {
        self.lock().iter().map(|entry| entry.job.clone()).collect()
    }

    /// Stops a running job, leaving its `.part` files to resume from. False when no running
    /// job has that id.
    pub fn cancel(&self, state: &DaemonState, job_id: &str) -> bool {
        let job = {
            let mut jobs = self.lock();
            let Some(entry) = jobs
                .iter_mut()
                .find(|entry| entry.job.job_id == job_id && entry.job.state == "running")
            else {
                return false;
            };
            if let Some(abort) = entry.abort.take() {
                abort.abort();
            }
            entry.job.state = "cancelled".into();
            entry.job.clone()
        };
        state.announce(MODEL_DOWNLOAD_PROGRESS, job);
        true
    }

    /// Runs `change` on a job; `None` when there is no such job.
    fn update<R>(&self, job_id: &str, change: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        let mut jobs = self.lock();
        let entry = jobs.iter_mut().find(|entry| entry.job.job_id == job_id)?;
        Some(change(entry))
    }
}

/// An RPC error for a Hub failure: the request's fault (a missing token, an unknown repository
/// or quantisation) or the network's.
fn rpc_error(error: HfError) -> ErrorObject {
    let code = match error {
        HfError::Http { .. } | HfError::Listing { .. } | HfError::Io(..) => codes::INTERNAL_ERROR,
        _ => codes::INVALID_PARAMS,
    };
    ErrorObject::new(code, error.to_string())
}

/// `<download_dir>/<owner>/<name>` for a repository id already checked by the Hub.
pub(crate) fn destination(state: &DaemonState, repo: &str) -> std::path::PathBuf {
    let mut dir = state.settings().models.download_dir(state.data_dir());
    dir.extend(repo.split('/'));
    dir
}

/// `models.hf_files`.
pub(crate) async fn files(
    state: Arc<DaemonState>,
    params: HfFilesParams,
) -> Result<HfFilesResult, ErrorObject> {
    let revision = params
        .revision
        .unwrap_or_else(|| DEFAULT_REVISION.to_string());
    let files = state
        .hub()
        .files(&params.repo, &revision)
        .await
        .map_err(rpc_error)?;
    // The machine's whole memory, as `models.recommend` judges it: a variant's fit does not
    // change with what is loaded or free at the moment.
    let budget = download_budget(&state).await?;
    let variants = imperium_local::hf::variants(&files);
    let hub = state.hub();
    // The attention layout is the model's, not the quantisation's: one header (the smallest
    // GGUF's first part) serves every GGUF variant, and config.json the safetensors folder.
    let mut gguf_experts = None;
    let gguf_kv = match variants
        .iter()
        .filter(|variant| variant.weights == Weights::Gguf)
        .min_by_key(|variant| variant.size_bytes())
        .and_then(|variant| variant.files.first())
    {
        Some(first) => Some(
            match layout(&state, &hub, &params.repo, &revision, first).await {
                Ok(layout) => {
                    gguf_experts = layout.experts;
                    match layout.shape {
                        Some(shape) => (Ok(shape), layout.trained),
                        None => (Err(layout.reason.unwrap_or_default()), layout.trained),
                    }
                }
                Err(error) => (Err(error.to_string()), None),
            },
        ),
        None => None,
    };
    let safetensors_kv = if variants
        .iter()
        .any(|variant| variant.weights == Weights::Safetensors)
    {
        Some(match hub.config(&params.repo, &revision).await {
            Ok(config) => {
                let trained = config
                    .get("max_position_embeddings")
                    .or_else(|| config["text_config"].get("max_position_embeddings"))
                    .and_then(serde_json::Value::as_u64);
                (KvShape::from_config(&config), trained)
            }
            Err(error) => (Err(error), None),
        })
    } else {
        None
    };
    let file_row = |file: &imperium_local::hf::RepoFile| HfFile {
        path: file.path.clone(),
        size_bytes: file.size,
        sha256: file.sha256.clone(),
    };
    Ok(HfFilesResult {
        default: default_variant(&variants).map(|variant| variant.name.clone()),
        variants: variants
            .iter()
            .map(|variant| {
                let shape = match variant.weights {
                    Weights::Gguf => gguf_kv.as_ref(),
                    Weights::Safetensors => safetensors_kv.as_ref(),
                };
                let kv = match shape {
                    Some((Ok(shape), trained)) => Kv::of(shape, kv_context(*trained)),
                    Some((Err(why), _)) => Kv::unknown(why.clone()),
                    None => Kv::unknown("no file to read the attention layout from".into()),
                };
                let context_trained = shape
                    .and_then(|(_, trained)| *trained)
                    .and_then(|trained| u32::try_from(trained).ok())
                    .filter(|trained| *trained > 0);
                let size = variant.size_bytes();
                let experts = match variant.weights {
                    Weights::Gguf => gguf_experts.map(|share| share.experts(size)),
                    Weights::Safetensors => None,
                };
                let overhead = match shape {
                    Some((Ok(shape), trained)) => shape.overhead(u64::from(kv_context(*trained))),
                    _ => imperium_local::planner::RUNTIME_OVERHEAD_BYTES,
                };
                let (fit, cpu_moe_layers) = match kv.bytes {
                    Some(kv_bytes) => {
                        let (fit, layers) = imperium_local::suggest::fit_moe(
                            size,
                            kv_bytes,
                            overhead,
                            variant.weights,
                            budget,
                            experts.unwrap_or_default(),
                        );
                        (fit.as_str(), (layers > 0).then_some(layers))
                    }
                    None => (crate::local::fit(size, variant.weights, budget), None),
                };
                let mut row = HfVariant {
                    overhead_base_bytes: None,
                    overhead_bytes_per_token: None,
                    name: variant.name.clone(),
                    runtime: variant.weights.runtime().into(),
                    model_id: variant.model_id(&params.repo),
                    files: variant.files.iter().map(|file| file.path.clone()).collect(),
                    size_bytes: size,
                    fit: fit.into(),
                    kv_bytes: None,
                    kv_context: None,
                    kv_bytes_per_token: None,
                    kv_window: None,
                    kv_window_bytes_per_token: None,
                    kv_estimate: None,
                    kv_reason: None,
                    context_trained,
                    cpu_moe_layers,
                    expert_bytes: experts.map(|experts| experts.total_bytes()),
                    expert_first_layer: experts.map(|experts| experts.first_layer),
                    expert_layers: experts.map(|experts| experts.layers),
                };
                kv.fill_variant(&mut row);
                row
            })
            .collect(),
        projectors: projectors(&files).into_iter().map(file_row).collect(),
        files: files.iter().map(file_row).collect(),
        download_dir: destination(&state, &params.repo).display().to_string(),
        repo: params.repo,
        revision,
    })
}

/// What a model to download is judged against, by `models.hf_files` and `models.recommend`
/// alike: the machine's total VRAM and RAM less the RAM headroom, as if nothing else were
/// loaded ([`imperium_local::planner::Budget::total`]), from a fresh probe.
async fn download_budget(
    state: &Arc<DaemonState>,
) -> Result<imperium_local::planner::Budget, ErrorObject> {
    let settings = state.settings();
    tokio::task::spawn_blocking(move || {
        imperium_local::planner::Budget::total(
            &imperium_local::hardware::probe(&settings.hardware),
            settings.runtime.llamacpp.ram_headroom_mb * 1024 * 1024,
        )
    })
    .await
    .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))
}

/// The context length a Hub variant's KV cache is reported at: the trained context, at most
/// [`DEFAULT_KV_CONTEXT`] (the client works out others from the per-token figures).
pub(crate) const DEFAULT_KV_CONTEXT: u32 = 8192;

fn kv_context(trained: Option<u64>) -> u32 {
    trained
        .and_then(|trained| u32::try_from(trained).ok())
        .filter(|trained| *trained > 0)
        .map_or(DEFAULT_KV_CONTEXT, |trained| {
            trained.min(DEFAULT_KV_CONTEXT)
        })
}

/// A KV estimate in the protocol's terms, for an `hf_files` variant or a `models.local` row.
#[derive(Debug, Clone, Default)]
pub(crate) struct Kv {
    bytes: Option<u64>,
    context: Option<u32>,
    per_token: Option<KvBytesPerToken>,
    window: Option<u32>,
    window_per_token: Option<KvBytesPerToken>,
    estimate: Option<KvEstimate>,
    reason: Option<String>,
    /// [`imperium_local::planner::overhead_terms`]: the base and the bytes per token.
    overhead: Option<(u64, u64)>,
}

impl Kv {
    /// The cache of `shape` at `context` tokens (f16), with the per-token figures.
    pub(crate) fn of(shape: &KvShape, context: u32) -> Kv {
        let per = |pick: fn((u64, u64)) -> u64| {
            let [f16, q8_0, q4_0] = CacheType::ALL.map(|cache| pick(shape.bytes_per_token(cache)));
            KvBytesPerToken { f16, q8_0, q4_0 }
        };
        let windowed = shape.window.is_some() && shape.window_elements > 0;
        Kv {
            bytes: Some(shape.bytes(u64::from(context), CacheType::F16)),
            context: Some(context),
            per_token: Some(per(|(full, _)| full)),
            window: shape
                .window
                .filter(|_| windowed)
                .map(|window| u32::try_from(window).unwrap_or(u32::MAX)),
            window_per_token: windowed.then(|| per(|(_, window)| window)),
            estimate: Some(if shape.exact {
                KvEstimate::Exact
            } else {
                KvEstimate::Estimate
            }),
            reason: shape.note.clone(),
            overhead: imperium_local::planner::overhead_terms(shape.embedding, shape.vocab),
        }
    }

    /// No estimate, and why.
    pub(crate) fn unknown(reason: String) -> Kv {
        Kv {
            reason: Some(reason),
            ..Kv::default()
        }
    }

    /// The estimate for a local model's header at its planned context.
    pub(crate) fn of_local(info: &imperium_local::gguf::GgufInfo, context: u32) -> Kv {
        if info.cursus.is_some() {
            return Kv::unknown("a Cursus model sizes its own cache".into());
        }
        let mut kv = match KvShape::from_gguf(info) {
            Ok(shape) => Kv::of(&shape, context.max(1)),
            Err(why) => Kv::unknown(why),
        };
        kv.overhead =
            imperium_local::planner::overhead_terms(info.embedding_length, info.vocab_size);
        kv
    }

    fn fill_variant(self, row: &mut HfVariant) {
        row.overhead_base_bytes = self.overhead.map(|(base, _)| base);
        row.overhead_bytes_per_token = self.overhead.map(|(_, per_token)| per_token);
        row.kv_bytes = self.bytes;
        row.kv_context = self.context;
        row.kv_bytes_per_token = self.per_token;
        row.kv_window = self.window;
        row.kv_window_bytes_per_token = self.window_per_token;
        row.kv_estimate = self.estimate;
        row.kv_reason = self.reason;
    }

    pub(crate) fn fill_row(self, row: &mut LocalModelRow) {
        row.overhead_base_bytes = self.overhead.map(|(base, _)| base);
        row.overhead_bytes_per_token = self.overhead.map(|(_, per_token)| per_token);
        row.kv_bytes = self.bytes;
        row.kv_context = self.context;
        row.kv_bytes_per_token = self.per_token;
        row.kv_window = self.window;
        row.kv_window_bytes_per_token = self.window_per_token;
        row.kv_estimate = self.estimate;
        row.kv_reason = self.reason;
    }
}

/// `models.download`: lists the repository, chooses the files, and starts a job downloading
/// them. Problems with the request (a token needed, no such quantisation) are reported here
/// rather than by the job.
pub(crate) async fn start(
    state: Arc<DaemonState>,
    params: ModelDownloadParams,
) -> Result<DownloadJob, ErrorObject> {
    crate::onboarding::require_local_on(&state, "downloading a model")?;
    let revision = params
        .revision
        .unwrap_or_else(|| DEFAULT_REVISION.to_string());
    let hub = state.hub();
    let files = hub
        .files(&params.repo, &revision)
        .await
        .map_err(rpc_error)?;
    let choice = Choice {
        quant: params.quant,
        file: params.file,
        mmproj: params.mmproj,
    };
    let variant = choose(&params.repo, &files, &choice).map_err(rpc_error)?;
    let dir = destination(&state, &params.repo);
    let need = still_to_download(&dir, &variant.files);
    let free = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || imperium_local::hardware::free_bytes_at(&dir))
            .await
            .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
    };
    let downloads = state.downloads();
    let job = {
        let mut jobs = downloads.lock();
        // The speech installer writes into the same folders.
        if (state.speech_downloads.lock())
            .unwrap_or_else(|held| held.into_inner())
            .iter()
            .any(|target| target.starts_with(&format!("{}/", params.repo)))
        {
            return Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                format!("{} is already downloading", params.repo),
            ));
        }
        // Two jobs writing the same `.part` files would corrupt each other.
        if jobs
            .iter()
            .any(|entry| entry.job.repo == params.repo && entry.job.state == "running")
        {
            return Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                format!("{} is already downloading", params.repo),
            ));
        }
        let coming: u64 = jobs
            .iter()
            .filter(|entry| entry.job.state == "running")
            .map(|entry| entry.job.total_bytes.saturating_sub(entry.job.done_bytes))
            .sum();
        check_space(free, need, coming, &dir)
            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
        let number = downloads.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let job = DownloadJob {
            job_id: format!("dl-{number}"),
            repo: params.repo.clone(),
            revision: revision.clone(),
            variant: variant.name.clone(),
            model: format!(
                "{}:{}",
                variant.weights.runtime(),
                variant.model_id(&params.repo)
            ),
            files: variant.files.iter().map(|file| file.path.clone()).collect(),
            dir: dir.display().to_string(),
            file: None,
            file_done_bytes: 0,
            file_total_bytes: 0,
            done_bytes: 0,
            total_bytes: variant.size_bytes(),
            state: "running".into(),
            message: None,
        };
        jobs.push(Entry {
            job: job.clone(),
            abort: None,
        });
        job
    };
    state.announce(MODEL_DOWNLOAD_PROGRESS, &job);
    let task = tokio::spawn(run(
        Arc::clone(&state),
        hub,
        job.clone(),
        variant.files,
        variant.weights,
    ));
    downloads.update(&job.job_id, |entry| match entry.job.state.as_str() {
        "running" => entry.abort = Some(task.abort_handle()),
        // Cancelled before the handle was stored.
        "cancelled" => task.abort(),
        _ => {}
    });
    Ok(job)
}

/// Reads the card tags of `repo` from the Hub and records what they say, for the models
/// downloaded from it. Tags that cannot be read are recorded as such; an error is a record that
/// could not be written.
async fn note_card_tags(state: &DaemonState, hub: &Hub, repo: &str) -> Result<(), String> {
    let reading = match hub.tags(repo).await {
        Ok(tags) => {
            hub_refusals_removed(repo, &tags).map_or(CardTags::Clear, CardTags::RefusalsRemoved)
        }
        Err(error) => {
            tracing::warn!(%repo, %error, "could not read the repository's card tags");
            CardTags::Unread(error.to_string())
        }
    };
    let _held = state
        .downloads()
        .manifest
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    hub_tags::remember(state.data_dir(), repo, reading)
}

/// Records the repository's card tags, downloads a job's files, reporting progress, then rescans
/// the model folders. Nothing is downloaded when the tags cannot be recorded.
async fn run(
    state: Arc<DaemonState>,
    hub: Hub,
    job: DownloadJob,
    files: Vec<imperium_local::hf::RepoFile>,
    weights: Weights,
) {
    let downloads = state.downloads();
    let dir = std::path::PathBuf::from(&job.dir);
    let mut last_sent: Option<Instant> = None;
    let noted = note_card_tags(&state, &hub, &job.repo).await;
    let downloading = hub.download(&job.repo, &job.revision, &files, &dir, |progress| {
        let send = progress.file_done == progress.file_total
            || last_sent.is_none_or(|sent| sent.elapsed() >= PROGRESS_INTERVAL);
        // Called for every chunk, so the job is only copied when it is sent.
        let updated = downloads.update(&job.job_id, |entry| {
            let job = &mut entry.job;
            if job.file.as_deref() != Some(progress.file) {
                job.file = Some(progress.file.to_string());
            }
            job.file_done_bytes = progress.file_done;
            job.file_total_bytes = progress.file_total;
            job.done_bytes = progress.done;
            job.total_bytes = progress.total;
            send.then(|| job.clone())
        });
        if let Some(updated) = updated.flatten() {
            last_sent = Some(Instant::now());
            state.announce(MODEL_DOWNLOAD_PROGRESS, updated);
        }
    });
    let outcome = match noted {
        Ok(()) => downloading.await.map_err(|error| error.to_string()),
        Err(error) => Err(error),
    };
    let (state_name, message) = match outcome {
        Ok(_) => {
            tracing::info!(repo = %job.repo, variant = %job.variant, ?weights, "model downloaded");
            let recorded = Downloaded {
                model: job.model.clone(),
                repo: job.repo.clone(),
                variant: job.variant.clone(),
                dir: job.dir.clone(),
                files: job.files.clone(),
                size_bytes: files.iter().map(|file| file.size).sum(),
            };
            if let Err(error) = downloads.record(&state, recorded) {
                tracing::warn!(repo = %job.repo, %error, "could not record the download");
            }
            let rescanning = Arc::clone(&state);
            let rescanned =
                tokio::task::spawn_blocking(move || rescanning.rescan_local_models()).await;
            match rescanned {
                Ok(()) => ("done", None),
                Err(error) => ("failed", Some(format!("rescan failed: {error}"))),
            }
        }
        Err(error) => {
            tracing::warn!(repo = %job.repo, %error, "model download failed");
            ("failed", Some(error))
        }
    };
    let ended = downloads.update(&job.job_id, |entry| {
        // A cancelled job has already said so.
        (entry.job.state == "running").then(|| {
            entry.abort = None;
            entry.job.state = state_name.into();
            entry.job.message = message;
            entry.job.file = None;
            entry.job.clone()
        })
    });
    if let Some(job) = ended.flatten() {
        state.announce(MODEL_DOWNLOAD_PROGRESS, job);
    }
}

/// Bytes still to fetch for `files` into `dir`: a file already there whole counts nothing, a
/// `.part` left by an interrupted download counts what it lacks.
pub(crate) fn still_to_download(dir: &std::path::Path, files: &[RepoFile]) -> u64 {
    files
        .iter()
        .map(|file| {
            let target = dir.join(&file.path);
            if std::fs::metadata(&target)
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size)
            {
                return 0;
            }
            let mut part = target.into_os_string();
            part.push(".part");
            let have = std::fs::metadata(&part).map_or(0, |meta| meta.len());
            file.size
                .saturating_sub(if have > file.size { 0 } else { have })
        })
        .sum()
}

/// [`check_space`] for a download into `dir` that is not a job: `need` bytes beside what the
/// running jobs still have to write.
pub(crate) async fn require_space(
    state: &DaemonState,
    dir: &std::path::Path,
    need: u64,
) -> Result<(), ErrorObject> {
    let free = {
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || imperium_local::hardware::free_bytes_at(&dir))
            .await
            .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
    };
    let coming = state.downloads().coming();
    check_space(free, need, coming, dir)
        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
}

/// Refuses a download of `need` more bytes when, with `coming` bytes still due to running
/// downloads, it would leave less than [`DISK_MARGIN_BYTES`] free. Free space that could not be
/// read lets it through.
fn check_space(
    free: Option<u64>,
    need: u64,
    coming: u64,
    dir: &std::path::Path,
) -> Result<(), String> {
    let Some(free) = free else {
        return Ok(());
    };
    let wanted = need.saturating_add(coming);
    if wanted.saturating_add(DISK_MARGIN_BYTES) <= free {
        return Ok(());
    }
    let gib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let pending = if coming > 0 {
        format!(" (and {:.1} GiB for downloads still running)", gib(coming))
    } else {
        String::new()
    };
    Err(format!(
        "not enough disk space: the download needs {:.1} GiB{pending} but the drive holding {} \
         has {:.1} GiB free, and {:.0} GiB is kept spare; free some space or set \
         models.download_dir to another drive",
        gib(need),
        dir.display(),
        gib(free),
        gib(DISK_MARGIN_BYTES)
    ))
}

impl Downloads {
    fn manifest_path(state: &DaemonState) -> std::path::PathBuf {
        state.data_dir().join(MANIFEST)
    }

    /// The finished downloads recorded; none when the record is missing or unreadable.
    fn recorded(&self, state: &DaemonState) -> Vec<Downloaded> {
        let _held = self.manifest.lock().unwrap_or_else(PoisonError::into_inner);
        read_manifest(&Self::manifest_path(state))
    }

    /// Adds a finished download to the record, replacing an older record of the same model.
    fn record(&self, state: &DaemonState, entry: Downloaded) -> std::io::Result<()> {
        let _held = self.manifest.lock().unwrap_or_else(PoisonError::into_inner);
        let path = Self::manifest_path(state);
        let mut all = read_manifest(&path);
        all.retain(|old| !(old.model == entry.model && old.dir == entry.dir));
        all.push(entry);
        write_manifest(&path, &all)
    }

    /// Drops a model's record.
    fn forget(&self, state: &DaemonState, entry: &Downloaded) -> std::io::Result<()> {
        let _held = self.manifest.lock().unwrap_or_else(PoisonError::into_inner);
        let path = Self::manifest_path(state);
        let mut all = read_manifest(&path);
        all.retain(|old| old != entry);
        write_manifest(&path, &all)
    }
}

fn read_manifest(path: &std::path::Path) -> Vec<Downloaded> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_manifest(path: &std::path::Path, all: &[Downloaded]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_vec_pretty(all).map_err(std::io::Error::other)?;
    let staged = path.with_extension("json.tmp");
    std::fs::write(&staged, text)?;
    std::fs::rename(&staged, path)
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

/// `models.hf_search`.
pub(crate) async fn search(
    state: Arc<DaemonState>,
    params: HfSearchParams,
) -> Result<HfSearchResult, ErrorObject> {
    let library = match params.library.as_deref().map(str::trim) {
        None | Some("" | "gguf") => Weights::Gguf,
        Some("safetensors") => Weights::Safetensors,
        Some(other) => {
            return Err(invalid(format!(
                "library must be gguf or safetensors, not {other:?}"
            )));
        }
    };
    let sort = match params.sort.as_deref() {
        None => SearchSort::Downloads,
        Some(text) => SearchSort::parse(text).ok_or_else(|| {
            invalid(format!(
                "sort must be downloads, likes, trending or updated, not {text:?}"
            ))
        })?,
    };
    let found = state
        .hub()
        .search(&Search {
            query: params.query,
            task: params.task,
            library,
            sort,
            limit: params.limit.unwrap_or(20),
        })
        .await
        .map_err(rpc_error)?;
    Ok(HfSearchResult {
        models: found.into_iter().map(summary_row).collect(),
    })
}

/// Why a Hub repository reads as a model whose refusals were removed: its name or a card tag says
/// so.
fn hub_refusals_removed(repo: &str, tags: &[String]) -> Option<String> {
    imperium_config::refusals_removed(
        std::iter::once(("the repository name", repo))
            .chain(tags.iter().map(|tag| ("a card tag", tag.as_str()))),
    )
}

fn summary_row(found: imperium_local::hf::ModelSummary) -> HfModelSummary {
    HfModelSummary {
        refusals_removed: hub_refusals_removed(&found.repo, &found.tags),
        repo: found.repo,
        author: found.author,
        downloads: found.downloads,
        likes: found.likes,
        gated: found.gated,
        updated: found.updated,
        task: found.task,
        tags: found.tags,
        parameters: found.parameters,
        chat: found.chat,
    }
}

/// `models.hf_card`.
pub(crate) async fn card(
    state: Arc<DaemonState>,
    params: HfCardParams,
) -> Result<HfCardResult, ErrorObject> {
    let revision = params
        .revision
        .unwrap_or_else(|| DEFAULT_REVISION.to_string());
    let card = state
        .hub()
        .card(&params.repo, &revision)
        .await
        .map_err(rpc_error)?;
    Ok(HfCardResult {
        repo: params.repo,
        text: card.text,
        truncated: card.truncated,
    })
}

/// `models.recommend`: curated candidates, then Hub search results that are chat models and
/// that this Hub's token can download, at most [`RECOMMEND_LISTINGS`] listed
/// [`RECOMMEND_PARALLEL`] at a time, ranked by [`imperium_local::suggest::recommend`] against
/// the machine's total memory.
pub(crate) async fn recommend(
    state: Arc<DaemonState>,
    params: ModelRecommendParams,
) -> Result<ModelRecommendResult, ErrorObject> {
    let need_text = params.need.as_deref().unwrap_or("chat");
    let need = match Need::parse(need_text) {
        Some(need @ (Need::Local | Need::Code | Need::Vision | Need::Tools)) => need,
        _ => {
            return Err(invalid(format!(
                "need must be chat, code, vision or tools, not {need_text:?}"
            )));
        }
    };
    let context = params.context.unwrap_or(8192).clamp(512, 1 << 20);
    let limit = params.limit.unwrap_or(5).clamp(1, 20) as usize;
    let settings = state.settings();
    let budget = download_budget(&state).await?;
    let hub = state.hub();
    let mut skipped = Vec::new();
    // What the search says of each repository, for the ones that get recommended.
    let mut flagged = std::collections::HashMap::new();
    let mut wanted: Vec<Ranked> =
        imperium_local::suggest::candidates_for(&settings.models.suggestions, need, None)
            .into_iter()
            .take(RECOMMEND_CURATED)
            .map(|candidate| Ranked {
                experts: None,
                repo: candidate.repo.clone(),
                source: Source::Curated,
                parameters: None,
                updated: None,
                downloads: 0,
                mmproj: candidate.mmproj,
                files: Vec::new(),
                kv: None,
                gated: false,
            })
            .collect();
    let search = Search {
        query: match need {
            Need::Code => Some("coder".into()),
            _ => None,
        },
        task: Some(
            match need {
                Need::Vision => "image-text-to-text",
                _ => "text-generation",
            }
            .into(),
        ),
        library: Weights::Gguf,
        sort: SearchSort::Downloads,
        limit: RECOMMEND_SEARCH,
    };
    match hub.search(&search).await {
        Ok(found) => {
            for model in &found {
                if let Some(why) = hub_refusals_removed(&model.repo, &model.tags) {
                    flagged.insert(model.repo.to_ascii_lowercase(), why);
                }
            }
            for model in found {
                if wanted.len() >= RECOMMEND_LISTINGS {
                    break;
                }
                if wanted
                    .iter()
                    .any(|w| w.repo.eq_ignore_ascii_case(&model.repo))
                {
                    continue;
                }
                if !model.chat {
                    continue;
                }
                if model.gated && !hub.has_token() {
                    skipped.push(format!(
                        "{}: gated; store a Hugging Face token with `imperium secret set {}` to \
                         consider it",
                        model.repo,
                        imperium_local::hf::TOKEN_SECRET
                    ));
                    continue;
                }
                wanted.push(Ranked {
                    experts: None,
                    repo: model.repo,
                    source: Source::Search,
                    parameters: model.parameters,
                    updated: model.updated,
                    downloads: model.downloads,
                    mmproj: need == Need::Vision,
                    files: Vec::new(),
                    kv: None,
                    gated: model.gated,
                });
            }
        }
        Err(error) => skipped.push(format!("the Hub search failed: {error}")),
    }
    // Each candidate's listing, then the header of its smallest GGUF (one `Range` request in
    // most cases): its KV layout replaces the guess from the parameter count, and a refusal
    // there is a repository the token cannot download (a gated one whose terms it has not
    // accepted), which is left out.
    let listed: Vec<(Ranked, Result<(), String>)> =
        futures_util::stream::iter(wanted.into_iter().map(|mut candidate| {
            let hub = hub.clone();
            let state = Arc::clone(&state);
            async move {
                let files = match hub.files(&candidate.repo, DEFAULT_REVISION).await {
                    Ok(files) => files,
                    Err(error) => return (candidate, Err(error.to_string())),
                };
                let first = imperium_local::hf::variants(&files)
                    .into_iter()
                    .filter(|variant| variant.weights == Weights::Gguf)
                    .min_by_key(imperium_local::hf::Variant::size_bytes)
                    .and_then(|variant| variant.files.first().cloned());
                candidate.files = files;
                if let Some(first) = first {
                    match layout(&state, &hub, &candidate.repo, DEFAULT_REVISION, &first).await {
                        Ok(layout) => {
                            candidate.kv = layout.shape;
                            candidate.experts = layout.experts;
                        }
                        Err(error) if error.no_access() => {
                            return (candidate, Err(error.to_string()));
                        }
                        // Unreadable: rank it on the guess.
                        Err(_) => {}
                    }
                }
                (candidate, Ok(()))
            }
        }))
        .buffered(RECOMMEND_PARALLEL)
        .collect()
        .await;
    let mut ranked = Vec::new();
    for (candidate, outcome) in listed {
        match outcome {
            Ok(()) => ranked.push(candidate),
            // A gated repository the token cannot download, a missing one, the network.
            Err(error) => skipped.push(format!("{}: {error}", candidate.repo)),
        }
    }
    let picks = imperium_local::suggest::recommend(&ranked, budget, context, limit);
    Ok(ModelRecommendResult {
        context,
        recommendations: picks
            .into_iter()
            .map(|pick| ModelRecommendation {
                refusals_removed: flagged
                    .get(&pick.repo.to_ascii_lowercase())
                    .cloned()
                    .or_else(|| {
                        imperium_config::refusals_removed([
                            ("the repository name", pick.repo.as_str()),
                            ("the file name", pick.model_id.as_str()),
                        ])
                    }),
                runtime: pick.weights.runtime().into(),
                repo: pick.repo,
                variant: pick.variant,
                model_id: pick.model_id,
                size_bytes: pick.size_bytes,
                fit: pick.fit.as_str().into(),
                cpu_moe_layers: (pick.cpu_moe_layers > 0).then_some(pick.cpu_moe_layers),
                context,
                parameters: pick.parameters,
                source: pick.source.as_str().into(),
                known_publisher: pick.known_publisher,
                reason: pick.reason,
            })
            .collect(),
        skipped,
    })
}

/// The KV layout of a GGUF file on the Hub: from the data folder's record when the file (by
/// its SHA-256 in the listing, which changes with its content) was read before, else from its
/// header with `Range` requests, then recorded. A file with no SHA-256 is read each time. A
/// refusal (no token, terms not accepted) and a failed request are not recorded.
async fn layout(
    state: &Arc<DaemonState>,
    hub: &Hub,
    repo: &str,
    revision: &str,
    file: &RepoFile,
) -> Result<Layout, imperium_local::hf::HeaderError> {
    // `#2`: records since the experts were read too.
    let key = file.sha256.as_ref().map(|sha| format!("{repo}@{sha}#2"));
    let downloads = state.downloads();
    if let Some(key) = &key
        && let Some(known) = downloads.layout(state, key)
    {
        return Ok(known);
    }
    let found = match hub.gguf_header(repo, revision, &file.path).await {
        Ok(info) => {
            let experts = imperium_local::suggest::ExpertShare::of_info(&info);
            match KvShape::from_gguf(&info) {
                Ok(shape) => Layout {
                    shape: Some(shape),
                    experts,
                    trained: info.context_length,
                    reason: None,
                },
                Err(why) => Layout {
                    shape: None,
                    experts,
                    trained: info.context_length,
                    reason: Some(why),
                },
            }
        }
        // What came back is not a readable header: that will not change for this content.
        Err(imperium_local::hf::HeaderError::Read(why)) => Layout {
            shape: None,
            experts: None,
            trained: None,
            reason: Some(why),
        },
        Err(error) => return Err(error),
    };
    if let Some(key) = key {
        downloads.remember_layout(state, key, found.clone());
    }
    Ok(found)
}

impl Downloads {
    fn layouts_path(state: &DaemonState) -> std::path::PathBuf {
        state.data_dir().join(LAYOUTS)
    }

    /// A recorded layout.
    fn layout(&self, state: &DaemonState, key: &str) -> Option<Layout> {
        let mut layouts = self.layouts.lock().unwrap_or_else(PoisonError::into_inner);
        let layouts = layouts.get_or_insert_with(|| {
            std::fs::read(Self::layouts_path(state))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        });
        layouts.get(key).cloned()
    }

    /// Records a layout and writes the record (the oldest keys go past [`MAX_LAYOUTS`]; keys
    /// sort by repository, so which go is arbitrary but bounded).
    fn remember_layout(&self, state: &DaemonState, key: String, layout: Layout) {
        let mut layouts = self.layouts.lock().unwrap_or_else(PoisonError::into_inner);
        let layouts = layouts.get_or_insert_with(Default::default);
        layouts.insert(key.clone(), layout);
        while layouts.len() > MAX_LAYOUTS {
            let Some(drop) = layouts.keys().find(|k| **k != key).cloned() else {
                break;
            };
            layouts.remove(&drop);
        }
        let path = Self::layouts_path(state);
        let written = serde_json::to_vec(&*layouts)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                let staged = path.with_extension("json.tmp");
                std::fs::write(&staged, text)?;
                std::fs::rename(&staged, &path)
            });
        if let Err(error) = written {
            tracing::warn!(%error, "could not record a model's KV layout");
        }
    }
}

/// The model id without its `<runtime>:` prefix.
fn bare_id(model: &str) -> &str {
    for runtime in [
        "llamacpp:",
        "vllm:",
        imperium_policy::old_runtime::NEW_PREFIX,
        imperium_policy::old_runtime::PREFIX,
    ] {
        if let Some(id) = model.strip_prefix(runtime) {
            return id;
        }
    }
    model
}

/// `models.remove`: see the method's documentation. The checks run before anything is deleted,
/// on canonical paths, and refuse a link anywhere between the download folder and a file.
pub(crate) async fn remove(
    state: Arc<DaemonState>,
    params: ModelRemoveParams,
) -> Result<ModelRemoveResult, ErrorObject> {
    let wanted = params.model.trim();
    let id = bare_id(wanted);
    if id.is_empty() {
        return Err(invalid("model is required"));
    }
    let downloads = state.downloads();
    let recorded = downloads.recorded(&state);
    let entry = recorded_entry(&recorded, wanted, params.repo.as_deref()).map_err(invalid)?;
    if downloads
        .list()
        .iter()
        .any(|job| job.repo == entry.repo && job.state == "running")
    {
        return Err(invalid(format!(
            "{} is still downloading; cancel the download first",
            entry.repo
        )));
    }
    let settings = state.settings();
    if settings
        .models
        .default
        .as_deref()
        .is_some_and(|default| default == entry.model || bare_id(default) == id)
    {
        return Err(invalid(format!(
            "{} is the default model (models.default); choose another default first",
            entry.model
        )));
    }
    let listing = state.local_models();
    if let Some(row) = listing.models.iter().find(|row| row.id == id)
        && (row.loaded || row.slots_in_use > 0 || row.queued > 0)
    {
        return Err(invalid(format!(
            "{} is loaded or in use; unload it first (models.unload)",
            entry.model
        )));
    }
    let download_dir = settings.models.download_dir(state.data_dir());
    let expected = destination(&state, &entry.repo);
    let files = {
        // A file another recorded model in the same folder lists (a shared vision projector)
        // stays for that model.
        let mut entry = entry.clone();
        entry.files = exclusive_files(&entry, &recorded);
        tokio::task::spawn_blocking(move || removable(&download_dir, &expected, &entry))
            .await
            .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
            .map_err(invalid)?
    };
    let removing = files.clone();
    let freed = tokio::task::spawn_blocking(move || {
        let mut freed = 0;
        for (path, size) in &removing {
            match std::fs::remove_file(path) {
                Ok(()) => freed += size,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("could not delete {}: {error}", path.display())),
            }
        }
        Ok(freed)
    })
    .await
    .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
    .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
    // Empty folders left behind, up to (not including) the download folder.
    let canonical_root = std::fs::canonicalize(settings.models.download_dir(state.data_dir())).ok();
    for (path, _) in &files {
        let mut folder = path.parent();
        while let Some(dir) = folder {
            if canonical_root
                .as_deref()
                .is_none_or(|root| !dir.starts_with(root) || dir == root)
            {
                break;
            }
            if std::fs::remove_dir(dir).is_err() {
                break;
            }
            folder = dir.parent();
        }
    }
    if let Err(error) = downloads.forget(&state, &entry) {
        tracing::warn!(%error, "could not update the download record");
    }
    let rescanning = Arc::clone(&state);
    tokio::task::spawn_blocking(move || rescanning.rescan_local_models())
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?;
    Ok(ModelRemoveResult {
        model: entry.model,
        repo: entry.repo,
        files: files
            .iter()
            .map(|(path, _)| path.display().to_string())
            .collect(),
        freed_bytes: freed,
    })
}

/// The recorded download `wanted` names, from `repo` when given. Model ids are file names, so
/// several repositories can share one: then `repo` must say which.
fn recorded_entry(
    recorded: &[Downloaded],
    wanted: &str,
    repo: Option<&str>,
) -> Result<Downloaded, String> {
    let id = bare_id(wanted);
    let repo = repo.map(str::trim).filter(|repo| !repo.is_empty());
    let matching: Vec<&Downloaded> = recorded
        .iter()
        .filter(|entry| entry.model == wanted || bare_id(&entry.model) == id)
        .filter(|entry| repo.is_none_or(|repo| entry.repo == repo))
        .collect();
    let mut repos: Vec<&str> = matching.iter().map(|entry| entry.repo.as_str()).collect();
    repos.sort_unstable();
    repos.dedup();
    if repos.len() > 1 {
        return Err(format!(
            "{wanted} names models downloaded from several repositories ({}); pass repo to say \
             which",
            repos.join(", ")
        ));
    }
    matching
        .last()
        .map(|entry| (*entry).clone())
        .ok_or_else(|| {
            let from = repo.map(|repo| format!(" from {repo}")).unwrap_or_default();
            format!(
                "{wanted}{from} was not downloaded by Imperium (or was downloaded before downloads \
             were recorded), so it is not removed here; delete its files yourself"
            )
        })
}

/// The files of `entry` that no other recorded download in the same folder lists.
fn exclusive_files(entry: &Downloaded, recorded: &[Downloaded]) -> Vec<String> {
    entry
        .files
        .iter()
        .filter(|file| {
            !recorded
                .iter()
                .any(|other| other != entry && other.dir == entry.dir && other.files.contains(file))
        })
        .cloned()
        .collect()
}

/// The files of a recorded download that may be deleted, with their sizes: the record's folder
/// must be where the download folder puts its repository, and every file must lie inside the
/// download folder with no link (or junction) on the way. Files already gone are left out.
fn removable(
    download_dir: &std::path::Path,
    expected: &std::path::Path,
    entry: &Downloaded,
) -> Result<Vec<(std::path::PathBuf, u64)>, String> {
    let outside = || {
        format!(
            "{} is not inside the download folder {}; it is not removed",
            entry.dir,
            download_dir.display()
        )
    };
    if std::path::Path::new(&entry.dir) != expected {
        return Err(outside());
    }
    let root = std::fs::canonicalize(download_dir)
        .map_err(|error| format!("the download folder cannot be read: {error}"))?;
    let mut found = Vec::new();
    for file in &entry.files {
        let safe = !file.is_empty()
            && !file.contains(['\\', ':', '\0'])
            && file
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
        if !safe {
            return Err(format!(
                "the record names an unsafe path {file:?}; nothing removed"
            ));
        }
        let path = expected.join(file);
        // Every step below the download folder must be a plain folder or file, not a link.
        let mut step = download_dir.to_path_buf();
        let relative = path.strip_prefix(download_dir).map_err(|_| outside())?;
        let mut missing = false;
        for part in relative.components() {
            step.push(part);
            match std::fs::symlink_metadata(&step) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(format!("{} is a link; nothing removed", step.display()));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    missing = true;
                    break;
                }
                Err(error) => return Err(format!("{}: {error}", step.display())),
            }
        }
        if missing {
            continue;
        }
        let canonical = std::fs::canonicalize(&path).map_err(|error| format!("{file}: {error}"))?;
        if !canonical.starts_with(&root) || canonical == root {
            return Err(outside());
        }
        let meta = std::fs::metadata(&canonical).map_err(|error| format!("{file}: {error}"))?;
        if !meta.is_file() {
            return Err(format!("{file} is not a file; nothing removed"));
        }
        found.push((canonical, meta.len()));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn a_hub_model_is_flagged_by_its_repository_name_or_a_card_tag() {
        let row = |repo: &str, tags: &[&str]| {
            summary_row(imperium_local::hf::ModelSummary {
                repo: repo.into(),
                author: "acme".into(),
                downloads: 0,
                likes: 0,
                gated: false,
                updated: None,
                task: None,
                tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
                parameters: None,
                chat: true,
            })
            .refusals_removed
        };
        assert_eq!(
            row("acme/Qwen3.5-9B-Uncensored-GGUF", &["gguf"]).as_deref(),
            Some("the repository name says \"uncensored\"")
        );
        assert_eq!(
            row("acme/Qwen3.5-9B-GGUF", &["gguf", "Abliterated"]).as_deref(),
            Some("a card tag says \"abliterated\"")
        );
        assert_eq!(row("acme/Qwen3.5-9B-GGUF", &["gguf"]), None);
    }

    #[test]
    fn variants_carry_the_overhead_terms_a_client_recomputes() {
        let shape = KvShape {
            full_elements: 48 * 4 * 256,
            window_elements: 0,
            window: None,
            exact: true,
            note: None,
            embedding: Some(2048),
            vocab: Some(151_936),
        };
        let mut row = HfVariant {
            name: "Q4_K_M".into(),
            runtime: "llamacpp".into(),
            model_id: "m".into(),
            files: Vec::new(),
            size_bytes: 1,
            fit: "gpu".into(),
            kv_bytes: None,
            kv_context: None,
            kv_bytes_per_token: None,
            kv_window: None,
            kv_window_bytes_per_token: None,
            kv_estimate: None,
            kv_reason: None,
            context_trained: None,
            overhead_base_bytes: None,
            overhead_bytes_per_token: None,
            cpu_moe_layers: None,
            expert_bytes: None,
            expert_first_layer: None,
            expert_layers: None,
        };
        Kv::of(&shape, 8192).fill_variant(&mut row);
        let (base, per_token) = (
            row.overhead_base_bytes.unwrap(),
            row.overhead_bytes_per_token.unwrap(),
        );
        for context in [8192u64, 65_536] {
            assert_eq!(
                (base + per_token * context).max(imperium_local::planner::RUNTIME_OVERHEAD_BYTES),
                shape.overhead(context),
                "{context}"
            );
        }
        // No vocabulary in the header: no terms, the flat figure.
        Kv::of(
            &KvShape {
                vocab: None,
                ..shape
            },
            8192,
        )
        .fill_variant(&mut row);
        assert_eq!(row.overhead_base_bytes, None);
    }

    #[test]
    fn kv_estimates_carry_the_figures_to_recompute_them() {
        let shape = KvShape {
            embedding: None,
            vocab: None,
            full_elements: 10,
            window_elements: 32,
            window: Some(1024),
            exact: true,
            note: None,
        };
        let kv = Kv::of(&shape, 4096);
        assert_eq!(kv.bytes, Some(20 * 4096 + 64 * 1024));
        assert_eq!(kv.context, Some(4096));
        assert_eq!(
            kv.per_token,
            Some(KvBytesPerToken {
                f16: 20,
                q8_0: 11,
                q4_0: 6
            })
        );
        assert_eq!(kv.window, Some(1024));
        assert_eq!(kv.window_per_token.map(|w| w.f16), Some(64));
        assert_eq!(kv.estimate, Some(KvEstimate::Exact));
        let full = Kv::of(
            &KvShape {
                window_elements: 0,
                window: None,
                exact: false,
                note: Some("why".into()),
                ..shape
            },
            100,
        );
        assert_eq!((full.window, full.window_per_token), (None, None));
        assert_eq!(full.estimate, Some(KvEstimate::Estimate));
        assert_eq!(kv_context(Some(2048)), 2048);
        assert_eq!(kv_context(Some(131_072)), DEFAULT_KV_CONTEXT);
        assert_eq!(kv_context(None), DEFAULT_KV_CONTEXT);
    }

    #[test]
    fn a_download_that_would_fill_the_disk_is_refused() {
        let dir = std::path::Path::new("/models");
        assert!(check_space(Some(10 * GIB), 7 * GIB, 0, dir).is_ok());
        let error = check_space(Some(10 * GIB), 9 * GIB, 0, dir).unwrap_err();
        assert!(error.contains("not enough disk space"), "{error}");
        // Bytes still due to running downloads count.
        let error = check_space(Some(10 * GIB), 4 * GIB, 5 * GIB, dir).unwrap_err();
        assert!(error.contains("still running"), "{error}");
        // Unknown free space does not block.
        assert!(check_space(None, 900 * GIB, 0, dir).is_ok());
    }

    #[test]
    fn present_files_and_part_files_count_toward_what_is_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("whole.gguf"), vec![0; 10]).unwrap();
        std::fs::write(dir.path().join("half.gguf.part"), vec![0; 4]).unwrap();
        let file = |path: &str, size| RepoFile {
            path: path.into(),
            size,
            sha256: None,
        };
        let files = [
            file("whole.gguf", 10),
            file("half.gguf", 10),
            file("new.gguf", 7),
        ];
        assert_eq!(still_to_download(dir.path(), &files), 6 + 7);
    }

    #[test]
    fn only_recorded_files_inside_the_download_folder_are_removable() {
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let repo = root.join("acme").join("m-GGUF");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("m-Q4_K_M.gguf"), vec![1; 5]).unwrap();
        let entry = |dir: &std::path::Path, files: &[&str]| Downloaded {
            model: "llamacpp:m-Q4_K_M".into(),
            repo: "acme/m-GGUF".into(),
            variant: "Q4_K_M".into(),
            dir: dir.display().to_string(),
            files: files.iter().map(|f| f.to_string()).collect(),
            size_bytes: 5,
        };
        let ok = removable(&root, &repo, &entry(&repo, &["m-Q4_K_M.gguf", "gone.gguf"])).unwrap();
        assert_eq!(ok.len(), 1, "a file already gone is left out");
        assert_eq!(ok[0].1, 5);
        // A record whose folder is not the repository's place in the download folder.
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(removable(&root, &repo, &entry(elsewhere.path(), &["m-Q4_K_M.gguf"])).is_err());
        // Paths that climb out.
        for bad in ["../x.gguf", "a/../../b", "C:/x", "a\\b", ""] {
            assert!(
                removable(&root, &repo, &entry(&repo, &[bad])).is_err(),
                "{bad}"
            );
        }
    }
}
