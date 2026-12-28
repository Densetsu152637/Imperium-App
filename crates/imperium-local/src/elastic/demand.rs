//! What the calls of models with a balanced pool need, kept across their restarts and unloads.

use std::collections::HashMap;
use std::time::Duration;

use imperium_api::holder_session;
use tokio::time::Instant;

use super::REMEMBER_POOL_FOR;

/// What balanced models' pools are sized by. Needs, crowds and failed sizes are forgotten after
/// [`REMEMBER_POOL_FOR`]; when a pool last moved while idle stays until the daemon restarts.
#[derive(Debug, Default)]
pub(crate) struct BalancedDemand {
    /// Per model and agent, the most tokens one of its calls needed.
    needs: HashMap<(String, String), (u32, Instant)>,
    /// Per model, the most tokens wanted at once.
    crowds: HashMap<String, (u32, Instant)>,
    /// Per model, when its pool was last resized while idle.
    moved: HashMap<String, Instant>,
    /// Per model, the largest pool it is started with since a larger one did not start.
    caps: HashMap<String, (u32, Instant)>,
    /// Per model, the pool it last ran with.
    worked: HashMap<String, u32>,
}

fn live(&(tokens, at): &(u32, Instant)) -> Option<u32> {
    (at.elapsed() < REMEMBER_POOL_FOR).then_some(tokens)
}

/// Keeps the largest of what is remembered and `tokens`, with the time the largest was seen.
fn keep_largest(kept: &mut (u32, Instant), tokens: u32) {
    if live(kept).is_none_or(|most| tokens >= most) {
        *kept = (tokens, Instant::now());
    }
}

impl BalancedDemand {
    /// A call of `agent` to `model` needs `tokens`.
    pub(crate) fn needed(&mut self, model: &str, agent: &str, tokens: u32) {
        self.needs.retain(|_, need| live(need).is_some());
        let key = (model.to_string(), agent.to_string());
        let kept = self.needs.entry(key).or_insert((0, Instant::now()));
        keep_largest(kept, tokens);
    }

    /// The largest call of `model` still remembered; 0 when there is none.
    pub(crate) fn need(&self, model: &str) -> u32 {
        self.needs
            .iter()
            .filter(|((id, _), _)| id == model)
            .filter_map(|(_, need)| live(need))
            .max()
            .unwrap_or(0)
    }

    /// The agents of `session` need nothing any more.
    pub(crate) fn end_session(&mut self, session: &str) {
        self.needs
            .retain(|(_, agent), _| holder_session(agent) != session);
    }

    /// The calls of `model` running and waiting want `tokens` together.
    pub(crate) fn crowded(&mut self, model: &str, tokens: u32) {
        let kept = self
            .crowds
            .entry(model.to_string())
            .or_insert((0, Instant::now()));
        keep_largest(kept, tokens);
    }

    /// The most tokens wanted at once of `model` lately.
    pub(crate) fn crowd(&self, model: &str) -> u32 {
        self.crowds.get(model).and_then(live).unwrap_or(0)
    }

    /// The pool of `model` is resized while it is idle.
    pub(crate) fn move_idle(&mut self, model: &str) {
        self.moved.insert(model.to_string(), Instant::now());
    }

    pub(crate) fn moved_ago(&self, model: &str) -> Option<Duration> {
        self.moved.get(model).map(Instant::elapsed)
    }

    /// A server of `model` runs with a pool of `tokens`.
    pub(crate) fn runs_with(&mut self, model: &str, tokens: u32) {
        self.worked.insert(model.to_string(), tokens);
    }

    /// A server of `model` did not start with a pool of `failed` tokens: it is started with at
    /// most the pool it last ran with, or `start` when that was no smaller. The pool to start
    /// instead; `None` when `failed` was the least there is.
    pub(crate) fn fall_back(&mut self, model: &str, failed: u32, start: u32) -> Option<u32> {
        let cap = [self.worked.get(model).copied(), Some(start)]
            .into_iter()
            .flatten()
            .find(|&tokens| tokens < failed)?;
        self.caps.insert(model.to_string(), (cap, Instant::now()));
        Some(cap)
    }

    /// The largest pool `model` may be started with, when a larger one did not start lately.
    pub(crate) fn cap(&self, model: &str) -> Option<u32> {
        self.caps.get(model).and_then(live)
    }

    /// Forgets the failed starts of the models `keep` does not name: their settings or files
    /// changed.
    pub(crate) fn retain_caps(&mut self, keep: impl Fn(&str) -> bool) {
        self.caps.retain(|model, _| keep(model));
        self.worked.retain(|model, _| keep(model));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_largest_need_of_the_hour_is_kept_until_its_session_ends() {
        let mut demand = BalancedDemand::default();
        demand.needed("m", "s/root", 200_000);
        demand.needed("m", "t/root", 40_000);
        demand.needed("n", "s/root", 300_000);
        tokio::time::advance(Duration::from_secs(1_800)).await;
        // A compaction lowers it late, never early.
        demand.needed("m", "s/root", 30_000);
        assert_eq!(demand.need("m"), 200_000);
        demand.end_session("s");
        assert_eq!((demand.need("m"), demand.need("n")), (40_000, 0));
        demand.crowded("m", 90_000);
        tokio::time::advance(REMEMBER_POOL_FOR).await;
        assert_eq!((demand.need("m"), demand.crowd("m")), (0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_pool_falls_back_to_the_last_that_ran_then_to_the_start() {
        let mut demand = BalancedDemand::default();
        assert_eq!(demand.fall_back("m", 266_000, 137_000), Some(137_000));
        demand.runs_with("m", 180_000);
        assert_eq!(demand.fall_back("m", 266_000, 137_000), Some(180_000));
        assert_eq!(demand.cap("m"), Some(180_000));
        // The last pool that ran does not start any more either.
        assert_eq!(demand.fall_back("m", 180_000, 137_000), Some(137_000));
        assert_eq!(demand.fall_back("m", 137_000, 137_000), None);
        tokio::time::advance(REMEMBER_POOL_FOR).await;
        assert_eq!(demand.cap("m"), None, "tried again after an hour");
    }
}
