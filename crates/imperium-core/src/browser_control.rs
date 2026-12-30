//! The user driving a session's browser (`session.browser_control`, `session.browser_act`):
//! the Browser panel takes the agent's browser over, acts in it, and gives it back. While the
//! user drives, the agent's browser tools are refused (see `imperium_web::Takeover`).

use std::sync::Arc;

use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    BrowserActParams, BrowserActResult, BrowserControlParams, BrowserControlResult, BrowserPage,
    BrowserTab, Method,
};
use imperium_protocol::session::SessionEvent;
use imperium_web::BrowserSetup;
use imperium_web::browser::{PaneInput, View};

use crate::DaemonState;

fn page(view: View) -> BrowserPage {
    BrowserPage {
        url: view.url,
        title: view.title,
        screenshot: view.screenshot,
        tab: Some(view.tab),
        tabs: view
            .tabs
            .into_iter()
            .map(|tab| BrowserTab {
                id: tab.id,
                url: tab.url,
                title: tab.title,
                active: tab.active,
            })
            .collect(),
        shared_cookies: false,
        signed_in: false,
        cookie_sites: Vec::new(),
    }
}

fn view_event(page: &BrowserPage) -> SessionEvent {
    SessionEvent::BrowserView {
        url: page.url.clone(),
        title: page.title.clone(),
        screenshot: page.screenshot.clone(),
        tab: page.tab.clone(),
        tabs: page.tabs.clone(),
    }
}

/// Adds what the panel shows about the cookies: domain names only, never values.
async fn badge(browser: &BrowserSetup, page: &mut BrowserPage) {
    let badge = browser.cookie_badge().await;
    page.shared_cookies = badge.shared_cookies;
    page.signed_in = badge.signed_in;
    page.cookie_sites = badge.cookie_sites;
}

/// The session's browser; browser tools being off is the one way it can be missing.
pub(crate) fn browser_of(
    state: &DaemonState,
    session_id: &str,
) -> Result<BrowserSetup, ErrorObject> {
    if state.session(session_id).is_none() {
        return Err(ErrorObject::new(
            codes::SESSION_NOT_FOUND,
            format!("no session {session_id}"),
        ));
    }
    state.browser_of(session_id).ok_or_else(|| {
        ErrorObject::new(
            codes::INVALID_PARAMS,
            "this session has no browser (web.browser is off or no Chrome, Chromium, or Edge was found)",
        )
    })
}

/// `session.browser_control`.
pub(crate) async fn control(
    state: Arc<DaemonState>,
    params: BrowserControlParams,
) -> Result<BrowserControlResult, ErrorObject> {
    let browser = browser_of(&state, &params.session_id)?;
    let session = state
        .session(&params.session_id)
        .ok_or_else(|| ErrorObject::new(codes::SESSION_NOT_FOUND, "the session has ended"))?;
    if !params.user {
        if browser.give_back() {
            session.notify(SessionEvent::BrowserControl { user: false });
        }
        return Ok(BrowserControlResult { view: None });
    }
    let changed = !browser.takeover.user_driving();
    let mut view = browser
        .take_over()
        .await
        .map(page)
        .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
    badge(&browser, &mut view).await;
    if changed {
        session.notify(SessionEvent::BrowserControl { user: true });
    }
    session.notify(view_event(&view));
    Ok(BrowserControlResult { view: Some(view) })
}

/// `session.browser_pane`: the live pane asks for the newest frame. Declared here and in the
/// desktop app (`browser_takeover.rs`), not in the protocol crate: only the app calls it. A
/// frame goes to the caller alone and is never an event, so no phone or other client sees it.
pub(crate) struct SessionBrowserPane;

impl Method for SessionBrowserPane {
    const NAME: &'static str = "session.browser_pane";
    type Params = PaneParams;
    type Result = PaneResult;
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct PaneParams {
    pub session_id: String,
    /// False when the pane is hidden or closed.
    pub show: bool,
    #[serde(default, skip_serializing)]
    pub input: Option<PaneInput>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct PaneResult {
    /// A base64 JPEG; absent when nothing changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
}

pub(crate) async fn pane(
    state: Arc<DaemonState>,
    params: PaneParams,
) -> Result<PaneResult, ErrorObject> {
    let browser = browser_of(&state, &params.session_id)?;
    let frame = browser
        .pane(params.show, params.input)
        .await
        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
    Ok(PaneResult { frame })
}

/// `session.browser_act`.
pub(crate) async fn act(
    state: Arc<DaemonState>,
    params: BrowserActParams,
) -> Result<BrowserActResult, ErrorObject> {
    let browser = browser_of(&state, &params.session_id)?;
    let mut view = browser
        .user_act(&params.action)
        .await
        .map(page)
        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
    badge(&browser, &mut view).await;
    if let Some(session) = state.session(&params.session_id) {
        session.notify(view_event(&view));
    }
    Ok(BrowserActResult { view })
}
