use super::*;

use crate::eval::review;
use imperium_protocol::methods::{
    HarnessCandidates, HarnessCandidatesParams, HarnessCandidatesResult, HarnessEvaluate,
    HarnessEvaluateCancel, HarnessEvidence, HarnessSuiteImport, HarnessSuiteImportParams,
    HarnessSuites, HarnessSuitesParams, HarnessSuitesResult, HarnessesCheck, HarnessesCheckParams,
    HarnessesList, HarnessesListParams, HarnessesReplay, HarnessesReplayParams, HarnessesSource,
    HarnessesSourceParams,
};
use imperium_protocol::session::{ScopePin, ScopePinParams, ScopePinResult, ScopeUnpin};

impl Connection {
    /// The `harnesses` methods (RatioHost stage 4), and `scope.pin` and `scope.unpin`, which say
    /// what the task scopes of `[harness]` leave in a conversation: `None` for a method of another
    /// group. No `harnesses` method installs, edits or deletes a package,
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
            HarnessSuiteImport::NAME => {
                call::<HarnessSuiteImport>(c.params.take(), |p: HarnessSuiteImportParams| {
                    self.user_only("import an evaluation suite")?;
                    crate::eval_suite::import(
                        self.state.paths(),
                        self.state.secrets().as_ref(),
                        std::path::Path::new(&p.path),
                    )
                    .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                })
            }
            HarnessSuites::NAME => {
                call::<HarnessSuites>(c.params.take(), |_: HarnessSuitesParams| {
                    self.user_only("see the pinned evaluation suites")?;
                    crate::eval_suite::list(self.state.paths(), self.state.secrets().as_ref())
                        .map(|suites| HarnessSuitesResult { suites })
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                })
            }
            HarnessCandidates::NAME => {
                call::<HarnessCandidates>(c.params.take(), |p: HarnessCandidatesParams| {
                    // What a model wrote about its own change is for the user to read.
                    self.user_only("see the harness candidates")?;
                    Ok(HarnessCandidatesResult {
                        candidates: review::candidates(
                            self.state.paths(),
                            p.environment_id.as_deref(),
                        ),
                    })
                })
            }
            HarnessEvidence::NAME => call::<HarnessEvidence>(c.params.take(), |p| {
                self.user_only("see a candidate's evidence")?;
                review::evidence(
                    self.state.paths(),
                    self.state.secrets().as_ref(),
                    p.environment_id.as_deref(),
                    &p.candidate,
                )
                .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
            }),
            HarnessEvaluate::NAME => call::<HarnessEvaluate>(c.params.take(), |p| {
                self.user_only("evaluate a harness candidate")?;
                review::start(
                    self.state.paths(),
                    self.state.secrets().as_ref(),
                    p.environment_id.as_deref(),
                    &p.candidate,
                )
                .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
            }),
            HarnessEvaluateCancel::NAME => call::<HarnessEvaluateCancel>(c.params.take(), |_| {
                self.user_only("cancel an evaluation")?;
                Err(ErrorObject::new(
                    codes::INVALID_PARAMS,
                    "no evaluation is running",
                ))
            }),
            ScopePin::NAME => call::<ScopePin>(c.params.take(), |p| self.pin_scope(&p, true)),
            ScopeUnpin::NAME => call::<ScopeUnpin>(c.params.take(), |p| self.pin_scope(&p, false)),
            _ => return None,
        })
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
