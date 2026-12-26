//! Who the remote TLS listener lets in, and when: a pure state machine with no sockets, driven by
//! an injected clock (a [`Duration`] since the listener started) and a seeded random source, so
//! its tests are deterministic. The listener feeds it events (a connection arrived, passed or
//! failed the token check, closed; time passed) and carries out the [`Action`]s it returns.
//!
//! The bounds (docs/02-architecture.md#remote-tls-listener), none of which refuses a newcomer
//! outright:
//!
//! - **Rate queue.** At most [`AdmissionParams::rate_per_addr`] handshakes start a second per
//!   address and [`AdmissionParams::rate_total`] overall. A connection over the rate waits in a
//!   queue of at most [`AdmissionParams::queue_cap`] entries, each for at most
//!   [`AdmissionParams::queue_wait`]; when the queue is full its oldest entry is dropped for the
//!   newcomer.
//! - **Pre-auth pool.** At most [`AdmissionParams::preauth_cap`] connections that have not yet
//!   passed the token check, each closed after [`AdmissionParams::preauth_timeout`]. When it is
//!   full a newcomer evicts a **random** one (so an attacker cannot time its connections to
//!   always be the youngest).
//! - **Tarpit.** A connection whose token failed leaves the pre-auth pool at once. Past
//!   [`AdmissionParams::free_failures`] failures a minute from its address its 401 is delayed
//!   (double the last delay, from [`AdmissionParams::first_delay`] up to
//!   [`AdmissionParams::max_delay`]), and it waits in a pool of at most
//!   [`AdmissionParams::tarpit_cap`]; when that is full the oldest is closed unanswered.
//! - **Reserved slots.** [`AdmissionParams::connection_cap`] connections in all, of which
//!   [`AdmissionParams::reserved_authenticated`] only authenticated ones can hold: the pre-auth
//!   pool and the tarpit together never exceed the rest.
//!
//! A correct token is never delayed: the failure counters are only looked at for a failure.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::time::Duration;

/// A connection, numbered by the listener in the order it was accepted.
pub type Id = u64;

/// The window the handshake rates are counted over.
const RATE_WINDOW: Duration = Duration::from_secs(1);

/// The bounds of [the module](self). [`AdmissionParams::default`] holds the documented values,
/// and [`AdmissionParams::owner_survival`] the guarantee they give.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdmissionParams {
    /// Handshakes started a second from one address.
    pub rate_per_addr: u32,
    /// Handshakes started a second from every address together.
    pub rate_total: u32,
    /// Connections waiting for the rate to allow their handshake.
    pub queue_cap: usize,
    /// How long one waits there before it is closed.
    pub queue_wait: Duration,
    /// Connections that have not passed the token check.
    pub preauth_cap: usize,
    /// How long one has to finish TLS and send its upgrade request.
    pub preauth_timeout: Duration,
    /// Connections waiting out a delayed 401.
    pub tarpit_cap: usize,
    /// Connections in all.
    pub connection_cap: usize,
    /// Of `connection_cap`, the slots only authenticated connections hold.
    pub reserved_authenticated: usize,
    /// Failures a minute from one address answered without delay.
    pub free_failures: usize,
    /// The window failures are counted over.
    pub failure_window: Duration,
    /// The delay of the first delayed 401; each further one doubles it.
    pub first_delay: Duration,
    /// The longest delay.
    pub max_delay: Duration,
    /// How long the owner's TLS handshake and upgrade take, which the guarantee of
    /// [`AdmissionParams::owner_survival`] assumes.
    pub owner_window: Duration,
}

impl Default for AdmissionParams {
    fn default() -> Self {
        AdmissionParams {
            rate_per_addr: 16,
            rate_total: 64,
            queue_cap: 64,
            queue_wait: Duration::from_secs(2),
            preauth_cap: 32,
            preauth_timeout: Duration::from_secs(10),
            tarpit_cap: 16,
            connection_cap: 64,
            reserved_authenticated: 16,
            free_failures: 5,
            failure_window: Duration::from_secs(60),
            first_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
            owner_window: Duration::from_millis(100),
        }
    }
}

impl AdmissionParams {
    /// The chance that one attempt by the owner, from an address flooded with `flood_rate` new
    /// connections a second, gets in: it passes the rate queue with probability about
    /// `rate_per_addr / flood_rate`, then survives random eviction from a full pre-auth pool
    /// while `k` newcomers enter during its `owner_window` (`k = ceil(rate_per_addr *
    /// owner_window)`), each evicting it with probability `1 / preauth_cap`.
    pub fn owner_survival(&self, flood_rate: f64) -> f64 {
        let passes = (f64::from(self.rate_per_addr) / flood_rate).min(1.0);
        let entrants = (f64::from(self.rate_per_addr) * self.owner_window.as_secs_f64()).ceil();
        #[allow(clippy::cast_precision_loss)]
        let survives = (1.0 - 1.0 / self.preauth_cap as f64).powf(entrants);
        passes * survives
    }

    /// Whether the unauthenticated pools leave the reserved slots free.
    fn consistent(&self) -> bool {
        self.preauth_cap > 0
            && self.preauth_cap + self.tarpit_cap + self.reserved_authenticated
                <= self.connection_cap
    }
}

/// What the listener does to a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Start its TLS handshake: it holds a pre-auth slot.
    Admit(Id),
    /// Close it without a reply (dropped from the queue, evicted, timed out, or pushed out of
    /// the tarpit).
    Close(Id),
    /// Send its delayed 401 now.
    Reply(Id),
}

/// The listener's admission state; see [the module](self).
#[derive(Debug)]
pub struct Admission {
    params: AdmissionParams,
    rng: SplitMix64,
    /// Waiting for the rate, oldest first.
    queue: VecDeque<Waiting>,
    /// Handshaking, with when each was admitted.
    preauth: Vec<(Id, Duration)>,
    /// Waiting out a delayed 401, oldest first, with when it is due.
    tarpit: VecDeque<(Id, Duration)>,
    authenticated: HashSet<Id>,
    started_total: VecDeque<Duration>,
    started_by_addr: HashMap<IpAddr, VecDeque<Duration>>,
    failures: HashMap<IpAddr, Failures>,
    /// The listener is gone: see [`Admission::shut`].
    shut: bool,
}

#[derive(Debug, Clone, Copy)]
struct Waiting {
    id: Id,
    addr: IpAddr,
    since: Duration,
}

#[derive(Debug, Default)]
struct Failures {
    at: VecDeque<Duration>,
    last_delay: Duration,
}

impl Admission {
    /// An empty listener's state with `params`, choosing whom to evict with a random source
    /// seeded with `seed`.
    ///
    /// # Panics
    ///
    /// When the pre-auth pool and the tarpit together would take the reserved slots.
    pub fn new(params: AdmissionParams, seed: u64) -> Self {
        assert!(
            params.consistent(),
            "the unauthenticated pools must leave the reserved slots free"
        );
        Admission {
            params,
            rng: SplitMix64(seed),
            queue: VecDeque::new(),
            preauth: Vec::new(),
            tarpit: VecDeque::new(),
            authenticated: HashSet::new(),
            started_total: VecDeque::new(),
            started_by_addr: HashMap::new(),
            failures: HashMap::new(),
            shut: false,
        }
    }

    pub fn params(&self) -> &AdmissionParams {
        &self.params
    }

    /// Connections that have not passed the token check and hold a pre-auth slot.
    pub fn preauth_len(&self) -> usize {
        self.preauth.len()
    }

    /// Connections waiting out a delayed 401.
    pub fn tarpit_len(&self) -> usize {
        self.tarpit.len()
    }

    /// Connections waiting for the rate.
    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    /// Connections that passed the token check and are still open.
    pub fn authenticated_len(&self) -> usize {
        self.authenticated.len()
    }

    /// A connection `id` from `addr` was accepted at `now`: it waits in the queue, and is
    /// admitted at once when the rate and the pools allow.
    pub fn arrive(&mut self, now: Duration, id: Id, addr: IpAddr) -> Vec<Action> {
        if self.shut {
            return vec![Action::Close(id)];
        }
        let mut actions = Vec::new();
        self.expire_queue(now, &mut actions);
        if self.queue.len() >= self.params.queue_cap
            && let Some(oldest) = self.queue.pop_front()
        {
            actions.push(Action::Close(oldest.id));
        }
        self.queue.push_back(Waiting {
            id,
            addr,
            since: now,
        });
        self.admit_waiting(now, &mut actions);
        actions
    }

    /// `id` presented the right token: it leaves the pre-auth pool for an authenticated slot.
    /// `false` when it no longer holds a pre-auth slot (it was evicted or timed out, and is being
    /// closed).
    pub fn authenticated(&mut self, id: Id) -> bool {
        if self.remove_preauth(id) {
            self.authenticated.insert(id);
            true
        } else {
            false
        }
    }

    /// `id`, from `addr`, presented no token or a wrong one at `now`: it leaves the pre-auth
    /// pool at once. Returns how long its 401 is delayed (zero: answer now) and what else to do.
    /// A delayed one waits in the tarpit for [`Action::Reply`] (or [`Action::Close`]).
    pub fn failed(&mut self, now: Duration, id: Id, addr: IpAddr) -> (Duration, Vec<Action>) {
        let mut actions = Vec::new();
        if !self.remove_preauth(id) {
            // Evicted or timed out meanwhile: it is being closed.
            return (Duration::ZERO, actions);
        }
        let delay = self.record_failure(now, addr);
        if !delay.is_zero() {
            if self.tarpit.len() >= self.params.tarpit_cap
                && let Some((oldest, _)) = self.tarpit.pop_front()
            {
                actions.push(Action::Close(oldest));
            }
            self.tarpit.push_back((id, now + delay));
        }
        // A pre-auth slot came free.
        self.admit_waiting(now, &mut actions);
        (delay, actions)
    }

    /// `id` closed, wherever it was.
    pub fn closed(&mut self, now: Duration, id: Id) -> Vec<Action> {
        let mut actions = Vec::new();
        self.queue.retain(|waiting| waiting.id != id);
        self.remove_preauth(id);
        self.tarpit.retain(|(entry, _)| *entry != id);
        self.authenticated.remove(&id);
        self.admit_waiting(now, &mut actions);
        actions
    }

    /// The listener is gone: closes every connection that has not passed the token check, and each
    /// one that still [arrives](Admission::arrive). Authenticated ones stay.
    pub fn shut(&mut self) -> Vec<Action> {
        self.shut = true;
        let queued = self.queue.drain(..).map(|waiting| waiting.id);
        let preauth = self.preauth.drain(..).map(|(id, _)| id);
        let tarpit = self.tarpit.drain(..).map(|(id, _)| id);
        queued
            .chain(preauth)
            .chain(tarpit)
            .map(Action::Close)
            .collect()
    }

    /// Time passed to `now`: queue entries and handshakes past their time are closed, delayed
    /// 401s that are due are sent, and waiting connections the rate now allows are admitted.
    pub fn tick(&mut self, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        self.expire_queue(now, &mut actions);
        let timeout = self.params.preauth_timeout;
        self.preauth.retain(|(id, since)| {
            let keep = *since + timeout > now;
            if !keep {
                actions.push(Action::Close(*id));
            }
            keep
        });
        while let Some(&(id, due)) = self.tarpit.front()
            && due <= now
        {
            self.tarpit.pop_front();
            actions.push(Action::Reply(id));
        }
        // Delays differ, so a later entry may be due before the front one.
        self.tarpit.retain(|&(id, due)| {
            let keep = due > now;
            if !keep {
                actions.push(Action::Reply(id));
            }
            keep
        });
        let window = self.params.failure_window;
        self.failures.retain(|_, failures| {
            prune(&mut failures.at, now, window);
            !failures.at.is_empty()
        });
        self.admit_waiting(now, &mut actions);
        actions
    }

    /// The next time [`Admission::tick`] has something to do, when anything is pending.
    pub fn next_deadline(&self) -> Option<Duration> {
        let queue = self
            .queue
            .front()
            .map(|waiting| waiting.since + self.params.queue_wait);
        let preauth = self
            .preauth
            .iter()
            .map(|(_, since)| *since + self.params.preauth_timeout)
            .min();
        let tarpit = self.tarpit.iter().map(|(_, due)| *due).min();
        // A waiting connection may be admitted when its rate window moves on.
        let rate = if self.queue.is_empty() {
            None
        } else {
            self.started_total
                .front()
                .into_iter()
                .chain(self.started_by_addr.values().filter_map(VecDeque::front))
                .min()
                .map(|first| *first + RATE_WINDOW)
        };
        [queue, preauth, tarpit, rate].into_iter().flatten().min()
    }

    fn expire_queue(&mut self, now: Duration, actions: &mut Vec<Action>) {
        let wait = self.params.queue_wait;
        while let Some(front) = self.queue.front()
            && front.since + wait <= now
        {
            actions.push(Action::Close(front.id));
            self.queue.pop_front();
        }
    }

    /// Admits waiting connections, oldest first, while the rate and the pools allow; one whose
    /// address is over its rate does not hold up the others.
    fn admit_waiting(&mut self, now: Duration, actions: &mut Vec<Action>) {
        prune(&mut self.started_total, now, RATE_WINDOW);
        self.started_by_addr.retain(|_, started| {
            prune(started, now, RATE_WINDOW);
            !started.is_empty()
        });
        let mut index = 0;
        while index < self.queue.len() {
            if self.started_total.len() >= self.params.rate_total as usize {
                return;
            }
            let waiting = self.queue[index];
            let over_rate = self
                .started_by_addr
                .get(&waiting.addr)
                .is_some_and(|started| started.len() >= self.params.rate_per_addr as usize);
            if over_rate {
                index += 1;
                continue;
            }
            if !self.make_room(actions) {
                return;
            }
            self.queue.remove(index);
            self.preauth.push((waiting.id, now));
            self.started_total.push_back(now);
            self.started_by_addr
                .entry(waiting.addr)
                .or_default()
                .push_back(now);
            actions.push(Action::Admit(waiting.id));
        }
    }

    /// Frees a pre-auth slot when the pool or the listener is full, by evicting a random
    /// unauthenticated connection; `false` when nothing can be evicted (every slot is held by
    /// authenticated connections and the tarpit), so the newcomer keeps waiting.
    fn make_room(&mut self, actions: &mut Vec<Action>) -> bool {
        let total = self.preauth.len() + self.tarpit.len() + self.authenticated.len();
        if self.preauth.len() < self.params.preauth_cap && total < self.params.connection_cap {
            return true;
        }
        if self.preauth.is_empty() {
            return false;
        }
        let victim = self.rng.below(self.preauth.len());
        let (id, _) = self.preauth.swap_remove(victim);
        actions.push(Action::Close(id));
        true
    }

    fn remove_preauth(&mut self, id: Id) -> bool {
        match self.preauth.iter().position(|(entry, _)| *entry == id) {
            Some(index) => {
                self.preauth.swap_remove(index);
                true
            }
            None => false,
        }
    }

    /// Counts a failure from `addr` and returns the delay of its 401.
    fn record_failure(&mut self, now: Duration, addr: IpAddr) -> Duration {
        let params = self.params;
        let failures = self.failures.entry(addr).or_default();
        prune(&mut failures.at, now, params.failure_window);
        failures.at.push_back(now);
        if failures.at.len() <= params.free_failures {
            failures.last_delay = Duration::ZERO;
            return Duration::ZERO;
        }
        let delay = if failures.last_delay.is_zero() {
            params.first_delay
        } else {
            (failures.last_delay * 2).min(params.max_delay)
        };
        failures.last_delay = delay;
        delay
    }
}

/// Drops the times older than `window` before `now`.
fn prune(times: &mut VecDeque<Duration>, now: Duration, window: Duration) {
    while let Some(first) = times.front()
        && *first + window <= now
    {
        times.pop_front();
    }
}

/// A small seeded random source (SplitMix64): enough to pick an eviction victim an attacker
/// cannot predict when seeded from the OS, and reproducible in tests.
#[derive(Debug, Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `n` (which is not zero).
    fn below(&mut self, n: usize) -> usize {
        // The modulo bias is below 2^-50 for the pool sizes here.
        #[allow(clippy::cast_possible_truncation)]
        let pick = (self.next() % n as u64) as usize;
        pick
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const OWNER: IpAddr = IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1));

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn addr(n: u32) -> IpAddr {
        IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + n))
    }

    fn admitted(actions: &[Action]) -> Vec<Id> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::Admit(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    fn closed(actions: &[Action]) -> Vec<Id> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::Close(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// The D3 claim in closed form: with the documented parameters and a flood of 100 new
    /// connections a second from the owner's address, one attempt gets in with probability at
    /// least 0.15, so 30 attempts get in more than 99 % of the time. A change to any of the
    /// parameters that breaks the claim fails here.
    #[test]
    fn the_closed_form_survival_meets_the_documented_claim() {
        let params = AdmissionParams::default();
        assert_eq!(params.rate_per_addr, 16);
        assert_eq!(params.preauth_cap, 32);
        assert_eq!(params.owner_window, ms(100));
        let flood_rate = 100.0;
        let survival = params.owner_survival(flood_rate);
        assert!(survival >= 0.15, "per-attempt survival {survival}");
        assert!(1.0 - (1.0 - survival).powi(30) > 0.99);
        // The bound is tight enough to notice a worse parameter.
        let slower = AdmissionParams {
            rate_per_addr: 8,
            ..params
        };
        assert!(slower.owner_survival(flood_rate) < 0.15);
    }

    /// An attacker at the owner's address opens 100 connections a second and holds every one it
    /// gets, keeping the pre-auth pool full; the owner retries with back-off and is admitted, and
    /// finishes its handshake within `owner_window`, within 30 attempts on each of 10 seeds.
    #[test]
    fn the_owner_gets_in_under_a_flood_from_its_own_address() {
        for seed in 1..=10_u64 {
            let attempts = owner_attempts_under_flood(seed);
            assert!(attempts <= 30, "seed {seed}: {attempts} attempts");
        }
    }

    /// Runs the scripted stream at a 1 ms step; returns the attempts the owner needed.
    fn owner_attempts_under_flood(seed: u64) -> u32 {
        let params = AdmissionParams::default();
        let mut admission = Admission::new(params, seed);
        let mut script = SplitMix64(seed ^ 0xA5A5_A5A5);
        let mut next_id: Id = 0;
        let mut next_attack = Duration::ZERO;
        // The owner starts once the flood has filled the pool.
        let mut next_owner = Some(Duration::from_secs(3));
        let mut owner: Option<Id> = None;
        let mut owner_done_at: Option<Duration> = None;
        let mut attempts = 0;
        let mut backoff = ms(100);
        for step in 0..600_000 {
            let now = ms(step);
            let mut actions = admission.tick(now);
            // 100 a second on average: every 5 to 15 ms.
            while next_attack <= now {
                next_id += 1;
                actions.extend(admission.arrive(now, next_id, OWNER));
                next_attack += ms(5 + script.next() % 11);
            }
            if next_owner.is_some_and(|at| at <= now) {
                next_owner = None;
                attempts += 1;
                next_id += 1;
                owner = Some(next_id);
                actions.extend(admission.arrive(now, next_id, OWNER));
            }
            if let (Some(id), Some(done)) = (owner, owner_done_at)
                && done <= now
            {
                if admission.authenticated(id) {
                    return attempts;
                }
                owner_done_at = None;
            }
            let Some(id) = owner else { continue };
            for action in actions {
                match action {
                    Action::Admit(admitted) if admitted == id => {
                        owner_done_at = Some(now + params.owner_window);
                    }
                    Action::Close(dropped) if dropped == id => {
                        // Dropped or evicted: retry after a back-off, up to 1 s, with jitter.
                        owner = None;
                        owner_done_at = None;
                        next_owner = Some(now + backoff + ms(script.next() % 50));
                        backoff = (backoff * 2).min(Duration::from_secs(1));
                    }
                    _ => {}
                }
            }
            assert!(attempts <= 30, "seed {seed}: not in after 30 attempts");
        }
        panic!("seed {seed}: the run ended before the owner got in");
    }

    #[test]
    fn shutting_closes_everyone_but_the_authenticated_and_whoever_arrives_after() {
        let params = AdmissionParams {
            free_failures: 0,
            ..AdmissionParams::default()
        };
        let mut admission = Admission::new(params, 7);
        // The rate lets 16 in; the other two wait in the queue.
        for id in 1..=18 {
            admission.arrive(Duration::ZERO, id, OWNER);
        }
        assert!(admission.authenticated(1));
        let (delay, _) = admission.failed(Duration::ZERO, 2, OWNER);
        assert!(!delay.is_zero());
        assert_eq!(admission.queue_len(), 2);
        assert_eq!(admission.preauth_len(), 14);
        assert_eq!(admission.tarpit_len(), 1);

        let mut shut = closed(&admission.shut());
        shut.sort_unstable();
        assert_eq!(shut, (2..=18).collect::<Vec<_>>());
        assert_eq!(admission.authenticated_len(), 1);
        assert_eq!(admission.next_deadline(), None);
        // The accept loop may have taken one more connection just before it ended.
        assert_eq!(admission.arrive(ms(1), 19, OWNER), [Action::Close(19)]);
        assert!(!admission.authenticated(19));
    }

    #[test]
    fn a_33rd_unauthenticated_connection_evicts_one_rather_than_being_refused() {
        let mut admission = Admission::new(AdmissionParams::default(), 7);
        for id in 1..=32 {
            let actions = admission.arrive(Duration::ZERO, id, addr(id as u32));
            assert_eq!(actions, vec![Action::Admit(id)]);
        }
        assert_eq!(admission.preauth_len(), 32);
        let actions = admission.arrive(ms(1), 33, addr(33));
        assert_eq!(admitted(&actions), vec![33]);
        let evicted = closed(&actions);
        assert_eq!(evicted.len(), 1, "{actions:?}");
        assert!((1..=32).contains(&evicted[0]));
        assert_eq!(admission.preauth_len(), 32);
    }

    #[test]
    fn eviction_picks_a_victim_by_the_seed_not_by_age() {
        let victims: HashSet<Id> = (0..20_u64)
            .map(|seed| {
                let mut admission = Admission::new(AdmissionParams::default(), seed);
                for id in 1..=32 {
                    admission.arrive(Duration::ZERO, id, addr(id as u32));
                }
                closed(&admission.arrive(ms(1), 33, addr(33)))[0]
            })
            .collect();
        assert!(victims.len() > 5, "{victims:?}");
    }

    /// Failed tokens from one address: the first five are answered at once, the rest wait in
    /// the tarpit with doubling delays, never in pre-auth slots, and the 17th delayed one pushes
    /// the oldest out.
    #[test]
    fn a_flood_of_failed_tokens_fills_only_the_tarpit() {
        let params = AdmissionParams::default();
        let mut admission = Admission::new(params, 3);
        let mut delays = Vec::new();
        let mut tarpitted = Vec::new();
        for id in 1..=(5 + 17) {
            // 15 a second, under the address's rate.
            let now = ms(id * 67);
            assert_eq!(admission.arrive(now, id, OWNER), vec![Action::Admit(id)]);
            let (delay, actions) = admission.failed(now, id, OWNER);
            delays.push(delay);
            assert_eq!(admission.preauth_len(), 0, "pre-auth slots stay free");
            if !delay.is_zero() {
                tarpitted.push(id);
            }
            if tarpitted.len() <= 16 {
                assert!(actions.is_empty(), "{actions:?}");
            } else {
                assert_eq!(
                    actions,
                    vec![Action::Close(tarpitted[0])],
                    "the oldest goes"
                );
            }
            assert!(admission.tarpit_len() <= 16);
        }
        assert!(delays[..5].iter().all(Duration::is_zero), "{delays:?}");
        let secs: Vec<u64> = delays[5..11].iter().map(Duration::as_secs).collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 16, 30]);
        assert!(delays[11..].iter().all(|delay| delay.as_secs() == 30));
        assert_eq!(admission.tarpit_len(), 16);
    }

    #[test]
    fn a_delayed_401_is_sent_when_due_and_failures_age_out() {
        let params = AdmissionParams::default();
        let mut admission = Admission::new(params, 3);
        for id in 1..=6 {
            admission.arrive(ms(id * 100), id, OWNER);
            admission.failed(ms(id * 100), id, OWNER);
        }
        assert_eq!(admission.tarpit_len(), 1);
        assert_eq!(admission.next_deadline(), Some(ms(1600)));
        assert!(admission.tick(ms(1599)).is_empty());
        assert_eq!(admission.tick(ms(1600)), vec![Action::Reply(6)]);
        // A minute later the address starts afresh.
        let later = Duration::from_secs(70);
        admission.tick(later);
        admission.arrive(later, 7, OWNER);
        assert_eq!(admission.failed(later, 7, OWNER).0, Duration::ZERO);
    }

    #[test]
    fn the_right_token_is_never_delayed_by_failures() {
        let mut admission = Admission::new(AdmissionParams::default(), 3);
        for id in 1..=10 {
            admission.arrive(ms(id * 70), id, OWNER);
            admission.failed(ms(id * 70), id, OWNER);
        }
        let actions = admission.arrive(ms(800), 11, OWNER);
        assert_eq!(actions, vec![Action::Admit(11)]);
        assert!(admission.authenticated(11));
        assert_eq!(admission.authenticated_len(), 1);
    }

    #[test]
    fn over_the_rate_a_handshake_waits_and_the_full_queue_drops_its_oldest() {
        let mut admission = Admission::new(AdmissionParams::default(), 5);
        for id in 1..=16 {
            assert_eq!(
                admission.arrive(Duration::ZERO, id, OWNER),
                vec![Action::Admit(id)]
            );
        }
        // The 17th waits for the rate.
        assert!(admission.arrive(ms(10), 17, OWNER).is_empty());
        assert_eq!(admission.queue_len(), 1);
        assert_eq!(admission.next_deadline(), Some(Duration::from_secs(1)));
        assert!(admission.tick(ms(999)).is_empty());
        assert_eq!(
            admission.tick(Duration::from_secs(1)),
            vec![Action::Admit(17)]
        );

        // The queue holds 64; the 65th waiting pushes out the oldest.
        let mut admission = Admission::new(AdmissionParams::default(), 5);
        for id in 1..=16 {
            admission.arrive(Duration::ZERO, id, OWNER);
        }
        for id in 17..=80 {
            assert!(admission.arrive(ms(1), id, OWNER).is_empty());
        }
        assert_eq!(admission.queue_len(), 64);
        assert_eq!(admission.arrive(ms(2), 81, OWNER), vec![Action::Close(17)]);
        assert_eq!(admission.queue_len(), 64);
        // Another address is not held up by this one's rate.
        let actions = admission.arrive(ms(3), 82, addr(1));
        assert_eq!(admitted(&actions), vec![82]);
        assert_eq!(closed(&actions), vec![18], "the queue was full again");
        // A waiting connection is closed after 2 s.
        let closed_late = closed(&admission.tick(ms(2001)));
        assert!(closed_late.contains(&19), "{closed_late:?}");
    }

    #[test]
    fn the_overall_rate_holds_across_addresses() {
        let mut admission = Admission::new(AdmissionParams::default(), 5);
        let mut admitted_now = 0;
        for id in 1..=70 {
            // Room in the pools: each authenticates at once.
            let actions = admission.arrive(Duration::ZERO, id, addr(id as u32));
            for admitted_id in admitted(&actions) {
                assert!(admission.authenticated(admitted_id));
                admitted_now += 1;
            }
        }
        assert_eq!(admitted_now, 64);
        assert_eq!(admission.queue_len(), 6);
    }

    /// The pre-auth pool and the tarpit full: authenticated connections still get the reserved
    /// slots, each newcomer evicting an unauthenticated one, and the listener never holds more
    /// than its cap.
    #[test]
    fn the_reserved_slots_stay_for_authenticated_connections() {
        let params = AdmissionParams::default();
        let mut admission = Admission::new(params, 11);
        let mut id = 0;
        let mut now = Duration::ZERO;
        // 16 in the tarpit: six failures from each of three addresses go past the free five.
        for source in 0..3_u32 {
            for _ in 0..12 {
                id += 1;
                now += ms(70);
                admission.arrive(now, id, addr(100 + source));
                admission.failed(now, id, addr(100 + source));
            }
        }
        assert_eq!(admission.tarpit_len(), 16);
        // 32 handshaking.
        for _ in 0..32 {
            id += 1;
            now += ms(20);
            admission.arrive(now, id, addr(id as u32));
        }
        assert_eq!(admission.preauth_len(), 32);
        // 16 owners get in and authenticate, each evicting a handshaking connection; another
        // handshaking one refills the pool before each.
        for _ in 0..16 {
            id += 1;
            now += ms(40);
            admission.arrive(now, id, addr(id as u32));
            assert_eq!(admission.preauth_len(), 32);
            id += 1;
            let actions = admission.arrive(now, id, addr(id as u32));
            assert_eq!(admitted(&actions), vec![id]);
            assert_eq!(closed(&actions).len(), 1);
            assert!(admission.authenticated(id));
        }
        assert_eq!(admission.authenticated_len(), 16);
        let total =
            admission.preauth_len() + admission.tarpit_len() + admission.authenticated_len();
        assert!(total <= params.connection_cap, "{total}");
        // Unauthenticated traffic alone can never take those 16.
        assert!(admission.preauth_len() + admission.tarpit_len() <= 48);
    }

    #[test]
    fn a_handshake_past_its_time_is_closed() {
        let mut admission = Admission::new(AdmissionParams::default(), 1);
        admission.arrive(Duration::ZERO, 1, OWNER);
        assert_eq!(admission.next_deadline(), Some(Duration::from_secs(10)));
        assert!(admission.tick(ms(9_999)).is_empty());
        assert_eq!(
            admission.tick(Duration::from_secs(10)),
            vec![Action::Close(1)]
        );
        assert_eq!(admission.preauth_len(), 0);
        assert_eq!(admission.next_deadline(), None);
    }

    #[test]
    #[should_panic(expected = "reserved slots")]
    fn pools_that_would_take_the_reserved_slots_are_refused() {
        let _ = Admission::new(
            AdmissionParams {
                preauth_cap: 48,
                ..AdmissionParams::default()
            },
            1,
        );
    }
}
