use super::*;

use crate::app_identity::Identify;
use crate::eval::promote::{self, Asked, Checked};
use crate::eval::review;
use imperium_protocol::methods::{
    Accepted, HarnessCandidates, HarnessCandidatesParams, HarnessCandidatesResult, HarnessEvaluate,
    HarnessEvaluateCancel, HarnessEvidence, HarnessSuiteImport, HarnessSuiteImportParams,
    HarnessSuites, HarnessSuitesParams, HarnessSuitesResult, HarnessesCheck, HarnessesCheckParams,
    HarnessesList, HarnessesListParams, HarnessesReplay, HarnessesReplayParams, HarnessesSource,
    HarnessesSourceParams,
};
use imperium_protocol::methods::{
    HarnessCandidateRef, HarnessPromote, HarnessPromoteChallenge, HarnessPromoteChallengeParams,
    HarnessPromoteChallengeResult, HarnessPromotions, HarnessPromotionsParams, HarnessRange,
    HarnessRangeGrant, HarnessRangeRevoke, HarnessRangeRevokeParams, HarnessRevert,
    HarnessRevertParams,
};
use std::path::PathBuf;

use imperium_protocol::methods::{
    ScopeList, ScopeListParams, ScopeListResult, ScopeRead, ScopeReadParams, ScopeReadResult,
};
use imperium_protocol::session::{
    AgentEvent, ScopePin, ScopePinParams, ScopePinResult, ScopeUnpin,
};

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
                    // A paired phone sees only what it may choose.
                    Ok(if self.allowed.is_some() {
                        self.state.harnesses_list_remote()
                    } else {
                        self.state.harnesses_list()
                    })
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
                    review::offer_verifiers(self.state.paths(), p.environment_id.as_deref());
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
                self.state
                    .start_evaluation(p.environment_id.as_deref(), &p.candidate)
                    .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
            }),
            HarnessEvaluateCancel::NAME => call::<HarnessEvaluateCancel>(c.params.take(), |p| {
                self.user_only("cancel an evaluation")?;
                self.state
                    .cancel_evaluation(&p.candidate)
                    .map(|()| Accepted::default())
                    .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
            }),
            ScopePin::NAME => call::<ScopePin>(c.params.take(), |p| self.pin_scope(&p, true)),
            ScopeUnpin::NAME => call::<ScopeUnpin>(c.params.take(), |p| self.pin_scope(&p, false)),
            ScopeList::NAME => call::<ScopeList>(c.params.take(), |p| self.list_scopes(&p)),
            ScopeRead::NAME => call::<ScopeRead>(c.params.take(), |p| self.read_scope(&p)),
            HarnessPromoteChallenge::NAME => call::<HarnessPromoteChallenge>(
                c.params.take(),
                |p: HarnessPromoteChallengeParams| self.promote_challenge(p),
            ),
            HarnessPromote::NAME => {
                call_later::<HarnessPromote, _>(c.params.take(), c.later, |p| {
                    let approved = self.approve_harness(p.candidate, None, &p.challenge);
                    let state = Arc::clone(&self.state);
                    async move {
                        let (checked, author) = approved?.await?;
                        let promotion = promote::persist(
                            state.paths(),
                            &checked,
                            &author,
                            imperium_api::time::unix_ms(),
                        )
                        .map_err(refused)?;
                        let package = promotion.package.clone();
                        state.reselect_harness(|_, info| info.name == package);
                        Ok(promotion)
                    }
                })
            }
            HarnessRangeGrant::NAME => {
                call_later::<HarnessRangeGrant, _>(c.params.take(), c.later, |p| {
                    let approved =
                        self.approve_harness(p.candidate, Some(p.range.clone()), &p.challenge);
                    let state = Arc::clone(&self.state);
                    async move {
                        approved?.await?;
                        promote::grant(state.paths(), &p.range, imperium_api::time::unix_ms())
                            .map_err(refused)?;
                        Ok(Accepted::default())
                    }
                })
            }
            HarnessRangeRevoke::NAME => {
                call::<HarnessRangeRevoke>(c.params.take(), |p: HarnessRangeRevokeParams| {
                    self.user_only("revoke a standing harness range")?;
                    promote::revoke(self.state.paths(), &p.package, &p.knob).map_err(refused)?;
                    self.state
                        .reselect_harness(|_, info| info.name == p.package);
                    Ok(Accepted::default())
                })
            }
            HarnessRevert::NAME => {
                call::<HarnessRevert>(c.params.take(), |p: HarnessRevertParams| {
                    self.user_only("revert a promoted harness version")?;
                    promote::revert(self.state.paths(), &p.package).map_err(refused)?;
                    self.state
                        .reselect_harness(|_, info| info.name == p.package);
                    Ok(Accepted::default())
                })
            }
            HarnessPromotions::NAME => {
                call::<HarnessPromotions>(c.params.take(), |_: HarnessPromotionsParams| {
                    promote::list(self.state.paths(), imperium_api::time::unix_ms())
                        .map_err(refused)
                })
            }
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

fn refused(why: impl std::fmt::Display) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, why.to_string())
}

/// The approval in progress: the OS presence check, then the identity once more.
type Approval = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(Checked, String), ErrorObject>> + Send>,
>;

impl Connection {
    /// The desktop app's own process on the local socket, then the candidate checked against its
    /// evidence, and what a challenge for it is bound to.
    fn harness_asked(
        &self,
        candidate: HarnessCandidateRef,
        range: Option<HarnessRange>,
    ) -> Result<(Checked, Asked), ErrorObject> {
        self.user_only("promote a harness candidate")?;
        crate::app_identity::InstalledApp::of(&self.state)
            .identify(self.identity.as_deref())
            .map_err(refused)?;
        let checked = promote::check(
            self.state.paths(),
            self.state.secrets().as_ref(),
            &candidate,
        )
        .map_err(refused)?;
        if let Some(range) = &range {
            promote::range_fits(range, &checked.proposal).map_err(refused)?;
            imperium_engine::ratio::range_allows(
                &crate::harnesses::UserCandidates(self.state.paths().config_dir().to_path_buf()),
                &range.package,
                &range.knob,
                &range.values,
            )
            .map_err(refused)?;
            if !self.state.session_is_attended(&checked.proposal.session) {
                return Err(refused("a range is granted only for an attended session"));
            }
        }
        let asked = Asked {
            connection: self.release_id,
            candidate,
            evidence_digest: checked.evidence_digest.clone(),
            closure_hash: checked.closure_hash.clone(),
            range,
        };
        Ok((checked, asked))
    }

    fn promote_challenge(
        &self,
        p: HarnessPromoteChallengeParams,
    ) -> Result<HarnessPromoteChallengeResult, ErrorObject> {
        let (checked, asked) = self.harness_asked(p.candidate, p.range)?;
        let (challenge, expires_ms) =
            promote::issue(asked, imperium_api::time::unix_ms()).map_err(refused)?;
        Ok(HarnessPromoteChallengeResult {
            challenge,
            expires_ms,
            package: checked.proposal.package,
            version: checked.version,
            closure_hash: checked.closure_hash,
            evidence_digest: checked.evidence_digest,
            instructions_changed: checked.instructions_changed,
        })
    }

    fn approve_harness(
        &self,
        candidate: HarnessCandidateRef,
        range: Option<HarnessRange>,
        challenge: &str,
    ) -> Result<Approval, ErrorObject> {
        let (checked, asked) = self.harness_asked(candidate, range)?;
        promote::redeem(challenge, &asked, imperium_api::time::unix_ms()).map_err(refused)?;
        let author = self
            .state
            .session(&checked.proposal.session)
            .and_then(|s| s.model().map(|m| m.to_string()))
            .unwrap_or_else(|| "unknown".to_owned());
        let app = crate::app_identity::InstalledApp::of(&self.state);
        let peer = self.identity.clone();
        Ok(Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                crate::plugin_records::production_verifier()
                    .approval_kind(
                        &crate::app_identity::presence::System,
                        &checked.proposal.package,
                    )
                    .map_err(refused)?;
                // The check can take minutes: the peer must still be the app that asked.
                app.identify(peer.as_deref()).map_err(refused)?;
                Ok((checked, author))
            })
            .await
            .map_err(refused)?
        }))
    }
}
