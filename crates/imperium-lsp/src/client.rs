use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::{from_uri, inside, read_message, to_uri, write_message};

/// A request unanswered this long is cancelled.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The most diagnostics kept for one file.
pub const MAX_DIAGNOSTICS: usize = 1000;
const METHOD_NOT_FOUND: i64 = -32601;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LspError {
    Closed,
    Timeout,
    Server(String),
}

impl std::fmt::Display for LspError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LspError::Closed => f.write_str("the language server is not running"),
            LspError::Timeout => f.write_str("the language server did not answer in time"),
            LspError::Server(why) => write!(f, "the language server refused: {why}"),
        }
    }
}

impl std::error::Error for LspError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: u64,
    pub column: u64,
    pub end_line: u64,
    pub end_column: u64,
    /// 1 error, 2 warning, 3 information, 4 hint.
    pub severity: u64,
    pub message: String,
    pub source: Option<String>,
    pub code: Option<String>,
}

/// A `workspace/applyEdit` the server asked for. Nothing applies it.
#[derive(Debug, Clone, PartialEq)]
pub struct HeldEdit {
    pub label: Option<String>,
    pub edit: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Diagnostics {
        path: PathBuf,
        version: Option<i64>,
        stale: bool,
        diagnostics: Vec<Diagnostic>,
        /// Diagnostics for files outside the folder dropped so far.
        dropped: u64,
    },
    ApplyEdit(HeldEdit),
    ShowDocument {
        path: PathBuf,
        line: Option<u64>,
        take_focus: bool,
    },
    Closed(String),
}

#[derive(Default)]
struct Doc {
    version: i64,
    text: String,
    /// Tabs that have it open; they share one version stream.
    tabs: u32,
    /// The version that brought this text; the focus sends the same text as a later one.
    text_version: i64,
    /// What the server last reported for this text, as it sent it.
    problems: Vec<Value>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    pending: HashMap<u64, oneshot::Sender<Result<Value, LspError>>>,
    docs: HashMap<PathBuf, Doc>,
    incremental: bool,
    watchers: HashMap<String, Vec<String>>,
    /// The server's `capabilities` from `initialize`.
    capabilities: Value,
    /// Progress tokens begun and not yet ended: the server is still working, e.g. indexing.
    working: std::collections::HashSet<String>,
    dropped: u64,
    closed: bool,
}

struct Shared {
    root: PathBuf,
    state: Mutex<State>,
    out: mpsc::UnboundedSender<Value>,
    events: mpsc::UnboundedSender<Event>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, message: Value) {
        let _ = self.out.send(message);
    }

    fn close(&self, why: &str) {
        let mut state = self.lock();
        if !state.closed {
            state.closed = true;
            state.pending.clear();
            let _ = self.events.send(Event::Closed(why.to_owned()));
        }
    }

    fn received(&self, mut message: Value) {
        // A batch or a bare value is not a message of this protocol: passed over.
        if !message.is_object() {
            return;
        }
        let id = message.get("id").cloned();
        let params = message["params"].take();
        let method = message["method"].as_str().map(str::to_owned);
        match (method.as_deref(), id) {
            (Some(method), Some(id)) => {
                let answer = match self.asked(method, &params) {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Err((code, why)) => json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": code, "message": why}}),
                };
                self.send(answer);
            }
            (Some("textDocument/publishDiagnostics"), None) => self.diagnostics(&params),
            (Some("$/progress"), None) => {
                let token = params["token"].to_string();
                match params["value"]["kind"].as_str() {
                    Some("begin") => {
                        self.lock().working.insert(token);
                    }
                    Some("end") => {
                        self.lock().working.remove(&token);
                    }
                    _ => {}
                }
            }
            (Some(_), None) => {}
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else { return };
                let Some(waiting) = self.lock().pending.remove(&id) else {
                    return;
                };
                let answer = match message.get("error") {
                    Some(error) => Err(LspError::Server(
                        error["message"].as_str().unwrap_or("error").to_owned(),
                    )),
                    None => Ok(message["result"].take()),
                };
                let _ = waiting.send(answer);
            }
            (None, None) => {}
        }
    }

    fn asked(&self, method: &str, params: &Value) -> Result<Value, (i64, &'static str)> {
        match method {
            "workspace/applyEdit" => {
                let _ = self.events.send(Event::ApplyEdit(HeldEdit {
                    label: params["label"].as_str().map(str::to_owned),
                    edit: params["edit"].clone(),
                }));
                Ok(json!({"applied": false, "failureReason": "held for the user's review"}))
            }
            "window/showDocument" => {
                let path = params["uri"].as_str().and_then(from_uri);
                let Some(path) = path.filter(|path| inside(&self.root, path)) else {
                    return Ok(json!({"success": false}));
                };
                let _ = self.events.send(Event::ShowDocument {
                    path,
                    line: params["selection"]["start"]["line"].as_u64(),
                    take_focus: params["takeFocus"].as_bool().unwrap_or(false),
                });
                Ok(json!({"success": true}))
            }
            "client/registerCapability" => {
                for registration in params["registrations"].as_array().into_iter().flatten() {
                    if registration["method"] != "workspace/didChangeWatchedFiles" {
                        continue;
                    }
                    let watchers = registration["registerOptions"]["watchers"].as_array();
                    let patterns = watchers
                        .and_then(|watchers| crate::watch::patterns(&self.root, watchers))
                        .ok_or((-32602, "watchers must stay inside the project folder"))?;
                    let id = registration["id"].as_str().unwrap_or_default().to_owned();
                    let mut state = self.lock();
                    if state.watchers.len() < 64 {
                        state.watchers.insert(id, patterns);
                    }
                }
                Ok(Value::Null)
            }
            "client/unregisterCapability" => {
                // The protocol itself spells it `unregisterations`.
                for gone in params["unregisterations"].as_array().into_iter().flatten() {
                    if let Some(id) = gone["id"].as_str() {
                        self.lock().watchers.remove(id);
                    }
                }
                Ok(Value::Null)
            }
            "window/workDoneProgress/create" => Ok(Value::Null),
            _ => Err((METHOD_NOT_FOUND, "method not found")),
        }
    }

    fn diagnostics(&self, params: &Value) {
        let path = params["uri"].as_str().and_then(from_uri);
        let mut state = self.lock();
        let Some(path) = path.filter(|path| inside(&self.root, path)) else {
            state.dropped += 1;
            return;
        };
        let version = params["version"].as_i64();
        let mut stale = false;
        if let Some(version) = version {
            // Kept when we sent that version; dropped when we never did.
            match state.docs.get(&path) {
                Some(doc) if version >= 1 && version <= doc.version => {
                    stale = version < doc.version
                }
                _ => return,
            }
        }
        let dropped = state.dropped;
        if let Some(doc) = state.docs.get_mut(&path)
            && version.is_none_or(|version| version >= doc.text_version)
        {
            let found = params["diagnostics"].as_array().into_iter().flatten();
            doc.problems = found.take(MAX_DIAGNOSTICS).cloned().collect();
        }
        drop(state);
        let text = |value: &Value, most: usize| {
            value
                .as_str()
                .map(|text| text.chars().take(most).collect::<String>())
        };
        let diagnostics = params["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_DIAGNOSTICS)
            .map(|item| {
                let at = |end: &str, field: &str| item["range"][end][field].as_u64().unwrap_or(0);
                Diagnostic {
                    line: at("start", "line"),
                    column: at("start", "character"),
                    end_line: at("end", "line"),
                    end_column: at("end", "character"),
                    severity: item["severity"].as_u64().unwrap_or(1),
                    message: text(&item["message"], 4000).unwrap_or_default(),
                    source: text(&item["source"], 100),
                    code: text(&item["code"], 100)
                        .or_else(|| item["code"].as_i64().map(|code| code.to_string())),
                }
            })
            .collect();
        let _ = self.events.send(Event::Diagnostics {
            path,
            version,
            stale,
            diagnostics,
            dropped,
        });
    }
}

/// The end of a line-and-UTF-16-column position, counted from the start of `text`.
fn position(text: &str) -> Value {
    let line = text.matches('\n').count();
    let last = text.rsplit('\n').next().unwrap_or_default();
    json!({"line": line, "character": last.encode_utf16().count()})
}

/// One ranged change from `old` to `new`: what lies between their common start and end.
fn change_between(old: &str, new: &str) -> Value {
    let mut start: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    // Never split a CRLF.
    if start > 0 && old.as_bytes()[start - 1] == b'\r' {
        start -= 1;
    }
    let mut tail: usize = old[start..]
        .chars()
        .rev()
        .zip(new[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    if tail > 0 && old.as_bytes()[old.len() - tail] == b'\n' {
        tail -= 1;
    }
    json!({
        "range": {"start": position(&old[..start]), "end": position(&old[..old.len() - tail])},
        "text": &new[start..new.len() - tail],
    })
}

/// A connection to one language server for one project folder.
#[derive(Clone)]
pub struct Client {
    shared: Arc<Shared>,
}

impl Client {
    /// Talks to a server over its `reader` (stdout) and `writer` (stdin). Needs a Tokio runtime.
    pub fn over_stream<R, W>(
        reader: R,
        mut writer: W,
        root: &Path,
    ) -> (Client, mpsc::UnboundedReceiver<Event>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
        let (events, received) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            root: root.to_path_buf(),
            state: Mutex::default(),
            out,
            events,
        });
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if write_message(&mut writer, &message).await.is_err() {
                    break;
                }
            }
        });
        let reading = Arc::clone(&shared);
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            loop {
                match read_message(&mut reader).await {
                    Ok(message) => reading.received(message),
                    Err(error) => break reading.close(&error.to_string()),
                }
            }
        });
        (Client { shared }, received)
    }

    /// Sends a request and waits [`REQUEST_TIMEOUT`] for the answer.
    ///
    /// # Errors
    /// When the server is gone, silent or answers with an error.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, LspError> {
        let (sender, answer) = oneshot::channel();
        let id = {
            let mut state = self.shared.lock();
            if state.closed {
                return Err(LspError::Closed);
            }
            state.next_id += 1;
            let id = state.next_id;
            state.pending.insert(id, sender);
            id
        };
        self.shared
            .send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        match tokio::time::timeout(REQUEST_TIMEOUT, answer).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(LspError::Closed),
            Err(_) => {
                self.shared.lock().pending.remove(&id);
                self.notify("$/cancelRequest", json!({"id": id}));
                Err(LspError::Timeout)
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.shared
            .send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// `initialize` with the one project folder, then `initialized`.
    ///
    /// # Errors
    /// When the server does not answer.
    pub async fn initialize(&self) -> Result<Value, LspError> {
        self.initialize_with(Value::Null).await
    }

    /// As [`Self::initialize`], with the server's `initializationOptions`.
    ///
    /// # Errors
    /// When the server does not answer.
    pub async fn initialize_with(&self, options: Value) -> Result<Value, LspError> {
        let result = self.initialize_held(options).await?;
        self.initialized();
        Ok(result)
    }

    /// Tells the server it may begin: it loads the project after this.
    pub fn initialized(&self) {
        self.notify("initialized", json!({}));
    }

    /// The `initialize` request alone, so the caller can check again before
    /// [`Self::initialized`] lets the server load the project.
    ///
    /// # Errors
    /// When the server does not answer.
    pub async fn initialize_held(&self, options: Value) -> Result<Value, LspError> {
        // No process to watch: many servers look for `processId` every few seconds and exit when
        // it is gone, and in a sandbox with a process namespace of its own the daemon's id names
        // nothing. A server ends with its streams and its unit instead.
        let uri = to_uri(&self.shared.root);
        let name = self.shared.root.file_name().map_or_else(
            || "project".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let result = self
            .request(
                "initialize",
                json!({
                    "processId": null,
                    "initializationOptions": options,
                    "rootUri": uri,
                    "workspaceFolders": [{"uri": uri, "name": name}],
                    "capabilities": {
                        "workspace": {
                            "applyEdit": true,
                            "workspaceFolders": true,
                            "didChangeWatchedFiles": {"dynamicRegistration": true,
                                "relativePatternSupport": true},
                        },
                        "window": {"showDocument": {"support": true}, "workDoneProgress": true},
                        "textDocument": {
                            "synchronization": {"didSave": true},
                            "publishDiagnostics": {"versionSupport": true, "dataSupport": true},
                            "completion": {},
                            "hover": {"contentFormat": ["plaintext", "markdown"]},
                            "codeAction": {
                                "codeActionLiteralSupport": {"codeActionKind": {"valueSet":
                                    ["", "quickfix", "refactor", "source"]}},
                                "isPreferredSupport": true,
                                "dataSupport": true,
                                "resolveSupport": {"properties": ["edit"]}},
                            "formatting": {},
                            "definition": {},
                            "references": {},
                            "implementation": {},
                            "callHierarchy": {},
                            "semanticTokens": {"requests": {"full": true}, "formats": ["relative"],
                                "tokenTypes": ["namespace", "type", "class", "enum", "interface",
                                    "struct", "typeParameter", "parameter", "variable", "property",
                                    "enumMember", "event", "function", "method", "macro", "keyword",
                                    "modifier", "comment", "string", "number", "regexp", "operator",
                                    "decorator"],
                                "tokenModifiers": ["declaration", "definition", "readonly",
                                    "static", "deprecated", "abstract", "async", "modification",
                                    "documentation", "defaultLibrary"]},
                        },
                    },
                }),
            )
            .await?;
        let sync = &result["capabilities"]["textDocumentSync"];
        let kind = sync.as_u64().or_else(|| sync["change"].as_u64());
        {
            let mut state = self.shared.lock();
            state.incremental = kind == Some(2);
            state.capabilities = result["capabilities"].clone();
        }
        Ok(result)
    }

    /// Whether the server offers the capability, e.g. `referencesProvider`.
    #[must_use]
    pub fn supports(&self, capability: &str) -> bool {
        !matches!(
            self.shared.lock().capabilities[capability],
            Value::Null | Value::Bool(false)
        )
    }

    /// Whether the server reports work in progress, so its answers may be partial.
    #[must_use]
    pub fn busy(&self) -> bool {
        !self.shared.lock().working.is_empty()
    }

    /// The text of an open file.
    #[must_use]
    pub fn text(&self, path: &Path) -> Option<String> {
        self.shared
            .lock()
            .docs
            .get(path)
            .map(|doc| doc.text.clone())
    }

    /// `shutdown` then `exit`. The caller stops the process if it lingers.
    pub async fn shutdown(&self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            self.request("shutdown", Value::Null),
        )
        .await;
        self.notify("exit", Value::Null);
    }

    /// Opens a file for one question, unless something already has it open; `true` means the
    /// caller must [`close`](Self::close) it. It never changes an open file's text.
    pub fn open_if_closed(&self, path: &Path, language: &str, text: &str) -> bool {
        {
            let mut state = self.shared.lock();
            if state.docs.contains_key(path) {
                return false;
            }
            state.docs.insert(
                path.to_path_buf(),
                Doc {
                    version: 1,
                    text: text.to_owned(),
                    tabs: 1,
                    text_version: 1,
                    problems: Vec::new(),
                },
            );
        }
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": to_uri(path), "languageId": language,
                "version": 1, "text": text}}),
        );
        true
    }

    /// Opens a file, or joins its version stream when another tab has it open.
    pub fn open(&self, path: &Path, language: &str, text: &str) {
        {
            let mut state = self.shared.lock();
            if let Some(doc) = state.docs.get_mut(path) {
                doc.tabs += 1;
                drop(state);
                self.change(path, text);
                return;
            }
            state.docs.insert(
                path.to_path_buf(),
                Doc {
                    version: 1,
                    text: text.to_owned(),
                    tabs: 1,
                    text_version: 1,
                    problems: Vec::new(),
                },
            );
        }
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": to_uri(path), "languageId": language,
                "version": 1, "text": text}}),
        );
    }

    /// Sends the new text: one range for a server that asked for increments, else all of it.
    pub fn change(&self, path: &Path, text: &str) {
        self.sync(path, Some(text));
    }

    fn sync(&self, path: &Path, text: Option<&str>) {
        let mut state = self.shared.lock();
        let incremental = state.incremental;
        let Some(doc) = state.docs.get_mut(path) else {
            return;
        };
        let change = match text {
            Some(text) if text == doc.text => return,
            Some(text) if incremental => change_between(&doc.text, text),
            Some(text) => json!({"text": text}),
            None => json!({"text": doc.text}),
        };
        doc.version += 1;
        if let Some(text) = text {
            text.clone_into(&mut doc.text);
            // Their places are in the text before; the server reports again.
            doc.text_version = doc.version;
            doc.problems.clear();
        }
        let version = doc.version;
        // Sent under the lock, so versions leave in order.
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": to_uri(path), "version": version},
                "contentChanges": [change]}),
        );
    }

    /// The tab got the focus: a server that watches nothing may hold old facts, so the text is
    /// sent whole again.
    pub fn focus(&self, path: &Path) {
        if self.shared.lock().watchers.is_empty() {
            self.sync(path, None);
        }
    }

    /// How many file watch registrations the server holds.
    #[must_use]
    pub fn watching(&self) -> usize {
        self.shared.lock().watchers.len()
    }

    pub fn did_save(&self, path: &Path) {
        if self.shared.lock().docs.contains_key(path) {
            self.notify(
                "textDocument/didSave",
                json!({"textDocument": {"uri": to_uri(path)}}),
            );
        }
    }

    /// One tab closed; the file closes with the last one.
    pub fn close(&self, path: &Path) {
        let mut state = self.shared.lock();
        let Some(doc) = state.docs.get_mut(path) else {
            return;
        };
        doc.tabs -= 1;
        if doc.tabs == 0 {
            state.docs.remove(path);
            self.notify(
                "textDocument/didClose",
                json!({"textDocument": {"uri": to_uri(path)}}),
            );
        }
    }

    /// The problems the server reported that touch a range, as it sent them.
    fn problems_in(&self, path: &Path, start: (u64, u64), end: (u64, u64)) -> Vec<Value> {
        let at = |place: &Value| {
            let number = |field: &str| place[field].as_u64().unwrap_or(0);
            (number("line"), number("character"))
        };
        let state = self.shared.lock();
        let problems = state.docs.get(path).map(|doc| doc.problems.iter());
        problems
            .into_iter()
            .flatten()
            .filter(|item| at(&item["range"]["start"]) <= end && at(&item["range"]["end"]) >= start)
            .cloned()
            .collect()
    }

    /// What the server offers for a range (`textDocument/codeAction`), its ends as line and UTF-16
    /// column. It is told of its own problems there: most quick fixes are looked up by them.
    ///
    /// # Errors
    /// When the server is gone, silent or answers with an error.
    pub async fn code_actions(
        &self,
        path: &Path,
        start: (u64, u64),
        end: (u64, u64),
    ) -> Result<Value, LspError> {
        let at = |(line, character): (u64, u64)| json!({"line": line, "character": character});
        let params = json!({"textDocument": {"uri": to_uri(path)},
            "range": {"start": at(start), "end": at(end)},
            "context": {"diagnostics": self.problems_in(path, start, end)}});
        self.request("textDocument/codeAction", params).await
    }

    /// `action` with its edit, asked for with `codeAction/resolve` where the server left it out.
    ///
    /// # Errors
    /// When the server is gone, silent or answers with an error.
    pub async fn resolved(&self, action: Value) -> Result<Value, LspError> {
        let whole = !action["edit"].is_null() || !action["command"].is_null();
        let can = self.shared.lock().capabilities["codeActionProvider"]["resolveProvider"] == true;
        if whole || !can {
            return Ok(action);
        }
        self.request("codeAction/resolve", action).await
    }

    /// The version last sent for an open file.
    #[must_use]
    pub fn version(&self, path: &Path) -> Option<i64> {
        self.shared.lock().docs.get(path).map(|doc| doc.version)
    }

    /// Tells the server about a changed file it watches. `kind`: 1 made, 2 changed, 3 gone.
    pub fn file_changed(&self, path: &Path, kind: u8) {
        let watched = inside(&self.shared.root, path)
            && self
                .shared
                .lock()
                .watchers
                .values()
                .flatten()
                .any(|pattern| crate::watch::matches(pattern, path));
        if watched {
            self.notify(
                "workspace/didChangeWatchedFiles",
                json!({"changes": [{"uri": to_uri(path), "type": kind}]}),
            );
        }
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    #[tokio::test]
    async fn a_frame_that_is_no_object_does_not_end_the_reader() {
        let (near, mut far) = tokio::io::duplex(1024);
        let (reader, writer) = tokio::io::split(near);
        let (_client, mut events) = Client::over_stream(reader, writer, Path::new("."));
        for body in ["[]", "1"] {
            write_message(&mut far, &serde_json::from_str(body).unwrap())
                .await
                .unwrap();
        }
        drop(far);
        assert!(matches!(events.recv().await, Some(Event::Closed(_))));
    }
}
