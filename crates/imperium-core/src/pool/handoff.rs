//! The prompter's side of a pool task whose worker is lost: when it may run elsewhere, which
//! frames still count, and what the old worker is told when it comes back.
//!
//! A worker stops a task's tools once its lease runs out, so another run starts only after that
//! lease, as the worker reported it, and a grace have passed without a frame. Time here is the
//! monotonic clock only: it can make this computer wait longer, never less.

use std::collections::HashMap;
use std::time::Duration;

use imperium_protocol::methods::{PoolRequest, PoolTaskRef};
use tokio::time::Instant;

/// Added to the worker's lease before another run starts.
pub(super) const GRACE: Duration = Duration::from_secs(10);

struct Sent {
    /// The paired computer that has the task.
    peer: String,
    epoch: u64,
    lease_s: u32,
    writer: bool,
    /// When the worker's last frame came; after a restart, when this daemon started.
    heard: Instant,
}

impl Sent {
    fn free_at(&self) -> Instant {
        self.heard + Duration::from_secs(self.lease_s.into()) + GRACE
    }
}

/// The tasks sent to pool workers, and what each lost worker is still to be told.
#[derive(Default)]
pub(super) struct Handoffs {
    tasks: HashMap<String, Sent>,
    owed: Vec<(String, PoolRequest)>,
}

impl Handoffs {
    /// Notes a task that runs on `peer`: one just started, with the lease the worker reported,
    /// or one read back after a restart, with `heard` the daemon's start.
    pub(super) fn track(
        &mut self,
        peer: &str,
        task_id: &str,
        epoch: u64,
        lease_s: u32,
        writer: bool,
        heard: Instant,
    ) {
        let sent = Sent {
            peer: peer.to_string(),
            epoch,
            lease_s,
            writer,
            heard,
        };
        self.tasks.insert(task_id.to_string(), sent);
    }

    pub(super) fn knows(&self, task_id: &str) -> bool {
        self.tasks.contains_key(task_id)
    }

    /// How long until the worker has surely stopped the task; zero for one not tracked.
    pub(super) fn free_in(&self, task_id: &str, now: Instant) -> Duration {
        self.tasks.get(task_id).map_or(Duration::ZERO, |sent| {
            sent.free_at().saturating_duration_since(now)
        })
    }

    /// Forgets a task that ended or came back; what its worker is still owed stays.
    pub(super) fn done(&mut self, task_id: &str) {
        self.tasks.remove(task_id);
    }

    /// Whether a frame counts: it comes from the computer that has the task now, under the
    /// task's epoch. A bundle is imported, and a re-attach taken, only when its frame counts.
    pub(super) fn frame(&mut self, peer: &str, task: &PoolTaskRef, now: Instant) -> bool {
        match self.tasks.get_mut(&task.task_id) {
            Some(sent) if sent.peer == peer && sent.epoch == task.epoch => {
                sent.heard = now;
                true
            }
            _ => false,
        }
    }

    /// Hands the task to `to`, whose lease is `lease_s`, and returns the new epoch. Refused
    /// while the old worker may still be running it.
    pub(super) fn move_to(
        &mut self,
        task_id: &str,
        to: &str,
        lease_s: u32,
        now: Instant,
    ) -> Result<u64, String> {
        let sent = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| "no such pool task".to_string())?;
        if now < sent.free_at() {
            return Err("the old worker may still be running the task".into());
        }
        let gone = PoolTaskRef {
            task_id: task_id.to_string(),
            epoch: sent.epoch,
        };
        let old = std::mem::replace(&mut sent.peer, to.to_string());
        self.owed.push((old, PoolRequest::Forget(gone)));
        sent.epoch += 1;
        sent.lease_s = lease_s;
        sent.heard = now;
        Ok(sent.epoch)
    }

    /// Whether the task resumes elsewhere without being asked: only with `pool.dispatch.auto`,
    /// only one that writes nothing, and only once the old worker has stopped.
    pub(super) fn resumes_by_itself(&self, task_id: &str, auto: bool, now: Instant) -> bool {
        auto && self
            .tasks
            .get(task_id)
            .is_some_and(|sent| !sent.writer && now >= sent.free_at())
    }

    /// Ends the task here. Its worker is told to stop and forget it when next connected.
    pub(super) fn cancel(&mut self, task_id: &str) {
        let Some(sent) = self.tasks.remove(task_id) else {
            return;
        };
        let task = PoolTaskRef {
            task_id: task_id.to_string(),
            epoch: sent.epoch,
        };
        self.owed
            .push((sent.peer.clone(), PoolRequest::SessionCancel(task.clone())));
        self.owed.push((sent.peer, PoolRequest::Forget(task)));
    }

    /// What to send `peer` now that it is connected.
    pub(super) fn connected(&mut self, peer: &str) -> Vec<PoolRequest> {
        let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.owed)
            .into_iter()
            .partition(|(owed, _)| owed == peer);
        self.owed = kept;
        due.into_iter().map(|(_, request)| request).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(epoch: u64) -> PoolTaskRef {
        PoolTaskRef {
            task_id: "task-1".into(),
            epoch,
        }
    }

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn a_resume_elsewhere_waits_for_the_workers_own_lease_and_the_grace() {
        let start = Instant::now();
        let mut pool = Handoffs::default();
        // A lease longer than the default, as that worker reported it.
        pool.track("a", "task-1", 0, 120, false, start);
        assert!(pool.frame("a", &task(0), after(start, 5)));
        assert!(pool.move_to("task-1", "b", 30, after(start, 134)).is_err());
        assert!(!pool.resumes_by_itself("task-1", true, after(start, 134)));
        assert!(!pool.resumes_by_itself("task-1", false, after(start, 135)));
        assert!(pool.resumes_by_itself("task-1", true, after(start, 135)));
        assert_eq!(pool.move_to("task-1", "b", 30, after(start, 135)), Ok(1));

        // The old worker's late frames, a bundle among them, are dropped; it is told to forget.
        assert!(!pool.frame("a", &task(0), after(start, 140)));
        assert!(!pool.frame("b", &task(0), after(start, 140)));
        assert!(pool.frame("b", &task(1), after(start, 140)));
        assert_eq!(pool.connected("a"), [PoolRequest::Forget(task(0))]);
        assert!(pool.connected("a").is_empty());
    }

    #[test]
    fn a_task_taken_back_still_owes_its_old_worker_a_forget() {
        let start = Instant::now();
        let mut pool = Handoffs::default();
        pool.track("a", "task-1", 0, 30, false, start);
        assert_eq!(pool.free_in("task-1", start), Duration::from_secs(40));
        assert_eq!(pool.move_to("task-1", "", 0, after(start, 40)), Ok(1));
        pool.done("task-1");
        assert!(!pool.knows("task-1"));
        assert!(!pool.frame("a", &task(0), after(start, 41)));
        assert_eq!(pool.connected("a"), [PoolRequest::Forget(task(0))]);
    }

    #[test]
    fn after_a_restart_the_wait_counts_from_the_start_unless_the_worker_comes_back() {
        let start = Instant::now();
        let mut pool = Handoffs::default();
        pool.track("a", "task-1", 2, 30, false, start);
        assert!(pool.move_to("task-1", "b", 30, after(start, 39)).is_err());
        assert!(pool.frame("a", &task(2), after(start, 39)));
        assert!(pool.move_to("task-1", "b", 30, after(start, 40)).is_err());
    }

    #[test]
    fn a_writer_never_resumes_by_itself_and_a_cancel_reaches_the_worker_later() {
        let start = Instant::now();
        let mut pool = Handoffs::default();
        pool.track("a", "task-1", 0, 30, true, start);
        assert!(!pool.resumes_by_itself("task-1", true, after(start, 1000)));
        pool.cancel("task-1");
        assert!(!pool.frame("a", &task(0), after(start, 1)));
        assert!(pool.connected("b").is_empty());
        assert_eq!(
            pool.connected("a"),
            [
                PoolRequest::SessionCancel(task(0)),
                PoolRequest::Forget(task(0))
            ]
        );
    }
}
