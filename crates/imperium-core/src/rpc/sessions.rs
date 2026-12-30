use super::scope_events;
use crate::attachments::uploads::{
    UploadCancel, UploadChunk, UploadFinish, UploadLimit, UploadStart,
};
use imperium_protocol::jsonrpc::server_features;
use imperium_protocol::methods::{
    BrowserClearData, BrowserCookiesOptOut, BrowserSitesList, BrowserSitesListResult,
    BrowserSitesRevoke,
};
use imperium_protocol::methods::{SessionImport, SessionImportParams};
use imperium_protocol::methods::{SessionMove, SessionMoveParams, SessionPrepareEnvelope};
use imperium_protocol::methods::{
    SessionRequestUpdate, SessionRequestUpdateParams, SessionRequests, SessionRequestsParams,
};
use imperium_protocol::methods::{
    SigningPin, SigningPinEntry, SigningPins, SigningPinsParams, SigningPinsResult,
};
use imperium_protocol::session::{
    BrowserSiteChoice, PermissionDecision, PermissionOption, SessionDeclassify,
    SessionDeclassifyChallenge, SessionDeclassifyChallengeResult, SessionEvent,
};

use super::pull_requests::forbidden;
use crate::browser_control::SessionBrowserPane;
use crate::browser_import::{SessionBrowserCookieImport, SessionBrowserCookieSources};

use super::*;

mod create;
use create::invalid_params;

impl Connection {
    /// The `sessions` methods: `None` for a method of another group.
    pub(super) fn dispatch_sessions(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            // Synchronous: a challenge belongs to this connection. The desktop app only, so no
            // command line, paired device, agent's process or unattended work can lift labels.
            SessionDeclassifyChallenge::NAME => {
                call::<SessionDeclassifyChallenge>(c.params.take(), |params| {
                    self.require_desktop_app_for(
                        "declassify a conversation",
                        "declassify a conversation",
                    )?;
                    self.session(&params.session_id)?;
                    let (challenge, expires_ms) = self
                        .declassify_challenges
                        .issue(&params.session_id, imperium_api::time::unix_ms());
                    Ok(SessionDeclassifyChallengeResult {
                        challenge,
                        expires_ms,
                    })
                })
            }
            SessionDeclassify::NAME => {
                call_later::<SessionDeclassify, _>(c.params.take(), c.later, |params| {
                    let admitted = self
                        .require_desktop_app_for(
                            "declassify a conversation",
                            "declassify a conversation",
                        )
                        .and_then(|()| {
                            self.declassify_challenges
                                .redeem(
                                    &params.challenge,
                                    &params.session_id,
                                    imperium_api::time::unix_ms(),
                                )
                                .map_err(forbidden)
                        })
                        .and_then(|()| self.session(&params.session_id));
                    async move {
                        admitted?.declassify().await.map_err(forbidden)?;
                        Ok(Accepted::default())
                    }
                })
            }
            SessionCreate::NAME => self.dispatch_create_session(c),
            SessionPrepareEnvelope::NAME => self.dispatch_prepare_envelope(c),
            SessionEvalCreate::NAME => {
                // `--escalation` travels beside the typed params (`EvalOptions` has no field).
                let escalation = c
                    .params
                    .as_ref()
                    .and_then(|params| params.get("escalation"))
                    .and_then(Value::as_bool)
                    == Some(true);
                call::<SessionEvalCreate>(c.params.take(), |params| {
                    let (result, events) = self.create_eval_session(params, escalation)?;
                    self.eval_sessions.add(&self.state, &result.session_id);
                    *c.subscription = Some(Subscription {
                        session_id: result.session_id.clone(),
                        events,
                    });
                    Ok(result)
                })
            }
            SessionEvalResult::NAME => {
                // Refusals answer at once; only the read-back below waits.
                let found = decode::<SessionEvalResult>(c.params.take()).and_then(|params| {
                    self.eval_forbidden()?;
                    let run = self.state.eval_run(&params.session_id).ok_or_else(|| {
                        ErrorObject::new(
                            codes::INVALID_PARAMS,
                            format!("{} is not an evaluation session", params.session_id),
                        )
                    })?;
                    Ok((run, self.session(&params.session_id)?))
                });
                found.map(|(run, session)| {
                    // The client may know the root's turn is over before the event pump has read
                    // the copy back: end the sandbox first, so the result has its changes.
                    *c.later = Some(Box::pin(async move {
                        run.end_sandbox_if_over(&session).await;
                        Ok(to_value(&run.result(session.project_dir())))
                    }));
                    Value::Null
                })
            }
            SessionPromptPreview::NAME => call_later::<SessionPromptPreview, _>(
                c.params.take(),
                c.later,
                |params: SessionEvalCreateParams| {
                    let state = Arc::clone(&self.state);
                    let owner = Arc::clone(&self.eval_sessions);
                    let forbidden = self
                        .eval_forbidden()
                        .and_then(|()| self.eval_gate(&params))
                        .and_then(|()| preview_suite_refusal(&params))
                        .err();
                    let guarded = !self.is_the_user();
                    async move {
                        if let Some(error) = forbidden {
                            return Err(error);
                        }
                        let prepared = crate::eval::Prepared::new(&params.options, true)
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                        state
                            .prompt_preview(
                                params.environment_id.as_deref(),
                                params.project_dir.as_deref(),
                                Arc::new(prepared),
                                &owner,
                                guarded,
                            )
                            .await
                            .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))
                    }
                },
            ),
            SessionControl::NAME => {
                call_later::<SessionControl, _>(c.params.take(), c.later, |params| {
                    // A session's permission mode says what it may do without asking: changing
                    // it (to `full`, say) is the user's own call. The other actions stay open.
                    let admitted = match params.action.as_str() {
                        "set_permission_mode" => {
                            self.user_only_widening(false, "change a session's permission mode")
                        }
                        "set_harness" => self.user_only("change a session's harness"),
                        // It widens what the file tools reach.
                        "add_directory" => self.user_only("add a folder to a session"),
                        "set_mode" => self.user_only("change a session's mode"),
                        // Archiving stops the session and takes it off the list: the user's own
                        // call, except for a session this connection created (a harness ending
                        // the work it started).
                        // A session this connection claimed for a task, in a temporary
                        // environment, is the same (a harness that reconnected and claimed
                        // its sessions back).
                        "archive"
                            if self.created_sessions.contains(&params.session_id)
                                || self.state.is_task_of(&params.session_id, self.release_id) =>
                        {
                            Ok(())
                        }
                        "archive" => self.user_only_widening(false, "archive a session"),
                        // Resuming starts the session's turns again, as a message would.
                        "resume" | "resume_now" | "unarchive" => {
                            self.steering_gate(&params.session_id, "resume this session")
                        }
                        _ => Ok(()),
                    };
                    let work = self.control(params);
                    async move {
                        admitted?;
                        work.await
                    }
                })
            }
            SessionList::NAME => call::<SessionList>(c.params.take(), |_: SessionListParams| {
                // Running sessions, then archived ones (marked `archived`).
                let mut sessions: Vec<_> = self
                    .state
                    .sessions()
                    .iter()
                    // An evaluation session belongs to the connection that made it.
                    .filter(|session| self.state.eval_run(session.id()).is_none())
                    .map(|session| self.state.summary(session))
                    .collect();
                sessions.extend(self.state.archived_sessions());
                // Sessions that could not be loaded stay listed, with the reason.
                sessions.extend(self.state.unloadable_sessions());
                // Review sessions are the daemon's own work.
                sessions.retain(|s| !self.state.initiative().is_review_session(&s.session_id));
                Ok(SessionListResult { sessions })
            }),
            SessionExport::NAME => call_later::<SessionExport, _>(
                c.params.take(),
                c.later,
                |params: SessionExportParams| {
                    let state = Arc::clone(&self.state);
                    async move { blocking(move || crate::export::export(&state, &params)).await }
                },
            ),
            SessionBundle::NAME => call_later::<SessionBundle, _>(
                c.params.take(),
                c.later,
                |params: SessionBundleParams| {
                    let admitted = self.bundle_gate("make a session bundle");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || Ok(state.bundle_session(&params)))
                            .await?
                            .map_err(|error| errors::bundle_failure(&error))
                    }
                },
            ),
            // Gated by name before dispatch: only the user's own process gets here.
            SessionImport::NAME => call_later::<SessionImport, _>(
                c.params.take(),
                c.later,
                |params: SessionImportParams| {
                    let state = Arc::clone(&self.state);
                    async move { blocking(move || state.import_session(&params)).await }
                },
            ),
            // Both gated by name before dispatch, like `session.import`.
            SigningPin::NAME => {
                call_later::<SigningPin, _>(c.params.take(), c.later, |params: SigningPinEntry| {
                    let state = Arc::clone(&self.state);
                    async move {
                        blocking(move || state.pin_signer(&params).map(|()| Accepted::default()))
                            .await
                    }
                })
            }
            SigningPins::NAME => {
                call_later::<SigningPins, _>(c.params.take(), c.later, |_: SigningPinsParams| {
                    let state = Arc::clone(&self.state);
                    async move {
                        blocking(move || {
                            state.signing_pins().map(|pins| SigningPinsResult { pins })
                        })
                        .await
                    }
                })
            }
            SessionBundleRead::NAME => call_later::<SessionBundleRead, _>(
                c.params.take(),
                c.later,
                |params: SessionBundleReadParams| {
                    let admitted = self.bundle_gate("read a session bundle");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || {
                            state
                                .read_bundle(&params)
                                .map_err(|error| error.to_string())
                        })
                        .await
                    }
                },
            ),
            SessionBundleRemove::NAME => call_later::<SessionBundleRemove, _>(
                c.params.take(),
                c.later,
                |params: SessionBundleRemoveParams| {
                    let admitted = self.bundle_gate("delete a session bundle");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || {
                            state
                                .remove_bundle(&params.name)
                                .map_err(|error| error.to_string())
                        })
                        .await?;
                        Ok(Accepted {})
                    }
                },
            ),
            SessionSearch::NAME => call_later::<SessionSearch, _>(
                c.params.take(),
                c.later,
                |params: SessionSearchParams| {
                    let state = Arc::clone(&self.state);
                    async move {
                        state
                            .search_sessions(params)
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                    }
                },
            ),
            SessionSubscribe::NAME => {
                call::<SessionSubscribe>(c.params.take(), |params: SessionSubscribeParams| {
                    // An archived session's history comes from its journal; nothing follows.
                    if let Some(history) = self.state.archived_history(&params.session_id) {
                        return Ok(SessionSubscribeResult {
                            history: history_after(
                                scope_events::for_client(history, self.client_protocol),
                                params.after,
                            ),
                        });
                    }
                    let (history, events) =
                        self.session(&params.session_id)?.subscribe_with_history();
                    *c.subscription = Some(Subscription {
                        session_id: params.session_id,
                        events,
                    });
                    Ok(SessionSubscribeResult {
                        history: history_after(
                            scope_events::for_client(history, self.client_protocol),
                            params.after,
                        ),
                    })
                })
            }
            SessionSend::NAME => {
                call::<SessionSend>(c.params.take(), |params| self.send_message(params))
            }
            SessionAttach::NAME => {
                call_later::<SessionAttach, _>(c.params.take(), c.later, |mut params| {
                    // A plain path copies any file the daemon can read into the session's
                    // store, where its tools may read it: that is the user's own call. Anyone
                    // else's path is taken as a mention, held to what the file tools allow
                    // (inside the session's folders or grants, no rule asking or denying).
                    if params.path.is_some() && params.mention != Some(true) && !self.is_the_user()
                    {
                        params.mention = Some(true);
                    }
                    let state = Arc::clone(&self.state);
                    let session = self.session(&params.session_id);
                    async move {
                        let session = session?;
                        crate::attachments::attach(&state, &session, params).await
                    }
                })
            }
            UploadLimit::NAME => call::<UploadLimit>(c.params.take(), |_| {
                Ok(crate::attachments::uploads::limit(&self.state))
            }),
            UploadStart::NAME => call::<UploadStart>(c.params.take(), |params| {
                let session = self.session(&params.session_id)?;
                self.uploads.start(&self.state, session.id(), &params)
            }),
            UploadChunk::NAME => call::<UploadChunk>(c.params.take(), |params| {
                // A session deleted meanwhile takes no more bytes.
                let id = self.uploads.session_of(&params.upload_id)?;
                if let Err(error) = self.session(&id) {
                    self.uploads.cancel(&params.upload_id);
                    return Err(error);
                }
                let limit = crate::attachments::uploads::limit(&self.state).max_bytes;
                self.uploads.chunk(&params, limit)
            }),
            UploadFinish::NAME => {
                call_later::<UploadFinish, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    let taken = self.uploads.take(&params.upload_id).and_then(|upload| {
                        let session = self.session(&upload.session_id)?;
                        Ok((session, upload))
                    });
                    async move {
                        let (session, upload) = taken?;
                        crate::attachments::uploads::finish(&state, &session, upload)
                    }
                })
            }
            UploadCancel::NAME => call::<UploadCancel>(c.params.take(), |params| {
                self.uploads.cancel(&params.upload_id);
                Ok(crate::attachments::uploads::Empty {})
            }),
            SessionFiles::NAME => {
                call_later::<SessionFiles, _>(c.params.take(), c.later, |params| {
                    let session = self.session(&params.session_id);
                    async move {
                        let session = session?;
                        crate::attachments::files(&session, params).await
                    }
                })
            }
            imperium_protocol::methods::SessionSkills::NAME => {
                call::<imperium_protocol::methods::SessionSkills>(c.params.take(), |params| {
                    let session = self.session(&params.session_id)?;
                    Ok(slash_skills(&session))
                })
            }
            // `session.init` is what `session.builtin` does for `init`, kept for older clients.
            SessionInit::NAME => call::<SessionInit>(c.params.take(), |params| {
                self.send_builtin(
                    params.session_id,
                    BuiltinCommand::Init,
                    params.guidance.as_deref().unwrap_or_default(),
                    params.confirm_budget,
                )
            }),
            SessionBuiltin::NAME => call::<SessionBuiltin>(c.params.take(), |params| {
                self.send_builtin(
                    params.session_id,
                    params.command,
                    params.args.as_deref().unwrap_or_default(),
                    params.confirm_budget,
                )
            }),
            VoiceTarget::NAME => call::<VoiceTarget>(c.params.take(), |params| {
                Ok(crate::voice_consent::target(&self.state, params.kind))
            }),
            VoiceStatus::NAME => {
                call::<VoiceStatus>(c.params.take(), |_| Ok(crate::voice::status(&self.state)))
            }
            VoiceVoices::NAME => call::<VoiceVoices>(c.params.take(), |_| {
                Ok(crate::voice_speak::voices(&self.state))
            }),
            VoiceConsentList::NAME => call::<VoiceConsentList>(c.params.take(), |_| {
                Ok(VoiceConsentListResult {
                    consents: crate::voice_consent::list(self.state.data_dir()),
                })
            }),
            VoiceConsentGrant::NAME => call::<VoiceConsentGrant>(c.params.take(), |params| {
                self.user_only("allow speech to be sent to a hosted service")?;
                crate::voice_consent::grant(self.state.data_dir(), &params)?;
                Ok(Accepted {})
            }),
            VoiceConsentRevoke::NAME => call::<VoiceConsentRevoke>(c.params.take(), |params| {
                self.user_only("change where speech may be sent")?;
                crate::voice_consent::revoke(self.state.data_dir(), &params)?;
                Ok(Accepted {})
            }),
            VoiceSpeak::NAME => call::<VoiceSpeak>(c.params.take(), |params| {
                crate::voice_speak::speak(
                    &self.state,
                    self.release_id,
                    self.terminal.outbox(),
                    &params,
                )
            }),
            VoiceStop::NAME => call::<VoiceStop>(c.params.take(), |params| {
                crate::voice_speak::stop(self.release_id, params.speak_id.as_deref());
                Ok(Accepted {})
            }),
            VoiceTranscribe::NAME => {
                call_later::<VoiceTranscribe, _>(c.params.take(), c.later, |params| {
                    crate::attachments::transcribe(Arc::clone(&self.state), params)
                })
            }
            // The requests hold the user's words and steer the agent: a process of an agent's
            // neither reads another session's nor changes any.
            SessionRequests::NAME => {
                call::<SessionRequests>(c.params.take(), |params: SessionRequestsParams| {
                    self.not_an_agents_process("read a session's requests")?;
                    self.session(&params.session_id)?;
                    Ok(self.state.requests(&params.session_id))
                })
            }
            SessionRequestUpdate::NAME => call::<SessionRequestUpdate>(
                c.params.take(),
                |params: SessionRequestUpdateParams| {
                    let what = "change a session's requests";
                    self.not_an_agents_process(what)?;
                    if self.allowed.is_some() {
                        return Err(forbidden(
                            "a paired device cannot change a session's requests",
                        ));
                    }
                    // Like a message to the session: it steers what the agent does there.
                    self.steering_gate(&params.session_id, what)?;
                    self.session(&params.session_id)?;
                    self.state
                        .change_request(
                            &params.session_id,
                            &params.action,
                            params.id.as_deref(),
                            params.words.as_deref(),
                        )
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                },
            ),
            SessionQueue::NAME => {
                call::<SessionQueue>(c.params.take(), |params: SessionQueueParams| {
                    self.queue(params)
                })
            }
            SessionAgents::NAME => {
                call::<SessionAgents>(c.params.take(), |params: SessionAgentsParams| {
                    Ok(SessionAgentsResult {
                        agents: self.session(&params.session_id)?.agents(),
                    })
                })
            }
            SessionAgentResume::NAME => {
                call::<SessionAgentResume>(c.params.take(), |params: SessionAgentResumeParams| {
                    self.steering_gate(&params.session_id, "give a subagent a follow-up")?;
                    let model = self
                        .session(&params.session_id)?
                        .resume_agent(&params.agent_id, params.text)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                    Ok(SessionAgentResumeResult {
                        agent_id: params.agent_id,
                        model,
                    })
                })
            }
            SessionCheckpoints::NAME => call_later::<SessionCheckpoints, _>(
                c.params.take(),
                c.later,
                |params: SessionCheckpointsParams| {
                    let state = Arc::clone(&self.state);
                    async move {
                        blocking(move || crate::checkpoints::list(&state, &params.session_id)).await
                    }
                },
            ),
            SessionRewind::NAME => call_later::<SessionRewind, _>(
                c.params.take(),
                c.later,
                |params: SessionRewindParams| {
                    // Rewinding files overwrites and deletes files in the session's folders:
                    // the user's own call. Rewinding only the conversation stays open.
                    let admitted = match params.mode {
                        imperium_protocol::methods::RewindMode::Conversation => Ok(()),
                        imperium_protocol::methods::RewindMode::Both
                        | imperium_protocol::methods::RewindMode::Files => {
                            self.user_only_widening(false, "rewind a session's files")
                        }
                    };
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || crate::checkpoints::rewind(&state, &params)).await
                    }
                },
            ),
            SessionBranch::NAME => {
                // Not a field of the typed params: the folder picked for each repository of an
                // imported bundle's checkpoint packs. Anything unreadable is refused.
                let picks = c
                    .params
                    .as_ref()
                    .and_then(|params| params.get("checkpoint_repositories"))
                    .map(|picks| serde_json::from_value::<Vec<Option<String>>>(picks.clone()))
                    .transpose();
                call_later::<SessionBranch, _>(
                    c.params.take(),
                    c.later,
                    |params: SessionBranchParams| {
                        let imported = self
                            .state
                            .session_marks(&params.session_id)
                            .imported_from
                            .is_some();
                        let forked = imported.then(|| match picks {
                            Ok(picks) => self.fork_imported(&params, &picks.unwrap_or_default()),
                            Err(error) => Err(invalid_params(format!(
                                "checkpoint_repositories is not a list of folders: {error}"
                            ))),
                        });
                        let refused = (!imported && params.environment_id.is_some()).then(|| {
                            invalid_params(
                                "only a fork of an imported session takes an environment",
                            )
                        });
                        let state = Arc::clone(&self.state);
                        async move {
                            if let Some(forked) = forked {
                                return forked;
                            }
                            if let Some(error) = refused {
                                return Err(error);
                            }
                            blocking(move || state.branch(&params)).await
                        }
                    },
                )
            }
            SessionCompare::NAME => call_later::<SessionCompare, _>(
                c.params.take(),
                c.later,
                |params: SessionCompareParams| {
                    // Each branch copies the session's environment, agent and starter, and gets
                    // the message: a turn there is the user's own as in the session itself.
                    let admitted =
                        self.steering_gate(&params.session_id, "compare in this session");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        state
                            .compare(params)
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                    }
                },
            ),
            SessionMerge::NAME => call_later::<SessionMerge, _>(
                c.params.take(),
                c.later,
                |params: SessionMergeParams| {
                    // The merge writes into the source's files and tells its agent: when the
                    // branch or its source reaches further than a plain session it is the user's
                    // own call, like a turn there. Both are gated, as either may have been
                    // widened since the branch was made.
                    let admitted = self
                        .steering_gate(&params.session_id, "merge a branch")
                        .and_then(|()| match self.state.branch_source(&params.session_id) {
                            Some(source) => self.steering_gate(&source, "merge a branch"),
                            None => Ok(()),
                        });
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || state.merge_branch(&params)).await
                    }
                },
            ),
            SessionComparePick::NAME => {
                call::<SessionComparePick>(c.params.take(), |params: SessionComparePickParams| {
                    self.state
                        .compare_pick(&params)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                })
            }
            SessionReview::NAME => call_later::<SessionReview, _>(
                c.params.take(),
                c.later,
                |params: SessionReviewParams| {
                    let state = Arc::clone(&self.state);
                    async move { blocking(move || crate::review::review(&state, &params)).await }
                },
            ),
            SessionReviewHunk::NAME => call_later::<SessionReviewHunk, _>(
                c.params.take(),
                c.later,
                |params: SessionReviewHunkParams| {
                    // Rejecting reverts the change in the working tree: the user's own call.
                    let admitted = match params.action {
                        imperium_protocol::methods::ReviewAction::Accept => Ok(()),
                        imperium_protocol::methods::ReviewAction::Reject => {
                            self.user_only_widening(false, "reject a change in review")
                        }
                    };
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || crate::review::act_on_hunk(&state, &params)).await
                    }
                },
            ),
            SessionReviewCommit::NAME => call_later::<SessionReviewCommit, _>(
                c.params.take(),
                c.later,
                |params: SessionReviewCommitParams| {
                    let admitted = self.review_confirmation_gate(
                        params.confirmed,
                        &params.session_id,
                        crate::review::COMMIT_TOOL,
                        "confirm a commit",
                    );
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || crate::review::commit(&state, &params)).await
                    }
                },
            ),
            SessionReviewPullRequest::NAME => call_later::<SessionReviewPullRequest, _>(
                c.params.take(),
                c.later,
                |params: SessionReviewPullRequestParams| {
                    let admitted = self.review_confirmation_gate(
                        params.confirmed,
                        &params.session_id,
                        crate::review::PULL_REQUEST_TOOL,
                        "confirm a pull request",
                    );
                    let state = Arc::clone(&self.state);
                    let runtime = tokio::runtime::Handle::current();
                    async move {
                        admitted?;
                        blocking(move || {
                            // A push to a branch with a pull request bound turns its auto-merge
                            // off first; if that cannot be done, nothing is pushed.
                            let before_push = |branch: &str| {
                                runtime.block_on(state.pr_monitor().disable_before_branch_push(
                                    &state,
                                    &params.session_id,
                                    branch,
                                ))
                            };
                            crate::review::pull_request(&state, &params, &before_push)
                        })
                        .await
                    }
                },
            ),
            SessionAgentAsk::NAME => call_later::<SessionAgentAsk, _>(
                c.params.take(),
                c.later,
                |params: SessionAgentAskParams| {
                    let admitted = self.steering_gate(&params.session_id, "ask an agent");
                    let session = admitted.and_then(|()| self.session(&params.session_id));
                    async move {
                        // In a statement of its own: the session's handle is let go before the
                        // wait, which must not keep an archived or deleted session.
                        let asked = session?.ask_knowledge(
                            &params.agent_id,
                            &params.question,
                            params.timeout_s,
                        );
                        let answer = asked
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                        Ok(SessionAgentAskResult {
                            question_id: answer.question_id,
                            outcome: answer.outcome,
                            answer: answer.answer,
                            degraded: answer.degraded,
                            untrusted_web: answer.untrusted_web,
                            untrusted_tools: answer.untrusted_tools,
                        })
                    }
                },
            ),
            SessionAgentKnowledge::NAME => call::<SessionAgentKnowledge>(
                c.params.take(),
                |params: SessionAgentKnowledgeParams| {
                    let card = self
                        .session(&params.session_id)?
                        .agent_knowledge(&params.agent_id, params.topic.as_deref(), params.retire)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                    Ok(SessionAgentKnowledgeResult {
                        agent_id: params.agent_id,
                        card,
                    })
                },
            ),
            SessionAgentCancel::NAME => {
                call::<SessionAgentCancel>(c.params.take(), |params: SessionAgentCancelParams| {
                    self.session(&params.session_id)?
                        .cancel_agent(&params.agent_id)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                    Ok(SessionAgentCancelResult {})
                })
            }
            // The user's takeover of the signed-in browser: the desktop app's alone (see
            // `Connection::browser_takeover_gate`). The agents' own browser tools run in the
            // daemon and never come through here.
            // The gate is checked once the params are known to be well formed, so a malformed
            // call is told so whoever sends it; nothing runs before the gate passes.
            SessionBrowserControl::NAME => {
                call_later::<SessionBrowserControl, _>(c.params.take(), c.later, |params| {
                    let gate = self.browser_takeover_gate();
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::browser_control::control(state, params).await
                    }
                })
            }
            // The import of another browser's cookies, behind the same gate: refused before any
            // store is opened.
            SessionBrowserCookieSources::NAME => {
                call_later::<SessionBrowserCookieSources, _>(c.params.take(), c.later, |params| {
                    let gate = self.browser_takeover_gate();
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::browser_import::sources(state, params).await
                    }
                })
            }
            SessionBrowserCookieImport::NAME => {
                call_later::<SessionBrowserCookieImport, _>(c.params.take(), c.later, |params| {
                    let gate = self.browser_takeover_gate();
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::browser_import::import(state, params).await
                    }
                })
            }
            BrowserCookiesOptOut::NAME => {
                call_later::<BrowserCookiesOptOut, _>(c.params.take(), c.later, |params| {
                    let gate = self.browser_takeover_gate();
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::browser_policy::opt_out(state, params).await
                    }
                })
            }
            BrowserClearData::NAME => {
                call_later::<BrowserClearData, _>(c.params.take(), c.later, |params| {
                    let gate = self.browser_takeover_gate();
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::browser_policy::clear_data(state, params).await
                    }
                })
            }
            BrowserSitesList::NAME => call::<BrowserSitesList>(c.params.take(), |_| {
                let grants = self
                    .state
                    .browser_sites()
                    .list()
                    .map_err(|error| forbidden(&error))?;
                Ok(BrowserSitesListResult { grants })
            }),
            BrowserSitesRevoke::NAME => call::<BrowserSitesRevoke>(c.params.take(), |params| {
                self.state
                    .browser_sites()
                    .revoke(&params.pattern)
                    .map_err(|error| forbidden(&error))?;
                Ok(Accepted {})
            }),
            SessionBrowserAct::NAME => {
                call_later::<SessionBrowserAct, _>(c.params.take(), c.later, |params| {
                    let gate = self.browser_takeover_gate();
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::browser_control::act(state, params).await
                    }
                })
            }
            SessionBrowserPane::NAME => {
                call_later::<SessionBrowserPane, _>(c.params.take(), c.later, |params| {
                    let gate = self.browser_takeover_gate();
                    let state = Arc::clone(&self.state);
                    async move {
                        gate?;
                        crate::browser_control::pane(state, params).await
                    }
                })
            }
            SessionSuggestionRespond::NAME => {
                call_later::<SessionSuggestionRespond, _>(c.params.take(), c.later, |params| {
                    crate::suggestions::respond(Arc::clone(&self.state), params)
                })
            }
            // Another project's folders, rules and grants: the user's own process only.
            SessionMove::NAME => call_later::<SessionMove, _>(
                c.params.take(),
                c.later,
                |params: SessionMoveParams| {
                    let admitted = self.user_only("move a session to another project");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || state.move_session(&params)).await
                    }
                },
            ),
            // The user's own process only (see `Connection::delete_gate`): an agent's command, a
            // mod, a phone or a plain token holder cannot delete sessions.
            SessionDelete::NAME => decode::<SessionDelete>(c.params.take())
                .and_then(|params| self.dispatch_delete(params, c.later)),
            // The desktop app's alone (see `SessionErase`): refused on a server before any
            // caller is looked at, then for every caller that is not the installed app.
            SessionErase::NAME => call_later::<SessionErase, _>(
                c.params.take(),
                c.later,
                |params: SessionEraseParams| {
                    let state = Arc::clone(&self.state);
                    let gate = self
                        .refuse_on_server(server_features::SESSION_ERASE)
                        .and_then(|()| {
                            self.require_desktop_app_for("erase a session", "erase a session")
                        });
                    async move {
                        gate?;
                        state
                            .erase_session(&params.session_id)
                            .await
                            .map(|()| Accepted {})
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                    }
                },
            ),
            SessionAnswer::NAME => {
                call::<SessionAnswer>(c.params.take(), |params: SessionAnswerParams| {
                    // An agent's questions are answered by the user: a token holder answering
                    // them (an agent's own command polling for them) could tell an agent "yes" to
                    // anything it asked, a floor question included.
                    // A phone with `interact` (the method list admits no other) answers in
                    // a plain session only.
                    let phone = self.allowed.is_some();
                    if phone {
                        self.steering_gate(&params.session_id, "answer in this session")?;
                    }
                    self.user_only_widening(phone, "answer an agent's questions")?;
                    let session = self.session(&params.session_id)?;
                    refuse_earlier_run(&session, params.request_id)?;
                    session
                        .answer(params.request_id, params.answers)
                        .map_err(stopped)?;
                    Ok(Accepted {})
                })
            }
            SessionPlanReviewRespond::NAME => call::<SessionPlanReviewRespond>(
                c.params.take(),
                |params: SessionPlanReviewRespondParams| {
                    // Approving a plan lifts plan mode: the user's own call, never an agent's.
                    self.user_only_widening(false, "answer a plan review")?;
                    let session = self.session(&params.session_id)?;
                    refuse_earlier_run(&session, params.request_id)?;
                    if !session.respond_plan_review(
                        params.request_id,
                        params.approved,
                        params.plan,
                        params.comment,
                    ) {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "no plan review with this request id is waiting",
                        ));
                    }
                    Ok(Accepted {})
                },
            ),
            SessionTools::NAME => call::<SessionTools>(c.params.take(), |_: SessionToolsParams| {
                Ok(SessionToolsResult {
                    tools: imperium_engine::bridge::tools()
                        .into_iter()
                        .map(|tool| BridgedToolInfo {
                            name: tool.name,
                            description: tool.description,
                            parameters: tool.parameters,
                            writes: tool.writes,
                        })
                        .collect(),
                })
            }),
            SessionRunTool::NAME => {
                call::<SessionRunTool>(c.params.take(), |params: SessionRunToolParams| {
                    // Runs one of Imperium's tools in any session named, with writes when asked:
                    // from a token holder that is not the user (an agent's command) it would run a
                    // tool in another session's folders, past the caller's own profile and rules,
                    // so only the user's own process (the `imperium mcp-serve --tools` bridge the
                    // user runs) may.
                    self.user_only_widening(false, "run a tool in a session")?;
                    let arguments = match params.arguments {
                        Value::Null => "{}".to_string(),
                        arguments @ Value::Object(_) => arguments.to_string(),
                        _ => {
                            return Err(ErrorObject::new(
                                codes::INVALID_PARAMS,
                                "arguments must be an object",
                            ));
                        }
                    };
                    let call_id = self
                        .session(&params.session_id)?
                        .start_tool(&params.tool, arguments, params.allow_write)
                        .map_err(|error| {
                            ErrorObject::new(codes::INVALID_PARAMS, error.to_string())
                        })?;
                    Ok(SessionRunToolResult { call_id })
                })
            }
            SessionToolResult::NAME => call_later::<SessionToolResult, _>(
                c.params.take(),
                c.later,
                |params: SessionToolResultParams| {
                    let session = self.session(&params.session_id);
                    async move {
                        let wait = std::time::Duration::from_millis(
                            params.wait_ms.unwrap_or(0).min(TOOL_RESULT_WAIT_MS),
                        );
                        match session?.tool_result(&params.call_id, wait).await {
                            imperium_engine::bridge::BridgeWait::Done(outcome) => {
                                Ok(SessionToolResultResult {
                                    done: true,
                                    ok: outcome.ok,
                                    output: outcome.output,
                                })
                            }
                            imperium_engine::bridge::BridgeWait::Pending => {
                                Ok(SessionToolResultResult {
                                    done: false,
                                    ok: false,
                                    output: String::new(),
                                })
                            }
                            imperium_engine::bridge::BridgeWait::Unknown => Err(ErrorObject::new(
                                codes::INVALID_PARAMS,
                                format!(
                                    "no tool call {:?} in this session (or its result was                                          already collected)",
                                    params.call_id
                                ),
                            )),
                        }
                    }
                },
            ),
            SessionRespond::NAME => {
                call::<SessionRespond>(c.params.take(), |params: SessionRespondParams| {
                    self.answer_permission(params)
                })
            }
            _ => return None,
        })
    }
}

/// The rules permission request `request_id` of `session` suggested, when it offered `option`; an
/// error when it did not, or the session raised no such request.
fn offered(
    session: &Session,
    request_id: u64,
    option: PermissionOption,
) -> Result<Vec<imperium_protocol::permissions::PermissionRule>, ErrorObject> {
    let (history, _) = session.subscribe_with_history();
    let asked = history
        .into_iter()
        .rev()
        .find_map(|event| match event.event {
            SessionEvent::PermissionRequested {
                request_id: id,
                options,
                suggested_rules,
                ..
            } if id == request_id => Some((options, suggested_rules)),
            _ => None,
        });
    match asked {
        Some((options, rules)) if options.contains(&option) => Ok(rules),
        _ => Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            format!("permission request {request_id} does not offer this answer"),
        )),
    }
}

/// Whether permission request `request_id` of `session` is the one that lets a model whose refusals
/// were removed classify auto-mode calls.
fn lets_flagged_model_classify(session: &Session, request_id: u64) -> bool {
    let (history, _) = session.subscribe_with_history();
    history.iter().any(|event| {
        matches!(&event.event, SessionEvent::PermissionRequested { request_id: id, tool, .. }
            if *id == request_id && tool == imperium_engine::FLAGGED_CLASSIFIER_REQUEST)
    })
}

/// An error unless permission request `request_id` still waits for its answer. An answer that saves
/// something must be to such a request: [`offered`] reads the history, which keeps answered requests
/// and goes with the session to another project, where an old card's rule was never offered.
fn still_waiting(session: &Session, request_id: u64) -> Result<(), ErrorObject> {
    if session.request_pending(request_id) {
        return Ok(());
    }
    Err(ErrorObject::new(
        codes::INVALID_PARAMS,
        format!(
            "permission request {request_id} no longer waits for an answer: nothing was saved or \
             switched"
        ),
    ))
}

/// An error for an answer to a request or question from before the session was last rebuilt from its
/// record: what asked it ended with that run.
fn refuse_earlier_run(session: &Session, request_id: u64) -> Result<(), ErrorObject> {
    if session.asked_before_start(request_id) {
        return Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            format!(
                "request {request_id} no longer waits for an answer: it was asked before the \
                 session was last started"
            ),
        ));
    }
    Ok(())
}

/// Why `session.delete` refused a caller.
const NOT_A_USER: &str = "deleting a session needs a process of your own on the local socket (not one an agent ran, not a mod's page, not over TCP or SSH): run `imperium session delete` from your own terminal, or delete it in the desktop app";

/// What the agent is told when the program that started its session, not the user, declines.
const DECLINED_BY_CREATOR: &str = "declined by the program that started this session";

impl Connection {
    /// `session.respond`.
    ///
    /// Allowing a permission request is the user's own call, so an agent's command cannot approve
    /// its own; denying narrows, so anyone may (the MCP bridge denies what nobody answered in
    /// time), but a comment on the denial speaks to the agent in the user's name, so it is gated as
    /// allowing is. The one exception is the session's creator, presenting the caller key it was
    /// given at `session.create` (`caller_key_gate`): it answers its own session's requests, as a
    /// subagent's caller does. What outlives the request, a saved rule or the mode switch, is the
    /// user's alone, key or not, and only what the request offered.
    fn answer_permission(&self, params: SessionRespondParams) -> Result<Accepted, ErrorObject> {
        let SessionRespondParams {
            session_id,
            request_id,
            decision,
            caller_key,
            site_choice,
            ..
        } = params;
        // Not even a decline, and not with the session's own caller key.
        if self.state.is_scheduled_session(&session_id) {
            self.user_only_widening(false, "answer a scheduled run's request")?;
        }
        // A lasting site choice is the user's own: a phone or a program answers once only.
        let site_choice = site_choice.map(|choice| {
            let own = caller_key.is_none()
                && self
                    .user_only_widening(false, "save a browser site grant")
                    .is_ok();
            answered_by(choice, own)
        });
        let lasting = matches!(
            decision,
            PermissionDecision::AllowAlways { .. } | PermissionDecision::AllowAndSwitchMode
        );
        let gated = decision != PermissionDecision::Deny;
        if lasting && caller_key.is_some() {
            return Err(forbidden(
                "a session's caller key answers one request at a time: saving a permission rule or \
                 switching the session's mode is the user's own call",
            ));
        }
        if lasting {
            self.user_only_widening(false, "save a permission rule or switch a session's mode")?;
        } else if gated && caller_key.is_none() {
            let what = if decision.allows() {
                "allow a permission request"
            } else {
                "comment on a denied permission request"
            };
            self.user_only_widening(false, what)?;
        }
        let session = self.session(&session_id)?;
        if gated
            && !lasting
            && let Some(key) = &caller_key
        {
            self.caller_key_gate(&session, &session_id, request_id, key)?;
        }
        // Letting a model whose refusals were removed decide permissions is the user's own call
        // everywhere: where nobody can be told from a person (a server), nobody may.
        if decision.allows() && lets_flagged_model_classify(&session, request_id) {
            self.user_only("let a model whose refusals were removed decide permissions")?;
        }
        refuse_earlier_run(&session, request_id)?;
        // A request a program waited too long for was taken back (it was denied and a
        // `permission_withdrawn` event said so): the answer comes too late.
        if session.request_expired(request_id) {
            return Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                format!(
                    "permission request {request_id} expired: it was withdrawn before it was answered"
                ),
            ));
        }
        let decision = match decision {
            PermissionDecision::AllowAlways { rules } => {
                self.save_offered_rules(&session, &session_id, request_id, &rules)?;
                PermissionDecision::AllowAlways { rules }
            }
            PermissionDecision::AllowAndSwitchMode => {
                offered(&session, request_id, PermissionOption::AllowAndSwitchMode)?;
                still_waiting(&session, request_id)?;
                self.state
                    .set_permission_mode(&session, imperium_api::PermissionMode::Auto);
                PermissionDecision::AllowAndSwitchMode
            }
            // The creator is a program, not the user: its bare No does not stop the turn.
            PermissionDecision::Deny
                if caller_key
                    .as_deref()
                    .is_some_and(|key| self.state.caller_key_matches(&session_id, key)) =>
            {
                PermissionDecision::deny_with(DECLINED_BY_CREATOR)
            }
            // A persistent or project agent goes on after a No instead of stopping its turn:
            // nobody may be there to say what to do next.
            PermissionDecision::Deny
                if self.state.project_agents().identity(&session_id).is_some() =>
            {
                PermissionDecision::deny_with("declined")
            }
            decision => decision,
        };
        if let Some(choice) = site_choice {
            session.note_site_choice(request_id, choice);
        }
        let answered = if caller_key.is_some() {
            session.respond_for_program(request_id, decision)
        } else {
            session.respond(request_id, decision)
        };
        answered.map_err(stopped)?;
        Ok(Accepted {})
    }

    /// Saves the rules of an `allow_always` answer to the session's environment. Each must be one
    /// the request suggested: what is saved is never wider than what the user was shown.
    fn save_offered_rules(
        &self,
        session: &Session,
        session_id: &str,
        request_id: u64,
        rules: &[imperium_protocol::permissions::PermissionRule],
    ) -> Result<(), ErrorObject> {
        let suggested = offered(session, request_id, PermissionOption::AllowAlways)?;
        if rules.is_empty() || !rules.iter().all(|rule| suggested.contains(rule)) {
            return Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                "allow_always takes one or more of the request's suggested_rules; add any other \
                 rule with permissions.add_rule",
            ));
        }
        still_waiting(session, request_id)?;
        for rule in rules {
            crate::permissions::add_rule(
                &self.state,
                imperium_protocol::permissions::PermissionAddRuleParams {
                    rule: rule.clone(),
                    environment_id: None,
                    session_id: Some(session_id.to_owned()),
                },
            )?;
        }
        Ok(())
    }

    fn dispatch_delete(
        &self,
        params: SessionDeleteParams,
        later: &mut Option<Later>,
    ) -> Result<Value, ErrorObject> {
        if let Some((pid, accepted_at)) = self.delete_gate(&params.session_id)?
            && crate::peer::may_grant(&self.state, self.identity.as_deref(), pid, accepted_at)
                .is_err()
        {
            return Err(forbidden(NOT_A_USER));
        }
        if self.state.eval_run(&params.session_id).is_none() {
            return self
                .state
                .delete_session(&params.session_id, params.remove_worktrees)
                .map(|result| to_value(&result))
                .map_err(refused);
        }
        // The client's deadline can beat the daemon's. Deletion waits for foreground
        // commands to halt, so their tasks must still be able to run on a single thread.
        let state = Arc::clone(&self.state);
        let owner = Arc::clone(&self.eval_sessions);
        *later = Some(Box::pin(blocking(move || {
            let result = state.delete_session(&params.session_id, params.remove_worktrees)?;
            // Keep disconnect cleanup responsible until the deletion succeeds.
            owner.remove(&params.session_id);
            Ok(to_value(&result))
        })));
        Ok(Value::Null)
    }

    /// Whether this connection may delete sessions with `session.delete`: it is not a paired
    /// device's and the daemon is not a server (`-32010`). `Ok(None)`: yes already (a test that
    /// stands in for the user, or the `imperium` command deleting its own evaluation session).
    /// `Ok(Some(peer))`: if the process on the local socket is the user's own
    /// ([`crate::peer::may_grant`], which the caller checks). A connection with no such process (loopback TCP, which any
    /// mod's page can open with the token) is refused.
    pub(super) fn delete_gate(&self, session_id: &str) -> Result<Option<(u32, u64)>, ErrorObject> {
        if self.allowed.is_some() {
            return Err(forbidden("a paired device cannot delete a session"));
        }
        self.refuse_on_server(server_features::SESSION_DELETE)?;
        #[cfg(feature = "testing")]
        if self.desktop_app_for_tests {
            return Ok(None);
        }
        if self.may_eval() && self.eval_sessions.owns(session_id) {
            return Ok(None);
        }
        self.peer.map(Some).ok_or_else(|| forbidden(NOT_A_USER))
    }

    /// Whether this connection may take over or drive a session's browser
    /// (`session.browser_control`, `session.browser_act`). The browser is signed in to whatever
    /// the user signed in to, and a driven browser skips every approval its tools ask for, so
    /// only the desktop app installed beside `imperium-core`, on the local socket, may: refused
    /// on a server (`-32010`) before any caller is looked at, then for a paired device, a mod's
    /// page (loopback TCP), a plain token holder and any other local process, an agent's
    /// commands included.
    pub(super) fn browser_takeover_gate(&self) -> Result<(), ErrorObject> {
        self.refuse_on_server(server_features::BROWSER_CONTROL)?;
        self.require_desktop_app_for(
            "drive a session's browser",
            "take over or drive a session's browser",
        )
    }

    /// An error unless this connection may start evaluation sessions.
    pub(super) fn eval_forbidden(&self) -> Result<(), ErrorObject> {
        if self.may_eval() {
            Ok(())
        } else {
            Err(ErrorObject::new(
                codes::FORBIDDEN,
                "evaluation sessions are for the imperium command on this machine, not for \
                 phones, mods or the API; the command needs the daemon's local socket \
                 (`daemon.socket`) and is refused over TCP",
            ))
        }
    }

    /// Whether an evaluation session is asked for by the user: [`Self::is_the_user`], and in
    /// tests also a client let in to act as the user, since their process is the daemon itself,
    /// which no peer check takes for the user.
    fn eval_is_the_users(&self) -> bool {
        #[cfg(feature = "testing")]
        if self.state.eval_as_user_over_tcp() && self.may_eval() {
            return true;
        }
        self.is_the_user()
    }

    /// What an evaluation session may be given by a caller that is not the user, the same as
    /// `session.create` and `set_permission_mode`: no folder the protected list holds (also
    /// judged by the store as it saves the environment), no mode that runs edits or everything
    /// unasked, no harness, agent profile or plugin folder of its own choosing, and no
    /// environment whose own permissions allow more. The mode, harness, agent and plugins are open
    /// to a person logged in over SSH from another machine too, and nothing else is.
    fn eval_gate(&self, params: &SessionEvalCreateParams) -> Result<(), ErrorObject> {
        if self.eval_is_the_users() {
            return Ok(());
        }
        if params.environment_id.is_none()
            && let Some(dir) = &params.project_dir
            && let Some(reason) =
                crate::environment_access::protected_folder_refusal(&self.state, dir)
        {
            return Err(forbidden(reason));
        }
        let options = &params.options;
        if let Some(mode) = options.permission_mode.as_deref()
            && let Ok(mode) = mode.parse::<imperium_api::PermissionMode>()
            && let Some(setting) = self.state.settings().permissions.disabled_by(mode)
        {
            return Err(forbidden(format!(
                "the {mode} permission mode is turned off by {setting}"
            )));
        }
        let widening_mode = options.permission_mode.as_deref().is_some_and(|mode| {
            !matches!(
                mode.parse::<imperium_api::PermissionMode>(),
                Ok(imperium_api::PermissionMode::Default
                    | imperium_api::PermissionMode::Plan
                    | imperium_api::PermissionMode::Ask)
            )
        });
        if widening_mode
            || !options.allow.is_empty()
            || options.harness.is_some()
            || options.subagent_harness.is_some()
            || options.variant.flags.contains_key("ratio.trust")
            || options.agent.is_some()
            || !options.plugin_dirs.is_empty()
        {
            self.evaluation_options_gate()?;
        }
        let target = match (&params.environment_id, &params.project_dir) {
            (Some(env), _) => self.state.environments().get(env),
            (None, Some(dir)) => self
                .state
                .environments()
                .existing_for_folder(dir)
                .ok()
                .flatten(),
            (None, None) => None,
        };
        if target
            .as_ref()
            .is_some_and(|env| widening_permissions(&env.permissions))
        {
            self.user_only_widening(
                false,
                "start a session in an environment whose own permissions allow more",
            )?;
        }
        Ok(())
    }

    /// `session.eval_create`: a session with the options of an evaluation run.
    pub(super) fn create_eval_session(
        &self,
        params: SessionEvalCreateParams,
        escalation: bool,
    ) -> Result<(SessionCreateResult, broadcast::Receiver<AgentEvent>), ErrorObject> {
        self.eval_forbidden()?;
        self.eval_gate(&params)?;
        // As binding it in the config: the user's own process, never an agent's or a harness's.
        if escalation && !self.eval_is_the_users() {
            self.user_only_setting_gate("let a run escalate to Consul")?;
        }
        let mut params = params;
        let suite = self.suite_files(&mut params)?;
        // `--sandbox require` with no throwaway sandbox: refused before a session (and so a
        // model call) exists.
        if let Some(refusal) =
            crate::eval::sandbox_refusal(&params.options, params.project_dir.as_deref())
        {
            return Err(refusal);
        }
        let mut prepared = crate::eval::Prepared::new(&params.options, false)
            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
        prepared.escalation = escalation;
        let prepared = Arc::new(prepared);
        let (session, events) = self
            .state
            .create_eval(
                params.environment_id.as_deref(),
                params.project_dir.as_deref(),
                Arc::clone(&prepared),
                !self.eval_is_the_users(),
            )
            .map_err(|error| {
                let code = match &error {
                    CreateError::UnavailableOnServer(feature) => {
                        return errors::unavailable_on_server(feature);
                    }
                    CreateError::Environment(crate::environments::EnvironmentError::Refused(_)) => {
                        codes::FORBIDDEN
                    }
                    CreateError::Project(..)
                    | CreateError::Environment(_)
                    | CreateError::Runtime(_)
                    | CreateError::Worktree(_)
                    | CreateError::Harness(_) => codes::INVALID_PARAMS,
                    CreateError::Model(_) => codes::MODEL_UNAVAILABLE,
                    CreateError::Start(_) => codes::INTERNAL_ERROR,
                };
                ErrorObject::new(code, error.to_string())
            })?;
        let summary = self.state.summary(&session);
        // The environment the store handed the run is the one judged for widening
        // permissions, not the one `eval_gate` saw before: one that allows more is the user's.
        if let Some(env) = summary
            .environment_id
            .as_deref()
            .and_then(|id| self.state.environments().get(id))
            && widening_permissions(&env.permissions)
            && let Err(error) = self.user_only_widening(
                false,
                "start a session in an environment whose own permissions allow more",
            )
        {
            let id = session.id().to_string();
            drop(session);
            let _ = self.state.delete_session(&id, false);
            return Err(error);
        }
        if let Some(files) = suite {
            self.state.start_suite(prepared, files);
        }
        Ok((
            SessionCreateResult {
                session_id: session.id().to_string(),
                model: session.model(),
                isolation: session.isolation().to_string(),
                isolation_notice: summary.isolation_notice,
                environment_id: summary.environment_id,
                folders: summary.folders,
                worktrees: summary.worktrees,
                warnings: Vec::new(),
                caller_key: None,
                permission_envelope_id: None,
            },
            events,
        ))
    }

    /// The suite a request asks to run, its files read; the harness under test leaves the
    /// session's options, so no turn of the session runs it. The files are read and written as
    /// the daemon, so only the user may ask.
    fn suite_files(
        &self,
        params: &mut SessionEvalCreateParams,
    ) -> Result<Option<crate::eval::scored_suite::Files>, ErrorObject> {
        if suite_fields_unset(params) {
            return Ok(None);
        }
        if !self.eval_is_the_users() {
            return Err(ErrorObject::new(
                codes::FORBIDDEN,
                "only the user may run a suite: it reads and writes the files it names",
            ));
        }
        let invalid = |message: String| ErrorObject::new(codes::INVALID_PARAMS, message);
        let (Some(suite), Some(harness)) = (&params.suite, params.options.harness.take()) else {
            return Err(invalid("a suite run needs a suite and a harness".into()));
        };
        if params.options.replay.is_some() || params.options.ratio_tape.is_some() {
            return Err(invalid("a suite run takes no replay or tape option".into()));
        }
        crate::eval::scored_suite::Files::load(
            suite,
            params.baseline.as_deref(),
            params.keep_tapes.as_deref(),
            params.no_wall,
            &harness,
        )
        .map(Some)
        .map_err(invalid)
    }

    pub(super) fn agent_of(
        &self,
        environment_id: &str,
        agent_id: &str,
    ) -> Option<imperium_protocol::agents::EnvironmentAgent> {
        self.state
            .environments()
            .get(environment_id)?
            .agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
    }

    /// `session.control`. Most actions apply at once; switching models and compacting wait for
    /// the session (compaction asks a model for a summary).
    pub(super) fn control(
        &self,
        params: SessionControlParams,
    ) -> impl Future<Output = Result<SessionControlResult, ErrorObject>> + Send + 'static {
        let state = Arc::clone(&self.state);
        let release_id = self.release_id;
        let created_here = self.created_sessions.contains(&params.session_id);
        let is_user = self.is_the_user();
        let scheduled = if self.state.is_scheduled_session(&params.session_id) {
            self.user_only_widening(false, "control a scheduled run's session")
        } else {
            Ok(())
        };
        async move {
            scheduled?;
            // Archiving works on archived sessions too (which are not running).
            match params.action.as_str() {
                "release_on_idle" => {
                    if state.session(&params.session_id).is_none() {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            format!("no running session {}", params.session_id),
                        ));
                    }
                    // Only the user, the session's creator, or anyone once its owner is gone
                    // (a harness that reconnected) claims it: a live connection's task cannot
                    // be taken over and archived by another.
                    if !created_here && !is_user && !state.release_orphaned(&params.session_id) {
                        return Err(forbidden(
                            "another connection holds this session; it can be claimed once                              that connection has ended",
                        ));
                    }
                    state.claim_release(&params.session_id, release_id);
                    return Ok(SessionControlResult::default());
                }
                "archive" => {
                    state.archive(&params.session_id).map_err(archive_error)?;
                    return Ok(SessionControlResult::default());
                }
                "unarchive" => {
                    state.unarchive(&params.session_id).map_err(archive_error)?;
                    return Ok(SessionControlResult::default());
                }
                // A session whose saved conversation cannot be read is not running: the user
                // says what becomes of it, and nobody else.
                action @ ("recover_previous" | "recover_empty") => {
                    if !is_user {
                        return Err(forbidden(
                            "only the user decides what becomes of a conversation that cannot \
                             be read",
                        ));
                    }
                    let recovery = if action == "recover_previous" {
                        imperium_engine::Recovery::PreviousCopy
                    } else {
                        imperium_engine::Recovery::Empty
                    };
                    state
                        .recover_session(&params.session_id, recovery)
                        .map_err(|error| ErrorObject::new(codes::INVALID_PARAMS, error))?;
                    return Ok(SessionControlResult::default());
                }
                // Archived sessions can be renamed too.
                "rename" => {
                    let title = params.title.as_deref().ok_or_else(|| {
                        ErrorObject::new(codes::INVALID_PARAMS, "rename needs title")
                    })?;
                    let renamed =
                        state
                            .set_title(&params.session_id, title, true)
                            .map_err(|error| {
                                ErrorObject::new(
                                    codes::INTERNAL_ERROR,
                                    format!("could not record the title: {error}"),
                                )
                            })?;
                    if !renamed {
                        return Err(ErrorObject::new(
                            codes::SESSION_NOT_FOUND,
                            "no such session",
                        ));
                    }
                    return Ok(SessionControlResult::default());
                }
                _ => {}
            }
            let session = state
                .session(&params.session_id)
                .ok_or_else(|| ErrorObject::new(codes::SESSION_NOT_FOUND, "no such session"))?;
            let fitted = match params.action.as_str() {
                "set_resume_policy" => {
                    session.set_resume_policy(params.resume_policy);
                    None
                }
                "stop" => {
                    session.stop();
                    None
                }
                // Ends the running turn; the session stays as it is and takes its next message.
                // It narrows what runs, as `stop` does, so any caller that reaches the session
                // may ask; only the user's own call is told as theirs.
                "cancel_turn" => {
                    let cause = if is_user {
                        imperium_protocol::session::StopCause::User
                    } else {
                        imperium_protocol::session::StopCause::Other
                    };
                    session.cancel_turn(cause).await.map_err(|_| {
                        ErrorObject::new(codes::SESSION_NOT_FOUND, "the session has ended")
                    })?;
                    None
                }
                "resume" => {
                    if crate::project_agent::held_by_pause(&state, session.id()) {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "its agent is paused; resume the agent (environments.agent_resume)",
                        ));
                    }
                    session.resume_work();
                    None
                }
                "resume_now" => {
                    session.resume_now();
                    if session.run_now().released() {
                        state.release_run_now(&session);
                    }
                    None
                }
                "watch" => {
                    let (Some(repo), Some(number)) = (params.repo, params.pull_request) else {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "watch needs repo and pull_request",
                        ));
                    };
                    // The same check as `pull_requests.bind`: an alias for it, not a way round it.
                    crate::pr_monitor::check_repo(&session, &repo).map_err(refused)?;
                    state.watch(&session, Some((repo, number)));
                    None
                }
                "unwatch" => {
                    state.watch(&session, None);
                    None
                }
                "set_model" => {
                    let model = state
                        .resolve_model(params.model.as_deref())
                        .map_err(|error| {
                            ErrorObject::new(codes::MODEL_UNAVAILABLE, error.to_string())
                        })?;
                    // Checked, not loaded: the session's next turn loads it.
                    state
                        .check_selectable(&model)
                        .map_err(|error| ErrorObject::new(codes::MODEL_UNAVAILABLE, error))?;
                    let spec = model.spec.clone();
                    // A hosted model picked for a session that is local now is first shown
                    // what would leave, and the pick carries that preview's token.
                    let preview = state
                        .hosted_pick(&session, &model)
                        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error))?;
                    if params.dry_run {
                        return Ok(SessionControlResult {
                            hosted_preview: preview,
                            sent: state.hosted_sent(session.id()),
                            ..SessionControlResult::default()
                        });
                    }
                    if let Some(preview) = preview
                        && params.preview_token.as_deref() != Some(preview.token.as_str())
                    {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            format!(
                                "switching this local session to the hosted model {spec} needs \
                                 its preview first (again, if the conversation changed since): \
                                 pick it in the desktop app or with /model in the CLI"
                            ),
                        ));
                    }
                    let switched = if params.summarize_with_previous {
                        session.set_model_summarizing(model).await
                    } else {
                        session.set_model(model).await
                    };
                    let switched = switched.map_err(switch_error)?;
                    if is_user {
                        state.note_agent_choice(session.id(), Some(spec), None, None);
                    }
                    Some(switched)
                }
                "compact" => Some(session.compact().await.map_err(switch_error)?),
                "set_harness" => {
                    let spec = params.harness.as_deref().ok_or_else(|| {
                        ErrorObject::new(codes::INVALID_PARAMS, "set_harness needs harness")
                    })?;
                    let (harness, previous, _notices) = state
                        .set_harness(&session, spec)
                        .await
                        .map_err(|(code, message)| ErrorObject::new(code, message))?;
                    return Ok(SessionControlResult {
                        mode: Some(harness.mode()),
                        previous_mode: Some(previous.mode()),
                        harness: Some(harness),
                        previous_harness: Some(previous),
                        ..SessionControlResult::default()
                    });
                }
                "set_mode" => {
                    let mode = params.mode.ok_or_else(|| {
                        ErrorObject::new(codes::INVALID_PARAMS, "set_mode needs mode")
                    })?;
                    let (harness, previous, _notices) = state
                        .set_mode(&session, mode)
                        .await
                        .map_err(|(code, message)| ErrorObject::new(code, message))?;
                    return Ok(SessionControlResult {
                        mode: Some(harness.mode()),
                        previous_mode: Some(previous.mode()),
                        harness: Some(harness),
                        previous_harness: Some(previous),
                        ..SessionControlResult::default()
                    });
                }
                "set_effort" => {
                    let effort = params
                        .effort
                        .as_deref()
                        .ok_or_else(|| {
                            ErrorObject::new(codes::INVALID_PARAMS, "set_effort needs effort")
                        })?
                        .parse::<imperium_api::Effort>()
                        .map_err(|error| {
                            ErrorObject::new(codes::INVALID_PARAMS, error.to_string())
                        })?;
                    state.set_effort(&session, effort);
                    if is_user {
                        let chosen = effort.as_str().to_string();
                        state.note_agent_choice(session.id(), None, None, Some(chosen));
                    }
                    return Ok(SessionControlResult {
                        effort: Some(session.effort().as_str().to_string()),
                        effort_sent: state.effort_sent(&session),
                        reasoning: Some(
                            session
                                .model()
                                .is_some_and(|model| state.model_reasons(&model)),
                        ),
                        ..SessionControlResult::default()
                    });
                }
                "add_directory" => {
                    if !is_user {
                        return Err(forbidden("only the user adds a folder to a session"));
                    }
                    let folder = added_folder(params.directory.as_deref())
                        .map_err(|error| ErrorObject::new(codes::INVALID_PARAMS, error))?;
                    session.add_folder(folder);
                    None
                }
                "set_permission_mode" => {
                    let mode = params
                        .permission_mode
                        .as_deref()
                        .ok_or_else(|| {
                            ErrorObject::new(
                                codes::INVALID_PARAMS,
                                "set_permission_mode needs permission_mode",
                            )
                        })?
                        .parse::<imperium_api::PermissionMode>()
                        .map_err(|error| {
                            ErrorObject::new(codes::INVALID_PARAMS, error.to_string())
                        })?;
                    if mode == imperium_api::PermissionMode::Full
                        && state.is_scheduled_session(&params.session_id)
                    {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "a scheduled run never runs in the full permission mode",
                        ));
                    }
                    if let Some(setting) = state.settings().permissions.disabled_by(mode) {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            format!("the {mode} permission mode is turned off by {setting}"),
                        ));
                    }
                    state.set_permission_mode(&session, mode);
                    if is_user {
                        let chosen = session.permission_mode().as_str().to_string();
                        state.note_agent_choice(session.id(), None, Some(chosen), None);
                    }
                    return Ok(SessionControlResult {
                        permission_mode: Some(session.permission_mode().as_str().to_string()),
                        ..SessionControlResult::default()
                    });
                }
                "set_pinned" => {
                    let pinned = params.pinned.ok_or_else(|| {
                        ErrorObject::new(codes::INVALID_PARAMS, "set_pinned needs pinned")
                    })?;
                    state.set_pinned(&session, pinned).map_err(|error| {
                        ErrorObject::new(
                            codes::INTERNAL_ERROR,
                            format!("could not record the pin: {error}"),
                        )
                    })?;
                    None
                }
                other => {
                    return Err(ErrorObject::new(
                        codes::INVALID_PARAMS,
                        format!("unknown action {other:?}"),
                    ));
                }
            };
            Ok(match fitted {
                Some(context) => SessionControlResult {
                    reasoning: session.model().map(|model| state.model_reasons(&model)),
                    effort_sent: state.effort_sent(&session),
                    model: session.model(),
                    context: Some(context),
                    sent: state.hosted_sent(session.id()),
                    ..SessionControlResult::default()
                },
                None => SessionControlResult::default(),
            })
        }
    }

    /// The gate of `confirmed: true` on `session.review_commit` and `session.review_pull_request`:
    /// the user's confirmation of a commit, or of a push and a pull request opened with the
    /// user's `gh` login, which the permission rules do not already allow. Only the user gives
    /// it ([`Self::user_only_widening`]); anyone may still ask (`confirmed: false` answers
    /// `needs_confirmation`), and a call the rules allow needs no confirmation. A rule that
    /// denies the tool, or a session that is not running, is the call's own error, after this.
    fn review_confirmation_gate(
        &self,
        confirmed: bool,
        session_id: &str,
        tool: &str,
        what: &str,
    ) -> Result<(), ErrorObject> {
        if confirmed && !crate::review::permitted(&self.state, session_id, tool).unwrap_or(false) {
            self.user_only_widening(false, what)?;
        }
        Ok(())
    }

    /// `session.queue`: lists, edits, removes, or steers an agent's queued messages.
    pub(super) fn queue(
        &self,
        params: SessionQueueParams,
    ) -> Result<SessionQueueResult, ErrorObject> {
        let session = self.session(&params.session_id)?;
        let agent = params.agent_id.as_deref();
        let id = || {
            params
                .id
                .as_deref()
                .ok_or_else(|| ErrorObject::new(codes::INVALID_PARAMS, "this action needs id"))
        };
        // The requests follow the user's queued message: gone with it, or in its new words.
        let root = agent.is_none_or(|agent| agent == imperium_protocol::session::ROOT_AGENT);
        let users = root && self.not_an_agents_process("change a request").is_ok();
        let queued = || {
            let messages = session.queue(agent).ok()?;
            let id = params.id.as_deref()?;
            messages.into_iter().find(|message| message.id == id)
        };
        match params.action.as_str() {
            "list" => {}
            "remove" => {
                let removed = queued();
                session.remove_queued(agent, id()?).map_err(queue_error)?;
                if let Some(message) = removed.filter(|message| users && message.user_typed) {
                    self.state
                        .forget_requests(&params.session_id, &message.text);
                }
            }
            // Steering a queued message into the running turn, or rewriting one, is a turn's
            // text like `session.send`'s: the same gate.
            "steer" => {
                self.steering_gate(&params.session_id, "steer a queued message in this session")?;
                session.steer_queued(agent, id()?).map_err(queue_error)?;
            }
            "edit" => {
                self.steering_gate(&params.session_id, "edit a queued message in this session")?;
                let text = params
                    .text
                    .clone()
                    .ok_or_else(|| ErrorObject::new(codes::INVALID_PARAMS, "edit needs text"))?;
                let edited = queued();
                session
                    .edit_queued(agent, id()?, text.clone())
                    .map_err(queue_error)?;
                if let Some(message) = edited.filter(|message| users && message.user_typed) {
                    self.state
                        .forget_requests(&params.session_id, &message.text);
                    if let Err(error) = self.state.record_requests(&params.session_id, &text) {
                        tracing::warn!(session = %params.session_id, %error,
                            "could not record the requests");
                    }
                }
            }
            other => {
                return Err(ErrorObject::new(
                    codes::INVALID_PARAMS,
                    format!("unknown queue action {other:?}; use list, edit, remove, or steer"),
                ));
            }
        }
        Ok(SessionQueueResult {
            messages: session.queue(agent).map_err(queue_error)?,
        })
    }

    /// `session.builtin` (and `session.init`): sends the command's built-in prompt as an
    /// ordinary user message.
    fn send_builtin(
        &self,
        session_id: String,
        command: BuiltinCommand,
        args: &str,
        confirm_budget: Option<bool>,
    ) -> Result<SessionSendResult, ErrorObject> {
        self.steering_gate(&session_id, "start a turn in this session")?;
        let text = builtin_text(command, args);
        self.send_message(SessionSendParams {
            session_id,
            text,
            mode: None,
            agent_id: None,
            confirm_budget,
            attachments: Vec::new(),
            // A built-in prompt, not one the user wrote: nothing in it is expanded.
            typed: false,
        })
    }

    /// `session.send`, also what `session.init` sends.
    fn send_message(&self, params: SessionSendParams) -> Result<SessionSendResult, ErrorObject> {
        // A turn in a persistent agent's session, an agent-bound one or one in an environment
        // whose own permissions allow more is the user's own to start or steer.
        self.steering_gate(&params.session_id, "send a message to this session")?;
        let session = self.session(&params.session_id)?;
        // A workflow run that is over takes no message: nothing would hold what it started to
        // the run's caps.
        if self.state.summary(&session).kind.as_deref()
            == Some(imperium_protocol::methods::WORKFLOW_SESSION_KIND)
            && !self.state.workflow_is_live(&params.session_id)
        {
            return Err(invalid_params(
                "this workflow run is over and takes no further message; resume it or start a new run",
            ));
        }
        // What the user writes into a session an agent started makes its work the user's.
        if self.is_the_user() {
            self.state.budgets().user_took(&params.session_id);
        }
        // Anyone but the harness that made the session writing to it takes it over.
        self.state
            .release_taken_over(&params.session_id, self.release_id);
        // A message that starts a turn waits on the session's budgets; steering
        // joins a running turn, which always finishes. When only a subagent works,
        // there is no turn to join: the message starts one.
        let steering = params.mode == Some(imperium_protocol::session::SendMode::Steer)
            && session.status().0 == imperium_protocol::session::SessionStatus::Working
            && session.agents().iter().any(|agent| {
                agent.agent_id == imperium_protocol::session::ROOT_AGENT
                    && agent.status == imperium_protocol::session::AgentStatus::Running
            });
        if !steering {
            crate::budgets::check(
                &self.state,
                &params.session_id,
                params.confirm_budget == Some(true),
            )?;
        }
        // A turn the user steers is one the user is waiting for.
        if steering {
            self.state
                .approvals()
                .user_steered(session.id(), session.turn_message());
        }
        // A person writing to background work wants an answer now: it stops giving
        // way to the load.
        if session.is_background() {
            self.state.release_run_now(&session);
        }
        // A persistent or project agent takes only so many waiting messages.
        if !steering
            && params
                .agent_id
                .as_deref()
                .is_none_or(|agent| agent == imperium_protocol::session::ROOT_AGENT)
            && self
                .state
                .project_agents()
                .identity(&params.session_id)
                .is_some()
            && crate::state::queue_full(&session, None)
        {
            return Err(queue_full_error());
        }
        let attachments = crate::attachments::verify(&self.state, &session, &params.attachments)?;
        // What a person typed is recorded before the turn can start.
        let recorded = self.types_a_request(&params).then(|| params.text.clone());
        if let Some(text) = &recorded
            && let Err(error) = self.state.record_requests(&params.session_id, text)
        {
            tracing::warn!(session = %params.session_id, %error, "could not record the requests");
        }
        let forget = || {
            if let Some(text) = &recorded {
                self.state.forget_requests(&params.session_id, text);
            }
        };
        if !steering
            && self.may_trigger_workflow(&params)
            && let Some(offer) = self.state.workflow_offer(&params.session_id, &params.text)
        {
            let id = session
                .send_with_offer(params.text.clone(), attachments, offer)
                .map_err(|_| {
                    forget();
                    queue_error(QueueError::Closed)
                })?;
            return Ok(SessionSendResult { id });
        }
        let id = session
            .send_with_attachments(
                params.text.clone(),
                attachments,
                params.mode.unwrap_or_default(),
                params.agent_id.as_deref(),
                // The client says a person typed it (the chat, the desktop composer, a headless
                // run's task, and a paired phone client may); left out (`mcp-serve`, a mod, an
                // older client, any other caller) the text reaches the model as written.
                params.typed,
            )
            .map_err(|error| {
                forget();
                queue_error(error)
            })?;
        Ok(SessionSendResult { id })
    }

    /// Whether the message's requests are the user's to keep: a client says a person typed it,
    /// to the root agent. Schedules, hooks, workflows, other agents, mods and tools never set
    /// `typed`. The app's own composer comes over loopback TCP, so this does not ask for
    /// [`Self::is_the_user`]; an agent's process on the local socket is not believed.
    fn types_a_request(&self, params: &SessionSendParams) -> bool {
        params.typed
            && params
                .agent_id
                .as_deref()
                .is_none_or(|id| id == imperium_protocol::session::ROOT_AGENT)
            && self.not_an_agents_process("record a request").is_ok()
    }

    /// Refuses a caller on the local socket that is not the user: an agent's command. A paired
    /// device and a connection without a process of its own (the app's window) pass.
    fn not_an_agents_process(&self, what: &str) -> Result<(), ErrorObject> {
        if self.peer.is_none() || self.allowed.is_some() {
            return Ok(());
        }
        self.user_only_widening(false, what)
    }

    /// Whether this message's words may offer a workflow run: a person typed it, to the root
    /// agent, and the caller is that person (their own client or a paired device). An agent's
    /// process fails the second test whatever it claims; `mcp-serve`, a mod, a schedule and an
    /// agent's message never set `typed`.
    pub(super) fn may_trigger_workflow(&self, params: &SessionSendParams) -> bool {
        params.typed
            && params
                .agent_id
                .as_deref()
                .is_none_or(|id| id == imperium_protocol::session::ROOT_AGENT)
            && self.user_or_phone(true, "start a workflow run").is_ok()
    }

    pub(super) fn session(&self, id: &str) -> Result<Arc<Session>, ErrorObject> {
        // What is sent to a session on its way to another project would run under the old one.
        if self.state.is_moving(id) {
            return Err(ErrorObject::new(
                codes::SESSION_BUSY,
                "the session is being moved to another project; try again in a moment",
            ));
        }
        self.state
            .session(id)
            .ok_or_else(|| ErrorObject::new(codes::SESSION_NOT_FOUND, format!("no session {id:?}")))
    }
}

/// The refusal of a message to an agent whose queue is full.
pub(super) fn queue_full_error() -> ErrorObject {
    ErrorObject::new(
        codes::SESSION_BUSY,
        format!(
            "not sent: {} messages already wait for this agent; let it work through them or \
             remove some",
            crate::state::AGENT_QUEUE_LIMIT
        ),
    )
}

/// The built-in prompt a command sends as the user's message.
pub(super) fn builtin_text(command: BuiltinCommand, args: &str) -> String {
    match command {
        BuiltinCommand::Init => imperium_engine::init_prompt(Some(args)),
        BuiltinCommand::CodeReview => {
            imperium_engine::review_prompt(imperium_engine::ReviewKind::Code, args)
        }
        BuiltinCommand::SecurityReview => {
            imperium_engine::review_prompt(imperium_engine::ReviewKind::Security, args)
        }
    }
}

/// `session.skills`: what `/` completes to in the session.
fn slash_skills(
    session: &imperium_engine::Session,
) -> imperium_protocol::methods::SessionSkillsResult {
    imperium_protocol::methods::SessionSkillsResult {
        skills: session
            .slash_skills()
            .into_iter()
            .map(|skill| imperium_protocol::methods::SessionSkill {
                name: skill.full_name(),
                description: skill.description,
                argument_hint: skill.argument_hint,
                origin: skill.origin,
                kind: None,
            })
            .chain(session.slash_prompts().into_iter().map(|prompt| {
                let hint: Vec<String> = prompt
                    .arguments
                    .iter()
                    .map(|argument| {
                        if argument.required {
                            format!("<{}>", argument.name)
                        } else {
                            format!("[{}]", argument.name)
                        }
                    })
                    .collect();
                imperium_protocol::methods::SessionSkill {
                    name: prompt.command,
                    description: prompt.description,
                    argument_hint: (!hint.is_empty()).then(|| hint.join(" ")),
                    origin: format!("mcp:{}", prompt.server),
                    kind: Some(imperium_protocol::methods::SessionSkillKind::McpPrompt),
                }
            }))
            .collect(),
    }
}

/// Whether an environment's own permissions allow more than the user's rules alone: a path grant
/// or an allow rule (deny and ask rules only narrow).
pub(crate) fn widening_permissions(
    permissions: &imperium_protocol::permissions::PermissionSet,
) -> bool {
    !permissions.grants.is_empty()
        || permissions
            .rules
            .iter()
            .any(|rule| rule.action == imperium_protocol::permissions::RuleAction::Allow)
}

/// The events of `history` from index `after` on; all of them when `after` is `None`, none when
/// it is past the end.
fn history_after<T>(mut history: Vec<T>, after: Option<u64>) -> Vec<T> {
    if let Some(after) = after {
        let skip = usize::try_from(after).map_or(history.len(), |n| n.min(history.len()));
        history.drain(..skip);
    }
    history
}

/// The folder `add_directory` names: an existing folder by absolute path (`~` allowed), never a
/// whole disk.
fn added_folder(directory: Option<&str>) -> Result<std::path::PathBuf, String> {
    let text = directory
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or("add_directory needs directory")?;
    let path = std::path::PathBuf::from(imperium_policy::permissions::expand_home(text));
    if !path.is_absolute() {
        return Err("the folder needs an absolute path".into());
    }
    let folder = path
        .canonicalize()
        .ok()
        .filter(|folder| folder.is_dir())
        .ok_or("there is no folder at that path")?;
    if folder.parent().is_none() {
        return Err("a whole disk cannot be added".into());
    }
    Ok(folder)
}

/// A site answer as its giver may make it: only the user's own call saves one.
fn answered_by(choice: BrowserSiteChoice, own: bool) -> BrowserSiteChoice {
    match choice {
        BrowserSiteChoice::Always if !own => BrowserSiteChoice::AllowOnce,
        BrowserSiteChoice::Never if !own => BrowserSiteChoice::DenyOnce,
        choice => choice,
    }
}

/// A prompt preview runs nothing, so it refuses the suite fields rather than drop them unread.
fn preview_suite_refusal(params: &SessionEvalCreateParams) -> Result<(), ErrorObject> {
    if suite_fields_unset(params) {
        return Ok(());
    }
    Err(ErrorObject::new(
        codes::INVALID_PARAMS,
        "a prompt preview takes no suite, baseline, keep_tapes or no_wall",
    ))
}

/// Whether a request asks for no suite evaluation.
fn suite_fields_unset(params: &SessionEvalCreateParams) -> bool {
    params.suite.is_none()
        && params.baseline.is_none()
        && params.keep_tapes.is_none()
        && !params.no_wall
}

#[cfg(test)]
mod suite_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn any_suite_field_makes_a_suite_request_and_a_plain_one_is_not() {
        let request = |field: Option<(&str, serde_json::Value)>| {
            let mut value = json!({"options": {
                "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"},
            }});
            if let Some((name, set)) = field {
                value[name] = set;
            }
            serde_json::from_value::<SessionEvalCreateParams>(value).unwrap()
        };
        assert!(suite_fields_unset(&request(None)));
        for field in [
            ("suite", json!("s.toml")),
            ("baseline", json!("r.json")),
            ("keep_tapes", json!("tapes")),
            ("no_wall", json!(true)),
        ] {
            let name = field.0;
            let asked = request(Some(field));
            assert!(!suite_fields_unset(&asked), "{name}");
            assert!(preview_suite_refusal(&asked).is_err(), "{name}");
        }
    }
}

#[cfg(test)]
mod added_folder_tests {
    use super::added_folder;

    #[test]
    fn only_an_existing_folder_below_a_disk_root_is_added() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().display().to_string();
        assert!(added_folder(Some(&text)).is_ok());
        for refused in [None, Some(""), Some("relative/folder"), Some("/")] {
            assert!(added_folder(refused).is_err(), "{refused:?}");
        }
    }
}

#[cfg(test)]
mod site_choice_tests {
    use super::*;

    #[test]
    fn a_phone_or_program_saves_no_site_grant() {
        use BrowserSiteChoice::{AllowOnce, Always, DenyOnce, Never};
        assert_eq!(answered_by(Always, false), AllowOnce);
        assert_eq!(answered_by(Never, false), DenyOnce);
        assert_eq!(answered_by(Always, true), Always);
        assert_eq!(answered_by(Never, true), Never);
    }
}

#[cfg(test)]
mod history_after_tests {
    use super::history_after;

    #[test]
    fn history_is_cut_at_the_cursor() {
        let all = vec![1, 2, 3, 4];
        assert_eq!(history_after(all.clone(), None), all);
        assert_eq!(history_after(all.clone(), Some(0)), all);
        assert_eq!(history_after(all.clone(), Some(3)), vec![4]);
        assert_eq!(history_after(all.clone(), Some(4)), Vec::<i32>::new());
        assert_eq!(history_after(all, Some(u64::MAX)), Vec::<i32>::new());
    }
}
