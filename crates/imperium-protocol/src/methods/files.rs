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

method!(
    /// `files.roots`: the folders the file pane may show for a session.
    pub FilesRoots("files.roots"): FilesRootsParams => FilesRootsResult
);

wire!(
    pub struct FilesRootsParams {
        pub session_id: String,
    }
);

wire!(
    pub struct FilesRootsResult {
        /// The session's folders (its worktrees when it works in them) then its scratch folder.
        pub roots: Vec<FileRoot>,
    }
);

wire_copy!(
    /// What a root is.
    #[serde(rename_all = "snake_case")]
    pub enum FileRootKind {
        /// One of the session's folders.
        Folder,
        /// A git worktree the session works in.
        Worktree,
        /// The session's own scratch folder.
        Scratch,
    }
);

wire!(
    /// One folder of a session, as the file pane shows it.
    pub struct FileRoot {
        /// The number the other `files.*` methods take as `root`.
        pub index: u32,
        /// A short name for the folder.
        pub label: String,
        /// The folder as people write it, for display and copying only.
        pub path: String,
        pub kind: FileRootKind,
    }
);

method!(
    /// `files.list`: the entries of a folder inside one of the session's roots, folders first,
    /// then by name. Links are listed as links and not followed.
    pub FilesList("files.list"): FilesListParams => FilesListResult
);

wire!(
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
);

wire!(
    pub struct FilesListResult {
        /// At most 2,000 entries.
        pub entries: Vec<FileEntry>,
        /// The folder had more entries than were listed.
        pub truncated: bool,
    }
);

wire_copy!(
    /// What a folder entry is.
    #[serde(rename_all = "snake_case")]
    pub enum FileEntryKind {
        File,
        Folder,
        /// A symbolic link or junction, not followed.
        Link,
        /// A pipe, socket, device or anything else.
        Other,
    }
);

wire!(
    /// One entry of a folder.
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
);

method!(
    /// `files.locate`: maps an absolute path, or one relative to the session's working folder, to
    /// the `{root, path}` pair the other `files.*` methods take. Links are resolved first, so a path
    /// that leads outside the session's roots (another session's worktree included) is refused with
    /// the reason. The path need not exist.
    pub FilesLocate("files.locate"): FilesLocateParams => FilesLocateResult
);

wire!(
    pub struct FilesLocateParams {
        pub session_id: String,
        /// Absolute, or relative to the session's working folder (its first folder).
        pub path: String,
    }
);

wire!(
    pub struct FilesLocateResult {
        /// An index from `files.roots`.
        pub root: u32,
        /// Relative to the root, with `/` between folders; empty for the root itself.
        pub path: String,
    }
);

method!(
    /// `files.read`: a file inside one of the session's roots, as text, an image or a note that it
    /// is binary.
    pub FilesRead("files.read"): FilesReadParams => FileContent
);

wire!(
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
);

wire_copy!(
    /// What kind of content a file holds, by what is in it and not by its name.
    #[serde(rename_all = "snake_case")]
    pub enum FileKind {
        Text,
        Binary,
        Image,
    }
);

wire!(
    /// One read of a file.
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
);

wire_copy!(
    /// What a save of a guarded file asks the user to confirm.
    #[serde(rename_all = "snake_case")]
    pub enum FileNeeds {
        /// The file holds secrets (`.env`, keys); agents ask before writing it.
        Secret,
        /// The file changes what agents in the project run (`.imperium/`, `.claude/`, `.mcp.json`,
        /// `.claude-plugin/`).
        Harness,
    }
);

wire!(
    /// An image file's bytes.
    pub struct FileImage {
        /// `image/png`, `image/jpeg`, `image/gif`, `image/webp`, `image/bmp` or `image/x-icon`.
        pub mime: String,
        /// The file, base64.
        pub data: String,
    }
);

/// Most files one `files.stat` names.
pub const FILES_STAT_MAX: usize = 50;

method!(
    /// `files.stat`: whether files exist and what identifies them now, for the editor's check that
    /// a file it holds changed on disk. Opened the same way as the editable read, so what is
    /// reported is what a save would find.
    pub FilesStat("files.stat"): FilesStatParams => FilesStatResult
);

wire!(
    /// One file named to `files.stat` or `files.baseline`.
    pub struct FileRef {
        /// An index from `files.roots`.
        pub root: u32,
        /// Relative to the root, with `/` between folders (the spelling rules of `files.read`).
        pub path: String,
    }
);

wire!(
    pub struct FilesStatParams {
        pub session_id: String,
        /// At most 50.
        pub files: Vec<FileRef>,
        /// Also hash the files (those of at most 4 MiB; larger ones get no `hash`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        pub with_hash: bool,
    }
);

wire!(
    pub struct FilesStatResult {
        /// One per file asked, in order.
        pub files: Vec<FileStat>,
    }
);

wire!(
    /// What `files.stat` found for one file.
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
);

method!(
    /// `files.baseline`: the file as it was at the session's last checkpoint (or at `HEAD` when it
    /// has none), for the dialog that asks before a harness file is saved. Applies the root
    /// confinement and the opening of `files.read`.
    pub FilesBaseline("files.baseline"): FilesBaselineParams => FilesBaselineResult
);

wire!(
    pub struct FilesBaselineParams {
        pub session_id: String,
        /// An index from `files.roots`.
        pub root: u32,
        pub path: String,
    }
);

wire_copy!(
    /// Where a baseline came from.
    #[serde(rename_all = "snake_case")]
    pub enum BaselineSource {
        /// The session's last checkpoint.
        Checkpoint,
        /// `HEAD` of the file's repository (the session has no checkpoint of it).
        Head,
        /// The file is new: neither has it.
        None,
    }
);

wire!(
    pub struct FilesBaselineResult {
        pub source: BaselineSource,
        /// The file's text then; absent for `none` and for a file that was not text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub text: Option<String>,
        /// An agent of this session changed the file in a turn that has ended.
        pub agent_changed_this_session: bool,
    }
);

/// `files.write`'s base no longer matches the file: it was changed, replaced or removed since it
/// was read (or, for a new file, the name is taken). Nothing was written; the error's `data` is a
/// [`FilesWriteConflict`].
pub const FILE_CONFLICT: i32 = -32011;
/// The file stayed in use by something else (the daemon's own lock on it, or on Windows another
/// program) for as long as a save waits. Nothing was written.
pub const FILE_BUSY: i32 = -32012;

method!(
    /// `files.write`: saves the user's text to a file inside one of the session's roots. Answered
    /// only to the installed desktop app. The save is refused with [`FILE_CONFLICT`] when the file is
    /// not the one the text was based on, and with `-32005` when the file is guarded; for a file that
    /// can be saved once the user confirms, the error's `data` is `{"needs": "secret" | "harness"}`.
    pub FilesWrite("files.write"): FilesWriteParams => FilesWriteResult
);

wire_copy!(
    /// How a saved text is encoded.
    #[serde(rename_all = "lowercase")]
    pub enum FileEncoding {
        Utf8,
        Utf16le,
        Utf16be,
    }
);

wire!(
    /// The version of a file a save is based on, as `files.read` reported it.
    pub struct FilesWriteBase {
        pub hash: String,
        pub file_id: String,
    }
);

wire!(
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
);

wire!(
    /// The file as the save left it: the base of the next one.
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
);

wire_default!(
    /// The `data` of a [`FILE_CONFLICT`] error: the file as it is now.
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
);
