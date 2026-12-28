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

    /// Removes a deleted session's requests.
    pub(crate) fn remove_requests(&self, id: &str) {
        book::remove(&self.request_book(id));
    }
}
