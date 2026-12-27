//! `agents.status_list`: what a paired phone sees of the persistent agents. It carries no role
//! text, permissions or folder paths. The method is declared here, beside its only server.

use crate::DaemonState;
use imperium_protocol::agents::{PersistentAgentState, PersistentAgentStatus};
use imperium_protocol::initiative::{InitiativeRef, SuggestionStatus};
use imperium_protocol::methods::Method;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug)]
pub(crate) struct AgentsStatusList;

impl Method for AgentsStatusList {
    const NAME: &'static str = "agents.status_list";
    type Params = Params;
    type Result = ListResult;
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Params {}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ListResult {
    pub(crate) agents: Vec<Row>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Row {
    pub(crate) id: String,
    pub(crate) environment_id: String,
    pub(crate) environment_name: String,
    pub(crate) name: String,
    pub(crate) status: PersistentAgentState,
    pub(crate) reason: Option<String>,
    pub(crate) warning: Option<String>,
    pub(crate) suggestions: Vec<Suggestion>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Suggestion {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) reason: String,
}

/// `text` with every word that looks like a path on this computer replaced.
fn without_paths(text: &str) -> String {
    let path = |word: &str| {
        let word = word.trim_start_matches(|c: char| "\"'`([<".contains(c));
        word.starts_with('/')
            || word.starts_with("~/")
            || word.contains('\\')
            || word.get(1..3) == Some(":/")
    };
    text.split(' ')
        .map(|word| if path(word) { "[path]" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The status as a phone gets it: a start error is the computer's business (it can name folders).
fn shown(status: PersistentAgentStatus) -> (PersistentAgentState, Option<String>, Option<String>) {
    let reason = match (status.state, status.reason) {
        (PersistentAgentState::NotRunning, Some(_)) => {
            Some("It could not start. See the computer.".to_string())
        }
        (_, reason) => reason.map(|reason| without_paths(&reason)),
    };
    let warning = status.warning.map(|warning| without_paths(&warning));
    (status.state, reason, warning)
}

pub(crate) fn list(daemon: &Arc<DaemonState>) -> ListResult {
    let mut agents = Vec::new();
    for env in daemon.environments().list() {
        let mut members = env.agents.clone();
        super::status::fill(daemon, &mut members);
        for agent in members {
            let params = InitiativeRef {
                environment_id: env.id.clone(),
                agent_id: agent.id.clone(),
            };
            let suggestions = crate::initiative::get(daemon, params)
                .map(|state| state.suggestions)
                .unwrap_or_default()
                .into_iter()
                .filter(|suggestion| suggestion.status == SuggestionStatus::Open)
                .map(|suggestion| Suggestion {
                    id: suggestion.id,
                    title: without_paths(&suggestion.title),
                    reason: without_paths(&suggestion.reason),
                })
                .collect();
            let (status, reason, warning) = shown(agent.status.unwrap_or_default());
            agents.push(Row {
                id: agent.id,
                environment_id: env.id.clone(),
                environment_name: env.name.clone(),
                name: agent.name,
                status,
                reason,
                warning,
                suggestions,
            });
        }
    }
    ListResult { agents }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_start_errors_stay_on_the_computer() {
        assert_eq!(
            without_paths(r"read C:/work/a.rs and /etc/x, write (1/2) D:\b"),
            "read [path] and [path] write (1/2) [path]"
        );
        let (_, reason, _) = shown(PersistentAgentStatus {
            state: PersistentAgentState::NotRunning,
            reason: Some("no folder /home/me".into()),
            ..PersistentAgentStatus::default()
        });
        assert_eq!(
            reason.as_deref(),
            Some("It could not start. See the computer.")
        );
    }
}
