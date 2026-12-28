//! Starting a server whose plan turns out not to fit the GPU: planned again with memory left
//! free, and the memory that worked remembered.

use super::*;

/// The GPU memory left free by the first smaller plan after a start ran out of memory; each next
/// one leaves twice as much more.
const FIRST_RESERVE: u64 = 1024 * MIB;
/// The most GPU memory a model's plans ever leave free, however often it ran out.
const MOST_RESERVE: u64 = 3 * FIRST_RESERVE;
/// How many smaller plans one load tries.
const SMALLER_PLANS: u32 = 2;
/// How long what worked is left free: what filled the GPU may be long gone, and trying the whole
/// plan again costs one failed start when it is not.
const KEEP_RESERVE_FOR: Duration = Duration::from_secs(60 * 60);

/// GPU memory a model's plans leave free since a load of it ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::supervisor) struct Reserve {
    pub(in crate::supervisor) bytes: u64,
    since: tokio::time::Instant,
    /// The GPU budget it was needed on.
    budget: u64,
}

impl Reserve {
    /// Whether the next load may do without it, on a GPU budget of `budget`.
    fn spent(&self, budget: u64) -> bool {
        self.since.elapsed() >= KEEP_RESERVE_FOR || budget >= self.budget.saturating_add(self.bytes)
    }
}

/// What stays the same over the attempts of one load.
#[derive(Clone, Copy)]
pub(super) struct Fixed<'a> {
    pub(super) model: &'a LocalModel,
    pub(super) backend: &'a Arc<dyn RuntimeBackend>,
    pub(super) cpu_pinned: bool,
    pub(super) cause: Reason,
    pub(super) paused_before: Option<RecoveryPause>,
    /// What the prompt cache is sized from.
    pub(super) cache_room: Budget,
}

impl<'a> Fixed<'a> {
    pub(super) fn boot(self, attempt: &'a Attempt) -> Boot<'a> {
        Boot {
            model: self.model,
            backend: self.backend,
            served: &attempt.served,
            drafting: &attempt.drafting,
            cpu_pinned: self.cpu_pinned,
            squeezed: attempt.squeezed,
            cause: self.cause,
            paused_before: self.paused_before,
        }
    }
}

/// One plan a load starts the server with.
pub(super) struct Attempt {
    /// What the settings and the machine give the model.
    pub(super) launch: ModelLaunch,
    /// What the server is started with: `launch`, its pool cut when `squeezed`.
    pub(super) served: ModelLaunch,
    pub(super) squeezed: bool,
    /// Its pool is balanced ([`ServedPool::balanced`]).
    pub(super) balanced: bool,
    pub(super) drafting: Drafting,
    /// Where it goes and what it holds there: the memory its plan leaves free is not held.
    pub(super) placement: Placement,
}

impl Attempt {
    pub(super) fn new(
        model: &LocalModel,
        launch: ModelLaunch,
        drafting: Drafting,
        mut placement: Placement,
        pool: ServedPool,
        reserve_bytes: u64,
    ) -> Self {
        let (served, squeezed) = squeezed_launch(model, &launch, pool);
        // The planner counts the reserve with the overhead, which is in RAM without a GPU layer.
        let side = if placement.gpu_layers == 0 {
            &mut placement.ram_bytes
        } else {
            &mut placement.vram_bytes
        };
        *side = side.saturating_sub(reserve_bytes);
        placement.required_bytes = placement.required_bytes.saturating_sub(reserve_bytes);
        Attempt {
            launch,
            served,
            squeezed,
            balanced: pool.balanced,
            drafting,
            placement,
        }
    }
}

/// Whether the server of `error` ran out of GPU memory: what its log gives as the cause says, else
/// the whole message.
pub(super) fn out_of_memory(error: &LaunchError) -> bool {
    const SIGNATURES: [&str; 5] = [
        "out of memory",
        "unable to allocate",
        "failed to allocate",
        "outofdevicememory",
        "out_of_device_memory",
    ];
    // llama.cpp names the buffer. These are system memory, pinned for the GPU or not: a smaller
    // GPU plan needs more of it, not less.
    const IN_RAM: [&str; 3] = ["cpu", "_host", "pinned"];
    let said = error.exit_cause.as_deref().unwrap_or(&error.message);
    said.lines().any(|line| {
        let line = line.to_ascii_lowercase();
        let names = |words: &[&str]| words.iter().any(|word| line.contains(word));
        names(&SIGNATURES) && !names(&IN_RAM)
    })
}

impl Supervisor {
    /// Whether a start of `boot` that ran out of GPU memory is planned smaller: only what the
    /// planner places on a GPU of its own, and never a tuning trial, whose failure is its result.
    pub(super) fn may_plan_smaller(&self, boot: &Boot<'_>) -> bool {
        let id = &boot.model.id;
        !boot.cpu_pinned
            && boot.backend.slot_aware()
            && !self.budget().unified
            && self.cpu_slots(id).is_none()
            && !self.in_tuning_trial(id)
    }

    /// `tokens` as the pool `id` is started with.
    pub(super) fn served_pool(&self, id: &str, tokens: u32) -> ServedPool {
        ServedPool {
            tokens,
            balanced: self.balance(id).is_some(),
        }
    }

    /// Whether a start of the load `boot` belongs to paused the model. The user's test of a paused
    /// model starts with that pause, which only its success lifts; one brought on now ends the
    /// load.
    pub(super) fn paused_by(&self, boot: &Boot<'_>) -> bool {
        lock(&self.state).pause_of(&boot.model.id) != boot.paused_before
    }

    /// The GPU memory `id`'s plans leave free since a load of it ran out.
    pub(in crate::supervisor) fn reserve_bytes(&self, id: &str) -> u64 {
        lock(&self.vram_reserve)
            .get(id)
            .map_or(0, |reserve| reserve.bytes)
    }

    /// Before a load of `id` is planned: forgets the memory to leave free once it was needed long
    /// ago, or the GPU has got as much more. Never while the model is loaded, whose plan it is.
    pub(in crate::supervisor) fn drop_spent_reserve(&self, id: &str) {
        let budget = self.budget().vram_bytes;
        lock(&self.vram_reserve).retain(|model, reserve| model != id || !reserve.spent(budget));
    }

    /// Starts the server, and when it runs out of GPU memory plans the model again with some left
    /// free: experts go to RAM, or the pool is cut, or layers leave the GPU, as for any load on a
    /// smaller card. What the plan that worked left free is kept for the next loads; when none
    /// works, nothing is. Returns the attempt the outcome is of.
    pub(super) async fn boot_within_memory(
        &self,
        fixed: Fixed<'_>,
        mut attempt: Attempt,
    ) -> (Attempt, Result<Booted, BootFailure>) {
        let id = &fixed.model.id;
        let before = lock(&self.vram_reserve).get(id).copied();
        let mut step = FIRST_RESERVE;
        let mut plans_left = SMALLER_PLANS;
        let mut seconds = 0.0;
        loop {
            let boot = fixed.boot(&attempt);
            let mut failure = match self
                .boot_server(&boot, &attempt.launch, attempt.placement, fixed.cache_room)
                .await
            {
                Ok(booted) => return (attempt, Ok(booted)),
                Err(failure) => failure,
            };
            seconds += failure.seconds;
            failure.seconds = seconds;
            let smaller = if plans_left > 0
                && out_of_memory(&failure.error)
                && !failed_device(&boot, &failure.error)
                && !self.paused_by(&boot)
                && self.may_plan_smaller(&boot)
            {
                self.plan_smaller(fixed.model, &attempt.placement, step)
            } else {
                None
            };
            let Some(next) = smaller else {
                let mut reserves = lock(&self.vram_reserve);
                match before {
                    Some(reserve) => reserves.insert(id.clone(), reserve),
                    None => reserves.remove(id),
                };
                drop(reserves);
                return (attempt, Err(failure));
            };
            tracing::warn!(model = %id, error = %failure.error, left_free_mib = self.reserve_bytes(id) / MIB, cpu_moe_layers = next.placement.cpu_moe_layers, pool_tokens = next.served.pool_tokens, "the model server ran out of GPU memory; it starts with a smaller plan");
            attempt = next;
            step = step.saturating_mul(2);
            plans_left -= 1;
        }
    }

    /// The plan for `model` with `more` GPU memory left free than now, up to [`MOST_RESERVE`],
    /// beside the models loaded; `None` when it does not fit or takes no less of the GPU than
    /// `was`, as when that much is left free already.
    fn plan_smaller(&self, model: &LocalModel, was: &Placement, more: u64) -> Option<Attempt> {
        let bytes = self
            .reserve_bytes(&model.id)
            .saturating_add(more)
            .min(MOST_RESERVE);
        let reserve = Reserve {
            bytes,
            since: tokio::time::Instant::now(),
            budget: self.budget().vram_bytes,
        };
        lock(&self.vram_reserve).insert(model.id.clone(), reserve);
        let launch = self.launch(&model.id);
        let drafting = self.drafting(model, &launch, launch.pool_tokens);
        let (placement, pool) = self.estimate_in(model, false)?;
        let pool = self.served_pool(&model.id, pool);
        let attempt = Attempt::new(model, launch, drafting, placement, pool, bytes);
        (attempt.placement.vram_bytes < was.vram_bytes).then_some(attempt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gpu_memory_running_out_is_told_from_the_cause() {
        let cause = |cause: &str| {
            out_of_memory(&LaunchError::exited(
                "it exited. unable to allocate CUDA0 buffer".into(),
                cause.into(),
            ))
        };
        for gpu in [
            "error loading model: unable to allocate CUDA0 buffer",
            "llama_kv_cache: failed to allocate buffer for kv cache",
            "cudaMalloc failed: out of memory",
            "vk::Device::allocateMemory: ErrorOutOfDeviceMemory",
        ] {
            assert!(cause(gpu), "{gpu}");
        }
        for other in [
            "error loading model: unable to allocate CPU buffer",
            "error loading model: unable to allocate CUDA_Host buffer",
            "failed to allocate 512 MiB of pinned memory",
            "check_tensor_dims: tensor 'x' not found",
        ] {
            // Whatever the rest of the message says.
            assert!(!cause(other), "{other}");
        }
        // Without a cause the message is all there is.
        assert!(out_of_memory(&LaunchError::from("CUDA0: out of memory")));
    }
}
