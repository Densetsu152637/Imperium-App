//! Construction, settings and budget accessors, side loads and event channels.

use super::*;

impl Supervisor {
    /// Creates a supervisor with the built-in runtimes ([`backend::builtin`]). It starts no task
    /// of its own: idle unloads and settings restarts are the residency controller's to order
    /// ([`Supervisor::execute`]).
    pub fn start(
        models: Vec<LocalModel>,
        settings: LlamaCppSettings,
        runtimes: Runtimes,
        hardware: &Hardware,
        launcher: Arc<dyn Launcher>,
    ) -> Arc<Self> {
        let backends = backend::builtin(&settings, runtimes);
        Self::with_backends(models, settings, backends, hardware, launcher)
    }

    /// Creates a supervisor serving models with `backends`, in order of preference. Slots are
    /// saved to the launcher's [`Launcher::slot_dir`] unless `swap_cache_mb` is 0.
    pub fn with_backends(
        models: Vec<LocalModel>,
        settings: LlamaCppSettings,
        backends: Vec<Arc<dyn RuntimeBackend>>,
        hardware: &Hardware,
        launcher: Arc<dyn Launcher>,
    ) -> Arc<Self> {
        let budget = Budget::of(hardware, settings.ram_headroom_mb * MIB);
        let slot_files = launcher
            .slot_dir()
            .filter(|_| settings.swap_cache_mb > 0)
            .and_then(
                |dir| match SlotFiles::open(dir.clone(), settings.swap_cache_mb * MIB) {
                    Ok(files) => Some(Mutex::new(files)),
                    Err(error) => {
                        tracing::warn!(dir = %dir.display(), %error, "could not create the slot folder; slots of models swapped out will not be saved");
                        None
                    }
                },
            );
        Arc::new_cyclic(|me| Supervisor {
            tuned: Default::default(),
            models: Mutex::new(models),
            model_settings: Mutex::new(settings.models.clone()),
            refused_context: Mutex::new(BTreeMap::new()),
            load_failures: Mutex::new(HashMap::new()),
            not_offered: Mutex::new(HashSet::new()),
            settings,
            backends,
            launcher,
            start_budget: budget,
            one_gpu: one_gpu(hardware),
            budget_now: Mutex::new(budget),
            side: Mutex::new(Side::default()),
            policy: Mutex::new(Arc::new(Standard)),
            state: Mutex::new(State::default()),
            presence: Arc::default(),
            changed: Arc::new(Notify::new()),
            swapping: Arc::default(),
            calibration: Mutex::new(None),
            experts_split: Mutex::new(HashSet::new()),
            slot_files,
            cpu_pinned: Mutex::default(),
            grown: Mutex::default(),
            memory: Mutex::default(),
            rebalance: Mutex::default(),
            draft_failed: Mutex::default(),
            vram_reserve: Mutex::default(),
            waits: Mutex::default(),
            events: broadcast::channel(64).0,
            moves: broadcast::channel(256).0,
            background: Mutex::new(BackgroundPolicy {
                view: None,
                hold: DEFAULT_INTERACTIVE_HOLD,
            }),
            me: Weak::clone(me),
        })
    }

    pub fn models(&self) -> Vec<LocalModel> {
        lock(&self.models).clone()
    }

    /// Replaces the models after a new scan. Loaded models keep running; one that is gone
    /// from disk can no longer be loaded again.
    pub fn set_models(&self, models: Vec<LocalModel>) {
        // A file that was replaced gets a fresh chance to load.
        lock(&self.load_failures).retain(|id, failure| {
            models.iter().any(|model| {
                model.id == *id
                    && model.path == failure.path
                    && model.size_bytes == failure.size_bytes
            })
        });
        {
            let previous = lock(&self.models);
            lock(&self.vram_reserve).retain(|id, _| {
                let file = |models: &[LocalModel]| {
                    models
                        .iter()
                        .find(|model| model.id == *id)
                        .map(|model| (model.path.clone(), model.size_bytes))
                };
                file(&previous) == file(&models)
            });
        }
        *lock(&self.models) = models;
        lock(&self.draft_failed).clear();
    }

    /// The memory loads are planned against now: measured when the supervisor started, and
    /// replaced by the residency controller's live readings ([`Action::SetBudget`]).
    pub fn budget(&self) -> Budget {
        let raw = *lock(&self.budget_now);
        let (vram, ram) = self.side_load();
        Budget {
            vram_bytes: raw.vram_bytes.saturating_sub(vram),
            ram_bytes: raw.ram_bytes.saturating_sub(ram),
            unified: raw.unified,
        }
    }

    /// The budget before what [`Supervisor::set_side_load`] holds is taken from it: what the
    /// residency controller's readings replace.
    pub fn raw_budget(&self) -> Budget {
        *lock(&self.budget_now)
    }

    /// Memory held beside the models by something that is not one: `(vram, ram)` bytes. The
    /// budget loads are planned against is smaller by that much, and a load that does not fit
    /// only because of it asks the holder to give it back ([`SideLoad`]).
    pub fn set_side_load(&self, vram_bytes: u64, ram_bytes: u64) {
        self.set_side_load_for("side", vram_bytes, ram_bytes);
    }

    /// [`Supervisor::set_side_load`] for one `holder`: holders add up and none replaces
    /// another's reservation.
    pub fn set_side_load_for(&self, holder: &'static str, vram_bytes: u64, ram_bytes: u64) {
        {
            let mut side = lock(&self.side);
            let held = side.loads.get(holder).copied().unwrap_or((0, 0));
            if held == (vram_bytes, ram_bytes) {
                return;
            }
            tracing::info!(
                holder,
                vram_mib = vram_bytes / MIB,
                ram_mib = ram_bytes / MIB,
                "memory held beside the local models changed"
            );
            side.loads.insert(holder, (vram_bytes, ram_bytes));
        }
        self.changed.notify_waiters();
    }

    /// Whether a model is being loaded or swapped out: its memory is then neither free nor in
    /// what [`Supervisor::loaded`] lists.
    pub fn moving(&self) -> bool {
        self.swapping.try_lock().is_err()
    }

    /// Completes once no model is being loaded or swapped out.
    pub async fn settled(&self) {
        drop(self.swapping.lock().await);
    }

    /// What all holders of a side load hold now: `(vram, ram)` bytes.
    pub fn side_load(&self) -> (u64, u64) {
        lock(&self.side).total()
    }

    /// Who is asked to give the side load back when a model needs the room.
    pub fn set_side_yielder(&self, yielder: Weak<dyn SideLoad>) {
        self.set_side_yielder_for("side", yielder);
    }

    /// Who is asked to give `holder`'s side load back.
    pub fn set_side_yielder_for(&self, holder: &'static str, yielder: Weak<dyn SideLoad>) {
        lock(&self.side).yielders.insert(holder, yielder);
    }

    /// The budget once the side loads whose holders can be asked are given back.
    pub(super) fn budget_once_yielded(&self) -> Budget {
        let budget = self.budget();
        let (vram, ram) = lock(&self.side)
            .holders()
            .iter()
            .fold((0u64, 0u64), |(vram, ram), (_, v, r)| (vram + v, ram + r));
        Budget {
            vram_bytes: budget.vram_bytes.saturating_add(vram),
            ram_bytes: budget.ram_bytes.saturating_add(ram),
            unified: budget.unified,
        }
    }

    /// The holders of side loads, when the decision on a model `settles` its load without them
    /// and not with them; empty otherwise. Every one is asked.
    pub(super) fn side_yielders_for(
        &self,
        decider: &dyn ResidencyPolicy,
        ask: &LoadAsk<'_>,
        settles: impl Fn(&Decision) -> bool,
    ) -> Vec<Arc<dyn SideLoad>> {
        let holders = lock(&self.side).holders();
        if holders.is_empty() {
            return Vec::new();
        }
        let (vram, ram) = holders
            .iter()
            .fold((0u64, 0u64), |(vram, ram), (_, v, r)| (vram + v, ram + r));
        let wider = Budget {
            vram_bytes: ask.budget.vram_bytes.saturating_add(vram),
            ram_bytes: ask.budget.ram_bytes.saturating_add(ram),
            unified: ask.budget.unified,
        };
        let retry = decider.decide(&LoadAsk {
            model: ask.model,
            holder: ask.holder,
            priority: ask.priority,
            place: ask.place,
            budget: wider,
            residents: ask.residents,
            waited: ask.waited,
            limits: ask.limits,
        });
        if !settles(&retry) {
            return Vec::new();
        }
        holders.into_iter().map(|(holder, ..)| holder).collect()
    }

    /// The memory measured when the supervisor started. Context ceilings are sized against it,
    /// so they do not move with the live budget (a pool that does not fit is cut instead).
    pub fn start_budget(&self) -> Budget {
        self.start_budget
    }

    pub fn settings(&self) -> &LlamaCppSettings {
        &self.settings
    }

    /// Models swapped out and in, as they happen.
    pub fn swap_events(&self) -> broadcast::Receiver<SwapEvent> {
        self.events.subscribe()
    }

    /// Everything done to memory (loads, unloads, slots saved and restored, pools resized, the
    /// budget), each with its reason, as it happens.
    pub fn moves(&self) -> broadcast::Receiver<Move> {
        self.moves.subscribe()
    }

    /// Raised whenever a slot, a call, an agent's presence, or the loaded models change, so a
    /// controller can look again.
    pub fn changes(&self) -> Arc<Notify> {
        Arc::clone(&self.changed)
    }

    /// Decides how calls make room from now on ([`Standard`] until this is called).
    pub fn set_policy(&self, policy: Arc<dyn ResidencyPolicy>) {
        *lock(&self.policy) = policy;
        self.changed.notify_waiters();
    }

    /// Plans loads against `budget` from now on; returns whether it changed. Models already
    /// loaded keep their placement.
    pub fn set_budget(&self, budget: Budget, reason: Reason) -> bool {
        {
            let mut now = lock(&self.budget_now);
            if *now == budget {
                return false;
            }
            tracing::info!(
                vram_mib = budget.vram_bytes / MIB,
                ram_mib = budget.ram_bytes / MIB,
                was_vram_mib = now.vram_bytes / MIB,
                was_ram_mib = now.ram_bytes / MIB,
                reason = reason.name(),
                "the local memory budget changed"
            );
            *now = budget;
        }
        self.record(Move::done(
            Action::SetBudget {
                vram_bytes: budget.vram_bytes,
                ram_bytes: budget.ram_bytes,
            },
            reason,
        ));
        self.changed.notify_waiters();
        true
    }
}
