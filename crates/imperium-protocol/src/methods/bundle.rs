use super::*;

/// The version of the bundle format this build writes, as `<major>.<minor>`. A reader refuses a
/// newer major and ignores the fields it does not know of a newer minor.
pub const BUNDLE_FORMAT: &str = "1.0";

/// The most bytes one `session.bundle_read` returns.
pub const BUNDLE_CHUNK_BYTES: u64 = 4 * 1024 * 1024;

/// `session.bundle`: writes a redacted copy of a session as one `.imperium-session` file on the
/// daemon's machine, to hand to someone else. Call it with `dry_run` first: it returns what would
/// be replaced and writes nothing. A call without `dry_run` is refused until the session, as it is
/// now and with the same `include_*` choices, has been previewed. Refused to a paired phone, to a
/// process an agent started and over loopback TCP.
#[derive(Debug)]
pub struct SessionBundle;

impl Method for SessionBundle {
    const NAME: &'static str = "session.bundle";
    type Params = SessionBundleParams;
    type Result = SessionBundleResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionBundleParams {
    pub session_id: String,
    /// Return the report and write nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Keep the memory blocks that were added to messages. Secrets in them are still replaced.
    #[serde(default)]
    pub include_memory: bool,
    /// Keep the user's name, this computer's name and email addresses.
    #[serde(default)]
    pub include_personal: bool,
    /// Binary artefacts to include, by the name the preview gave them. They are not redacted; one
    /// that holds a known secret refuses the bundle.
    #[serde(default)]
    pub include_binary: Vec<String>,
    /// Findings to leave as they are, by the `id` of their span in the preview. Only a
    /// `heuristic` one can be kept.
    #[serde(default)]
    pub keep: Vec<String>,
    /// Sign the bundle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub sign: bool,
    /// Put the checkpoints in as a pack.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub include_checkpoints: bool,
    /// Numbers of binary-holding checkpoints the user opted in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<u32>>")]
    pub checkpoints: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionBundleResult {
    pub report: RedactionReport,
    /// The bundle that was written; absent for a dry run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<BundleFile>,
    /// What the bundle's own `manifest.json` says; absent for a dry run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub manifest: Option<BundleManifest>,
}

/// A bundle on the daemon's machine. It is deleted a day after it was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BundleFile {
    /// Its file name, for `session.bundle_read` and `session.bundle_remove`.
    pub name: String,
    /// Where it is on the daemon's machine.
    pub path: String,
    #[ts(type = "number")]
    pub size: u64,
    /// The lowercase hexadecimal SHA-256 of the file.
    pub sha256: String,
}

/// A bundle's `manifest.json`: what it is, and every other file in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BundleManifest {
    /// The bundle format, as `<major>.<minor>`.
    pub format: String,
    pub session_id: String,
    pub title: String,
    /// When the session was created, in milliseconds since the Unix epoch; none when unknown.
    #[ts(type = "number | null")]
    pub created_at: Option<u64>,
    /// When the bundle was made, in milliseconds since the Unix epoch.
    #[ts(type = "number")]
    pub bundled_at: u64,
    /// The Imperium build that made it.
    pub app_version: String,
    /// The name of the session's environment, never its folders.
    pub environment: Option<String>,
    /// The models the session and its subagents used.
    pub models: Vec<String>,
    /// What was replaced, without the names of the user's stored secrets.
    pub redaction: RedactionReport,
    pub files: Vec<BundleEntry>,
    /// The signer's public key, hex; none for an unsigned bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub signer: Option<String>,
}

/// One file inside a bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BundleEntry {
    /// Its name in the archive, relative and with forward slashes.
    pub name: String,
    #[ts(type = "number")]
    pub size: u64,
    /// The lowercase hexadecimal SHA-256 of its (redacted) content.
    pub sha256: String,
}

/// `session.bundle_read`: part of a bundle this daemon wrote, so a client of a remote daemon can
/// fetch it over its own connection. The same callers as `session.bundle`.
#[derive(Debug)]
pub struct SessionBundleRead;

impl Method for SessionBundleRead {
    const NAME: &'static str = "session.bundle_read";
    type Params = SessionBundleReadParams;
    type Result = SessionBundleReadResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionBundleReadParams {
    /// The file name `session.bundle` returned.
    pub name: String,
    #[ts(type = "number")]
    pub offset: u64,
    /// How many bytes to read: 1 to 4194304.
    #[ts(type = "number")]
    pub len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionBundleReadResult {
    /// The bytes in base64: fewer than `len` at the end of the file, none past it.
    pub data: String,
    /// The size of the whole file.
    #[ts(type = "number")]
    pub size: u64,
}

/// `session.bundle_remove`: deletes a bundle this daemon wrote before its day is over. The same
/// callers as `session.bundle`.
#[derive(Debug)]
pub struct SessionBundleRemove;

impl Method for SessionBundleRemove {
    const NAME: &'static str = "session.bundle_remove";
    type Params = SessionBundleRemoveParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionBundleRemoveParams {
    /// The file name `session.bundle` returned.
    pub name: String,
}
