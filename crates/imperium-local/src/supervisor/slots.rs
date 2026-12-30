//! The slot table and the KV pool a loaded model's slots draw from.

use super::*;

/// Which slots of a server are free, and who used each last.
#[derive(Debug)]
pub(super) struct SlotTable {
    /// Free slots, the one free the longest first.
    free: VecDeque<u32>,
    /// Who held each slot last; its cached prompt is that holder's until someone else takes it.
    last_holder: Vec<Option<String>>,
    /// Slots kept for a holder whose prompt is saved on disk, not in the slot yet.
    reserved: Vec<bool>,
}

impl SlotTable {
    pub(super) fn new(slots: u32) -> Self {
        SlotTable {
            free: (0..slots).collect(),
            last_holder: vec![None; slots as usize],
            reserved: vec![false; slots as usize],
        }
    }

    /// The free slot `holder` used last, if nobody has used it since; otherwise the one that
    /// has been free the longest, so the prompts most recently used survive the longest, and
    /// one kept for another holder's saved prompt only when no other is free.
    pub(super) fn take(&mut self, holder: &str) -> Option<(u32, bool)> {
        let own = self
            .free
            .iter()
            .position(|&slot| self.last_holder[slot as usize].as_deref() == Some(holder));
        let unreserved = || {
            self.free
                .iter()
                .position(|&slot| !self.reserved[slot as usize])
        };
        let slot = self.free.remove(own.or_else(unreserved).unwrap_or(0))?;
        // Its cells are the holder's own when it used the slot last and nothing replaced them
        // since (a reserved slot waits for a restore, an erased one holds nobody's prompt).
        let intact = self.last_holder[slot as usize].as_deref() == Some(holder)
            && !self.reserved[slot as usize];
        self.reserved[slot as usize] = false;
        Some((slot, intact))
    }

    /// Takes the free slot holding `holder`'s prompt, if one does, to suspend it.
    pub(super) fn take_own(&mut self, holder: &str) -> Option<u32> {
        let at = self.free.iter().position(|&slot| {
            !self.reserved[slot as usize]
                && self.last_holder[slot as usize].as_deref() == Some(holder)
        })?;
        self.free.remove(at)
    }

    /// Returns a slot taken by [`SlotTable::take_own`]: when its cells were freed it holds
    /// nobody's prompt and is the first one handed out; otherwise it is `holder`'s as before.
    pub(super) fn give_back_suspended(&mut self, slot: u32, holder: &str, freed: bool) {
        if freed {
            self.last_holder[slot as usize] = None;
            self.free.push_front(slot);
        } else {
            self.give_back(slot, holder);
        }
    }

    pub(super) fn give_back(&mut self, slot: u32, holder: &str) {
        self.last_holder[slot as usize] = Some(holder.to_string());
        self.free.push_back(slot);
    }

    /// Keeps `slot` for `holder`, whose prompt from it was saved before the model was last
    /// swapped out, unless the slot is already someone's.
    pub(super) fn reserve(&mut self, slot: u32, holder: &str) -> bool {
        let Some(last) = self.last_holder.get_mut(slot as usize) else {
            return false;
        };
        if last.is_some() {
            return false;
        }
        *last = Some(holder.to_string());
        self.reserved[slot as usize] = true;
        true
    }

    /// Slots holding a holder's prompt, to save before the model is swapped out.
    pub(super) fn occupied(&self) -> Vec<(u32, String)> {
        (0..)
            .zip(&self.last_holder)
            .filter(|&(slot, _)| !self.reserved[slot as usize])
            .filter_map(|(slot, holder)| Some((slot, holder.clone()?)))
            .collect()
    }
}

/// The slots of one running server, shared by its leases and waiters.
pub(super) struct SlotPool {
    pub(super) base_url: String,
    pub(super) device_failure: Option<DeviceFailure>,
    pub(super) slots: u32,
    /// Tokens one session may use.
    pub(super) context: u32,
    /// Tokens of KV cache the slots share.
    pub(super) pool_tokens: u32,
    /// Most tokens a reply may generate before it is retried uncapped; 0 = no cap. Only
    /// reservations use it, so a settings change applies without a restart.
    pub(super) max_output_tokens: AtomicU32,
    /// One permit per token of the pool, taken whole or not at all: a waiting call never holds
    /// part of its tokens. Only for runtimes that address slots (llama.cpp): vLLM manages its
    /// own paged KV cache.
    pub(super) tokens: Option<Arc<Semaphore>>,
    /// One permit per free slot; the semaphore queues waiters first-come, first-served.
    pub(super) permits: Arc<Semaphore>,
    pub(super) table: Mutex<SlotTable>,
    /// Calls waiting for a permit.
    pub(super) waiting: AtomicU32,
    /// Of those, the user's own (background calls wait outside the queue, behind them).
    pub(super) waiting_interactive: AtomicU32,
    /// Slots held by the user's own calls.
    pub(super) held_interactive: AtomicU32,
    /// When a slot held by one of the user's calls was last taken or released.
    pub(super) last_interactive: Mutex<Option<Instant>>,
    /// Whether leases carry a slot index the runtime accepts in requests.
    pins_slots: bool,
    /// Whether every lease carries a `max_tokens`, because the server would otherwise generate
    /// to the end of its context ([`RuntimeBackend::requires_max_tokens`]).
    always_caps: bool,
    /// On tokio's clock, so a test that pauses it decides how long a model has been idle,
    /// not how loaded the machine is.
    pub(super) last_used: Mutex<tokio::time::Instant>,
    /// The supervisor's change signal, raised when a slot is released.
    pub(super) changed: Arc<Notify>,
    /// Whose turn it is for tokens; switched on for a balanced pool.
    pub(super) turns: Turns,
}

impl SlotPool {
    pub(super) fn new(
        base_url: String,
        launch: &ModelLaunch,
        pins_slots: bool,
        always_caps: bool,
        changed: Arc<Notify>,
        device_failure: Option<DeviceFailure>,
    ) -> Arc<Self> {
        let slots = launch.slots;
        Arc::new(SlotPool {
            base_url,
            device_failure,
            slots,
            context: launch.context,
            pool_tokens: launch.pool_tokens,
            max_output_tokens: AtomicU32::new(launch.max_output_tokens),
            tokens: pins_slots.then(|| Arc::new(Semaphore::new(launch.pool_tokens as usize))),
            permits: Arc::new(Semaphore::new(slots as usize)),
            table: Mutex::new(SlotTable::new(slots)),
            waiting: AtomicU32::new(0),
            waiting_interactive: AtomicU32::new(0),
            held_interactive: AtomicU32::new(0),
            last_interactive: Mutex::new(None),
            pins_slots,
            always_caps,
            last_used: Mutex::new(tokio::time::Instant::now()),
            changed,
            turns: Turns::default(),
        })
    }

    /// Wake queued calls when this server has been paused and will be stopped.
    pub(super) fn close_admission(&self) {
        self.permits.close();
        if let Some(tokens) = &self.tokens {
            tokens.close();
        }
    }

    pub(super) fn in_use(&self) -> u32 {
        self.slots - u32::try_from(self.permits.available_permits()).unwrap_or(self.slots)
    }

    /// Tokens reserved by calls running now.
    pub(super) fn reserved_tokens(&self) -> u32 {
        self.tokens.as_ref().map_or(0, |tokens| {
            self.pool_tokens
                .saturating_sub(u32::try_from(tokens.available_permits()).unwrap_or(u32::MAX))
        })
    }

    /// What a call of `request` reserves from the pool, and the `max_tokens` it must send.
    ///
    /// A balanced pool is smaller than the context, so a call that says only how much it is
    /// expected to read reserves that, not the whole pool.
    pub(super) fn reservation(&self, request: &LocalRequest) -> Reservation {
        let expected = request.expected_prompt.filter(|_| self.turns.is_on());
        let request = &LocalRequest {
            prompt_tokens: request.prompt_tokens.or(expected),
            ..*request
        };
        let whole = self.context.min(self.pool_tokens).max(1);
        let max_output_tokens = match self.max_output_tokens.load(Ordering::SeqCst) {
            // No cap: there is nothing to add to.
            0 => 0,
            cap => cap.saturating_add(request.extra_reply),
        };
        let reservation = self.pool_reservation(request, whole, max_output_tokens);
        if !self.always_caps || reservation.max_tokens.is_some() {
            return reservation;
        }
        // The server would generate to the end of its context: the cap is the output budget, or
        // what is left of the context after the prompt when the reply is uncapped.
        let room = whole
            .saturating_sub(request.prompt_tokens.unwrap_or(0))
            .max(1);
        let cap = if !request.uncapped && max_output_tokens > 0 {
            max_output_tokens.min(room)
        } else {
            room
        };
        Reservation {
            max_tokens: Some(cap),
            ..reservation
        }
    }

    /// [`SlotPool::reservation`] as the token pool sizes it.
    fn pool_reservation(
        &self,
        request: &LocalRequest,
        whole: u32,
        max_output_tokens: u32,
    ) -> Reservation {
        match request.prompt_tokens {
            Some(prompt) if !request.uncapped && max_output_tokens > 0 => {
                let reserve = prompt.saturating_add(max_output_tokens).min(whole);
                // A prompt that already fills the context leaves no room to cap: the server's
                // own over-context error is the answer.
                let max_tokens = (prompt < whole && reserve > prompt).then(|| reserve - prompt);
                Reservation {
                    tokens: reserve,
                    max_tokens,
                }
            }
            _ => Reservation {
                tokens: whole,
                max_tokens: None,
            },
        }
    }

    /// Wraps a granted slot (and tokens) in a lease on the slot `holder` should get.
    pub(super) fn lease(
        self: &Arc<Self>,
        granted: Granted,
        holder: &str,
        priority: Priority,
    ) -> Result<(LocalLease, bool), String> {
        let Granted {
            slot: permit,
            tokens,
            max_tokens,
        } = granted;
        let (index, intact) = lock(&self.table)
            .take(holder)
            .ok_or("a slot permit was granted with no free slot")?;
        let interactive = priority == Priority::Interactive;
        if interactive {
            self.held_interactive.fetch_add(1, Ordering::SeqCst);
            *lock(&self.last_interactive) = Some(Instant::now());
        }
        let mut lease = LocalLease::new(
            self.base_url.clone(),
            self.pins_slots.then_some(index),
            max_tokens.filter(|_| tokens.is_some() || self.always_caps),
            Slot {
                pool: Arc::clone(self),
                index,
                holder: holder.to_string(),
                interactive,
                _permit: permit,
                _tokens: tokens,
            },
        );
        lease.failure_reporter = self
            .device_failure
            .as_ref()
            .map(|failure| Arc::clone(&failure.reporter));
        Ok((lease, intact))
    }

    /// Whether one of the user's own calls held a slot within `within`, or holds one now.
    pub(super) fn used_interactively(&self, within: Duration) -> bool {
        self.held_interactive.load(Ordering::SeqCst) > 0
            || lock(&self.last_interactive).is_some_and(|at| at.elapsed() < within)
    }
}

/// A held slot; releasing it frees the slot for the next caller and records when the model
/// was last used.
struct Slot {
    pool: Arc<SlotPool>,
    index: u32,
    holder: String,
    /// Held by one of the user's own calls.
    interactive: bool,
    /// Released after `drop` has put the slot back, so a waiter that wakes finds it free.
    _permit: OwnedSemaphorePermit,
    /// The call's reservation from the model's token pool, released with the slot.
    _tokens: Option<OwnedSemaphorePermit>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock(&self.pool.table).give_back(self.index, &self.holder);
        *lock(&self.pool.last_used) = tokio::time::Instant::now();
        if self.interactive {
            *lock(&self.pool.last_interactive) = Some(Instant::now());
            self.pool.held_interactive.fetch_sub(1, Ordering::SeqCst);
        }
        self.pool.changed.notify_waiters();
    }
}
