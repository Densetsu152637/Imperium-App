//! The tools behind `browser.diagnostics`: the page's console, its requests and `browser_eval`.
//!
//! Everything kept here is the page's data, so it is capped and redacted as it arrives: a
//! request is its method, URL (no user info, fragment or query values) and outcome, never its
//! headers or body, and console text goes through the daemon's secret redaction.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::secrets::redact;
use serde_json::{Value, json};
use url::Url;

use super::page_model;
use super::session::Browser;

/// The most console lines, and the most requests, kept for one session's browser.
const ENTRIES: usize = 500;
/// The most characters of one entry.
const ENTRY_CHARS: usize = 2_000;
/// The most characters of what `browser_eval` returns.
const RESULT_CHARS: usize = 20_000;
/// The longest script `browser_eval` takes; all of it is shown for approval.
pub(super) const CODE_CHARS: usize = 20_000;
const EVAL_TIMEOUT: Duration = Duration::from_secs(10);

/// One browser's log. Each browser owns its own, so no session sees another's entries.
pub(crate) type Log = Arc<Mutex<DiagLog>>;

#[derive(Debug, Default)]
pub(crate) struct DiagLog {
    console: VecDeque<(u32, String)>,
    network: VecDeque<Request>,
}

#[derive(Debug)]
struct Request {
    tab: u32,
    id: String,
    method: String,
    url: String,
    outcome: Option<String>,
}

/// Whether the debugger event `method` is one the log keeps.
pub(crate) fn kept(method: &str) -> bool {
    matches!(
        method,
        "Runtime.consoleAPICalled"
            | "Runtime.exceptionThrown"
            | "Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFailed"
    )
}

impl DiagLog {
    /// Takes in an event of tab `tab`.
    pub(crate) fn event(&mut self, tab: u32, method: &str, params: &Value) {
        let id = params["requestId"].as_str().unwrap_or_default();
        match method {
            "Runtime.consoleAPICalled" => {
                let text: Vec<String> = params["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(32)
                    .map(shown)
                    .collect();
                let level = params["type"].as_str().unwrap_or("log");
                self.line(tab, &format!("{level}: {}", text.join(" ")));
            }
            "Runtime.exceptionThrown" => {
                let thrown = exception_text(&params["exceptionDetails"]);
                self.line(tab, &format!("exception: {thrown}"));
            }
            "Network.requestWillBeSent" => {
                if self.network.len() >= ENTRIES {
                    self.network.pop_front();
                }
                let request = &params["request"];
                self.network.push_back(Request {
                    tab,
                    id: cap(id, 100),
                    method: cap(request["method"].as_str().unwrap_or("?"), 16),
                    url: cap(
                        &redact_url(request["url"].as_str().unwrap_or_default()),
                        ENTRY_CHARS,
                    ),
                    outcome: None,
                });
            }
            "Network.responseReceived" => {
                let status = params["response"]["status"].as_i64().unwrap_or_default();
                self.settle(tab, id, status.to_string());
            }
            "Network.loadingFailed" => {
                let why = params["errorText"].as_str().unwrap_or("failed");
                self.settle(tab, id, cap(why, 100));
            }
            _ => {}
        }
    }

    fn line(&mut self, tab: u32, text: &str) {
        if self.console.len() >= ENTRIES {
            self.console.pop_front();
        }
        self.console
            .push_back((tab, cap(&scrub(text), ENTRY_CHARS)));
    }

    fn settle(&mut self, tab: u32, id: &str, outcome: String) {
        if let Some(request) = self
            .network
            .iter_mut()
            .rev()
            .find(|request| request.tab == tab && request.id == id)
        {
            request.outcome = Some(outcome);
        }
    }

    /// The console, oldest first, framed as page data.
    pub(super) fn console(&self) -> String {
        let lines: Vec<String> = self
            .console
            .iter()
            .map(|(tab, text)| format!("[tab {tab}] {}", text.replace('\n', "\\n")))
            .collect();
        framed("console", &lines)
    }

    /// The requests, oldest first, framed as page data.
    pub(super) fn network(&self) -> String {
        let lines: Vec<String> = self
            .network
            .iter()
            .map(|request| {
                format!(
                    "[tab {}] {} {} -> {}",
                    request.tab,
                    request.method,
                    request.url,
                    request.outcome.as_deref().unwrap_or("pending")
                )
            })
            .collect();
        framed("network", &lines)
    }
}

fn framed(source: &str, lines: &[String]) -> String {
    let body = if lines.is_empty() {
        "(nothing yet)".to_string()
    } else {
        lines.join("\n")
    };
    page_model::frame_source(source, &body)
}

/// A console argument or result as text.
fn shown(object: &Value) -> String {
    match &object["value"] {
        Value::String(text) => text.clone(),
        Value::Null => object["description"]
            .as_str()
            .or_else(|| object["unserializableValue"].as_str())
            .or_else(|| object["subtype"].as_str())
            .or_else(|| object["type"].as_str())
            .unwrap_or("?")
            .to_string(),
        value => value.to_string(),
    }
}

fn exception_text(details: &Value) -> String {
    details["exception"]["description"]
        .as_str()
        .or_else(|| details["text"].as_str())
        .unwrap_or("unknown")
        .to_string()
}

fn cap(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// `url` without user info, fragment or any query value.
fn redact_url(url: &str) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return "(unreadable URL)".into();
    };
    if parsed.cannot_be_a_base() {
        return format!("{}:…", parsed.scheme());
    }
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_fragment(None);
    let query = parsed.query().map(|query| {
        query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((key, _)) => format!("{key}=REDACTED"),
                None if pair.is_empty() => String::new(),
                None => "REDACTED".to_string(),
            })
            .collect::<Vec<_>>()
            .join("&")
    });
    parsed.set_query(query.as_deref());
    redact(parsed.as_str()).into_owned()
}

/// Free text from the page: the URLs in it redacted like a request's, then the secret patterns.
fn scrub(text: &str) -> String {
    let words: String = text
        .split_inclusive(char::is_whitespace)
        .map(|word| {
            let Some(at) = word.find("://") else {
                return word.to_string();
            };
            let start = word[..at]
                .rfind(|c: char| !c.is_ascii_alphabetic())
                .map_or(0, |i| {
                    i + word[i..].chars().next().map_or(1, char::len_utf8)
                });
            let end = word[at..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')'))
                .map_or(word.len(), |i| at + i);
            format!(
                "{}{}{}",
                &word[..start],
                redact_url(&word[start..end]),
                &word[end..]
            )
        })
        .collect();
    redact(&words).into_owned()
}

/// Whether the page holds a password, one-time code, card or token field: any element of the
/// snapshot (hidden, shadow and same-process frames included), or an input by its name.
pub(super) fn has_credential_field(ax: &[Value], snapshot: &Value) -> bool {
    let text = |index: &Value| {
        index
            .as_u64()
            .and_then(|index| snapshot["strings"][index as usize].as_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let in_dom = snapshot["documents"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|document| {
            let nodes = &document["nodes"];
            nodes["nodeName"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .any(|(node, name)| {
                    let attrs: Vec<(String, String)> = nodes["attributes"][node]
                        .as_array()
                        .map(|flat| {
                            flat.as_chunks::<2>()
                                .0
                                .iter()
                                .map(|pair| (text(&pair[0]), text(&pair[1])))
                                .collect()
                        })
                        .unwrap_or_default();
                    page_model::credential_field(&text(name), &attrs, "", "")
                })
        });
    in_dom
        || ax.iter().any(|node| {
            page_model::credential_field(
                "",
                &[],
                node["role"]["value"].as_str().unwrap_or_default(),
                node["name"]["value"].as_str().unwrap_or_default(),
            )
        })
}

impl Browser {
    /// Runs `code` in the active tab's own page, for at most ten seconds, and returns what it
    /// evaluated to (or threw), redacted and capped.
    pub(super) async fn diagnostic_eval(&mut self, code: &str) -> Result<String, String> {
        let params = json!({
            "expression": code,
            "returnByValue": true,
            "awaitPromise": true,
            "userGesture": false,
            "timeout": EVAL_TIMEOUT.as_millis() as u64,
        });
        let answer = self
            .call_within(EVAL_TIMEOUT, "Runtime.evaluate", params)
            .await;
        let answer = match answer {
            Ok(answer) => answer,
            Err(_) => {
                let _ = self
                    .call_within(
                        Duration::from_secs(2),
                        "Runtime.terminateExecution",
                        json!({}),
                    )
                    .await;
                return Err(
                    "the script failed, returned what cannot be copied, or ran past 10 seconds"
                        .into(),
                );
            }
        };
        let text = match answer.get("exceptionDetails") {
            Some(details) => format!("the script threw: {}", exception_text(details)),
            None => shown(&answer["result"]),
        };
        Ok(cap(&scrub(&text), RESULT_CHARS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(log: &mut DiagLog, tab: u32, text: &str) {
        log.event(
            tab,
            "Runtime.consoleAPICalled",
            &json!({"type": "log", "args": [{"type": "string", "value": text}]}),
        );
    }

    fn requested(log: &mut DiagLog, id: &str, url: &str) {
        log.event(
            1,
            "Network.requestWillBeSent",
            &json!({"requestId": id, "request": {"method": "GET", "url": url,
                "headers": {"Authorization": "HEADERSECRET"}, "postData": "BODYSECRET"}}),
        );
    }

    #[test]
    fn a_token_in_a_request_url_is_redacted_and_no_headers_or_bodies_are_kept() {
        let mut log = DiagLog::default();
        requested(
            &mut log,
            "1",
            "https://user:PASS@a.test/x?token=QUERYSECRET&BARESECRET#FRAGSECRET",
        );
        log.event(
            1,
            "Network.responseReceived",
            &json!({"requestId": "1", "response": {"status": 200}}),
        );
        said(&mut log, 1, "failed (https://a.test/y?key=LOGSECRET) again");
        let text = format!("{}{}", log.network(), log.console());
        assert!(
            text.contains("https://a.test/x?token=REDACTED&REDACTED -> 200"),
            "{text}"
        );
        assert!(
            text.contains("https://a.test/y?key=REDACTED) again"),
            "{text}"
        );
        assert!(!text.contains("SECRET") && !text.contains("PASS"), "{text}");
    }

    #[test]
    fn the_buffers_are_capped() {
        let mut log = DiagLog::default();
        for i in 0..ENTRIES + 10 {
            said(&mut log, 1, &format!("line {i}"));
            requested(&mut log, &i.to_string(), "https://a.test/");
        }
        assert_eq!(log.console.len(), ENTRIES);
        assert_eq!(log.network.len(), ENTRIES);
        assert_eq!(log.console[0].1, "log: line 10");
        said(&mut log, 1, &"é".repeat(ENTRY_CHARS * 2));
        assert_eq!(log.console[ENTRIES - 1].1.chars().count(), ENTRY_CHARS + 1);
    }

    #[test]
    fn a_credential_field_is_found_anywhere_on_the_page() {
        let snapshot = |kind: &str| {
            json!({"strings": ["INPUT", "type", kind], "documents": [
                {"nodes": {"nodeName": [0], "attributes": [[1, 2]]}}
            ]})
        };
        assert!(has_credential_field(&[], &snapshot("password")));
        assert!(!has_credential_field(&[], &snapshot("text")));
        let labelled = [json!({"role": {"value": "textbox"}, "name": {"value": "Password"}})];
        assert!(has_credential_field(&labelled, &snapshot("text")));
    }
}
