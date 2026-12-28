//! What the book keeps about a review in flight: its state, the issues it was shown, the reports it
//! waits for and the user's chat.

use imperium_api::time::unix_ms;
use imperium_protocol::initiative::Initiative;
use std::collections::HashSet;

use super::Taken;
use super::{InitiativeBook, REPORT_GRACE_MS, Report, Review, lock};

/// Marked conversations kept per agent; an agent has one chat and one review session at a time.
const MAX_MARKED_SESSIONS: usize = 32;

impl InitiativeBook {
    /// Starts a review; false when one is already running.
    pub(crate) fn begin_review(&self, agent_id: &str, review: Review) -> bool {
        let mut live = lock(&self.inner.live);
        if live.reviews.contains_key(agent_id) {
            return false;
        }
        live.reviews.insert(agent_id.to_string(), review);
        true
    }

    /// Notes a session that runs a review.
    pub(crate) fn note_review_session(&self, id: &str) {
        lock(&self.inner.live)
            .review_sessions
            .insert(id.to_string());
    }

    /// The agent whose review is running in session `id`.
    pub(crate) fn reviewing_in(&self, id: &str) -> Option<String> {
        lock(&self.inner.live)
            .reviews
            .iter()
            .find(|(_, review)| review.session_id == id)
            .map(|(agent_id, _)| agent_id.clone())
    }

    /// Whether the session ran, or runs, a review.
    pub(crate) fn is_review_session(&self, id: &str) -> bool {
        lock(&self.inner.live).review_sessions.contains(id)
    }

    /// Ends a review, handing it back to say how.
    pub(crate) fn take_review(&self, agent_id: &str) -> Option<Review> {
        let mut live = lock(&self.inner.live);
        live.forge.remove(agent_id);
        live.reviews.remove(agent_id)
    }

    /// Notes the issues and pull requests the running review was shown.
    pub(crate) fn set_forge_refs(&self, agent_id: &str, refs: HashSet<String>) {
        let mut live = lock(&self.inner.live);
        if live.reviews.contains_key(agent_id) {
            live.forge.insert(agent_id.to_string(), refs);
        }
    }

    /// Whether the running review was shown issues or pull requests (even none that passed the
    /// filters), or read back a suggestion written from them: text other people wrote is then
    /// in its context.
    pub(crate) fn forge_shown(&self, agent_id: &str) -> bool {
        if lock(&self.inner.live).forge.contains_key(agent_id) {
            return true;
        }
        self.read(agent_id, |agent| {
            agent
                .review_session
                .as_ref()
                .is_some_and(|session| agent.read_forge_sessions.contains(session))
        })
    }

    /// Whether `session`'s conversation has read back a suggestion written from forge text.
    pub(crate) fn session_read_forge(&self, agent_id: &str, session: &str) -> bool {
        self.read(agent_id, |agent| {
            agent
                .read_forge_sessions
                .iter()
                .any(|known| known == session)
        })
    }

    /// Notes that `session` is reading suggestion `id` back: one that may have been written
    /// from forge text puts that text in front of it.
    pub(crate) fn read_back(&self, agent_id: &str, id: &str, session: &str) {
        if !self.suggested_from_forge(agent_id, id) || self.session_read_forge(agent_id, session) {
            return;
        }
        self.change(agent_id, |agent| {
            agent.read_forge_sessions.push(session.to_string());
            let extra = agent
                .read_forge_sessions
                .len()
                .saturating_sub(MAX_MARKED_SESSIONS);
            agent.read_forge_sessions.drain(..extra);
        });
    }

    /// Whether `source` is an issue or pull request the running review showed the agent
    /// (`owner/name#12`, any letter case).
    pub(crate) fn is_forge_ref(&self, agent_id: &str, source: &str) -> bool {
        let source = source.trim().to_lowercase();
        lock(&self.inner.live)
            .forge
            .get(agent_id)
            .is_some_and(|refs| refs.iter().any(|known| known.to_lowercase() == source))
    }

    /// The mode a running review has (`suggest` or `act`).
    pub(crate) fn review_mode(&self, agent_id: &str) -> Option<Initiative> {
        lock(&self.inner.live)
            .reviews
            .get(agent_id)
            .map(|review| review.mode)
    }

    /// Whether a review is in flight for the agent.
    pub(crate) fn is_reviewing(&self, agent_id: &str) -> bool {
        lock(&self.inner.live).reviews.contains_key(agent_id)
    }

    /// Whether the review's own turn has started.
    pub(crate) fn review_started(&self, agent_id: &str) -> bool {
        lock(&self.inner.live)
            .reviews
            .get(agent_id)
            .is_some_and(|review| review.started)
    }

    /// Notes that the review's own turn has started.
    pub(super) fn mark_review_started(&self, agent_id: &str) {
        if let Some(review) = lock(&self.inner.live).reviews.get_mut(agent_id) {
            review.started = true;
        }
    }

    /// Adds what the agent says in the review's own turn to the review's reply.
    /// The message the agent's latest review was asked with, to find its turn in the history.
    pub(super) fn set_review_sent(&self, agent_id: &str, message: &str) {
        lock(&self.inner.live)
            .sent
            .insert(agent_id.to_string(), message.to_string());
    }

    pub(super) fn review_sent(&self, agent_id: &str) -> Option<String> {
        lock(&self.inner.live).sent.get(agent_id).cloned()
    }

    /// Replaces the review's reply with the one read back from the history.
    pub(super) fn set_review_text(&self, agent_id: &str, text: String) {
        if let Some(review) = lock(&self.inner.live).reviews.get_mut(agent_id) {
            review.reply.clear();
        }
        self.push_review_text(agent_id, &text);
    }

    pub(super) fn push_review_text(&self, agent_id: &str, text: &str) {
        if let Some(review) = lock(&self.inner.live).reviews.get_mut(agent_id)
            && review.started
        {
            review.reply.push_str(text);
        }
    }

    /// Whether `id` is a session started on an agent's own initiative.
    pub(crate) fn is_initiative_session(&self, id: &str) -> bool {
        lock(&self.inner.live).sessions.contains(id)
    }

    /// Notes the id of a report the daemon is about to send the agent. The agent's turn on the
    /// message with that id is a follow-up: it follows the initiative limits. The note is made
    /// before the message is sent and kept (on disk too) until the message is answered.
    pub(crate) fn register_report(&self, agent_id: &str, message_id: &str) {
        if self.gone(agent_id) {
            return;
        }
        self.change(agent_id, |agent| {
            agent.reports.push(Report {
                message_id: message_id.to_string(),
                at: unix_ms(),
            });
        });
    }

    /// Whether the message with this id is a report the daemon sent the agent.
    pub(crate) fn is_report(&self, agent_id: &str, message_id: &str) -> bool {
        self.read(agent_id, |agent| {
            agent
                .reports
                .iter()
                .any(|report| report.message_id == message_id)
        })
    }

    /// Forgets the reports that were answered: those neither in `keep` (the agent's queue and
    /// the message it is handling) nor registered within the grace period.
    pub(super) fn keep_reports(&self, agent_id: &str, keep: &[String]) {
        let now = unix_ms();
        let changed = {
            let mut book = lock(&self.inner.book);
            book.agents.get_mut(agent_id).is_some_and(|agent| {
                let before = agent.reports.len();
                agent.reports.retain(|report| {
                    keep.contains(&report.message_id)
                        || now.saturating_sub(report.at) < REPORT_GRACE_MS
                });
                agent.reports.len() != before
            })
        };
        if changed {
            Self::save(&self.inner);
        }
    }

    /// Notes (or clears) the session a review is in flight on.
    pub(super) fn set_review_marker(&self, agent_id: &str, session_id: Option<&str>) {
        if self.gone(agent_id) {
            return;
        }
        self.change(agent_id, |agent| {
            agent.review_session = session_id.map(str::to_string);
        });
    }

    /// The session the written-down review marker names, if the agent has one.
    pub(super) fn review_marker(&self, agent_id: &str) -> Option<String> {
        self.read(agent_id, |agent| agent.review_session.clone())
    }

    /// Notes that the user talked to the agent.
    pub(super) fn note_user_chat(&self, agent_id: &str, at: u64) {
        lock(&self.inner.live)
            .chats
            .insert(agent_id.to_string(), at);
    }

    /// Whether the user talked to the agent in the last `within_ms`.
    pub(crate) fn chatted_within(&self, agent_id: &str, within_ms: u64) -> bool {
        lock(&self.inner.live)
            .chats
            .get(agent_id)
            .is_some_and(|at| unix_ms().saturating_sub(*at) < within_ms)
    }

    /// How many reviews in a row ran over their limit.
    pub(crate) fn timeouts(&self, agent_id: &str) -> u32 {
        self.snapshot(agent_id).timeouts
    }

    /// Counts one more, and says how many that makes.
    pub(crate) fn note_timeout(&self, agent_id: &str) -> u32 {
        if !self.gone(agent_id) {
            self.change(agent_id, |agent| {
                agent.timeouts = agent.timeouts.saturating_add(1);
            });
        }
        self.timeouts(agent_id)
    }

    /// Records how a review ended. Nothing is written for an agent that was deleted.
    pub(crate) fn finish_review(
        &self,
        agent_id: &str,
        at: u64,
        digest_attempted: bool,
        error: Option<String>,
    ) {
        if self.gone(agent_id) {
            return;
        }
        self.change(agent_id, |agent| {
            agent.last_review_at = Some(at);
            if digest_attempted {
                agent.last_digest_at = Some(at);
            }
            if error.is_none() {
                agent.timeouts = 0;
            }
            agent.last_error = error;
        });
    }

    /// Makes the agent's next review (and reminder) a full interval away from `at` (after `act` is
    /// turned on).
    pub(crate) fn postpone_review(&self, agent_id: &str, at: u64) {
        if self.gone(agent_id) {
            return;
        }
        self.change(agent_id, |agent| {
            agent.last_review_at = Some(at);
            agent.last_digest_at = Some(at);
        });
    }
}

impl InitiativeBook {
    fn slots(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Option<String>>> {
        self.inner
            .slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn slots_taken(&self) -> usize {
        self.slots().len()
    }

    pub(super) fn take_slot(&self, agent_id: &str, model: Option<String>, limit: usize) -> Taken {
        let mut slots = self.slots();
        if slots.contains_key(agent_id) {
            return Taken::InFlight;
        }
        if slots.len() >= limit {
            return Taken::Full;
        }
        if model.is_some()
            && slots
                .values()
                .flatten()
                .any(|held| Some(held) != model.as_ref())
        {
            return Taken::OtherModel;
        }
        slots.insert(agent_id.to_string(), model);
        Taken::Yes
    }

    pub(super) fn free_slot(&self, agent_id: &str) {
        self.slots().remove(agent_id);
    }
}

#[cfg(test)]
mod slot_tests {
    use super::*;

    #[test]
    fn reviews_on_different_local_models_take_turns() {
        let folder = tempfile::tempdir().unwrap();
        let book = InitiativeBook::load(folder.path().join("initiative.json"));
        let model = |name: &str| Some(name.to_string());
        assert_eq!(book.take_slot("a", model("x"), 3), Taken::Yes);
        assert_eq!(book.take_slot("b", model("y"), 3), Taken::OtherModel);
        assert_eq!(book.take_slot("c", model("x"), 3), Taken::Yes);
        assert_eq!(book.take_slot("a", None, 3), Taken::InFlight);
        assert_eq!(book.take_slot("d", None, 2), Taken::Full);
        book.free_slot("a");
        book.free_slot("c");
        assert_eq!(book.take_slot("b", model("y"), 3), Taken::Yes);
    }
}
