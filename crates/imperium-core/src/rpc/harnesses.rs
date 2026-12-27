use super::*;

use imperium_protocol::methods::{
    HarnessesCheck, HarnessesCheckParams, HarnessesList, HarnessesListParams, HarnessesReplay,
    HarnessesReplayParams, HarnessesSource, HarnessesSourceParams,
};
use std::path::PathBuf;

use imperium_protocol::methods::scopes::{
    ScopeList, ScopeListParams, ScopeListResult, ScopeRead, ScopeReadParams, ScopeReadResult,
};
use imperium_protocol::session::{
    AgentEvent, ScopePin, ScopePinParams, ScopePinResult, ScopeUnpin,
};

impl Connection {
    /// The `harnesses` methods (RatioHost stage 4), and `scope.pin` and `scope.unpin`, which say
    /// what the task scopes of `[harness]` leave in a conversation: `None` for a method of another
    /// group. The `harnesses` methods are read-only: none installs, edits or deletes a package,
    /// and the only turn one runs is a recorded one, from its tape with no live effect. Listing
    /// and checking are open
    /// as `agent_files.list` is; a package's source is the user's own files, so reading it is
    /// the user's call, and so is a session's recorded turn ([`Self::user_only`]).
    pub(super) fn dispatch_harnesses(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            HarnessesList::NAME => {
                call::<HarnessesList>(c.params.take(), |_: HarnessesListParams| {
                    Ok(self.state.harnesses_list())
                })
            }
            HarnessesCheck::NAME => {
                call::<HarnessesCheck>(c.params.take(), |p: HarnessesCheckParams| {
                    // A file anywhere on the machine: its diagnostics can quote it.
                    if p.harness.trim().ends_with(".ratio") || p.test {
                        self.user_only("check a harness file or run its tests")?;
                    }
                    // A session's folder is the user's: what its packages hold is too.
                    if p.session_id.is_some() {
                        self.user_only("check a harness as a session sees it")?;
                    }
                    self.state
                        .harnesses_check(&p.harness, p.test, p.session_id.as_deref())
                        .map_err(|message| ErrorObject::new(codes::SESSION_NOT_FOUND, message))
                })
            }
            HarnessesSource::NAME => {
                call::<HarnessesSource>(c.params.take(), |p: HarnessesSourceParams| {
                    self.user_only("read a harness's source")?;
                    self.state
                        .harnesses_source(&p.harness)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                })
            }
            HarnessesReplay::NAME => {
                let admitted = self.user_only("replay a session's recorded turn");
                let state = Arc::clone(&self.state);
                call_later::<HarnessesReplay, _>(
                    c.params.take(),
                    c.later,
                    |p: HarnessesReplayParams| async move {
                        admitted?;
                        state
                            .harnesses_replay(p.session_id, p.turn)
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                    },
                )
            }
            ScopePin::NAME => call::<ScopePin>(c.params.take(), |p| self.pin_scope(&p, true)),
            ScopeUnpin::NAME => call::<ScopeUnpin>(c.params.take(), |p| self.pin_scope(&p, false)),
            ScopeList::NAME => call::<ScopeList>(c.params.take(), |p| self.list_scopes(&p)),
            ScopeRead::NAME => call::<ScopeRead>(c.params.take(), |p| self.read_scope(&p)),
            _ => return None,
        })
    }

    /// `scope.list`. Like `scope.read` it is the user's own call on the local socket: what an
    /// agent set aside never goes to a phone, another machine or a pool client.
    fn list_scopes(&self, params: &ScopeListParams) -> Result<ScopeListResult, ErrorObject> {
        self.user_only("list what an agent set aside")?;
        let (history, journal) = self.scope_record(&params.session_id)?;
        imperium_engine::list_scopes(&history, &journal, params.agent_id.as_deref())
            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
    }

    /// `scope.read`: the stored text, shown to the user and added to no conversation.
    fn read_scope(&self, params: &ScopeReadParams) -> Result<ScopeReadResult, ErrorObject> {
        self.user_only("read what an agent set aside")?;
        let (history, journal) = self.scope_record(&params.session_id)?;
        imperium_engine::read_scope(
            &history,
            &journal,
            params.agent_id.as_deref(),
            &params.scope,
            params.offset.unwrap_or(0),
        )
        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
    }

    /// A session's events and journal, running or archived.
    fn scope_record(&self, id: &str) -> Result<(Vec<AgentEvent>, PathBuf), ErrorObject> {
        let history = match self.state.session(id) {
            Some(session) => session.subscribe_with_history().0,
            None => self
                .state
                .archived_history(id)
                .ok_or_else(|| ErrorObject::new(codes::SESSION_NOT_FOUND, "no such session"))?,
        };
        Ok((history, self.state.journal_path(id)))
    }

    /// `scope.pin` and `scope.unpin`. What stays in an agent's conversation, and so what every
    /// one of its model calls costs, is the user's choice, not another agent's.
    fn pin_scope(
        &self,
        params: &ScopePinParams,
        pinned: bool,
    ) -> Result<ScopePinResult, ErrorObject> {
        self.user_only_widening(false, "pin what an agent keeps in its conversation")?;
        let session = self
            .state
            .session(&params.session_id)
            .ok_or_else(|| ErrorObject::new(codes::SESSION_NOT_FOUND, "no such session"))?;
        session
            .pin(params, pinned)
            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
    }
}
