//! A session's request queue: every request of the user's messages, kept until settled.
//!
//! The daemon writes it, never the model: `imperium-core` records the user's typed messages here
//! before the turn starts, and the engine reads it for the turn's short line, the
//! `request_update` tool and the check that holds a turn over an open request. It lies beside the
//! journal as `<id>.requests`, so it survives a restart and goes with the session.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use imperium_api::time::unix_ms;
use imperium_protocol::methods::SessionRequest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The longest words of one request the user may add or edit.
pub const MAX_WORDS: usize = 20_000;

/// Settled requests kept; older ones are forgotten first. Open ones are never forgotten.
const MAX_CLOSED: usize = 200;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Book {
    #[serde(default)]
    next: u64,
    /// Whether `request_update` is offered in the running turn.
    #[serde(default)]
    offer: bool,
    /// Set by a message sent while `sessions.requests` was off: nothing is added or held back.
    #[serde(default)]
    off: bool,
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Item {
    #[serde(flatten)]
    request: SessionRequest,
    /// Digest of the message the request came from; empty for one the user added by hand.
    #[serde(default)]
    source: String,
}

/// Told the requests of one book each time they change.
type Listener = Arc<dyn Fn(Vec<SessionRequest>) + Send + Sync>;

static LOCK: Mutex<()> = Mutex::new(());
static LISTENERS: LazyLock<Mutex<HashMap<PathBuf, Listener>>> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The book of the session whose journal is `journal`.
pub fn book_path(journal: &Path) -> PathBuf {
    journal.with_extension("requests")
}

fn digest(message: &str) -> String {
    Sha256::digest(message.trim().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn load(path: &Path) -> Book {
    let Ok(bytes) = std::fs::read(path) else {
        return Book::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        // Kept aside rather than overwritten: it holds the user's words.
        tracing::warn!(path = %path.display(), %error, "the request queue is damaged; set aside");
        let _ = std::fs::rename(path, path.with_extension("requests.damaged"));
        Book::default()
    })
}

fn store(path: &Path, book: &mut Book) -> std::io::Result<()> {
    let mut closed = book.items.iter().filter(|item| !is_open(item)).count();
    book.items.retain(|item| {
        let forget = !is_open(item) && closed > MAX_CLOSED;
        if forget {
            closed -= 1;
        }
        !forget
    });
    let next = path.with_extension("requests.tmp");
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&next)?;
        file.write_all(&serde_json::to_vec(book).map_err(std::io::Error::other)?)?;
        // On the disk before the turn the message starts, so a crash loses neither.
        file.sync_all()?;
    }
    std::fs::rename(&next, path)
}

fn is_open(item: &Item) -> bool {
    matches!(item.request.state.as_str(), "new" | "active" | "waiting")
}

/// Whether a turn may not end over the request: new, or active without a next step.
fn is_unsettled(item: &Item) -> bool {
    match item.request.state.as_str() {
        "new" => true,
        "active" => item.request.note.as_deref().is_none_or(str::is_empty),
        _ => false,
    }
}

/// Runs `change` on the book; what it changed is written, then told to the listener.
fn update<T>(
    path: &Path,
    change: impl FnOnce(&mut Book) -> Result<T, String>,
) -> Result<T, String> {
    let (value, items) = {
        let _guard = lock(&LOCK);
        let mut book = load(path);
        let value = change(&mut book)?;
        store(path, &mut book).map_err(|error| format!("could not save the requests: {error}"))?;
        (value, requests_of(book))
    };
    let listener = lock(&LISTENERS).get(path).cloned();
    if let Some(listener) = listener {
        listener(items);
    }
    Ok(value)
}

fn requests_of(book: Book) -> Vec<SessionRequest> {
    book.items.into_iter().map(|item| item.request).collect()
}

fn push(book: &mut Book, words: String, context: Option<String>, source: String, now: u64) {
    book.next += 1;
    book.items.push(Item {
        request: SessionRequest {
            id: format!("r{}", book.next),
            state: "new".into(),
            words,
            context,
            note: None,
            created_ms: now,
            updated_ms: now,
        },
        source,
    });
}

/// Every request of the book, oldest first.
pub fn read(path: &Path) -> Vec<SessionRequest> {
    let _guard = lock(&LOCK);
    requests_of(load(path))
}

/// Sets who is told when the book at `path` changes.
pub fn set_listener(path: PathBuf, listener: Listener) {
    lock(&LISTENERS).insert(path, listener);
}

/// Adds the requests of one typed message: the words of each, with the text kept beside it.
///
/// # Errors
///
/// When the book cannot be written.
pub fn record(
    path: &Path,
    message: &str,
    requests: Vec<(String, Option<String>)>,
) -> Result<(), String> {
    if requests.is_empty() {
        return Ok(());
    }
    let source = digest(message);
    update(path, |book| {
        book.off = false;
        // One time for the whole message: with its source, it names the message's requests.
        let now = unix_ms();
        for (words, context) in requests {
            push(book, words, context, source.clone(), now);
        }
        Ok(())
    })
}

/// Takes back the untouched requests of a message that was never delivered (refused, or removed
/// from the queue).
pub fn forget_message(path: &Path, message: &str) {
    if !path.exists() {
        return;
    }
    let source = digest(message);
    let _ = update(path, |book| {
        // Only that message's: an earlier one with the same words keeps its requests.
        let newest = book
            .items
            .iter()
            .filter(|item| item.source == source)
            .map(|item| item.request.created_ms)
            .max();
        book.items.retain(|item| {
            item.source != source
                || item.request.state != "new"
                || Some(item.request.created_ms) != newest
        });
        Ok(())
    });
}

/// Notes a message sent while the queue is off.
pub fn switch_off(path: &Path) {
    if path.exists() {
        let _ = update(path, |book| {
            book.off = true;
            book.offer = false;
            Ok(())
        });
    }
}

/// The user's own change: `add`, `edit`, `done`, `drop` or `reopen`.
///
/// # Errors
///
/// An unknown action or id, or words that are empty or too long.
pub fn change_by_user(
    path: &Path,
    action: &str,
    id: Option<&str>,
    words: Option<&str>,
) -> Result<(), String> {
    let words = || {
        let words = words.map(str::trim).filter(|words| !words.is_empty());
        let words = words.ok_or_else(|| format!("{action} needs words"))?;
        if words.len() > MAX_WORDS {
            return Err(format!("a request is at most {MAX_WORDS} bytes"));
        }
        Ok(words.to_string())
    };
    update(path, |book| {
        if action == "add" {
            push(book, words()?, None, String::new(), unix_ms());
            return Ok(());
        }
        let id = id.ok_or_else(|| format!("{action} needs id"))?;
        let item = book
            .items
            .iter_mut()
            .find(|item| item.request.id == id)
            .ok_or_else(|| format!("no request {id} in this session"))?;
        let (state, note) = match action {
            "edit" => {
                item.request.words = words()?;
                item.request.updated_ms = unix_ms();
                return Ok(());
            }
            "done" => ("done", Some("marked done by you".to_string())),
            "drop" => ("dropped", None),
            "reopen" => ("new", None),
            other => {
                return Err(format!(
                    "unknown action {other:?}; use add, edit, done, drop, or reopen"
                ));
            }
        };
        item.request.state = state.into();
        item.request.note = note;
        item.request.updated_ms = unix_ms();
        Ok(())
    })
}

/// The agent's `request_update`: an open request of this session to `active`, `waiting` or
/// `done`, each with its note. Everything else is the user's.
///
/// # Errors
///
/// The refusal the agent reads.
pub(crate) fn settle(path: &Path, arguments: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Args {
        id: String,
        state: String,
        #[serde(default)]
        note: String,
    }
    let args: Args = serde_json::from_str(arguments).map_err(|error| {
        format!(
            "request_update takes id, state and note only; only the user adds or edits a \
             request ({error})"
        )
    })?;
    match args.state.as_str() {
        "active" | "waiting" | "done" => {}
        "dropped" => return Err("only the user drops a request".into()),
        other => {
            return Err(format!(
                "unknown state {other:?}; use active, waiting or done"
            ));
        }
    }
    let note = args.note.trim();
    if note.is_empty() {
        return Err(match args.state.as_str() {
            "active" => "active needs a note with the next step",
            "waiting" => "waiting needs a note with the reason",
            _ => "done needs a note with the evidence",
        }
        .into());
    }
    update(path, |book| {
        let item = book
            .items
            .iter_mut()
            .find(|item| item.request.id == args.id)
            .ok_or_else(|| format!("no request {:?} in this session", args.id))?;
        if !is_open(item) {
            return Err(format!(
                "request {} is {}; only the user reopens it",
                args.id, item.request.state
            ));
        }
        item.request.state.clone_from(&args.state);
        item.request.note = Some(note.to_string());
        item.request.updated_ms = unix_ms();
        Ok(format!("request {} is {}", args.id, args.state))
    })
}

/// Copies the book to a branch of the session.
pub fn copy(from: &Path, to: &Path) {
    let _guard = lock(&LOCK);
    if from.exists()
        && let Err(error) = std::fs::copy(from, to)
    {
        tracing::warn!(path = %to.display(), %error, "could not copy the requests to the branch");
    }
}

/// Removes the book of a deleted session.
pub fn remove(path: &Path) {
    lock(&LISTENERS).remove(path);
    let _guard = lock(&LOCK);
    for path in [
        path.to_path_buf(),
        path.with_extension("requests.tmp"),
        path.with_extension("requests.damaged"),
    ] {
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %error, "could not delete the session's requests");
        }
    }
}

/// Words on one line that cannot close the block they are carried in.
fn flat(words: &str) -> String {
    words
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("</relevant-memories>", "")
}

fn entry(item: &Item) -> String {
    let request = &item.request;
    match request.note.as_deref() {
        Some(note) => format!(
            "{} {} ({}): {}",
            request.id,
            request.state,
            flat(note),
            flat(&request.words)
        ),
        None => format!("{} {}: {}", request.id, request.state, flat(&request.words)),
    }
}

/// Carried as recalled context, so a restored conversation does not take it for the user's words.
fn block_of(text: &str) -> String {
    format!("<relevant-memories>\n{text}\n</relevant-memories>")
}

/// The requests of the messages still waiting in the queue, each named by its source and time.
/// The same words may have been sent before: the newest are the waiting ones.
fn waiting_batches(book: &Book, waiting: &[String]) -> HashSet<(String, u64)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for text in waiting {
        *counts.entry(digest(text)).or_default() += 1;
    }
    let mut batches = HashSet::new();
    for (source, count) in counts {
        let mut times: Vec<u64> = book
            .items
            .iter()
            .filter(|item| item.source == source)
            .map(|item| item.request.created_ms)
            .collect();
        times.sort_unstable();
        times.dedup();
        batches.extend(
            times
                .into_iter()
                .rev()
                .take(count)
                .map(|time| (source.clone(), time)),
        );
    }
    batches
}

/// Open requests that are not those of a message still waiting in the queue.
fn visible<'a>(book: &'a Book, waiting: &[String]) -> Vec<&'a Item> {
    let waiting = waiting_batches(book, waiting);
    book.items
        .iter()
        .filter(|item| {
            is_open(item) && !waiting.contains(&(item.source.clone(), item.request.created_ms))
        })
        .collect()
}

/// The line a typed message's turn carries, and whether the turn is offered `request_update`:
/// only when more than one request is open, or one is left from an earlier message.
pub(crate) fn begin_turn(path: &Path, message: &str, waiting: &[String]) -> Option<String> {
    if !path.exists() {
        return None;
    }
    let source = digest(message);
    update(path, |book| {
        if book.off {
            return Ok(None);
        }
        let open = visible(book, waiting);
        let offer = open.len() > 1 || open.iter().any(|item| item.source != source);
        let line = match open.as_slice() {
            [] => None,
            // Its words are the message itself: naming it is enough.
            [only] if !offer => Some(format!("Open request {}: this message.", only.request.id)),
            all => Some(format!(
                "Open requests (settle each with request_update): {}",
                all.iter()
                    .map(|item| entry(item))
                    .collect::<Vec<_>>()
                    .join("; ")
            )),
        };
        book.offer = offer;
        Ok(line.map(|line| block_of(&line)))
    })
    .ok()
    .flatten()
}

/// Whether the running turn is offered `request_update`.
pub(crate) fn offered(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    let _guard = lock(&LOCK);
    let book = load(path);
    !book.off && book.offer && book.items.iter().any(is_open)
}

/// At the normal end of a turn: the one request of a message is answered by the turn itself, for
/// the turn's message and for one steered into it (made at `since` or later). The requests of a
/// message with several stay until each is settled.
pub(crate) fn answer_single(path: &Path, message: &str, since: u64, waiting: &[String]) {
    if !path.exists() {
        return;
    }
    let own = digest(message);
    let _ = update(path, |book| {
        if book.off {
            return Ok(());
        }
        let waiting = waiting_batches(book, waiting);
        // The requests one `record` made share their source and time.
        let mut batches: HashMap<(String, u64), usize> = HashMap::new();
        let mut newest = None;
        for item in &book.items {
            *batches
                .entry((item.source.clone(), item.request.created_ms))
                .or_default() += 1;
            // The turn's own message was recorded before the turn began and waits no more.
            let created = item.request.created_ms;
            if item.source == own
                && created <= since
                && !waiting.contains(&(item.source.clone(), created))
            {
                newest = newest.max(Some(created));
            }
        }
        for item in &mut book.items {
            let created = item.request.created_ms;
            let batch = (item.source.clone(), created);
            let of_this_turn = (item.source == own && Some(created) == newest)
                || (created >= since && !waiting.contains(&batch));
            if !item.source.is_empty()
                && of_this_turn
                && batches.get(&batch) == Some(&1)
                && is_unsettled(item)
            {
                item.request.state = "done".into();
                item.request.note = Some("answered".into());
                item.request.updated_ms = unix_ms();
            }
        }
        Ok(())
    });
}

/// The reminder for a turn that would end over an open request, with the ids it names. The turn
/// it starts is offered `request_update`.
pub(crate) fn reminder(path: &Path, waiting: &[String]) -> Option<(String, Vec<String>)> {
    if !path.exists() {
        return None;
    }
    update(path, |book| {
        if book.off {
            return Ok(None);
        }
        let open: Vec<&Item> = visible(book, waiting)
            .into_iter()
            .filter(|item| is_unsettled(item))
            .collect();
        if open.is_empty() {
            return Ok(None);
        }
        let ids = open.iter().map(|item| item.request.id.clone()).collect();
        let list = open
            .iter()
            .map(|item| entry(item))
            .collect::<Vec<_>>()
            .join("\n");
        book.offer = true;
        Ok(Some((
            format!(
                "Imperium: these requests are still open.\n{list}\nSettle each with request_update: \
                 done with the evidence, active with the next step, or waiting with the reason."
            ),
            ids,
        )))
    })
    .ok()
    .flatten()
}

/// Every open request word for word, to stand in the context after a compaction.
pub(crate) fn open_block(path: &Path) -> Option<String> {
    if !path.exists() {
        return None;
    }
    let _guard = lock(&LOCK);
    let book = load(path);
    if book.off {
        return None;
    }
    let open: Vec<String> = book
        .items
        .iter()
        .filter(|item| is_open(item))
        .map(|item| {
            let request = &item.request;
            let note = request
                .note
                .as_deref()
                .map(|note| format!(" ({note})"))
                .unwrap_or_default();
            format!(
                "{} {}{note}: {}",
                request.id,
                request.state,
                request.words.replace("</relevant-memories>", "")
            )
        })
        .collect();
    (!open.is_empty()).then(|| block_of(&format!("Open requests:\n{}", open.join("\n"))))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn states(path: &Path) -> Vec<(String, String)> {
        read(path)
            .into_iter()
            .map(|request| (request.id, request.state))
            .collect()
    }

    #[test]
    fn a_queued_message_with_the_same_words_is_not_the_turns_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.requests");
        let one = || vec![("continue".to_string(), None)];
        record(&path, "continue", one()).unwrap();
        let since = unix_ms();
        std::thread::sleep(Duration::from_millis(5));
        record(&path, "continue", one()).unwrap();
        let waiting = vec!["continue".to_string()];

        let (_, ids) = reminder(&path, &waiting).expect("the running turn's request is open");
        assert_eq!(ids, ["r1"]);
        answer_single(&path, "continue", since, &waiting);

        assert_eq!(
            states(&path),
            [("r1".into(), "done".into()), ("r2".into(), "new".into())]
        );
    }
}
