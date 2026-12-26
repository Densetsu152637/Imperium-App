//! `models.tune`: runs the tuning search of [`imperium_local::tuning`] on the daemon's own
//! supervisor, keeps the profile it finds, and hands the supervisor the profiles that are still
//! valid. The model loads through the same residency path every call uses, as a background call.
//! Nothing here runs unless a client asks.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use imperium_api::{LocalModels, LocalRequest, Priority, holder};
use imperium_config::ModelLaunch;
use imperium_local::hardware::Hardware;
use imperium_local::monitor::{Probe, SystemProbe};
use imperium_local::scan::LocalModel;
use imperium_local::supervisor::{Supervisor, UnloadError};
use imperium_local::tuning::profile::{
    Profile, ProfileKey, ProfileStore, hardware_fingerprint, hash_model_files,
};
use imperium_local::tuning::{
    Measurement, SearchSpace, Stopped, TrialError, TunedSettings, TuningBackend, TuningFuture,
    TuningReport, TuningRequest, UserSet, tune,
};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    MODEL_TUNE_PROGRESS, ModelTuneParams, ModelTuneStatusResult, TuneRun, TunedModel,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::LocalRuntime;
use crate::DaemonState;
use crate::bench::{MemoryWatch, PASSAGE, stream_once};

/// The tuned profiles, in the data folder.
const PROFILES_FILE: &str = "tuned-profiles.json";
/// When each was found, what it gained, and the model files it was found for.
const RECORDS_FILE: &str = "tuning-records.json";
/// Runs kept in memory for `models.tune_status`.
const KEEP_RUNS: usize = 20;
const DEFAULT_MINUTES: u32 = 30;
const MAX_MINUTES: u32 = 24 * 60;
/// Shortest context the search tries.
const MIN_CONTEXT: u32 = 4096;
/// Longest a model may take to begin answering, and to go on answering.
const FIRST_TOKEN_LIMIT: Duration = Duration::from_secs(600);
const IDLE_LIMIT: Duration = Duration::from_secs(120);
/// Tokens the measured prompt is estimated to need, for the runtime's reservation.
const PROMPT_ESTIMATE: u32 = 2_000;

/// The fixed prompt set a quantised KV cache is scored on: a question and the text its answer
/// must contain.
const SCORED: [(&str, &str); 20] = [
    ("What is 17 + 25? Answer with the number only.", "42"),
    ("What is 9 * 8? Answer with the number only.", "72"),
    ("What is 144 / 12? Answer with the number only.", "12"),
    ("What is 100 - 37? Answer with the number only.", "63"),
    ("What is the capital of France? One word.", "paris"),
    ("What is the capital of Japan? One word.", "tokyo"),
    ("What is the capital of Italy? One word.", "rome"),
    ("What is the chemical symbol for gold?", "au"),
    ("What is the chemical symbol for iron?", "fe"),
    ("How many legs does a spider have? Number only.", "8"),
    ("How many days are in a leap year? Number only.", "366"),
    ("Which planet is known as the red planet? One word.", "mars"),
    ("Spell 'cat' backwards. One word.", "tac"),
    ("What is the next number: 2, 4, 8, 16? Number only.", "32"),
    ("What is the opposite of 'hot'? One word.", "cold"),
    ("What colour do blue and yellow make? One word.", "green"),
    ("What is the square root of 81? Number only.", "9"),
    ("Who wrote Romeo and Juliet? Surname only.", "shakespeare"),
    (
        "What is the freezing point of water in Celsius? Number only.",
        "0",
    ),
    ("What is 15% of 200? Number only.", "30"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    tuned_at: String,
    gain_percent: Option<f64>,
    /// Length and modification time of every part of the model, so it is hashed only when tuned.
    stamp: Vec<(u64, u64)>,
    model_hash: String,
}

#[derive(Debug)]
struct Entry {
    run: TuneRun,
    /// Sending `true` stops the run.
    cancel: watch::Sender<bool>,
}

/// The tuning runs since the daemon started, and where the profiles are kept.
#[derive(Debug)]
pub(crate) struct Tuning {
    /// The data folder; `None` in tests, which keeps nothing.
    data: Option<PathBuf>,
    runs: Mutex<Vec<Entry>>,
    next_id: AtomicU64,
    /// Serialises reads and writes of the two files.
    files: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is a single assignment or insert, so the state stays consistent.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Tuning {
    pub(crate) fn new(data: Option<PathBuf>) -> Self {
        Tuning {
            data,
            runs: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(0),
            files: Mutex::new(()),
        }
    }

    fn runs(&self) -> Vec<TuneRun> {
        lock(&self.runs).iter().map(|e| e.run.clone()).collect()
    }

    fn running(&self) -> bool {
        lock(&self.runs).iter().any(|e| e.run.state == "running")
    }

    /// A new running run for `model`, refused while another runs.
    fn begin(&self, model: &str) -> Result<(TuneRun, watch::Receiver<bool>), String> {
        let mut runs = lock(&self.runs);
        if runs.iter().any(|e| e.run.state == "running") {
            return Err("A model is already being tuned; wait for it or cancel it.".into());
        }
        while runs.len() >= KEEP_RUNS {
            runs.remove(0);
        }
        let run = TuneRun {
            run_id: format!("tune-{}", self.next_id.fetch_add(1, Ordering::Relaxed) + 1),
            model: model.to_string(),
            state: "running".into(),
            step: Some("starting".into()),
            trials: 0,
            message: None,
        };
        let (cancel, cancelled) = watch::channel(false);
        runs.push(Entry {
            run: run.clone(),
            cancel,
        });
        Ok((run, cancelled))
    }

    /// Asks a running run to stop; false when no running run has that id.
    fn cancel(&self, run_id: &str) -> bool {
        lock(&self.runs)
            .iter()
            .find(|e| e.run.run_id == run_id && e.run.state == "running")
            .is_some_and(|e| e.cancel.send(true).is_ok())
    }

    /// Changes a running run; `None` when it is not running.
    fn update(&self, run_id: &str, change: impl FnOnce(&mut TuneRun)) -> Option<TuneRun> {
        let mut runs = lock(&self.runs);
        let entry = runs
            .iter_mut()
            .find(|e| e.run.run_id == run_id && e.run.state == "running")?;
        change(&mut entry.run);
        Some(entry.run.clone())
    }

    fn records(&self) -> Result<BTreeMap<String, Record>, String> {
        let Some(path) = self.data.as_ref().map(|dir| dir.join(RECORDS_FILE)) else {
            return Ok(BTreeMap::new());
        };
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| format!("{} cannot be read: {error}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(format!("{} cannot be read: {error}", path.display())),
        }
    }

    /// Keeps a found profile and its record.
    fn save(&self, model: &str, profile: Profile, record: Record) -> Result<(), String> {
        let data = self.data.as_ref().ok_or("there is no data folder")?;
        let _files = lock(&self.files);
        let mut records = self.records()?;
        records.insert(model.to_string(), record);
        ProfileStore::open(data.join(PROFILES_FILE))
            .and_then(|mut store| store.put(model, profile))
            .map_err(|error| error.to_string())?;
        let path = data.join(RECORDS_FILE);
        let bytes = serde_json::to_vec_pretty(&records).map_err(|error| error.to_string())?;
        imperium_api::fs::replace_file(&path, path.with_extension("json.tmp"), bytes)
            .map_err(|error| format!("{} cannot be written: {error}", path.display()))
    }

    /// The profiles that are valid for `models` as they are on disk, `build` and `machine`.
    fn valid(
        &self,
        models: &[LocalModel],
        build: &str,
        machine: &str,
    ) -> Result<Vec<(TunedModel, TunedSettings)>, String> {
        let Some(data) = self.data.as_ref() else {
            return Ok(Vec::new());
        };
        let _files = lock(&self.files);
        let records = self.records()?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let mut store =
            ProfileStore::open(data.join(PROFILES_FILE)).map_err(|error| error.to_string())?;
        let mut found = Vec::new();
        for (id, record) in records {
            let current = models.iter().find(|model| model.id == id);
            if current.and_then(|model| stamp(model).ok()) != Some(record.stamp.clone()) {
                continue;
            }
            let key = ProfileKey {
                model_hash: record.model_hash,
                runtime_build: build.to_string(),
                hardware: machine.to_string(),
            };
            if let Some(profile) = store.get(&id, &key).map_err(|error| error.to_string())? {
                let tuned = TunedModel {
                    model: id,
                    tuned_at: record.tuned_at,
                    gain_percent: record.gain_percent,
                };
                found.push((tuned, profile.settings));
            }
        }
        Ok(found)
    }
}

/// Every part of a model, in order.
fn part_paths(model: &LocalModel) -> Vec<PathBuf> {
    if model.parts <= 1 {
        return vec![model.path.clone()];
    }
    (1..=model.parts)
        .map(|part| {
            model
                .path
                .with_file_name(format!("{}-{part:05}-of-{:05}.gguf", model.id, model.parts))
        })
        .collect()
}

fn stamp(model: &LocalModel) -> std::io::Result<Vec<(u64, u64)>> {
    part_paths(model)
        .iter()
        .map(|path| {
            let meta = std::fs::metadata(path)?;
            let modified = meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs());
            Ok((meta.len(), modified))
        })
        .collect()
}

/// The `llama-server` a profile is tied to.
fn runtime_build(hardware: &Hardware, server: &(String, PathBuf)) -> String {
    crate::bench::fingerprint(hardware, "llamacpp", &server.0, &server.1).0
}

fn valid_now(
    tuning: &Tuning,
    supervisor: &Supervisor,
    hardware: &Hardware,
    server: &(String, PathBuf),
) -> Vec<(TunedModel, TunedSettings)> {
    // Until the server is found its build is unknown, and a lookup under the wrong build would
    // drop the profile.
    if !Path::is_file(&server.1) {
        return Vec::new();
    }
    tuning
        .valid(
            &supervisor.models(),
            &runtime_build(hardware, server),
            &hardware_fingerprint(hardware),
        )
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "tuned profiles are not used");
            Vec::new()
        })
}

/// Hands the supervisor the tuned profiles that are valid now.
pub(super) fn refresh(
    tuning: &Tuning,
    supervisor: &Supervisor,
    hardware: &Hardware,
    server: &(String, PathBuf),
) {
    let profiles: HashMap<String, TunedSettings> = valid_now(tuning, supervisor, hardware, server)
        .into_iter()
        .map(|(tuned, settings)| (tuned.model, settings))
        .collect();
    supervisor.set_tuned_profiles(profiles);
}

impl LocalRuntime {
    pub(crate) fn tuning_running(&self) -> bool {
        self.tuning.running()
    }
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

/// `models.tune_status`.
pub(crate) fn status(state: &DaemonState) -> ModelTuneStatusResult {
    let in_use = state.settings().models.local.tuned_profiles;
    let (models, runs) = state
        .local_runtime()
        .map_or_else(Default::default, |local| {
            let models = valid_now(
                &local.tuning,
                &local.supervisor,
                &local.hardware,
                &local.server(),
            )
            .into_iter()
            .map(|(tuned, _)| tuned)
            .collect();
            (models, local.tuning.runs())
        });
    ModelTuneStatusResult {
        models,
        runs,
        in_use,
    }
}

/// `models.tune_cancel`.
pub(crate) fn cancel(state: &DaemonState, run_id: &str) -> bool {
    state
        .local_runtime()
        .is_some_and(|local| local.tuning.cancel(run_id))
}

/// `models.tune`: checks the model, starts the search, and returns the run.
pub(crate) fn start(
    state: Arc<DaemonState>,
    params: ModelTuneParams,
) -> Result<TuneRun, ErrorObject> {
    let local = state
        .local_runtime()
        .ok_or_else(|| invalid("No local models are set up; add a model folder first."))?;
    let wanted = params.model.trim();
    let id = wanted.strip_prefix("llamacpp:").unwrap_or(wanted);
    let row = state
        .local_models()
        .models
        .into_iter()
        .find(|row| row.id == id)
        .ok_or_else(|| {
            invalid(format!(
                "no local model {wanted:?} in the model folders; see models.local"
            ))
        })?;
    if let Some(problem) = &row.problem {
        return Err(invalid(format!("{id} cannot run here: {problem}")));
    }
    if !row.enabled {
        return Err(invalid(format!(
            "{id} is turned off (\"Use this model\" in Settings → Models)"
        )));
    }
    if row.runtime != "llamacpp" || local.supervisor.cpu_lane(id).is_some() {
        return Err(invalid(
            "Only llama.cpp models that are not pinned to the CPU can be tuned.",
        ));
    }
    if !Path::is_file(&local.server().1) {
        return Err(invalid("llama.cpp is not installed yet; install it first."));
    }
    if state
        .bench()
        .runs()
        .iter()
        .any(|run| run.state == "running")
    {
        return Err(invalid(
            "A benchmark is running; wait for it or cancel it first.",
        ));
    }
    if local
        .supervisor
        .loaded()
        .iter()
        .any(|loaded| loaded.model_id == id && loaded.idle_for.is_none())
    {
        return Err(invalid(format!("{id} is in use; tune it once it is idle.")));
    }
    let (run, cancelled) = local.tuning.begin(id).map_err(invalid)?;
    state.announce(MODEL_TUNE_PROGRESS, &run);
    let minutes = params
        .time_limit_min
        .unwrap_or(DEFAULT_MINUTES)
        .clamp(1, MAX_MINUTES);
    let limit = Duration::from_secs(u64::from(minutes) * 60);
    let task = tokio::spawn(run_search(
        Arc::clone(&state),
        run.clone(),
        limit,
        cancelled,
    ));
    // A run whose task panics must not stay `running` for ever.
    let run_id = run.run_id.clone();
    tokio::spawn(async move {
        if task.await.is_err_and(|error| error.is_panic()) {
            tracing::error!(run = %run_id, "the tuning task panicked");
            finish(
                &state,
                &run_id,
                "failed",
                Some("Tuning stopped unexpectedly.".into()),
            );
        }
    });
    Ok(run)
}

fn announce_update(state: &DaemonState, run_id: &str, change: impl FnOnce(&mut TuneRun)) {
    if let Some(local) = state.local_runtime()
        && let Some(run) = local.tuning.update(run_id, change)
    {
        state.announce(MODEL_TUNE_PROGRESS, run);
    }
}

fn finish(state: &DaemonState, run_id: &str, end: &str, message: Option<String>) {
    announce_update(state, run_id, |run| {
        run.state = end.into();
        run.step = None;
        run.message = message;
    });
}

async fn run_search(
    state: Arc<DaemonState>,
    run: TuneRun,
    limit: Duration,
    cancelled: watch::Receiver<bool>,
) {
    let (end, message) = match search_and_keep(&state, &run, limit, cancelled).await {
        Ok(Ended::Saved(note)) => ("done", note),
        Ok(Ended::Cancelled) => ("cancelled", Some("Stopped; nothing was saved.".into())),
        Err(error) => {
            tracing::warn!(model = %run.model, %error, "tuning failed");
            ("failed", Some(error))
        }
    };
    finish(&state, &run.run_id, end, message);
}

/// Ends the trial however the run ends, a panic included.
struct Trial(Arc<Supervisor>, String);

impl Drop for Trial {
    fn drop(&mut self) {
        self.0.end_tuning_trial(&self.1);
    }
}

/// The values tried around the untuned `launch` of a model, `cores` wide.
fn search_space(start: &TunedSettings, cores: usize) -> SearchSpace {
    let cores = u32::try_from(cores).unwrap_or(u32::MAX);
    let mut threads = vec![cores / 2, cores - cores / 4, cores];
    threads.retain(|n| *n > 0);
    threads.dedup();
    let moe = start.cpu_moe_layers;
    let cpu_moe_layers = if moe == 0 {
        Vec::new()
    } else {
        vec![moe.saturating_sub(2), moe.saturating_add(2)]
    };
    SearchSpace {
        cpu_moe_layers,
        threads,
        batch_sizes: vec![(2048, 512), (1024, 256), (512, 128)],
        flash_attn: vec![true, false],
        cache_types: vec!["f16".into(), "q8_0".into()],
        contexts: Some(start.context / 2)
            .filter(|half| *half >= MIN_CONTEXT)
            .into_iter()
            .collect(),
        mmap: vec![true, false],
        draft: start.draft.clone(),
    }
}

/// `launch` as the search's starting settings.
fn starting(launch: &ModelLaunch, cpu_moe_layers: u32) -> TunedSettings {
    TunedSettings {
        cpu_moe_layers,
        threads: 0,
        batch_size: 0,
        ubatch_size: 0,
        flash_attn: launch.flash_attn != "off",
        cache_type: launch.cache_type_k.clone(),
        context: launch.context,
        mmap: true,
        draft: launch.draft.as_ref().map(|draft| draft.model.clone()),
        held: UserSet::default(),
    }
}

/// How much faster `best` runs the reference workload than the untuned `first`, in percent.
fn gain(first: Option<Measurement>, best: Measurement) -> Option<f64> {
    let (before, after) = (first?.workload_seconds()?, best.workload_seconds()?);
    Some((before / after - 1.0) * 100.0)
}

/// How a search that did not fail ended.
enum Ended {
    /// A profile was saved, with a note on why the search stopped early, if it did.
    Saved(Option<String>),
    Cancelled,
}

/// Runs the search and saves what it found.
async fn search_and_keep(
    state: &Arc<DaemonState>,
    run: &TuneRun,
    limit: Duration,
    cancelled: watch::Receiver<bool>,
) -> Result<Ended, String> {
    let local = state.local_runtime().ok_or("no local models are set up")?;
    let supervisor = Arc::clone(&local.supervisor);
    let id = run.model.clone();
    let model = supervisor
        .models()
        .into_iter()
        .find(|model| model.id == id)
        .ok_or_else(|| format!("{id} is no longer in the model folders"))?;
    announce_update(state, &run.run_id, |run| {
        run.step = Some("reading the model file".into());
    });
    let before = stamp(&model).map_err(|error| error.to_string())?;
    let paths = part_paths(&model);
    let model_hash = tokio::task::spawn_blocking(move || hash_model_files(&paths))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let build = runtime_build(&local.hardware, &local.server());

    let launch = supervisor.untuned_launch(&id);
    let planned = supervisor
        .plan_tuned(&id, &launch, &starting(&launch, 0))
        .map_or(0, |placement| placement.cpu_moe_layers);
    let start = starting(&launch, planned);
    let request = TuningRequest {
        space: search_space(&start, local.hardware.cpu_cores),
        user: supervisor.tuning_user_set(&id),
        budget: supervisor.budget(),
        time_limit: limit,
    };
    let trial = Trial(Arc::clone(&supervisor), id.clone());
    let mut backend = Backend {
        state: Arc::clone(state),
        supervisor: Arc::clone(&supervisor),
        model: id.clone(),
        run_id: run.run_id.clone(),
        initial: start.clone(),
        cancelled: cancelled.clone(),
        http: reqwest::Client::new(),
        lease: None,
        memory: None,
    };
    let plan = {
        let (supervisor, id, launch) = (Arc::clone(&supervisor), id.clone(), launch.clone());
        move |settings: &TunedSettings| supervisor.plan_tuned(&id, &launch, settings)
    };
    let report: TuningReport = tune(&mut backend, request, plan, cancelled.clone()).await;
    backend.lease = None;
    drop(trial);
    // The next call loads the model as the settings and the kept profile say.
    match supervisor.unload(&id).await {
        Ok(()) | Err(UnloadError::NotLoaded(_)) => {}
        // It is stale and restarts once idle.
        Err(error) => tracing::warn!(%error, "the tuned model stays loaded for now"),
    }
    if report.stopped == Stopped::Cancelled || *cancelled.borrow() {
        return Ok(Ended::Cancelled);
    }
    let first = report
        .trials
        .first()
        .and_then(|trial| trial.outcome.as_ref().ok().copied());
    let Some((settings, measurement)) = report.best else {
        let why = report
            .trials
            .first()
            .and_then(|trial| trial.outcome.as_ref().err())
            .map_or_else(|| format!("{:?}", report.stopped), |why| format!("{why:?}"));
        return Err(format!("No configuration could be measured: {why}"));
    };
    if stamp(&model).map_err(|error| error.to_string())? != before {
        return Err("the model file changed while it was tuned".into());
    }
    let key = ProfileKey {
        model_hash: model_hash.clone(),
        runtime_build: build,
        hardware: hardware_fingerprint(&local.hardware),
    };
    local.tuning.save(
        &id,
        Profile {
            key,
            settings,
            measurement,
        },
        Record {
            tuned_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            gain_percent: gain(first, measurement),
            stamp: before,
            model_hash,
        },
    )?;
    local.refresh_tuned();
    Ok(Ended::Saved(match report.stopped {
        Stopped::Completed => None,
        Stopped::TimedOut => Some("The time limit was reached; the best so far is kept.".into()),
        Stopped::OutOfMemory | Stopped::OverBudget => {
            Some("Stopped at the memory limit; the best so far is kept.".into())
        }
        Stopped::Cancelled => None,
    }))
}

/// The daemon's supervisor as the search's backend.
struct Backend {
    state: Arc<DaemonState>,
    supervisor: Arc<Supervisor>,
    model: String,
    run_id: String,
    /// The untuned start, which loads with no trial settings.
    initial: TunedSettings,
    cancelled: watch::Receiver<bool>,
    http: reqwest::Client,
    lease: Option<imperium_api::LocalLease>,
    memory: Option<MemoryWatch>,
}

fn trial_error(message: String) -> TrialError {
    let lower = message.to_ascii_lowercase();
    if lower.contains("out of memory") || lower.contains("failed to allocate") {
        TrialError::OutOfMemory
    } else {
        TrialError::Failed(message)
    }
}

impl Backend {
    async fn load(&mut self, settings: &TunedSettings) -> Result<(), TrialError> {
        let initial = *settings == self.initial;
        self.lease = None;
        self.memory = None;
        self.supervisor
            .begin_tuning_trial(&self.model, (!initial).then(|| settings.clone()));
        match self.supervisor.unload(&self.model).await {
            Ok(()) | Err(UnloadError::NotLoaded(_)) => {}
            Err(error) => return Err(TrialError::Failed(error.to_string())),
        }
        // Restoring after a cancel loads nothing: the next call does.
        if initial && *self.cancelled.borrow() {
            return Ok(());
        }
        announce_update(&self.state, &self.run_id, |run| {
            run.trials += 1;
            run.step = Some(format!("configuration {}", run.trials));
        });
        self.memory = Some(MemoryWatch::start(
            Arc::clone(&self.supervisor),
            self.model.clone(),
        ));
        let request = LocalRequest {
            priority: Priority::Background,
            prompt_tokens: Some(PROMPT_ESTIMATE),
            extra_reply: 0,
            expected_prompt: None,
            uncapped: false,
        };
        let caller = holder("tune", &self.run_id);
        let lease = self
            .supervisor
            .acquire_with(&self.model, &caller, request)
            .await
            .map_err(|error| trial_error(error.to_string()))?;
        self.lease = Some(lease);
        Ok(())
    }

    /// The URL and the common body of a request on the loaded model.
    fn request(&self, prompt: &str, max_tokens: u32) -> Result<(String, Value), TrialError> {
        let lease = self
            .lease
            .as_ref()
            .ok_or_else(|| TrialError::Failed("the model is not loaded".into()))?;
        let mut body = json!({
            "model": self.model,
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": lease.max_tokens.map_or(max_tokens, |cap| cap.min(max_tokens)),
            "temperature": 0,
            "seed": 1,
            "cache_prompt": false,
            "chat_template_kwargs": {"enable_thinking": false},
        });
        if let Some(slot) = lease.slot {
            body["id_slot"] = json!(slot);
        }
        let url = format!("{}/chat/completions", lease.base_url.trim_end_matches('/'));
        Ok((url, body))
    }

    /// The machine's CPU and busiest GPU, in percent.
    async fn usage(mut probe: SystemProbe) -> (SystemProbe, f64, f64) {
        let read = tokio::task::spawn_blocking(move || {
            let sample = probe.sample(&[]);
            let gpu = sample
                .gpus
                .iter()
                .filter_map(|gpu| gpu.utilization_percent)
                .fold(0.0_f32, f32::max);
            (probe, f64::from(sample.cpu_percent), f64::from(gpu))
        })
        .await;
        read.unwrap_or_else(|_| (SystemProbe::new(), 0.0, 0.0))
    }

    async fn measured(&mut self) -> Result<Measurement, TrialError> {
        let prompt = format!(
            "{}Summarise the text above in three sentences.",
            PASSAGE.repeat(10)
        );
        let (url, mut body) = self.request(&prompt, 128)?;
        body["stream"] = json!(true);
        body["stream_options"] = json!({"include_usage": true});
        let (probe, _, _) = Self::usage(SystemProbe::new()).await;
        let streamed = stream_once(&self.http, &url, &body, FIRST_TOKEN_LIMIT, IDLE_LIMIT)
            .await
            .map_err(trial_error)?;
        let (_, cpu_percent, gpu_percent) = Self::usage(probe).await;
        let peak = self
            .memory
            .take()
            .map(MemoryWatch::finish)
            .unwrap_or_default();
        // Without a reading the memory check cannot pass.
        let peak_ram_bytes = peak
            .ram
            .ok_or_else(|| TrialError::Failed("the server's memory could not be read".into()))?;
        let prompt_tokens = streamed
            .prompt_tokens
            .ok_or_else(|| TrialError::Failed("the server reported no prompt size".into()))?;
        let generated = streamed
            .completion_tokens
            .unwrap_or(streamed.chunks)
            .saturating_sub(1);
        Ok(Measurement {
            prompt_tokens_per_s: f64::from(prompt_tokens) / streamed.ttft.as_secs_f64(),
            generation_tokens_per_s: f64::from(generated) / streamed.generating.as_secs_f64(),
            gpu_percent,
            cpu_percent,
            peak_ram_bytes,
            peak_vram_bytes: peak.vram.unwrap_or(0),
        })
    }

    async fn scored(&mut self) -> Result<f64, TrialError> {
        let mut correct = 0_u32;
        for (question, answer) in SCORED {
            let (url, body) = self.request(question, 32)?;
            let reply: Value = tokio::time::timeout(IDLE_LIMIT, async {
                self.http
                    .post(url)
                    .json(&body)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await
            })
            .await
            .map_err(|_| TrialError::Failed("the model stopped answering".into()))?
            .map_err(|error| TrialError::Failed(error.without_url().to_string()))?;
            let text = reply["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase();
            if text.contains(answer) {
                correct += 1;
            }
        }
        Ok(f64::from(correct) * 100.0 / SCORED.len() as f64)
    }
}

impl TuningBackend for Backend {
    fn current(&self) -> TunedSettings {
        self.initial.clone()
    }

    fn apply<'a>(&'a mut self, settings: &'a TunedSettings) -> TuningFuture<'a, ()> {
        Box::pin(self.load(settings))
    }

    fn measure(&mut self) -> TuningFuture<'_, Measurement> {
        Box::pin(self.measured())
    }

    fn score(&mut self) -> TuningFuture<'_, f64> {
        Box::pin(self.scored())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_run_at_a_time_and_a_running_run_can_be_cancelled() {
        let tuning = Tuning::new(None);
        let (run, cancelled) = tuning.begin("a").unwrap();
        assert!(tuning.begin("b").is_err());
        assert!(!tuning.cancel("tune-99"));
        assert!(!*cancelled.borrow());
        assert!(tuning.cancel(&run.run_id));
        assert!(*cancelled.borrow());
        tuning.update(&run.run_id, |run| run.state = "cancelled".into());
        assert!(!tuning.cancel(&run.run_id));
        assert!(tuning.begin("b").is_ok());
    }

    #[test]
    fn a_saved_profile_is_valid_only_for_its_file_build_and_machine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gguf");
        std::fs::write(&path, b"weights").unwrap();
        let model = LocalModel {
            id: "a".into(),
            path: path.clone(),
            parts: 1,
            size_bytes: 7,
            info: Default::default(),
            mmproj: None,
            repo: None,
            format: imperium_local::scan::Format::Gguf,
        };
        let tuning = Tuning::new(Some(dir.path().to_path_buf()));
        let model_hash = hash_model_files(std::slice::from_ref(&path)).unwrap();
        let start = TunedSettings {
            cpu_moe_layers: 0,
            threads: 4,
            batch_size: 0,
            ubatch_size: 0,
            flash_attn: true,
            cache_type: "f16".into(),
            context: 8192,
            mmap: true,
            draft: None,
            held: UserSet::default(),
        };
        let measurement = Measurement {
            prompt_tokens_per_s: 100.0,
            generation_tokens_per_s: 20.0,
            gpu_percent: 0.0,
            cpu_percent: 0.0,
            peak_ram_bytes: 1,
            peak_vram_bytes: 1,
        };
        let key = ProfileKey {
            model_hash: model_hash.clone(),
            runtime_build: "b1".into(),
            hardware: "machine".into(),
        };
        let record = Record {
            tuned_at: "2026-01-02T03:04:05Z".into(),
            gain_percent: Some(12.0),
            stamp: stamp(&model).unwrap(),
            model_hash,
        };
        let profile = Profile {
            key,
            settings: start,
            measurement,
        };
        tuning.save("a", profile, record).unwrap();
        let models = [model];
        let found = tuning.valid(&models, "b1", "machine").unwrap();
        assert_eq!(found[0].0.gain_percent, Some(12.0));
        std::fs::write(&path, b"other weights").unwrap();
        assert!(tuning.valid(&models, "b1", "machine").unwrap().is_empty());
    }

    #[test]
    fn the_gain_compares_the_reference_workload() {
        let at = |speed: f64| Measurement {
            prompt_tokens_per_s: speed * 4.0,
            generation_tokens_per_s: speed,
            gpu_percent: 0.0,
            cpu_percent: 0.0,
            peak_ram_bytes: 0,
            peak_vram_bytes: 0,
        };
        let gained = gain(Some(at(10.0)), at(12.0)).unwrap();
        assert!((gained - 20.0).abs() < 1e-9, "{gained}");
        assert_eq!(gain(None, at(12.0)), None);
    }
}
