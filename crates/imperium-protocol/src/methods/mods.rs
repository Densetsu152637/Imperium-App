use super::*;

method!(
    /// `mods.list`: UI mods installed in `<config>/mods`, with their entry modules.
    pub ModList("mods.list"): ModListParams => ModListResult
);

wire_default!(
    pub struct ModListParams {}
);

wire!(
    pub struct ModListResult {
        pub mods: Vec<ModInfo>,
        /// Mods that could not be loaded, with the reason.
        pub problems: Vec<String>,
    }
);

wire!(
    pub struct ModInfo {
        pub id: String,
        pub name: String,
        pub version: String,
        /// `telemetry:read`, `sessions:read`, `sessions:select`, `pets:read`, `storage`; the desktop app grants only these.
        pub permissions: Vec<String>,
        pub panels: Vec<ModPanel>,
        /// Shipped with Imperium (opt-in in the desktop app) rather than installed by the user.
        pub bundled: bool,
        /// The entry ES module's source.
        pub source: String,
        /// Where it was installed from, when an agent installed it (`install_extension`).
        #[serde(default)]
        pub installed_from: Option<InstallSource>,
        /// Off until the user turns it on: approved without a terminal prompt, or modified since.
        #[serde(default)]
        pub opt_in: bool,
        /// Its files no longer match what the user approved, so it has no permissions.
        #[serde(default)]
        pub modified: bool,
        /// The manifest asks to run in the app's own window instead of a sandboxed frame.
        #[serde(default)]
        pub main_context: bool,
        /// The user trusted it at install, for this exact content, so it may run in the app's own window.
        #[serde(default)]
        pub trusted: bool,
        /// Command-palette commands the manifest contributes (`contributes.commands`).
        #[serde(default)]
        pub commands: Vec<ModCommand>,
        /// The content hash the user approved, as hex, while the files still have it; null for a
        /// mod without an approval record, a modified one, and a bundled one. `mods.load_trusted`
        /// is asked for exactly this content.
        #[serde(default)]
        pub sha256: Option<String>,
    }
);

wire!(
    /// A command a mod adds to the command palette. Running it calls the handler the mod registered
    /// for `id` (`ctx.commands.onRun`).
    pub struct ModCommand {
        pub id: String,
        pub title: String,
    }
);

wire!(
    pub struct ModPanel {
        pub id: String,
        pub title: String,
        /// Where the panel docks: `sidebar.left` or `sidebar.right` (the default).
        #[serde(default)]
        pub slot: Option<String>,
    }
);

method!(
    /// `mods.inspect`: fetches a mod's source into a staging folder and reports what it would
    /// install, without installing it: its permissions, its content hash, and, when a mod of the
    /// same id is installed, how its requested permissions differ. Runs nothing from the source.
    /// Used by `imperium mods install` and `imperium mods update`, and the desktop app's install
    /// dialog, to ask the user first. It has no generated TypeScript type: the desktop app declares
    /// the fields it shows (`apps/desktop/src/settings/modInstall.ts`).
    pub ModInspect("mods.inspect"): ModInspectParams => ModPreview
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModInspectParams {
    /// A git URL (`https://`, `ssh://`, `git@host:path`, `file://`) or an absolute folder on
    /// the daemon's machine.
    pub source: String,
    /// A branch, tag, or commit (git only).
    #[serde(default)]
    pub revision: Option<String>,
    /// The folder inside the source that holds the mod.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModPreview {
    pub id: String,
    pub name: String,
    pub version: String,
    /// What the mod's manifest requests.
    pub permissions: Vec<String>,
    pub panels: Vec<ModPanel>,
    /// The command-palette commands it contributes.
    #[serde(default)]
    pub commands: Vec<ModCommand>,
    /// The manifest asks to run in the app's own window (a trusted mod).
    #[serde(default)]
    pub main_context: bool,
    /// SHA-256 of the mod's files (paths and contents, in order; not `.git` or Imperium's own
    /// bookkeeping files), as hex. `mods.install` installs only content with this hash.
    pub sha256: String,
    /// The git URL or folder, as resolved.
    pub location: String,
    /// The commit fetched, for git.
    #[serde(default)]
    pub revision: Option<String>,
    /// The mod of this id that is installed now, if any.
    #[serde(default)]
    pub installed: Option<ModInstalled>,
    /// Requested now but not approved for the installed version (all of them for a new mod).
    pub added_permissions: Vec<String>,
    /// Approved for the installed version but no longer requested.
    pub removed_permissions: Vec<String>,
}

/// An installed mod, as an update compares against it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModInstalled {
    pub version: String,
    /// The permissions the user approved when it was installed (what its manifest requested,
    /// for a mod installed without an approval record).
    pub permissions: Vec<String>,
    /// The hash recorded at install, when there is one.
    #[serde(default)]
    pub sha256: Option<String>,
    /// The user trusted this version to run in the app's own window.
    #[serde(default)]
    pub trusted: bool,
}

method!(
    /// `mods.install`: installs or updates a mod in `<config>/mods/<id>` from the source
    /// `mods.inspect` showed, but only if its content still has the hash the user approved and it
    /// asks for nothing beyond the permissions the user approved. Nothing in it runs.
    pub ModInstall("mods.install"): ModInstallParams => ModInstallResult
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModInstallParams {
    pub source: String,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    /// The hash from `mods.inspect`; the install is refused if the fetched content differs.
    pub sha256: String,
    /// The permissions the user approved; the install is refused if the mod requests another.
    pub permissions: Vec<String>,
    /// Replace the installed mod of that id (an update) rather than refusing to overwrite it.
    /// Only a mod installed from the same source it was approved from can be replaced.
    #[serde(default)]
    pub replace: bool,
    /// The user answered a prompt at a terminal. Otherwise the mod stays off until the user
    /// turns it on in the desktop app.
    #[serde(default)]
    pub interactive: bool,
    /// The user typed the confirmation at a terminal that lets this mod, which asks for it,
    /// run in the app's own window. Refused for a mod that does not ask. Never carried over to
    /// an update: each new content hash asks again.
    #[serde(default)]
    pub trusted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModInstallResult {
    pub id: String,
    pub version: String,
    /// Its folder.
    pub path: String,
    pub permissions: Vec<String>,
    pub sha256: String,
    /// The version it replaced, for an update.
    #[serde(default)]
    pub replaced: Option<String>,
    /// Whether the mod now stands as approved at a terminal prompt (it is on unless the user
    /// turns it off); false means it stays off until the user turns it on.
    #[serde(default)]
    pub interactive: bool,
    /// Whether the mod is trusted to run in the app's own window.
    #[serde(default)]
    pub trusted: bool,
    /// Anything the daemon did not do as asked, such as a grant it did not count.
    #[serde(default)]
    pub notes: Vec<String>,
}

method!(
    /// `mods.load_trusted`: what the desktop app runs in its own window for a trusted mod. The daemon
    /// checks again, at load, everything `mods.list` reported: the approval record says the user
    /// trusted this content with the operating system's confirmation (a debug build also takes its
    /// own), the mod still asks for the main window, and its folder still hashes to `sha256`. It
    /// then raises the operating system's prompt again, once per run of the daemon for each mod and
    /// content (not again for content confirmed at install in the same run), so a record written
    /// straight into the approvals file by another process of the user's never loads unseen.
    /// Answered only to the installed desktop app on the local socket; refused on a server with
    /// `-32010` (`terminal_grant`). A refusal starts with `trust was not granted`. Called by the
    /// app's native side, so it has no generated TypeScript type.
    pub ModLoadTrusted("mods.load_trusted"): ModLoadTrustedParams => ModLoadTrustedResult
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModLoadTrustedParams {
    pub id: String,
    /// The content hash `mods.list` reported (`ModInfo.sha256`); refused if it is not the one
    /// the user trusted, or the files no longer have it.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModLoadTrustedResult {
    pub id: String,
    /// The hash that was checked, lowercase hex.
    pub sha256: String,
    /// The entry module's source, read in the same pass that hashed the folder.
    pub source: String,
    /// Whether the operating system's prompt was raised for this load (false when this content
    /// was already confirmed in this run of the daemon).
    pub prompted: bool,
}
