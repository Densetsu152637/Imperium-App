//! The daemon's local model runtime: scanned folders, the hardware probe, and the supervisor.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use imperium_config::{ModelPlacement, Paths, Settings};
use imperium_local::hardware::{Hardware, probe};
use imperium_local::hf::Weights;
use imperium_local::planner::{Budget, Placement};
use imperium_local::process::ProcessLauncher;
use imperium_local::runtime::{
    Roots, SOURCE_CUSTOM, SOURCE_DETECTED, llama_cpp_ref, resolve, server_path,
};
use imperium_local::runtime_check::home_dir;
use imperium_local::scan::{Format, Scan, Skipped, scan};
use imperium_local::supervisor::{CPU_LANE_SLOTS, CpuLane, LoadedStatus, Runtimes, Supervisor};
use imperium_protocol::methods::{
    GpuInfo, HardwareInfo, LocalModelListResult, LocalModelRow, RuntimeInfo, SkippedModel,
};

pub(crate) mod tune;

use crate::residency::{MachineProbe, MemoryProbe, ResidencyController};

mod support;

use self::support::Support;
pub(crate) use self::support::refuse_unusable_default;

/// vLLM runs natively on Linux (including inside WSL2). On Windows it runs inside a WSL2
/// distribution when one is set up ([`imperium_local::wsl`]); elsewhere its models are listed but
/// cannot load.
const VLLM_NATIVE: bool = cfg!(target_os = "linux");

#[derive(Debug)]
pub struct LocalRuntime {
    pub supervisor: Arc<Supervisor>,
    /// Decides what the supervisor keeps in memory ([`crate::residency`]).
    pub residency: Arc<ResidencyController>,
    /// The folders and what the last scan skipped; both change when they are scanned again.
    scanned: Mutex<(Vec<PathBuf>, Vec<Skipped>)>,
    hardware: Hardware,
    /// The runtime pack (or `custom`) and the `llama-server` models are loaded with; they
    /// change when the user picks another server or installs a pack.
    server: Arc<Mutex<(String, PathBuf)>>,
    /// Starts the servers; `None` in tests that use a fake.
    launcher: Option<Arc<ProcessLauncher>>,
    /// Whether vLLM models can load here: Linux, or Windows with vLLM set up in WSL2.
    vllm_available: bool,
    /// The data folder, where an approved `cursus-server` is recorded
    /// ([`imperium_local::cursus_runtime`]); `None` in tests.
    cursus_data: Option<PathBuf>,
    /// Tuning runs and the tuned-profile files ([`tune`]).
    tuning: Arc<tune::Tuning>,
    /// Which models the server in use is too old for.
    support: Arc<Support>,
}

fn set_server(
    slot: &Mutex<(String, PathBuf)>,
    launcher: Option<&ProcessLauncher>,
    label: String,
    server: PathBuf,
) {
    tracing::info!(source = %label, server = %server.display(), "llama-server for new model loads");
    if let Some(launcher) = launcher {
        launcher.set_program(imperium_local::backend::LLAMA_CPP, server.clone());
    }
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = (label, server);
}

/// Folders to scan: `models.folders`, plus the download folder when it exists and is not
/// already inside one of them.
pub(crate) fn scan_folders(paths: &Paths, settings: &Settings) -> Vec<PathBuf> {
    let mut folders = settings.models.folders.clone();
    let downloads = settings.models.download_dir(paths.data_dir());
    if downloads.is_dir() && !folders.iter().any(|folder| downloads.starts_with(folder)) {
        folders.push(downloads);
    }
    folders
}

/// Scans `folders`, with what the Hub's card tags said of the downloaded models put on them.
fn scan_marked(paths: &Paths, settings: &Settings, folders: &[PathBuf]) -> Scan {
    let mut found = scan(folders);
    crate::hub_tags::mark(
        paths.data_dir(),
        &settings.models.download_dir(paths.data_dir()),
        &mut found.models,
    );
    found
}

/// The local models pinned to the CPU lane by `placement = "cpu"` rows of the model table, with
/// how each is served.
pub(crate) fn cpu_pins(settings: &Settings) -> HashMap<String, CpuLane> {
    settings
        .models
        .catalog
        .iter()
        .filter(|entry| entry.placement == ModelPlacement::Cpu)
        .filter_map(|entry| {
            Some((
                entry.llamacpp_model()?.to_string(),
                CpuLane {
                    slots: entry.parallel.unwrap_or(CPU_LANE_SLOTS),
                    context: entry.context,
                    max_wait_s: entry.max_wait_s,
                },
            ))
        })
        .collect()
}

impl LocalRuntime {
    /// A runtime around a supervisor the caller started, planned against `hardware`: how tests
    /// give the daemon models served by a fake launcher.
    pub fn with_supervisor(supervisor: Arc<Supervisor>, hardware: Hardware) -> Self {
        // The budget stays the one the test planned against: no probe.
        let residency = ResidencyController::new(&supervisor, None);
        residency.start();
        LocalRuntime {
            supervisor,
            residency,
            scanned: Mutex::new((Vec::new(), Vec::new())),
            hardware,
            server: Arc::new(Mutex::new(("cpu".into(), PathBuf::from("llama-server")))),
            launcher: None,
            vllm_available: VLLM_NATIVE,
            cursus_data: None,
            tuning: Arc::new(tune::Tuning::new(None)),
            support: Arc::default(),
        }
    }

    /// Scans the model folders ([`scan_folders`]), probes the hardware, and starts the
    /// supervisor. `None` when there is nothing to scan. Must run inside the Tokio runtime.
    pub fn start(paths: &Paths, settings: &Settings) -> Option<Self> {
        // Servers a daemon that was killed left running.
        imperium_local::ledger::sweep(&paths.data_dir().join("logs"));
        let folders = scan_folders(paths, settings);
        if folders.is_empty() {
            return None;
        }
        let found = scan_marked(paths, settings, &folders);
        let hardware = probe(&settings.hardware);
        let llamacpp = &settings.runtime.llamacpp;
        let (pack, server) = server_path(llamacpp, &Roots::of(paths), &hardware);
        tracing::info!(
            models = found.models.len(),
            skipped = found.skipped.len(),
            %pack,
            vram_free_mib = hardware.vram_free_bytes() / (1024 * 1024),
            "local models scanned"
        );
        for skipped in &found.skipped {
            tracing::warn!(path = %skipped.path.display(), reason = %skipped.reason, "skipped model file");
        }
        let (launcher, vllm_available) = launcher_for(paths, settings, &server);
        let vllm = &settings.runtime.vllm;
        let runtimes = Runtimes {
            vllm: vllm.clone(),
            vllm_available,
            cursus: settings.runtime.cursus.clone(),
            // Read when the daemon starts, like the rest of runtime.cursus.
            cursus_cuda: imperium_local::cursus_runtime::approved_cuda(paths.data_dir()),
        };
        // Model servers that use the GPU select the compute clock profile while they live
        // (`[gpu]`, off by default; docs/plans/gpu-clock-profiles.md).
        let gpu_profiles = imperium_local::gpu_profile::GpuProfiles::from_settings(&settings.gpu);
        let supervisor = Supervisor::start(
            found.models,
            llamacpp.clone(),
            runtimes,
            &hardware,
            Arc::new(imperium_local::gpu_profile::GpuAccountingLauncher::new(
                Arc::clone(&launcher) as Arc<dyn imperium_local::supervisor::Launcher>,
                gpu_profiles,
            )),
        );
        supervisor.use_recovery_store(paths.data_dir());
        supervisor.set_cpu_pinned(cpu_pins(settings));
        supervisor.set_not_offered(switched_off(&supervisor, settings));
        // Memory estimates corrected by what benchmark runs measured on this hardware.
        let (fingerprint, _) = crate::bench::fingerprint(&hardware, "llamacpp", &pack, &server);
        supervisor.set_calibration(Arc::new(imperium_local::calibration::Calibration::open(
            &paths.data_dir().join("calibration"),
            &fingerprint,
        )));
        let probe: Arc<dyn MemoryProbe> = Arc::new(MachineProbe {
            overrides: settings.hardware.clone(),
        });
        let residency = ResidencyController::new(&supervisor, Some(probe));
        residency.start();
        crate::runtime_lock::start(&supervisor);
        let local = LocalRuntime {
            supervisor,
            residency,
            scanned: Mutex::new((folders, found.skipped)),
            hardware,
            server: Arc::new(Mutex::new((pack, server))),
            launcher: Some(launcher),
            vllm_available,
            cursus_data: Some(paths.data_dir().to_path_buf()),
            tuning: Arc::new(tune::Tuning::new(Some(paths.data_dir().to_path_buf()))),
            support: Arc::default(),
        };
        local
            .supervisor
            .set_use_tuned_profiles(settings.models.local.tuned_profiles);
        local.refresh_tuned();
        local.detect_if_missing(paths, settings);
        if settings.models.local.enabled && tokio::runtime::Handle::try_current().is_ok() {
            drop(local.read_support());
        }
        Some(local)
    }

    /// Why a Cursus model cannot load, if it cannot: its file's own problem, or no approved
    /// `cursus-server` (there are no releases yet; the user builds and approves one).
    fn cursus_problem(&self, model: &imperium_local::scan::LocalModel) -> Option<String> {
        if model.format != Format::CursusSafetensors {
            return model.info.load_problem.clone();
        }
        if let Some(problem) = &model.info.load_problem {
            return Some(problem.clone());
        }
        let data = self.cursus_data.as_deref()?;
        match imperium_local::cursus_runtime::approved(data) {
            Ok(Some(_)) => None,
            Ok(None) => match imperium_local::cursus_release::installed(data) {
                Ok(Some(_)) => None,
                Ok(None) => Some(imperium_local::cursus_runtime::HOW_TO_INSTALL.to_string()),
                Err(problem) => Some(problem),
            },
            Err(problem) => Some(problem),
        }
    }

    /// The hardware the models are planned against.
    pub fn hardware(&self) -> &Hardware {
        &self.hardware
    }

    /// The runtime pack (or `custom`) and `llama-server` in use.
    pub fn server(&self) -> (String, PathBuf) {
        self.server
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Loads models from now on with the `llama-server` `settings` name (a custom path or the
    /// runtime pack); models already loaded keep theirs until they are unloaded.
    pub fn use_server(&self, paths: &Paths, settings: &Settings) {
        let (pack, server) = server_path(
            &settings.runtime.llamacpp,
            &Roots::of(paths),
            &self.hardware,
        );
        self.set_server(pack, server);
        self.detect_if_missing(paths, settings);
    }

    /// Asks `hooks` before and after each llama.cpp model loads, so a missing runtime is
    /// installed when a model first needs it.
    pub fn set_runtime_hooks(&self, hooks: Arc<dyn imperium_local::process::RuntimeHooks>) {
        if let Some(launcher) = &self.launcher {
            launcher.set_hooks(hooks);
        }
    }

    /// Loads models from now on with `server`, labelled `label` (a build, `custom`, or
    /// `detected`).
    pub fn set_server(&self, label: String, server: PathBuf) {
        set_server(&self.server, self.launcher.as_deref(), label, server);
        self.refresh_tuned();
        if tokio::runtime::Handle::try_current().is_ok() {
            drop(self.read_support());
        }
    }

    /// When neither a custom `llama-server` nor an installed build is there, looks for a
    /// `llama-server` already on this machine in the background ([`resolve`]) and uses the best
    /// one found, unless the server was changed meanwhile.
    fn detect_if_missing(&self, paths: &Paths, settings: &Settings) {
        let current = self.server();
        if current.0 == SOURCE_CUSTOM
            || current.1.is_file()
            || tokio::runtime::Handle::try_current().is_err()
        {
            return;
        }
        let slot = Arc::clone(&self.server);
        let support = Arc::clone(&self.support);
        let launcher = self.launcher.clone();
        let hardware = self.hardware.clone();
        let llamacpp = settings.runtime.llamacpp.clone();
        let roots = Roots::of(paths);
        let (supervisor, tuning) = (Arc::clone(&self.supervisor), Arc::clone(&self.tuning));
        tokio::spawn(async move {
            let resolved = resolve(&llamacpp, &roots, &hardware, home_dir().as_deref()).await;
            if resolved.source != SOURCE_DETECTED {
                tracing::info!(
                    looked_for = %current.1.display(),
                    "no llama.cpp runtime installed and no usable llama-server found"
                );
                return;
            }
            let unchanged = *slot.lock().unwrap_or_else(PoisonError::into_inner) == current;
            if unchanged {
                set_server(
                    &slot,
                    launcher.as_deref(),
                    resolved.label(),
                    resolved.server,
                );
                let server = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
                tune::refresh(&tuning, &supervisor, &hardware, &server);
                support.refresh(&slot, &supervisor).await;
            }
        });
    }

    /// Scans the folders again, such as after a download, so new models can be used. The caller
    /// applies the per-model settings afterwards, reading them under the lock that serialises
    /// saves (see `DaemonState::rescan_local_models`), so a save made meanwhile is not undone.
    pub fn rescan(&self, paths: &Paths, settings: &Settings) {
        let folders = scan_folders(paths, settings);
        let found = scan_marked(paths, settings, &folders);
        tracing::info!(models = found.models.len(), "local models scanned again");
        self.supervisor.set_models(found.models);
        self.support.mark(&self.supervisor);
        *self.scanned.lock().unwrap_or_else(PoisonError::into_inner) = (folders, found.skipped);
        self.refresh_tuned();
    }

    /// Hands the supervisor the tuned profiles that are still valid.
    pub(crate) fn refresh_tuned(&self) {
        tune::refresh(
            &self.tuning,
            &self.supervisor,
            &self.hardware,
            &self.server(),
        );
    }

    /// `gpu`, `gpu (experts in RAM)`, `partial`, `cpu`, or `none`: how a model with `placement`
    /// would load.
    pub fn placement_label(&self, placement: Option<&Placement>, cpu_lane: bool) -> &'static str {
        if cpu_lane && placement.is_some() {
            "cpu"
        } else {
            placement_name(placement, &self.hardware)
        }
    }

    /// Hands the supervisor the per-model settings and CPU-lane pins in `settings`; loaded models
    /// whose launch shape changed restart once nothing is using them.
    pub fn apply_model_settings(&self, settings: &Settings) {
        self.supervisor
            .set_not_offered(switched_off(&self.supervisor, settings));
        self.supervisor.set_cpu_pinned(cpu_pins(settings));
        self.supervisor
            .set_model_settings(settings.runtime.llamacpp.models.clone());
        self.supervisor
            .set_use_tuned_profiles(settings.models.local.tuned_profiles);
    }

    /// The memory local models may use.
    pub fn budget(&self) -> Budget {
        self.supervisor.budget()
    }

    /// What `models.local` reports, with the configured folders and default model from
    /// `settings`.
    pub fn listing_with(&self, settings: &Settings) -> LocalModelListResult {
        let mut listing = self.listing();
        listing.configured_folders = settings
            .models
            .folders
            .iter()
            .map(|folder| folder.display().to_string())
            .collect();
        listing.default_model.clone_from(&settings.models.default);
        listing.default_notice = self.support.default_notice(settings, &self.supervisor);
        let unsupported: HashSet<String> = self
            .supervisor
            .unsupported()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        for row in &mut listing.models {
            row.alias = settings
                .runtime
                .llamacpp
                .models
                .get(&row.id)
                .and_then(|own| own.alias.clone());
            let spec = format!("{}:{}", row.runtime, row.id);
            // `enabled` is what may run: the model's own switch, the global one, and a llama.cpp
            // that knows the model.
            row.own_enabled = !settings.models.is_switched_off(&spec);
            let too_new =
                row.runtime == imperium_config::LLAMACPP_ENDPOINT && unsupported.contains(&row.id);
            row.enabled = !settings.models.is_disabled(&spec) && !too_new;
        }
        listing.local_enabled = settings.models.local.enabled;
        listing.enabled = !listing.configured_folders.is_empty() || !listing.models.is_empty();
        if let Some(hardware) = listing.hardware.as_mut() {
            // What a download is judged against, as `models.hf_files` judges it.
            let total = Budget::total(
                &self.hardware,
                settings.runtime.llamacpp.ram_headroom_mb * 1024 * 1024,
            );
            hardware.budget_total_vram_bytes = Some(total.vram_bytes);
            hardware.budget_total_ram_bytes = Some(total.ram_bytes);
        }
        listing
    }

    /// Why a model cannot load, if it cannot: its own problem, or no vLLM to serve its folder.
    fn model_problem(&self, model: &imperium_local::scan::LocalModel) -> Option<String> {
        if let Some(cause) = self.supervisor.unusable_cause(&model.id) {
            return Some(format!("unusable: it failed to load twice with {cause}"));
        }
        self.cursus_problem(model).or_else(|| {
            (model.format == Format::Safetensors && !self.vllm_available).then(|| {
                let message = if cfg!(windows) {
                    "vLLM, which serves Hugging Face folders, runs inside WSL2 on \
                     Windows: run `imperium runtime vllm setup --wsl`, or use a GGUF \
                     build of this model"
                } else {
                    "vLLM, which serves Hugging Face folders, runs on Linux or WSL2 \
                     only; use a GGUF build of this model here"
                };
                message.to_string()
            })
        })
    }

    /// One model's listing row: what it needs, where it would be placed and its live state.
    fn model_row(
        &self,
        model: &imperium_local::scan::LocalModel,
        loaded: &[LoadedStatus],
    ) -> LocalModelRow {
        let footprint = self.supervisor.footprint(model);
        let launch = self.supervisor.launch(&model.id);
        let placement = self.supervisor.placement_when_idle(model);
        let status = loaded.iter().find(|l| l.model_id == model.id);
        let cpu_lane = self.supervisor.cpu_slots(&model.id).is_some();
        let estimate = if status.is_some() {
            None
        } else {
            self.supervisor.estimate(model)
        };
        // A pool cut to fit beside the loaded models is all one agent could use.
        let planned_pool = estimate.map_or(launch.pool_tokens, |(_, pool)| pool).max(1);
        // While loaded, what its server was started with; else what loading it now would give,
        // or loading it with nothing else loaded when it does not fit now.
        let cpu_moe_layers = status
            .map(|s| s.cpu_moe_layers)
            .or(estimate.map(|(placed, _)| placed.cpu_moe_layers))
            .or(placement.map(|placed| placed.cpu_moe_layers))
            // The CPU lane keeps every layer in RAM.
            .filter(|_| !cpu_lane)
            .unwrap_or(0);
        let placement = placement.map(|placed| Placement {
            cpu_moe_layers,
            ..placed
        });
        let context = crate::model_config::listed_context(
            status.map(|s| s.context),
            launch.context,
            launch.pool_tokens,
            planned_pool,
        );
        let mut row = LocalModelRow {
            overhead_base_bytes: None,
            overhead_bytes_per_token: None,
            id: model.id.clone(),
            alias: None,
            reasoning: imperium_api::LocalModels::reasons(&*self.supervisor, &model.id)
                .unwrap_or_else(|| imperium_api::reasoning_by_name(&model.id)),
            runtime: model.format.endpoint().into(),
            path: model.path.display().to_string(),
            repo: model.repo.clone(),
            mmproj: model.mmproj.as_ref().map(|path| path.display().to_string()),
            problem: self.model_problem(model),
            recovery: self.supervisor.recovery_problem(&model.id),
            refusals_removed: model.refusals_removed(),
            architecture: model.info.architecture.clone(),
            quantization: model.info.quantization_label(&model.path),
            parts: model.parts,
            size_bytes: model.size_bytes,
            context_length: model.info.context_length,
            required_bytes: footprint.required_bytes(),
            placement: self.placement_label(placement.as_ref(), cpu_lane).into(),
            // While loaded, the layers its server was started with; else the loader's
            // own estimate of loading it now.
            gpu_layers: status
                .map(|s| s.gpu_layers)
                .or(estimate.map(|(p, _)| p.gpu_layers))
                .map(|layers| layers.min(footprint.layers.unwrap_or(999))),
            vram_bytes: status
                .map(|s| s.vram_bytes)
                .or(estimate.map(|(p, _)| p.vram_bytes))
                .unwrap_or(0),
            ram_bytes: status
                .map(|s| s.ram_bytes)
                .or(estimate.map(|(p, _)| p.ram_bytes))
                .unwrap_or(0),
            layers: footprint.layers,
            pool_clamped: launch.pool_clamped,
            loaded: status.is_some(),
            slots: status.map_or(launch.slots, |s| s.slots),
            slots_in_use: status.map_or(0, |s| s.slots_in_use),
            queued: status.map_or(0, |s| s.queued),
            cpu_lane,
            tokens_per_s: self.supervisor.tokens_per_s(&model.id),
            context,
            context_auto: launch.context_auto,
            pool_tokens: status.map_or(planned_pool, |s| s.pool_tokens),
            pool_reserved_tokens: status.map_or(0, |s| s.pool_reserved_tokens),
            // The daemon's listing marks the models the user switched off.
            enabled: true,
            own_enabled: true,
            kv_bytes: None,
            kv_context: None,
            kv_bytes_per_token: None,
            kv_window: None,
            kv_window_bytes_per_token: None,
            kv_estimate: None,
            kv_reason: None,
            cpu_moe_layers: (cpu_moe_layers > 0).then_some(cpu_moe_layers),
            expert_bytes: (footprint.experts.layers > 0).then(|| footprint.experts.total_bytes()),
            expert_first_layer: (footprint.experts.layers > 0)
                .then_some(footprint.experts.first_layer),
            expert_layers: (footprint.experts.layers > 0).then_some(footprint.experts.layers),
        };
        // The KV cache at the context an agent gets on it.
        let kv = match crate::model_config::kv_context(row.context, model.info.context_length) {
            Some(tokens) => crate::downloads::Kv::of_local(&model.info, tokens),
            None => crate::downloads::Kv::unknown("the model's context is unknown".into()),
        };
        kv.fill_row(&mut row);
        row
    }

    /// The hardware the listing reports, with the budget the planner works within.
    fn hardware_info(&self, budget: Budget) -> HardwareInfo {
        HardwareInfo {
            gpus: self
                .hardware
                .gpus
                .iter()
                .map(|gpu| GpuInfo {
                    name: gpu.name.clone(),
                    vendor: gpu.vendor.clone(),
                    vram_total_bytes: gpu.vram_total_bytes,
                    vram_free_bytes: gpu.vram_free_bytes,
                })
                .collect(),
            ram_total_bytes: self.hardware.ram_total_bytes,
            ram_available_bytes: self.hardware.ram_available_bytes,
            cpu_cores: u32::try_from(self.hardware.cpu_cores).unwrap_or(u32::MAX),
            unified_memory: self.hardware.unified_memory,
            overridden: self.hardware.overridden,
            budget_vram_bytes: budget.vram_bytes,
            budget_ram_bytes: budget.ram_bytes,
            // Filled by `models.local` (`rpc/models.rs`), which reads the disk.
            download_dir_free_bytes: None,
            // Filled by `listing_with`, which has the headroom.
            budget_total_vram_bytes: None,
            budget_total_ram_bytes: None,
        }
    }

    /// The runtime the listing reports: its pack, server path and whether it is installed.
    fn runtime_info(&self, pack: String, server: &Path) -> RuntimeInfo {
        RuntimeInfo {
            pack,
            server_path: server.display().to_string(),
            installed: server.is_file(),
            llama_cpp_ref: llama_cpp_ref().into(),
            auto_install: self.supervisor.settings().auto_install,
        }
    }

    pub fn listing(&self) -> LocalModelListResult {
        let loaded = self.supervisor.loaded();
        let models = self
            .supervisor
            .models()
            .iter()
            .map(|model| self.model_row(model, &loaded))
            .collect();
        let budget = self.supervisor.budget();
        let scanned = self.scanned.lock().unwrap_or_else(PoisonError::into_inner);
        let (folders, skipped) = &*scanned;
        let (pack, server) = self.server();
        LocalModelListResult {
            enabled: true,
            folders: folders
                .iter()
                .map(|folder| folder.display().to_string())
                .collect(),
            configured_folders: Vec::new(),
            default_model: None,
            default_notice: None,
            models,
            skipped: skipped
                .iter()
                .map(|skipped| SkippedModel {
                    path: skipped.path.display().to_string(),
                    reason: skipped.reason.clone(),
                })
                .collect(),
            hardware: Some(self.hardware_info(budget)),
            runtime: Some(self.runtime_info(pack, &server)),
            local_enabled: true,
        }
    }
}

/// The local models the settings keep from running.
fn switched_off(supervisor: &Supervisor, settings: &Settings) -> HashSet<String> {
    supervisor
        .models()
        .into_iter()
        .filter(|model| {
            let spec = format!("{}:{}", model.format.endpoint(), model.id);
            settings.models.is_disabled(&spec)
        })
        .map(|model| model.id)
        .collect()
}

/// The launcher for the model servers, and whether vLLM can run (inside WSL2 on Windows).
fn launcher_for(paths: &Paths, settings: &Settings, server: &Path) -> (Arc<ProcessLauncher>, bool) {
    let vllm = &settings.runtime.vllm;
    // The managed environment (`imperium runtime vllm setup`) unless the user chose a command.
    let mut launcher = ProcessLauncher::new(
        server.to_path_buf(),
        PathBuf::from(&vllm.command),
        paths.data_dir().join("logs"),
    )
    .with_slot_dir(paths.data_dir().join("swap"))
    // Cursus models run only the cursus-server the user approved, never one found on PATH.
    .with_cursus_data_dir(paths.data_dir().to_path_buf());
    let mut vllm_available = VLLM_NATIVE;
    // On Windows vLLM runs in WSL2 when the managed environment was set up there (or the
    // command points into WSL); anything else leaves its models unavailable.
    let resolved = imperium_local::vllm_env::resolve_for(
        paths.data_dir(),
        vllm,
        cfg!(windows),
        &imperium_local::wsl::default_distro_name,
    );
    match vllm_launch(resolved, settings.daemon.server) {
        imperium_local::vllm_env::Launch::Command(program) => {
            launcher = launcher.with_program(imperium_local::backend::VLLM, program);
        }
        imperium_local::vllm_env::Launch::Docker { docker, image } => {
            launcher = launcher.with_docker_vllm(docker, image, paths.data_dir());
        }
        imperium_local::vllm_env::Launch::Wsl {
            wsl,
            distro,
            program,
        } => {
            tracing::info!(%distro, %program, "vLLM runs inside WSL2");
            launcher = launcher.with_wsl_vllm(wsl, distro, program);
            vllm_available = true;
        }
    }
    let launcher = Arc::new(launcher);
    (launcher, vllm_available)
}

fn placement_name(placement: Option<&Placement>, hardware: &Hardware) -> &'static str {
    match placement {
        None => "none",
        Some(p) if p.cpu_moe_layers > 0 && p.gpu_layers > 0 => "gpu (experts in RAM)",
        Some(p) if p.all_layers_on_gpu => "gpu",
        Some(p) if p.gpu_layers > 0 => "partial",
        Some(_) if hardware.unified_memory => "gpu",
        Some(_) => "cpu",
    }
}

/// How a model of `size_bytes` not on disk yet would load within `budget`, for download
/// choices: `gpu`, `partial`, `cpu`, or `none`. vLLM needs the GPU and Linux.
pub(crate) fn fit(size_bytes: u64, weights: Weights, budget: Budget) -> &'static str {
    imperium_local::suggest::fit(size_bytes, weights, budget).as_str()
}

/// The memory budget when no local runtime is running, from a fresh hardware probe.
pub(crate) fn probed_budget(settings: &Settings) -> Budget {
    Budget::of(
        &probe(&settings.hardware),
        settings.runtime.llamacpp.ram_headroom_mb * 1024 * 1024,
    )
}

/// The listing when no folders are configured.
pub(crate) fn disabled() -> LocalModelListResult {
    LocalModelListResult {
        enabled: false,
        folders: Vec::new(),
        configured_folders: Vec::new(),
        default_model: None,
        default_notice: None,
        models: Vec::new(),
        skipped: Vec::new(),
        hardware: None,
        runtime: None,
        local_enabled: true,
    }
}

/// What the daemon starts for vLLM, from what `resolve_for` found: the same, except that a
/// server (`server`, `daemon.server`) never starts Docker-mode vLLM (it would need the Docker
/// socket). A data folder carried over from a desktop may record a Docker setup; the server then
/// starts the `vllm` on `PATH`, as with no setup at all.
fn vllm_launch(
    resolved: imperium_local::vllm_env::Launch,
    server: bool,
) -> imperium_local::vllm_env::Launch {
    use imperium_local::vllm_env::{Launch, Mode};
    match resolved {
        Launch::Docker { docker, image } => match Mode::Docker.allowed(server) {
            Ok(()) => Launch::Docker { docker, image },
            Err(why) => {
                tracing::warn!("{why}; starting `vllm` from PATH instead");
                Launch::Command(PathBuf::from(imperium_local::vllm_env::DEFAULT_COMMAND))
            }
        },
        other => other,
    }
}

#[cfg(test)]
mod tests;
