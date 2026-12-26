//! The residency controller: the daemon's one owner of what local models and KV caches stay in
//! memory. The local runtime (`imperium_local::supervisor`) carries its decisions out and starts
//! nothing on its own.
//!
//! - **Plan, then act.** On every change the runtime signals, and at least every
//!   [`TICK`], the controller reads the loaded models and plans ([`plan`]): models whose
//!   settings changed restart once nobody uses them ([`Reason::Config`]), and models left idle
//!   unload ([`Reason::Idle`]): after `idle_unload_s` when no live session uses them, later while
//!   one does. The runtime executes each action and
//!   refuses anything that would move a model or slot in use. A model whose server exited on
//!   its own is taken out of the loaded set at once ([`Reason::Crashed`]); the next call for it
//!   loads it again, after a backoff when it keeps crashing.
//! - **Calls ask it.** A call whose model is not loaded asks the controller's policy
//!   ([`CorePolicy`]) what to swap out, under the arbiter's rules: never a model in use, the GPU
//!   rule (nothing runs on the CPU while nothing generates; the critic is the exception), the
//!   swap limits and `swap_gain`. A waiting agent yields its KV cells to another agent on the
//!   same model ([`Reason::Yield`]); an agent that goes on gets its context back first
//!   ([`Reason::Resume`]).
//! - **The budget follows the machine.** Every [`BUDGET_CHECK`] it reads the free VRAM (and,
//!   while nothing is loaded, the available RAM) and moves the budget when it changed by more
//!   than [`BUDGET_STEP`] ([`refreshed_budget`]), so memory another program took or gave back
//!   is planned around.
//! - **The GPU offload follows the free VRAM.** A model that started with layers on the CPU
//!   restarts with more (or all) on the GPU once memory frees up and its calls have drained
//!   ([`ResidencyController::rebalance`]); it never moves layers off the GPU.
//! - **Every move says why.** The runtime reports each move with its reason; the daemon sends
//!   them to clients as `model.residency`.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use imperium_config::HardwareSettings;
use imperium_local::arbiter::Decision;
use imperium_local::elastic::{Clock, PoolGovernor, ResizeKind, SystemClock};
use imperium_local::hardware::{Hardware, probe};
use imperium_local::planner::Budget;
use imperium_local::residency::{Action, LoadAsk, Reason, ResidencyPolicy, Standard};
use imperium_local::supervisor::{LoadedStatus, Supervisor};

/// How often the controller looks again when nothing signals a change.
pub const TICK: Duration = Duration::from_secs(15);
/// How often the free memory is measured again.
pub const BUDGET_CHECK: Duration = Duration::from_secs(30);
/// How often the loaded models' KV pools are measured (each reads the server's own `/slots` on
/// its loopback port), whatever else signals a change.
pub const POOL_CHECK: Duration = Duration::from_secs(15);
/// The least change in free memory that moves the budget, so measurement noise does not.
pub const BUDGET_STEP: u64 = 512 * 1024 * 1024;

/// Reads how much memory is free now.
pub trait MemoryProbe: Send + Sync + std::fmt::Debug {
    /// The machine as it is now; `None` when it cannot be read.
    fn read(&self) -> Option<Hardware>;
}

/// Reads the machine as the daemon's start did (`nvidia-smi` and `sysinfo`), with the
/// `[hardware]` overrides applied.
#[derive(Debug, Clone)]
pub struct MachineProbe {
    pub overrides: HardwareSettings,
}

impl MemoryProbe for MachineProbe {
    fn read(&self) -> Option<Hardware> {
        Some(probe(&self.overrides))
    }
}

/// One thing the controller wants done, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub action: Action,
    pub reason: Reason,
}

/// What to do now about the loaded models: take those whose server crashed out of the loaded
/// set at once (whoever holds them: there is nothing left to wait for), restart those whose
/// settings changed once nobody uses them, and unload those whose idle time is up
/// ([`LoadedStatus::unload_in`]). Otherwise
/// a model with a slot in use, a call queued, or an agent of any session mid-turn on it is left
/// alone.
pub fn plan(loaded: &[LoadedStatus]) -> Vec<Planned> {
    loaded
        .iter()
        .filter(|model| {
            model.crashed || (model.slots_in_use == 0 && model.queued == 0 && !model.claimed)
        })
        .filter_map(|model| {
            let unload = Action::Unload {
                model: model.model_id.clone(),
            };
            if model.crashed {
                Some(Planned {
                    action: unload,
                    reason: Reason::Crashed,
                })
            } else if model.stale {
                Some(Planned {
                    action: unload,
                    reason: Reason::Config,
                })
            } else if model.unload_in.is_some_and(|left| left.is_zero()) {
                Some(Planned {
                    action: unload,
                    reason: Reason::Idle,
                })
            } else {
                None
            }
        })
        .collect()
}

/// The budget to plan against after reading `fresh`, or `None` when it stays as it is.
///
/// VRAM is what is free now plus what the loaded models hold, and what the local whisper holds
/// beside them (`side`, and its RAM when nothing is loaded): they are Imperium's own, so it follows what other programs take
/// or give back. RAM is read only while nothing is loaded:
/// weights are memory-mapped and prompt caches fill lazily, so the free RAM beside a loaded
/// model says little about what it will use. A reading with no GPU where the start found one
/// (a failed `nvidia-smi`) leaves the VRAM as it is. Changes under [`BUDGET_STEP`] are noise.
pub fn refreshed_budget(
    current: Budget,
    start: Budget,
    fresh: &Hardware,
    ram_headroom_bytes: u64,
    loaded: &[LoadedStatus],
    side: (u64, u64),
) -> Option<Budget> {
    let measured = Budget::of(fresh, ram_headroom_bytes);
    let held_vram: u64 = loaded
        .iter()
        .map(|model| model.vram_bytes)
        .sum::<u64>()
        .saturating_add(side.0);
    let vram = if fresh.gpus.is_empty() && start.vram_bytes > 0 {
        current.vram_bytes
    } else {
        let total = fresh.vram_total_bytes();
        let sum = measured.vram_bytes.saturating_add(held_vram);
        // A GPU whose memory in use is unknown counts as half free, which with what the loaded
        // models hold on top could pass the card's size: never plan for more than it has.
        if total > 0 { sum.min(total) } else { sum }
    };
    // What the local whisper holds in RAM is Imperium's own too: the free RAM read while it
    // runs lacks it, and `Supervisor::budget` takes it off again.
    let ram = if loaded.is_empty() {
        measured.ram_bytes.saturating_add(side.1)
    } else {
        current.ram_bytes
    };
    let moved = |now: u64, was: u64| now.abs_diff(was) >= BUDGET_STEP;
    (moved(vram, current.vram_bytes) || moved(ram, current.ram_bytes)).then_some(Budget {
        vram_bytes: vram,
        ram_bytes: ram,
        unified: current.unified,
    })
}

/// The controller's answer to a call that needs room: the arbiter's rules, with each eviction
/// logged with its reason.
#[derive(Debug, Default)]
pub struct CorePolicy;

impl ResidencyPolicy for CorePolicy {
    fn decide(&self, ask: &LoadAsk<'_>) -> Decision {
        let decision = Standard.decide(ask);
        if let Decision::Load { evict, why, .. } = &decision
            && !evict.is_empty()
        {
            tracing::info!(model = ask.model, holder = ask.holder, evict = ?evict, reason = why.name(), "making room for a local model");
        }
        decision
    }
}

/// Owns residency for one local runtime: installs [`CorePolicy`], and runs the plan loop.
#[derive(Debug)]
pub struct ResidencyController {
    supervisor: Weak<Supervisor>,
    /// Reads free memory; `None` keeps the budget measured at start (tests).
    probe: Option<Arc<dyn MemoryProbe>>,
    ram_headroom_bytes: u64,
    /// The time pools are measured against; a test moves its own.
    clock: Arc<dyn Clock>,
    /// Decides when pools shrink and grow back ([`imperium_local::elastic`]).
    governor: Mutex<PoolGovernor>,
    /// When the pools were last measured.
    pools_checked: Mutex<Option<Duration>>,
}

impl ResidencyController {
    /// A controller for `supervisor`, which from now on asks it how calls make room.
    pub fn new(supervisor: &Arc<Supervisor>, probe: Option<Arc<dyn MemoryProbe>>) -> Arc<Self> {
        Self::with_clock(supervisor, probe, Arc::new(SystemClock::new()))
    }

    /// [`ResidencyController::new`] with its own clock, so timing can be tested.
    pub fn with_clock(
        supervisor: &Arc<Supervisor>,
        probe: Option<Arc<dyn MemoryProbe>>,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        supervisor.set_policy(Arc::new(CorePolicy));
        Arc::new(ResidencyController {
            supervisor: Arc::downgrade(supervisor),
            probe,
            ram_headroom_bytes: supervisor.settings().ram_headroom_mb * 1024 * 1024,
            clock,
            governor: Mutex::default(),
            pools_checked: Mutex::new(None),
        })
    }

    /// Starts the plan loop on the current Tokio runtime, if there is one. It ends when the
    /// supervisor or the controller is dropped.
    pub fn start(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let Some(supervisor) = self.supervisor.upgrade() else {
            return;
        };
        let changes = supervisor.changes();
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut measured = tokio::time::Instant::now();
            loop {
                // Listen before looking, so a change between the two is not missed.
                let changed = changes.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let Some(controller) = me.upgrade() else {
                    return;
                };
                controller.tick().await;
                // A reading dropped because a model was moving is taken again on the next look.
                if measured.elapsed() >= BUDGET_CHECK && controller.read_budget().await.is_some() {
                    measured = tokio::time::Instant::now();
                }
                controller.rebalance().await;
                drop(controller);
                let _ = tokio::time::timeout(TICK, changed).await;
            }
        });
    }

    /// Plans the loaded models' GPU offload again: where memory has freed up since a model
    /// started, it restarts with more layers on the GPU once its running calls are done
    /// ([`Supervisor::rebalance_gpu`], `runtime.llamacpp.gpu_rebalance`). Cheap when nothing
    /// changed: the supervisor plans anew every 30 s and whenever the loaded models or the free
    /// VRAM change.
    pub async fn rebalance(&self) -> Vec<imperium_local::supervisor::GpuUpgrade> {
        match self.supervisor.upgrade() {
            Some(supervisor) => supervisor.rebalance_gpu().await,
            None => Vec::new(),
        }
    }

    /// Plans from the loaded models and carries the plan out; returns what was done.
    pub async fn tick(&self) -> Vec<Planned> {
        let Some(supervisor) = self.supervisor.upgrade() else {
            return Vec::new();
        };
        let mut done = Vec::new();
        for planned in plan(&supervisor.loaded()) {
            match supervisor
                .execute(planned.action.clone(), planned.reason)
                .await
            {
                Ok(()) => done.push(planned),
                // Taken up again meanwhile: the next look decides afresh.
                Err(error) => {
                    tracing::debug!(action = ?planned.action, reason = planned.reason.name(), %error, "a planned move did not happen");
                }
            }
        }
        done.extend(self.resize_pools(&supervisor).await);
        done
    }

    /// Measures the loaded models' KV pools (at most every [`POOL_CHECK`]) and carries out the
    /// resizes the governor asks for: a pool that stayed nearly empty restarts smaller, and one
    /// that was cut to fit beside other models restarts larger once they are gone. Either way
    /// the model is loaded again at once with its new pool. A shrink happens only while nobody
    /// uses the model and no load or unload is in flight; a refused one is looked at again
    /// later.
    async fn resize_pools(&self, supervisor: &Arc<Supervisor>) -> Vec<Planned> {
        let now = self.clock.now();
        {
            let mut checked = self
                .pools_checked
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if checked.is_some_and(|at| now.saturating_sub(at) < POOL_CHECK) {
                return Vec::new();
            }
            *checked = Some(now);
        }
        let samples = supervisor.pool_samples().await;
        let moves = self
            .governor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .step(now, &samples);
        let mut done = Vec::new();
        for resize in moves {
            // A resize that moves a mixture-of-experts model's experts says so.
            let now = supervisor
                .loaded()
                .iter()
                .find(|loaded| loaded.model_id == resize.model)
                .map_or(0, |loaded| loaded.cpu_moe_layers);
            let reason = match supervisor.split_change(&resize.model, now, resize.tokens) {
                Some(reason) => reason,
                None => match resize.kind {
                    ResizeKind::Shrink => Reason::Shrink,
                    ResizeKind::Grow => Reason::Grow,
                },
            };
            let action = Action::ResizePool {
                model: resize.model,
                tokens: resize.tokens,
            };
            match supervisor.execute(action.clone(), reason).await {
                Ok(()) => done.push(Planned { action, reason }),
                Err(error) => {
                    tracing::debug!(?action, reason = reason.name(), %error, "a pool resize did not happen");
                }
            }
        }
        done
    }

    /// Measures the free memory and moves the budget if it changed; returns whether it did.
    pub async fn refresh_budget(&self) -> bool {
        self.read_budget().await.unwrap_or(false)
    }

    /// [`ResidencyController::refresh_budget`], or `None` when a model was loading or leaving,
    /// so the reading is not used: a server on its way out still holds memory that no loaded
    /// model accounts for, and the load waiting for it would be planned as if that memory were
    /// another program's.
    async fn read_budget(&self) -> Option<bool> {
        let (Some(probe), Some(supervisor)) = (self.probe.clone(), self.supervisor.upgrade())
        else {
            return Some(false);
        };
        let held = |loaded: &[LoadedStatus]| -> Vec<(String, u64)> {
            loaded
                .iter()
                .map(|model| (model.model_id.clone(), model.vram_bytes))
                .collect()
        };
        if supervisor.moving() {
            return None;
        }
        let before = held(&supervisor.loaded());
        // `nvidia-smi` and `sysinfo` block.
        let Ok(Some(fresh)) = tokio::task::spawn_blocking(move || probe.read()).await else {
            return Some(false);
        };
        let loaded = supervisor.loaded();
        if supervisor.moving() || held(&loaded) != before {
            return None;
        }
        let Some(budget) = refreshed_budget(
            supervisor.raw_budget(),
            supervisor.start_budget(),
            &fresh,
            self.ram_headroom_bytes,
            &loaded,
            supervisor.side_load(),
        ) else {
            return Some(false);
        };
        let moved = supervisor
            .execute(
                Action::SetBudget {
                    vram_bytes: budget.vram_bytes,
                    ram_bytes: budget.ram_bytes,
                },
                Reason::Budget,
            )
            .await
            .is_ok();
        Some(moved)
    }

    /// Unloads `model` now for `models.unload`, saving its slots, unless something uses it.
    pub async fn unload(&self, model: &str) -> Result<(), String> {
        let supervisor = self
            .supervisor
            .upgrade()
            .ok_or_else(|| format!("{model} is not loaded: the local runtime has stopped"))?;
        supervisor
            .execute(
                Action::Unload {
                    model: model.to_string(),
                },
                Reason::Request,
            )
            .await
    }
}

#[cfg(test)]
mod tests;
