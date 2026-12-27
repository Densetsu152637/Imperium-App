//! When a task with several triggers falls due, and which of the runs missed while the daemon
//! was stopped are made up. Every function takes the times it works on, so a test brings its own
//! clock.

use chrono::{DateTime, Duration, Local};
use jiff::tz::{TimeZone, TimeZoneDatabase};

use crate::{Cron, Trigger};

/// A run later than this was missed, and follows the task's `missed` setting.
const LATE: Duration = Duration::seconds(60);
/// Most due times looked at per trigger in one go.
const MAX_DUES: usize = 1000;

/// The time zone called `name` (`Europe/Paris`), from the tz database built into the daemon.
pub fn zone(name: &str) -> Result<TimeZone, String> {
    TimeZoneDatabase::bundled()
        .get(name)
        .map_err(|_| format!("{name:?} is not a known time zone"))
}

/// One trigger of a task.
#[derive(Debug, Clone)]
pub enum Timed {
    /// A `cron`, `every` or `at` trigger on the computer's own clock.
    Local(Trigger),
    /// A `cron` expression read on the clock of a named zone.
    Zoned(Cron, TimeZone),
}

impl Timed {
    /// The first time strictly after `after` that the trigger fires.
    pub fn next_after(&self, after: DateTime<Local>) -> Option<DateTime<Local>> {
        match self {
            Timed::Local(trigger) => trigger.next_after(after),
            Timed::Zoned(cron, zone) => cron.next_in(after, zone),
        }
    }
}

/// The earliest next time of all `triggers`.
pub fn next_of(triggers: &[Timed], after: DateTime<Local>) -> Option<DateTime<Local>> {
    triggers.iter().filter_map(|t| t.next_after(after)).min()
}

/// Every time in `(after, now]` at which any of `triggers` fired, oldest first.
pub fn due_between(
    triggers: &[Timed],
    after: DateTime<Local>,
    now: DateTime<Local>,
) -> Vec<DateTime<Local>> {
    let mut dues = Vec::new();
    for trigger in triggers {
        let mut at = after;
        for _ in 0..MAX_DUES {
            match trigger.next_after(at) {
                Some(next) if next <= now && next > at => {
                    dues.push(next);
                    at = next;
                }
                _ => break,
            }
        }
    }
    dues.sort();
    dues.dedup();
    dues
}

/// What to do about runs that were missed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Catchup {
    Skip,
    RunOnce,
    /// At most this many of them.
    RunAll(usize),
}

/// The runs to make of the due times `dues`, and how many are recorded as skipped.
pub fn catch_up(
    dues: &[DateTime<Local>],
    now: DateTime<Local>,
    policy: Catchup,
) -> (Vec<DateTime<Local>>, usize) {
    let Some(&newest) = dues.last() else {
        return (Vec::new(), 0);
    };
    if dues.iter().all(|due| now - *due <= LATE) {
        return (vec![newest], 0);
    }
    match policy {
        Catchup::Skip => (Vec::new(), 1),
        Catchup::RunOnce => (vec![newest], 0),
        Catchup::RunAll(most) => {
            let run = most.min(dues.len());
            (dues[dues.len() - run..].to_vec(), dues.len() - run)
        }
    }
}

/// How long a due run waits under a `jitter` of `most`: from nothing to `most`, never less.
pub fn jittered(most: std::time::Duration, random: u64) -> std::time::Duration {
    let most_ms = u64::try_from(most.as_millis()).unwrap_or(u64::MAX - 1);
    std::time::Duration::from_millis(random % most_ms.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Local> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Local)
    }

    fn cron(expression: &str, name: &str) -> Timed {
        Timed::Zoned(Cron::parse(expression).unwrap(), zone(name).unwrap())
    }

    #[test]
    fn a_cron_in_a_named_zone_keeps_its_local_time_across_a_daylight_saving_change() {
        let daily = [cron("0 9 * * *", "Europe/Paris")];
        // Summer time begins on 29 March 2026: 09:00 is 08:00 UTC, then 07:00 UTC.
        assert_eq!(
            due_between(
                &daily,
                utc("2026-03-27T12:00:00Z"),
                utc("2026-03-29T12:00:00Z")
            ),
            [utc("2026-03-28T08:00:00Z"), utc("2026-03-29T07:00:00Z")]
        );
        // 02:30 does not exist that night: it fires once, at 03:00 local time.
        let night = [cron("30 2 * * *", "Europe/Paris")];
        assert_eq!(
            due_between(
                &night,
                utc("2026-03-28T12:00:00Z"),
                utc("2026-03-29T12:00:00Z")
            ),
            [utc("2026-03-29T01:00:00Z")]
        );
        // 02:30 happens twice in October: only the first counts.
        assert_eq!(
            due_between(
                &night,
                utc("2026-10-24T12:00:00Z"),
                utc("2026-10-25T12:00:00Z")
            ),
            [utc("2026-10-25T00:30:00Z")]
        );
        assert!(zone("Mars/Olympus").is_err());
    }

    #[test]
    fn the_next_run_is_the_earliest_of_the_triggers() {
        let hour = Timed::Local(Trigger::parse(None, Some("1h"), None).unwrap());
        let daily = cron("0 9 * * *", "UTC");
        let after = utc("2026-05-01T08:30:00Z");
        assert_eq!(
            next_of(&[hour, daily], after),
            Some(utc("2026-05-01T09:00:00Z"))
        );
    }

    #[test]
    fn missed_runs_follow_the_policy() {
        let daily = [cron("0 9 * * *", "UTC")];
        let now = utc("2026-05-04T12:00:00Z");
        let three = due_between(&daily, utc("2026-05-01T10:00:00Z"), now);
        assert_eq!(three.len(), 3);
        assert_eq!(catch_up(&three, now, Catchup::Skip), (vec![], 1));
        assert_eq!(catch_up(&three, now, Catchup::RunOnce), (vec![three[2]], 0));
        assert_eq!(
            catch_up(&three, now, Catchup::RunAll(3)),
            (three.clone(), 0)
        );
        let five = due_between(&daily, utc("2026-04-29T10:00:00Z"), now);
        let (run, skipped) = catch_up(&five, now, Catchup::RunAll(3));
        assert_eq!((run.len(), skipped), (3, 2));
        // One that is on time is not a missed one, even under `skip`.
        let on_time = [utc("2026-05-04T11:59:30Z")];
        assert_eq!(
            catch_up(&on_time, now, Catchup::Skip),
            (vec![on_time[0]], 0)
        );
    }

    #[test]
    fn jitter_only_delays() {
        let most = std::time::Duration::from_secs(300);
        for random in [0, 1, 299_999, 300_000, 300_001, u64::MAX] {
            assert!(jittered(most, random) <= most, "{random}");
        }
        assert_eq!(
            jittered(std::time::Duration::ZERO, 7),
            std::time::Duration::ZERO
        );
    }
}
