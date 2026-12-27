//! The structured hit list of a search: the paths or URLs `grep`, `glob`, `list_dir` and
//! `web_search` listed, carried beside the result text so that nothing has to parse it. Nothing
//! is kept unless the caller collects, and remote workspaces record none.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

type Sink = Arc<Mutex<Vec<String>>>;

tokio::task_local! {
    static SINK: Sink;
}

/// Runs `future` and returns what it recorded beside its output.
pub async fn collect<F: Future>(future: F) -> (F::Output, Vec<String>) {
    let sink = Sink::default();
    let output = SINK.scope(sink.clone(), future).await;
    let hits = std::mem::take(&mut *sink.lock().unwrap_or_else(PoisonError::into_inner));
    (output, hits)
}

/// Records paths or URLs for the collecting caller, if there is one.
pub fn record(hits: impl IntoIterator<Item = String>) {
    let _ = SINK.try_with(|sink| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(hits);
    });
}

/// The sink of this task, to hand to a blocking thread.
pub(crate) fn current() -> Option<Sink> {
    SINK.try_with(Clone::clone).ok()
}

/// Runs `work` on this thread with `sink` collecting.
pub(crate) fn within<T>(sink: Option<Sink>, work: impl FnOnce() -> T) -> T {
    match sink {
        Some(sink) => SINK.sync_scope(sink, work),
        None => work(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_collecting_caller_keeps_hits() {
        record(["lost".to_string()]);
        let (_, hits) = collect(async {
            record(["a".to_string()]);
            let sink = current();
            within(sink, || record(["b".to_string()]));
        })
        .await;
        assert_eq!(hits, ["a", "b"]);
    }
}
