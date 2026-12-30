//! Which paired worker runs a subagent's local model calls. The decision is made from what the
//! workers report of themselves; nothing is sent to a worker unless the user paired it and
//! allowed this computer to use it, and either named it or turned `pool.dispatch.auto` on.

use std::cmp::Reverse;
use std::sync::{MutexGuard, Weak};
use std::time::Duration;

use tokio::time::Instant;

use imperium_config::PoolWriters;
use imperium_engine::pool_counts_as_local;
use imperium_models::{
    LostTask, PlaceAsk, Placed, PoolPlacer, RemoteAsk, RemoteFuture, RemoteOffer,
};
use imperium_protocol::methods::{PoolPath, PoolWorkerLoad, PoolWorkerReport};

use super::handoff::Handoffs;
use super::{Pool, lock};

/// A paired computer as placement sees it.
#[derive(Debug)]
struct Candidate {
    id: String,
    name: String,
    /// Whether this computer may send it work.
    uses: bool,
    /// What it last said of itself, while it is connected.
    report: Option<PoolWorkerReport>,
}

/// Why `candidate` cannot run `model` now; `None` when it can.
fn unfit(candidate: &Candidate, model: &str) -> Option<String> {
    if !candidate.uses {
        return Some("this computer may not send it work".into());
    }
    let Some(report) = &candidate.report else {
        return Some("it is not connected".into());
    };
    if !report.available || report.load != PoolWorkerLoad::Quiet {
        let reason = report.reason.as_deref().unwrap_or("it is busy");
        return Some(format!(
            "it takes no work now ({})",
            super::plain(reason, 100)
        ));
    }
    (!report.offered_models.iter().any(|offered| offered == model))
        .then(|| format!("it does not offer {model}"))
}

/// The worker for a call to `model`: the pinned one if it fits, else the best of those that do
/// (the model already loaded, then the most free GPU memory, then by name).
fn choose<'a>(
    candidates: &'a [Candidate],
    model: &str,
    pin: Option<&str>,
) -> Result<&'a Candidate, String> {
    if let Some(pin) = pin {
        let shown = super::plain(pin, 60);
        let candidate = candidates
            .iter()
            .find(|candidate| candidate.id == pin || candidate.name == pin)
            .ok_or_else(|| format!("no paired computer is called {shown}"))?;
        return match unfit(candidate, model) {
            Some(why) => Err(format!("{shown} cannot take it: {why}")),
            None => Ok(candidate),
        };
    }
    candidates
        .iter()
        .filter(|candidate| unfit(candidate, model).is_none())
        .max_by_key(|candidate| {
            let report = candidate.report.as_ref();
            let resident = report.is_some_and(|report| report.models.iter().any(|m| m == model));
            let free = report.and_then(|report| report.free_vram_mb);
            (resident, free, Reverse(candidate.name.clone()))
        })
        .ok_or_else(|| format!("no worker is free to run {model}"))
}

/// Unasked, only read-only subagents move, and only when the user turned it on.
fn wanted(auto: bool, ask: &PlaceAsk<'_>) -> bool {
    ask.machine.is_some() || (auto && !ask.writes)
}

/// The handoffs with `task` in them: one read back after a restart counts from the pool's start.
fn tracked<'a>(pool: &'a Pool, task: &LostTask) -> MutexGuard<'a, Handoffs> {
    let mut handoffs = lock(&pool.handoffs);
    if !handoffs.knows(&task.task_id) {
        handoffs.track(
            &task.peer,
            &task.task_id,
            task.epoch,
            task.lease_s,
            task.writer,
            pool.started,
        );
    }
    handoffs
}

/// The pool's answer to the engine.
pub(super) struct Placer {
    pool: Weak<Pool>,
}

impl Placer {
    pub(super) fn new(pool: Weak<Pool>) -> Self {
        Placer { pool }
    }
}

/// Whether the worker of `report` said it runs the shipped profile `name` of `hash`; why not.
fn takes(report: Option<&PoolWorkerReport>, name: &str, hash: &str) -> Result<(), String> {
    let shown = super::plain(name, 100);
    match report.and_then(|report| report.profiles.get(name)) {
        Some(theirs) if theirs == hash => Ok(()),
        Some(_) => Err(format!(
            "the pool worker has another version of the profile {shown}: its closure hash differs"
        )),
        None => Err(format!("the pool worker does not run the profile {shown}")),
    }
}

impl PoolPlacer for Placer {
    fn profiles_on(&self) -> bool {
        self.pool
            .upgrade()
            .is_some_and(|pool| pool.ratio_resume_on())
    }

    fn accepts_profile(&self, worker: &str, name: &str, hash: &str) -> Result<(), String> {
        let pool = self.pool.upgrade().ok_or("this computer is stopping")?;
        let report = pool
            .workers()
            .into_iter()
            .find(|found| found.id == worker)
            .and_then(|found| found.report);
        takes(report.as_ref(), name, hash)
    }

    fn free_in(&self, task: &LostTask) -> Duration {
        self.pool.upgrade().map_or(Duration::ZERO, |pool| {
            tracked(&pool, task).free_in(&task.task_id, Instant::now())
        })
    }

    fn take_back(&self, task: &LostTask) -> Result<(), String> {
        let Some(pool) = self.pool.upgrade() else {
            return Err("this computer is stopping".into());
        };
        let mut handoffs = tracked(&pool, task);
        handoffs.move_to(&task.task_id, "", 0, Instant::now())?;
        handoffs.done(&task.task_id);
        Ok(())
    }

    fn drop_task(&self, task: &LostTask) {
        if let Some(pool) = self.pool.upgrade() {
            tracked(&pool, task).cancel(&task.task_id);
        }
    }

    fn resumes_by_itself(&self, task: &LostTask) -> bool {
        let Some(pool) = self.pool.upgrade() else {
            return false;
        };
        let auto = pool
            .owner
            .upgrade()
            .is_some_and(|daemon| daemon.settings().pool.dispatch.auto);
        let handoffs = tracked(&pool, task);
        let now = Instant::now();
        let free = now + handoffs.free_in(&task.task_id, now);
        handoffs.resumes_by_itself(&task.task_id, auto, free)
    }

    fn offer(&self, ask: RemoteAsk) -> RemoteFuture<'_, Result<Box<dyn RemoteOffer>, String>> {
        let pool = self.pool.clone();
        Box::pin(super::dispatch::offer(pool, ask))
    }

    fn place(&self, ask: &PlaceAsk<'_>) -> Option<Result<Placed, String>> {
        let pool = self.pool.upgrade()?;
        let settings = pool.owner.upgrade()?.settings();
        let dispatch = &settings.pool.dispatch;
        if !wanted(dispatch.auto, ask) {
            return None;
        }
        if ask.writes && dispatch.writers == PoolWriters::Never {
            return Some(Err(
                "pool.dispatch.writers is never, so a subagent that writes stays here".into(),
            ));
        }
        let setting = settings.pool.counts_as_local;
        if ask.confined_local && !pool_counts_as_local(setting, PoolPath::Lan) {
            return Some(Err(
                "it is confined to local models and pool workers do not count as local".into(),
            ));
        }
        let reports = pool.workers();
        let candidates: Vec<Candidate> = pool
            .peers
            .list()
            .into_iter()
            // A confined task never leaves the local network, so not over the relay.
            .filter(|peer| !ask.confined_local || pool.is_local_path(&peer.id, setting))
            .map(|peer| Candidate {
                report: reports
                    .iter()
                    .find(|worker| worker.id == peer.id)
                    .and_then(|worker| worker.report.clone()),
                id: peer.id,
                name: peer.name,
                uses: peer.uses,
            })
            .collect();
        Some(
            choose(&candidates, ask.model, ask.machine).and_then(|chosen| {
                // A worker reached over the relay never counts as local.
                let counts_as_local = pool.is_local_path(&chosen.id, setting);
                if ask.confined_local && !counts_as_local {
                    return Err(
                        "it is confined to local models and this pool worker does not count as \
                         local"
                            .into(),
                    );
                }
                Ok(Placed {
                    id: chosen.id.clone(),
                    name: chosen.name.clone(),
                    counts_as_local,
                })
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worker(name: &str, models: &[&str], free_vram_mb: u64) -> Candidate {
        Candidate {
            id: format!("id-{name}"),
            name: name.into(),
            uses: true,
            report: Some(PoolWorkerReport {
                cpu: "x86_64".into(),
                cpu_cores: 8,
                memory_mb: 32_000,
                gpus: Vec::new(),
                models: models.iter().map(ToString::to_string).collect(),
                load: PoolWorkerLoad::Quiet,
                available: true,
                reason: None,
                offered_models: vec!["m".into()],
                free_vram_mb: Some(free_vram_mb),
                profiles: Default::default(),
            }),
        }
    }

    fn picked(candidates: &[Candidate], pin: Option<&str>) -> Result<String, String> {
        choose(candidates, "m", pin).map(|chosen| chosen.name.clone())
    }

    #[test]
    fn a_loaded_model_wins_over_more_free_memory_and_a_pin_over_both() {
        let pool = [worker("big", &[], 24_000), worker("warm", &["m"], 4_000)];
        assert_eq!(picked(&pool, None).unwrap(), "warm");
        assert_eq!(picked(&pool, Some("big")).unwrap(), "big");
        assert_eq!(picked(&pool, Some("id-big")).unwrap(), "big");
    }

    #[test]
    fn saturated_active_unconnected_and_unused_computers_are_never_chosen() {
        let mut busy = worker("busy", &["m"], 1);
        busy.report.as_mut().unwrap().load = PoolWorkerLoad::Busy;
        let mut active = worker("active", &["m"], 1);
        let report = active.report.as_mut().unwrap();
        report.available = false;
        report.reason = Some("its user is at the keyboard or mouse".into());
        let mut serves = worker("serves", &["m"], 1);
        serves.uses = false;
        let mut away = worker("away", &["m"], 1);
        away.report = None;
        let pool = [busy, active, serves, away];
        assert!(
            picked(&pool, None)
                .unwrap_err()
                .contains("no worker is free")
        );
        for (pin, why) in [
            ("busy", "takes no work"),
            ("active", "keyboard"),
            ("serves", "may not send it work"),
            ("away", "not connected"),
            ("nobody", "no paired computer"),
        ] {
            let said = picked(&pool, Some(pin)).unwrap_err();
            assert!(said.contains(why), "{pin}: {said}");
        }
    }

    #[test]
    fn nothing_moves_unasked_unless_placement_is_automatic_and_the_task_only_reads() {
        let ask = |machine, writes| PlaceAsk {
            model: "m",
            machine,
            writes,
            confined_local: false,
        };
        assert!(!wanted(false, &ask(None, false)));
        assert!(!wanted(true, &ask(None, true)));
        assert!(wanted(true, &ask(None, false)));
        assert!(wanted(false, &ask(Some("desk"), true)));
    }

    #[test]
    fn a_profile_goes_only_to_a_worker_that_reports_its_hash() {
        let mut report = worker("desk", &[], 1).report.unwrap();
        assert!(takes(Some(&report), "user:consul", "c").is_err());
        report.profiles.insert("user:consul".into(), "c".into());
        assert_eq!(takes(Some(&report), "user:consul", "c"), Ok(()));
        let other = takes(Some(&report), "user:consul", "d").unwrap_err();
        assert!(other.contains("closure hash"), "{other}");
        assert!(takes(None, "user:consul", "c").is_err());
    }

    #[test]
    fn an_empty_pool_falls_back_with_a_reason() {
        assert!(picked(&[], None).is_err());
    }
}
