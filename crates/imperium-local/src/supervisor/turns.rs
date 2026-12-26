//! Turns at a full balanced pool: a call that waits long for tokens gets them ahead of calls that
//! came later, and calls leave the queue while the model drains to restart with a larger pool.

use super::*;
use std::sync::atomic::AtomicBool;
use tokio::time::Instant as Clocked;

/// How long a call waits for tokens before no later call may take any ahead of it.
const FAIR_AFTER: Duration = Duration::from_secs(60);
/// How long the running calls get to finish, attempt by attempt.
const DRAINS: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(240),
];
/// Between two attempts every call is let through again: a running call may wait on one that is
/// held back (a root on its subagent), and would never finish otherwise.
const RELEASE: Duration = Duration::from_secs(15);

/// Whether the other calls are held back `waited` after a call began to wait for the running ones
/// to finish. With the releases between them the attempts take 495 s, within the 600 s a call
/// waits by default; after the last one nobody is held back any more.
pub(super) fn drain_turn(waited: Duration) -> bool {
    let mut start = Duration::ZERO;
    for drain in DRAINS {
        if waited < start {
            return false;
        }
        if waited < start + drain {
            return true;
        }
        start += drain + RELEASE;
    }
    false
}

/// The turns of one server's token pool. Off (every call may take what is free, as it comes)
/// unless the model's pool is balanced.
#[derive(Debug, Default)]
pub(super) struct Turns {
    on: AtomicBool,
    /// The model drains to restart: queued calls hand their place back.
    restarting: AtomicBool,
    restart: Notify,
    line: Mutex<Line>,
}

/// The calls waiting for tokens, and the one whose turn it is.
#[derive(Debug, Default)]
struct Line {
    waiting: BTreeMap<u64, Clocked>,
    turn: Option<(u64, Clocked)>,
}

impl Line {
    /// Whether the call `seq` may take tokens at `now`: unless an older call has its turn and the
    /// others are held back for it.
    fn may_take(&mut self, seq: u64, now: Clocked) -> bool {
        if let Some((owner, _)) = self.turn
            && !self.waiting.contains_key(&owner)
        {
            self.turn = None;
        }
        if self.turn.is_none() {
            self.turn = self
                .waiting
                .iter()
                .find(|(_, since)| now.duration_since(**since) >= FAIR_AFTER)
                .map(|(&owner, _)| (owner, now));
        }
        self.turn
            .is_none_or(|(owner, since)| owner == seq || !drain_turn(now.duration_since(since)))
    }
}

impl Turns {
    pub(super) fn switch_on(&self) {
        self.on.store(true, Ordering::SeqCst);
    }

    pub(super) fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    pub(super) fn may_take(&self, seq: u64) -> bool {
        !self.is_on() || lock(&self.line).may_take(seq, Clocked::now())
    }

    /// The call `seq` waits for tokens since `since`, until the returned place is dropped.
    pub(super) fn wait(&self, seq: u64, since: Clocked) -> Place<'_> {
        if self.is_on() {
            lock(&self.line).waiting.insert(seq, since);
        }
        Place { turns: self, seq }
    }

    /// Tells the queued calls to hand their place back (or that they may queue again).
    pub(super) fn set_restarting(&self, restarting: bool) {
        self.restarting.store(restarting, Ordering::SeqCst);
        if restarting {
            self.restart.notify_waiters();
        }
    }

    pub(super) fn restarting(&self) -> bool {
        self.restarting.load(Ordering::SeqCst)
    }

    /// Completes once queued calls have to hand their place back; never on a pool that is off.
    pub(super) async fn handed_back(&self) {
        loop {
            // Listen before looking, so a change between the two is not missed.
            let told = self.restart.notified();
            tokio::pin!(told);
            told.as_mut().enable();
            if self.restarting() {
                return;
            }
            told.await;
        }
    }
}

/// A call's place in the line for tokens; dropping it leaves the line.
pub(super) struct Place<'a> {
    turns: &'a Turns,
    seq: u64,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if self.turns.is_on() {
            lock(&self.turns.line).waiting.remove(&self.seq);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn the_attempts_grow_with_a_release_between_and_end_within_the_wait() {
        let held: Vec<u64> = (0..700).filter(|&s| drain_turn(secs(s))).collect();
        let edges: Vec<u64> = (0..700)
            .filter(|s| held.contains(s) != (*s > 0 && held.contains(&(s - 1))))
            .collect();
        assert_eq!(edges, [0, 30, 45, 105, 120, 240, 255, 495]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_oldest_waiter_gets_a_turn_after_a_minute_and_the_others_after_it() {
        let turns = Turns::default();
        turns.switch_on();
        let start = Clocked::now();
        let first = turns.wait(3, start);
        let second = turns.wait(5, start);
        assert!(turns.may_take(9), "nobody has waited long");
        tokio::time::advance(FAIR_AFTER).await;
        assert!(turns.may_take(3));
        assert!(!turns.may_take(5) && !turns.may_take(9));
        // Released between the attempts, held back again after.
        tokio::time::advance(secs(30)).await;
        assert!(turns.may_take(5) && turns.may_take(9));
        tokio::time::advance(secs(15)).await;
        assert!(!turns.may_take(9));
        // The next one's attempts start when its turn does.
        drop(first);
        assert!(turns.may_take(5) && !turns.may_take(9));
        tokio::time::advance(secs(29)).await;
        assert!(!turns.may_take(9));
        drop(second);
        assert!(turns.may_take(9));
    }

    #[tokio::test(start_paused = true)]
    async fn a_pool_that_is_not_balanced_has_no_turns() {
        let turns = Turns::default();
        let _place = turns.wait(1, Clocked::now());
        tokio::time::advance(secs(120)).await;
        assert!(turns.may_take(2));
    }
}
