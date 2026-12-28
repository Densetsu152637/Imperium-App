//! What this computer knows of the ones it sends work to: whether each is there, how far away it
//! is, and what it last said of itself. All of it is in memory only, and what a computer said is
//! dropped with its channel, so nothing old is shown as if it still held.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local};
use imperium_protocol::methods::{
    PoolPath, PoolRight, PoolWorker, PoolWorkerReport, PoolWorkerState,
};
use tokio::time::Instant;

use super::channel::{BEAT, End, News};
use super::{Pool, lock, plain};

/// The wait before a second attempt to reach a computer; it doubles with each failure.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const MAX_WAIT: Duration = Duration::from_secs(60);
/// A channel that lasted this long worked: what failed before it no longer counts.
const STEADY: Duration = Duration::from_secs(30);

/// How much of a report is kept.
const MAX_GPUS: usize = 16;
const MAX_MODELS: usize = 64;
const MAX_TEXT: usize = 128;

/// What an open channel has told.
#[derive(Default)]
pub(super) struct Live {
    round_trip: Option<Duration>,
    report: Option<PoolWorkerReport>,
}

/// What is known of a computer across its channels.
#[derive(Default)]
pub(super) struct Seen {
    /// Attempts to reach it that failed in a row, and channels that did not last.
    failures: u32,
    last_heard: Option<DateTime<Local>>,
}

/// The writing of reported addresses to disk, at most one in each [`BEAT`] whatever the other
/// computers send.
#[derive(Default)]
pub(super) struct AddressSaves {
    /// One is due and will write whatever is known by then.
    waiting: bool,
    not_before: Option<Instant>,
}

/// How long to wait before the next attempt after `failures` in a row.
fn wait_after(failures: u32) -> Duration {
    match failures {
        0 => Duration::ZERO,
        failures => (FIRST_WAIT * 2_u32.pow((failures - 1).min(6))).min(MAX_WAIT),
    }
}

/// `report` cut to a size worth keeping, its texts fit for a terminal.
fn tidied(mut report: PoolWorkerReport) -> PoolWorkerReport {
    report.cpu = plain(&report.cpu, MAX_TEXT);
    report.gpus.truncate(MAX_GPUS);
    for gpu in &mut report.gpus {
        gpu.name = plain(&gpu.name, MAX_TEXT);
    }
    report.models.truncate(MAX_MODELS);
    for model in &mut report.models {
        *model = plain(model, MAX_TEXT);
    }
    report.offered_models.truncate(MAX_MODELS);
    for model in &mut report.offered_models {
        *model = plain(model, MAX_TEXT);
    }
    report.reason = report.reason.map(|reason| plain(&reason, MAX_TEXT));
    report
        .profiles
        .retain(|name, hash| name.len().max(hash.len()) <= MAX_TEXT);
    report
}

impl Pool {
    /// The computers this one sends work to.
    pub fn workers(&self) -> Vec<PoolWorker> {
        let peers = self.peers.list();
        let channels = lock(&self.channels);
        let seen = lock(&self.seen);
        peers
            .into_iter()
            .filter(|peer| peer.uses)
            .map(|peer| {
                let channel = channels
                    .iter()
                    .find(|channel| channel.peer == peer.id && channel.right == PoolRight::Uses);
                let path = channel.map(|channel| self.path_of(channel.number));
                let live = channel.map(|channel| &channel.live);
                let seen = seen.get(&peer.id);
                let state = if live.is_some() {
                    PoolWorkerState::Connected
                } else if seen.is_some_and(|seen| seen.failures > 0) {
                    PoolWorkerState::Lost
                } else {
                    PoolWorkerState::Connecting
                };
                PoolWorker {
                    state,
                    last_heard: seen
                        .and_then(|seen| seen.last_heard)
                        .map(|at| at.to_rfc3339()),
                    round_trip_us: live
                        .and_then(|live| live.round_trip)
                        .map(|time| u32::try_from(time.as_micros()).unwrap_or(u32::MAX)),
                    report: live.and_then(|live| live.report.clone()),
                    id: peer.id,
                    name: peer.name,
                    path,
                }
            })
            .collect()
    }

    /// The way the channel `number` runs. Called with the list of channels held.
    fn path_of(&self, number: u64) -> PoolPath {
        #[cfg(feature = "pool-relay")]
        if self.is_relayed(number) {
            return PoolPath::Relay;
        }
        #[cfg(not(feature = "pool-relay"))]
        let _ = number;
        PoolPath::Lan
    }

    /// Notes what came over the channel `number`, on which `peer` holds `right` here. Whether it
    /// may say that: only a computer that takes work reports itself.
    pub(super) fn heard(
        self: &Arc<Self>,
        number: u64,
        peer: &str,
        right: PoolRight,
        news: News,
    ) -> bool {
        if right == PoolRight::Serves {
            return matches!(news, News::Heard | News::RoundTrip(_));
        }
        if let News::Addresses(addresses) = &news
            && self.peers.moved(peer, addresses)
        {
            self.save_addresses();
        }
        let mut channels = lock(&self.channels);
        if let Some(channel) = channels.iter_mut().find(|channel| channel.number == number) {
            match news {
                News::RoundTrip(time) => channel.live.round_trip = Some(time),
                News::Report(report) => channel.live.report = Some(tidied(*report)),
                News::Heard | News::Addresses(_) => {}
            }
        }
        lock(&self.seen)
            .entry(peer.to_string())
            .or_default()
            .last_heard = Some(Local::now());
        true
    }

    /// Writes the reported addresses to disk: at once, or a beat after the last time. A daemon
    /// that stops in between starts again with those it wrote last.
    fn save_addresses(self: &Arc<Self>) {
        let not_before = {
            let mut saves = lock(&self.address_saves);
            if saves.waiting {
                return;
            }
            saves.waiting = true;
            saves.not_before
        };
        let pool = Arc::clone(self);
        tokio::spawn(async move {
            if let Some(at) = not_before {
                tokio::time::sleep_until(at).await;
            }
            // Before the records are read, so that a later change asks for another save.
            *lock(&pool.address_saves) = AddressSaves {
                waiting: false,
                not_before: Some(Instant::now() + BEAT),
            };
            let saved = tokio::task::spawn_blocking(move || pool.peers.save_now()).await;
            if let Ok(Err(error)) = saved {
                tracing::warn!(%error, "a paired computer's new address could not be saved");
            }
        });
    }

    /// Counts the loss of a channel to `peer` that was open for `lasted`. One that ended after it
    /// had worked is tried again at once and shown as lost only when that fails; one that fell
    /// silent is lost already.
    pub(super) fn count_loss(&self, peer: &str, end: End, lasted: Duration) {
        let mut seen = lock(&self.seen);
        let seen = seen.entry(peer.to_string()).or_default();
        let steady = lasted >= STEADY;
        if steady {
            seen.failures = 0;
        }
        if !steady || matches!(end, End::Silent) {
            seen.failures = seen.failures.saturating_add(1);
        }
    }

    /// Counts an attempt to reach `peer` that failed.
    pub(super) fn count_failure(&self, peer: &str) {
        let mut seen = lock(&self.seen);
        let seen = seen.entry(peer.to_string()).or_default();
        seen.failures = seen.failures.saturating_add(1);
    }

    /// `peer` was paired anew: what failed before does not count.
    pub(super) fn forget_failures(&self, peer: &str) {
        lock(&self.seen).remove(peer);
    }

    /// How long to wait before the next attempt to reach `peer`.
    pub(super) fn wait_to_reach(&self, peer: &str) -> Duration {
        wait_after(lock(&self.seen).get(peer).map_or(0, |seen| seen.failures))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_doubles_up_to_a_minute() {
        let waits: Vec<u64> = [0, 1, 2, 3, 6, 7, 8, u32::MAX]
            .map(|failures| wait_after(failures).as_secs())
            .to_vec();
        assert_eq!(waits, [0, 1, 2, 4, 32, 60, 60, 60]);
    }
}
