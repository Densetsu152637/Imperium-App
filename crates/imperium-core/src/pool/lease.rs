//! How long a task runs without hearing from the computer that sent it
//! (`pool.worker.lease_s`), and how long it is kept after that (`pool.worker.orphan_s`).

use std::time::{Duration, SystemTime};

use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Standing {
    /// Tool calls may start.
    Live,
    /// Nothing starts, a running command is stopped and a pending request is withdrawn.
    Paused,
    /// The task and its folders go.
    Orphaned,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Lease {
    pub(super) lease: Duration,
    pub(super) orphan: Duration,
}

impl Lease {
    /// As [`Lease::standing`], by whichever of the two clocks has run further: the monotonic one
    /// stops while the computer sleeps, and the wall clock may jump. A wall clock set back
    /// counts as no time, so it never gives a task more.
    pub(super) fn standing_either(
        &self,
        heard: (Instant, SystemTime),
        now: (Instant, SystemTime),
    ) -> Standing {
        let monotonic = now.0.saturating_duration_since(heard.0);
        let wall = now.1.duration_since(heard.1).unwrap_or_default();
        self.standing(heard.0, heard.0 + monotonic.max(wall))
    }

    /// Where a task stands `now`, when the other computer was last heard at `heard`.
    pub(super) fn standing(&self, heard: Instant, now: Instant) -> Standing {
        let silent = now.saturating_duration_since(heard);
        if silent >= self.orphan.max(self.lease) {
            Standing::Orphaned
        } else if silent >= self.lease {
            Standing::Paused
        } else {
            Standing::Live
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_pauses_after_the_lease_and_goes_after_the_orphan_time() {
        let lease = Lease {
            lease: Duration::from_secs(30),
            orphan: Duration::from_secs(600),
        };
        let heard = Instant::now();
        let at = |seconds| lease.standing(heard, heard + Duration::from_secs(seconds));
        assert_eq!(at(29), Standing::Live);
        assert_eq!(at(30), Standing::Paused);
        assert_eq!(at(599), Standing::Paused);
        assert_eq!(at(600), Standing::Orphaned);
    }

    #[test]
    fn a_wall_clock_jump_ends_the_lease_and_a_backwards_one_is_ignored() {
        let lease = Lease {
            lease: Duration::from_secs(30),
            orphan: Duration::from_secs(600),
        };
        let heard = (Instant::now(), SystemTime::now());
        let minute = Duration::from_secs(60);
        let jumped = (heard.0, heard.1 + minute);
        assert_eq!(lease.standing_either(heard, jumped), Standing::Paused);
        let back = (heard.0 + minute, heard.1 - minute);
        assert_eq!(lease.standing_either(heard, back), Standing::Paused);
        let set_back = (heard.0, heard.1 - minute);
        assert_eq!(lease.standing_either(heard, set_back), Standing::Live);
    }
}
