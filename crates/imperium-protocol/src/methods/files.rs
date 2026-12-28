//! `files.*`: the file pane's view of a session's folders, and the user's saves.
//!
//! Every path is a `{root, path}` pair: `root` is an index from `files.roots` and `path` is
//! relative to it. The methods are refused to a paired phone
//! (`-32005`). Nor are they answered to a process an agent ran (it carries the spawn mark), to a
//! plain token holder on loopback TCP or to anyone under `sshd`: only the user's own process on the
//! local socket, the desktop app among them (on a server, as for `session.run_tool`, every token
//! holder). They never apply the agents' deny rules, which say what agents may touch; the
//! viewer is the user's.
//!
//! `files.write` is narrower than the reads: only the installed desktop app is answered, never on
//! a server either.

use super::*;

/// `files.roots`: the folders the file pane may show for a session.
#[derive(Debug)]
pub struct FilesRoots;

impl Method for FilesRoots {
    const NAME: &'static str = "files.roots";
    type Params = FilesRootsParams;
    type Result = FilesRootsResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesRootsParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesRootsResult {
    /// The session's folders (its worktrees when it works in them) then its scratch folder.
    pub roots: Vec<FileRoot>,
}

/// What a root is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileRootKind {
    /// One of the session's folders.
    Folder,
    /// A git worktree the session works in.
    Worktree,
    /// The session's own scratch folder.
    Scratch,
}

/// One folder of a session, as the file pane shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileRoot {
    /// The number the other `files.*` methods take as `root`.
    pub index: u32,
    /// A short name for the folder.
    pub label: String,
    /// The folder as people write it, for display and copying only.
    pub path: String,
    pub kind: FileRootKind,
}

/// `files.list`: the entries of a folder inside one of the session's roots, folders first,
/// then by name. Links are listed as links and not followed.
#[derive(Debug)]
pub struct FilesList;

impl Method for FilesList {
    const NAME: &'static str = "files.list";
    type Params = FilesListParams;
    type Result = FilesListResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesListParams {
    pub session_id: String,
    /// An index from `files.roots`.
    pub root: u32,
    /// A folder relative to the root, with `/` between folders; the root itself when absent
    /// or empty. The same spelling rules as `files.read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    /// List the entries the folder's `.gitignore` files hide (and `.git`), marked `ignored`;
    /// hidden by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub show_ignored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesListResult {
    /// At most 2,000 entries.
    pub entries: Vec<FileEntry>,
    /// The folder had more entries than were listed.
    pub truncated: bool,
}

/// What a folder entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileEntryKind {
    File,
    Folder,
    /// A symbolic link or junction, not followed.
    Link,
    /// A pipe, socket, device or anything else.
    Other,
}

/// One entry of a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileEntry {
    pub name: String,
    pub kind: FileEntryKind,
    /// Bytes, for a file.
    #[ts(type = "number")]
    pub size: u64,
    /// When it was last changed, in Unix milliseconds (0 when unknown).
    #[ts(type = "number")]
    pub modified_ms: u64,
    /// A `.gitignore` file hides it (only listed when `show_ignored` is set).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub ignored: bool,
    /// A link whose target is outside the root (or cannot be resolved inside it). The target is
    /// never listed or read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub link_outside: bool,
}

/// `files.locate`: maps an absolute path, or one relative to the session's working folder, to
/// the `{root, path}` pair the other `files.*` methods take. Links are resolved first, so a path
/// that leads outside the session's roots (another session's worktree included) is refused with
/// the reason. The path need not exist.
#[derive(Debug)]
pub struct FilesLocate;

impl Method for FilesLocate {
    const NAME: &'static str = "files.locate";
    type Params = FilesLocateParams;
    type Result = FilesLocateResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesLocateParams {
    pub session_id: String,
    /// Absolute, or relative to the session's working folder (its first folder).
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesLocateResult {
    /// An index from `files.roots`.
    pub root: u32,
    /// Relative to the root, with `/` between folders; empty for the root itself.
    pub path: String,
}

/// `files.read`: a file inside one of the session's roots, as text, an image or a note that it
/// is binary.
#[derive(Debug)]
pub struct FilesRead;

impl Method for FilesRead {
    const NAME: &'static str = "files.read";
    type Params = FilesReadParams;
    type Result = FileContent;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesReadParams {
    pub session_id: String,
    /// An index from `files.roots`.
    pub root: u32,
    /// Relative to the root, with `/` between folders: no `..`, no drive, no stream name.
    pub path: String,
    /// Where in the file a text read starts, in bytes (the first byte at or after it that
    /// starts a character); the start by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub offset: Option<u64>,
    /// At most this many bytes of text (1 MiB, and by default 1 MiB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub length: Option<u64>,
}

/// What kind of content a file holds, by what is in it and not by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileKind {
    Text,
    Binary,
    Image,
}

/// One read of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileContent {
    pub kind: FileKind,
    /// Whether the file's project is trusted; absent from older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_trusted: Option<bool>,
    /// The file's size in bytes.
    #[ts(type = "number")]
    pub size: u64,
    /// When it was last changed, in Unix milliseconds.
    #[ts(type = "number")]
    pub modified_ms: u64,
    /// Changes when the file does (its size, modification time and the start of its content):
    /// a client compares it between reads of the same file.
    pub etag: String,
    /// The text's encoding (`utf-8`, `utf-16le`, `utf-16be`) when `kind` is `text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub encoding: Option<String>,
    /// The text read, from `offset` (a byte offset into the file, at a character boundary).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    #[ts(type = "number")]
    pub offset: u64,
    /// Where the next read starts; absent when the file ends here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_offset: Option<u64>,
    /// Something the viewer should say: invalid bytes shown as U+FFFD, a binary file's reason,
    /// an image too large to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    /// The picture, when `kind` is `image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<FileImage>,
    /// SHA-256 of exactly the bytes this response stands for, in lower-case hex. Present only on
    /// the whole-file read of editable text (a read with neither `offset` nor `length`, of a
    /// text file of at most 4 MiB encoded): the text, with the byte order mark the file has and
    /// the encoding reported, encodes back to the bytes that were hashed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hash: Option<String>,
    /// The file's identity from the handle the read used (device and inode, or volume serial
    /// number and file index); on every read, so a client can tell that a file was replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_id: Option<String>,
    /// Whether the file starts with a byte order mark (editable text only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bom: Option<bool>,
    /// The line endings found: `lf`, `crlf`, `mixed` (any lone CR counts as mixed) or `none`
    /// (editable text only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub eol: Option<String>,
    /// For `mixed`, the ending most lines have (`lf` or `crlf`), the one a save would use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub eol_majority: Option<String>,
    /// Whether `files.write` would accept this file as it is now; absent means not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub writable: bool,
    /// Why not, when `writable` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub write_refusal: Option<String>,
    /// The confirmation a save of this file needs: `secret` (a file that holds secrets) or
    /// `harness` (a file that changes what agents in the project run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub needs: Option<FileNeeds>,
}

/// What a save of a guarded file asks the user to confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileNeeds {
    /// The file holds secrets (`.env`, keys); agents ask before writing it.
    Secret,
    /// The file changes what agents in the project run (`.imperium/`, `.claude/`, `.mcp.json`,
    /// `.claude-plugin/`).
    Harness,
}

/// An image file's bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileImage {
    /// `image/png`, `image/jpeg`, `image/gif`, `image/webp`, `image/bmp` or `image/x-icon`.
    pub mime: String,
    /// The file, base64.
    pub data: String,
}

/// Most files one `files.stat` names.
pub const FILES_STAT_MAX: usize = 50;

/// `files.stat`: whether files exist and what identifies them now, for the editor's check that
/// a file it holds changed on disk. Opened the same way as the editable read, so what is
/// reported is what a save would find.
#[derive(Debug)]
pub struct FilesStat;

impl Method for FilesStat {
    const NAME: &'static str = "files.stat";
    type Params = FilesStatParams;
    type Result = FilesStatResult;
}

/// One file named to `files.stat` or `files.baseline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileRef {
    /// An index from `files.roots`.
    pub root: u32,
    /// Relative to the root, with `/` between folders (the spelling rules of `files.read`).
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesStatParams {
    pub session_id: String,
    /// At most 50.
    pub files: Vec<FileRef>,
    /// Also hash the files (those of at most 4 MiB; larger ones get no `hash`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub with_hash: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesStatResult {
    /// One per file asked, in order.
    pub files: Vec<FileStat>,
}

/// What `files.stat` found for one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FileStat {
    pub root: u32,
    pub path: String,
    /// False for a file that is not there (or whose folder is not).
    pub exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub modified_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_id: Option<String>,
    /// SHA-256 of the file's bytes, with `with_hash`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hash: Option<String>,
    /// The path is a folder (it exists; it has no size or identity here).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub folder: bool,
    /// Why the file was not opened (a mount point, a reparse point, a file that cannot be
    /// opened): it is there, and nothing else is known. An entry with no `file_id` and no
    /// `hash` means unknown, never unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refusal: Option<String>,
}

/// `files.baseline`: the file as it was at the session's last checkpoint (or at `HEAD` when it
/// has none), for the dialog that asks before a harness file is saved. Applies the root
/// confinement and the opening of `files.read`.
#[derive(Debug)]
pub struct FilesBaseline;

impl Method for FilesBaseline {
    const NAME: &'static str = "files.baseline";
    type Params = FilesBaselineParams;
    type Result = FilesBaselineResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesBaselineParams {
    pub session_id: String,
    /// An index from `files.roots`.
    pub root: u32,
    pub path: String,
}

/// Where a baseline came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum BaselineSource {
    /// The session's last checkpoint.
    Checkpoint,
    /// `HEAD` of the file's repository (the session has no checkpoint of it).
    Head,
    /// The file is new: neither has it.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesBaselineResult {
    pub source: BaselineSource,
    /// The file's text then; absent for `none` and for a file that was not text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// An agent of this session changed the file in a turn that has ended.
    pub agent_changed_this_session: bool,
}

/// `files.write`'s base no longer matches the file: it was changed, replaced or removed since it
/// was read (or, for a new file, the name is taken). Nothing was written; the error's `data` is a
/// [`FilesWriteConflict`].
pub const FILE_CONFLICT: i32 = -32011;
/// The file stayed in use by something else (the daemon's own lock on it, or on Windows another
/// program) for as long as a save waits. Nothing was written.
pub const FILE_BUSY: i32 = -32012;

/// `files.write`: saves the user's text to a file inside one of the session's roots. Answered
/// only to the installed desktop app. The save is refused with [`FILE_CONFLICT`] when the file is
/// not the one the text was based on, and with `-32005` when the file is guarded; for a file that
/// can be saved once the user confirms, the error's `data` is `{"needs": "secret" | "harness"}`.
#[derive(Debug)]
pub struct FilesWrite;

impl Method for FilesWrite {
    const NAME: &'static str = "files.write";
    type Params = FilesWriteParams;
    type Result = FilesWriteResult;
}

/// How a saved text is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum FileEncoding {
    Utf8,
    Utf16le,
    Utf16be,
}

/// The version of a file a save is based on, as `files.read` reported it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesWriteBase {
    pub hash: String,
    pub file_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesWriteParams {
    pub session_id: String,
    /// An index from `files.roots`.
    pub root: u32,
    /// Relative to the root, with `/` between folders (the spelling rules of `files.read`).
    pub path: String,
    /// The version the text was based on; `null` (with `create`) for a new file.
    pub base: Option<FilesWriteBase>,
    /// Make a new file: it must not exist, and its folder must.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub create: bool,
    /// The whole text, with the line endings to save; at most 4 MiB, as sent and encoded.
    pub text: String,
    pub encoding: FileEncoding,
    /// Start the file with a byte order mark (required for UTF-16).
    pub bom: bool,
    /// What the user confirmed about a guarded file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<FileNeeds>>", optional)]
    pub confirmed: Vec<FileNeeds>,
}

/// The file as the save left it: the base of the next one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesWriteResult {
    pub hash: String,
    pub file_id: String,
    #[ts(type = "number")]
    pub size: u64,
    #[ts(type = "number")]
    pub modified_ms: u64,
    /// Something the user should know: the file was written in place, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// The `data` of a [`FILE_CONFLICT`] error: the file as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FilesWriteConflict {
    /// The file is not there any more; nothing else is set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub deleted: bool,
    /// Absent when the file is no longer text the editor can hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub modified_ms: Option<u64>,
}
