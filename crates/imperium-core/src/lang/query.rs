//! `codeq` answers from a language server. Only a server that is already running for a trusted
//! project is asked: nothing here starts, installs or restarts one. Anything less than a
//! complete answer is reported as unavailable, so the syntax backend answers instead.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::Instant;

use imperium_lsp::{Client, discover, from_uri, inside, to_uri};
use imperium_protocol::methods::LangServerState;
use imperium_tools::codeq::{
    CodeBackend, CodeRequest, Point, Query, ServerAnswer, ServerFuture, Site,
};
use serde_json::{Value, json};

use super::{gate, reap};
use crate::DaemonState;

/// Most definitions asked about, and most call hierarchy items followed.
const MAX_DEFINITIONS: usize = 5;
const MAX_ITEMS: usize = 100;
const IMPACT_DEPTH: usize = 3;
const NAME_CHARS: usize = 80;
const NO_ANSWER: &str = "the server did not answer";

#[derive(Debug)]
pub(crate) struct ServerBackend {
    pub(crate) daemon: Weak<DaemonState>,
    /// The session's project folder, the key its servers run under.
    pub(crate) root: PathBuf,
}

/// Why a server may not be used. The words are fixed: what a server last said is not repeated.
fn refused(state: LangServerState) -> &'static str {
    match state {
        LangServerState::Disabled => "language servers are turned off in the settings",
        LangServerState::Untrusted => "untrusted: the project is not trusted for language servers",
        LangServerState::Paused => "not running: paused after repeated failures",
        _ => "not running: no server may run for this project",
    }
}

impl ServerBackend {
    /// The running server for the request and its language id.
    fn running(&self, request: &CodeRequest<'_>) -> Result<(Client, String), &'static str> {
        let state = self.daemon.upgrade().ok_or("the daemon is stopping")?;
        let first = request
            .definitions
            .first()
            .ok_or("syntax found no definition to ask a server about")?;
        if !request
            .definitions
            .iter()
            .all(|def| inside(&self.root, &def.path))
        {
            return Err("a definition is outside the server's project folder");
        }
        let server =
            discover::server_for(&first.path).ok_or("absent: no server for this language")?;
        reap(&state);
        gate(&state, &self.root, &server.id).map_err(|(why, _)| refused(why))?;
        let running = state
            .lang
            .lock()
            .running
            .get_mut(&(self.root.clone(), server.id.clone()))
            .map(|running| {
                running.used = Instant::now();
                running.client.clone()
            });
        if let Some(client) = running {
            return Ok((client, server.language));
        }
        let dirs = std::env::var_os("PATH")
            .map(|path| discover::search_path(&path, &self.root))
            .unwrap_or_default();
        if server.npm.is_none() && discover::find(&server.program, &dirs, &self.root).is_none() {
            Err("absent: the server is not installed")
        } else {
            Err("not running")
        }
    }
}

impl CodeBackend for ServerBackend {
    fn answer<'a>(&'a self, request: CodeRequest<'a>) -> ServerFuture<'a> {
        Box::pin(async move {
            let answer = match self.running(&request) {
                Ok((client, language)) => ask(&client, &language, &request).await,
                Err(why) => Err(why),
            };
            match answer {
                Ok(sites) => ServerAnswer::Proven(sites),
                Err(why) => ServerAnswer::Unavailable(why.to_owned()),
            }
        })
    }
}

/// Asks a running server about every definition of the symbol.
async fn ask(
    client: &Client,
    language: &str,
    request: &CodeRequest<'_>,
) -> Result<Vec<Site>, &'static str> {
    if client.busy() {
        return Err("still indexing");
    }
    let capability = match request.query {
        Query::Definition => "definitionProvider",
        Query::References => "referencesProvider",
        Query::Implementations => "implementationProvider",
        Query::Callers | Query::Callees | Query::Impact | Query::Tests => "callHierarchyProvider",
    };
    if !client.supports(capability) {
        return Err("the server cannot answer this query");
    }
    if request.definitions.len() > MAX_DEFINITIONS {
        return Err("too many definitions share this name");
    }
    let mut sites = Vec::new();
    for definition in request.definitions {
        let path = &definition.path;
        let source = std::fs::read_to_string(path).map_err(|_| "a file could not be read")?;
        if client.text(path).is_some_and(|open| open != source) {
            return Err("the file has unsaved edits");
        }
        let opened = client.open_if_closed(path, language, &source);
        let found = one(client, request.query, definition, &source).await;
        if opened {
            client.close(path);
        }
        sites.extend(found?);
    }
    // Work that began meanwhile may have cut an answer short.
    if client.busy() {
        return Err("still indexing");
    }
    sites.sort_by(|a, b| (&a.path, a.at).cmp(&(&b.path, b.at)));
    sites.dedup_by(|a, b| a.path == b.path && a.at == b.at);
    Ok(sites)
}

fn list(value: Value) -> Vec<Value> {
    match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items,
        single => vec![single],
    }
}

/// The place a `uri` and a range name. A location that is not a file fails the whole answer.
fn site(uri: &Value, range: &Value, label: String) -> Result<Site, &'static str> {
    let number = |value: &Value| value.as_u64().and_then(|n| usize::try_from(n).ok());
    let path = uri.as_str().and_then(from_uri);
    let line = number(&range["start"]["line"]);
    let column = number(&range["start"]["character"]);
    match (path, line, column) {
        (Some(path), Some(line), Some(column)) => Ok(Site {
            path,
            at: Point { line, column },
            label,
        }),
        _ => Err("the server named a place that is not a file"),
    }
}

/// A name a server sent, made safe to show.
fn name_of(item: &Value) -> String {
    item["name"]
        .as_str()
        .unwrap_or("?")
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_CHARS)
        .collect()
}

async fn request_of(client: &Client, method: &str, params: Value) -> Result<Value, &'static str> {
    client.request(method, params).await.map_err(|_| NO_ANSWER)
}

async fn one(
    client: &Client,
    query: Query,
    definition: &Site,
    source: &str,
) -> Result<Vec<Site>, &'static str> {
    let line = source.lines().nth(definition.at.line).unwrap_or_default();
    // LSP counts UTF-16 units; syntax counts bytes.
    let character = line
        .get(..definition.at.column)
        .map_or(0, |before| before.encode_utf16().count());
    let mut params = json!({
        "textDocument": {"uri": to_uri(&definition.path)},
        "position": {"line": definition.at.line, "character": character},
    });
    let method = match query {
        Query::Definition => "textDocument/definition",
        Query::References => {
            params["context"] = json!({"includeDeclaration": false});
            "textDocument/references"
        }
        Query::Implementations => "textDocument/implementation",
        _ => return hierarchy(client, query, params).await,
    };
    let found = list(request_of(client, method, params).await?);
    found
        .iter()
        .map(|item| {
            if item["targetUri"].is_null() {
                site(&item["uri"], &item["range"], String::new())
            } else {
                site(
                    &item["targetUri"],
                    &item["targetSelectionRange"],
                    String::new(),
                )
            }
        })
        .collect()
}

async fn hierarchy(
    client: &Client,
    query: Query,
    params: Value,
) -> Result<Vec<Site>, &'static str> {
    let mut items = list(request_of(client, "textDocument/prepareCallHierarchy", params).await?);
    if items.is_empty() {
        return Err("the server found no symbol there");
    }
    let outgoing = query == Query::Callees;
    let (method, end) = if outgoing {
        ("callHierarchy/outgoingCalls", "to")
    } else {
        ("callHierarchy/incomingCalls", "from")
    };
    let depth = if matches!(query, Query::Impact | Query::Tests) {
        IMPACT_DEPTH
    } else {
        1
    };
    let mut seen = BTreeSet::new();
    let mut sites = Vec::new();
    for level in 1..=depth {
        let mut next = Vec::new();
        for item in items {
            let calls = list(request_of(client, method, json!({"item": item})).await?);
            for call in calls {
                let other = &call[end];
                let key = (
                    other["uri"].to_string(),
                    other["selectionRange"].to_string(),
                );
                if !seen.insert(key) {
                    continue;
                }
                if seen.len() > MAX_ITEMS {
                    return Err("too many callers for a complete answer");
                }
                let mut label = if outgoing {
                    format!("calls {}", name_of(other))
                } else {
                    format!("in {}", name_of(other))
                };
                if depth > 1 {
                    label.push_str(&format!(", depth {level}"));
                }
                // A caller is shown where it calls; a callee where it is.
                let range = if outgoing {
                    &other["selectionRange"]
                } else {
                    &call["fromRanges"][0]
                };
                sites.push(site(&other["uri"], range, label)?);
                next.push(other.clone());
            }
        }
        items = next;
    }
    Ok(sites)
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
