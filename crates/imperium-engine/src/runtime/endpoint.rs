//! The endpoint backend: a configured endpoint needs no lease, only a client of its kind. A model
//! that is not on this computer gets it with the filter on ([`crate::hosted`]).

use std::sync::Arc;

use imperium_models::{ChatClient, ChatClients, Endpoint};

use crate::ResolvedModel;
use crate::hosted::{Hosted, client_for};

/// The client `model` is called with at `endpoint`.
pub(super) fn client(
    clients: &ChatClients,
    http: &reqwest::Client,
    model: &ResolvedModel,
    endpoint: Endpoint,
    hosted: &Arc<Hosted>,
) -> Result<Arc<dyn ChatClient>, super::CallError> {
    client_for(clients, http, model, endpoint, Arc::clone(hosted)).ok_or_else(|| {
        super::CallError(format!(
            "no model client for endpoint kind {:?}",
            model.kind
        ))
    })
}
