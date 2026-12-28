//! `session.browser_cookie_sources` and `session.browser_cookie_import`: the user brings one
//! site's cookies from their own browser into a session's browser. Declared here and in the
//! desktop app (`browser_takeover.rs`), not in the protocol crate, and never a tool: only the
//! app calls them, behind the takeover's gate.
//!
//! The first call lists the source profiles and, given a site and a source, previews the
//! import; the second names that preview and what it showed, so what the user confirmed is what
//! is imported (`imperium_web` holds one preview per session, for a short time and once). The
//! answers, the session's record and the log hold counts and the site only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::Method;
use imperium_protocol::session::SessionEvent;
use imperium_web::browser::ProfileMode;
use serde::{Deserialize, Serialize};

use crate::DaemonState;
use crate::browser_control::browser_of;

pub(crate) struct SessionBrowserCookieSources;

impl Method for SessionBrowserCookieSources {
    const NAME: &'static str = "session.browser_cookie_sources";
    type Params = SourcesParams;
    type Result = SourcesResult;
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SourcesParams {
    pub session_id: String,
    /// With `source`, the site to preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SourcesResult {
    pub sources: Vec<Source>,
    /// The profile the session's browser uses: `shared`, `per_session` or `off`.
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Source {
    pub id: String,
    pub browser: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Preview {
    pub id: String,
    pub site: String,
    pub source: String,
    pub count: usize,
    pub skipped: BTreeMap<String, usize>,
    pub target: String,
}

pub(crate) struct SessionBrowserCookieImport;

impl Method for SessionBrowserCookieImport {
    const NAME: &'static str = "session.browser_cookie_import";
    type Params = ImportParams;
    type Result = ImportResult;
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ImportParams {
    pub session_id: String,
    pub preview: String,
    pub site: String,
    pub source: String,
    pub count: usize,
    #[serde(default)]
    pub own_profile: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ImportResult {
    pub site: String,
    pub imported: usize,
    pub skipped: BTreeMap<String, usize>,
    pub target: String,
}

fn target(mode: ProfileMode) -> String {
    match mode {
        ProfileMode::Shared => "shared",
        ProfileMode::PerSession => "per_session",
        ProfileMode::Off => "off",
    }
    .to_string()
}

fn named(skipped: BTreeMap<&'static str, usize>) -> BTreeMap<String, usize> {
    skipped
        .into_iter()
        .map(|(reason, count)| (reason.to_string(), count))
        .collect()
}

fn invalid(message: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

/// The browser data folder, for the importer's private copies; those a stopped daemon left
/// behind are removed before its first import.
fn copies_folder(state: &DaemonState) -> PathBuf {
    static SWEPT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let folder = state.paths().browser_profile_dir();
    let mut swept = SWEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if swept.insert(folder.clone())
        && let Err(error) = imperium_web::browser::import::sweep_leftovers(&folder)
    {
        tracing::warn!(%error, "could not remove leftover copies of another browser's cookies");
    }
    folder
}

/// `session.browser_cookie_sources`. The caller has passed the takeover's gate.
pub(crate) async fn sources(
    state: Arc<DaemonState>,
    params: SourcesParams,
) -> Result<SourcesResult, ErrorObject> {
    let browser = browser_of(&state, &params.session_id)?;
    let preview = match (&params.site, &params.source) {
        (Some(site), Some(source)) => {
            let folder = copies_folder(&state);
            let preview = browser
                .preview_import(&folder, site, source)
                .await
                .map_err(invalid)?;
            Some(Preview {
                id: preview.id,
                site: preview.site,
                source: preview.source,
                count: preview.count,
                skipped: named(preview.skipped),
                target: target(preview.target),
            })
        }
        _ => None,
    };
    let lister = browser.clone();
    let sources = tokio::task::spawn_blocking(move || {
        lister
            .import_sources()
            .iter()
            .map(|profile| Source {
                id: profile.id().to_string(),
                browser: profile.browser().name().to_string(),
                name: profile.name().to_string(),
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|_| ErrorObject::new(codes::INTERNAL_ERROR, "listing the browsers stopped"))?;
    Ok(SourcesResult {
        sources,
        target: target(browser.next_mode()),
        preview,
    })
}

/// `session.browser_cookie_import`. The caller has passed the takeover's gate.
pub(crate) async fn import(
    state: Arc<DaemonState>,
    params: ImportParams,
) -> Result<ImportResult, ErrorObject> {
    let browser = browser_of(&state, &params.session_id)?;
    let session = state
        .session(&params.session_id)
        .ok_or_else(|| ErrorObject::new(codes::SESSION_NOT_FOUND, "the session has ended"))?;
    let folder = copies_folder(&state);
    let done = browser
        .import_cookies(
            &folder,
            &params.preview,
            &params.site,
            &params.source,
            params.count,
            params.own_profile,
        )
        .await
        .map_err(invalid)?;
    let target = target(done.target);
    let skipped = named(done.skipped);
    let left_out: usize = skipped.values().sum();
    tracing::info!(
        site = %done.site,
        imported = done.imported,
        left_out,
        "cookies imported into a session's browser"
    );
    let profile = if done.target == ProfileMode::Shared {
        "the shared browser profile, which every session sees"
    } else {
        "this session's own browser profile"
    };
    session.notify(SessionEvent::Notice {
        message: format!(
            "Cookies imported for {}: {} into {profile}; {left_out} left out.",
            done.site, done.imported
        ),
    });
    Ok(ImportResult {
        site: done.site,
        imported: done.imported,
        skipped,
        target,
    })
}
