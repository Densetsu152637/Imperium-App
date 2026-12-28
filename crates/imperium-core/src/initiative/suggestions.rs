//! The suggestions and digests a review records.

use imperium_api::time::unix_ms;
use imperium_protocol::initiative::{DigestItem, SuggestionStatus, WorkDigest, WorkSuggestion};
use std::collections::HashSet;

use super::{
    AgentBook, DAY_MS, InitiativeBook, KEEP_CLOSED, KEEP_OPEN, REPEAT_AFTER_MS, lock, normal,
};

impl InitiativeBook {
    /// Adds a suggestion during a review. Refused outside one, when the review has made its
    /// share, or when the same work was suggested lately.
    pub(crate) fn add_suggestion(
        &self,
        agent_id: &str,
        title: String,
        prompt: String,
        reason: String,
        source: String,
    ) -> Result<WorkSuggestion, String> {
        self.take_share(agent_id)?;
        let now = unix_ms();
        // Asked first: the book's change holds another lock.
        let forge = self.forge_shown(agent_id);
        let result = self.change(agent_id, |agent| {
            let added = record_suggestion(agent, now, title, prompt, reason, source)?;
            let kept: Vec<&String> = agent.suggestions.iter().map(|s| &s.id).collect();
            agent.own_suggestions.retain(|id| kept.contains(&id));
            if !forge {
                agent.own_suggestions.insert(added.id.clone());
            }
            Ok(added)
        });
        if result.is_err() {
            // It was not added after all: give the review its share back.
            if let Some(review) = lock(&self.inner.live).reviews.get_mut(agent_id) {
                review.added = review.added.saturating_sub(1);
            }
        }
        result
    }

    /// Takes one of the review's suggestions, or says why it may make no more.
    fn take_share(&self, agent_id: &str) -> Result<(), String> {
        let mut live = lock(&self.inner.live);
        if live.forgotten.contains(agent_id) {
            return Err("this agent was deleted".to_string());
        }
        let review = live.reviews.get_mut(agent_id).ok_or_else(|| {
            "no initiative review is running; suggest work only when the daemon asks for a review"
                .to_string()
        })?;
        if review.added >= review.max_suggestions {
            return Err(format!(
                "this review may make {} suggestions and has; stop here",
                review.max_suggestions
            ));
        }
        review.added += 1;
        Ok(())
    }

    /// Keeps the work-left reminder a review gives. Refused outside a review.
    pub(crate) fn set_digest(
        &self,
        agent_id: &str,
        summary: String,
        items: Vec<DigestItem>,
    ) -> Result<(), String> {
        {
            let mut live = lock(&self.inner.live);
            if live.forgotten.contains(agent_id) {
                return Err("this agent was deleted".to_string());
            }
            let review = live.reviews.get_mut(agent_id).ok_or_else(|| {
                "no initiative review is running; send a reminder only when the daemon asks for one"
                    .to_string()
            })?;
            review.digest_given = true;
        }
        let own = !self.forge_shown(agent_id);
        self.change(agent_id, |agent| {
            agent.own_digest = own;
            agent.digest = Some(WorkDigest {
                created_at: unix_ms(),
                summary,
                items,
            });
        });
        Ok(())
    }

    /// The sources of every suggestion kept for the agent, open or handled.
    pub(crate) fn sources(&self, agent_id: &str) -> HashSet<String> {
        self.read(agent_id, |book| {
            book.suggestions.iter().map(|s| s.source.clone()).collect()
        })
    }

    /// The suggestion with this id, open or handled.
    pub(crate) fn suggestion(&self, agent_id: &str, id: &str) -> Option<WorkSuggestion> {
        self.read(agent_id, |agent| {
            agent.suggestions.iter().find(|s| s.id == id).cloned()
        })
    }

    /// Marks an open suggestion started or dismissed; false when it is not open.
    pub(crate) fn close_suggestion(
        &self,
        agent_id: &str,
        id: &str,
        status: SuggestionStatus,
        session_id: Option<String>,
    ) -> bool {
        self.change(agent_id, |agent| {
            match agent
                .suggestions
                .iter_mut()
                .find(|s| s.id == id && s.status == SuggestionStatus::Open)
            {
                Some(suggestion) => {
                    suggestion.status = status;
                    suggestion.session_id = session_id;
                    true
                }
                None => false,
            }
        })
    }
}

/// Keeps the open suggestions and the latest handled ones.
pub(super) fn prune(suggestions: &mut Vec<WorkSuggestion>, now: u64) {
    let mut closed = 0;
    let mut keep = Vec::new();
    for suggestion in suggestions.iter().rev() {
        if suggestion.status != SuggestionStatus::Open {
            closed += 1;
            if closed > KEEP_CLOSED || now.saturating_sub(suggestion.created_at) > 30 * DAY_MS {
                continue;
            }
        }
        keep.push(suggestion.clone());
    }
    keep.reverse();
    *suggestions = keep;
}

impl InitiativeBook {
    /// Whether suggestion `id` is kept from a turn of the agent: one written from forge text,
    /// in an initiative turn that is not the review that read that text.
    pub(crate) fn withheld_from(&self, agent_id: &str, id: &str, initiative_turn: bool) -> bool {
        self.suggested_from_forge(agent_id, id) && !self.forge_shown(agent_id) && initiative_turn
    }

    /// Whether suggestion `id` may have been written from forge text: any not recorded as
    /// the agent's own, one kept from before that record included.
    pub(crate) fn suggested_from_forge(&self, agent_id: &str, id: &str) -> bool {
        !self.snapshot(agent_id).own_suggestions.contains(id)
    }
}

/// Adds the suggestion to the agent's book unless the same work is open or was handled lately,
/// or too many wait for the user.
fn record_suggestion(
    agent: &mut AgentBook,
    now: u64,
    title: String,
    prompt: String,
    reason: String,
    source: String,
) -> Result<WorkSuggestion, String> {
    let key = normal(&title);
    let repeated = agent.suggestions.iter().any(|known| {
        normal(&known.title) == key
            && (known.status == SuggestionStatus::Open
                || now.saturating_sub(known.created_at) < REPEAT_AFTER_MS)
    });
    if repeated {
        return Err(format!("{title:?} was suggested already; do not repeat it"));
    }
    if agent
        .suggestions
        .iter()
        .filter(|s| s.status == SuggestionStatus::Open)
        .count()
        >= KEEP_OPEN
    {
        return Err(format!(
            "{KEEP_OPEN} suggestions are waiting for the user; add no more until some are handled"
        ));
    }
    let suggestion = WorkSuggestion {
        id: format!("s{now}-{}", agent.suggestions.len()),
        title,
        prompt,
        reason,
        source,
        created_at: now,
        status: SuggestionStatus::Open,
        session_id: None,
    };
    agent.suggestions.push(suggestion.clone());
    prune(&mut agent.suggestions, now);
    Ok(suggestion)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(agent: &mut AgentBook, now: u64, title: &str) -> Result<WorkSuggestion, String> {
        record_suggestion(
            agent,
            now,
            title.into(),
            "do it".into(),
            "why".into(),
            "PLAN.md".into(),
        )
    }

    #[test]
    fn a_suggestion_recorded_as_own_is_still_own_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t1.json");
        let mut agent = AgentBook::default();
        agent.own_suggestions.insert("s1-0".into());
        std::fs::write(&file, serde_json::to_vec(&agent).unwrap()).unwrap();
        let read: AgentBook = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(read.own_suggestions.contains("s1-0"));
    }

    #[test]
    fn a_suggestion_gets_an_id_from_the_time_and_the_count() {
        let mut agent = AgentBook::default();
        let first = add(&mut agent, 100, "Tidy").unwrap();
        assert_eq!(first.id, "s100-0");
        assert_eq!(first.status, SuggestionStatus::Open);
        assert_eq!(first.created_at, 100);
        assert_eq!(first.session_id, None);
        assert_eq!(add(&mut agent, 101, "Other").unwrap().id, "s101-1");
        assert_eq!(agent.suggestions.len(), 2);
    }

    #[test]
    fn a_repeat_is_refused_while_open_and_for_a_week_after_it_was_handled() {
        let mut agent = AgentBook::default();
        add(&mut agent, 100, "Tidy the roadmap").unwrap();
        assert_eq!(
            add(&mut agent, 200, "tidy  THE roadmap!").unwrap_err(),
            "\"tidy  THE roadmap!\" was suggested already; do not repeat it"
        );
        agent.suggestions[0].status = SuggestionStatus::Dismissed;
        assert!(add(&mut agent, 100 + REPEAT_AFTER_MS - 1, "Tidy the roadmap").is_err());
        assert!(add(&mut agent, 100 + REPEAT_AFTER_MS, "Tidy the roadmap").is_ok());
    }

    #[test]
    fn no_more_than_the_open_limit_wait_for_the_user() {
        let mut agent = AgentBook::default();
        for n in 0..KEEP_OPEN {
            add(&mut agent, 100, &format!("work {n}")).unwrap();
        }
        assert_eq!(
            add(&mut agent, 100, "one more").unwrap_err(),
            "12 suggestions are waiting for the user; add no more until some are handled"
        );
        assert_eq!(agent.suggestions.len(), KEEP_OPEN);
    }
}
