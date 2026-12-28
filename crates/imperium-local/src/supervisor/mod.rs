//! Loads local models into supervised runtime servers, hands out slots on them, and swaps them
//! in and out of memory.
//!
//! Each model is served by the first available [`RuntimeBackend`] that accepts its format
//! (`llama-server` for GGUF, `vllm serve` for Hugging Face folders by default).
//! Each loaded model is one server started with `--parallel <slots>` and one KV cache pool of
//! `pool_tokens` shared by its slots (`--kv-unified`). An agent takes a slot (a semaphore permit
//! and a slot index) and a reservation of tokens from the pool for one model call and releases
//! both when the call ends, so agents that are running tools or waiting hold none; callers queue
//! first-come, first-served while every slot is busy or the pool is full, and an agent gets back
//! the slot it used last when that slot is free. The reservation bounds what the call may use
//! (the lease carries the `max_tokens` to send), so a full pool makes calls wait, not fail.
//!
//! One agent may use the whole pool, up to the model's context ceiling (see [`crate::context`]).
//! A pool no setting fixes starts small (or at what the call loading the model needs) and grows
//! on demand: a call whose prompt and reply do not fit makes the model restart with the pool
//! doubled, once the calls running on it are done, even while agents are mid-turn on it (their
//! slots are saved and restored). A mixture-of-experts model under the `balanced` policy restarts
//! for one call that needs more than the whole pool, never for several together (`balance.rs`). An unloaded model starts small again, except that a call loading
//! it soon after starts it with the pool it needed ([`crate::elastic::REMEMBER_POOL_FOR`]).
//!
//! The supervisor is the one memory arbiter for every session. Memory is reserved per loaded
//! model against the budget measured when it started. A model that does not fit beside the
//! loaded ones swaps out models nobody is using: no slot held, no call queued, and no agent of
//! another session mid-turn on it ([`crate::arbiter`] decides which, and when to wait instead), saving to disk the slots of their agents that can still come back; an
//! agent whose slot was saved gets it restored into its model before its next call. Calls for a
//! model that is not loaded wait in arrival order, and a loaded model takes on new agents only
//! while no earlier call for another model is waiting, so work is batched by model and nothing
//! waits longer than the batch ahead of it. Loads and unloads run one at a time, swaps are
//! limited per minute (past the limit a call that needs one waits for the minute), and no call
//! waits longer than `max_wait_s`.
//!
//! The supervisor carries out residency decisions; it does not make them on its own. It has no
//! timer and starts no task that unloads anything: idle unloads, settings restarts, explicit
//! unloads, a resuming agent's context and the memory budget are ordered by `imperium-core`'s
//! residency controller through [`Supervisor::execute`], and a call that needs room asks the
//! installed [`ResidencyPolicy`] what to swap out. Every move is reported with its reason
//! ([`Supervisor::moves`], see [`crate::residency`]).
//!
//! A model can be pinned to the CPU lane ([`Supervisor::set_cpu_pinned`]): it is served with no
//! GPU layers, its weights, KV cache and prompt cache count against the RAM budget alone, and it
//! is never a victim of a swap made for VRAM (see [`crate::arbiter`]); it serves one call at a
//! time unless configured otherwise. The speed each model has been measured generating at is
//! kept for the listing and for routing ([`LocalModels::tokens_per_s`]).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use imperium_api::{
    AcquireError, AcquireFuture, Availability, Load as MachineLoad, LoadView, LoadedFuture,
    LocalLease, LocalModels, LocalPresence, LocalRequest, LocalWait, Priority, ResumeFuture,
    SuspendFuture, holder_session,
};
pub use imperium_config::{CPU_LANE_MAX_WAIT_S, CPU_LANE_SLOTS};
use imperium_config::{
    CursusSettings, LaneRow, LlamaCppSettings, LocalModelSettings, ModelLaunch, VllmSettings,
};
use tokio::sync::{Notify, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore, broadcast};

use crate::arbiter::{self, Decision, Outlook, Policy, Resident, Swaps, Use};
use crate::backend::{self, RuntimeBackend};
use crate::calibration::{self, Calibration, Lane};
use crate::context;
use crate::elastic::{PoolMemory, PoolSample, Restart};
use crate::hardware::Hardware;
use crate::moe_fit;
use crate::planner::{self, Budget, Correction, Footprint, Placement, prompt_cache_mb};
use crate::residency::{Action, LoadAsk, Move, Reason, ResidencyPolicy, Standard};
use crate::scan::{Format, LocalModel};
use crate::slot_files::{self, Saved, SlotFiles};
use crate::speculative::{self, Draft, Drafting};

mod admit;
mod api;
mod balance;
mod config;
mod control;
mod load;
mod placement;
mod presence;
mod rebalance;
mod recovery;
mod recovery_load;
mod recovery_store;
mod recovery_writer;
mod residents;
mod sizing;
mod slots;
mod spec;
mod state;
mod swap;
#[cfg(test)]
mod tests;
mod tuned;
mod turns;

use self::admit::AcquireMode;
use self::balance::{Growth, one_gpu};
use self::load::{LoadFailure, Reserve};
use self::presence::*;
use self::rebalance::*;
use self::recovery::{Crash, DeviceFailure, DeviceGeneration};
use self::recovery_store::RecoveryStore;
pub use self::recovery_store::{GPU_RECOVERY_DIR, prepare_gpu_recovery_dir};
use self::recovery_writer::{RecoveryStorage, RecoveryWriter};
use self::residents::NOT_SESSIONS;
use self::slots::*;
pub use self::spec::*;
pub use self::state::*;
use self::turns::{Turns, drain_turn};

const MIB: u64 = 1024 * 1024;

/// How often a call waiting for room looks again when nothing has changed, for waits that end
/// with time: another model's residency, the swap limit's window.
const RECHECK: Duration = Duration::from_millis(250);
/// How long after an interactive call last used a model background work may not swap it out,
/// unless [`Supervisor::set_background_policy`] says otherwise.
const DEFAULT_INTERACTIVE_HOLD: Duration = Duration::from_secs(5 * 60);
/// The window `max_swaps_per_min` counts over.
const SWAP_WINDOW: Duration = Duration::from_secs(60);
/// How often running models' GPU offload is planned again when nothing else prompts it
/// ([`Supervisor::rebalance_gpu`]).
const REBALANCE_EVERY: Duration = Duration::from_secs(30);
/// The least time between two GPU upgrades of one model.
const REBALANCE_COOLDOWN: Duration = Duration::from_secs(5 * 60);
/// How long a model's calls get to drain before an upgrade is put off.
const REBALANCE_DRAIN: Duration = Duration::from_secs(60);
/// How long a model waiting to grow its KV pool holds new calls back for its running calls to
/// drain. Past it the growth is called off: the running calls may take any time, and nothing
/// may wait on them forever.
const GROW_DRAIN_WAIT: Duration = Duration::from_secs(30);
/// After a growth is called off, how long before a call may flag another on the same server.
const GROW_RETRY_AFTER: Duration = Duration::from_secs(5 * 60);
/// The longest an upgrade is put off after calls kept not draining: the cooldown doubles with
/// each failed drain up to this.
const REBALANCE_BACKOFF_MAX: Duration = Duration::from_secs(30 * 60);
/// Load speed assumed for a model that has not been loaded yet, to estimate a swap.
const ASSUMED_LOAD_BYTES_PER_S: u64 = 2 * 1024 * MIB;

/// Something that holds memory beside the models and can give it back when a model needs the
/// room (the supervised local whisper, [`crate::speech::SpeechServer`]).
pub trait SideLoad: Send + Sync + fmt::Debug {
    /// A model cannot load because of the memory this holds: release it as soon as it is not
    /// in use, then lower the reservation ([`Supervisor::set_side_load`]) so waiting calls
    /// plan again. Called on every look while the model waits, so it must be cheap to repeat.
    fn yield_now(&self);
}

/// What is held beside the models ([`Supervisor::set_side_load`]).
#[derive(Debug, Default)]
struct Side {
    /// `(vram, ram)` bytes per holder.
    loads: std::collections::BTreeMap<&'static str, (u64, u64)>,
    yielders: std::collections::BTreeMap<&'static str, Weak<dyn SideLoad>>,
}

impl Side {
    fn total(&self) -> (u64, u64) {
        self.loads
            .values()
            .fold((0, 0), |(vram, ram), (more_vram, more_ram)| {
                (
                    vram.saturating_add(*more_vram),
                    ram.saturating_add(*more_ram),
                )
            })
    }

    /// The holders that hold something now and can still be asked for it.
    fn holders(&self) -> Vec<(Arc<dyn SideLoad>, u64, u64)> {
        self.loads
            .iter()
            .filter(|(_, held)| **held != (0, 0))
            .filter_map(|(holder, (vram, ram))| {
                Some((self.yielders.get(holder)?.upgrade()?, *vram, *ram))
            })
            .collect()
    }
}

/// Supervises local model servers. Cheap to share: hand out `Arc<Supervisor>`.
pub struct Supervisor {
    /// Tuned profiles and the running tuning trial ([`tuned`]).
    tuned: Mutex<tuned::Tuned>,
    /// Replaced when the folders are scanned again, such as after a download.
    models: Mutex<Vec<LocalModel>>,
    settings: LlamaCppSettings,
    /// Per-model settings, replaced when the app saves them.
    model_settings: Mutex<BTreeMap<String, LocalModelSettings>>,
    /// Per model, the `n_ctx` its server refused a request over and the window planned when it
    /// did; the limit applies only while the planned window is still that one.
    refused_context: Mutex<BTreeMap<String, RefusedContext>>,
    /// In order of preference; a model is served by the first available one accepting it.
    backends: Vec<Arc<dyn RuntimeBackend>>,
    launcher: Arc<dyn Launcher>,
    /// Memory free when the supervisor started, less the RAM headroom.
    start_budget: Budget,
    /// The machine has one GPU to place models on, which a balanced pool is worked out for.
    one_gpu: bool,
    /// The budget loads are planned against now; the residency controller refreshes it.
    budget_now: Mutex<Budget>,
    /// Memory held by something that is not a model (the local whisper) and who to ask to give
    /// it back ([`Supervisor::set_side_load`]).
    side: Mutex<Side>,
    /// Decides how to make room for a call ([`Supervisor::set_policy`]).
    policy: Mutex<Arc<dyn ResidencyPolicy>>,
    state: Mutex<State>,
    presence: Arc<Presence>,
    /// Raised whenever a slot, a call, an agent's presence, or the loaded models change.
    changed: Arc<Notify>,
    /// Loads and unloads happen one at a time: they contend for the disk and the PCIe bus, and
    /// two agents asking for the same model load it once. A swap-out holds it until its
    /// servers have exited, even when the call that started it was cancelled.
    swapping: Arc<tokio::sync::Mutex<()>>,
    /// Measured corrections to the planner's memory estimates ([`Supervisor::set_calibration`]).
    calibration: Mutex<Option<Arc<Calibration>>>,
    /// Models started with some layers' experts in RAM, so their plans take the calibration of
    /// that split. Its own lock, taken alone, so it is read under any other.
    experts_split: Mutex<HashSet<String>>,
    /// Saved slots; `None` when slots are not saved.
    slot_files: Option<Mutex<SlotFiles>>,
    /// Models pinned to the CPU lane, with their slots.
    cpu_pinned: Mutex<HashMap<String, CpuLane>>,
    /// The KV pool each model's calls have asked for beyond the one it starts with; forgotten
    /// when the model is unloaded, so it starts small again.
    grown: Mutex<HashMap<String, u32>>,
    /// The pools models recently needed, their last loads and why they restart. Taken alone, or
    /// under `state` and `rebalance`; nothing is locked while it is held.
    memory: Mutex<PoolMemory>,
    /// GPU upgrades of running models ([`Supervisor::rebalance_gpu`]).
    rebalance: Mutex<Rebalance>,
    /// Per model, the draft model its server failed to start with and why: it loads without
    /// that draft until its settings or the installed models change.
    draft_failed: Mutex<HashMap<String, (String, String)>>,
    /// Per model, the GPU memory its plans leave free since a load of it ran out of that much
    /// ([`Supervisor::boot_within_memory`]), until that is an hour ago, the GPU has got as much
    /// more, or its settings or its file change.
    vram_reserve: Mutex<HashMap<String, Reserve>>,
    /// Per model, how its last load ended when its server exited, until a load succeeds or the
    /// model or its settings change.
    load_failures: Mutex<HashMap<String, LoadFailure>>,
    /// Models the user switched off, which are never named as a replacement.
    not_offered: Mutex<HashSet<String>>,
    /// Why each waiting holder's call waits, while it does.
    waits: Mutex<HashMap<String, LocalWait>>,
    events: broadcast::Sender<SwapEvent>,
    /// Every move, with its reason ([`Supervisor::moves`]).
    moves: broadcast::Sender<Move>,
    /// How background calls give way to the user's.
    background: Mutex<BackgroundPolicy>,
    /// Itself, for swap-outs that run in a task of their own.
    me: Weak<Supervisor>,
}

/// A context size a model's server refused a request over.
#[derive(Debug, Clone, Copy)]
struct RefusedContext {
    /// The `n_ctx` it reported.
    limit: u64,
    /// The window planned then: the limit applies while it is still that one,
    planned: u64,
    /// and, for a balanced model, whose window outlives its servers, while this server runs.
    server: Option<Instant>,
}

/// How calls of [`Priority::Background`] give way (see [`Supervisor::set_background_policy`]).
#[derive(Clone)]
struct BackgroundPolicy {
    /// The daemon's load view; background calls wait while it reports `Saturated`.
    view: Option<Arc<dyn LoadView>>,
    /// How long after the user's own call last used a model background work may not swap it out.
    hold: Duration,
}

/// What the supervisor's slots are doing, by whose calls they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity {
    /// Slots held by the user's own calls.
    pub interactive_in_use: u32,
    /// The user's own calls waiting for a slot, for tokens of the KV pool, or for room to load.
    pub interactive_queued: u32,
    /// Slots held by background calls.
    pub background_in_use: u32,
}

impl fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Supervisor")
            .field("models", &lock(&self.models).len())
            .field("budget", &self.budget())
            .field("backends", &self.backends)
            .field("launcher", &self.launcher)
            .finish_non_exhaustive()
    }
}

/// Takes the memory planned for a draft that is not in use out of `placement`.
fn release_draft(placement: &mut Placement, draft: planner::DraftMemory) {
    let in_ram = draft.ram_bytes.min(draft.bytes);
    placement.vram_bytes = placement.vram_bytes.saturating_sub(draft.bytes - in_ram);
    placement.ram_bytes = placement.ram_bytes.saturating_sub(in_ram);
    placement.required_bytes = placement.required_bytes.saturating_sub(draft.bytes);
}

/// What `model` needs started with `launch`, with `draft`'s memory added when it drafts.
fn drafted_footprint(
    model: &LocalModel,
    launch: &ModelLaunch,
    draft: Option<&Draft>,
    on_cpu: bool,
    correction: Correction,
) -> Footprint {
    let footprint = Footprint::of(model, launch).corrected(correction);
    match draft {
        Some(draft) => footprint.with_draft(draft.memory(launch.pool_tokens, on_cpu)),
        None => footprint,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // The state stays consistent across a panic: every update is a single insert or remove.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
