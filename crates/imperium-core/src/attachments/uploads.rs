//! `session.upload_*`: a file sent to the daemon in chunks, for a client that is not on this
//! machine. The bytes wait in `.upload-<id>.part` under the session's attachments folder and
//! become an ordinary attachment on `upload_finish`, typed from their content like any other.
//! The part file goes with the upload: on cancel, on any refused chunk, when the connection
//! ends, and (left by a daemon that stopped) at the next start. The gate is `session.attach`'s
//! for `data`: any caller of the connection, a paired phone only if its scopes name the method.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use base64::Engine;
use imperium_media::attachments::{self, AttachmentError, Source, Staging};
use imperium_protocol::jsonrpc::ErrorObject;
use imperium_protocol::methods::{Method, SessionAttachResult};
use serde::{Deserialize, Serialize};

use super::{invalid, max_bytes, next_id, staged_result, store_dir};
use crate::state::DaemonState;
use imperium_engine::Session;

/// Uploads one connection may have open.
pub(crate) const MAX_OPEN: usize = 8;
/// The largest decoded chunk accepted; clients send about 512 KiB.
pub(crate) const MAX_CHUNK: usize = 768 * 1024;
const PREFIX: &str = ".upload-";
const SUFFIX: &str = ".part";

macro_rules! method {
    ($method:ident, $name:literal, $params:ty, $result:ty) => {
        pub(crate) struct $method;
        impl Method for $method {
            const NAME: &'static str = $name;
            type Params = $params;
            type Result = $result;
        }
    };
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Empty {}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct LimitResult {
    pub max_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StartParams {
    pub session_id: String,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StartResult {
    pub upload_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ChunkParams {
    pub upload_id: String,
    pub offset: u64,
    pub data: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ChunkResult {
    pub received: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct UploadParams {
    pub upload_id: String,
}

method!(UploadLimit, "session.upload_limit", Empty, LimitResult);
method!(
    UploadStart,
    "session.upload_start",
    StartParams,
    StartResult
);
method!(
    UploadChunk,
    "session.upload_chunk",
    ChunkParams,
    ChunkResult
);
method!(
    UploadFinish,
    "session.upload_finish",
    UploadParams,
    SessionAttachResult
);
method!(UploadCancel, "session.upload_cancel", UploadParams, Empty);

/// One open upload. Dropping it removes its part file, so no way of ending one leaves it.
#[derive(Debug)]
pub(crate) struct Upload {
    pub session_id: String,
    name: String,
    size: u64,
    written: u64,
    part: PathBuf,
}

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

/// The uploads a connection has open.
#[derive(Debug, Default)]
pub(crate) struct Uploads(HashMap<String, Upload>);

fn refuse(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(imperium_protocol::jsonrpc::codes::INVALID_PARAMS, message)
}

fn io(name: &str, error: std::io::Error) -> ErrorObject {
    invalid(AttachmentError::Io(name.to_string(), error))
}

impl Uploads {
    pub(crate) fn start(
        &mut self,
        state: &DaemonState,
        session_id: &str,
        params: &StartParams,
    ) -> Result<StartResult, ErrorObject> {
        self.open(
            &store_dir(state.data_dir(), session_id),
            session_id,
            &params.name,
            params.size,
            max_bytes(state),
        )
    }

    fn open(
        &mut self,
        store: &Path,
        session_id: &str,
        name: &str,
        size: u64,
        limit: u64,
    ) -> Result<StartResult, ErrorObject> {
        // A name only, whatever the client sent.
        let name = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
        if name.is_empty() {
            return Err(refuse("the upload needs a file name"));
        }
        if size == 0 {
            return Err(invalid(AttachmentError::Empty(name.to_string())));
        }
        check_limit(name, size, limit)?;
        if self.0.len() >= MAX_OPEN {
            return Err(refuse(format!(
                "at most {MAX_OPEN} uploads may be open at once"
            )));
        }
        std::fs::create_dir_all(store).map_err(|error| io(name, error))?;
        let upload_id = next_id();
        let part = store.join(format!("{PREFIX}{upload_id}{SUFFIX}"));
        std::fs::File::create_new(&part).map_err(|error| io(name, error))?;
        self.0.insert(
            upload_id.clone(),
            Upload {
                session_id: session_id.to_string(),
                name: name.to_string(),
                size,
                written: 0,
                part,
            },
        );
        Ok(StartResult { upload_id })
    }

    /// The session an open upload belongs to.
    pub(crate) fn session_of(&self, upload_id: &str) -> Result<String, ErrorObject> {
        self.0
            .get(upload_id)
            .map(|upload| upload.session_id.clone())
            .ok_or_else(|| refuse("no such upload"))
    }

    /// Appends the next chunk. A refused chunk ends the upload.
    pub(crate) fn chunk(
        &mut self,
        params: &ChunkParams,
        limit: u64,
    ) -> Result<ChunkResult, ErrorObject> {
        let mut upload = self
            .0
            .remove(&params.upload_id)
            .ok_or_else(|| refuse("no such upload"))?;
        check_limit(&upload.name, upload.size, limit)?;
        if params.offset != upload.written {
            return Err(refuse("the chunk's offset does not follow the last one"));
        }
        if params.data.len() > MAX_CHUNK.div_ceil(3) * 4 {
            return Err(refuse("the chunk is too large"));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&params.data)
            .map_err(|_| invalid(AttachmentError::BadData))?;
        let received = upload.written + bytes.len() as u64;
        if bytes.is_empty() || received > upload.size {
            return Err(refuse("the chunk does not fit the upload's size"));
        }
        std::fs::OpenOptions::new()
            .append(true)
            .open(&upload.part)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|error| io(&upload.name, error))?;
        upload.written = received;
        self.0.insert(params.upload_id.clone(), upload);
        Ok(ChunkResult { received })
    }

    /// Takes a complete upload out; an incomplete one is ended.
    pub(crate) fn take(&mut self, upload_id: &str) -> Result<Upload, ErrorObject> {
        let upload = self
            .0
            .remove(upload_id)
            .ok_or_else(|| refuse("no such upload"))?;
        if upload.written != upload.size {
            return Err(refuse("the upload is incomplete"));
        }
        Ok(upload)
    }

    pub(crate) fn cancel(&mut self, upload_id: &str) {
        self.0.remove(upload_id);
    }
}

fn check_limit(name: &str, size: u64, limit: u64) -> Result<(), ErrorObject> {
    if size > limit {
        return Err(invalid(AttachmentError::TooLarge {
            name: name.to_string(),
            size,
            limit,
        }));
    }
    Ok(())
}

/// Stages a finished upload: always a copy in the attachments folder, never the part file.
fn stage_part(
    store: &Path,
    upload: &Upload,
    limit: u64,
) -> Result<imperium_protocol::session::Attachment, AttachmentError> {
    let readable = |_: &Path| false;
    let staging = Staging {
        store,
        readable: &readable,
        max_bytes: limit,
    };
    attachments::stage(
        &staging,
        &next_id(),
        &upload.name,
        Source::Path(upload.part.clone()),
    )
}

pub(crate) fn finish(
    state: &DaemonState,
    session: &Session,
    upload: Upload,
) -> Result<SessionAttachResult, ErrorObject> {
    let store = store_dir(state.data_dir(), session.id());
    let attachment = stage_part(&store, &upload, max_bytes(state)).map_err(invalid)?;
    Ok(staged_result(state, session, attachment))
}

pub(crate) fn limit(state: &DaemonState) -> LimitResult {
    LimitResult {
        max_bytes: max_bytes(state),
    }
}

/// Removes the part files a daemon that stopped left behind.
fn sweep(attachments_dir: &Path) {
    let Ok(sessions) = std::fs::read_dir(attachments_dir) else {
        return;
    };
    for session in sessions.flatten() {
        // `file_type` does not follow links, so nothing outside the folder is reached.
        if !session.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(session.path()) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(PREFIX) && name.ends_with(SUFFIX) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

impl DaemonState {
    /// At daemon start: no upload survives a restart.
    pub fn sweep_partial_uploads(&self) {
        sweep(&self.data_dir().join("attachments"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn parts(store: &Path) -> usize {
        std::fs::read_dir(store)
            .map(|files| {
                files
                    .flatten()
                    .filter(|file| file.file_name().to_string_lossy().starts_with(PREFIX))
                    .count()
            })
            .unwrap_or(0)
    }

    fn chunk(uploads: &mut Uploads, id: &str, offset: u64, data: &[u8], limit: u64) -> bool {
        let params = ChunkParams {
            upload_id: id.to_string(),
            offset,
            data: base64(data),
        };
        uploads.chunk(&params, limit).is_ok()
    }

    #[test]
    fn chunks_become_an_attachment_typed_from_its_content() {
        let dir = tempfile::tempdir().unwrap();
        let mut uploads = Uploads::default();
        let id = uploads
            .open(dir.path(), "s", "../../elsewhere/shot.txt", 10, 100)
            .unwrap()
            .upload_id;
        assert!(chunk(&mut uploads, &id, 0, b"\x89PNG\r\n", 100));
        assert!(chunk(&mut uploads, &id, 6, b"\x1a\nab", 100));
        let upload = uploads.take(&id).unwrap();
        let staged = stage_part(dir.path(), &upload, 100).unwrap();
        drop(upload);
        assert_eq!(staged.name, "shot.txt");
        assert_eq!(staged.mime, "image/png");
        assert!(staged.copied);
        assert_eq!(parts(dir.path()), 0);
    }

    #[test]
    fn the_size_limit_is_checked_at_the_start_and_on_every_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let mut uploads = Uploads::default();
        assert!(uploads.open(dir.path(), "s", "f", 11, 10).is_err());
        let id = uploads.open(dir.path(), "s", "f", 4, 10).unwrap().upload_id;
        assert!(chunk(&mut uploads, &id, 0, b"ab", 10));
        // The limit was lowered meanwhile.
        assert!(!chunk(&mut uploads, &id, 2, b"cd", 3));
        assert_eq!(parts(dir.path()), 0);
    }

    #[test]
    fn a_bad_chunk_a_cancel_and_the_connection_ending_leave_no_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut uploads = Uploads::default();
        let id = uploads.open(dir.path(), "s", "f", 2, 10).unwrap().upload_id;
        assert!(!chunk(&mut uploads, &id, 1, b"a", 10));
        let id = uploads.open(dir.path(), "s", "f", 2, 10).unwrap().upload_id;
        assert!(!chunk(&mut uploads, &id, 0, b"abc", 10));
        let id = uploads.open(dir.path(), "s", "f", 2, 10).unwrap().upload_id;
        uploads.cancel(&id);
        let id = uploads.open(dir.path(), "s", "f", 2, 10).unwrap().upload_id;
        assert!(chunk(&mut uploads, &id, 0, b"a", 10));
        assert!(uploads.take(&id).is_err());
        uploads.open(dir.path(), "s", "f", 2, 10).unwrap();
        assert_eq!(parts(dir.path()), 1);
        drop(uploads);
        assert_eq!(parts(dir.path()), 0);
    }

    #[test]
    fn at_most_eight_uploads_are_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut uploads = Uploads::default();
        for _ in 0..MAX_OPEN {
            uploads.open(dir.path(), "s", "f", 1, 10).unwrap();
        }
        assert!(uploads.open(dir.path(), "s", "f", 1, 10).is_err());
    }

    #[test]
    fn a_start_removes_the_parts_left_behind_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("s");
        std::fs::create_dir(&session).unwrap();
        std::fs::write(session.join(".upload-a1.part"), "x").unwrap();
        std::fs::write(session.join("a2-kept.txt"), "x").unwrap();
        sweep(dir.path());
        assert!(!session.join(".upload-a1.part").exists());
        assert!(session.join("a2-kept.txt").exists());
    }
}
