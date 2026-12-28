//! The sessions an agent starts on its own initiative: the daily and concurrent limits, and the
//! slot a start holds.

use chrono::Local;
use imperium_api::time::unix_ms;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{InitiativeBook, Inner, Started, local_day, lock};

impl InitiativeBook {
    /// Takes one of the day's and the moment's session slots, or says which limit is reached.
    /// Nothing is written until a session uses the slot ([`Ticket::commit`]), so a crash between
    /// leaves no record.
    pub(crate) fn begin_start(
        &self,
        agent_id: &str,
        max_per_day: u32,
        max_concurrent: u32,
    ) -> Result<Ticket, String> {
        let today = Local::now().date_naive();
        let book = lock(&self.inner.book);
        let mut live = lock(&self.inner.live);
        if live.forgotten.contains(agent_id) {
            return Err("this agent was deleted".to_string());
        }
        let counter = Arc::clone(live.running.entry(agent_id.to_string()).or_default());
        if counter.load(Ordering::SeqCst) >= usize::try_from(max_concurrent).unwrap_or(usize::MAX) {
            return Err(format!(
                "{max_concurrent} session(s) you started are still running (initiative.max_concurrent); wait for a report"
            ));
        }
        let recorded = book.agents.get(agent_id).map_or(0, |agent| {
            agent
                .started
                .iter()
                .filter(|started| local_day(started.at) == Some(today))
                .count()
        });
        let pending = live.pending.get(agent_id).copied().unwrap_or(0);
        let started_today = recorded.saturating_add(usize::try_from(pending).unwrap_or(0));
        if started_today >= usize::try_from(max_per_day).unwrap_or(usize::MAX) {
            return Err(format!(
                "{max_per_day} session(s) were started on your initiative today (initiative.max_sessions_per_day); suggest the rest with suggest_work"
            ));
        }
        *live.pending.entry(agent_id.to_string()).or_default() += 1;
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Ticket {
            inner: Arc::clone(&self.inner),
            agent_id: agent_id.to_string(),
            counter,
            committed: false,
        })
    }

    /// Sessions started today, recorded and about to be.
    pub fn started_today(&self, agent_id: &str) -> u32 {
        let today = Local::now().date_naive();
        let recorded = self.read(agent_id, |agent| {
            agent
                .started
                .iter()
                .filter(|started| local_day(started.at) == Some(today))
                .count()
        });
        let pending = lock(&self.inner.live)
            .pending
            .get(agent_id)
            .copied()
            .unwrap_or(0);
        u32::try_from(recorded)
            .unwrap_or(u32::MAX)
            .saturating_add(pending)
    }

    /// Sessions the agent started that are still running (or about to).
    pub fn running(&self, agent_id: &str) -> u32 {
        let live = lock(&self.inner.live);
        live.running.get(agent_id).map_or(0, |counter| {
            u32::try_from(counter.load(Ordering::SeqCst)).unwrap_or(u32::MAX)
        })
    }
}

/// Frees a running-session slot when dropped.
#[derive(Debug)]
pub(crate) struct RunningGuard(Arc<AtomicUsize>);

/// Permission to start one session on the agent's own initiative; dropped without
/// [`Ticket::commit`], it gives the slot back.
#[derive(Debug)]
pub(crate) struct Ticket {
    inner: Arc<Inner>,
    agent_id: String,
    counter: Arc<AtomicUsize>,
    committed: bool,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Ticket {
    /// Records the session that used the permission.
    pub(crate) fn commit(mut self, session_id: &str) -> RunningGuard {
        {
            let mut book = lock(&self.inner.book);
            let mut live = lock(&self.inner.live);
            if !live.forgotten.contains(&self.agent_id) {
                book.agents
                    .entry(self.agent_id.clone())
                    .or_default()
                    .started
                    .push(Started {
                        at: unix_ms(),
                        session_id: session_id.to_string(),
                    });
            }
            let pending = live.pending.entry(self.agent_id.clone()).or_default();
            *pending = pending.saturating_sub(1);
            live.sessions.insert(session_id.to_string());
        }
        InitiativeBook::save(&self.inner);
        self.committed = true;
        RunningGuard(Arc::clone(&self.counter))
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut live = lock(&self.inner.live);
        let pending = live.pending.entry(self.agent_id.clone()).or_default();
        *pending = pending.saturating_sub(1);
        drop(live);
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How often a deadline looks at its session.
pub(crate) const TICK: std::time::Duration = std::time::Duration::from_secs(1);
/// The most one look counts, so a machine that slept counts once, not for the whole sleep.
const MAX_STEP: std::time::Duration = std::time::Duration::from_secs(5);
/// The longest gap a run of timed-out reviews grows to.
const MAX_BACKOFF_MS: u64 = 24 * 60 * 60 * 1000;

/// Time a turn has been at work: not asleep, not waiting for the user or for a model.
#[derive(Debug, Default)]
pub(crate) struct ActiveTime(std::time::Duration);

impl ActiveTime {
    /// Counts `elapsed` unless the session was waiting; true once `limit` is used up.
    pub(crate) fn tick(
        &mut self,
        elapsed: std::time::Duration,
        waiting: bool,
        limit: std::time::Duration,
    ) -> bool {
        if !waiting {
            self.0 += elapsed.min(MAX_STEP);
        }
        self.0 >= limit
    }
}

/// Whether the session waits for an approval, an answer, a model or a pause to end.
pub(crate) fn waiting(session: &imperium_engine::Session) -> bool {
    session.is_asking()
        || session.status().0 == imperium_protocol::session::SessionStatus::Paused
        || session.model_call_waits()
}

/// Ends once the session has been at work for `limit`.
pub(crate) async fn run_out(session: &imperium_engine::Session, limit: std::time::Duration) {
    let mut active = ActiveTime::default();
    let mut last = std::time::Instant::now();
    loop {
        tokio::time::sleep(TICK).await;
        let now = std::time::Instant::now();
        if active.tick(now - last, waiting(session), limit) {
            return;
        }
        last = now;
    }
}

/// The review interval after `timeouts` timeouts in a row: doubled for each from the second.
pub(crate) fn backed_off(interval_ms: u64, timeouts: u32) -> u64 {
    if timeouts < 2 {
        return interval_ms;
    }
    interval_ms
        .saturating_mul(1 << (timeouts - 1).min(20))
        .min(MAX_BACKOFF_MS.max(interval_ms))
}

#[cfg(test)]
mod active_time_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_sleep_counts_once_and_waiting_does_not_count() {
        let limit = Duration::from_secs(10);
        let mut active = ActiveTime::default();
        assert!(!active.tick(Duration::from_secs(3600), false, limit));
        assert!(!active.tick(Duration::from_secs(3600), true, limit));
        assert!(active.tick(Duration::from_secs(5), false, limit));
    }

    #[test]
    fn gaps_grow_from_the_second_timeout_up_to_a_day() {
        let hour = 3_600_000;
        assert_eq!(backed_off(hour, 0), hour);
        assert_eq!(backed_off(hour, 1), hour);
        assert_eq!(backed_off(hour, 2), 2 * hour);
        assert_eq!(backed_off(hour, 5), 16 * hour);
        assert_eq!(backed_off(hour, 9), 24 * hour);
    }
}
