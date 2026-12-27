//! The daemon's one admission path for unattended turns: the turn gate
//! ([`crate::admission`]). A turn nobody waits for takes a permit before it runs and keeps it
//! until it ends. The user's own turns never pass through here; what they hold on the local
//! models is reported to the gate instead, so they go first. One local model runs at a time,
//! with the turns that use it side by side while it has free slots.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use imperium_api::{Lane, LaneKind, Load, LoadView, Placement, TicketState, TurnGate, TurnRequest};
use imperium_engine::{TurnTicket, UnattendedTurns};

use crate::DaemonState;
use crate::admission::{Env, Gate, LaneSpec, Machine, Policy, SystemClock};
use crate::scheduler::lease::Lease;

/// How often an agent refused a lease, or a place, asks again.
const RETRY: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
struct Figures {
    view: Option<Arc<dyn LoadView>>,
    /// Slots of the local models turns asked for.
    slots: HashMap<String, u32>,
    /// What the local runtime has loaded: model, slots, placement.
    loaded: Vec<(String, u32, Placement)>,
    /// Local model calls the user's sessions hold.
    interactive: u32,
    /// The video memory local models may take together; `None` when unknown.
    vram_budget: Option<u64>,
    /// What loading each asked-for model would take, for those not loaded.
    estimates: HashMap<String, Placement>,
}

/// The machine as the gate sees it, fed by the load view and the local runtime.
#[derive(Debug, Default)]
struct DaemonMachine(Mutex<Figures>);

impl DaemonMachine {
    fn figures(&self) -> MutexGuard<'_, Figures> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Machine for DaemonMachine {
    fn env(&self, now_ms: u64) -> Env {
        let figures = self.figures();
        let mut env = Env::quiet(now_ms);
        env.load = figures
            .view
            .as_ref()
            .map_or(Load::Quiet, |view| view.level());
        env.vram_budget = figures.vram_budget;
        for (model, slots) in &figures.slots {
            let placement = figures.estimates.get(model).copied();
            env.lanes
                .insert(Lane::local(model), local_spec(*slots, placement));
        }
        for (model, slots, placement) in &figures.loaded {
            let lane = Lane::local(model);
            env.lanes
                .insert(lane.clone(), local_spec(*slots, Some(*placement)));
            env.resident.insert(lane.clone());
            // Which model the user's calls are on is not told apart, so they count on each
            // loaded one.
            if figures.interactive > 0 {
                env.interactive_held
                    .insert(lane.clone(), figures.interactive as usize);
                env.interactive_hold.insert(lane);
            }
        }
        env
    }
}

fn local_spec(slots: u32, placement: Option<Placement>) -> LaneSpec {
    LaneSpec {
        permits: slots.max(1) as usize,
        placement,
    }
}

#[derive(Debug)]
pub(crate) struct UnattendedGate {
    gate: Gate,
    machine: Arc<DaemonMachine>,
    /// The one client of the machine-wide lease ledger, shared with the scheduler.
    pub(crate) lease: Arc<Lease>,
}

impl Default for UnattendedGate {
    fn default() -> Self {
        let machine = Arc::new(DaemonMachine::default());
        UnattendedGate {
            gate: Gate::new(
                Policy::default(),
                Arc::clone(&machine) as Arc<dyn Machine>,
                Arc::new(SystemClock),
            ),
            machine,
            lease: Arc::new(Lease::from_env()),
        }
    }
}

impl UnattendedGate {
    /// Takes the latest figures and decides again. The daemon calls it with every load sample,
    /// at least every 30 s.
    pub(crate) fn observe(
        &self,
        view: Arc<dyn LoadView>,
        loaded: Vec<(String, u32, Placement)>,
        interactive: u32,
    ) {
        {
            let mut figures = self.machine.figures();
            figures.view = Some(view);
            figures.loaded = loaded;
            figures.interactive = interactive;
        }
        self.gate.tick();
    }

    /// The local models turns have asked for.
    pub(crate) fn asked(&self) -> Vec<String> {
        self.machine.figures().slots.keys().cloned().collect()
    }

    /// Takes the memory budget of the local models and what the asked-for ones would take, so
    /// that two models run together only when both fit.
    pub(crate) fn room(&self, vram_budget: Option<u64>, estimates: HashMap<String, Placement>) {
        let mut figures = self.machine.figures();
        figures.vram_budget = vram_budget;
        figures.estimates = estimates;
    }

    /// Why a turn of `origin` waits for its permit, and which origins hold the permits.
    pub(crate) fn waiting(&self, origin: &str) -> Option<String> {
        let snapshot = self.gate.snapshot();
        let ticket = snapshot
            .tickets
            .iter()
            .find(|t| t.origin == origin && t.state == TicketState::Queued)?;
        let holders: Vec<&str> = snapshot
            .tickets
            .iter()
            .filter(|t| t.state == TicketState::Admitted)
            .map(|t| t.origin.as_str())
            .collect();
        let why = ticket.waiting_on.map_or("a place", |on| on.label());
        let held = if holders.is_empty() {
            "the user's sessions".to_string()
        } else {
            holders.join(", ")
        };
        Some(format!(
            "waiting for {} ({why}; held by {held})",
            ticket.lane
        ))
    }

    /// Whether a turn on the local model `model` would have to wait for another to end now.
    pub(crate) fn would_wait(&self, model: &str) -> bool {
        self.gate.snapshot().lanes.iter().any(|status| {
            status.lane.kind == LaneKind::Local
                && if status.lane.key == model {
                    status.running >= status.permits
                } else {
                    status.running > 0
                }
        })
    }

    /// Queues a turn and waits for its permit. `None`: the gate refused or cancelled it.
    async fn admit(&self, request: TurnRequest, slots: u32) -> Option<TurnTicket> {
        if request.lane.kind == LaneKind::Local {
            self.machine
                .figures()
                .slots
                .insert(request.lane.key.clone(), slots);
        }
        let admission = self
            .gate
            .enqueue(request)
            .inspect_err(|error| tracing::warn!(%error, "an unattended turn was refused"))
            .ok()?;
        let permit = admission.wait.await.ok()?;
        Some(Box::new(permit) as TurnTicket)
    }
}

/// One session's turns as the gate sees them.
pub(crate) struct SessionTurns {
    pub(crate) load: Arc<dyn LoadView>,
    pub(crate) gate: Arc<UnattendedGate>,
    pub(crate) session_id: String,
    /// The schedule that started the session, which makes it deferrable.
    pub(crate) schedule: Option<String>,
    /// A person said to run it now: the load does not hold it back.
    pub(crate) run_now: bool,
    /// The daemon, when the session is a workflow run: its agents are admitted one by one.
    pub(crate) workflow: Option<Weak<DaemonState>>,
}

impl SessionTurns {
    fn request(&self, lane: Lane) -> TurnRequest {
        let origin = match &self.schedule {
            Some(id) => format!("schedule:{id}"),
            None => format!("session:{}", self.session_id),
        };
        let request = TurnRequest::new(origin, self.session_id.clone(), lane);
        // Only a schedule's turns wait out the load before they start; other background turns
        // already give way between their model calls.
        if self.schedule.is_none() || self.run_now {
            request.max_defer_ms(0)
        } else {
            request
        }
    }
}

impl UnattendedTurns for SessionTurns {
    fn load(&self) -> Arc<dyn LoadView> {
        Arc::clone(&self.load)
    }

    fn deferrable(&self) -> bool {
        self.schedule.is_some()
    }

    fn admit_agent(
        &self,
        agent_id: &str,
        lane: Lane,
        slots: u32,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<TurnTicket>> + Send>> {
        let Some(state) = self.workflow.clone() else {
            return self.admit(lane, slots);
        };
        let gate = Arc::clone(&self.gate);
        gate.machine
            .figures()
            .view
            .get_or_insert_with(|| Arc::clone(&self.load));
        let run = self.session_id.clone();
        let agent = agent_id.to_string();
        Box::pin(async move {
            let mut waited: Option<String> = None;
            loop {
                let request =
                    TurnRequest::new(format!("workflow:{run}"), run.clone(), lane.clone());
                // Lane first, then the lease; a refused lease gives the lane back.
                let Some(permit) = gate.admit(request, slots).await else {
                    tokio::time::sleep(RETRY).await;
                    continue;
                };
                let state = state.upgrade()?;
                match gate.lease.agent(state.settings().scheduler.hardware_lock) {
                    Ok(lease) => {
                        if waited.is_some() {
                            state.workflow_agent_waits(&run, &agent, None);
                        }
                        return Some(Box::new((permit, lease)) as TurnTicket);
                    }
                    Err(holder) => {
                        drop(permit);
                        if waited.as_ref() != Some(&holder) {
                            state.workflow_agent_waits(&run, &agent, Some(&holder));
                            waited = Some(holder);
                        }
                    }
                }
                drop(state);
                tokio::time::sleep(RETRY).await;
            }
        })
    }

    fn admit(
        &self,
        lane: Lane,
        slots: u32,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<TurnTicket>> + Send>> {
        {
            let mut figures = self.gate.machine.figures();
            figures.view.get_or_insert_with(|| Arc::clone(&self.load));
        }
        let gate = Arc::clone(&self.gate);
        let request = self.request(lane);
        Box::pin(async move { gate.admit(request, slots).await })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::load::ManualLoad;

    fn turns(gate: &Arc<UnattendedGate>, id: &str, schedule: Option<&str>) -> SessionTurns {
        SessionTurns {
            load: ManualLoad::new(Load::Quiet),
            gate: Arc::clone(gate),
            session_id: id.into(),
            workflow: None,
            schedule: schedule.map(str::to_string),
            run_now: false,
        }
    }

    /// Whether a turn would wait. Its ticket is dropped either way.
    async fn waits(turns: &SessionTurns, model: &str, slots: u32) -> bool {
        let admit = turns.admit(Lane::local(model), slots);
        tokio::time::timeout(Duration::from_millis(50), admit)
            .await
            .is_err()
    }

    #[tokio::test]
    async fn one_model_at_a_time_side_by_side_while_slots_are_free() {
        let gate = Arc::new(UnattendedGate::default());
        let one = turns(&gate, "one", None);
        let first = one.admit(Lane::local("a"), 2).await;
        assert!(first.is_some());
        assert!(waits(&one, "b", 2).await);
        let second = turns(&gate, "two", None).admit(Lane::local("a"), 2).await;
        assert!(waits(&one, "a", 2).await);
        drop(first);
        assert!(waits(&one, "b", 2).await);
        drop(second);
        assert!(!waits(&one, "b", 2).await);
    }

    #[tokio::test]
    async fn an_agent_turn_and_a_scheduled_run_share_the_gate_and_the_user_goes_first() {
        let gate = Arc::new(UnattendedGate::default());
        let view: Arc<dyn LoadView> = ManualLoad::new(Load::Quiet);
        let loaded = || vec![("a".to_string(), 1, Placement::default())];
        // The user holds the only slot of the loaded model: nothing unattended starts.
        gate.observe(Arc::clone(&view), loaded(), 1);
        let agent = turns(&gate, "agent", None);
        let schedule = turns(&gate, "run", Some("nightly"));
        assert!(waits(&agent, "a", 1).await);
        assert!(waits(&schedule, "a", 1).await);
        // The user is done: the two take the slot one after the other, neither deadlocks.
        gate.observe(view, loaded(), 0);
        let first = agent.admit(Lane::local("a"), 1).await;
        assert!(first.is_some());
        let next = tokio::spawn(schedule.admit(Lane::local("a"), 1));
        tokio::task::yield_now().await;
        assert!(!next.is_finished());
        drop(first);
        let next = tokio::time::timeout(Duration::from_secs(5), next).await;
        assert!(next.expect("admitted").expect("joined").is_some());
    }

    #[test]
    fn only_a_scheduled_session_is_deferrable_and_waits_out_the_load() {
        let gate = Arc::new(UnattendedGate::default());
        let schedule = turns(&gate, "run", Some("nightly"));
        assert!(schedule.deferrable());
        let request = schedule.request(Lane::remote("p"));
        assert_eq!(request.origin, "schedule:nightly");
        assert_eq!(request.max_defer_ms, None);
        let agent = turns(&gate, "agent", None);
        assert!(!agent.deferrable());
        assert_eq!(agent.request(Lane::local("a")).max_defer_ms, Some(0));
    }

    /// A workflow run's agents (however the run was started, `run_workflow` over MCP included)
    /// take the same gate as other unattended work, so the user's own turns go first.
    #[tokio::test]
    async fn a_workflow_runs_agents_wait_at_the_same_gate() {
        let gate = Arc::new(UnattendedGate::default());
        let view: Arc<dyn LoadView> = ManualLoad::new(Load::Quiet);
        gate.observe(view, vec![("a".to_string(), 1, Placement::default())], 1);
        let mut run = turns(&gate, "run", None);
        run.workflow = Some(Weak::new());
        let agent = run.admit_agent("worker", Lane::local("a"), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), agent)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn two_models_run_together_only_when_both_fit() {
        let gate = Arc::new(UnattendedGate::default());
        let size = |vram| Placement {
            vram_bytes: vram,
            ram_bytes: 0,
        };
        let sizes = HashMap::from([("b".to_string(), size(4)), ("c".to_string(), size(8))]);
        gate.room(Some(10), sizes);
        let view: Arc<dyn LoadView> = ManualLoad::new(Load::Quiet);
        gate.observe(view, vec![("a".to_string(), 1, size(4))], 0);
        let one = turns(&gate, "one", Some("first"));
        let _held = one.admit(Lane::local("a"), 1).await;
        let other = turns(&gate, "two", Some("second"));
        let _fits = other.admit(Lane::local("b"), 1).await;
        let third = turns(&gate, "three", Some("third"));
        let admit = tokio::spawn(third.admit(Lane::local("c"), 1));
        tokio::task::yield_now().await;
        assert!(!admit.is_finished());
        let why = gate.waiting("schedule:third").expect("queued");
        assert!(why.contains("local:c") && why.contains("schedule:first"));
        admit.abort();
    }
}
