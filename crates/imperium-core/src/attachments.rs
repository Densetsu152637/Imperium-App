//! `session.attach`, the attachments `session.send` carries, and `voice.transcribe`.
//!
//! Each session has an attachments folder, `<data>/attachments/<session id>/`, granted to its
//! tools read-only (local workspaces). A file inside the session's folders or path grants is
//! referenced where it is; a pasted, uploaded, or outside file is copied into the folder.

pub(crate) mod uploads;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use imperium_config::VoiceTranscription;
use imperium_engine::Session;
use imperium_media::attachments::{self, AttachmentError, Source, Staging};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::VoiceKind;
use imperium_protocol::methods::{
    SessionAttachParams, SessionAttachResult, SessionFile, SessionFilesParams, SessionFilesResult,
    VoiceTranscribeParams, VoiceTranscribeResult,
};
use imperium_protocol::session::{Attachment, AttachmentKind};

use crate::state::DaemonState;

/// The longest push-to-talk recording accepted, in bytes (about 25 minutes of Opus speech).
const MAX_RECORDING_BYTES: usize = 25 * 1024 * 1024;

/// A session's attachments folder.
pub(crate) fn store_dir(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join("attachments").join(session_id)
}

/// A fresh attachment id, unique in the daemon's lifetime and across restarts.
fn next_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = imperium_api::time::unix_ms();
    format!("a{millis:x}{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// The largest attachment `sessions.attachment_max_mib` allows, in bytes.
fn max_bytes(state: &DaemonState) -> u64 {
    u64::from(state.settings().sessions.attachment_max_mib.max(1)) * 1024 * 1024
}

/// Whether the session's tools may read `path` (canonical) where it is: inside its folders or
/// path grants on this machine. A remote runtime's folders are not on this machine.
fn readable(session: &Session) -> impl Fn(&Path) -> bool + '_ {
    let workspace = session.workspace();
    move |path: &Path| {
        workspace.runtime().is_none() && workspace.resolve(&path.to_string_lossy()).is_ok()
    }
}

fn session_vision(state: &DaemonState, session: &Session) -> bool {
    session
        .model()
        .is_some_and(|model| state.model_has_vision(&model))
}

/// What `session.attach` says about describing: `Some(true)` for an image the session's model
/// cannot see when another model would describe it, else `None` (left off the wire). Only images
/// are flagged: a PDF's pages are described only when it has no text layer and its pages are
/// embedded JPEGs, which is known only by reading it, so the chip does not claim it.
/// `describer` is asked last, and only when it matters.
fn describe_flag(
    kind: AttachmentKind,
    vision: bool,
    describer: impl FnOnce() -> bool,
) -> Option<bool> {
    (!vision && kind == AttachmentKind::Image && describer()).then_some(true)
}

fn invalid(error: AttachmentError) -> ErrorObject {
    let code = match error {
        AttachmentError::Refused(_) => codes::FORBIDDEN,
        _ => codes::INVALID_PARAMS,
    };
    ErrorObject::new(code, error.to_string())
}

/// `session.attach`.
pub(crate) async fn attach(
    state: &DaemonState,
    session: &Session,
    params: SessionAttachParams,
) -> Result<SessionAttachResult, ErrorObject> {
    let max = max_bytes(state);
    let source = match (&params.path, &params.data) {
        (Some(_), None) | (None, Some(_)) => {
            if params.mention == Some(true) {
                mention_source(session, &params, max).await?
            } else if let Some(path) = &params.path {
                Source::Path(PathBuf::from(path))
            } else {
                Source::Base64(params.data.clone().unwrap_or_default())
            }
        }
        _ => return Err(invalid(AttachmentError::NoSource)),
    };
    let store = store_dir(state.data_dir(), session.id());
    let readable = readable(session);
    let staging = Staging {
        store: &store,
        readable: &readable,
        max_bytes: max,
    };
    // A mention read in a remote runtime is named after its file.
    let name = match (&params.path, params.name.trim().is_empty()) {
        (Some(path), true) if params.mention == Some(true) => path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_string(),
        _ => params.name.clone(),
    };
    let attachment = attachments::stage(&staging, &next_id(), &name, source).map_err(invalid)?;
    Ok(staged_result(state, session, attachment))
}

/// What a client is told about a newly staged file.
fn staged_result(
    state: &DaemonState,
    session: &Session,
    attachment: Attachment,
) -> SessionAttachResult {
    let image_data = attachments::image_data(&attachment);
    let vision = session_vision(state, session);
    // The session's own snapshot decides, as it does when the message is sent.
    let describe = describe_flag(attachment.kind, vision, || session.describer_available());
    SessionAttachResult {
        vision,
        attachment,
        image_data,
        describe,
    }
}

/// Where an `@` mention's file comes from. A mention is held to what the file tools allow: the
/// path must be inside the session's folders or path grants and no permission rule may ask
/// about or deny reading it. In a local workspace the file is then referenced where it is; one
/// in a remote runtime is read there and copied into the attachments folder.
async fn mention_source(
    session: &Session,
    params: &SessionAttachParams,
    max_bytes: u64,
) -> Result<Source, ErrorObject> {
    let Some(path) = &params.path else {
        return Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            "a mention names a path",
        ));
    };
    let workspace = session.workspace();
    let resolved = workspace
        .resolve(path)
        .map_err(|error| ErrorObject::new(codes::INVALID_PARAMS, error.to_string()))?;
    if imperium_tools::mention_withheld(workspace, path) {
        return Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            format!(
                "{path}: a permission rule asks about or denies reading it; ask the agent to read it so the rule applies"
            ),
        ));
    }
    if workspace.runtime().is_none() {
        return Ok(Source::Path(resolved));
    }
    let bytes = imperium_tools::read_remote_file(workspace, path, max_bytes)
        .await
        .map_err(|error| ErrorObject::new(codes::INVALID_PARAMS, error.to_string()))?;
    Ok(Source::Base64(
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

/// `session.files`: the session's files and directories that fuzzily match the query, for the
/// `@` picker. The search honours `.gitignore` and the permission rules.
pub(crate) async fn files(
    session: &Session,
    params: SessionFilesParams,
) -> Result<SessionFilesResult, ErrorObject> {
    let limit = params.limit.map_or(50, |limit| limit as usize);
    let found = imperium_tools::find_files(session.workspace(), &params.query, limit)
        .await
        .map_err(|error| ErrorObject::new(codes::INVALID_PARAMS, error.to_string()))?;
    Ok(SessionFilesResult {
        files: found
            .matches
            .into_iter()
            .map(|entry| SessionFile {
                path: entry.path,
                folder: entry.folder,
                relative: entry.relative,
                directory: entry.directory,
            })
            .collect(),
        truncated: found.truncated,
    })
}

/// The attachments of a `session.send`, checked again and marked with whether the session's
/// model sees images.
pub(crate) fn verify(
    state: &DaemonState,
    session: &Session,
    sent: &[Attachment],
) -> Result<Vec<Attachment>, ErrorObject> {
    if sent.is_empty() {
        return Ok(Vec::new());
    }
    let store = store_dir(state.data_dir(), session.id());
    let readable = readable(session);
    let staging = Staging {
        store: &store,
        readable: &readable,
        max_bytes: max_bytes(state),
    };
    attachments::verify_all(&staging, sent, session_vision(state, session)).map_err(invalid)
}

/// `voice.transcribe`: through `[media.transcription]`, or, with `[voice] transcription =
/// "local"`, the whisper.cpp server the daemon supervises ([`crate::voice`]).
pub(crate) async fn transcribe(
    state: Arc<DaemonState>,
    params: VoiceTranscribeParams,
) -> Result<VoiceTranscribeResult, ErrorObject> {
    let settings = state.settings();
    let local = settings.voice.transcription == VoiceTranscription::Local;
    // A provisional pass is served on this machine only, and only when the user turned it on.
    let partial = params.partial;
    if partial.is_some() && !crate::voice::partials_on(&settings.voice) {
        return Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            "live transcripts are off: they need voice.partials = \"on\" and local transcription",
        ));
    }
    let language = crate::voice::dictation_language(&settings.voice.language).map(str::to_string);
    if local {
        crate::voice::check_language(&settings.voice.local, language.as_deref())?;
    }
    let media = if local {
        None
    } else {
        Some(
            state
                .media_backends()
                .filter(|media| media.transcription.is_some())
                .ok_or_else(|| {
                    ErrorObject::new(
                        codes::INVALID_PARAMS,
                        "speech-to-text is not set up: add [media.transcription] (an \
                         OpenAI-compatible /audio/transcriptions endpoint) to the \
                         configuration, or set voice.transcription = \"local\"",
                    )
                })?,
        )
    };
    if params.audio.len() / 4 * 3 > MAX_RECORDING_BYTES {
        return Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            "the recording is too long",
        ));
    }
    let audio = base64::engine::general_purpose::STANDARD
        .decode(params.audio.trim())
        .map_err(|_| {
            ErrorObject::new(codes::INVALID_PARAMS, "the recording is not valid base64")
        })?;
    if audio.is_empty() {
        return Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            "the recording is empty",
        ));
    }
    let name = imperium_media::recording_name(&params.mime);
    let text = match media {
        Some(media) => {
            // The gate sees the endpoint as it is configured now, and hands out the only client
            // the audio may be sent with.
            let endpoint = state
                .settings()
                .media
                .transcription
                .as_ref()
                .map(|t| t.endpoint.clone());
            let (Some(endpoint), Some(service)) = (endpoint, media.transcription.as_ref()) else {
                return Err(ErrorObject::new(
                    codes::INVALID_PARAMS,
                    "speech-to-text is not set up",
                ));
            };
            let http = crate::voice_consent::gate(
                state.data_dir(),
                &endpoint,
                &service.base_url,
                VoiceKind::Audio,
            )?;
            media
                .transcribe_bytes(&http, audio, name, language.as_deref())
                .await
                .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
        }
        None => {
            crate::voice::transcribe(&state, audio, name, language.as_deref(), partial.is_some())
                .await?
        }
    };
    Ok(VoiceTranscribeResult {
        text: text.trim().to_string(),
        partial,
    })
}

#[cfg(test)]
mod describe_tests {
    use super::*;
    use imperium_protocol::methods::SessionAttachResult;

    fn staged(kind: AttachmentKind) -> Attachment {
        Attachment {
            id: "a1".into(),
            name: "f".into(),
            kind,
            mime: "application/octet-stream".into(),
            size: 1,
            path: "f".into(),
            copied: false,
            vision: false,
            preview: None,
        }
    }

    #[test]
    fn only_an_image_a_model_cannot_see_is_flagged() {
        let yes = || true;
        assert_eq!(describe_flag(AttachmentKind::Image, false, yes), Some(true));
        // A model that sees images needs no description, and the describer is not even asked.
        assert_eq!(
            describe_flag(AttachmentKind::Image, true, || panic!("asked")),
            None
        );
        // Other kinds are never flagged, and the describer is not asked.
        for kind in [
            AttachmentKind::Pdf,
            AttachmentKind::Text,
            AttachmentKind::File,
        ] {
            assert_eq!(describe_flag(kind, false, || panic!("asked")), None);
        }
        // Nothing to describe with.
        assert_eq!(describe_flag(AttachmentKind::Image, false, || false), None);
    }

    #[test]
    fn the_flag_is_left_off_the_wire_unless_set() {
        let result = |describe| SessionAttachResult {
            attachment: staged(AttachmentKind::Image),
            vision: false,
            image_data: None,
            describe,
        };
        let off = serde_json::to_value(result(None)).unwrap();
        assert!(off.get("describe").is_none(), "{off}");
        let on = serde_json::to_value(result(Some(true))).unwrap();
        assert_eq!(on["describe"], true);
        // An older daemon's answer has no flag.
        let old: SessionAttachResult = serde_json::from_value(off).unwrap();
        assert_eq!(old.describe, None);
    }
}
