//! Starting a server whose plan turns out not to fit the GPU: planned again with memory left
//! free, and the memory that worked remembered.

use super::*;

/// The GPU memory left free by the first smaller plan after a start ran out of memory; each next
/// one leaves twice as much more.
const FIRST_RESERVE: u64 = 1024 * MIB;
/// How many smaller plans one load tries.
const SMALLER_PLANS: u32 = 2;

/// What stays the same over the attempts of one load.
#[derive(Clone, Copy)]
pub(super) struct Fixed<'a> {
    pub(super) model: &'a LocalModel,
    pub(super) backend: &'a Arc<dyn RuntimeBackend>,
    pub(super) cpu_pinned: bool,
    pub(super) cause: Reason,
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
    pub(super) drafting: Drafting,
    pub(super) placement: Placement,
}

impl Attempt {
    pub(super) fn new(
        model: &LocalModel,
        launch: ModelLaunch,
        drafting: Drafting,
        placement: Placement,
        served_pool: u32,
    ) -> Self {
        let (served, squeezed) = squeezed_launch(model, &launch, served_pool);
        Attempt {
            launch,
            served,
            squeezed,
            drafting,
            placement,
        }
    }
}

/// Whether the server of `error` ran out of GPU memory.
pub(super) fn out_of_memory(error: &LaunchError) -> bool {
    const SIGNATURES: [&str; 5] = [
        "out of memory",
        "unable to allocate",
        "failed to allocate",
        "outofdevicememory",
        "out_of_device_memory",
    ];
    let names = |text: &str| {
        text.lines().any(|line| {
            let line = line.to_ascii_lowercase();
            // llama.cpp names the buffer: a smaller GPU plan needs more of the CPU's, not less.
            !line.contains("cpu") && SIGNATURES.iter().any(|signature| line.contains(signature))
        })
    };
    error.exit_cause.as_deref().is_some_and(names) || names(&error.message)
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
                && self.recovery_problem(id).is_none()
                && self.may_plan_smaller(&boot)
            {
                self.plan_smaller(fixed.model, &attempt.placement, step)
            } else {
                None
            };
            let Some(next) = smaller else {
                let mut reserves = lock(&self.vram_reserve);
                match before {
                    Some(bytes) => reserves.insert(id.clone(), bytes),
                    None => reserves.remove(id),
                };
                drop(reserves);
                return (attempt, Err(failure));
            };
            tracing::warn!(model = %id, error = %failure.error, left_free_mib = step / MIB, cpu_moe_layers = next.placement.cpu_moe_layers, pool_tokens = next.served.pool_tokens, "the model server ran out of GPU memory; it starts with a smaller plan");
            attempt = next;
            step = step.saturating_mul(2);
            plans_left -= 1;
        }
    }

    /// The plan for `model` with `more` GPU memory left free than now, beside the models loaded;
    /// `None` when it does not fit or takes no less of the GPU than `was`.
    fn plan_smaller(&self, model: &LocalModel, was: &Placement, more: u64) -> Option<Attempt> {
        let (old, new) = {
            let mut reserves = lock(&self.vram_reserve);
            let reserve = reserves.entry(model.id.clone()).or_default();
            let old = *reserve;
            *reserve = old.saturating_add(more);
            (old, *reserve)
        };
        let launch = self.launch(&model.id);
        let drafting = self.drafting(model, &launch, launch.pool_tokens);
        let (placement, pool) = self.estimate_in(model, false)?;
        // Placements count the reserve as used.
        let takes = |placement: &Placement, reserve| placement.vram_bytes.saturating_sub(reserve);
        (takes(&placement, new) < takes(was, old))
            .then(|| Attempt::new(model, launch, drafting, placement, pool))
    }
}
