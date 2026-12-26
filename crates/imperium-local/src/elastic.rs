//! Elastic KV pools: when a model's pool shrinks back and when a squeezed one grows again.
//!
//! A pool grows at once, when a call needs room (see [`crate::context`]). Left alone it would
//! only shrink when the model is unloaded, so a burst of agents leaves a large pool reserved
//! for a model one agent uses. [`PoolGovernor`] decides the two moves calls do not make:
//!
//! - **Shrink** after the pool's fill stayed low for [`PoolRules::shrink_after`] while nothing
//!   used the model, and no sooner than [`PoolRules::min_dwell`] after the pool last changed
//!   (a load, a growth, a shrink). A shrink at most halves the pool, to the least that holds the
//!   fill at [`TARGET_FILL`], never below the starting pool. Hysteresis: it starts below
//!   [`SHRINK_BELOW`] (a quarter) and halving doubles that to about half, well under
//!   [`GROW_ABOVE`], so a pool at the boundary does not shrink and grow in turn. No shrink
//!   within [`PoolRules::unload_margin`] of the model's idle unload: it would restart a model
//!   about to go anyway.
//! - **Grow** a pool that was cut to fit beside other models once those leave: when the room
//!   now is larger than the pool, there is demand for it (fill at or above [`GROW_ABOVE`], or a
//!   call queued), and the pool has been as it is for [`PoolRules::grow_dwell`].
//!
//! A mixture-of-experts model under the `balanced` policy follows its own rule ([`BalancedPool`]):
//! its pool is sized by what its live conversations need, not by its fill, and moves between
//! turns only, at most once in [`IDLE_MOVE_EVERY`].
//!
//! The governor is pure: it is given the time ([`Clock`]) and what was measured
//! ([`PoolSample`]), and answers with the moves to make ([`Resize`]). The residency controller
//! reads the samples and carries the moves out; fill comes from the tokens the server's own
//! `/slots` says its slots hold ([`crate::supervisor::Server::kv_tokens`], read on the loopback
//! port only), or the tokens the running calls reserved when that is more or cannot be read.
//! A shrink or growth restarts the model and loads it again at once with the new pool.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::context::GROW_ALIGN;
use crate::supervisor::LoadedStatus;

mod demand;

pub(crate) use self::demand::BalancedDemand;

/// A pool whose fill stays below this (a quarter) is a candidate to shrink.
pub const SHRINK_BELOW: f64 = 0.25;
/// The fill a shrunken pool aims for: the least pool that keeps the fill at or below this.
pub const TARGET_FILL: f64 = 0.5;
/// A squeezed pool grows again when its fill is at or above this (or a call waits).
pub const GROW_ABOVE: f64 = 0.75;
/// How long the fill must stay low before a pool shrinks.
pub const SHRINK_AFTER: Duration = Duration::from_secs(5 * 60);
/// The least time a pool keeps its size after a load or a resize before it shrinks.
pub const MIN_DWELL: Duration = Duration::from_secs(10 * 60);
/// The least time a squeezed pool waits, after it was loaded, before it grows again.
pub const GROW_DWELL: Duration = Duration::from_secs(60);
/// A pool does not shrink when its model is due to idle-unload within this long.
pub const UNLOAD_MARGIN: Duration = Duration::from_secs(3 * 60);
/// How long the pool a model needed is remembered after it is shrunk or unloaded: the next call
/// that loads it within this long starts it at that size.
pub const REMEMBER_POOL_FOR: Duration = Duration::from_secs(60 * 60);
/// How long a balanced model is idle before its pool grows ahead of the call that would need it.
pub const EARLY_GROWTH_AFTER: Duration = Duration::from_secs(2 * 60);
/// The least time between two moves of one balanced model's pool while it is idle.
pub const IDLE_MOVE_EVERY: Duration = Duration::from_secs(30 * 60);
/// How long a restart's reason is told to the calls waiting for the model to come back.
const RESTART_NOTE_FOR: Duration = Duration::from_secs(5 * 60);

/// Why a model is being restarted, while it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// Its KV pool grows.
    Growing,
    /// It moves (more of) its layers to the GPU.
    Promoting,
    /// Its KV pool shrinks to put more experts on the GPU (a balanced model).
    Shrinking,
}

/// What is kept about models across their restarts and unloads: the pool each recently needed,
/// when it was last loaded, and why it is restarting.
#[derive(Debug)]
pub struct PoolMemory {
    /// How long a pool is remembered ([`REMEMBER_POOL_FOR`]).
    pub(crate) remember_for: Duration,
    /// No restart to the GPU within this long of a load ([`GROW_DWELL`]).
    pub(crate) promote_dwell: Duration,
    pools: HashMap<String, (u32, tokio::time::Instant)>,
    /// The largest call of each model lately: what a pool must hold for its agents to go on.
    calls: HashMap<String, (u32, tokio::time::Instant)>,
    loads: HashMap<String, tokio::time::Instant>,
    restarts: HashMap<String, (Restart, tokio::time::Instant)>,
    /// What the calls of balanced models need, and what became of their pools.
    pub(crate) balanced: BalancedDemand,
}

impl Default for PoolMemory {
    fn default() -> Self {
        PoolMemory {
            remember_for: REMEMBER_POOL_FOR,
            promote_dwell: GROW_DWELL,
            pools: HashMap::new(),
            calls: HashMap::new(),
            loads: HashMap::new(),
            restarts: HashMap::new(),
            balanced: BalancedDemand::default(),
        }
    }
}

impl PoolMemory {
    /// `model` gives up a pool of `tokens`. A larger one still remembered stays, with its age,
    /// so a pool that shrinks in steps is remembered at its largest and reloading what is
    /// remembered does not by itself keep it for ever ([`PoolMemory::needed`] does).
    pub(crate) fn remember(&mut self, model: &str, tokens: u32) {
        if self.remembered(model).is_none_or(|kept| tokens > kept) {
            self.pools
                .insert(model.to_string(), (tokens, tokio::time::Instant::now()));
        }
    }

    /// A call of `model` needs `tokens`. More than half the remembered pool needs that pool
    /// (pools grow by doubling), so its age starts over; a smaller call leaves it to expire.
    pub(crate) fn needed(&mut self, model: &str, tokens: u32) {
        if let Some(kept) = self.remembered(model).filter(|&kept| tokens > kept / 2) {
            self.pools
                .insert(model.to_string(), (kept, tokio::time::Instant::now()));
        }
    }

    /// [`PoolMemory::needed`] for a call that takes `tokens` itself (its prompt and its reply).
    pub(crate) fn called(&mut self, model: &str, tokens: u32) {
        self.needed(model, tokens);
        if self.largest_call(model).is_none_or(|most| tokens >= most) {
            self.calls
                .insert(model.to_string(), (tokens, tokio::time::Instant::now()));
        }
    }

    /// The most tokens a call of `model` took lately (as long as pools are remembered).
    pub(crate) fn largest_call(&self, model: &str) -> Option<u32> {
        self.calls
            .get(model)
            .filter(|(_, at)| at.elapsed() < self.remember_for)
            .map(|&(tokens, _)| tokens)
    }

    /// The pool `model` needed, unless that was longer ago than it is remembered for.
    pub(crate) fn remembered(&self, model: &str) -> Option<u32> {
        self.pools
            .get(model)
            .filter(|(_, at)| at.elapsed() < self.remember_for)
            .map(|&(tokens, _)| tokens)
    }

    pub(crate) fn restarting(&mut self, model: &str, why: Restart) {
        self.restarts
            .insert(model.to_string(), (why, tokio::time::Instant::now()));
    }

    pub(crate) fn restart_of(&self, model: &str) -> Option<Restart> {
        self.restarts
            .get(model)
            .filter(|(_, at)| at.elapsed() < RESTART_NOTE_FOR)
            .map(|&(why, _)| why)
    }

    /// A load of `model` ended; `ok` when its server runs.
    pub(crate) fn load_ended(&mut self, model: &str, ok: bool) {
        self.restarts.remove(model);
        if ok {
            self.loads
                .insert(model.to_string(), tokio::time::Instant::now());
        }
    }

    /// Whether `model` was loaded so lately that it is not restarted to move it to the GPU.
    pub(crate) fn just_loaded(&self, model: &str) -> bool {
        self.loads
            .get(model)
            .is_some_and(|at| at.elapsed() < self.promote_dwell)
    }
}

/// What time it is, as the time since an arbitrary start; a fake one makes timing testable.
pub trait Clock: Send + Sync + fmt::Debug {
    fn now(&self) -> Duration;
}

/// The wall clock.
#[derive(Debug)]
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        SystemClock {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }
}

/// A clock that moves only when told to.
#[derive(Debug, Default)]
pub struct ManualClock {
    millis: AtomicU64,
}

impl ManualClock {
    pub fn advance(&self, by: Duration) {
        let by = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.millis.fetch_add(by, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        Duration::from_millis(self.millis.load(Ordering::SeqCst))
    }
}

/// The thresholds the governor decides with; the defaults are the constants above.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolRules {
    pub shrink_below: f64,
    pub grow_above: f64,
    pub shrink_after: Duration,
    pub min_dwell: Duration,
    pub grow_dwell: Duration,
    pub unload_margin: Duration,
}

impl Default for PoolRules {
    fn default() -> Self {
        PoolRules {
            shrink_below: SHRINK_BELOW,
            grow_above: GROW_ABOVE,
            shrink_after: SHRINK_AFTER,
            min_dwell: MIN_DWELL,
            grow_dwell: GROW_DWELL,
            unload_margin: UNLOAD_MARGIN,
        }
    }
}

/// One loaded model's pool as measured now.
#[derive(Debug, Clone, PartialEq)]
pub struct PoolSample {
    pub model: String,
    /// Tokens of the pool the server runs with.
    pub pool_tokens: u32,
    /// The pool it starts with: a shrink never goes below it.
    pub floor: u32,
    /// How full the pool is (0 to 1): the tokens the server's slots hold, or the tokens
    /// reserved by running calls, whichever is more.
    pub fill: f64,
    /// No call runs on it, none is queued, and no agent is mid-turn on it (between its calls).
    pub idle: bool,
    /// Calls waiting for a slot or for tokens.
    pub queued: u32,
    /// How long until it idle-unloads (`idle_unload_s` after its last call); `None` while it is
    /// in use.
    pub unload_in: Option<Duration>,
    /// Started with a pool cut to fit beside other models.
    pub squeezed: bool,
    /// For a squeezed pool: the pool it would get if loaded now, beside the models loaded now.
    pub room: Option<u32>,
    /// For a model under the `balanced` policy: where its pool may go while it is idle.
    pub balanced: Option<BalancedPool>,
}

/// Where the pool of a balanced model may go while it is idle, worked out from what its live
/// conversations need ([`crate::moe_fit`]) and the memory free now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BalancedPool {
    /// The larger pool, when a live conversation has nearly filled the one it has.
    pub grow_to: Option<u32>,
    /// The smaller pool, when it puts enough more experts on the GPU to be worth a restart.
    pub shrink_to: Option<u32>,
    /// How long ago its pool last moved while idle, across reloads.
    pub moved_ago: Option<Duration>,
}

impl PoolSample {
    /// The sample of `status`, from the tokens the server's slots hold (`cached_tokens`, when
    /// they could be read), the starting pool `floor`, and for a squeezed pool the `room` there
    /// is now. `None` for a model whose pool is not elastic (fixed, a runtime that sizes its own
    /// cache) or that is already restarting or has crashed.
    pub fn of(
        status: &LoadedStatus,
        floor: u32,
        cached_tokens: Option<u64>,
        room: Option<u32>,
    ) -> Option<PoolSample> {
        if !status.pool_elastic || status.stale || status.crashed || status.pool_tokens == 0 {
            return None;
        }
        let pool = f64::from(status.pool_tokens);
        // Precision loss is irrelevant: a count of tokens far below 2^52.
        let cached = cached_tokens.map_or(0.0, |tokens| tokens as f64) / pool;
        let reserved = f64::from(status.pool_reserved_tokens) / pool;
        let fill = cached.max(reserved).clamp(0.0, 1.0);
        Some(PoolSample {
            model: status.model_id.clone(),
            pool_tokens: status.pool_tokens,
            floor,
            fill,
            idle: status.slots_in_use == 0 && status.queued == 0 && !status.claimed,
            queued: status.queued,
            unload_in: status.unload_in,
            squeezed: status.squeezed,
            room: room.filter(|_| status.squeezed),
            balanced: None,
        })
    }
}

/// Which way a pool moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeKind {
    Shrink,
    Grow,
}

/// A move the governor asks for: restart `model` with a pool of `tokens`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resize {
    pub model: String,
    pub tokens: u32,
    pub kind: ResizeKind,
}

/// What the governor remembers about one model.
#[derive(Debug, Clone, Copy)]
struct Track {
    /// The pool it was last seen with; another one means a load or a resize happened.
    pool_tokens: u32,
    /// When the pool took this size (or the model was first seen).
    since: Duration,
    /// Since when the fill has been low without a break.
    low_since: Option<Duration>,
    /// The governor resized it at `since`, and the pool has not changed since: a resize that
    /// did not take (the model came back with the same pool) is not tried again for
    /// [`PoolRules::min_dwell`].
    resized: bool,
}

/// Decides when pools shrink and grow back; see the module documentation.
#[derive(Debug, Default)]
pub struct PoolGovernor {
    rules: PoolRules,
    tracks: HashMap<String, Track>,
}

impl PoolGovernor {
    pub fn new(rules: PoolRules) -> Self {
        PoolGovernor {
            rules,
            tracks: HashMap::new(),
        }
    }

    /// The moves to make now, given `samples` of the models loaded at `now`. A model that is
    /// not in `samples` is forgotten, so it starts afresh when it is loaded again.
    pub fn step(&mut self, now: Duration, samples: &[PoolSample]) -> Vec<Resize> {
        self.tracks
            .retain(|model, _| samples.iter().any(|sample| &sample.model == model));
        let rules = self.rules;
        let mut moves = Vec::new();
        for sample in samples {
            let track = self.tracks.entry(sample.model.clone()).or_insert(Track {
                pool_tokens: sample.pool_tokens,
                since: now,
                low_since: None,
                resized: false,
            });
            if track.pool_tokens != sample.pool_tokens {
                *track = Track {
                    pool_tokens: sample.pool_tokens,
                    since: now,
                    low_since: None,
                    resized: false,
                };
            }
            let held = now.saturating_sub(track.since);
            if let Some(balanced) = &sample.balanced {
                moves.extend(balanced_move(rules, track, sample, balanced, now));
                continue;
            }
            let grow_dwell = if track.resized {
                rules.min_dwell
            } else {
                rules.grow_dwell
            };
            if sample.squeezed {
                track.low_since = None;
                if let Some(room) = sample.room
                    && room >= sample.pool_tokens.saturating_add(GROW_ALIGN)
                    && (sample.fill >= rules.grow_above || sample.queued > 0)
                    && held >= grow_dwell
                {
                    moves.push(Resize {
                        model: sample.model.clone(),
                        tokens: room,
                        kind: ResizeKind::Grow,
                    });
                    track.since = now;
                    track.resized = true;
                }
                continue;
            }
            let low = sample.idle
                && sample.fill < rules.shrink_below
                && sample.pool_tokens > sample.floor;
            if !low {
                track.low_since = None;
                continue;
            }
            let low_since = *track.low_since.get_or_insert(now);
            if now.saturating_sub(low_since) < rules.shrink_after || held < rules.min_dwell {
                continue;
            }
            // About to idle-unload: a restart now would only delay that (`idle_unload_s` of 0
            // unloads at once, so its pools never shrink).
            if sample
                .unload_in
                .is_some_and(|left| left < rules.unload_margin)
            {
                continue;
            }
            if let Some(tokens) = shrink_target(sample.pool_tokens, sample.fill, sample.floor) {
                moves.push(Resize {
                    model: sample.model.clone(),
                    tokens,
                    kind: ResizeKind::Shrink,
                });
                track.low_since = None;
                track.since = now;
                track.resized = true;
            }
        }
        moves
    }
}

/// The move of a balanced model's pool, if one is due: only while the model has been idle for a
/// while and is not about to unload, and at most one in [`IDLE_MOVE_EVERY`].
fn balanced_move(
    rules: PoolRules,
    track: &mut Track,
    sample: &PoolSample,
    balanced: &BalancedPool,
    now: Duration,
) -> Option<Resize> {
    if !sample.idle {
        track.low_since = None;
        return None;
    }
    let idle_for = now.saturating_sub(*track.low_since.get_or_insert(now));
    let unloads_soon = sample
        .unload_in
        .is_some_and(|left| left < rules.unload_margin);
    if unloads_soon || balanced.moved_ago.is_some_and(|ago| ago < IDLE_MOVE_EVERY) {
        return None;
    }
    let settled = now.saturating_sub(track.since) >= rules.min_dwell;
    let (tokens, kind) = match (balanced.grow_to, balanced.shrink_to) {
        (Some(tokens), _) if idle_for >= EARLY_GROWTH_AFTER => (tokens, ResizeKind::Grow),
        (None, Some(tokens)) if idle_for >= rules.shrink_after && settled => {
            (tokens, ResizeKind::Shrink)
        }
        _ => return None,
    };
    track.low_since = None;
    track.since = now;
    track.resized = true;
    Some(Resize {
        model: sample.model.clone(),
        tokens,
        kind,
    })
}

/// The pool a shrink restarts with: the least that holds the fill at [`TARGET_FILL`], at most
/// a halving, rounded up to [`GROW_ALIGN`], never below `floor`; `None` when that is no
/// smaller than `pool`.
pub fn shrink_target(pool: u32, fill: f64, floor: u32) -> Option<u32> {
    let used = (f64::from(pool) * fill.clamp(0.0, 1.0)).ceil();
    // Saturating float to integer conversion.
    let wanted = (used / TARGET_FILL).min(f64::from(u32::MAX)) as u32;
    let target = wanted
        .max(pool / 2)
        .max(floor)
        .div_ceil(GROW_ALIGN)
        .saturating_mul(GROW_ALIGN);
    (target < pool).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn sample(pool: u32, fill: f64) -> PoolSample {
        PoolSample {
            model: "m".into(),
            pool_tokens: pool,
            floor: 16_384,
            fill,
            idle: true,
            queued: 0,
            unload_in: None,
            squeezed: false,
            room: None,
            balanced: None,
        }
    }

    /// Steps `governor` once at the clock's time.
    fn look(
        governor: &mut PoolGovernor,
        clock: &ManualClock,
        samples: &[PoolSample],
    ) -> Vec<Resize> {
        governor.step(clock.now(), samples)
    }

    fn shrink_to(tokens: u32) -> Vec<Resize> {
        vec![Resize {
            model: "m".into(),
            tokens,
            kind: ResizeKind::Shrink,
        }]
    }

    #[test]
    fn a_pool_shrinks_only_after_the_fill_stayed_low_for_the_whole_wait_and_the_dwell() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let low = [sample(32_768, 0.1)];
        // First seen at 0: low from the start, but neither the wait nor the dwell is up.
        assert!(look(&mut governor, &clock, &low).is_empty());
        clock.advance(secs(300));
        assert!(
            look(&mut governor, &clock, &low).is_empty(),
            "the dwell is not up"
        );
        clock.advance(secs(299));
        assert!(
            look(&mut governor, &clock, &low).is_empty(),
            "one second short"
        );
        clock.advance(secs(1));
        assert_eq!(look(&mut governor, &clock, &low), shrink_to(16_384));
        // The move is made once: the pool is the same until the model restarts.
        assert!(look(&mut governor, &clock, &low).is_empty());
    }

    #[test]
    fn a_dip_that_does_not_last_shrinks_nothing() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let low = [sample(32_768, 0.1)];
        let busy = [sample(32_768, 0.4)];
        assert!(look(&mut governor, &clock, &low).is_empty());
        clock.advance(secs(250));
        assert!(look(&mut governor, &clock, &low).is_empty());
        // The fill comes back up: the wait starts over.
        clock.advance(secs(250));
        assert!(look(&mut governor, &clock, &busy).is_empty());
        clock.advance(secs(200));
        assert!(look(&mut governor, &clock, &low).is_empty());
        clock.advance(secs(200));
        assert!(
            look(&mut governor, &clock, &low).is_empty(),
            "only 200 s low"
        );
        clock.advance(secs(100));
        assert_eq!(look(&mut governor, &clock, &low), shrink_to(16_384));
    }

    #[test]
    fn a_pool_at_the_boundary_does_not_thrash() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        // A fill that crosses the threshold every minute for two hours: never low for long.
        for minute in 0..120 {
            let fill = if minute % 2 == 0 { 0.24 } else { 0.26 };
            assert!(
                look(&mut governor, &clock, &[sample(32_768, fill)]).is_empty(),
                "minute {minute}"
            );
            clock.advance(secs(60));
        }
        // Exactly at the threshold is not low.
        for minute in 0..120 {
            assert!(
                look(&mut governor, &clock, &[sample(32_768, SHRINK_BELOW)]).is_empty(),
                "minute {minute}"
            );
            clock.advance(secs(60));
        }
    }

    #[test]
    fn shrinking_converges_in_halvings_and_never_grows_back() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let used = 6_500.0;
        let mut pool = 65_536u32;
        let mut seen = Vec::new();
        for minute in 0..180 {
            let fill = used / f64::from(pool);
            let mut s = sample(pool, fill);
            s.floor = 8_192;
            for resize in look(&mut governor, &clock, &[s]) {
                assert_eq!(resize.kind, ResizeKind::Shrink);
                assert!(resize.tokens < pool);
                pool = resize.tokens;
                seen.push((minute, pool));
            }
            clock.advance(secs(60));
        }
        // 65536 -> 32768 -> 16384: the fill there is 0.4, above the shrink threshold.
        assert_eq!(
            seen.iter().map(|(_, pool)| *pool).collect::<Vec<_>>(),
            [32_768, 16_384]
        );
        // The second shrink waited out the dwell after the first.
        assert!(seen[1].0 - seen[0].0 >= 10, "{seen:?}");
    }

    #[test]
    fn a_pool_that_just_changed_keeps_its_size_for_the_dwell() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        assert!(look(&mut governor, &clock, &[sample(16_384 * 2, 0.5)]).is_empty());
        clock.advance(secs(1_000));
        // A call grew the pool to 64k at t = 1000: low from then on.
        let grown = [sample(65_536, 0.05)];
        assert!(look(&mut governor, &clock, &grown).is_empty());
        clock.advance(secs(500));
        assert!(
            look(&mut governor, &clock, &grown).is_empty(),
            "wait met, dwell not"
        );
        clock.advance(secs(100));
        assert_eq!(look(&mut governor, &clock, &grown), shrink_to(32_768));
    }

    #[test]
    fn a_pool_in_use_or_at_its_floor_is_not_shrunk() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let mut busy = sample(32_768, 0.05);
        busy.idle = false;
        let floor = PoolSample {
            model: "n".into(),
            ..sample(16_384, 0.05)
        };
        for _ in 0..30 {
            assert!(look(&mut governor, &clock, &[busy.clone(), floor.clone()]).is_empty());
            clock.advance(secs(60));
        }
        // Idle at last: the wait starts now, not earlier.
        let idle = sample(32_768, 0.05);
        assert!(look(&mut governor, &clock, std::slice::from_ref(&idle)).is_empty());
        clock.advance(secs(299));
        assert!(look(&mut governor, &clock, std::slice::from_ref(&idle)).is_empty());
        clock.advance(secs(1));
        assert_eq!(look(&mut governor, &clock, &[idle]), shrink_to(16_384));
    }

    #[test]
    fn a_pool_about_to_idle_unload_is_not_shrunk() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let due = |left: u64| PoolSample {
            unload_in: Some(secs(left)),
            ..sample(32_768, 0.1)
        };
        // Low and idle long enough, but the idle unload is under three minutes away.
        assert!(look(&mut governor, &clock, &[due(900)]).is_empty());
        clock.advance(secs(600));
        assert!(look(&mut governor, &clock, &[due(179)]).is_empty());
        clock.advance(secs(60));
        assert!(look(&mut governor, &clock, &[due(0)]).is_empty());
        // At least the margin away: the shrink goes ahead.
        assert_eq!(look(&mut governor, &clock, &[due(180)]), shrink_to(16_384));
    }

    fn squeezed(pool: u32, room: u32, fill: f64) -> PoolSample {
        PoolSample {
            squeezed: true,
            room: Some(room),
            floor: pool,
            ..sample(pool, fill)
        }
    }

    #[test]
    fn a_squeezed_pool_grows_when_other_models_leave_and_it_has_work() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        // Beside other models: the room now is what it has.
        assert!(look(&mut governor, &clock, &[squeezed(8_192, 8_192, 0.9)]).is_empty());
        clock.advance(secs(600));
        assert!(look(&mut governor, &clock, &[squeezed(8_192, 8_192, 0.9)]).is_empty());
        // A model leaves: there is room for the pool it wanted.
        assert_eq!(
            look(&mut governor, &clock, &[squeezed(8_192, 16_384, 0.9)]),
            vec![Resize {
                model: "m".into(),
                tokens: 16_384,
                kind: ResizeKind::Grow,
            }]
        );
    }

    #[test]
    fn a_squeezed_pool_with_no_work_waits_and_a_new_one_waits_its_dwell() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        // Loaded just now, room already there and busy: still waits out the dwell.
        assert!(look(&mut governor, &clock, &[squeezed(8_192, 16_384, 0.9)]).is_empty());
        clock.advance(secs(59));
        assert!(look(&mut governor, &clock, &[squeezed(8_192, 16_384, 0.9)]).is_empty());
        // No demand (low fill, nothing queued): no restart for room nobody needs.
        clock.advance(secs(600));
        assert!(look(&mut governor, &clock, &[squeezed(8_192, 16_384, 0.2)]).is_empty());
        // A call waits for room: grow.
        let mut waiting = squeezed(8_192, 16_384, 0.2);
        waiting.queued = 1;
        assert_eq!(look(&mut governor, &clock, &[waiting]).len(), 1);
        // Less than a step more room is not worth a restart.
        let mut fresh = PoolGovernor::default();
        assert!(look(&mut fresh, &clock, &[squeezed(8_192, 8_192 + 512, 0.9)]).is_empty());
        clock.advance(secs(600));
        assert!(look(&mut fresh, &clock, &[squeezed(8_192, 8_192 + 512, 0.9)]).is_empty());
    }

    #[test]
    fn a_growth_that_did_not_take_is_not_tried_again_at_once() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let cut = [squeezed(8_192, 16_384, 0.9)];
        clock.advance(secs(120));
        assert!(
            look(&mut governor, &clock, &cut).is_empty(),
            "first seen now"
        );
        clock.advance(secs(60));
        assert_eq!(look(&mut governor, &clock, &cut).len(), 1);
        // The model came back with the same pool: wait out the dwell before another restart.
        clock.advance(secs(300));
        assert!(look(&mut governor, &clock, &cut).is_empty());
        clock.advance(secs(300));
        assert_eq!(look(&mut governor, &clock, &cut).len(), 1);
    }

    #[test]
    fn a_balanced_pool_moves_only_between_turns_and_seldom() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        // Nearly empty: a pool judged by its fill would shrink.
        let idle = |balanced| PoolSample {
            balanced: Some(balanced),
            ..sample(262_144, 0.01)
        };
        let grow = idle(BalancedPool {
            grow_to: Some(524_288),
            ..BalancedPool::default()
        });
        let shrink = idle(BalancedPool {
            shrink_to: Some(131_072),
            ..BalancedPool::default()
        });
        for _ in 0..60 {
            assert!(
                look(&mut governor, &clock, &[idle(BalancedPool::default())]).is_empty(),
                "the fill does not count"
            );
            clock.advance(secs(60));
        }
        // Used a moment ago: the wait starts now.
        let busy = PoolSample {
            idle: false,
            ..grow.clone()
        };
        assert!(look(&mut governor, &clock, &[busy]).is_empty());
        assert!(look(&mut governor, &clock, std::slice::from_ref(&grow)).is_empty());
        clock.advance(secs(119));
        assert!(look(&mut governor, &clock, std::slice::from_ref(&grow)).is_empty());
        clock.advance(secs(1));
        let moved = look(&mut governor, &clock, std::slice::from_ref(&grow));
        assert_eq!(moved[0].kind, ResizeKind::Grow);
        assert_eq!(moved[0].tokens, 524_288);

        // A shrink waits five minutes of disuse, ten with the same pool, and half an hour after
        // the last move; and is not worth it right before the idle unload.
        assert!(look(&mut governor, &clock, std::slice::from_ref(&shrink)).is_empty());
        clock.advance(secs(599));
        assert!(look(&mut governor, &clock, std::slice::from_ref(&shrink)).is_empty());
        clock.advance(secs(1));
        let recent = |ago, unload_in| PoolSample {
            unload_in,
            balanced: Some(BalancedPool {
                moved_ago: Some(ago),
                ..shrink.balanced.unwrap()
            }),
            ..shrink.clone()
        };
        let too_soon = recent(IDLE_MOVE_EVERY - secs(1), None);
        assert!(look(&mut governor, &clock, &[too_soon]).is_empty());
        let leaving = recent(IDLE_MOVE_EVERY, Some(secs(179)));
        assert!(look(&mut governor, &clock, &[leaving]).is_empty());
        assert_eq!(
            look(&mut governor, &clock, &[recent(IDLE_MOVE_EVERY, None)]),
            shrink_to(131_072)
        );
    }

    #[test]
    fn a_model_that_was_unloaded_starts_afresh_when_it_comes_back() {
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let low = [sample(32_768, 0.1)];
        assert!(look(&mut governor, &clock, &low).is_empty());
        clock.advance(secs(2_000));
        // Gone for a look (unloaded), then loaded again with the same pool.
        assert!(look(&mut governor, &clock, &[]).is_empty());
        assert!(
            look(&mut governor, &clock, &low).is_empty(),
            "the dwell starts over"
        );
        clock.advance(secs(600));
        assert_eq!(look(&mut governor, &clock, &low), shrink_to(16_384));
    }

    #[test]
    fn the_target_is_at_most_a_halving_aligned_and_never_below_the_floor() {
        assert_eq!(shrink_target(65_536, 0.1, 8_192), Some(32_768));
        assert_eq!(shrink_target(65_536, 0.1, 40_000), Some(40_960));
        assert_eq!(shrink_target(32_768, 0.1, 32_768), None);
        assert_eq!(shrink_target(16_384, 0.0, 16_384), None);
        // Not on the grid: rounded up onto it, and only when that is smaller.
        assert_eq!(shrink_target(100_000, 0.05, 8_192), Some(50_176));
        assert_eq!(shrink_target(8_192 + 100, 0.05, 8_192), Some(8_192));
    }

    fn status(pool: u32, reserved: u32) -> LoadedStatus {
        LoadedStatus {
            cpu_moe_layers: 0,
            model_id: "m".into(),
            runtime: "llamacpp".into(),
            base_url: String::new(),
            pid: None,
            slots: 4,
            slots_in_use: 0,
            queued: 0,
            gpu_layers: 32,
            all_layers_on_gpu: true,
            vram_bytes: 0,
            ram_bytes: 0,
            idle_for: None,
            unload_in: None,
            claimed: false,
            cpu_pinned: false,
            context: 8_192,
            pool_tokens: pool,
            pool_reserved_tokens: reserved,
            pool_elastic: true,
            squeezed: false,
            stale: false,
            draft: None,
            draft_notice: None,
            crashed: false,
        }
    }

    #[test]
    fn the_sample_takes_the_larger_of_the_cached_tokens_and_the_reservations() {
        let low = PoolSample::of(&status(32_768, 3_277), 16_384, Some(1_638), None).unwrap();
        assert!((low.fill - 0.1).abs() < 1e-3, "{}", low.fill);
        assert!(low.idle);
        let cached = PoolSample::of(&status(32_768, 0), 16_384, Some(19_661), None).unwrap();
        assert!((cached.fill - 0.6).abs() < 1e-3, "{}", cached.fill);
        // More than the pool (cells shared between slots counted twice) is a full pool.
        let over = PoolSample::of(&status(32_768, 0), 16_384, Some(40_000), None).unwrap();
        assert!((over.fill - 1.0).abs() < 1e-9);
        // No reading: the reservations alone.
        let blind = PoolSample::of(&status(32_768, 16_384), 16_384, None, None).unwrap();
        assert!((blind.fill - 0.5).abs() < 1e-9);
        // A call running or queued, or an agent mid-turn between its calls, is not idle.
        let busy: [fn(&mut LoadedStatus); 3] = [
            |s| s.slots_in_use = 1,
            |s| s.queued = 1,
            |s| s.claimed = true,
        ];
        for change in busy {
            let mut other = status(32_768, 0);
            change(&mut other);
            assert!(!PoolSample::of(&other, 16_384, None, None).unwrap().idle);
        }
        // Not elastic, restarting, or crashed: no sample.
        let changes: [fn(&mut LoadedStatus); 3] = [
            |s| s.pool_elastic = false,
            |s| s.stale = true,
            |s| s.crashed = true,
        ];
        for change in changes {
            let mut other = status(32_768, 0);
            change(&mut other);
            assert_eq!(PoolSample::of(&other, 16_384, None, None), None);
        }
        // The room counts only for a squeezed pool.
        assert_eq!(
            PoolSample::of(&status(8_192, 0), 8_192, None, Some(16_384))
                .unwrap()
                .room,
            None
        );
        let mut cut = status(8_192, 0);
        cut.squeezed = true;
        assert_eq!(
            PoolSample::of(&cut, 8_192, None, Some(16_384))
                .unwrap()
                .room,
            Some(16_384)
        );
    }
}
