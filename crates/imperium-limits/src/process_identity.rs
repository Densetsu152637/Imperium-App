//! Tracks observed Unix process identities across inconclusive metadata reads.

use std::collections::HashMap;

use crate::Limit;

pub(crate) enum Observation {
    Running(u64),
    Exited,
    Unreadable,
}

pub(crate) struct RetainedMembers {
    pub(crate) verified: Vec<i32>,
    pub(crate) unresolved: bool,
}

/// Keeps unresolved identities for the next poll and flags incomplete measurements.
/// Only verified members may seed discovery or receive individual signals.
pub(crate) fn retain_known(
    known: &mut HashMap<i32, u64>,
    mut observe: impl FnMut(i32) -> Observation,
) -> RetainedMembers {
    let mut verified = Vec::new();
    let mut unresolved = false;
    known.retain(|&pid, start| match observe(pid) {
        Observation::Running(observed) if observed == *start => {
            verified.push(pid);
            true
        }
        Observation::Unreadable => {
            unresolved = true;
            true
        }
        Observation::Running(_) | Observation::Exited => false,
    });
    RetainedMembers {
        verified,
        unresolved,
    }
}

/// A known member with missing metadata leaves any cap measured by this poll unchecked.
pub(crate) fn unmeasured_usage(unresolved: bool, has_polled_caps: bool) -> Option<(Limit, u64)> {
    (unresolved && has_polled_caps).then_some((Limit::Unmeasured, 0))
}

/// An empty Linux census is provisional. A later group probe must say the group is
/// absent, or a different birth identity must prove that its numeric ID has been reused.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn fallback_exit_confirmed(
    census_complete: bool,
    known: &HashMap<i32, u64>,
    original_start: Option<u64>,
    probe_group: impl FnOnce() -> (Option<u64>, bool),
) -> bool {
    if !census_complete || !known.is_empty() {
        return false;
    }
    let (current_start, group_absent) = probe_group();
    group_absent
        || original_start
            .zip(current_start)
            .is_some_and(|(original, current)| original != current)
}

/// What one Linux census says about the unit's process group.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct GroupCensus {
    /// Every process that could be a member was read.
    pub(crate) complete: bool,
    /// The group holds a process that has not exited.
    pub(crate) running: bool,
    /// Its exited processes that are not reaped, with their start times.
    pub(crate) exited: std::collections::BTreeSet<(i32, u64)>,
}

#[cfg(any(target_os = "linux", test))]
impl GroupCensus {
    /// Whether the group holds exited processes and nothing else. One census alone does not
    /// prove it: a member that forks and exits while the table is read could hide its child, so
    /// a caller asks for a second, equal one.
    pub(crate) fn only_zombies(&self) -> bool {
        self.complete && !self.running && !self.exited.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inconclusive_reads_hold_the_identity_without_authorizing_a_signal() {
        let mut known = HashMap::from([(7, 30)]);
        assert!(
            retain_known(&mut known, |_| Observation::Unreadable)
                .verified
                .is_empty()
        );
        assert_eq!(known.get(&7), Some(&30));
        assert_eq!(
            retain_known(&mut known, |_| Observation::Running(30)).verified,
            [7]
        );

        assert!(
            retain_known(&mut known, |_| Observation::Unreadable)
                .verified
                .is_empty()
        );
        assert!(
            retain_known(&mut known, |_| Observation::Exited)
                .verified
                .is_empty()
        );
        assert!(known.is_empty());
    }

    #[test]
    fn a_reused_pid_does_not_keep_the_old_process_alive() {
        let mut known = HashMap::from([(7, 30)]);
        assert!(
            retain_known(&mut known, |_| Observation::Unreadable)
                .verified
                .is_empty()
        );
        assert!(
            retain_known(&mut known, |_| Observation::Running(31))
                .verified
                .is_empty()
        );
        assert!(known.is_empty());
    }

    #[test]
    fn stale_empty_census_needs_a_later_positive_group_observation() {
        let no_known_members = HashMap::new();
        assert!(!fallback_exit_confirmed(
            true,
            &no_known_members,
            Some(30),
            || (None, false)
        ));
        assert!(fallback_exit_confirmed(
            true,
            &no_known_members,
            Some(30),
            || (None, true)
        ));
        assert!(fallback_exit_confirmed(
            true,
            &no_known_members,
            Some(30),
            || (Some(31), false)
        ));
        assert!(!fallback_exit_confirmed(
            true,
            &no_known_members,
            None,
            || (Some(31), false)
        ));
        assert!(!fallback_exit_confirmed(
            false,
            &no_known_members,
            Some(30),
            || unreachable!()
        ));
    }

    #[test]
    fn only_a_complete_read_with_nothing_running_shows_a_group_of_zombies() {
        let census = |complete, running, exited: &[(i32, u64)]| GroupCensus {
            complete,
            running,
            exited: exited.iter().copied().collect(),
        };
        let zombies = census(true, false, &[(8, 40)]);
        assert!(zombies.only_zombies());
        assert_eq!(zombies, census(true, false, &[(8, 40)]));
        for other in [
            census(true, false, &[(8, 40), (9, 41)]),
            census(true, false, &[(8, 41)]),
        ] {
            assert_ne!(zombies, other);
        }
        for unproven in [
            census(true, false, &[]),
            census(true, true, &[(8, 40)]),
            census(false, false, &[(8, 40)]),
        ] {
            assert!(!unproven.only_zombies(), "{unproven:?}");
        }
    }

    #[test]
    fn retained_unreadable_member_stops_polled_caps_and_delays_uncapped_exit() {
        let mut known = HashMap::from([(7, 30)]);
        let retained = retain_known(&mut known, |_| Observation::Unreadable);
        assert!(retained.verified.is_empty());
        assert_eq!(
            unmeasured_usage(retained.unresolved, true),
            Some((Limit::Unmeasured, 0))
        );
        assert_eq!(unmeasured_usage(retained.unresolved, false), None);
        assert!(!fallback_exit_confirmed(
            true,
            &known,
            Some(1),
            || unreachable!()
        ));

        let gone = retain_known(&mut known, |_| Observation::Exited);
        assert_eq!(unmeasured_usage(gone.unresolved, true), None);
        assert!(fallback_exit_confirmed(true, &known, Some(1), || (
            None, true
        )));
    }
}
