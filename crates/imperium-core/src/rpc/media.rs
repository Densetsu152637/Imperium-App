use imperium_protocol::methods::{MediaSetup, MediaSetupParams};

use super::*;

impl Connection {
    /// `media.setup` downloads a program the daemon runs, so it is the user's own call: an
    /// agent's command, a token holder and a paired phone are refused.
    pub(super) fn dispatch_media(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            MediaSetup::NAME => {
                call_later::<MediaSetup, _>(c.params.take(), c.later, |params: MediaSetupParams| {
                    let admitted = self.user_only("set up the media sidecar");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        state.media_setup(params.consent).await.map_err(refused)
                    }
                })
            }
            _ => return None,
        })
    }
}
