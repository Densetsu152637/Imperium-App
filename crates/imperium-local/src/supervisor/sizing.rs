//! Launch sizing: context pools, memory factors, calibration and speculative drafting.

use super::*;

impl Supervisor {
    /// The settings `id` is started with: its own, then the CPU lane's, then the globals, sized
    /// for the model ([`Supervisor::sized`]).
    pub fn launch(&self, id: &str) -> ModelLaunch {
        self.launch_for(id, &self.catalog())
    }

    pub(super) fn launch_for(&self, id: &str, models: &Catalog) -> ModelLaunch {
        let sized = self.untuned_for(id, models);
        match models.get(id) {
            Some(model) => self.tuned_over(model, sized, models),
            None => sized,
        }
    }

    /// [`Supervisor::launch`] without a tuned profile or a tuning trial: what tuning starts from.
    pub fn untuned_launch(&self, id: &str) -> ModelLaunch {
        self.untuned_for(id, &self.catalog())
    }

    pub(super) fn untuned_for(&self, id: &str, models: &Catalog) -> ModelLaunch {
        let lane = self.cpu_lane(id).map(CpuLane::row);
        let configured = self
            .settings
            .launch_with(lock(&self.model_settings).get(id), lane);
        match models.get(id) {
            Some(model) => {
                let configured = match self.backend(model.format) {
                    Some(backend) => backend.adjust_launch(configured),
                    None => configured,
                };
                self.sized_in(model, &configured, models)
            }
            None => configured,
        }
    }

    /// `launch` sized for `model` (see [`crate::context`]): the context becomes the most one
    /// agent may use (what the model was trained for, the configured limit, and the largest
    /// pool that fits on an empty machine without pushing layers off the GPU), and a pool no
    /// setting fixes becomes the one the model's calls have asked for so far. A balanced pool stays
    /// below the context ([`Supervisor::balanced_start`]).
    pub fn sized(&self, model: &LocalModel, launch: &ModelLaunch) -> ModelLaunch {
        self.sized_in(model, launch, &self.catalog())
    }

    fn sized_in(&self, model: &LocalModel, launch: &ModelLaunch, models: &Catalog) -> ModelLaunch {
        let Some(backend) = self.backend(model.format) else {
            return launch.clone();
        };
        let trained = model.info.context_length;
        let fit = self.fit_tokens(model, launch, backend.as_ref(), models);
        let grown = lock(&self.grown).get(&model.id).copied().unwrap_or(0);
        let sized = context::size(launch, trained, fit, grown, backend.slot_aware());
        match self.balance_of(model, &sized, models) {
            Some(balance) => ModelLaunch {
                pool_tokens: self.balanced_start(&balance),
                ..sized
            },
            None => sized,
        }
    }

    /// The largest KV pool `model` started with `launch` fits with on an empty machine: while
    /// every layer fits on the GPU, only pools that keep them all there; when only some do, only
    /// pools that leave them those a working context leaves them; and for a MoE model
    /// only pools that leave no more expert layers in RAM than the working context does
    /// ([`moe_fit`]).
    fn fit_tokens(
        &self,
        model: &LocalModel,
        launch: &ModelLaunch,
        backend: &dyn RuntimeBackend,
        models: &Catalog,
    ) -> u32 {
        let cpu = self.cpu_slots(&model.id).is_some();
        let factor = self.memory_factor_in(&model.id, cpu, models);
        // A draft that fits beside the model at the least working pool counts in what the
        // pool must leave room for.
        let drafting = self.drafting_in(model, launch, context::MIN_FIT_TOKENS, models);
        let place = |tokens: u32| {
            let footprint = drafted_footprint(
                model,
                &ModelLaunch {
                    pool_tokens: tokens,
                    ..launch.clone()
                },
                drafting.draft(),
                cpu,
                factor,
            );
            if cpu {
                backend.place_on_cpu(footprint, self.start_budget)
            } else {
                backend.place(footprint, self.start_budget)
            }
        };
        // A MoE model keeps its experts first (see [`moe_fit`]); a dense one has none to keep.
        let experts = drafted_footprint(model, launch, None, cpu, factor)
            .experts
            .layers;
        let keep = moe_fit::Keep {
            experts: !cpu && moe_fit::keeps_experts(launch, experts),
            layers: !cpu && moe_fit::keeps_layers(launch),
        };
        moe_fit::fit_pool(
            context::MIN_FIT_TOKENS,
            context::search_limit(launch, model.info.context_length),
            keep,
            place,
        )
    }

    /// Whether restarting `id` with a pool of `tokens` moves its experts, from `now` layers
    /// with their experts in RAM: [`Reason::ExpertsToRam`] when the planner would keep more
    /// there, [`Reason::ExpertsToGpu`] when fewer, `None` when the split stays (or the model is
    /// dense, on the CPU lane, or not llama.cpp's). Planned on the budget the loader plans on.
    pub fn split_change(&self, id: &str, now: u32, tokens: u32) -> Option<Reason> {
        let model = self.model(id)?;
        let backend = self.backend(model.format)?;
        if self.cpu_slots(id).is_some() || !backend.slot_aware() {
            return None;
        }
        let launch = ModelLaunch {
            pool_tokens: tokens,
            ..self.launch(id)
        };
        let footprint =
            drafted_footprint(&model, &launch, None, false, self.memory_factor(id, false));
        if footprint.experts.layers == 0 {
            return None;
        }
        let next = backend.place(footprint, self.budget())?.cpu_moe_layers;
        match next.cmp(&now) {
            std::cmp::Ordering::Greater => Some(Reason::ExpertsToRam),
            std::cmp::Ordering::Less => Some(Reason::ExpertsToGpu),
            std::cmp::Ordering::Equal => None,
        }
    }

    /// Before `id` is loaded for a call of `request`: has it start with a pool the call fits in,
    /// up to its ceiling, so the call does not restart it at once. A model loaded for an agent's
    /// own call ([`Reason::Call`], not a restore or a resize) also starts no smaller than the
    /// pool it recently needed.
    pub(super) fn note_demand(&self, id: &str, request: &LocalRequest, cause: Reason) {
        let mut launch = self.launch(id);
        let slot_aware = self
            .model(id)
            .and_then(|model| self.backend(model.format).map(|b| b.slot_aware()))
            .unwrap_or(false);
        // A balanced pool is sized with loads held off ([`Supervisor::size_balanced`]).
        if launch.pool_fixed || !slot_aware || self.balance(id).is_some() {
            return;
        }
        let remembered = lock(&self.memory).remembered(id);
        if cause == Reason::Call
            && let Some(pool) = remembered
        {
            self.grow_to(id, pool);
            launch = self.launch(id);
        }
        let Some(need) = context::demand(
            request.prompt_tokens,
            launch.max_output_tokens,
            request.extra_reply,
        ) else {
            return;
        };
        if cause == Reason::Call {
            lock(&self.memory).called(id, need);
        }
        if let Some(target) = context::grow_target(launch.pool_tokens, need, launch.context) {
            self.grow_to(id, target);
        }
    }

    pub(super) fn grow_to(&self, id: &str, target: u32) {
        let mut grown = lock(&self.grown);
        let pool = grown.entry(id.to_string()).or_default();
        *pool = (*pool).max(target);
    }

    /// Forgets what `id`'s calls asked of its pool: it starts small again when next loaded,
    /// unless a call loads it while the pool is still remembered.
    pub(super) fn shrink(&self, id: &str) {
        let grown = lock(&self.grown).remove(id);
        if let Some(pool) = grown {
            lock(&self.memory).remember(id, pool);
        }
    }

    /// Sets how long the pool a model needed is remembered after it is shrunk or unloaded
    /// ([`crate::elastic::REMEMBER_POOL_FOR`] by default); zero remembers nothing.
    pub fn set_pool_memory(&self, remember_for: Duration) {
        lock(&self.memory).remember_for = remember_for;
    }

    /// Sets how long after a load a model is not restarted to move it to the GPU
    /// ([`crate::elastic::GROW_DWELL`] by default).
    pub fn set_promote_dwell(&self, dwell: Duration) {
        lock(&self.memory).promote_dwell = dwell;
    }

    /// What loading `model` needs with the settings it is started with.
    pub fn footprint(&self, model: &LocalModel) -> Footprint {
        let models = self.catalog();
        let cpu = self.cpu_slots(&model.id).is_some();
        self.placement_plan(model, cpu, &models).footprint()
    }

    /// Plans memory with the corrections `calibration` holds from now on: measured peaks move
    /// the planner's runtime overhead for the models and lanes they were measured on.
    pub fn set_calibration(&self, calibration: Arc<Calibration>) {
        *lock(&self.calibration) = Some(calibration);
    }

    /// What `id`'s static estimate is corrected by: the factor measured for it, per split, so a
    /// model running with some layers' experts in RAM is planned with what was measured for that
    /// split when there is a measurement of it; and the GPU memory a load of it ran out of.
    pub(super) fn memory_factor(&self, id: &str, cpu: bool) -> Correction {
        self.memory_factor_in(id, cpu, &self.catalog())
    }

    pub(super) fn memory_factor_in(&self, id: &str, cpu: bool, models: &Catalog) -> Correction {
        // A balanced model always has experts in RAM: were it judged by the split of the moment,
        // its launch would change as it loads.
        let experts_in_ram =
            !cpu && (lock(&self.experts_split).contains(id) || self.is_balance_asked(id, models));
        // The oldest estimate a factor may have been measured against to be right for the model.
        let since = models.get(id).map_or(0, |model| {
            let experts = !model.info.expert_layer_bytes.is_empty();
            if model.info.host_tensor_bytes > 0
                || (experts && model.info.recurrent_bytes_per_slot() > 0)
            {
                calibration::COUNTS_HOST_TENSORS
            } else if model.mmproj.is_some() {
                calibration::COUNTS_PROJECTOR
            } else {
                0
            }
        });
        let lane = if cpu { Lane::Cpu } else { Lane::Gpu };
        let measured = lock(&self.calibration).as_ref().and_then(|calibration| {
            experts_in_ram
                .then(|| calibration.correction(id, Lane::GpuExperts, since))
                .flatten()
                .or_else(|| calibration.correction(id, lane, since))
        });
        let reserve_bytes = if cpu { 0 } else { self.reserve_bytes(id) };
        Correction {
            reserve_bytes,
            ..measured.unwrap_or(Correction::NONE)
        }
    }

    /// Records the peak memory a loaded model's server was measured at (by a benchmark run), so
    /// later plans follow what it really takes. What is compared is the fixed memory the static
    /// estimate gives the model (weights plus overhead) against the peak less the static KV
    /// cache of the pool it ran with, whatever correction the placement was planned with.
    /// Nothing happens when no calibration is set, the model is not loaded, it is not served by
    /// llama.cpp, runs with a draft model, is split between GPU and RAM, or the peak is not
    /// known for where it runs (GPU memory per process is not reported on every driver).
    pub fn record_measured_memory(
        &self,
        id: &str,
        peak_ram_bytes: Option<u64>,
        peak_vram_bytes: Option<u64>,
    ) -> Option<u32> {
        let calibration = lock(&self.calibration).clone()?;
        let loaded = self
            .loaded()
            .into_iter()
            .find(|loaded| loaded.model_id == id)?;
        if loaded.runtime != backend::LLAMA_CPP || loaded.draft.is_some() {
            return None;
        }
        let model = self.model(id)?;
        let unified = self.start_budget.unified;
        let (lane, measured) = if loaded.cpu_pinned || (!unified && loaded.gpu_layers == 0) {
            (Lane::Cpu, peak_ram_bytes?)
        } else if unified {
            // One pool of memory: the process's resident memory is all there is to read.
            (Lane::Gpu, peak_ram_bytes?)
        } else if loaded.all_layers_on_gpu && loaded.cpu_moe_layers > 0 {
            (Lane::GpuExperts, peak_vram_bytes?)
        } else if loaded.all_layers_on_gpu {
            (Lane::Gpu, peak_vram_bytes?)
        } else {
            // A split between GPU and RAM cannot be told apart from either side.
            return None;
        };
        let launch = ModelLaunch {
            pool_tokens: loaded.pool_tokens,
            ..self.launch(id)
        };
        let static_plan = Footprint::of(&model, &launch);
        // The GPU holds the weights less the experts in RAM and what the runtime never offloads.
        let in_ram = static_plan
            .experts
            .bytes_in_first(loaded.cpu_moe_layers)
            .saturating_add(match lane {
                Lane::Cpu => 0,
                _ if unified => 0,
                Lane::Gpu | Lane::GpuExperts => static_plan.host_bytes,
            });
        let fixed = static_plan.weights_bytes.saturating_sub(in_ram) + static_plan.overhead_bytes;
        let measured_fixed = measured.checked_sub(static_plan.kv_bytes)?;
        let now = imperium_api::time::unix_secs();
        calibration.record(id, lane, fixed, measured_fixed, now)
    }

    /// What `model`'s draft setting comes to when it loads with a KV pool of `pool_tokens`: the
    /// draft is used when it is installed, compatible, and fits on an empty machine beside the
    /// model without pushing the model's layers off the GPU; otherwise the model runs without
    /// it ([`Drafting::Skipped`]).
    pub fn drafting(&self, model: &LocalModel, launch: &ModelLaunch, pool_tokens: u32) -> Drafting {
        self.drafting_in(model, launch, pool_tokens, &self.catalog())
    }

    pub(super) fn drafting_in(
        &self,
        model: &LocalModel,
        launch: &ModelLaunch,
        pool_tokens: u32,
        models: &Catalog,
    ) -> Drafting {
        let resolved = speculative::resolve_with(model, launch, |id| models.get(id));
        let Drafting::On(draft) = resolved else {
            return resolved;
        };
        if let Some((failed, reason)) = lock(&self.draft_failed).get(&model.id)
            && *failed == draft.model.id
        {
            return Drafting::Skipped(reason.clone());
        }
        let Some(backend) = self.backend(model.format) else {
            return Drafting::Skipped(speculative::skipped(
                &draft.model.id,
                "no runtime serves the model",
            ));
        };
        if backend.id() != backend::LLAMA_CPP {
            return Drafting::Skipped(speculative::skipped(
                &draft.model.id,
                "only llama.cpp can use a draft model",
            ));
        }
        let cpu = self.cpu_slots(&model.id).is_some();
        let sized = ModelLaunch {
            pool_tokens,
            ..launch.clone()
        };
        let place = |footprint: Footprint| {
            if cpu {
                backend.place_on_cpu(footprint, self.start_budget)
            } else {
                backend.place(footprint, self.start_budget)
            }
        };
        let factor = self.memory_factor_in(&model.id, cpu, models);
        let alone = place(Footprint::of(model, &sized).corrected(factor));
        let with = place(drafted_footprint(
            model,
            &sized,
            Some(draft.as_ref()),
            cpu,
            factor,
        ));
        let fits = match (&alone, &with) {
            (_, None) => Err("it does not fit in memory beside the model"),
            (Some(alone), Some(with)) if alone.all_layers_on_gpu && !with.all_layers_on_gpu => {
                Err("beside it, some of the model's layers would no longer fit on the GPU")
            }
            _ => Ok(()),
        };
        match fits {
            Ok(()) => Drafting::On(draft),
            Err(reason) => Drafting::Skipped(speculative::skipped(&draft.model.id, reason)),
        }
    }

    /// The draft model `model` runs with while loaded with `launch`'s settings, or what its draft
    /// setting comes to when it loads: the draft's id and, when a configured draft is not used,
    /// the notice saying why.
    pub fn draft_state(
        &self,
        model: &LocalModel,
        launch: &ModelLaunch,
    ) -> (Option<String>, Option<String>) {
        if let Some(loaded) = lock(&self.state)
            .loaded
            .get(&model.id)
            .filter(|loaded| !loaded.launch.restarts_for(launch))
        {
            return (loaded.draft.clone(), loaded.draft_notice.clone());
        }
        let drafting = self.drafting(model, launch, launch.pool_tokens);
        (
            drafting.draft().map(|draft| draft.model.id.clone()),
            drafting.notice().map(str::to_string),
        )
    }
}
