//! The `handover.*` calls this daemon serves, and the freeze every other call meets when a
//! session runs on another computer. Who may call them is the protocol's gate (`access.rs`).

#[cfg(feature = "handover")]
use imperium_protocol::methods::{
    Accepted, HandoverActivate, HandoverBringBack, HandoverCancel, HandoverClose, HandoverFreeze,
    HandoverHello, HandoverHelloResult, HandoverPreviewCall, HandoverPut, HandoverRead,
    HandoverReadResult, HandoverRelease, HandoverStart, HandoverStateCall, HandoverUnreturned,
};
use imperium_protocol::methods::{
    HandoverBranchHere, HandoverDecide, HandoverDecideParams, HandoverPeerParams, HandoverState,
    HandoverStatus, HandoverStatusResult,
};
use serde_json::Value;

use super::*;
#[cfg(feature = "handover")]
use crate::handover::{Epoch, Request};
use crate::handover::{Loaded, State};

/// The calls that add to a session, change it or take it away.
const FROZEN: &[&str] = &[
    "session.agent_ask",
    "session.agent_cancel",
    "session.agent_resume",
    "session.answer",
    "session.browser_act",
    "session.browser_control",
    "session.builtin",
    "session.checkpoint",
    "session.control",
    "session.declassify",
    "session.delete",
    "session.erase",
    "session.init",
    "session.merge",
    "session.move",
    "session.plan_review_respond",
    "session.queue",
    "session.respond",
    "session.review_commit",
    "session.review_hunk",
    "session.review_pull_request",
    "session.rewind",
    "session.run_tool",
    "session.send",
    "session.suggestion_respond",
    "session.tool_result",
    "schedules.create",
    "pull_requests.bind",
    "pull_requests.set_auto_merge",
    "pull_requests.set_monitor",
    "workflows.run",
];

impl Connection {
    pub(super) fn handover_gate(
        &self,
        method: &str,
        params: Option<&Value>,
    ) -> Result<(), ErrorObject> {
        if !FROZEN.contains(&method) {
            return Ok(());
        }
        let named = ["session_id", "into"]
            .iter()
            .filter_map(|key| params?.get(key)?.as_str());
        for id in named {
            if let Some(why) = self.state.handover_refusal(id) {
                return Err(ErrorObject::new(codes::SESSION_BUSY, why));
            }
        }
        Ok(())
    }

    pub(super) fn dispatch_handover(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            HandoverStatus::NAME => call::<HandoverStatus>(c.params.take(), |params| {
                Ok(self.handover_status(&params.session_id))
            }),
            HandoverBranchHere::NAME => call::<HandoverBranchHere>(c.params.take(), |params| {
                let HandoverPeerParams { session_id, .. } = params;
                self.keep(&session_id)?;
                Ok(self.handover_status(&session_id))
            }),
            HandoverDecide::NAME => call::<HandoverDecide>(c.params.take(), |params| {
                let HandoverDecideParams { session_id, choice } = params;
                // The operator's `list` and `erase` on a server that takes hand-overs.
                #[cfg(feature = "handover")]
                match choice.as_str() {
                    "list" => {
                        let mut status = self.handover_status(&session_id);
                        status.unreturned = self.state.handover_lines();
                        return Ok(status);
                    }
                    "erase" => {
                        self.state.far_erase(&session_id).map_err(refused)?;
                        return Ok(self.handover_status(&session_id));
                    }
                    "forget" => {
                        let agents = self
                            .peer
                            .is_some_and(|(pid, _)| crate::peer::is_agents(pid));
                        if self.allowed.is_some() || agents {
                            return Err(refused("only the user forgets a copy".into()));
                        }
                        self.state.forget_far_copy(&session_id).map_err(refused)?;
                        return Ok(self.handover_status(&session_id));
                    }
                    "files" | "apply" | "apply_held" => {
                        // Only the user's own computer: never a process an agent ran or a
                        // narrowed caller.
                        let agents = self
                            .peer
                            .is_some_and(|(pid, _)| crate::peer::is_agents(pid));
                        if self.allowed.is_some() || agents {
                            return Err(refused("only the user applies returned files".into()));
                        }
                        let report = self
                            .state
                            .returned_files(&session_id, &choice)
                            .map_err(refused)?;
                        let mut status = self.handover_status(&session_id);
                        status.question = Some(report.summary);
                        status.unreturned = report.lines;
                        return Ok(status);
                    }
                    _ => {}
                }
                if choice != "keep" {
                    return Err(ErrorObject::new(
                        codes::INVALID_PARAMS,
                        "only `keep` can be chosen until the other computer can be reached",
                    ));
                }
                // `all`: the one decision for every session a restore froze.
                if session_id == "all" {
                    self.state
                        .keep_all_handed_over()
                        .map_err(|why| ErrorObject::new(codes::INVALID_PARAMS, why))?;
                } else {
                    self.keep(&session_id)?;
                }
                Ok(self.handover_status(&session_id))
            }),
            #[cfg(feature = "handover")]
            method => {
                return self
                    .dispatch_home(method, c)
                    .or_else(|| self.dispatch_far(method, c));
            }
            #[cfg(not(feature = "handover"))]
            _ => return None,
        })
    }

    /// The user's calls on the computer that owns a session. They answer later: each one talks
    /// to the other computer.
    #[cfg(feature = "handover")]
    fn dispatch_home(
        &mut self,
        method: &str,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        // `handover.close` is also what home asks of the far side: home's own record tells.
        let closing_home = method == HandoverClose::NAME
            && c.params.as_ref().and_then(|params| {
                match self
                    .state
                    .handover_record(params.get("session_id")?.as_str()?)
                {
                    Loaded::Record(record) => Some(matches!(record.state, State::Home(_))),
                    _ => None,
                }
            }) == Some(true);
        let ours = closing_home
            || [
                HandoverPreviewCall::NAME,
                HandoverStart::NAME,
                HandoverBringBack::NAME,
            ]
            .contains(&method);
        if !ours {
            return None;
        }
        // Only the user starts these: no agent, hook, server, phone or schedule.
        let gate = self
            .user_only("hand a session to another computer or back")
            .and_then(|()| {
                let agents = self
                    .peer
                    .is_some_and(|(pid, _)| crate::peer::is_agents(pid));
                if self.allowed.is_some() || agents {
                    return Err(refused("only you can hand a session over".into()));
                }
                Ok(())
            });
        if let Err(error) = gate {
            return Some(Err(error));
        }
        let state = Arc::clone(&self.state);
        Some(match method {
            HandoverPreviewCall::NAME => call_later::<HandoverPreviewCall, _>(
                c.params.take(),
                c.later,
                |params| async move { state.handover_preview(params).await.map_err(refused) },
            ),
            HandoverStart::NAME => {
                call_later::<HandoverStart, _>(c.params.take(), c.later, |params| async move {
                    state.handover_start(params).await.map_err(refused)
                })
            }
            HandoverBringBack::NAME => call_later::<HandoverBringBack, _>(
                c.params.take(),
                c.later,
                |params: HandoverPeerParams| async move {
                    state
                        .handover_bring_back(params.session_id)
                        .await
                        .map_err(refused)
                },
            ),
            _ => call_later::<HandoverClose, _>(
                c.params.take(),
                c.later,
                |params: HandoverPeerParams| async move {
                    state
                        .handover_close_far(params.session_id)
                        .await
                        .map_err(refused)
                },
            ),
        })
    }

    /// The calls of the computer that hands a session to this one.
    #[cfg(feature = "handover")]
    fn dispatch_far(
        &mut self,
        method: &str,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        let known = [
            HandoverHello::NAME,
            HandoverPut::NAME,
            HandoverActivate::NAME,
            HandoverStateCall::NAME,
            HandoverCancel::NAME,
            HandoverFreeze::NAME,
            HandoverRead::NAME,
            HandoverRelease::NAME,
            HandoverUnreturned::NAME,
            HandoverClose::NAME,
        ];
        if !known.contains(&method) {
            return None;
        }
        if let Err(error) = self.far_gate() {
            return Some(Err(error));
        }
        let state = Arc::clone(&self.state);
        let request = |params: HandoverPeerParams, to: fn(Epoch) -> Request| {
            state
                .far_request(&params.session_id, to(Epoch(params.epoch)))
                .map_err(refused)
        };
        Some(match method {
            HandoverHello::NAME => call::<HandoverHello>(c.params.take(), |_| {
                Ok(HandoverHelloResult {
                    computer: std::env::var("COMPUTERNAME")
                        .or_else(|_| std::env::var("HOSTNAME"))
                        .unwrap_or_else(|_| "server".into()),
                    accepts: true,
                    files: state.handover_files_on(),
                    environments: Vec::new(),
                    models: Vec::new(),
                })
            }),
            HandoverPut::NAME => {
                let peer = self.client_name.clone().unwrap_or_else(|| "home".into());
                call::<HandoverPut>(c.params.take(), |params| {
                    let piece = base64::engine::general_purpose::STANDARD
                        .decode(&params.data)
                        .map_err(|_| refused("a piece is not base64".into()))?;
                    if params.files {
                        state
                            .far_put_files(
                                &params.session_id,
                                Epoch(params.epoch),
                                params.offset,
                                &piece,
                                params.last,
                                &params.left_out,
                            )
                            .map_err(refused)?;
                        return Ok(Accepted {});
                    }
                    state
                        .far_put(
                            &params.session_id,
                            &peer,
                            Epoch(params.epoch),
                            params.offset,
                            &piece,
                            params.last,
                        )
                        .map_err(refused)?;
                    Ok(Accepted {})
                })
            }
            HandoverActivate::NAME => call::<HandoverActivate>(c.params.take(), |params| {
                request(params, Request::Activate)
            }),
            HandoverRelease::NAME => call::<HandoverRelease>(c.params.take(), |params| {
                request(params, Request::Activate)
            }),
            HandoverCancel::NAME => {
                call::<HandoverCancel>(c.params.take(), |params| request(params, Request::Cancel))
            }
            HandoverFreeze::NAME => {
                call::<HandoverFreeze>(c.params.take(), |params| request(params, Request::Freeze))
            }
            HandoverStateCall::NAME => call::<HandoverStateCall>(c.params.take(), |params| {
                state.far_state(&params.session_id).map_err(refused)
            }),
            HandoverUnreturned::NAME => call::<HandoverUnreturned>(c.params.take(), |params| {
                state.far_unreturned(&params.session_id).map_err(refused)
            }),
            HandoverRead::NAME => call::<HandoverRead>(c.params.take(), |params| {
                let (piece, size) = state
                    .far_read(
                        &params.session_id,
                        Epoch(params.epoch),
                        params.offset,
                        params.files,
                    )
                    .map_err(refused)?;
                Ok(HandoverReadResult {
                    data: base64::engine::general_purpose::STANDARD.encode(piece),
                    size,
                })
            }),
            _ => {
                // The declared params have no field for the hash of the agreed list.
                let agreed = c
                    .params
                    .as_ref()
                    .and_then(|params| params.get("list_sha256")?.as_str())
                    .map(str::to_string);
                call::<HandoverClose>(c.params.take(), |params| {
                    state
                        .far_close(&params.session_id, Epoch(params.epoch), agreed.as_deref())
                        .map_err(refused)
                })
            }
        })
    }

    /// Taking hand-overs is off unless the operator turned it on, and no process an agent ran
    /// may use it. The caller's scope was judged by `bundle_gate`.
    #[cfg(feature = "handover")]
    fn far_gate(&self) -> Result<(), ErrorObject> {
        let agents = self
            .peer
            .is_some_and(|(pid, _)| crate::peer::is_agents(pid));
        if self.allowed.is_some() || agents || !self.state.handover_accepts() {
            return Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                "this computer does not take hand-overs from this caller",
            ));
        }
        Ok(())
    }

    fn keep(&self, id: &str) -> Result<(), ErrorObject> {
        self.state
            .keep_handed_over(id)
            .map(drop)
            .map_err(|why| ErrorObject::new(codes::INVALID_PARAMS, why))
    }

    fn handover_status(&self, id: &str) -> HandoverStatusResult {
        #[cfg(feature = "handover")]
        let away = self.state.handover_away(id);
        #[cfg(not(feature = "handover"))]
        let away = false;
        let question = self.state.handover_refusal(id);
        let (state, computer) = match self.state.handover_record(id) {
            Loaded::Never => (HandoverState::None, None),
            Loaded::Unreadable => (HandoverState::Frozen, None),
            Loaded::Record(record) => {
                let state = match record.state {
                    State::Home(_) if away => HandoverState::Active,
                    State::Home(_) | State::Far(_) if question.is_some() => HandoverState::Frozen,
                    State::Home(_) => HandoverState::None,
                    State::Far(_) => HandoverState::Active,
                };
                (state, Some(record.peer))
            }
        };
        HandoverStatusResult {
            state,
            computer,
            unreturned: Vec::new(),
            question,
            start_unavailable: !cfg!(feature = "handover"),
        }
    }
}

#[cfg(feature = "handover")]
fn refused(why: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, why)
}
