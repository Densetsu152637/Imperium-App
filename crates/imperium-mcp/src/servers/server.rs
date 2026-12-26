//! One running server: its client, its supervised process and its restart budget.

use super::handshake::initialize;
use super::limits::{RESTART_WINDOW, RESTARTS};
use super::runtime::Slot;
use super::spawn::launch;
use super::{McpTool, ServerSpec};
use crate::client::{Client, TokenSource};
use imperium_api::PromptInfo;
use imperium_tools::{EndWatch, Ended, Supervised};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The part of a server that a restart replaces.
pub(super) struct Live {
    pub(super) client: Arc<Client>,
    /// The server process for stdio servers; dropping it stops the server and what it started.
    pub(super) process: Option<Supervised>,
}

pub(super) struct Server {
    pub(super) runtime: Arc<Slot>,
    pub(super) name: String,
    pub(super) spec: ServerSpec,
    pub(super) auth: Option<Arc<dyn TokenSource>>,
    pub(super) tools: Vec<McpTool>,
    /// The prompts it listed when it started, for slash commands.
    pub(super) prompts: Vec<PromptInfo>,
    pub(super) live: tokio::sync::Mutex<Live>,
    pub(super) restarts: Mutex<Restarts>,
}

/// When a cap-stopped server was started again, and whether it has been given up on.
#[derive(Default)]
pub(super) struct Restarts {
    /// The starts inside the window, newest last.
    pub(super) starts: VecDeque<Instant>,
    /// Set when a start was refused: no start is made again, whatever time has passed, until the
    /// session starts the server (a new [`Server`]).
    pub(super) given_up: bool,
}

impl Restarts {
    /// Whether the server may be started again at `now`, and counts the start when it may.
    pub(super) fn allow(&mut self, now: Instant) -> bool {
        if self.given_up {
            return false;
        }
        while self
            .starts
            .front()
            .is_some_and(|at| now.duration_since(*at) > RESTART_WINDOW)
        {
            self.starts.pop_front();
        }
        if self.starts.len() >= RESTARTS {
            self.given_up = true;
            return false;
        }
        self.starts.push_back(now);
        true
    }
}

impl Server {
    /// The client to ask, with a view of how its process ends. A stdio server that a cap stopped
    /// is started again first, unless it has been started [`RESTARTS`] times in the last
    /// [`RESTART_WINDOW`]: then the call fails with the reason, and the server stays failed
    /// (for good, not for another window) until the session starts it again.
    pub(super) async fn client(&self) -> Result<(Arc<Client>, Option<EndWatch>), String> {
        let mut live = self.live.lock().await;
        let watch = live.process.as_ref().map(Supervised::watch);
        let stopped = if live.client.stream_closed() {
            Self::stopped_by_cap(watch.as_ref()).await
        } else {
            match watch.as_ref().and_then(EndWatch::ended) {
                Some(Ended::Limited(text)) => Some(text),
                _ => None,
            }
        };
        let Some(stopped) = stopped else {
            return Ok((Arc::clone(&live.client), watch));
        };
        {
            let allowed = self
                .restarts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .allow(Instant::now());
            if !allowed {
                return Err(format!(
                    "MCP server {} stays failed: {stopped} It was stopped {RESTARTS} times in \
                        {} minutes and is not started again until the session starts it.",
                    self.name,
                    RESTART_WINDOW.as_secs() / 60
                ));
            }
        }
        self.runtime.begin();
        let (client, process) = launch(&self.spec, self.auth.clone())
            .await
            .inspect_err(|_| {
                self.runtime.failed(None, None);
            })?;
        self.runtime.starting(&client, process.as_ref());
        if let Err(error) = initialize(&client, &self.spec).await {
            let (reason, ended) = failed_start(process.as_ref(), error.to_string()).await;
            self.runtime.failed(ended, process.as_ref());
            return Err(format!(
                "MCP server {} did not restart: {reason}",
                self.name
            ));
        }
        live.client = Arc::clone(&client);
        live.process = process;
        self.runtime.connected(&client, live.process.as_ref());
        let watch = live.process.as_ref().map(Supervised::watch);
        Ok((client, watch))
    }

    /// The text for a call that failed on the transport when a cap stopped the server (the
    /// process's ending can trail its pipe closing a little).
    ///
    /// `watch` is the view of the process the call talked to, taken before the call: another call
    /// may have started the server again since, and the cap's text is the old process's.
    pub(super) async fn stopped_by_cap(watch: Option<&EndWatch>) -> Option<String> {
        let watch = watch?;
        if let Some(Ended::Limited(text)) = watch.ended() {
            return Some(text);
        }
        // Not yet known: the pipe closed first. A short wait settles it; a server that just
        // died of something else costs this much.
        match watch.ended_within(SETTLE).await {
            Some(Ended::Limited(text)) => Some(text),
            _ => None,
        }
    }
}

/// How long a server's ending is waited for after its pipe closed: the process's ending can
/// trail it a little.
pub(super) const SETTLE: Duration = Duration::from_millis(500);

/// Why a start failed: the cap's own text when a cap stopped the process meanwhile
/// (`failed: memory limit ...`), else `error`.
pub(super) async fn failed_start(
    process: Option<&Supervised>,
    error: String,
) -> (String, Option<Ended>) {
    let landed = match process {
        Some(process) => process.ended_within(SETTLE).await,
        None => None,
    };
    let reason = match &landed {
        Some(Ended::Limited(text)) => format!("failed: {text}"),
        _ => error,
    };
    (reason, landed)
}
