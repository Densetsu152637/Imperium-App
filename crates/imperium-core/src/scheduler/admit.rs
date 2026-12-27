//! What a due run waits for before it starts: do not disturb (`scheduler.dnd`), another
//! program's hardware lease ([`super::lease`]) and the bound on scheduled runs at once
//! (`scheduler.max_running`). All are read each time, so a changed
//! setting applies to runs already waiting. A person's run now passes them all.
//!
//! A run held back shows as deferred, with the reason, and after its `max_defer` is recorded as
//! skipped. The slot is taken before any session exists, so no turn gate permit is held while a
//! run waits here.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_config::HardwareLockMode;
use imperium_engine::RunNow;
use tokio::time::Instant;

use super::lease::{Held, Lease};
use super::{Deferred, Scheduler, announce, lock};
use crate::DaemonState;

/// How often a held run looks again.
const POLL: Duration = Duration::from_secs(1);
/// The reason of a run that do not disturb holds back or skips.
pub(super) const DND: &str = "do not disturb";

/// The scheduled runs that hold a slot: run id to schedule id.
#[derive(Debug, Default)]
pub(super) struct Slots(Mutex<BTreeMap<String, String>>);

/// Why a run may not start: what its row shows, and what its record says if it gives up.
struct Block {
    shown: String,
    skipped: String,
}

/// A run that may start. Dropping it, however the run ends, frees what it holds.
pub(super) struct Admitted<'a> {
    slots: &'a Slots,
    run_id: String,
    /// A person released it while it was held back.
    pub(super) released: bool,
    /// The GPU lease of a run on a local model.
    lease: Option<Held<'a>>,
}

impl Drop for Admitted<'_> {
    fn drop(&mut self) {
        lock(&self.slots.0).remove(&self.run_id);
    }
}

/// The run asking to start.
pub(super) struct Ask<'a> {
    pub(super) id: &'a str,
    pub(super) run_id: &'a str,
    /// A person asked for it: nothing holds it back, and it takes no slot.
    pub(super) person: bool,
    /// How long it may be held back.
    pub(super) limit: Duration,
    /// It uses a local model.
    pub(super) local: bool,
}

impl Slots {
    /// Takes a slot for `run_id` if fewer than `max` are taken, else says which schedules hold
    /// them.
    fn claim(&self, run_id: &str, id: &str, max: usize) -> Result<(), String> {
        let mut held = lock(&self.0);
        if held.len() >= max {
            let holders: Vec<&str> = held.values().map(String::as_str).collect();
            return Err(format!(
                "waiting for a run slot (max_running = {max}, held by {})",
                holders.join(", ")
            ));
        }
        held.insert(run_id.to_string(), id.to_string());
        Ok(())
    }
}

/// The block of another program's hardware lease, if one holds this run back.
fn leased(lease: &Lease, mode: HardwareLockMode, local: bool) -> Option<Block> {
    let shown = format!("hardware busy: {}", lease.busy(mode, local)?);
    Some(Block {
        skipped: shown.clone(),
        shown,
    })
}

impl Scheduler {
    fn block(&self, daemon: &DaemonState, ask: &Ask<'_>) -> Option<Block> {
        let settings = daemon.settings();
        if settings.scheduler.dnd {
            return Some(Block {
                shown: DND.to_string(),
                skipped: DND.to_string(),
            });
        }
        let mode = settings.scheduler.hardware_lock;
        if let Some(block) = leased(&self.lease, mode, ask.local) {
            return Some(block);
        }
        let max = settings.scheduler.max_running as usize;
        match self.slots.claim(ask.run_id, ask.id, max) {
            Ok(()) => None,
            Err(shown) => Some(Block {
                skipped: "no free run slot (max_running)".to_string(),
                shown,
            }),
        }
    }

    /// Waits until the run may start. `Err` is the reason it is skipped instead.
    pub(super) async fn admit(
        &self,
        daemon: &Arc<DaemonState>,
        ask: Ask<'_>,
    ) -> Result<Admitted<'_>, String> {
        let mut admitted = Admitted {
            slots: &self.slots,
            run_id: ask.run_id.to_string(),
            released: false,
            lease: None,
        };
        let release = Arc::new(RunNow::default());
        let since = Instant::now();
        let mut shown: Option<String> = None;
        while !ask.person && !release.released() {
            let Some(block) = self.block(daemon, &ask) else {
                break;
            };
            if since.elapsed() >= ask.limit {
                lock(&self.deferred).remove(ask.run_id);
                return Err(block.skipped);
            }
            if shown.as_ref() != Some(&block.shown) {
                lock(&self.deferred).insert(
                    ask.run_id.to_string(),
                    Deferred {
                        id: ask.id.to_string(),
                        reason: block.shown.clone(),
                        run_now: Arc::clone(&release),
                    },
                );
                lock(&self.log).change(ask.run_id, |run| run.status = "deferred".into());
                if shown.is_none() {
                    let reason = block.shown.clone();
                    announce(daemon, ask.id, ask.run_id, "deferred", None, reason);
                }
                shown = Some(block.shown);
            }
            tokio::time::sleep(POLL.min(ask.limit.saturating_sub(since.elapsed()))).await;
        }
        if shown.is_some() {
            lock(&self.deferred).remove(ask.run_id);
        }
        admitted.released = release.released();
        let mode = daemon.settings().scheduler.hardware_lock;
        admitted.lease = self.lease.hold(mode, ask.local);
        Ok(admitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_third_run_is_held_until_a_slot_frees() {
        let slots = Slots::default();
        assert!(slots.claim("a-1", "a", 2).is_ok());
        assert!(slots.claim("b-1", "b", 2).is_ok());
        let reason = slots.claim("c-1", "c", 2).unwrap_err();
        assert!(reason.contains("max_running = 2") && reason.contains("a, b"));
        drop(Admitted {
            slots: &slots,
            run_id: "a-1".into(),
            released: false,
            lease: None,
        });
        assert!(slots.claim("c-1", "c", 2).is_ok());
    }

    #[test]
    fn another_programs_lease_defers_a_run_and_says_whose() {
        let root = tempfile::tempdir().unwrap();
        let record = root.path().join("v2/leases/0");
        std::fs::create_dir_all(&record).unwrap();
        let fixture = include_str!("../../tests/fixtures/lease-v2/exclusive.json");
        std::fs::write(record.join("lease.json"), fixture).unwrap();
        // The fixture's reference clock, and a holder process that is there.
        let lease = Lease::new(
            Some(root.path().into()),
            |_| Some(("tool.exe".into(), 1_000)),
            || 1_700_000_100_000,
        );
        let block = leased(&lease, HardwareLockMode::Read, false).expect("held back");
        assert_eq!(block.shown, "hardware busy: gpu profiling");
        assert_eq!(block.skipped, block.shown);
        assert!(leased(&lease, HardwareLockMode::Off, false).is_none());
    }
}
