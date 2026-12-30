//! Observe completed edits in the dynamic scope of a model tool call only.
use std::path::Path;

/// A local write under its file lock. Only an incremental edit can carry forward older work.
pub enum Change<'a> {
    /// An edit of these previous contents.
    Edit(&'a str),
    /// The entire file was written.
    Replace,
}

type Observer = Box<dyn Fn(&Path, Change<'_>, &str) + Send + Sync>;

tokio::task_local! {
    static OBSERVER: Observer;
}

/// Observe the local edits made by this call. Cancellation drops the observer with the future.
pub async fn observe<T>(observer: Observer, call: impl Future<Output = T>) -> T {
    OBSERVER.scope(observer, call).await
}

pub(crate) fn written(path: &Path, change: Change<'_>, text: &str) {
    let _ = OBSERVER.try_with(|report| report(path, change, text));
}
