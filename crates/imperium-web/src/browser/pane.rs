//! The user's live pane: the newest frame of the active tab, pulled by the one caller that shows
//! it. Nothing is streamed until the pane asks, a pane that stops asking is stopped after
//! [`IDLE`], and only the newest frame is ever held, so a slow caller drops frames and memory
//! stays bounded. Frames are not blacked out: only the desktop app may be given them.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::Mutex;
use tokio::time::Instant;

use super::screencast::Screencast;
use super::tools::BrowserSetup;

/// A pane that has not asked for this long is no longer shown.
const IDLE: Duration = Duration::from_secs(3);
/// How long a call waits for a new frame; a still page sends none.
const WAIT: Duration = Duration::from_millis(150);

/// What the user does in the pane beyond `session.browser_act`'s actions. Positions are
/// fractions (0 to 1) of the page's visible width and height.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PaneInput {
    Mouse { phase: MousePhase, x: f64, y: f64 },
    Resize { width: u32, height: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MousePhase {
    Down,
    Move,
    Up,
}

#[derive(Default)]
struct Shown {
    /// The screencast and the tab it shows.
    cast: Option<(String, Screencast)>,
    asked: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Pane {
    shown: Arc<Mutex<Shown>>,
}

impl fmt::Debug for Pane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pane")
    }
}

/// Drops the screencast once the pane has stopped asking.
fn watch(shown: Arc<Mutex<Shown>>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(IDLE).await;
            let mut shown = shown.lock().await;
            if shown.asked.is_none_or(|asked| asked.elapsed() >= IDLE) {
                shown.cast = None;
            }
            if shown.cast.is_none() {
                break;
            }
        }
    });
}

impl BrowserSetup {
    /// The pane is shown (`show`) or hidden; returns a new frame (base64 JPEG) if there is one.
    /// Never starts the browser. `input` is refused unless the user drives.
    pub async fn pane(
        &self,
        show: bool,
        input: Option<PaneInput>,
    ) -> Result<Option<String>, String> {
        let mut shown = self.takeover.pane.shown.lock().await;
        if !show {
            shown.cast = None;
            return Ok(None);
        }
        if input.is_some() && !self.takeover.user_driving() {
            return Err("take the browser over before driving it".into());
        }
        shown.asked = Some(Instant::now());
        // An agent's call holds the browser for its whole duration: the pane must not wait for
        // it, and the running screencast needs no browser.
        let guard = if input.is_some() {
            Some(self.instance.lock().await)
        } else {
            self.instance.try_lock().ok()
        };
        if let Some(mut guard) = guard {
            let Some(browser) = guard.as_mut() else {
                shown.cast = None;
                return Ok(None);
            };
            if let Some(input) = input {
                self.takeover.touch_by_user();
                browser.pane_input(input).await?;
                browser.touch();
            }
            let tab = browser.active_tab();
            if shown.cast.as_ref().is_none_or(|(known, _)| *known != tab) {
                let idle = shown.cast.is_none();
                shown.cast = None;
                shown.cast = Some((tab, browser.screencast().await?));
                if idle {
                    watch(Arc::clone(&self.takeover.pane.shown));
                }
            }
        }
        let Some((_, cast)) = shown.cast.as_mut() else {
            return Ok(None);
        };
        match tokio::time::timeout(WAIT, cast.next()).await {
            Ok(Some(frame)) => Ok(Some(frame)),
            Ok(None) => {
                shown.cast = None;
                Ok(None)
            }
            Err(_) => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::service::{BrowserConfig, BrowserService, ProfileMode};

    #[test]
    fn the_pane_input_is_decoded() {
        let input: PaneInput =
            serde_json::from_str(r#"{"type":"mouse","phase":"down","x":0.5,"y":0.25}"#).unwrap();
        assert_eq!(
            input,
            PaneInput::Mouse {
                phase: MousePhase::Down,
                x: 0.5,
                y: 0.25
            }
        );
        let input: PaneInput =
            serde_json::from_str(r#"{"type":"resize","width":800,"height":600}"#).unwrap();
        assert_eq!(
            input,
            PaneInput::Resize {
                width: 800,
                height: 600
            }
        );
    }

    /// Nothing streams when no pane is shown, and a pane never starts the browser.
    #[tokio::test]
    async fn a_hidden_pane_or_a_browser_not_running_streams_nothing() {
        let home = tempfile::tempdir().unwrap();
        let service = BrowserService::new(BrowserConfig::new(
            "no-browser".into(),
            home.path().to_path_buf(),
            true,
        ));
        let setup = service.session("s1", ProfileMode::Isolated);
        assert_eq!(setup.pane(false, None).await, Ok(None));
        assert_eq!(setup.pane(true, None).await, Ok(None));
        assert!(setup.instance.lock().await.is_none());
        let drive = PaneInput::Resize {
            width: 800,
            height: 600,
        };
        assert!(setup.pane(true, Some(drive)).await.is_err());
    }
}
