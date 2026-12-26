//! A session's reasoning effort: changing it, and which level its model is really sent.

use std::collections::HashMap;
use std::sync::Arc;

use imperium_api::LocalModels;
use imperium_engine::{EffortSent, Session};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use tokio::sync::broadcast;

use super::DaemonState;

/// The name of a level left out of a request: the model thinks as its template has it.
const NONE_SENT: &str = "default";

impl DaemonState {
    /// Sets a session's reasoning effort from its agents' next model calls on, records it with
    /// the session so it survives a restart, and tells every client.
    pub fn set_effort(&self, session: &Session, effort: imperium_api::Effort) {
        session.set_effort(effort);
        // Sessions that are not remembered (project agents) have no meta file; their effort
        // lasts until the daemon stops.
        self.update_meta(session.id(), |meta| {
            meta.insert("effort".into(), effort.as_str().into());
        });
        self.announce(
            imperium_protocol::methods::SESSION_UPDATED,
            self.summary(session),
        );
    }

    /// The level the session's model is sent in place of the session's effort, because its chat
    /// template does not know that one: what its latest call carried, else, for a model of this
    /// machine's own runtime, what its file says. `None` when it gets the effort itself, does
    /// not reason, or nothing is known yet (an endpoint not called so far).
    pub fn effort_sent(&self, session: &Session) -> Option<String> {
        match session.effort_sent() {
            Some(EffortSent::AsAsked) => None,
            Some(EffortSent::Instead(level)) => Some(level),
            Some(EffortSent::Nothing) => Some(NONE_SENT.into()),
            None => self.effort_by_file(session),
        }
    }

    /// What the file of the session's model says it is sent in place of the session's effort,
    /// for a model of this machine's own runtime; what clients are told before a call shows it.
    fn effort_by_file(&self, session: &Session) -> Option<String> {
        let spec = session.model().filter(|spec| self.model_reasons(spec))?;
        let settings = self.settings();
        let catalog = &settings.models.catalog;
        let row = catalog.iter().find(|it| it.spec == spec || it.id == spec);
        let (endpoint, model) = row
            .map_or(spec.as_str(), |entry| entry.spec.as_str())
            .split_once(':')?;
        if !imperium_config::is_local_endpoint(endpoint) {
            return None;
        }
        let runtime = self.local.get()?;
        LocalModels::effort_sent(&*runtime.supervisor, model, session.effort())
    }
}

/// Tells every client when a model call shows that the session `id`'s model is sent another
/// level than the clients were last told, until the session closes. What they were told is kept
/// for each model and effort: a switch of either tells them what is known of the new pair.
pub(super) fn watch(
    daemon: &Arc<DaemonState>,
    id: String,
    mut events: broadcast::Receiver<AgentEvent>,
) {
    let weak = Arc::downgrade(daemon);
    let mut told = HashMap::new();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) if matches!(event.event, SessionEvent::ModelCallCompleted { .. }) => {}
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            }
            let Some(daemon) = weak.upgrade() else { return };
            let Some(session) = daemon.session(&id) else {
                continue;
            };
            let sent = daemon.effort_sent(&session);
            let pair = (session.model(), session.effort());
            let last = told
                .insert(pair, sent.clone())
                .unwrap_or_else(|| daemon.effort_by_file(&session));
            if sent != last {
                daemon.announce(
                    imperium_protocol::methods::SESSION_UPDATED,
                    daemon.summary(&session),
                );
            }
        }
    });
}
