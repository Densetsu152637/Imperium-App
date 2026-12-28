//! `files.*`: the file pane's view of a session's folders, and the user's saves.
//!
//! The reads are answered only to the user's own process, gated like `session.run_tool`
//! ([`Connection::user_only_widening`]): a paired phone is refused before a handler runs (the
//! phone's allowed methods do not name them, `phone.rs`), and so is a process an agent ran (it
//! carries the spawn mark), a plain token holder on loopback TCP and anyone under `sshd`. The
//! desktop app is the user's own process. On a server, where no caller can be told from a
//! person, the calls stay open to token holders as `session.run_tool` does. Nothing here is
//! offered to agents as a tool.
//!
//! `files.write` has the narrower gate of `terminal.*` ([`Connection::terminal_admitted`]): the
//! installed desktop app run by a person (a release build, for a release daemon), asked once per
//! connection, and nobody on a server. It runs before the params are read. `files.write_enabled`
//! turns saving off for the app too.

use imperium_protocol::methods::{Accepted, ProjectTrustParams, ProjectsTrust, ProjectsUntrust};
use imperium_protocol::methods::{
    FILE_BUSY, FILE_CONFLICT, FileContent, FilesBaseline, FilesBaselineParams, FilesBaselineResult,
    FilesList, FilesListParams, FilesListResult, FilesLocate, FilesLocateParams, FilesLocateResult,
    FilesRead, FilesReadParams, FilesRoots, FilesRootsParams, FilesRootsResult, FilesStat,
    FilesStatParams, FilesStatResult, FilesWrite, FilesWriteParams, FilesWriteResult,
};

use super::*;
use crate::files::FilesError;

/// What the gate's refusal finishes: "a paired device cannot ...".
const GATE: &str = "read a session's files";

fn files_error(error: FilesError) -> ErrorObject {
    let code = match &error {
        FilesError::NoSession(_) | FilesError::Archived(_) => codes::SESSION_NOT_FOUND,
        FilesError::Unavailable(_) | FilesError::Join(_) | FilesError::Io(_) => {
            codes::INTERNAL_ERROR
        }
        FilesError::Remote
        | FilesError::Moving
        | FilesError::NoRoot(_)
        | FilesError::BadPath(_)
        | FilesError::Replaced(_)
        | FilesError::Unidentified(..)
        | FilesError::Missing
        | FilesError::Outside
        | FilesError::NotAFile
        | FilesError::TooMany(_)
        | FilesError::BadSave(_)
        | FilesError::Open(_) => codes::INVALID_PARAMS,
        FilesError::SavesOff | FilesError::Refused(_) | FilesError::Needs(_) => codes::FORBIDDEN,
        FilesError::Conflict(_) => FILE_CONFLICT,
        FilesError::Busy => FILE_BUSY,
    };
    let mut answer = ErrorObject::new(code, error.to_string());
    answer.data = match &error {
        FilesError::Needs(needs) => Some(json!({ "needs": needs })),
        FilesError::Conflict(now) => Some(to_value(now)),
        _ => None,
    };
    answer
}

impl Connection {
    /// Whether this connection may save files: the gate and the verdict of the terminals, in
    /// words of its own.
    fn save_admitted(&mut self) -> Result<(), ErrorObject> {
        const DENIED: &str = "permission denied: files are saved only from the desktop app";
        if self.allowed.is_some() {
            return Err(ErrorObject::new(
                codes::FORBIDDEN,
                format!("{DENIED}, not from a paired device"),
            ));
        }
        self.terminal_admitted().map_err(|refused| {
            let why = refused.message.split_once("desktop app: ");
            let why = why.map_or(refused.message.as_str(), |(_, why)| why);
            ErrorObject::new(refused.code, format!("{DENIED}: {why}"))
        })
    }

    /// The `files` methods: `None` for a method of another group.
    pub(super) fn dispatch_files(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            FilesRoots::NAME => call::<FilesRoots>(c.params.take(), |params: FilesRootsParams| {
                self.user_only_widening(false, GATE)?;
                self.state
                    .files_roots(&params.session_id)
                    .map(|roots| FilesRootsResult { roots })
                    .map_err(files_error)
            }),
            FilesRead::NAME => {
                call_later::<FilesRead, _>(c.params.take(), c.later, |params: FilesReadParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let content: FileContent =
                            state.files_read(params).await.map_err(files_error)?;
                        Ok(content)
                    }
                })
            }
            FilesList::NAME => {
                call_later::<FilesList, _>(c.params.take(), c.later, |params: FilesListParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let listed: FilesListResult =
                            state.files_list(params).await.map_err(files_error)?;
                        Ok(listed)
                    }
                })
            }
            FilesLocate::NAME => call_later::<FilesLocate, _>(
                c.params.take(),
                c.later,
                |params: FilesLocateParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let located: FilesLocateResult =
                            state.files_locate(params).await.map_err(files_error)?;
                        Ok(located)
                    }
                },
            ),
            FilesStat::NAME => {
                call_later::<FilesStat, _>(c.params.take(), c.later, |params: FilesStatParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let stat: FilesStatResult =
                            state.files_stat(params).await.map_err(files_error)?;
                        Ok(stat)
                    }
                })
            }
            FilesBaseline::NAME => call_later::<FilesBaseline, _>(
                c.params.take(),
                c.later,
                |params: FilesBaselineParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let found: FilesBaselineResult =
                            state.files_baseline(params).await.map_err(files_error)?;
                        Ok(found)
                    }
                },
            ),
            FilesWrite::NAME => {
                if let Err(refused) = self.save_admitted() {
                    return Some(Err(refused));
                }
                call_later::<FilesWrite, _>(c.params.take(), c.later, |params: FilesWriteParams| {
                    let state = Arc::clone(&self.state);
                    async move {
                        let root = params.root;
                        let (session, path, text) = (
                            params.session_id.clone(),
                            params.path.clone(),
                            params.text.clone(),
                        );
                        let saved: FilesWriteResult =
                            state.files_write(params).await.map_err(files_error)?;
                        // The user's own save of a build file pauses no language server.
                        crate::lang::user_saved(&state, &session, &path, &text);
                        if let Some(session) = state.session(&session) {
                            let workspace = session.workspace();
                            if let Some(folder) = workspace.roots().get(root as usize) {
                                workspace.record_user_save(&folder.join(&path));
                            }
                        }
                        Ok(saved)
                    }
                })
            }
            ProjectsTrust::NAME => {
                if let Err(refused) = self.save_admitted() {
                    return Some(Err(refused));
                }
                call::<ProjectsTrust>(c.params.take(), |params: ProjectTrustParams| {
                    crate::project_trust::trust(&self.state, &params.path)
                        .map_err(|why| ErrorObject::new(codes::INVALID_PARAMS, why))?;
                    Ok(Accepted::default())
                })
            }
            ProjectsUntrust::NAME => {
                if let Err(refused) = self.save_admitted() {
                    return Some(Err(refused));
                }
                call::<ProjectsUntrust>(c.params.take(), |params: ProjectTrustParams| {
                    crate::project_trust::untrust(&self.state, &params.path)
                        .map_err(|why| ErrorObject::new(codes::INVALID_PARAMS, why))?;
                    Ok(Accepted::default())
                })
            }
            _ => return None,
        })
    }
}
