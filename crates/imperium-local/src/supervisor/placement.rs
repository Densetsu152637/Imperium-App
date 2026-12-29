//! Placing a model against the budget: estimates, fits and plans.

use super::*;

impl Supervisor {
    /// Where `model` goes within a budget when served by `backend`: on the CPU lane if it is
    /// pinned there, else wherever the runtime places it.
    pub(super) fn placer(
        &self,
        model: &LocalModel,
        backend: Arc<dyn RuntimeBackend>,
    ) -> impl Fn(Budget) -> Option<Placement> {
        let cpu = self.cpu_slots(&model.id).is_some();
        self.placer_on(model, backend, cpu)
    }

    /// Like [`Supervisor::placer`], on the CPU lane (`cpu`) or wherever the runtime places it,
    /// whatever the model's pin.
    pub(super) fn placer_on(
        &self,
        model: &LocalModel,
        backend: Arc<dyn RuntimeBackend>,
        cpu: bool,
    ) -> impl Fn(Budget) -> Option<Placement> {
        self.placer_keeping(model, backend, cpu, 0)
    }

    /// Like [`Supervisor::placer_on`], with a pool that does not give way below `kept` tokens.
    pub(super) fn placer_keeping(
        &self,
        model: &LocalModel,
        backend: Arc<dyn RuntimeBackend>,
        cpu: bool,
        kept: u32,
    ) -> impl Fn(Budget) -> Option<Placement> {
        let plan = self.placement_plan(model, cpu, &self.catalog());
        move |budget| plan.place(backend.as_ref(), budget, kept)
    }

    pub(super) fn placement_plan<'a>(
        &self,
        model: &'a LocalModel,
        cpu: bool,
        models: &Catalog,
    ) -> PlacementPlan<'a> {
        let launch = self.launch_for(&model.id, models);
        let drafting = self.drafting_in(model, &launch, launch.pool_tokens, models);
        PlacementPlan {
            model,
            launch,
            drafting,
            cpu,
            factor: self.memory_factor_in(&model.id, cpu, models),
        }
    }

    /// What loading `model` now would get, from the placer the loader uses: its placement and
    /// KV pool beside the models loaded (other than itself), or on their memory too when it only
    /// fits once they are swapped out; `None` when it does not fit this machine.
    pub fn estimate(&self, model: &LocalModel) -> Option<(Placement, u32)> {
        self.estimate_in(model, true)
    }

    /// The KV pool `model` would get if it were loaded now beside the models loaded (other than
    /// itself), with none of them swapped out; `None` when it does not fit beside them. What a
    /// squeezed pool may grow back to ([`crate::elastic`]): unlike [`Supervisor::estimate`] it
    /// never counts memory the other models hold.
    pub(super) fn room_beside_loaded(&self, model: &LocalModel) -> Option<u32> {
        self.estimate_in(model, false).map(|(_, pool)| pool)
    }

    /// [`Supervisor::estimate`]; with `or_whole_budget`, a model that does not fit beside the
    /// loaded models is placed on the whole budget (as if they were swapped out).
    pub(super) fn estimate_in(
        &self,
        model: &LocalModel,
        or_whole_budget: bool,
    ) -> Option<(Placement, u32)> {
        let backend = self.backend(model.format)?;
        let budget = self.budget();
        let left = {
            let state = lock(&self.state);
            let (vram, ram) = state.loaded.iter().filter(|(id, _)| **id != model.id).fold(
                (0, 0),
                |(vram, ram), (_, loaded)| {
                    (
                        vram + loaded.placement.vram_bytes,
                        ram + loaded.placement.ram_bytes,
                    )
                },
            );
            Budget {
                vram_bytes: budget.vram_bytes.saturating_sub(vram),
                ram_bytes: budget.ram_bytes.saturating_sub(ram),
                unified: budget.unified,
            }
        };
        let cpu = self.cpu_slots(&model.id).is_some();
        let plan = self.placement_plan(model, cpu, &self.catalog());
        let place = |budget| plan.place(backend.as_ref(), budget, 0);
        let placement = match place(left) {
            Some(placement) => placement,
            None if or_whole_budget => place(budget)?,
            None => return None,
        };
        Some((placement, plan.pool(&placement)))
    }

    /// Whether `model` fits in memory now: loaded, fitting beside the loaded models, fitting
    /// once loaded models nobody is using are unloaded, or not; with the placement it would get.
    /// An estimate from the planner, as the loader would place it: nothing is loaded.
    pub fn fit_now(&self, model: &LocalModel) -> (planner::Fit, Option<Placement>) {
        let Some(backend) = self.backend(model.format).map(Arc::clone) else {
            return (planner::Fit::DoesNotFit, None);
        };
        let held: Vec<planner::Held> = {
            let state = lock(&self.state);
            if let Some(loaded) = state.loaded.get(&model.id) {
                return (planner::Fit::Loaded, Some(loaded.placement));
            }
            let users = lock(&self.presence.users);
            state
                .loaded
                .iter()
                .map(|(id, loaded)| planner::Held {
                    vram_bytes: loaded.placement.vram_bytes,
                    ram_bytes: loaded.placement.ram_bytes,
                    idle: !loaded.busy()
                        && Presence::claims(&users, id, &loaded.batch, None) == Claim::None,
                })
                .collect()
        };
        planner::fit_beside(&held, self.budget(), self.placer(model, backend))
    }

    /// The KV pool `placement` (from [`Supervisor::placer`]) was made with: the launch's pool,
    /// or less when it was cut to keep the layers on the GPU.
    pub(super) fn placed_pool(
        &self,
        model: &LocalModel,
        launch: &ModelLaunch,
        draft: Option<&Draft>,
        placement: &Placement,
    ) -> u32 {
        let cpu = self.cpu_slots(&model.id).is_some();
        pool_for(
            model,
            launch,
            draft,
            placement,
            cpu,
            self.memory_factor(&model.id, cpu),
        )
    }

    /// What `model` needs and where it would go on an empty machine when started with `launch`.
    pub fn plan_with(
        &self,
        model: &LocalModel,
        launch: &ModelLaunch,
    ) -> (Footprint, Option<Placement>) {
        self.plan_against(model, launch, self.budget())
    }

    /// What the configuration dialog shows for `model` configured with `configured`: the launch
    /// sized for the model ([`Supervisor::sized`]), and the footprint and placement of that
    /// launch with its KV pool at the ceiling it may grow to ([`ModelLaunch::pool_max`]), the
    /// most the model may reserve, not the pool it starts with. A pool no setting fixes starts
    /// small and grows as calls need more, so the figures do not creep up with use. Planned
    /// against the memory measured at start ([`Supervisor::start_budget`]), the budget the
    /// ceiling was sized against, so a pool that fits does not show as split between the GPU
    /// and RAM because the live readings drifted.
    pub fn config_estimate(
        &self,
        model: &LocalModel,
        configured: &ModelLaunch,
    ) -> (ModelLaunch, Footprint, Option<Placement>) {
        let sized = self.sized(model, configured);
        let at_max = ModelLaunch {
            pool_tokens: sized.pool_max.max(sized.pool_tokens),
            ..sized.clone()
        };
        let (footprint, placement) = self.plan_against(model, &at_max, self.start_budget);
        (sized, footprint, placement)
    }

    fn plan_against(
        &self,
        model: &LocalModel,
        launch: &ModelLaunch,
        budget: Budget,
    ) -> (Footprint, Option<Placement>) {
        let cpu = self.cpu_slots(&model.id).is_some();
        let drafting = self.drafting(model, launch, launch.pool_tokens);
        let footprint = drafted_footprint(
            model,
            launch,
            drafting.draft(),
            cpu,
            self.memory_factor(&model.id, cpu),
        );
        let placement = self.backend(model.format).and_then(|backend| {
            if cpu {
                backend.place_on_cpu(footprint, budget)
            } else {
                backend.place(footprint, budget)
            }
        });
        (footprint, placement)
    }

    /// The settings the loaded model `id` was started with.
    pub fn loaded_launch(&self, id: &str) -> Option<ModelLaunch> {
        lock(&self.state)
            .loaded
            .get(id)
            .map(|entry| entry.launch.clone())
    }

    /// Where `model` would go on an empty machine, for listings.
    pub fn placement_when_idle(&self, model: &LocalModel) -> Option<Placement> {
        let backend = Arc::clone(self.backend(model.format)?);
        self.placer(model, backend)(self.budget())
    }

    /// How fast `id` has generated in its recent calls, in tokens per second; `None` before a
    /// call finished.
    pub fn tokens_per_s(&self, id: &str) -> Option<f64> {
        lock(&self.state)
            .throughput
            .get(id)
            .and_then(Throughput::per_second)
    }

    /// The runtime that serves `format`: the first available one accepting it.
    pub(super) fn backend(&self, format: Format) -> Option<&Arc<dyn RuntimeBackend>> {
        self.backends
            .iter()
            .find(|backend| backend.accepts(format) && backend.available())
    }
}

/// Sizing and draft compatibility are independent of the budget a placement is tested against.
pub(super) struct PlacementPlan<'a> {
    model: &'a LocalModel,
    pub(super) launch: ModelLaunch,
    drafting: Drafting,
    cpu: bool,
    factor: Correction,
}

impl PlacementPlan<'_> {
    pub(super) fn pool(&self, placement: &Placement) -> u32 {
        pool_for(
            self.model,
            &self.launch,
            self.drafting.draft(),
            placement,
            self.cpu,
            self.factor,
        )
    }

    pub(super) fn footprint(&self) -> Footprint {
        drafted_footprint(
            self.model,
            &self.launch,
            self.drafting.draft(),
            self.cpu,
            self.factor,
        )
    }

    pub(super) fn place(
        &self,
        backend: &dyn RuntimeBackend,
        budget: Budget,
        kept: u32,
    ) -> Option<Placement> {
        let launch = &self.launch;
        let cpu = self.cpu;
        let factor = self.factor;
        // The pool may give way down to a working context (or what the launch starts with, if
        // less); the weights never give way for it.
        let floor = launch
            .pool_tokens
            .min(context::MIN_WORKING_CONTEXT.min(launch.context).max(kept))
            .max(1);
        let elastic = backend.slot_aware();
        let at = |tokens: u32| {
            let footprint = drafted_footprint(
                self.model,
                &ModelLaunch {
                    pool_tokens: tokens,
                    ..launch.clone()
                },
                self.drafting.draft(),
                cpu,
                factor,
            );
            if cpu {
                backend.place_on_cpu(footprint, budget)
            } else {
                backend.place(footprint, budget)
            }
        };
        let full = at(launch.pool_tokens);
        if !elastic || full.is_some_and(|p| cpu || p.all_layers_on_gpu) {
            return full;
        }
        // Beside the models loaded now the whole pool would push layers off the GPU (or
        // not fit): cut the pool instead, while the weights and a working pool fit.
        let Some(least) = at(floor) else {
            return full;
        };
        // A model that is split either way keeps the layers a working context leaves it.
        let layers = if cpu || least.all_layers_on_gpu || !moe_fit::keeps_layers(launch) {
            0
        } else {
            moe_fit::layers_kept(floor, launch.pool_tokens, at)
        };
        let keep = |p: &Placement| {
            (!least.all_layers_on_gpu || p.all_layers_on_gpu) && p.gpu_layers >= layers
        };
        if full.as_ref().is_some_and(keep) {
            return full;
        }
        let tokens = context::largest_fitting(floor, launch.pool_tokens, |tokens| {
            at(tokens).as_ref().is_some_and(keep)
        });
        at(tokens)
    }
}

fn pool_for(
    model: &LocalModel,
    launch: &ModelLaunch,
    draft: Option<&Draft>,
    placement: &Placement,
    cpu: bool,
    factor: Correction,
) -> u32 {
    let has_per_token = model
        .info
        .kv_bytes_per_token_kv(
            planner::cache_element_bytes(&launch.cache_type_k),
            planner::cache_element_bytes(&launch.cache_type_v),
        )
        .is_some_and(|per_token| per_token > 0);
    if !has_per_token {
        return launch.pool_tokens;
    }
    // The largest pool whose whole footprint (the overhead grows with the pool too) is what
    // `placement` was made for: the placer cut the pool until it fitted. Never below the
    // working pool the placer keeps, so a model is never offered with no context.
    let floor = launch
        .pool_tokens
        .min(context::MIN_WORKING_CONTEXT.min(launch.context))
        .max(1);
    context::largest_fitting(floor, launch.pool_tokens, |tokens| {
        drafted_footprint(
            model,
            &ModelLaunch {
                pool_tokens: tokens,
                ..launch.clone()
            },
            draft,
            cpu,
            factor,
        )
        .required_bytes()
            <= placement.required_bytes
    })
}
