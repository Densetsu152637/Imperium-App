//! The request queue's daemon side: what a typed message asks for is recorded before its turn
//! starts, and every change is told to the clients. The file and its rules are
//! [`imperium_engine::requests`].

use std::path::PathBuf;
use std::sync::Arc;

use imperium_engine::requests as book;
use imperium_protocol::methods::{SESSION_REQUESTS_CHANGED, SessionRequestListResult};

use crate::DaemonState;

mod split;

impl DaemonState {
    fn request_book(&self, id: &str) -> PathBuf {
        book::book_path(&self.journal_path(id))
    }

    /// Tells the clients of every later change to the session's requests, the agent's included.
    fn watch_requests(self: &Arc<Self>, id: &str) {
        let state = Arc::downgrade(self);
        let session_id = id.to_string();
        book::set_listener(
            self.request_book(id),
            Arc::new(move |items| {
                if let Some(state) = state.upgrade() {
                    state.announce(
                        SESSION_REQUESTS_CHANGED,
                        SessionRequestListResult {
                            session_id: session_id.clone(),
                            items,
                        },
                    );
                }
            }),
        );
    }

    /// Records the requests of a message the user typed, before it is sent: a crash in between
    /// loses neither. With `sessions.requests` off nothing is recorded or held back.
    pub(crate) fn record_requests(self: &Arc<Self>, id: &str, message: &str) -> Result<(), String> {
        if !self.settings().sessions.requests {
            book::switch_off(&self.request_book(id));
            return Ok(());
        }
        self.watch_requests(id);
        book::record(&self.request_book(id), message, split::split(message))
    }

    /// Takes back what was recorded for a message that will not be delivered.
    pub(crate) fn forget_requests(&self, id: &str, message: &str) {
        book::forget_message(&self.request_book(id), message);
    }

    /// The session's requests (`session.requests`).
    pub(crate) fn requests(self: &Arc<Self>, id: &str) -> SessionRequestListResult {
        self.watch_requests(id);
        SessionRequestListResult {
            session_id: id.to_string(),
            items: book::read(&self.request_book(id)),
        }
    }

    /// The user's own change (`session.request_update`).
    pub(crate) fn change_request(
        self: &Arc<Self>,
        id: &str,
        action: &str,
        request: Option<&str>,
        words: Option<&str>,
    ) -> Result<SessionRequestListResult, String> {
        self.watch_requests(id);
        book::change_by_user(&self.request_book(id), action, request, words)?;
        Ok(self.requests(id))
    }

    /// Gives a branch its own copy of its source's requests.
    pub(crate) fn copy_requests(&self, source: &str, branch: &str) {
        book::copy(&self.request_book(source), &self.request_book(branch));
    }

    /// How many of the session's requests are still open, for the session list.
    pub(crate) fn open_requests(&self, id: &str) -> Option<u32> {
        let open = book::read(&self.request_book(id))
            .iter()
            .filter(|request| matches!(request.state.as_str(), "new" | "active" | "waiting"))
            .count();
        u32::try_from(open).ok().filter(|open| *open > 0)
    }

    /// Removes a deleted session's requests.
    pub(crate) fn remove_requests(&self, id: &str) {
        book::remove(&self.request_book(id));
    }
}

#[cfg(test)]
mod tests {
    use crate::DaemonState;

    fn daemon(home: &std::path::Path) -> std::sync::Arc<DaemonState> {
        let config = "[models]\ndefault = \"fake:m\"\n\
                      [endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
                      [workflow]\nenabled = false";
        let settings = imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("test".into()),
                config.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap();
        DaemonState::new(imperium_config::Paths::under(home), settings, None)
    }

    /// A rewind of the conversation goes through `fork_session`.
    #[tokio::test]
    async fn a_fork_takes_the_open_requests_with_it() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        let (session, _) = state
            .create_session(&folder.path().display().to_string(), None)
            .unwrap();
        let id = session.id().to_string();
        state.record_requests(&id, "- a\n- b").unwrap();

        let fork = state.fork_session(&id, 0, None).unwrap();

        let forked = state.requests(&fork).items;
        assert_eq!(forked.len(), 2);
        assert_eq!(forked, state.requests(&id).items);
    }
}
