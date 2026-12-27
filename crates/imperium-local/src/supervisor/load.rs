//! Planning and carrying out a load, including the swaps it needs.

pub(super) use self::failures::{FailedLoad, LoadFailure};
pub(super) use self::memory::Reserve;
use self::memory::{Attempt, Fixed};
use super::recovery::{RecoveryPause, uses_gpu};
use super::recovery_load::Publication;
use super::*;
use crate::residency::device_lost;

mod boot;
mod failures;
mod memory;

impl Supervisor {
    /// Decides, with loads held for this call, whether to load `model` now and what to swap
    /// out for it.
    pub(super) fn plan(
        &self,
        model: &LocalModel,
        holder: &str,
        priority: Priority,
        ticket: &Ticket<'_>,
        mode: AcquireMode,
    ) -> Result<Plan, String> {
        let launch = self.launch(&model.id);
        let drafting = self.drafting(model, &launch, launch.pool_tokens);
        let drafting = match drafting {
            Drafting::On(draft) if self.recovery_problem(&draft.model.id).is_some() => {
                Drafting::Skipped(speculative::skipped(
                    &draft.model.id,
                    "automatic loading is paused",
                ))
            }
            drafting => drafting,
        };
        let cpu = self.cpu_slots(&model.id).is_some();
        let footprint = drafted_footprint(
            model,
            &launch,
            drafting.draft(),
            cpu,
            self.memory_factor(&model.id, cpu),
        );
        let no_room = || {
            format!(
                "not enough memory for {} (needs {} MiB)",
                model.id,
                footprint.required_bytes() / MIB
            )
        };
        let backend = Arc::clone(self.backend(model.format).ok_or_else(no_room)?);
        let mut state = lock(&self.state);
        let manual_retry = state.authorize_boot(&model.id, mode)?;
        // Held until the victims have left the loaded set: a claim either counts, or arrives
        // after the model is gone (its holder then reloads it on its next call).
        let users = lock(&self.presence.users);
        if let Some(plan) = self.settled_plan(&state, model, priority, ticket, manual_retry) {
            return Ok(plan);
        }
        let call = PlanCall {
            model,
            holder,
            priority,
            ticket,
            no_room: &no_room,
        };
        let chosen = match self.choose(&call, &backend, &mut state, &users)? {
            Verdict::Done(plan) => return Ok(plan),
            Verdict::Load(chosen) => chosen,
        };
        let Chosen {
            evict,
            placement,
            why,
            cache_room,
            on_cpu,
        } = chosen;
        if mode == AcquireMode::NoSwap && !evict.is_empty() {
            return Err(format!("needs eviction of {}", evict.join(", ")));
        }
        // Out of the loaded set at once, so nobody takes a slot on them while they are saved.
        let victims: Vec<_> = evict
            .iter()
            .filter_map(|id| state.loaded.remove_entry(id))
            .collect();
        drop(users);
        for (id, _) in &victims {
            self.shrink(id);
        }
        if !victims.is_empty() {
            state.swaps.push_back(tokio::time::Instant::now());
        }
        Ok(Plan::Load(Box::new(Load {
            backend,
            placement,
            cache_room,
            victims,
            call: ticket.seq,
            priority,
            served_pool: self.placed_pool(model, &launch, drafting.draft(), &placement),
            launch,
            cpu_pinned: on_cpu,
            drafting,
            why,
        })))
    }

    /// The plan when the call has nothing to decide: the model is loaded already (it waits for
    /// a restart when stale), the call is not first in line, or the model's server keeps
    /// crashing and stays down a while.
    fn settled_plan(
        &self,
        state: &State,
        model: &LocalModel,
        priority: Priority,
        ticket: &Ticket<'_>,
        manual_retry: bool,
    ) -> Option<Plan> {
        if let Some(entry) = state.loaded.get(&model.id) {
            // Stale: it restarts once free, and this call waits for the new shape.
            return Some(if entry.stale {
                Plan::Wait { yielded: false }
            } else {
                Plan::Retry
            });
        }
        if state.behind_another_model(ticket.seq, &model.id, priority) {
            return Some(Plan::Retry);
        }
        if manual_retry {
            return None;
        }
        // A server that keeps crashing stays down a while before it is loaded again.
        let crash = state.crashes.get(&model.id)?;
        if crash.streak == 0 {
            return None;
        }
        let decider = Arc::clone(&*lock(&self.policy));
        (crash.at.elapsed() < decider.crash_backoff(&model.id, crash.streak))
            .then_some(Plan::Backoff)
    }

    /// Asks the residency policy where `call`'s model goes and what it evicts, or why it does
    /// not load now: waits for room, yields to the user, asks a side holder for its memory, or
    /// does not fit at all.
    fn choose(
        &self,
        call: &PlanCall<'_>,
        backend: &Arc<dyn RuntimeBackend>,
        state: &mut State,
        users: &HashMap<String, User>,
    ) -> Result<Verdict, String> {
        let PlanCall {
            model,
            holder,
            priority,
            ticket,
            no_room,
        } = *call;
        // A background call lets the user's calls load their models first, and does not
        // swap out a model the user used lately.
        let protect = (priority == Priority::Background).then(|| lock(&self.background).hold);
        if protect.is_some() && state.interactive_load_pending() {
            return Ok(Verdict::Done(Plan::Wait { yielded: true }));
        }
        let requester = Some(holder_session(holder));
        let (residents, protected) = self.residents(state, users, protect, requester);
        let policy = self.policy(state);
        let lane = self.cpu_lane(&model.id).is_some();
        let on_cpu = lane && runs_on_cpu(&residents, users, holder);
        let budget = self.budget();
        let decider = Arc::clone(&*lock(&self.policy));
        let kept = self.kept_pool(state, model, &residents);
        let place = self.placer_keeping(model, Arc::clone(backend), on_cpu, kept);
        // A pool kept for a waiting call takes layers off the GPU only when nothing can give way.
        let settles = |decision: &Decision| {
            matches!(decision, Decision::Load { placement, .. }
                if kept == 0 || placement.all_layers_on_gpu)
        };
        let ask = LoadAsk {
            model: &model.id,
            holder,
            priority,
            place: &place,
            budget,
            residents: &residents,
            waited: ticket.since.elapsed(),
            limits: policy,
        };
        let decision = decider.decide(&ask);
        // A model that does not fit only because of what is held beside the models (the local
        // whisper) neither waits for room nor swaps another model out: the holder is asked to
        // give the memory back, and the call plans again once it has.
        if !settles(&decision) {
            let yielders = self.side_yielders_for(&*decider, &ask, settles);
            if !yielders.is_empty() {
                for yielder in yielders {
                    yielder.yield_now();
                }
                return Ok(Verdict::Done(Plan::Wait { yielded: false }));
            }
        }
        let (evict, placement, why) = match decision {
            Decision::TooBig => return Err(no_room()),
            Decision::SwapsOff => {
                return Err(format!(
                    "{}: it does not fit beside the loaded models, and swapping is off \
                     (runtime.llamacpp.max_swaps_per_min = 0)",
                    no_room()
                ));
            }
            Decision::Wait => {
                // The wait is giving way to the user only if the model the user used lately is
                // what holds this load up; any other wait keeps the `max_wait_s` cap.
                let yielded = protected && {
                    let (unprotected, _) = self.residents(state, users, None, requester);
                    let unprotected = LoadAsk {
                        residents: &unprotected,
                        ..ask
                    };
                    !matches!(decider.decide(&unprotected), Decision::Wait)
                };
                return Ok(Verdict::Done(Plan::Wait { yielded }));
            }
            Decision::Load {
                evict,
                placement,
                why,
            } => (evict, placement, why),
        };
        // The critic taking the GPU from the agents it reviews says so.
        let why = if lane && !on_cpu && !evict.is_empty() {
            Reason::Critic
        } else {
            why
        };
        let cache_room = arbiter::cache_room(budget, &residents, &evict, &placement);
        Ok(Verdict::Load(Chosen {
            evict,
            placement,
            why,
            cache_room,
            on_cpu,
        }))
    }

    /// Swaps out the plan's victims, loads `model`, and gives `holder` its first slot.
    pub(super) async fn swap_in(
        &self,
        model: &LocalModel,
        holder: &str,
        request: &LocalRequest,
        load: Load,
        swapping: OwnedMutexGuard<()>,
        mode: AcquireMode,
    ) -> Result<LocalLease, FailedLoad> {
        let cause = mode.reason();
        let Load {
            backend,
            placement,
            cache_room,
            victims,
            call,
            priority,
            launch,
            cpu_pinned,
            served_pool,
            drafting,
            why,
        } = load;
        let replaced = !victims.is_empty();
        let swapping = self
            .swap_out_detached(victims, why, Some(&model.id), swapping)
            .await?;
        let paused_before = {
            let mut state = lock(&self.state);
            state.begin_boot(&model.id, mode)?;
            state.pause_of(&model.id)
        };
        let wait = self.restart_wait(&model.id).unwrap_or(LocalWait::Loading);
        lock(&self.waits).insert(holder.to_string(), wait);
        let reserve_bytes = if cpu_pinned {
            0
        } else {
            self.reserve_bytes(&model.id)
        };
        let attempt = Attempt::new(
            model,
            launch,
            drafting,
            placement,
            self.served_pool(&model.id, served_pool),
            reserve_bytes,
        );
        let fixed = Fixed {
            model,
            backend: &backend,
            cpu_pinned,
            cause,
            paused_before,
            cache_room,
        };
        let (attempt, booted) = self.boot_within_memory(fixed, attempt).await;
        let boot = fixed.boot(&attempt);
        let booted = match booted {
            Ok(booted) => booted,
            Err(failure) => return Err(self.fail_load(swapping, &boot, failure)),
        };
        let served = &attempt.served;
        let mut launch = attempt.launch.clone();
        lock(&self.load_failures).remove(&model.id);
        let key = self
            .slot_files
            .as_ref()
            .filter(|_| backend.slot_aware())
            .map(|_| slot_files::model_key(model, &launch));
        let pool = SlotPool::new(
            booted.server.base_url().to_string(),
            served,
            backend.slot_aware(),
            backend.requires_max_tokens(),
            Arc::clone(&self.changed),
            (!cpu_pinned).then(|| self.device_failure(&model.id)),
        );
        if attempt.balanced {
            pool.turns.switch_on();
        }
        let restorable = key.map_or(0, |key| self.reserve_saved_slots(&pool, key));
        let lease = first_lease(&pool, request, holder, priority)?;
        // Settings changed while it loaded: it serves this call, then restarts once free.
        let now = self.launch(&model.id);
        let stale = launch.restarts_for(&now);
        launch.max_output_tokens = now.max_output_tokens;
        pool.max_output_tokens
            .store(now.max_output_tokens, Ordering::SeqCst);
        let server = Arc::clone(&booted.server);
        let seconds = booted.seconds;
        let bytes = booted.placement.vram_bytes + booted.placement.ram_bytes;
        let moved = self.load_move(&boot, &launch, &booted);
        let mut loaded = loaded_entry(&boot, holder, booted, pool, key, launch, stale);
        self.note_balanced_load(&model.id, &mut loaded, request, seconds);
        let publication = Publication {
            id: &model.id,
            call,
            loaded,
            seconds,
        };
        let swapping = match self.publish_when_ready(publication, mode, swapping).await {
            Ok(swapping) => swapping,
            Err(problem) => {
                return Err(self.cancel_unpublished(&model.id, moved, problem).into());
            }
        };
        lock(&self.memory).load_ended(&model.id, true);
        self.record(moved);
        drop(swapping);
        self.changed.notify_waiters();
        if replaced || restorable > 0 {
            self.emit(SwapEvent {
                direction: SwapDirection::In,
                model_id: model.id.clone(),
                seconds,
                bytes,
                slots: restorable,
                reason: if replaced { "swap" } else { "restore" },
            });
        }
        let restore = Restore {
            server,
            key,
            intact: false,
        };
        Ok(self.restore(&model.id, holder, lease, restore, cause).await)
    }

    fn cancel_unpublished(&self, model: &str, moved: Move, problem: String) -> String {
        lock(&self.memory).load_ended(model, false);
        self.record(Move::failed(moved.action, Reason::Crashed, problem.clone()));
        self.changed.notify_waiters();
        problem
    }
}

/// Whether a CPU-lane model (the critic) stays on the CPU beside the agents generating on the
/// GPU. When the agent it reviews waits on it, nothing generates and no other session is
/// working, it gets the GPU too: the models in the way give way like any (their agents' slots
/// saved, restored when they resume).
fn runs_on_cpu(residents: &[Resident], users: &HashMap<String, User>, holder: &str) -> bool {
    residents.iter().any(|r| r.generating) || !critic_may_have_gpu(users, holder_session(holder))
}

/// The call a plan is made for.
#[derive(Clone, Copy)]
struct PlanCall<'a> {
    model: &'a LocalModel,
    holder: &'a str,
    priority: Priority,
    ticket: &'a Ticket<'a>,
    /// The error for a model that does not fit.
    no_room: &'a dyn Fn() -> String,
}

/// How the policy answered a call that needs a model not loaded.
enum Verdict {
    /// The call does not load now.
    Done(Plan),
    Load(Chosen),
}

/// A load the policy allowed: what it swaps out and where the model goes.
struct Chosen {
    evict: Vec<String>,
    placement: Placement,
    why: Reason,
    /// What the prompt cache is sized from.
    cache_room: Budget,
    /// The model runs on the CPU lane.
    on_cpu: bool,
}

/// What a load starts its server from.
#[derive(Clone, Copy)]
struct Boot<'a> {
    model: &'a LocalModel,
    backend: &'a Arc<dyn RuntimeBackend>,
    /// What the server is started with: `launch`, its pool cut when `squeezed`.
    served: &'a ModelLaunch,
    drafting: &'a Drafting,
    cpu_pinned: bool,
    squeezed: bool,
    cause: Reason,
    /// The pause the load began with ([`Supervisor::paused_by`]).
    paused_before: Option<RecoveryPause>,
}

impl Boot<'_> {
    fn load_action(&self) -> Action {
        Action::Load {
            model: self.model.id.clone(),
        }
    }
}

/// A server that started, with the placement and draft it ended up with.
struct Booted {
    server: Arc<dyn Server>,
    placement: Placement,
    cache_bytes: u64,
    draft_used: Option<String>,
    draft_notice: Option<String>,
    seconds: f64,
}

fn failed_device(boot: &Boot<'_>, error: &LaunchError) -> bool {
    !boot.cpu_pinned
        && (error.exit_cause.as_deref().is_some_and(device_lost) || device_lost(&error.message))
}

/// A server that did not start, and how long the attempts took.
struct BootFailure {
    error: LaunchError,
    seconds: f64,
}

/// The pool a server is started with.
#[derive(Clone, Copy)]
struct ServedPool {
    tokens: u32,
    /// It is balanced, so it can grow when a call needs more.
    balanced: bool,
}

/// A pool cut to keep the layers on the GPU beside the loaded models: one agent may use at most
/// all of it. Not so a balanced one, which grows later when what it was cut beside gives way; it
/// is the window only once it is found unable to ([`Loaded::window`]). `launch` stays what the
/// settings ask, so the model is not taken for stale. Returns what the server is started with and
/// whether the pool was cut.
fn squeezed_launch(
    model: &LocalModel,
    launch: &ModelLaunch,
    pool: ServedPool,
) -> (ModelLaunch, bool) {
    let served_pool = pool.tokens;
    let squeezed = served_pool < launch.pool_tokens;
    let served = ModelLaunch {
        pool_tokens: served_pool,
        context: if squeezed && !pool.balanced {
            launch.context.min(served_pool.max(1))
        } else {
            launch.context
        },
        ..launch.clone()
    };
    if squeezed {
        tracing::info!(model = %model.id, pool_tokens = served_pool, wanted = launch.pool_tokens, "the KV pool is cut to keep every layer on the GPU beside the loaded models");
    }
    (served, squeezed)
}

/// The loaded-set entry of a server that started for `holder`.
fn loaded_entry(
    boot: &Boot<'_>,
    holder: &str,
    booted: Booted,
    pool: Arc<SlotPool>,
    key: Option<u64>,
    launch: ModelLaunch,
    stale: bool,
) -> Loaded {
    Loaded {
        server: booted.server,
        runtime: boot.backend.id().to_string(),
        pool,
        placement: booted.placement,
        cache_bytes: booted.cache_bytes,
        cpu_pinned: boot.cpu_pinned,
        key,
        loaded_at: Instant::now(),
        batch: HashSet::from([holder.to_string()]),
        launch,
        stale,
        growing: false,
        growing_since: None,
        no_growth_until: None,
        squeezed: boot.squeezed,
        promoting: false,
        balanced: false,
        growth: None,
        cannot_grow: None,
        crashed: false,
        recovering: false,
        draft: booted.draft_used,
        draft_notice: booted.draft_notice,
    }
}

/// The detail line of a finished load.
fn load_detail(
    model: &LocalModel,
    placement: &Placement,
    // The pool it runs with, and the one its settings and the machine would have given it.
    (pool_tokens, wanted): (u32, u32),
    draft_used: &Option<String>,
    draft_notice: &Option<String>,
    restart: Option<Restart>,
    reserve_bytes: u64,
) -> String {
    let why = match restart {
        Some(Restart::Growing) => "restarted to grow its KV pool: ",
        Some(Restart::Promoting) => "restarted to move it to the GPU: ",
        Some(Restart::Shrinking) => {
            "restarted with a smaller KV pool, for more experts on the GPU: "
        }
        None => "",
    };
    // The agents' window is at most the pool, so a cut one is said, never silent.
    let cut = if pool_tokens < wanted {
        format!(" (cut from {wanted} to fit the memory free now)")
    } else {
        String::new()
    };
    let reserve = if reserve_bytes > 0 {
        format!(
            ", {} MiB of GPU memory left free since a load ran out of it",
            reserve_bytes / MIB
        )
    } else {
        String::new()
    };
    format!(
        "{why}{} of {} layers on the GPU, KV pool {} tokens{cut}{reserve}{}",
        placement.gpu_layers,
        model
            .info
            .block_count
            .map_or_else(|| "?".to_string(), |n| n.to_string()),
        pool_tokens,
        match (draft_used, draft_notice) {
            (Some(draft), _) => format!(", draft model {draft}"),
            (None, Some(notice)) => format!(". {notice}"),
            (None, None) => String::new(),
        }
    )
}

/// The first slot (and tokens) of a new server, leased to `holder`.
fn first_lease(
    pool: &Arc<SlotPool>,
    request: &LocalRequest,
    holder: &str,
    priority: Priority,
) -> Result<LocalLease, String> {
    let reservation = pool.reservation(request);
    let tokens = match &pool.tokens {
        Some(tokens) => Some(
            Arc::clone(tokens)
                .try_acquire_many_owned(reservation.tokens)
                .map_err(|_| "a new server has no free tokens".to_string())?,
        ),
        None => None,
    };
    let slot = Arc::clone(&pool.permits)
        .try_acquire_owned()
        .map_err(|_| "a new server has no free slot".to_string())?;
    let granted = Granted {
        slot,
        tokens,
        max_tokens: reservation.max_tokens,
    };
    let (lease, _) = pool.lease(granted, holder, priority)?;
    Ok(lease)
}
