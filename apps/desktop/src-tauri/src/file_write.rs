//! The file save relay: the editor's `files.write` goes through the app's own connection on the
//! daemon's local socket, never through the webview's, which a mod's page could use too
//! (docs/07-desktop-ui.md#file-save-relay).
//!
//! `files_write` is answered only when all of this holds, and nothing is sent otherwise: the call
//! comes from the app's own page in one of its own windows; the app's environment holds no loader,
//! `WebView2` or inspector override; no main-context mod or `WebView2` policy has been seen
//! (`mod_latch.rs`, shared with the terminal relay); and the daemon token the window names is the
//! local socket daemon's (never a remote server's window). The install state is asked before every
//! save. The text of a file is never logged.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use imperium_client::{Client, ClientError};
use imperium_protocol::methods::{
    FilesWrite, FilesWriteParams, FilesWriteResult, LangActions, LangChange, LangClose,
    LangCompletion, LangDidSave, LangFormat, LangHover, LangKeepPaused, LangOpen,
    LangProjectParams, LangResume, LangRunAction, Method, ModList, ModListParams,
    ProjectTrustParams, ProjectsTrust, ProjectsUntrust,
};
use serde::Serialize;
use serde_json::Value;
use tauri::{Runtime, WebviewWindow};

use crate::mod_latch::ModLatch;
use crate::plugin_approval::{Guard, connect, local_endpoint, own_window};
use crate::terminal::{inspector_variable, own_page};

/// How long the daemon may take to say what is installed.
const MODS_TIMEOUT: Duration = Duration::from_secs(15);
/// How long it may take to save.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

/// The only methods `lang_request` passes on: what the editor needs for a buffer. Nothing that
/// approves, resumes or changes settings is here. An action the user picked may be run; its edits
/// come back for review and nothing is written.
const LANG_METHODS: [&str; 10] = [
    LangOpen::NAME,
    LangChange::NAME,
    LangDidSave::NAME,
    LangClose::NAME,
    LangCompletion::NAME,
    LangHover::NAME,
    LangActions::NAME,
    LangRunAction::NAME,
    LangFormat::NAME,
    // Declared by the daemon, not the protocol crate.
    "lang.semantic_tokens",
];

/// Why a save was not made. The daemon's errors keep their code and data (`FILE_CONFLICT` with the
/// file as it is now, `FILE_BUSY`, `-32005` with what needs confirming); the app's own refusals
/// have no code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub code: Option<i32>,
    pub message: String,
    pub data: Option<Value>,
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Refusal {
            code: None,
            message,
            data: None,
        }
    }
}

impl From<ClientError> for Refusal {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::Rpc(error) => Refusal {
                code: Some(error.code),
                message: error.message,
                data: error.data,
            },
            other => other.to_string().into(),
        }
    }
}

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One connection to the daemon.
pub(crate) trait Session: Send {
    fn call(&mut self, method: &'static str, params: Value) -> Boxed<'_, Result<Value, Refusal>>;
}

/// The daemon on this computer's local socket.
pub(crate) trait Daemon: Send + Sync {
    /// Its per-launch token.
    fn token(&self) -> Result<String, String>;
    fn connect(&self) -> Boxed<'_, Result<Box<dyn Session>, String>>;
}

struct Local;

impl Daemon for Local {
    fn token(&self) -> Result<String, String> {
        Ok(local_endpoint()?.token)
    }

    fn connect(&self) -> Boxed<'_, Result<Box<dyn Session>, String>> {
        Box::pin(async {
            let client = connect(env!("CARGO_PKG_VERSION").into()).await?;
            Ok(Box::new(client) as Box<dyn Session>)
        })
    }
}

impl Session for Client {
    fn call(&mut self, method: &'static str, params: Value) -> Boxed<'_, Result<Value, Refusal>> {
        Box::pin(async move { self.call_value(method, params).await.map_err(Refusal::from) })
    }
}

async fn ask<M: Method>(
    session: &mut dyn Session,
    params: M::Params,
    limit: Duration,
) -> Result<M::Result, Refusal> {
    let params = serde_json::to_value(params).map_err(|error| error.to_string())?;
    let answer = tokio::time::timeout(limit, session.call(M::NAME, params))
        .await
        .map_err(|_| format!("{} did not answer in time", M::NAME))??;
    Ok(serde_json::from_value(answer).map_err(|error| error.to_string())?)
}

pub struct FileRelay {
    latch: ModLatch,
    daemon: Box<dyn Daemon>,
    inspector: Option<String>,
}

impl FileRelay {
    pub fn new(latch: ModLatch) -> Self {
        let names: Vec<String> = std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        Self {
            latch,
            daemon: Box::new(Local),
            inspector: inspector_variable(names.iter().map(String::as_str)),
        }
    }

    #[cfg(test)]
    pub(crate) fn with(latch: ModLatch, daemon: Box<dyn Daemon>) -> Self {
        Self {
            latch,
            daemon,
            inspector: None,
        }
    }

    /// Refuses before anything is sent, except what the daemon must be asked.
    fn gate<R: Runtime>(
        &self,
        window: &WebviewWindow<R>,
        headers: &tauri::http::HeaderMap,
        guard: &Guard,
        attached: &str,
    ) -> Result<(), String> {
        if !own_window(window.label()) {
            return Err("files are saved only from the app's own windows".into());
        }
        own_page(window.url().ok().as_ref(), headers)
            .map_err(|_| "files are saved only from the app's own pages".to_string())?;
        if let Some(variable) = guard.refused().or(self.inspector.as_deref()) {
            return Err(format!(
                "{variable} is set in this app's environment, which could change what the app \
                 loads or let another process drive it: start Imperium without it. Files cannot be \
                 saved."
            ));
        }
        self.latch.refusal()?;
        crate::remote_servers::refuse_local(window)?;
        crate::runtime_call::attached_to_local(attached, &self.daemon.token()?)
    }

    async fn save(&self, params: FilesWriteParams) -> Result<FilesWriteResult, Refusal> {
        let mut session = self.daemon.connect().await?;
        let mods = ask::<ModList>(session.as_mut(), ModListParams {}, MODS_TIMEOUT).await?;
        self.latch.judge(&mods)?;
        ask::<FilesWrite>(session.as_mut(), params, WRITE_TIMEOUT).await
    }

    /// Passes one allowed language call on.
    async fn language(&self, method: &str, params: Value) -> Result<Value, Refusal> {
        let Some(method) = LANG_METHODS.into_iter().find(|known| *known == method) else {
            return Err("that language call is not allowed".to_string().into());
        };
        let mut session = self.daemon.connect().await?;
        let mods = ask::<ModList>(session.as_mut(), ModListParams {}, MODS_TIMEOUT).await?;
        self.latch.judge(&mods)?;
        tokio::time::timeout(WRITE_TIMEOUT, session.call(method, params))
            .await
            .map_err(|_| format!("{method} did not answer in time"))?
    }

    /// Sends `projects.trust` or `projects.untrust` for `path`.
    async fn project<M: Method<Params = ProjectTrustParams>>(
        &self,
        path: String,
    ) -> Result<(), Refusal> {
        self.user_call::<M>(ProjectTrustParams { path }).await
    }

    /// Sends one of the user's own project calls, past the same mod check.
    async fn user_call<M: Method>(&self, params: M::Params) -> Result<(), Refusal> {
        let mut session = self.daemon.connect().await?;
        let mods = ask::<ModList>(session.as_mut(), ModListParams {}, MODS_TIMEOUT).await?;
        self.latch.judge(&mods)?;
        ask::<M>(session.as_mut(), params, WRITE_TIMEOUT).await?;
        Ok(())
    }
}

/// Saves the user's text to a file of a session. `daemon` is the per-launch token of the daemon
/// the window is attached to.
#[tauri::command]
pub async fn files_write<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, FileRelay>,
    daemon: String,
    params: FilesWriteParams,
) -> Result<FilesWriteResult, Refusal> {
    relay.gate(&window, request.headers(), &guard, &daemon)?;
    relay.save(params).await
}

/// The user trusts a project folder, from the app's own page.
#[tauri::command]
pub async fn projects_trust<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, FileRelay>,
    daemon: String,
    path: String,
) -> Result<(), Refusal> {
    relay.gate(&window, request.headers(), &guard, &daemon)?;
    relay.project::<ProjectsTrust>(path).await
}

/// The user stops trusting a project folder, from the app's own page.
#[tauri::command]
pub async fn projects_untrust<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, FileRelay>,
    daemon: String,
    path: String,
) -> Result<(), Refusal> {
    relay.gate(&window, request.headers(), &guard, &daemon)?;
    relay.project::<ProjectsUntrust>(path).await
}

/// The editor's language calls for its buffers, on the app's own connection.
#[tauri::command]
pub async fn lang_request<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, FileRelay>,
    daemon: String,
    method: String,
    params: Value,
) -> Result<Value, Refusal> {
    relay.gate(&window, request.headers(), &guard, &daemon)?;
    relay.language(&method, params).await
}

/// The user accepts a paused project's changed files: its language servers may start again.
#[tauri::command]
pub async fn lang_resume<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, FileRelay>,
    daemon: String,
    path: String,
) -> Result<(), Refusal> {
    relay.gate(&window, request.headers(), &guard, &daemon)?;
    relay
        .user_call::<LangResume>(LangProjectParams { path })
        .await
}

/// The user leaves a project's language servers paused.
#[tauri::command]
pub async fn lang_keep_paused<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, FileRelay>,
    daemon: String,
    path: String,
) -> Result<(), Refusal> {
    relay.gate(&window, request.headers(), &guard, &daemon)?;
    relay
        .user_call::<LangKeepPaused>(LangProjectParams { path })
        .await
}

#[cfg(test)]
#[path = "file_write_tests.rs"]
mod tests;
