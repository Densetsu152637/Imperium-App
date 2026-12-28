//! The units still running, for the daemon's watchdog and its resource monitor.
//!
//! The registry holds weak references only: it keeps no unit alive, and it does not keep a
//! dropped [`Unit`](crate::Unit) from stopping (its stop channel is held weakly).

use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use tokio::sync::{mpsc, watch};

use crate::{Class, Ending, Limits, UnitSpec, Usage, backend, lock};

/// A unit that still has something running.
#[derive(Clone, Debug)]
pub struct LiveUnit {
    /// Stable while the unit lives; what [`Limits::stop_unit`] takes.
    pub id: u64,
    pub class: Class,
    pub session: Option<String>,
    /// The cleaned description the unit was started with.
    pub label: String,
    pub usage: Usage,
    /// The unit's own memory cap; `None` when it has none or it is not known here.
    pub memory_cap_bytes: Option<u64>,
    /// A background command's unit (or an agent's terminal).
    pub background: bool,
    /// The main process ended and processes it started still run.
    pub lingering: bool,
}

#[derive(Default)]
pub(crate) struct Registry {
    next: AtomicU64,
    units: Mutex<Vec<Tracked>>,
}

struct Tracked {
    id: u64,
    class: Class,
    session: Option<String>,
    label: String,
    memory_cap_bytes: Option<u64>,
    background: Arc<AtomicBool>,
    os: Weak<backend::UnitOs>,
    stop: mpsc::WeakUnboundedSender<()>,
    ended: watch::Receiver<Option<Ending>>,
    finished: watch::Receiver<Option<Ending>>,
}

impl Tracked {
    fn live(&self) -> bool {
        self.finished.borrow().is_none() && self.os.strong_count() > 0
    }
}

/// A unit that is being set up, registered once its process has started.
pub(crate) struct Pending {
    registry: Arc<Registry>,
    class: Class,
    /// The session the caller named (the aggregate's key).
    session: Option<String>,
    label: String,
    memory_cap_bytes: Option<u64>,
}

impl Pending {
    /// Records the started unit and returns its "background" switch.
    pub(crate) fn register(
        self,
        os: &Arc<backend::UnitOs>,
        stop: &mpsc::UnboundedSender<()>,
        ended: &watch::Receiver<Option<Ending>>,
        finished: &watch::Receiver<Option<Ending>>,
    ) -> Arc<AtomicBool> {
        let background = Arc::new(AtomicBool::new(false));
        let tracked = Tracked {
            id: self.registry.next.fetch_add(1, Ordering::Relaxed),
            class: self.class,
            session: self.session,
            label: self.label,
            memory_cap_bytes: self.memory_cap_bytes,
            background: Arc::clone(&background),
            os: Arc::downgrade(os),
            stop: stop.downgrade(),
            ended: ended.clone(),
            finished: finished.clone(),
        };
        let mut units = lock(&self.registry.units);
        units.retain(Tracked::live);
        units.push(tracked);
        background
    }
}

impl Limits {
    pub(crate) fn track(&self, spec: &UnitSpec) -> Pending {
        Pending {
            registry: Arc::clone(&self.registry),
            class: spec.class,
            session: spec.session.clone(),
            label: spec.label.clone(),
            memory_cap_bytes: spec.caps.memory_bytes,
        }
    }

    /// Every unit that still runs something, with its use now: the units started here and the
    /// adopted ones that have caps. A gated terminal is never listed (S2).
    #[must_use]
    pub fn live_units(&self) -> Vec<LiveUnit> {
        let mut live: Vec<LiveUnit> = {
            let mut units = lock(&self.registry.units);
            units.retain(Tracked::live);
            units
                .iter()
                .filter_map(|unit| {
                    let os = unit.os.upgrade()?;
                    Some(LiveUnit {
                        id: unit.id,
                        class: unit.class,
                        session: unit.session.clone(),
                        label: unit.label.clone(),
                        usage: os.usage(),
                        memory_cap_bytes: unit.memory_cap_bytes,
                        background: unit.background.load(Ordering::SeqCst),
                        lingering: unit.ended.borrow().is_some(),
                    })
                })
                .collect()
        };
        live.extend(
            lock(&self.adopted)
                .iter()
                .filter_map(Weak::upgrade)
                .filter_map(|unit| unit.live()),
        );
        live
    }

    /// Stops the whole tree of the unit [`Limits::live_units`] listed as `id`; `false` when it
    /// is gone.
    pub fn stop_unit(&self, id: u64) -> bool {
        let stop = lock(&self.registry.units)
            .iter()
            .find(|unit| unit.id == id)
            .and_then(|unit| unit.stop.upgrade());
        if let Some(stop) = stop {
            return stop.send(()).is_ok();
        }
        let adopted = lock(&self.adopted)
            .iter()
            .filter_map(Weak::upgrade)
            .find(|unit| unit.id() == id);
        let Some(unit) = adopted else {
            return false;
        };
        unit.stop_unit();
        true
    }
}
