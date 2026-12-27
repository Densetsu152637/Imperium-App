//! Attaching this computer's files in a window connected to a server.
//!
//! The webview never names a path. A file can be read for upload only if the user picked it in
//! the native dialog opened here, or dropped it on the window (recorded from the window's own
//! event, not from anything the page says). The page gets an id, a name and a size; the file's
//! bytes go from here over the window's server connection, with its name only.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager as _, Runtime, State, WebviewWindow, ipc::Channel};
use tauri_plugin_dialog::DialogExt as _;

use crate::remote_servers::RemoteServers;

const CHUNK: usize = 512 * 1024;
const NOT_CHOSEN: &str = "Choose or drop the file again.";
const CANCELLED: &str = "The upload was cancelled.";

/// A file the user chose, as the page hears of it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Offer {
    id: String,
    name: String,
    size: u64,
}

#[derive(Debug, Clone)]
struct Chosen {
    path: PathBuf,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct Window {
    files: HashMap<String, Chosen>,
    dropped: Vec<Offer>,
}

#[derive(Default)]
pub(crate) struct Uploads {
    windows: Mutex<HashMap<String, Window>>,
    next: AtomicU64,
}

impl Uploads {
    fn windows(&self) -> std::sync::MutexGuard<'_, HashMap<String, Window>> {
        self.windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records files the user chose. Directories and anything but a regular file are left out.
    fn offer(&self, window: &str, paths: &[PathBuf]) -> Vec<Offer> {
        let mut windows = self.windows();
        let files = &mut windows.entry(window.to_string()).or_default().files;
        paths
            .iter()
            .filter_map(|path| {
                let size = regular_size(path)?;
                let name = path.file_name()?.to_string_lossy().into_owned();
                let id = format!("f{}", self.next.fetch_add(1, Ordering::Relaxed));
                files.insert(
                    id.clone(),
                    Chosen {
                        path: path.clone(),
                        cancelled: Arc::default(),
                    },
                );
                Some(Offer { id, name, size })
            })
            .collect()
    }

    fn chosen(&self, window: &str, id: &str) -> Option<Chosen> {
        self.windows().get(window)?.files.get(id).cloned()
    }

    fn forget(&self, window: &str, id: &str) {
        if let Some(file) = self
            .windows()
            .get_mut(window)
            .and_then(|window| window.files.remove(id))
        {
            file.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

/// The size of a regular file; a link, a directory, a device or a pipe has none.
fn regular_size(path: &Path) -> Option<u64> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    metadata.is_file().then_some(metadata.len())
}

/// Records a drop on a window attached to a server, for the page to take.
pub(crate) fn dropped<R: Runtime>(app: &AppHandle<R>, window: &str, paths: &[PathBuf]) {
    let attached = app
        .try_state::<RemoteServers>()
        .is_some_and(|servers| servers.attached(window));
    if let Some(uploads) = app.try_state::<Uploads>()
        && attached
    {
        let offers = uploads.offer(window, paths);
        if let Some(window) = uploads.windows().get_mut(window) {
            window.dropped = offers;
        }
    }
}

pub(crate) fn window_closed<R: Runtime>(app: &AppHandle<R>, window: &str) {
    if let Some(uploads) = app.try_state::<Uploads>() {
        uploads.windows().remove(window);
    }
}

#[tauri::command]
pub(crate) async fn upload_choose<R: Runtime>(
    window: WebviewWindow<R>,
    uploads: State<'_, Uploads>,
) -> Result<Vec<Offer>, String> {
    let picked = window
        .dialog()
        .file()
        .set_title("Attach files")
        .set_parent(&window)
        .blocking_pick_files()
        .unwrap_or_default();
    let paths: Vec<PathBuf> = picked
        .into_iter()
        .filter_map(|file| file.into_path().ok())
        .collect();
    Ok(uploads.offer(window.label(), &paths))
}

#[tauri::command]
pub(crate) fn upload_dropped<R: Runtime>(
    window: WebviewWindow<R>,
    uploads: State<'_, Uploads>,
) -> Vec<Offer> {
    uploads
        .windows()
        .get_mut(window.label())
        .map(|window| std::mem::take(&mut window.dropped))
        .unwrap_or_default()
}

#[tauri::command]
pub(crate) fn upload_cancel<R: Runtime>(
    window: WebviewWindow<R>,
    uploads: State<'_, Uploads>,
    id: String,
) {
    uploads.forget(window.label(), &id);
}

#[tauri::command]
pub(crate) async fn upload_send<R: Runtime>(
    window: WebviewWindow<R>,
    uploads: State<'_, Uploads>,
    servers: State<'_, RemoteServers>,
    session_id: String,
    id: String,
    progress: Channel<u64>,
) -> Result<Value, String> {
    let label = window.label();
    let file = uploads.chosen(label, &id).ok_or(NOT_CHOSEN)?;
    let result = send(
        &file,
        &session_id,
        |percent| {
            let _ = progress.send(percent);
        },
        |method, params| {
            let servers = servers.inner().clone();
            let label = label.to_string();
            async move {
                servers
                    .window_call(&label, method, params)
                    .await
                    .map_err(|error| error.message)
            }
        },
    )
    .await;
    uploads.forget(label, &id);
    result
}

/// Sends one chosen file: the limit is asked and checked before a byte is read.
async fn send<F: Future<Output = Result<Value, String>>>(
    file: &Chosen,
    session_id: &str,
    mut progress: impl FnMut(u64),
    mut call: impl FnMut(&'static str, Value) -> F,
) -> Result<Value, String> {
    let size = regular_size(&file.path).ok_or(NOT_CHOSEN)?;
    let name = file
        .path
        .file_name()
        .ok_or(NOT_CHOSEN)?
        .to_string_lossy()
        .into_owned();
    let limit = call("session.upload_limit", json!({})).await?["max_bytes"]
        .as_u64()
        .ok_or("The server did not say how large a file may be.")?;
    if size > limit {
        return Err(format!(
            "{name} is {size} bytes; attachments may be at most {limit} bytes (sessions.attachment_max_mib)"
        ));
    }
    let started = call(
        "session.upload_start",
        json!({"session_id": session_id, "name": name, "size": size}),
    )
    .await?;
    let upload_id = started["upload_id"]
        .as_str()
        .ok_or("The server did not start the upload.")?
        .to_string();
    let sent = chunks(file, &upload_id, size, &mut progress, &mut call).await;
    if sent.is_err() {
        // Best effort: a lost connection removes the part file on the server anyway.
        let _ = call("session.upload_cancel", json!({"upload_id": upload_id})).await;
    }
    sent
}

async fn chunks<F: Future<Output = Result<Value, String>>>(
    file: &Chosen,
    upload_id: &str,
    size: u64,
    progress: &mut impl FnMut(u64),
    call: &mut impl FnMut(&'static str, Value) -> F,
) -> Result<Value, String> {
    // The system's error text may name the path, so it is not passed on.
    let unreadable = |_: std::io::Error| "The file could not be read.".to_string();
    let mut reader = std::fs::File::open(&file.path).map_err(unreadable)?;
    let mut buffer = vec![0; CHUNK];
    let mut offset = 0u64;
    while offset < size {
        if file.cancelled.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_string());
        }
        let wanted = usize::try_from(size - offset).map_or(CHUNK, |left| left.min(CHUNK));
        reader
            .read_exact(&mut buffer[..wanted])
            .map_err(unreadable)?;
        call(
            "session.upload_chunk",
            json!({"upload_id": upload_id, "offset": offset, "data": base64(&buffer[..wanted])}),
        )
        .await?;
        offset += wanted as u64;
        progress(offset * 100 / size);
    }
    if file.cancelled.load(Ordering::Relaxed) {
        return Err(CANCELLED.to_string());
    }
    call("session.upload_finish", json!({"upload_id": upload_id})).await
}

/// Standard padded base64.
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let mut word = [0u8; 3];
        word[..group.len()].copy_from_slice(group);
        let bits = u32::from_be_bytes([0, word[0], word[1], word[2]]);
        for index in 0..4 {
            if index <= group.len() {
                out.push(char::from(TABLE[(bits >> (18 - 6 * index) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("imperium-upload-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn only_a_file_the_user_chose_in_this_window_can_be_read() {
        let folder = folder("chosen");
        let path = folder.join("a.txt");
        std::fs::write(&path, "abc").unwrap();
        let uploads = Uploads::default();
        let offers = uploads.offer("main", &[folder.clone(), path, folder.join("none")]);
        assert_eq!(offers.len(), 1, "directories and missing files are refused");
        assert_eq!(offers[0].name, "a.txt");
        assert!(uploads.chosen("main", &offers[0].id).is_some());
        assert!(uploads.chosen("panel-1", &offers[0].id).is_none());
        assert!(uploads.chosen("main", "a.txt").is_none());
        uploads.forget("main", &offers[0].id);
        assert!(uploads.chosen("main", &offers[0].id).is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }

    fn answer(max: u64) -> std::future::Ready<Result<Value, String>> {
        std::future::ready(Ok(json!({"max_bytes": max, "upload_id": "u"})))
    }

    #[tokio::test]
    async fn the_server_gets_chunks_and_the_name_never_the_path() {
        let folder = folder("send");
        let path = folder.join("b.bin");
        std::fs::write(&path, vec![7u8; CHUNK + 1]).unwrap();
        let file = Chosen {
            path,
            cancelled: Arc::default(),
        };
        let mut calls = Vec::new();
        let mut percents = Vec::new();
        send(
            &file,
            "s",
            |percent| percents.push(percent),
            |method, params| {
                calls.push((method.to_string(), params.to_string()));
                answer(1 << 30)
            },
        )
        .await
        .unwrap();
        let methods: Vec<&str> = calls.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(
            methods,
            [
                "session.upload_limit",
                "session.upload_start",
                "session.upload_chunk",
                "session.upload_chunk",
                "session.upload_finish"
            ]
        );
        let folder_name = folder.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            calls
                .iter()
                .all(|(_, params)| !params.contains(&folder_name))
        );
        assert_eq!(percents.last(), Some(&100));

        // Over the limit: nothing is started. Cancelled: the server is told.
        let mut calls = Vec::new();
        let refused = send(
            &file,
            "s",
            |_| {},
            |method, _| {
                calls.push(method.to_string());
                answer(1)
            },
        )
        .await;
        assert!(refused.is_err());
        assert_eq!(calls, ["session.upload_limit"]);
        file.cancelled.store(true, Ordering::Relaxed);
        let mut calls = Vec::new();
        let cancelled = send(
            &file,
            "s",
            |_| {},
            |method, _| {
                calls.push(method.to_string());
                answer(1 << 30)
            },
        )
        .await;
        assert_eq!(cancelled.unwrap_err(), CANCELLED);
        assert_eq!(calls.last().unwrap(), "session.upload_cancel");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn base64_is_the_standard_padded_alphabet() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
    }
}
