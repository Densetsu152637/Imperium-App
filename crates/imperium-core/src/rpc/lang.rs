//! The `lang` methods. Who may call them is decided in `access.rs`.

use std::sync::Arc;

use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::*;
use serde_json::Value;

use super::{Connection, Dispatch, call_later};
use crate::lang::semantic::LangSemanticTokens;

macro_rules! lang {
    ($self:ident, $c:ident, $method:ty, $params:ty, $run:expr) => {
        call_later::<$method, _>($c.params.take(), $c.later, |params: $params| {
            let state = Arc::clone(&$self.state);
            async move {
                let run = $run;
                run(state, params)
                    .await
                    .map_err(|why: String| ErrorObject::new(codes::INVALID_PARAMS, why))
            }
        })
    };
}

impl Connection {
    /// The `lang` methods: `None` for a method of another group.
    pub(super) fn dispatch_lang(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        use crate::DaemonState;
        Some(match c.method {
            LangCheck::NAME => lang!(
                self,
                c,
                LangCheck,
                LangCheckParams,
                |_: Arc<DaemonState>, p| async move { crate::lang::check(p).await }
            ),
            LangOpen::NAME => lang!(
                self,
                c,
                LangOpen,
                LangOpenParams,
                |s: Arc<DaemonState>, p| async move { crate::lang::open(&s, p).await }
            ),
            LangChange::NAME => lang!(
                self,
                c,
                LangChange,
                LangOpenParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::change(&s, p).map(|()| Accepted::default())
                }
            ),
            LangDidSave::NAME => lang!(
                self,
                c,
                LangDidSave,
                LangFileParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::did_save(&s, &p).map(|()| Accepted::default())
                }
            ),
            LangClose::NAME => lang!(
                self,
                c,
                LangClose,
                LangFileParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::close(&s, &p).map(|()| Accepted::default())
                }
            ),
            LangStatus::NAME => lang!(
                self,
                c,
                LangStatus,
                LangProjectParams,
                |s: Arc<DaemonState>, p| async move { crate::lang::status(&s, &p) }
            ),
            LangCompletion::NAME => lang!(
                self,
                c,
                LangCompletion,
                LangPositionParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::ask(&s, "textDocument/completion", p).await
                }
            ),
            LangHover::NAME => lang!(
                self,
                c,
                LangHover,
                LangPositionParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::ask(&s, "textDocument/hover", p).await
                }
            ),
            LangActions::NAME => lang!(
                self,
                c,
                LangActions,
                LangPositionParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::ask(&s, "textDocument/codeAction", p).await
                }
            ),
            LangFormat::NAME => lang!(
                self,
                c,
                LangFormat,
                LangPositionParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::ask(&s, "textDocument/formatting", p).await
                }
            ),
            LangSemanticTokens::NAME => lang!(
                self,
                c,
                LangSemanticTokens,
                LangFileParams,
                |s: Arc<DaemonState>, p| async move { crate::lang::semantic::tokens(&s, p).await }
            ),
            LangRunAction::NAME => lang!(
                self,
                c,
                LangRunAction,
                LangRunActionParams,
                |s: Arc<DaemonState>, p| async move { crate::lang::run_action(&s, p).await }
            ),
            LangResume::NAME => lang!(
                self,
                c,
                LangResume,
                LangProjectParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::resume(&s, &p).map(|()| Accepted::default())
                }
            ),
            LangKeepPaused::NAME => lang!(
                self,
                c,
                LangKeepPaused,
                LangProjectParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::keep_paused(&s, &p).map(|()| Accepted::default())
                }
            ),
            LangSetBuildCode::NAME => lang!(
                self,
                c,
                LangSetBuildCode,
                LangSetBuildCodeParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::set_build_code(&s, &p).map(|()| Accepted::default())
                }
            ),
            LangConsent::NAME => lang!(
                self,
                c,
                LangConsent,
                LangConsentParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::consent(&s, &p).map(|()| Accepted::default())
                }
            ),
            LangApproveProgram::NAME => lang!(
                self,
                c,
                LangApproveProgram,
                LangApproveProgramParams,
                |s: Arc<DaemonState>, p| async move {
                    crate::lang::approve_program(&s, &p).map(|()| Accepted::default())
                }
            ),
            _ => return None,
        })
    }
}
