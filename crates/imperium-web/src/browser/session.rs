//! One session's browser: a browser context of a process (its own cookie jar, or the profile's
//! default one) and the tabs the session has in it, driven over the process's debugger
//! connection. After each action a screenshot is taken so the desktop app can mirror the page.
//!
//! The debugger is reached only through the pipe the browser inherits (`--remote-debugging-pipe`,
//! [`crate::launch`]): the browser opens no TCP port, so no other process on the machine can
//! attach to the signed-in profile and read its cookies. Tabs are listed, opened and closed with
//! `Target.*` commands, and the active tab is driven through a session of its own on the
//! connection (`Target.attachToTarget` with `flatten`). Other sessions' tabs in the same
//! process are never listed, switched to or closed.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use imperium_protocol::methods::BrowserAction;
use serde_json::{Value, json};

use super::conn::{Conn, LiveGuard};
use super::fetch_guard::{self, Judge};
use super::find::{self, FindModel};
use super::host::{ProcessHost, refuse_downloads_in};
use super::page_model::{
    self, DEFAULT_DEPTH, Filter, MAX_DEPTH, MAX_OUTPUT, Page, RefMap, STYLES, TreeRequest, Viewport,
};
use super::proxy::{Proxy, ProxyConfig};
use super::screencast::Screencast;
use super::{
    DOWNLOAD_POLL, LOAD_TIMEOUT, MAX_PENDING_DOWNLOADS, MAX_TABS, PendingDownload, REQUEST_TIMEOUT,
    TabInfo, View,
};
use crate::tabs::{self, Listed, TabRec};

/// A session's browser.
pub struct Browser {
    host: Arc<ProcessHost>,
    conn: Arc<Conn>,
    /// The browser context this session's tabs are in.
    context: String,
    /// The context was made for this session (a cookie jar of its own, ended with it); false
    /// for the profile's default context, shared with other sessions.
    isolated: bool,
    /// The debugger session of the active tab, on the process's connection.
    session: String,
    /// Open tabs in the order they were opened; `session` talks to the one labelled `active`.
    tabs: Vec<TabRec>,
    active: u32,
    next_tab: u32,
    /// Tabs the pages opened themselves, not yet reported to the agent.
    opened_by_pages: Vec<String>,
    /// The last URL the browser listed for each open tab (by label), for the approval rules.
    tab_urls: Vec<(u32, String)>,
    pending_downloads: Vec<PendingDownload>,
    /// The refs each tab has given out (by tab label), while it stays on the document they were
    /// made for.
    refs: HashMap<u32, RefMap>,
    /// The isolated world scripts run in, for the active tab's current document: its debugger
    /// session, the main frame's loader id, and the execution context's never-reused id.
    world: Option<(String, String, String)>,
    /// The debugger sessions on which the runtime reports its execution contexts.
    runtime_on: Vec<String>,
    /// The proxy of a context of its own, which ends with it.
    _proxy: Option<Proxy>,
    /// This session's place in the process's site guards, once it has one.
    guard: Option<u64>,
    /// The console and request log, with `browser.diagnostics`.
    pub(super) diagnostics: Option<super::diagnostics::Log>,
    /// A page read in this context held a credential field: `browser_eval` stays refused.
    pub(super) saw_credential: bool,
    /// When a tool last used this browser, for closing it when idle.
    last_used: Instant,
    /// The tabs and context are already closed.
    closed: bool,
    _live: LiveGuard,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser").finish_non_exhaustive()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.close_now();
    }
}

impl Browser {
    /// A session's browser in `host`: a context of its own when `isolated` gives its proxy
    /// (nothing of it is kept when it ends, and its traffic goes through that proxy, which ends
    /// with it), else the profile's default one; with a first blank tab.
    pub(crate) async fn start(
        host: Arc<ProcessHost>,
        isolated: Option<ProxyConfig>,
        live: LiveGuard,
    ) -> Result<Self, String> {
        let conn = Arc::clone(&host.conn);
        let Some(proxy) = isolated else {
            let context = host.default_context.clone();
            let mut browser = Browser::assemble(host, context, false, live);
            browser.create_tab().await?;
            return Ok(browser);
        };
        // Before the context, which is told where it is: loopback included, as for the process.
        let proxy = Proxy::start(&proxy).await.map_err(|error| {
            format!("could not start the browser context's network proxy: {error}")
        })?;
        let made = conn
            .call(
                LOAD_TIMEOUT,
                None,
                "Target.createBrowserContext",
                json!({
                    "proxyServer": format!("http://{}", proxy.address()),
                    "proxyBypassList": "<-loopback>",
                }),
            )
            .await
            .map_err(|error| format!("could not open a browser context: {error}"))?;
        let id = made["browserContextId"]
            .as_str()
            .filter(|id| tabs::is_target_id(id))
            .ok_or("the browser made a context without a usable id")?
            .to_string();
        // From here the context is the browser's, so it is ended with it however this goes
        // (an error, or the caller giving up and dropping this future).
        let mut browser = Browser::assemble(host, id.clone(), true, live);
        browser._proxy = Some(proxy);
        // A context of its own refuses downloads on its own account.
        refuse_downloads_in(&conn, Some(&id)).await?;
        browser.create_tab().await?;
        Ok(browser)
    }

    /// A browser with no tab yet.
    pub(crate) fn assemble(
        host: Arc<ProcessHost>,
        context: String,
        isolated: bool,
        live: LiveGuard,
    ) -> Self {
        Browser {
            conn: Arc::clone(&host.conn),
            host,
            context,
            isolated,
            session: String::new(),
            tabs: Vec::new(),
            active: 0,
            next_tab: 1,
            opened_by_pages: Vec::new(),
            tab_urls: Vec::new(),
            pending_downloads: Vec::new(),
            refs: HashMap::new(),
            world: None,
            runtime_on: Vec::new(),
            _proxy: None,
            guard: None,
            diagnostics: None,
            saw_credential: false,
            last_used: Instant::now(),
            closed: false,
            _live: live,
        }
    }

    /// Closes this session's tabs, and its context if it has one of its own; nothing is
    /// awaited. A context that is ended takes its cookies, storage and cache with it.
    pub(crate) fn close_now(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        // What this session's tabs started is no one else's to be told.
        let targets: Vec<&str> = self.tabs.iter().map(|tab| tab.target.as_str()).collect();
        self.conn.take_downloads(|params| {
            params["frameId"]
                .as_str()
                .is_some_and(|frame| targets.contains(&frame))
        });
        self.conn.forget_attached(&self.session);
        if let Some(owner) = self.guard.take() {
            self.guards().remove(owner);
        }
        if self.conn.closed() {
            return;
        }
        if self.isolated {
            self.conn.fire(
                None,
                "Target.disposeBrowserContext",
                json!({"browserContextId": self.context}),
            );
        } else {
            for tab in &self.tabs {
                self.conn
                    .fire(None, "Target.closeTarget", json!({"targetId": tab.target}));
            }
        }
        self.tabs.clear();
    }

    fn guards(&self) -> std::sync::MutexGuard<'_, fetch_guard::State> {
        self.conn
            .guards()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether this session's requests are judged by `judge` already.
    pub(crate) fn guarded(&self) -> bool {
        self.guard.is_some()
    }

    /// Judges every document request of this session's tabs, popups, frames and workers by
    /// `judge`. Fails rather than leave the active tab unjudged.
    pub(crate) async fn guard(&mut self, judge: Judge) -> Result<(), String> {
        let context = self.isolated.then(|| self.context.clone());
        let owner = self.guards().add(judge, context.as_deref());
        for tab in &self.tabs {
            self.guards().tab(owner, &tab.target, tab.label);
        }
        self.guard = Some(owner);
        let done = self.begin_guarding().await;
        self.note_active_session();
        if done.is_err() {
            self.guard = None;
            self.guards().remove(owner);
        }
        done
    }

    /// Tells the guard which tab the active session is.
    fn note_active_session(&self) {
        if let Some(tab) = self.tabs.iter().find(|tab| tab.label == self.active) {
            self.guards().attached(&self.session, &tab.target);
        }
    }

    async fn begin_guarding(&mut self) -> Result<(), String> {
        if self.conn.start_guarding() {
            // Targets of the whole process: popups, workers, and the tabs already open.
            self.conn
                .call(
                    REQUEST_TIMEOUT,
                    None,
                    "Target.setAutoAttach",
                    fetch_guard::auto_attach(),
                )
                .await?;
        }
        self.guard_session(REQUEST_TIMEOUT).await
    }

    /// Turns the pauses on for the active tab's session and waits for that, so nothing the
    /// agent does in it goes unjudged.
    async fn guard_session(&mut self, limit: Duration) -> Result<(), String> {
        self.call_within(limit, "Fetch.enable", fetch_guard::patterns())
            .await?;
        self.call_within(limit, "Target.setAutoAttach", fetch_guard::auto_attach())
            .await?;
        Ok(())
    }

    /// The requests refused since the last look: each URL and why.
    pub(crate) fn take_refused(&mut self) -> Vec<(String, String)> {
        match self.guard {
            Some(owner) => self.guards().take_refused(owner),
            None => Vec::new(),
        }
    }

    /// The context's id, for a browser-wide call about a context of the session's own.
    pub(super) fn isolated_context(&self) -> Option<&str> {
        self.isolated.then_some(self.context.as_str())
    }

    /// A call to the browser itself rather than to a tab.
    pub(super) async fn browser_call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.conn.call(LOAD_TIMEOUT, None, method, params).await
    }

    /// Whether the start-up warm-up ran: the browser opened its throwaway page.
    pub fn warmed(&self) -> bool {
        self.host.warmed
    }

    /// Notes that a tool is using this browser now.
    pub fn touch(&mut self) {
        self.last_used = Instant::now();
    }

    /// When a tool last used this browser.
    pub fn last_used(&self) -> Instant {
        self.last_used
    }

    /// Whether this browser's cookies are its own (a context made for the session).
    pub fn isolated(&self) -> bool {
        self.isolated
    }

    /// The process's id, for the tests that look at what the operating system sees.
    #[doc(hidden)]
    pub fn process_id(&self) -> Option<u32> {
        self.host.process_id()
    }

    async fn bring_to_front(&mut self, limit: Duration) -> Result<(), String> {
        match self
            .call_within(limit, "Page.bringToFront", json!({}))
            .await
        {
            Err(error) if !error.starts_with("Page.bringToFront: ") => Err(error),
            Err(error) => {
                tracing::debug!(%error, "the browser refused to bring its page to the front");
                Ok(())
            }
            Ok(_) => Ok(()),
        }
    }

    /// Sends a CDP command to the active tab and waits for its result, skipping events in
    /// between.
    pub(super) async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.call_within(LOAD_TIMEOUT, method, params).await
    }

    /// `call`, giving up when the browser is silent for `limit`.
    pub(super) async fn call_within(
        &mut self,
        limit: Duration,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.conn
            .call(limit, Some(self.session.as_str()), method, params)
            .await
    }

    /// Evaluates a JavaScript expression and returns its value.
    pub(super) async fn evaluate(&mut self, expression: &str) -> Result<Value, String> {
        self.evaluate_as(expression, false).await
    }

    /// The isolated world of the active tab's main frame: scripts there share the page's DOM
    /// but none of its JavaScript, so a page that replaces `JSON.stringify`, a DOM method or a
    /// getter cannot change what they do or see. Made once per document.
    ///
    /// The world is named by the id the browser never reuses (`uniqueContextId`, from the
    /// `Runtime.executionContextCreated` it reports), not by its number, which a later document
    /// or process may give another context.
    async fn world(&mut self) -> Result<String, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        let frame = &tree["frameTree"]["frame"];
        let id = frame["id"]
            .as_str()
            .ok_or("the browser did not say which frame the tab shows")?
            .to_string();
        let loader = frame["loaderId"].as_str().unwrap_or_default().to_string();
        if let Some((session, known, context)) = &self.world
            && *session == self.session
            && *known == loader
        {
            return Ok(context.clone());
        }
        if !self.runtime_on.contains(&self.session) {
            self.call("Runtime.enable", json!({})).await?;
            self.runtime_on.push(self.session.clone());
            if self.runtime_on.len() > MAX_TABS * 4 {
                self.runtime_on.remove(0);
            }
        }
        let made = self
            .call(
                "Page.createIsolatedWorld",
                json!({"frameId": id, "worldName": WORLD_NAME, "grantUniveralAccess": false}),
            )
            .await?;
        // The browser reports the new context before it answers, so it is known by now.
        let context = made["executionContextId"]
            .as_i64()
            .and_then(|number| {
                self.conn
                    .unique_context(&self.session, number, &id, WORLD_NAME)
            })
            .ok_or("the browser made no world to run the script in")?;
        self.world = Some((self.session.clone(), loader, context.clone()));
        Ok(context)
    }

    /// `evaluate`, where `gesture` makes the script count as something the user did, as a click
    /// does: a link that opens a new window is then allowed to, where a script alone would be
    /// blocked as a pop-up. The number of tabs stays bounded either way.
    ///
    /// The script runs in the isolated world ([`Browser::world`]), and when it throws the error
    /// says only that it failed: an exception's message can carry text the page chose.
    async fn evaluate_as(&mut self, expression: &str, gesture: bool) -> Result<Value, String> {
        let mut retried = false;
        loop {
            let context = self.world().await?;
            let result = self
                .call(
                    "Runtime.evaluate",
                    json!({
                        "expression": expression,
                        "uniqueContextId": context,
                        "returnByValue": true,
                        "awaitPromise": true,
                        "userGesture": gesture,
                    }),
                )
                .await;
            match result {
                // The world went with its document (a navigation the loader id did not show
                // yet): make a new one, once.
                Err(_) if !retried => {
                    retried = true;
                    self.world = None;
                }
                Err(error) => return Err(error),
                Ok(result) if result.get("exceptionDetails").is_some() => {
                    return Err("the page script failed".into());
                }
                Ok(result) => return Ok(result["result"]["value"].clone()),
            }
        }
    }

    /// Waits until the active page has loaded. A page that is between documents (a world that
    /// cannot be made yet) is waited for too, within the limit.
    pub(super) async fn wait_until_loaded(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + LOAD_TIMEOUT;
        while Instant::now() < deadline {
            match self.evaluate("document.readyState").await {
                Ok(state) if state.as_str() == Some("complete") => return Ok(()),
                // A browser that is gone will not load anything.
                Err(error) if self.conn.closed() => return Err(error),
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Err("the page did not finish loading".into())
    }

    /// The active tab's URL and title as the browser itself lists them (not as page script
    /// reports them).
    async fn target_info(&mut self) -> Result<(String, String), String> {
        let target = self
            .tabs
            .iter()
            .find(|tab| tab.label == self.active)
            .map(|tab| tab.target.clone())
            .ok_or("that tab is not open")?;
        let reply = self
            .conn
            .call(
                REQUEST_TIMEOUT,
                None,
                "Target.getTargetInfo",
                json!({"targetId": target}),
            )
            .await?;
        let info = &reply["targetInfo"];
        Ok((
            info["url"].as_str().unwrap_or_default().to_string(),
            info["title"].as_str().unwrap_or_default().to_string(),
        ))
    }

    /// A live picture of the active tab; it streams until dropped. Only for the user's own
    /// pane: the frames are not blacked out.
    pub async fn screencast(&mut self) -> Result<Screencast, String> {
        Screencast::open(
            Arc::clone(&self.conn),
            self.session.clone(),
            super::REQUEST_TIMEOUT,
        )
        .await
    }

    /// The current URL, title, and a screenshot.
    pub async fn view(&mut self) -> Result<View, String> {
        let (url, title) = self.target_info().await?;
        let shot = self
            .call(
                "Page.captureScreenshot",
                json!({"format": "jpeg", "quality": 60}),
            )
            .await?;
        // Best effort: the tab list is a courtesy next to the page itself.
        let listed = self.sync_tabs().await.unwrap_or_default();
        let tabs = self.tab_infos(&listed, &url, &title);
        Ok(View {
            url,
            title,
            screenshot: shot["data"].as_str().unwrap_or_default().to_string(),
            tab: self.active.to_string(),
            tabs,
        })
    }

    /// Opens `url` in the active tab, or in a new tab (which becomes the active one) with
    /// `new_tab`; returns the page's text, unframed (the tests' shortcut: the tools read through
    /// the page model).
    #[cfg(test)]
    pub async fn open(&mut self, url: &str, new_tab: bool) -> Result<String, String> {
        self.open_page(url, new_tab).await?;
        self.read().await
    }

    /// `open`, without reading the page.
    pub(crate) async fn open_page(&mut self, url: &str, new_tab: bool) -> Result<(), String> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(format!("{url} is not an http or https URL"));
        }
        if new_tab {
            // Pages that opened tabs of their own count towards the limit.
            self.sync_tabs().await?;
            self.create_tab().await?;
        }
        self.navigate(url).await?;
        self.wait_until_loaded().await
    }

    /// Opens a tab (which becomes the active one), on `url` if given, and waits for it to load.
    pub(crate) async fn new_tab(&mut self, url: Option<&str>) -> Result<(), String> {
        if let Some(url) = url
            && !(url.starts_with("http://") || url.starts_with("https://"))
        {
            return Err(format!("{url} is not an http or https URL"));
        }
        // Pages that opened tabs of their own count towards the limit.
        self.sync_tabs().await?;
        self.create_tab().await?;
        if let Some(url) = url {
            self.navigate(url).await?;
            self.wait_until_loaded().await?;
        }
        Ok(())
    }

    async fn navigate(&mut self, url: &str) -> Result<(), String> {
        let result = self.call("Page.navigate", json!({"url": url})).await?;
        if let Some(error) = result["errorText"].as_str() {
            return Err(format!("could not open {url}: {error}"));
        }
        Ok(())
    }

    // ---- Tabs ----

    /// The pages of `infos` (a `Target.getTargets` list) that belong to this session. A context
    /// of its own holds only the session's pages, popups included. In the profile's default
    /// context, which other sessions use too, a page is the session's if it is one of its tabs
    /// or was opened, directly or through other such pages, by one; the pages the browser
    /// opened by itself are nobody's.
    fn mine(&self, infos: &Value) -> Value {
        let all = infos.as_array().cloned().unwrap_or_default();
        let in_context = |info: &Value| {
            self.context.is_empty()
                || info["browserContextId"]
                    .as_str()
                    .is_none_or(|context| context == self.context)
        };
        let id = |info: &Value| info["targetId"].as_str().map(str::to_string);
        let mut kept: Vec<Value> = Vec::new();
        if self.isolated {
            kept = all.into_iter().filter(|info| in_context(info)).collect();
        } else {
            let mut own: Vec<String> = self.tabs.iter().map(|tab| tab.target.clone()).collect();
            // A page opened by a page of ours is ours; its own popups, found next, too.
            loop {
                let before = own.len();
                for info in &all {
                    let Some(page) = id(info) else { continue };
                    let opener = info["openerId"].as_str().unwrap_or_default();
                    if in_context(info) && !own.contains(&page) && own.iter().any(|o| o == opener) {
                        own.push(page);
                    }
                }
                if own.len() == before {
                    break;
                }
            }
            for info in all {
                if in_context(&info) && id(&info).is_some_and(|page| own.contains(&page)) {
                    kept.push(info);
                }
            }
        }
        Value::Array(kept)
    }

    /// The page targets the browser lists, in its order.
    async fn list_targets(&mut self) -> Result<Vec<Listed>, String> {
        let reply = self
            .conn
            .call(REQUEST_TIMEOUT, None, "Target.getTargets", json!({}))
            .await?;
        Ok(tabs::listed(&self.mine(&reply["targetInfos"])))
    }

    /// Brings the tab list in line with what the browser has: tabs a page closed are dropped,
    /// tabs a page opened (a link to a new window) are added up to [`MAX_TABS`] and the rest
    /// closed, and if the active tab is gone another becomes the active one (a blank one if
    /// none is left). Returns what the browser listed.
    async fn sync_tabs(&mut self) -> Result<Vec<Listed>, String> {
        let listed = self.list_targets().await?;
        let changes = tabs::reconcile(&mut self.tabs, &mut self.next_tab, &listed, MAX_TABS);
        self.tab_urls = self
            .tabs
            .iter()
            .filter_map(|rec| {
                let page = listed.iter().find(|page| page.id == rec.target)?;
                Some((rec.label, page.url.clone()))
            })
            .collect();
        for target in &changes.excess {
            self.close_target(target).await;
        }
        for (label, target) in &changes.opened {
            if let Some(owner) = self.guard {
                self.guards().tab(owner, target, *label);
            }
            let url = listed
                .iter()
                .find(|tab| tab.id == *target)
                .map(|tab| tab.url.as_str())
                .unwrap_or_default();
            self.opened_by_pages.push(format!(
                "a page opened tab {label} ({}); switch to it with browser_switch to see it",
                tabs::one_line(url, 120)
            ));
            if self.opened_by_pages.len() > 10 {
                self.opened_by_pages.remove(0);
            }
        }
        if !self.tabs.iter().any(|tab| tab.label == self.active) {
            match self.tabs.first().map(|tab| tab.label) {
                Some(label) => self.attach(label).await?,
                None => {
                    self.create_tab().await?;
                }
            }
        }
        Ok(listed)
    }

    fn tab_infos(&self, listed: &[Listed], url: &str, title: &str) -> Vec<TabInfo> {
        self.tabs
            .iter()
            .map(|rec| {
                let active = rec.label == self.active;
                let found = listed.iter().find(|tab| tab.id == rec.target);
                TabInfo {
                    id: rec.label.to_string(),
                    url: if active {
                        url.to_string()
                    } else {
                        found.map(|tab| tab.url.clone()).unwrap_or_default()
                    },
                    title: if active {
                        title.to_string()
                    } else {
                        found.map(|tab| tab.title.clone()).unwrap_or_default()
                    },
                    active,
                }
            })
            .collect()
    }

    /// Every open tab with its URL and title.
    pub async fn tabs(&mut self) -> Result<Vec<TabInfo>, String> {
        let listed = self.sync_tabs().await?;
        let (url, title) = listed
            .iter()
            .find(|tab| {
                self.tabs
                    .iter()
                    .any(|rec| rec.label == self.active && rec.target == tab.id)
            })
            .map(|tab| (tab.url.clone(), tab.title.clone()))
            .unwrap_or_default();
        Ok(self.tab_infos(&listed, &url, &title))
    }

    /// The label a tab id names, if such a tab is open.
    fn label_of(&self, id: &str) -> Result<u32, String> {
        id.trim()
            .parse::<u32>()
            .ok()
            .filter(|label| self.tabs.iter().any(|tab| tab.label == *label))
            .ok_or_else(|| {
                let open: Vec<String> = self.tabs.iter().map(|tab| tab.label.to_string()).collect();
                format!(
                    "there is no tab {id:?}; the open tabs are {}",
                    open.join(", ")
                )
            })
    }

    /// Opens a blank tab and makes it the active one.
    async fn create_tab(&mut self) -> Result<u32, String> {
        if self.tabs.len() >= MAX_TABS {
            return Err(format!(
                "{MAX_TABS} tabs are open, the most allowed; close one first"
            ));
        }
        let mut params = json!({"url": "about:blank"});
        if self.isolated {
            params["browserContextId"] = json!(self.context);
        }
        let created = self
            .conn
            .call(LOAD_TIMEOUT, None, "Target.createTarget", params)
            .await?;
        let id = created["targetId"]
            .as_str()
            .filter(|id| tabs::is_target_id(id))
            .ok_or("the browser opened a tab without a usable id")?
            .to_string();
        let label = self.next_tab;
        self.next_tab += 1;
        if let Some(owner) = self.guard {
            self.guards().tab(owner, &id, label);
        }
        self.tabs.push(TabRec { label, target: id });
        self.attach(label).await?;
        Ok(label)
    }

    /// Attaches to a tab and makes it the active one.
    async fn attach(&mut self, label: u32) -> Result<(), String> {
        self.attach_within(label, LOAD_TIMEOUT, true).await
    }

    /// `attach`, with `limit` for each answer, bringing the tab to the front with `front`.
    async fn attach_within(
        &mut self,
        label: u32,
        limit: Duration,
        front: bool,
    ) -> Result<(), String> {
        let target = self
            .tabs
            .iter()
            .find(|tab| tab.label == label)
            .map(|tab| tab.target.clone())
            .ok_or("that tab is not open")?;
        let attached = self
            .conn
            .call(
                limit,
                None,
                "Target.attachToTarget",
                json!({"targetId": target, "flatten": true}),
            )
            .await
            .map_err(|error| format!("could not connect to the tab: {error}"))?;
        let session = attached["sessionId"]
            .as_str()
            .filter(|session| !session.is_empty())
            .ok_or("the browser attached to the tab without a session")?
            .to_string();
        let previous = std::mem::replace(&mut self.session, session);
        self.active = label;
        if self.guard.is_some() {
            self.note_active_session();
        }
        if !previous.is_empty() && previous != self.session {
            self.conn.forget_attached(&previous);
            // Its events are of no use any more; a tab already closed has no session to end.
            let _ = self
                .conn
                .call(
                    REQUEST_TIMEOUT,
                    None,
                    "Target.detachFromTarget",
                    json!({"sessionId": previous}),
                )
                .await;
        }
        self.call_within(limit, "Page.enable", json!({})).await?;
        if let Err(error) = self
            .call_within(
                limit,
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": super::blob::KEEP_BLOBS}),
            )
            .await
        {
            tracing::debug!(%error, "blob files may be revoked before they can be saved");
        }
        self.conn.watch(&self.session);
        self.watch_diagnostics().await?;
        // Frames in other processes (cross-site iframes) attach to this session and are named
        // by it, so a download of one is known to be this session's.
        if self.guard.is_some() {
            self.guard_session(limit).await?;
        } else if let Err(error) = self
            .call_within(
                limit,
                "Target.setAutoAttach",
                json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
            )
            .await
        {
            tracing::debug!(%error, "the browser would not report the frames of other processes");
        }
        if front {
            // A tab in the background draws no frames, so a screenshot of it would wait forever.
            self.bring_to_front(Duration::from_secs(5)).await?;
        }
        Ok(())
    }

    /// Turns the console and request log on, for this browser's tabs from now on. Only the
    /// active tab is listened to: a background tab has no debugger session.
    pub(super) async fn enable_diagnostics(&mut self) -> Result<(), String> {
        if self.diagnostics.is_none() {
            self.diagnostics = Some(Default::default());
            self.watch_diagnostics().await?;
        }
        Ok(())
    }

    async fn watch_diagnostics(&mut self) -> Result<(), String> {
        let Some(log) = self.diagnostics.clone() else {
            return Ok(());
        };
        self.conn.watch_diagnostics(&self.session, self.active, log);
        self.call("Runtime.enable", json!({})).await?;
        self.call("Network.enable", json!({})).await?;
        Ok(())
    }

    /// Makes an open tab the active one.
    pub async fn switch_tab(&mut self, id: &str) -> Result<(), String> {
        self.sync_tabs().await?;
        let label = self.label_of(id)?;
        if label != self.active {
            self.attach(label).await?;
            // A page still loading (a window a page just opened) is waited for, within limits.
            let _ = self.wait_until_loaded().await;
        }
        Ok(())
    }

    /// Closes a tab; the last one cannot be closed. If it was the active one, the tab before it
    /// (or the first) becomes the active one.
    pub async fn close_tab(&mut self, id: &str) -> Result<(), String> {
        self.sync_tabs().await?;
        let label = self.label_of(id)?;
        if self.tabs.len() == 1 {
            return Err("the last tab cannot be closed; open another page in it instead".into());
        }
        let position = self
            .tabs
            .iter()
            .position(|tab| tab.label == label)
            .ok_or("that tab is not open")?;
        let rec = self.tabs.remove(position);
        self.refs.remove(&rec.label);
        self.close_target(&rec.target).await;
        if label == self.active {
            let next = self.tabs[position.saturating_sub(1).min(self.tabs.len() - 1)].label;
            self.attach(next).await?;
        }
        // Wait until the browser has let go of it, so a list right after does not show it.
        for _ in 0..30 {
            let gone = self
                .list_targets()
                .await
                .map(|listed| listed.iter().all(|tab| tab.id != rec.target))
                .unwrap_or(true);
            if gone {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// Asks the browser to close a page (failing to is harmless).
    async fn close_target(&mut self, target: &str) {
        if tabs::is_target_id(target) {
            let _ = self
                .conn
                .call(
                    REQUEST_TIMEOUT,
                    None,
                    "Target.closeTarget",
                    json!({"targetId": target}),
                )
                .await;
        }
    }

    /// Reads the downloads the browser refused since the last look, and returns this session's
    /// new ones: a download belongs to the session whose tab started it, and where one session
    /// is all the process has, every download is its own (a frame of a page has no tab id).
    /// A pipe that closes is remembered ([`Browser::refusal_lost`]): the browser is no longer
    /// made to refuse downloads.
    async fn collect_downloads(&mut self) -> Vec<PendingDownload> {
        // What the browser sent unasked is read by the connection; give the last of it a moment.
        tokio::time::sleep(DOWNLOAD_POLL).await;
        let frames = self.own_frames().await;
        let taken = self.conn.take_downloads(|params| {
            params["frameId"]
                .as_str()
                .is_some_and(|frame| frames.iter().any(|own| own == frame))
        });
        let mut fresh = Vec::new();
        for params in taken {
            let url = params["url"].as_str().unwrap_or_default().to_string();
            if url.is_empty() {
                continue;
            }
            let download = PendingDownload {
                url,
                filename: params["suggestedFilename"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            };
            fresh.push(download.clone());
            self.pending_downloads.push(download);
            if self.pending_downloads.len() > MAX_PENDING_DOWNLOADS {
                self.pending_downloads.remove(0);
            }
        }
        fresh
    }

    /// The frames that are this session's: its tabs' main frames (a frame's id is its tab's
    /// target id) and, where a download waits to be claimed, the frames inside each tab,
    /// those of other processes included. A download of any other frame is another session's
    /// or an ended one's.
    async fn own_frames(&mut self) -> Vec<String> {
        let mut frames: Vec<String> = self.tabs.iter().map(|tab| tab.target.clone()).collect();
        if !self.conn.has_downloads() {
            return frames;
        }
        if !self.session.is_empty() {
            frames.extend(self.conn.attached_under(&self.session));
            if let Ok(tree) = self
                .call_within(REQUEST_TIMEOUT, "Page.getFrameTree", json!({}))
                .await
            {
                frame_ids(&tree["frameTree"], &mut frames);
            }
        }
        // The other tabs have no session of their own now: one is made for the moment.
        let others: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| tab.label != self.active)
            .map(|tab| tab.target.clone())
            .collect();
        for target in others {
            let attached = self
                .conn
                .call(
                    REQUEST_TIMEOUT,
                    None,
                    "Target.attachToTarget",
                    json!({"targetId": target, "flatten": true}),
                )
                .await;
            let Some(session) = attached
                .as_ref()
                .ok()
                .and_then(|attached| attached["sessionId"].as_str())
            else {
                continue;
            };
            // Let go of at the end of this turn, or if the call is given up on half way.
            let _transient = TransientSession {
                conn: Arc::clone(&self.conn),
                session: session.to_string(),
            };
            self.conn.watch(session);
            let _ = self
                .conn
                .call(
                    REQUEST_TIMEOUT,
                    Some(session),
                    "Target.setAutoAttach",
                    json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}),
                )
                .await;
            if let Ok(tree) = self
                .conn
                .call(
                    REQUEST_TIMEOUT,
                    Some(session),
                    "Page.getFrameTree",
                    json!({}),
                )
                .await
            {
                frame_ids(&tree["frameTree"], &mut frames);
            }
            frames.extend(self.conn.attached_under(session));
        }
        frames
    }

    /// Whether the service ended this browser on purpose.
    pub fn retired(&self) -> bool {
        self.conn.retired()
    }

    /// Whether the browser may no longer be trusted not to save files by itself: its debugging
    /// pipe, on which it was told to refuse downloads, closed. The owner drops it and starts a
    /// new browser.
    pub fn refusal_lost(&self) -> bool {
        self.conn.closed()
    }

    /// The active tab's label and the URL it shows now.
    pub async fn active_page(&mut self) -> Result<(String, String), String> {
        let (url, _) = self.target_info().await?;
        Ok((self.active.to_string(), url))
    }

    /// The last URL the browser listed for tab `id`, if that tab is known.
    pub fn tab_url(&self, id: &str) -> Option<String> {
        let label = id.trim().parse::<u32>().ok()?;
        self.tab_urls
            .iter()
            .find(|(known, _)| *known == label)
            .map(|(_, url)| url.clone())
    }

    /// What happened in the browser that the agent did not ask for since the last look, as
    /// lines for the agent: downloads the browser refused and tabs pages opened. Page-controlled
    /// text in them is flattened to one line and capped.
    pub async fn notices(&mut self) -> Vec<String> {
        let fresh = self.collect_downloads().await;
        // Pages may have opened tabs since the last look.
        let _ = self.sync_tabs().await;
        let mut lines = std::mem::take(&mut self.opened_by_pages);
        for download in &fresh {
            lines.push(format!(
                "the page tried to download a file and the browser refused it: {} (suggested name {:?}); \
                 save it with browser_download if the user wants it",
                tabs::one_line(&download.url, 200),
                tabs::one_line(&download.filename, 80)
            ));
        }
        lines
    }

    /// The download the page started most recently, if any is waiting.
    pub fn last_download(&self) -> Option<PendingDownload> {
        self.pending_downloads.last().cloned()
    }

    /// Takes a download off the waiting list once it is saved.
    pub fn forget_download(&mut self, url: &str) {
        self.pending_downloads
            .retain(|download| download.url != url);
    }

    /// Whether a refused download of `url` is waiting to be saved.
    pub(super) fn has_pending(&self, url: &str) -> bool {
        self.pending_downloads
            .iter()
            .any(|download| download.url == url)
    }

    /// The name the page suggested for a download of `url`, if it started one.
    pub fn suggested_name(&self, url: &str) -> Option<String> {
        self.pending_downloads
            .iter()
            .rev()
            .find(|download| download.url == url)
            .map(|download| download.filename.clone())
            .filter(|name| !name.is_empty())
    }

    /// The page's title, URL, and visible text, unframed (the tests' shortcut: the tools read
    /// through the page model).
    #[cfg(test)]
    pub async fn read(&mut self) -> Result<String, String> {
        let text = self
            .evaluate("document.title + '\\nURL: ' + location.href + '\\n\\n' + (document.body ? document.body.innerText : '')")
            .await?;
        Ok(text
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(super::MAX_TEXT)
            .collect())
    }

    // ---- Reading the page as an agent does ----

    /// The label of the active tab, as `browser_tabs` names it.
    pub(crate) fn active_tab(&self) -> String {
        self.active.to_string()
    }

    /// Which document the active tab shows: its main frame's loader id, which the browser
    /// gives each navigation (a new site's process included), and no page script can set.
    pub(super) async fn loader(&mut self) -> Result<String, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        tree["frameTree"]["frame"]["loaderId"]
            .as_str()
            .filter(|loader| !loader.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "the browser did not say which page the tab shows".to_string())
    }

    /// The active page as the browser's accessibility tree and layout describe it. Its URL and
    /// title come from the same layout snapshot (what the browser recorded, not what page script
    /// says), and it is read again if the tab navigated while it was being read.
    ///
    /// A page with shadow roots also has the slot each host's child is drawn in read, before
    /// and after the snapshot; the two must agree (a script can move a child between slots at
    /// any moment), or it is read again. After three tries without agreement it is read with no
    /// slot map, which the page model treats with its fail-safe backstop. The first read of a
    /// page with shadow roots only finds that out, so it can have its map from before.
    pub(super) async fn capture(&mut self) -> Result<Page, String> {
        // The slot map read since the last snapshot (`None` if the browser would not say), once
        // the page is known to have shadow roots.
        let mut slots_before: Option<Option<HashMap<i64, i64>>> = None;
        let mut last = None;
        for _ in 0..4 {
            let before = self.loader().await?;
            let tree = self.call("Accessibility.getFullAXTree", json!({})).await?;
            let snapshot = self
                .call(
                    "DOMSnapshot.captureSnapshot",
                    json!({"computedStyles": STYLES, "includePaintOrder": true}),
                )
                .await?;
            let metrics = self.call("Page.getLayoutMetrics", json!({})).await?;
            let shadow = page_model::has_shadow_roots(&snapshot);
            let slots_after = if shadow { self.slot_map().await } else { None };
            if self.loader().await? != before {
                // Nothing read of the old document may be returned for the new one.
                slots_before = None;
                last = None;
                continue;
            }
            let nodes = tree["nodes"].as_array().cloned().unwrap_or_default();
            let view = Viewport::from_metrics(&metrics);
            self.saw_credential |= super::diagnostics::has_credential_field(&nodes, &snapshot);
            if !shadow {
                return Page::build(&nodes, &snapshot, view, before, None);
            }
            if slots_before.as_ref() == Some(&slots_after) {
                return Page::build(&nodes, &snapshot, view, before, slots_after.as_ref());
            }
            slots_before = Some(slots_after);
            last = Some((nodes, snapshot, view, before));
        }
        match last {
            // The slots kept moving: no map, so the backstop decides (fails safe).
            Some((nodes, snapshot, view, loader)) => {
                Page::build(&nodes, &snapshot, view, loader, None)
            }
            None => Err("the page kept navigating while it was being read; read it again".into()),
        }
    }

    /// Which slot each shadow host's child is drawn in, as the browser assigned it (by backend
    /// id), or `None` if the browser will not say. The DOM domain the call turns on is turned
    /// off again straight after.
    async fn slot_map(&mut self) -> Option<HashMap<i64, i64>> {
        let document = self
            .call("DOM.getDocument", json!({"depth": -1, "pierce": true}))
            .await;
        let _ = self
            .call_within(REQUEST_TIMEOUT, "DOM.disable", json!({}))
            .await;
        document
            .ok()
            .map(|document| page_model::assigned_slots(&document))
    }

    /// The role and name the active tab's last read gave a ref, for the approval of an action
    /// on it.
    pub(crate) fn ref_label(&self, reference: &str) -> Option<String> {
        self.refs
            .get(&self.active)?
            .label_of(reference)
            .map(str::to_string)
    }

    /// The refs the active tab has given out.
    pub(super) fn refs_mut(&mut self) -> &mut RefMap {
        let live: Vec<u32> = self.tabs.iter().map(|tab| tab.label).collect();
        self.refs.retain(|label, _| live.contains(label));
        self.refs.entry(self.active).or_default()
    }

    /// `browser_read_page`: the active page's tree (or what is inside one node), with refs.
    pub(crate) async fn read_page(
        &mut self,
        filter: Filter,
        depth: Option<usize>,
        within: Option<&str>,
    ) -> Result<Reading, String> {
        let depth = depth.unwrap_or(DEFAULT_DEPTH);
        if !(1..=MAX_DEPTH).contains(&depth) {
            return Err(format!("depth must be from 1 to {MAX_DEPTH}"));
        }
        let page = self.capture().await?;
        let request = TreeRequest {
            filter,
            depth,
            within,
        };
        let tree = page.tree(self.refs_mut(), request)?;
        let mut notes = Vec::new();
        if tree.truncated {
            notes.push(format!(
                "The tree was cut at {MAX_OUTPUT} characters. Read less of the page: pass ref to \
                 read inside one node, filter \"interactive\", or a smaller depth."
            ));
        }
        let body = if tree.lines == 0 {
            notes.push(match filter {
                Filter::All | Filter::InteractiveAll => "No visible nodes matched.".to_string(),
                _ => "Nothing matched inside the viewport; scroll, or read with filter \"all\"."
                    .to_string(),
            });
            String::new()
        } else {
            tree.text
        };
        Ok(self.reading(&page, body, notes))
    }

    /// `browser_get_text`: the active page's visible text.
    pub(crate) async fn get_text(&mut self) -> Result<Reading, String> {
        let page = self.capture().await?;
        let (text, truncated) = page.text(Filter::All);
        let notes = if truncated {
            vec![format!("The text was cut at {MAX_OUTPUT} characters.")]
        } else {
            Vec::new()
        };
        Ok(self.reading(&page, text, notes))
    }

    /// `browser_find`: nodes whose role, name or value contains `query`; failing that, the ones
    /// `model` picks from the page's interactive elements.
    pub(crate) async fn find(
        &mut self,
        query: &str,
        model: Option<&Arc<dyn FindModel>>,
        limit: Duration,
    ) -> Result<Reading, String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("name what to find".into());
        }
        if query.chars().count() > 200 {
            return Err("the query is at most 200 characters".into());
        }
        let page = self.capture().await?;
        let hits = page.find(query);
        if !hits.is_empty() {
            let body = page.lines(self.refs_mut(), &hits, "substring");
            return Ok(self.reading(&page, body, Vec::new()));
        }
        let tab = self.active_tab();
        let no_match = |why: &str| {
            vec![format!(
                "No element matches {query:?}{why}. Read the page with browser_read_page instead."
            )]
        };
        let Some(model) = model else {
            return Ok(self.reading(&page, String::new(), no_match("")));
        };
        // What the model is shown: every interactive element on the page, framed as data.
        let tree = page.tree(
            self.refs_mut(),
            TreeRequest {
                filter: Filter::InteractiveAll,
                depth: MAX_DEPTH,
                within: None,
            },
        )?;
        if tree.lines == 0 {
            return Ok(self.reading(&page, String::new(), no_match("")));
        }
        let asked = find::request(query, &page_model::frame(&tab, &page.url, &tree.text));
        let reply = match tokio::time::timeout(limit, model.pick(asked)).await {
            Err(_) => {
                return Ok(self.reading(
                    &page,
                    String::new(),
                    no_match(" (the model took too long)"),
                ));
            }
            Ok(Err(error)) => {
                let why = format!(
                    " (the model could not be asked: {})",
                    tabs::one_line(&error, 120)
                );
                return Ok(self.reading(&page, String::new(), no_match(&why)));
            }
            Ok(Ok(reply)) => reply,
        };
        let Some(named) = find::parse_reply(&reply) else {
            return Ok(self.reading(
                &page,
                String::new(),
                no_match(" (the model did not answer with refs)"),
            ));
        };
        // Only refs the model was shown count: one it makes up, or one the tab gave out
        // earlier for something else (a hidden node, plain text), is dropped.
        let kept = page.nodes_of_refs(self.refs_mut(), &named, &tree.refs);
        if kept.is_empty() {
            return Ok(self.reading(&page, String::new(), no_match("")));
        }
        let body = page.lines(self.refs_mut(), &kept, "model");
        Ok(self.reading(&page, body, Vec::new()))
    }

    /// A read's result: where it was taken (from the page's snapshot), its text and the notes to
    /// say after it.
    fn reading(&self, page: &Page, body: String, notes: Vec<String>) -> Reading {
        Reading {
            tab: self.active_tab(),
            url: page.url.clone(),
            title: page.title.clone(),
            body,
            notes,
        }
    }

    /// Test fixtures' shortcut (the tools take refs and coordinates): clicks the first element
    /// matching a CSS selector.
    #[cfg(test)]
    pub async fn click(&mut self, selector: &str) -> Result<String, String> {
        let selector = serde_json::to_string(selector).map_err(|error| error.to_string())?;
        let outcome = self
            .evaluate_as(
                &format!(
                    "(() => {{ const el = document.querySelector({selector}); if (!el) return 'no element matches'; \
                     el.scrollIntoView({{block: 'center'}}); el.click(); return 'clicked'; }})()"
                ),
                true,
            )
            .await?;
        let outcome = outcome.as_str().unwrap_or_default().to_string();
        if outcome != "clicked" {
            return Err(format!("{outcome} {selector}"));
        }
        self.wait_until_loaded().await?;
        Ok(outcome)
    }

    /// Test fixtures' shortcut: types into the first element matching a CSS selector,
    /// optionally submitting its form.
    #[cfg(test)]
    pub async fn type_into(
        &mut self,
        selector: &str,
        text: &str,
        submit: bool,
    ) -> Result<String, String> {
        let selector = serde_json::to_string(selector).map_err(|error| error.to_string())?;
        let value = serde_json::to_string(text).map_err(|error| error.to_string())?;
        let outcome = self
            .evaluate(&format!(
                "(() => {{ const el = document.querySelector({selector}); if (!el) return 'no element matches'; \
                 el.focus(); el.value = {value}; \
                 el.dispatchEvent(new Event('input', {{bubbles: true}})); \
                 el.dispatchEvent(new Event('change', {{bubbles: true}})); \
                 if ({submit} && el.form) {{ el.form.requestSubmit ? el.form.requestSubmit() : el.form.submit(); }} \
                 return 'typed'; }})()"
            ))
            .await?;
        let outcome = outcome.as_str().unwrap_or_default().to_string();
        if outcome != "typed" {
            return Err(format!("{outcome} {selector}"));
        }
        self.wait_until_loaded().await?;
        Ok(outcome)
    }

    /// Does what the user did (`session.browser_act`): navigates, goes back or forward, reloads,
    /// clicks at a fraction of the visible page, types into the focused element, presses a key,
    /// or scrolls; then waits for the page to settle.
    pub async fn act(&mut self, action: &BrowserAction) -> Result<(), String> {
        match action {
            BrowserAction::Navigate { url } => {
                let url = http_url(url)?;
                self.navigate(&url).await?;
            }
            BrowserAction::NewTab { url } => {
                let url = url
                    .as_deref()
                    .filter(|url| !url.trim().is_empty())
                    .map(http_url)
                    .transpose()?;
                self.new_tab(url.as_deref()).await?;
            }
            BrowserAction::SwitchTab { tab } => self.switch_tab(tab).await?,
            BrowserAction::CloseTab { tab } => self.close_tab(tab).await?,
            BrowserAction::Back => {
                self.go_in_history(-1).await?;
            }
            BrowserAction::Forward => {
                self.go_in_history(1).await?;
            }
            BrowserAction::Reload => {
                self.call("Page.reload", json!({})).await?;
            }
            BrowserAction::Click { x, y } => self.click_fraction(*x, *y).await?,
            BrowserAction::Type { text } => self.type_text(text).await?,
            BrowserAction::Key { key } => self.press_keys(key, 1).await?,
            BrowserAction::Scroll { dy } => {
                let dy = if dy.is_finite() { *dy } else { 0.0 };
                self.evaluate(&format!("window.scrollBy(0, {dy})")).await?;
            }
        }
        // A navigation the action started may not have replaced the old document yet.
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.wait_until_loaded().await
    }

    /// Moves `step` entries through the page's history; false (and nothing done) for a page at
    /// the end of it.
    pub(super) async fn go_in_history(&mut self, step: i64) -> Result<bool, String> {
        let history = self.call("Page.getNavigationHistory", json!({})).await?;
        let current = history["currentIndex"].as_i64().unwrap_or(0);
        let entry = history["entries"]
            .as_array()
            .and_then(|entries| entries.get(usize::try_from(current + step).ok()?))
            .and_then(|entry| entry["id"].as_i64());
        let Some(id) = entry else {
            return Ok(false);
        };
        self.call("Page.navigateToHistoryEntry", json!({"entryId": id}))
            .await?;
        Ok(true)
    }
}

/// The name of the isolated world the browser's own scripts run in.
const WORLD_NAME: &str = "imperium";

/// What a read of the page returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reading {
    pub tab: String,
    pub url: String,
    pub title: String,
    /// The page-derived text.
    pub body: String,
    /// What the browser itself has to say about the read (never page text).
    pub notes: Vec<String>,
}

/// A debugger session made for a moment: detached, and what attached under it forgotten, when
/// this is dropped, a call that is given up on half way included.
struct TransientSession {
    conn: Arc<Conn>,
    session: String,
}

impl Drop for TransientSession {
    fn drop(&mut self) {
        self.conn.forget_attached(&self.session);
        self.conn.fire(
            None,
            "Target.detachFromTarget",
            json!({"sessionId": self.session}),
        );
    }
}

/// The ids of a frame and of every frame inside it, from a `Page.getFrameTree` answer.
fn frame_ids(tree: &Value, out: &mut Vec<String>) {
    if let Some(id) = tree["frame"]["id"].as_str() {
        out.push(id.to_string());
    }
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        frame_ids(child, out);
    }
}

/// `url` when it is an http or https URL the browser can open.
fn http_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    match reqwest::Url::parse(url) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => Ok(parsed.to_string()),
        _ => Err(format!("{url} is not an http or https URL")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::browser_for_tests;
    use crate::browser::host::FirstPage;
    use crate::browser::service::{BrowserConfig, BrowserService, ProfileMode};
    use crate::browser::testing::{LISTENING, Reply, Seen, answering, mock_pipe};
    use crate::browser::tools::BrowserSetup;

    use axum::Router;
    use axum::routing::get;

    /// A browser talking to a stand-in instead of a process, driving the page `T0` through
    /// session `S0`, with `log` as the browser's output, and what the stand-in was sent.
    fn mock_browser(
        log: &str,
        chatty: bool,
        answer: impl FnMut(&Value) -> Reply + Send + 'static,
    ) -> (Browser, tempfile::TempDir, Seen) {
        let (pipe, seen) = mock_pipe(chatty, answer);
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("imperium-browser.log");
        std::fs::write(&log_path, log).unwrap();
        let conn = Conn::new(pipe, log_path);
        let first = FirstPage {
            id: "T9".into(),
            context: String::new(),
        };
        let host = Arc::new(ProcessHost::assemble(conn, None, first, dir.path()));
        let live = host.conn.enter();
        let mut browser = Browser::assemble(host, String::new(), false, live);
        browser.tabs.push(TabRec {
            label: 1,
            target: "T0".into(),
        });
        browser.active = 1;
        browser.next_tab = 2;
        browser.session = "S0".into();
        (browser, dir, seen)
    }

    /// A session's browser in a service of its own, whose one process uses `profile`.
    async fn launch_for_tests(
        program: &std::path::Path,
        profile: &std::path::Path,
    ) -> (Arc<BrowserService>, Browser) {
        let mut config = BrowserConfig::new(program.to_path_buf(), profile.to_path_buf(), true);
        // The fixtures are served from loopback.
        config.proxy.loopback_for_tests = true;
        let service = BrowserService::new(config);
        let browser = service.open(ProfileMode::Shared, "test").await.unwrap();
        (service, browser)
    }

    #[tokio::test]
    async fn the_first_tab_is_judged_as_its_tab_although_attached_before_the_guard() {
        let (mut browser, _dir, _) = mock_browser("", false, answering);
        let only_first: crate::browser::fetch_guard::Judge =
            Arc::new(|tab, _| (tab != Some(1)).then(|| "not this tab".to_string()));
        browser.guard(only_first).await.unwrap();
        assert!(!browser.guards().refuses("S0", "https://a.test/"));
    }

    /// A turn nobody typed, in a session whose browser keeps no profile.
    #[derive(Debug)]
    struct Unattended;

    impl crate::browser::cookies::BrowserPolicy for Unattended {
        fn mode(&self) -> ProfileMode {
            ProfileMode::Off
        }
        fn unattended_turn(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn a_sign_in_made_in_an_open_browser_is_refused_whatever_its_mode() {
        let root = std::env::temp_dir().join("imperium-signed-in-test");
        let service = BrowserService::new(BrowserConfig::new("no-browser".into(), root, true));
        let setup = service
            .session("s1", ProfileMode::Off)
            .with_policy(Arc::new(Unattended));
        setup.mark_signed_in();
        // Nothing is open yet, so there is no sign-in to protect.
        assert_eq!(setup.unattended_refusal().await, None);
        let (browser, _dir, _) = mock_browser("", false, answering);
        *setup.instance.lock().await = Some(browser);
        assert_eq!(
            setup.unattended_refusal().await,
            Some(crate::browser::SIGNED_IN_REFUSED)
        );
    }

    #[tokio::test]
    async fn a_call_the_browser_never_answers_times_out_with_its_output_but_not_its_endpoint() {
        let log = format!("{LISTENING}\nboom happened\n");
        let (mut browser, _dir, _) = mock_browser(&log, false, |_| Reply::Silent);
        let started = Instant::now();
        let error = browser
            .call_within(Duration::from_millis(200), "Page.navigate", json!({}))
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(error.starts_with("Page.navigate timed out"), "{error}");
        assert!(error.contains("boom happened"), "{error}");
        assert!(
            !error.contains("ws://") && !error.contains("secret"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn commands_go_to_the_active_tabs_session_and_tab_commands_to_the_browser() {
        let (mut browser, _dir, seen) = mock_browser("", false, answering);
        browser.call("Page.reload", json!({})).await.unwrap();
        browser.create_tab().await.unwrap();
        browser.call("Page.reload", json!({})).await.unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "Page.reload S0",
                "Target.createTarget browser about:blank",
                "Target.attachToTarget browser T1",
                // The old tab's session is let go once the new one is attached.
                "Target.detachFromTarget browser",
                "Page.enable S1",
                "Page.addScriptToEvaluateOnNewDocument S1",
                "Target.setAutoAttach S1",
                "Page.bringToFront S1",
                "Page.reload S1",
            ]
        );
        assert_eq!(browser.active, 2);
    }

    #[tokio::test]
    async fn only_a_reported_blob_of_the_current_page_is_read_within_the_limit() {
        let (mut browser, _dir, _) = mock_browser("", false, |command| {
            let expression = command["params"]["expression"].as_str().unwrap_or_default();
            match command["method"].as_str().unwrap_or_default() {
                "Target.getTargetInfo" => Reply::Answer(json!({"targetInfo": {
                    "url": "https://a.example/p", "title": ""
                }})),
                "Runtime.evaluate" if expression.contains("fetch(") => {
                    if expression.contains("/gone") {
                        Reply::Refuse("revoked")
                    } else {
                        Reply::Answer(json!({"result": {"value": {"size": 3, "type": "a/b"}}}))
                    }
                }
                "Runtime.evaluate" => Reply::Answer(json!({"result": {"value": "ab\u{ff}"}})),
                _ => answering(command),
            }
        });
        let ok = "blob:https://a.example/1";
        let gone = "blob:https://a.example/gone";
        let other = "blob:https://b.example/1";
        for url in [ok, gone, other] {
            browser.pending_downloads.push(PendingDownload {
                url: url.into(),
                filename: "f.txt".into(),
            });
        }
        let error = browser.read_blob("blob:https://a.example/2", 10).await;
        assert!(error.unwrap_err().contains("reported"));
        let error = browser.read_blob(other, 10).await;
        assert!(error.unwrap_err().contains("another page"));
        let error = browser.read_blob(gone, 10).await;
        assert!(error.unwrap_err().contains("no longer has"));
        let error = browser.read_blob(ok, 2).await;
        assert!(error.unwrap_err().contains("larger than"));
        let (kind, bytes) = browser.read_blob(ok, 10).await.unwrap();
        assert_eq!((kind.as_str(), bytes), ("a/b", vec![b'a', b'b', 0xff]));
    }

    #[tokio::test]
    async fn cookies_are_asked_of_the_sessions_own_page() {
        let (mut browser, _dir, seen) = mock_browser("", false, |command| {
            if command["method"] == "Network.getCookies" {
                Reply::Answer(json!({"cookies": [{"name": "sid", "value": "v"}]}))
            } else {
                answering(command)
            }
        });
        let url = "https://example.com/f";
        let cookies = browser.site_cookies(url).await.unwrap();
        assert!(cookies.for_url(&url::Url::parse(url).unwrap()).is_some());
        let asked = seen.lock().unwrap().clone();
        assert!(
            asked
                .iter()
                .any(|line| line.starts_with("Network.getCookies S0")),
            "{asked:?}"
        );
    }

    #[tokio::test]
    async fn a_download_reported_while_another_answer_was_awaited_is_not_lost() {
        let (mut browser, _dir, _) = mock_browser("", false, |command| {
            if command["method"] == "Runtime.evaluate" {
                Reply::EventThen(
                    json!({"method": "Browser.downloadWillBegin", "params": {
                        "frameId": "T0", "url": "https://example.com/report.bin",
                        "suggestedFilename": "report.bin"
                    }}),
                    json!({"result": {"value": "complete"}}),
                )
            } else {
                answering(command)
            }
        });
        browser.wait_until_loaded().await.unwrap();
        let fresh = browser.collect_downloads().await;
        assert_eq!(
            fresh,
            [PendingDownload {
                url: "https://example.com/report.bin".into(),
                filename: "report.bin".into(),
            }]
        );
        assert!(!browser.refusal_lost());
        assert!(browser.collect_downloads().await.is_empty());
    }

    #[tokio::test]
    async fn a_lost_download_refusal_is_remembered_so_the_browser_is_replaced() {
        let (mut browser, _dir, _) = mock_browser("", false, |_| Reply::AnswerThenClose(json!({})));
        browser.host.refuse_downloads().await.unwrap();
        // The stand-in closed the pipe right after its one answer; when the reader notices
        // is up to the scheduler, so wait for the fact, within a bound.
        let mut lost = false;
        for _ in 0..100 {
            browser.collect_downloads().await;
            if browser.refusal_lost() {
                lost = true;
                break;
            }
        }
        assert!(lost, "a closed pipe was never noticed");
    }

    #[tokio::test]
    async fn a_download_belongs_to_the_session_whose_tab_started_it() {
        // Two sessions on one process: a download from frame T0 is the first's, not the second's.
        let (mut first, _dir, _) = mock_browser("", false, |command| {
            if command["method"] == "Runtime.evaluate" {
                Reply::EventThen(
                    json!({"method": "Browser.downloadWillBegin", "params": {
                        "frameId": "T0", "url": "https://example.com/a.bin",
                        "suggestedFilename": "a.bin"
                    }}),
                    json!({"result": {"value": "complete"}}),
                )
            } else {
                answering(command)
            }
        });
        let live = first.conn.enter();
        let mut second = Browser::assemble(Arc::clone(&first.host), String::new(), false, live);
        second.tabs.push(TabRec {
            label: 1,
            target: "T5".into(),
        });
        first.wait_until_loaded().await.unwrap();
        assert!(second.collect_downloads().await.is_empty());
        let fresh = first.collect_downloads().await;
        assert_eq!(fresh.len(), 1, "{fresh:?}");
        assert_eq!(fresh[0].filename, "a.bin");
    }

    #[tokio::test]
    async fn a_session_sees_only_its_own_pages_of_a_shared_context() {
        let (mut browser, _dir, _) = mock_browser("", false, |_| Reply::Silent);
        let infos = json!([
            {"targetId": "T0", "type": "page", "browserContextId": "C"},
            // Another session's page, and its popup.
            {"targetId": "T7", "type": "page", "browserContextId": "C"},
            {"targetId": "T8", "type": "page", "browserContextId": "C", "openerId": "T7"},
            // A popup of ours, and a popup of that popup.
            {"targetId": "T2", "type": "page", "browserContextId": "C", "openerId": "T0"},
            {"targetId": "T3", "type": "page", "browserContextId": "C", "openerId": "T2"},
            // Another context's page that names one of ours as its opener.
            {"targetId": "T4", "type": "page", "browserContextId": "D", "openerId": "T0"},
        ]);
        browser.context = "C".into();
        let mine: Vec<String> = browser
            .mine(&infos)
            .as_array()
            .unwrap()
            .iter()
            .map(|info| info["targetId"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(mine, ["T0", "T2", "T3"]);
        // A context of the session's own holds nothing else, popups included.
        browser.isolated = true;
        let mine: Vec<String> = browser
            .mine(&infos)
            .as_array()
            .unwrap()
            .iter()
            .map(|info| info["targetId"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(mine, ["T0", "T7", "T8", "T2", "T3"]);
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn the_browser_listens_on_no_tcp_port() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        // The listing sees a port this process holds, so an empty answer below means something.
        let own = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(
            crate::browser::testing::listening_pids().contains(&std::process::id()),
            "the listing does not see this test's own port"
        );
        drop(own);

        let profile = tempfile::tempdir().unwrap();
        let (_service, mut browser) = launch_for_tests(&program, profile.path()).await;
        // It answers on its pipe, and has finished starting (the warm-up ran).
        assert!(browser.view().await.unwrap().screenshot.len() > 100);
        let tree = crate::browser::testing::process_tree(
            browser.process_id().expect("the browser's process id"),
        );
        let listening: Vec<u32> = crate::browser::testing::listening_pids()
            .into_iter()
            .filter(|pid| tree.contains(pid))
            .collect();
        assert!(
            listening.is_empty(),
            "the browser's processes {listening:?} listen on a TCP port (of {tree:?})"
        );
        // A browser with a debugging port writes it here; this one has none to write.
        assert!(
            !profile
                .path()
                .join("shared")
                .join("DevToolsActivePort")
                .exists()
        );
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn the_browser_opens_reads_clicks_types_and_screenshots() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let page = r#"<html><head><title>Counter</title></head><body>
            <p id="count">0 clicks</p>
            <button id="add" onclick="document.getElementById('count').textContent = '1 click'">Add</button>
            <input id="name" oninput="document.title = 'Hello ' + this.value">
            </body></html>"#;
        let app = Router::new().route("/", get(move || async move { axum::response::Html(page) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let profile = tempfile::tempdir().unwrap();
        let (_service, mut browser) = launch_for_tests(&program, profile.path()).await;
        // A browser that stops opening pages with Target.createTarget would quietly skip the
        // warm-up.
        assert!(browser.warmed(), "the start-up warm-up did not run");
        let text = browser.open(&url, false).await.unwrap();
        assert!(text.starts_with("Counter\nURL: http://127.0.0.1"), "{text}");
        assert!(text.contains("0 clicks"), "{text}");
        browser.click("#add").await.unwrap();
        assert!(browser.read().await.unwrap().contains("1 click"));
        browser.type_into("#name", "Ada", false).await.unwrap();
        let view = browser.view().await.unwrap();
        assert_eq!(view.title, "Hello Ada");
        assert!(view.screenshot.len() > 100);
        assert!(
            browser
                .click("#missing")
                .await
                .unwrap_err()
                .contains("no element matches")
        );
        assert!(browser.open("file:///etc/passwd", false).await.is_err());
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn the_user_clicks_types_presses_keys_and_navigates() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        // A page that is one big button, then a field to type in, then a second page.
        let first = r#"<html><head><title>First</title></head><body style="margin:0">
            <button style="position:fixed;inset:0;width:100%;height:100%"
              onclick="document.title = 'Clicked'">Big</button></body></html>"#;
        let second = r#"<html><head><title>Second</title></head><body>
            <input id="f" autofocus oninput="document.title = 'Typed ' + this.value"
              onkeydown="if (event.key === 'Enter') document.title += ' Enter'"></body></html>"#;
        let app = Router::new()
            .route("/", get(move || async move { axum::response::Html(first) }))
            .route(
                "/second",
                get(move || async move { axum::response::Html(second) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let profile = tempfile::tempdir().unwrap();
        let (_service, mut browser) = launch_for_tests(&program, profile.path()).await;
        let navigate = BrowserAction::Navigate {
            url: format!("{base}/"),
        };
        browser.act(&navigate).await.unwrap();
        browser
            .act(&BrowserAction::Click { x: 0.5, y: 0.5 })
            .await
            .unwrap();
        assert_eq!(browser.view().await.unwrap().title, "Clicked");

        let second_page = BrowserAction::Navigate {
            url: format!("{base}/second"),
        };
        browser.act(&second_page).await.unwrap();
        browser
            .evaluate("document.getElementById('f').focus()")
            .await
            .unwrap();
        browser
            .act(&BrowserAction::Type { text: "Ada".into() })
            .await
            .unwrap();
        browser
            .act(&BrowserAction::Key {
                key: "Enter".into(),
            })
            .await
            .unwrap();
        assert_eq!(browser.view().await.unwrap().title, "Typed Ada Enter");

        browser.act(&BrowserAction::Back).await.unwrap();
        assert!(browser.view().await.unwrap().url.ends_with('/'));
        browser.act(&BrowserAction::Forward).await.unwrap();
        assert!(browser.view().await.unwrap().url.ends_with("/second"));
        browser
            .act(&BrowserAction::Scroll { dy: 10.0 })
            .await
            .unwrap();
        browser.act(&BrowserAction::Reload).await.unwrap();

        let file = BrowserAction::Navigate {
            url: "file:///etc/passwd".into(),
        };
        assert!(browser.act(&file).await.is_err());
        let bad_key = BrowserAction::Key { key: "F13".into() };
        assert!(browser.act(&bad_key).await.is_err());
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn tabs_open_switch_list_close_and_are_bounded() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let page = |title: &'static str, body: &'static str| {
            get(move || async move {
                axum::response::Html(format!(
                    "<html><head><title>{title}</title></head><body>{body}</body></html>"
                ))
            })
        };
        let app = Router::new()
            .route(
                "/a",
                page("Page A", r#"<a id="pop" target="_blank" href="/c">pop</a>"#),
            )
            .route("/b", page("Page B", "second"))
            .route("/c", page("Page C", "popup"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let profile = tempfile::tempdir().unwrap();
        let (_service, mut browser) = launch_for_tests(&program, profile.path()).await;
        browser.open(&format!("{base}/a"), false).await.unwrap();
        let text = browser.open(&format!("{base}/b"), true).await.unwrap();
        assert!(text.starts_with("Page B\nURL:"), "{text}");

        let tabs = browser.tabs().await.unwrap();
        assert_eq!(tabs.len(), 2, "{tabs:?}");
        assert_eq!(
            (tabs[0].id.as_str(), tabs[0].title.as_str()),
            ("1", "Page A")
        );
        assert_eq!(
            (tabs[1].id.as_str(), tabs[1].title.as_str()),
            ("2", "Page B")
        );
        assert!(!tabs[0].active && tabs[1].active);

        // Each tab keeps its own page; the browser's own view follows the active one.
        browser.switch_tab("1").await.unwrap();
        let view = browser.view().await.unwrap();
        assert_eq!((view.tab.as_str(), view.title.as_str()), ("1", "Page A"));
        assert!(view.screenshot.len() > 100);
        assert_eq!(view.tabs.iter().filter(|tab| tab.active).count(), 1);
        assert!(browser.read().await.unwrap().contains("Page A"));
        assert!(
            browser
                .switch_tab("9")
                .await
                .unwrap_err()
                .contains("there is no tab")
        );

        // A page that opens a window gets a tab of its own, which the agent is told about but
        // is not switched to.
        browser.click("#pop").await.unwrap();
        let notices = browser.notices().await;
        assert!(
            notices.iter().any(|line| line.contains("opened tab 3")),
            "{notices:?}"
        );
        assert_eq!(browser.tabs().await.unwrap().len(), 3);
        assert_eq!(browser.view().await.unwrap().tab, "1");
        browser.switch_tab("3").await.unwrap();
        // The window the page opened may still be loading its page.
        let mut text = String::new();
        for _ in 0..100 {
            text = browser.read().await.unwrap();
            if text.contains("Page C") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(text.contains("Page C"), "{text}");

        // Closing the active tab hands over to a neighbour; the last tab stays.
        browser.close_tab("3").await.unwrap();
        let tabs = browser.tabs().await.unwrap();
        assert_eq!(tabs.len(), 2, "{tabs:?}");
        assert!(tabs.iter().any(|tab| tab.active));
        assert!(browser.read().await.is_ok());
        browser.close_tab("2").await.unwrap();
        assert!(
            browser
                .close_tab("1")
                .await
                .unwrap_err()
                .contains("last tab")
        );

        // The most tabs open at once is bounded.
        for _ in 1..MAX_TABS {
            browser.open(&format!("{base}/b"), true).await.unwrap();
        }
        assert_eq!(browser.tabs().await.unwrap().len(), MAX_TABS);
        let error = browser.open(&format!("{base}/b"), true).await.unwrap_err();
        assert!(error.contains("the most allowed"), "{error}");
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn the_browser_refuses_downloads_and_reports_them() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let page = r#"<html><head><title>Files</title></head><body>
            <a id="dl" href="/file.bin" download="report.bin">get</a></body></html>"#;
        let app = Router::new()
            .route("/", get(move || async move { axum::response::Html(page) }))
            .route(
                "/file.bin",
                get(|| async {
                    (
                        [
                            ("content-type", "application/octet-stream"),
                            ("content-disposition", "attachment; filename=\"report.bin\""),
                        ],
                        vec![1u8; 64],
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let profile = tempfile::tempdir().unwrap();
        let (_service, mut browser) = launch_for_tests(&program, profile.path()).await;
        browser.open(&format!("{base}/"), false).await.unwrap();
        assert!(browser.last_download().is_none());
        browser.click("#dl").await.unwrap();
        // The browser reports the download when its response arrives, which under the load of
        // many browsers at once can take longer than one look waits; look again for a while.
        let mut notices = Vec::new();
        for _ in 0..50 {
            notices = browser.notices().await;
            if !notices.is_empty() {
                break;
            }
        }
        assert!(
            notices
                .iter()
                .any(|line| line.contains("refused it") && line.contains("/file.bin")),
            "{notices:?}"
        );
        let pending = browser.last_download().expect("the download is remembered");
        assert_eq!(pending.url, format!("{base}/file.bin"));
        assert_eq!(pending.filename, "report.bin");
        assert_eq!(
            browser.suggested_name(&pending.url).as_deref(),
            Some("report.bin")
        );
        // The page is still there and the browser wrote nothing into its profile's downloads.
        assert!(browser.read().await.unwrap().contains("Files"));
        browser.forget_download(&pending.url);
        assert!(browser.last_download().is_none());
        // Told once.
        assert!(browser.notices().await.is_empty());
    }

    /// 2100-01-01 in seconds since 1970.
    const LATER: i64 = 4_102_444_800;
    const COOKIE: &str = "SENTINEL-imported-value-9c2e";

    /// A made-up user folder with one Firefox profile that has one cookie of `example.com`.
    fn firefox_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let root = if cfg!(windows) {
            "AppData/Roaming/Mozilla/Firefox"
        } else if cfg!(target_os = "macos") {
            "Library/Application Support/Firefox"
        } else {
            ".mozilla/firefox"
        };
        let root = home.path().join(root);
        let profile = root.join("p1");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            root.join("profiles.ini"),
            "[Profile0]\nName=default\nIsRelative=1\nPath=p1\n",
        )
        .unwrap();
        let store = rusqlite::Connection::open(profile.join("cookies.sqlite")).unwrap();
        store
            .execute_batch(&format!(
                "PRAGMA user_version = 12;
                 CREATE TABLE moz_cookies(originAttributes TEXT NOT NULL DEFAULT '', name TEXT,
                     value TEXT, host TEXT, path TEXT, expiry INTEGER, isSecure INTEGER,
                     isHttpOnly INTEGER, sameSite INTEGER);
                 INSERT INTO moz_cookies VALUES
                     ('', 'sid', '{COOKIE}', 'example.com', '/', {LATER}, 1, 1, 0);"
            ))
            .unwrap();
        home
    }

    /// The parameters of every `Storage.setCookies` the stand-in was sent.
    type Sets = Arc<std::sync::Mutex<Vec<Value>>>;

    /// A session's browser, signed in to nothing, that has `home`'s profiles to import from.
    async fn importing(
        home: &std::path::Path,
        refuse: bool,
    ) -> (
        BrowserSetup,
        String,
        Sets,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        let data = tempfile::tempdir().unwrap();
        let service = BrowserService::new(BrowserConfig::new(
            "no-browser".into(),
            data.path().to_path_buf(),
            true,
        ));
        let setup = service.session("s1", ProfileMode::Shared);
        setup.set_import_home_for_tests(home);
        let sets = Sets::default();
        let noted = Arc::clone(&sets);
        let (browser, log, _) = mock_browser("", false, move |command| {
            if command["method"] != "Storage.setCookies" {
                return answering(command);
            }
            noted.lock().unwrap().push(command["params"].clone());
            if refuse {
                Reply::Refuse("SENTINEL-imported-value-9c2e is not a cookie")
            } else {
                Reply::Answer(json!({}))
            }
        });
        *setup.instance.lock().await = Some(browser);
        let source = setup.import_sources()[0].id().to_string();
        (setup, source, sets, data, log)
    }

    /// The import the user confirms after `preview`.
    async fn confirm(
        setup: &BrowserSetup,
        data: &std::path::Path,
        preview: &crate::browser::cookies::ImportPreview,
        own_profile: bool,
    ) -> Result<crate::browser::cookies::Imported, String> {
        setup
            .import_cookies(
                data,
                &preview.id,
                &preview.site,
                &preview.source,
                preview.count,
                own_profile,
            )
            .await
    }

    #[tokio::test]
    async fn an_import_sets_the_sites_cookies_in_the_browser_and_marks_it_signed_in() {
        let home = firefox_home();
        let (setup, source, sets, data, _log) = importing(home.path(), false).await;
        let preview = setup
            .preview_import(data.path(), "example.com", &source)
            .await
            .unwrap();
        assert_eq!((preview.count, preview.target), (1, ProfileMode::Shared));
        assert!(sets.lock().unwrap().is_empty(), "a preview sets nothing");
        assert!(!setup.is_signed_in());
        let done = confirm(&setup, data.path(), &preview, false).await.unwrap();
        assert_eq!((done.imported, done.site.as_str()), (1, "example.com"));
        assert!(!format!("{preview:?}{done:?}").contains(COOKIE));
        let sets = sets.lock().unwrap();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0]["cookies"][0]["name"], "sid");
        assert_eq!(sets[0]["cookies"][0]["value"], COOKIE);
        assert!(setup.is_signed_in());
    }

    #[tokio::test]
    async fn an_import_is_refused_for_a_session_whose_cookies_are_off() {
        let home = firefox_home();
        let (setup, source, sets, data, _log) = importing(home.path(), false).await;
        let preview = setup
            .preview_import(data.path(), "example.com", &source)
            .await
            .unwrap();
        // Turned off after the user was shown the preview.
        setup.set_opted_out();
        let refused = confirm(&setup, data.path(), &preview, true)
            .await
            .unwrap_err();
        assert!(refused.contains("cookies are off"), "{refused}");
        let refused = setup
            .preview_import(data.path(), "example.com", &source)
            .await
            .unwrap_err();
        assert!(refused.contains("cookies are off"), "{refused}");
        assert!(sets.lock().unwrap().is_empty());
        assert!(!setup.is_signed_in());
    }

    #[tokio::test]
    async fn an_import_into_the_sessions_own_profile_never_goes_to_the_shared_one() {
        let home = firefox_home();
        let (setup, source, sets, data, _log) = importing(home.path(), false).await;
        let preview = setup
            .preview_import(data.path(), "example.com", &source)
            .await
            .unwrap();
        // The open browser is in the shared profile, so it is closed, and the one of the
        // session's own cannot start here: nothing is set anywhere, and the session stays.
        setup.cookies.started(ProfileMode::Shared);
        assert!(confirm(&setup, data.path(), &preview, true).await.is_err());
        assert!(sets.lock().unwrap().is_empty());
        assert!(setup.instance.lock().await.is_none());
        assert_eq!(setup.next_mode(), ProfileMode::Shared);
    }

    /// Answers `PerSession` while the browser's lock is free, which it is until the source was
    /// read, and `after` once the import holds it.
    #[derive(Debug)]
    struct ChangedWhileReading {
        instance: Arc<tokio::sync::Mutex<Option<Browser>>>,
        after: ProfileMode,
    }

    impl crate::browser::cookies::BrowserPolicy for ChangedWhileReading {
        fn mode(&self) -> ProfileMode {
            match self.instance.try_lock() {
                Ok(_) => ProfileMode::PerSession,
                Err(_) => self.after,
            }
        }
        fn unattended_turn(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn an_import_is_refused_when_the_profile_setting_changes_while_the_source_is_read() {
        for (after, own_profile, reason) in [
            (ProfileMode::Shared, false, "previewed"),
            (ProfileMode::Off, false, "cookies are off"),
            (ProfileMode::Off, true, "cookies are off"),
        ] {
            let home = firefox_home();
            let (setup, source, sets, data, _log) = importing(home.path(), false).await;
            let policy = ChangedWhileReading {
                instance: Arc::clone(&setup.instance),
                after,
            };
            let setup = setup.with_policy(Arc::new(policy));
            let preview = setup
                .preview_import(data.path(), "example.com", &source)
                .await
                .unwrap();
            assert_eq!(preview.target, ProfileMode::PerSession);
            let refused = confirm(&setup, data.path(), &preview, own_profile)
                .await
                .unwrap_err();
            assert!(refused.contains(reason), "{after:?}: {refused}");
            assert!(sets.lock().unwrap().is_empty(), "{after:?}");
            assert!(setup.instance.lock().await.is_some(), "{after:?}");
            assert!(!setup.is_signed_in());
        }
    }

    #[tokio::test]
    async fn a_browser_that_refuses_the_cookies_is_not_quoted() {
        let home = firefox_home();
        let (setup, source, _sets, data, _log) = importing(home.path(), true).await;
        let preview = setup
            .preview_import(data.path(), "example.com", &source)
            .await
            .unwrap();
        let refused = confirm(&setup, data.path(), &preview, false)
            .await
            .unwrap_err();
        assert!(!refused.contains(COOKIE), "{refused}");
        assert!(!setup.is_signed_in());
    }
}
