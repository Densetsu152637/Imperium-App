use super::*;

// ---- Plugin marketplaces ----

method!(
    /// `plugins.marketplace_add`: adds a marketplace from a git URL, a folder on the daemon's
    /// machine (an absolute path, or one starting with `~`, read in place) or `owner/repo` on
    /// GitHub (two name segments and no scheme; a folder of that name that exists wins, and the
    /// result's `kind` says which was chosen). The source is cloned (or read), its
    /// `.claude-plugin/marketplace.json` parsed, and the marketplace named by that file is written to
    /// `[plugins.marketplaces.<name>]` in the user's config. Nothing in it runs. A clone can take
    /// minutes, so the answer comes when it is done. A name already added, or the official
    /// marketplace's name with another source, is refused.
    pub PluginsMarketplaceAdd("plugins.marketplace_add"): PluginsMarketplaceAddParams => MarketplaceInfo
);

wire!(
    pub struct PluginsMarketplaceAddParams {
        pub source: String,
        // A branch, tag, or commit (git only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub revision: Option<String>,
    }
);

wire_copy!(
    /// How a marketplace's source was read.
    #[serde(rename_all = "snake_case")]
    pub enum MarketplaceKind {
        Github,
        Git,
        Folder,
    }
);

wire!(
    /// A marketplace the daemon knows.
    pub struct MarketplaceInfo {
        pub name: String,
        // The source as configured.
        pub source: String,
        pub revision: Option<String>,
        pub kind: MarketplaceKind,
        // Its source is the one built into Imperium (Anthropic's official marketplace).
        pub built_in: bool,
        pub enabled: bool,
        // The commit of the last clone; none for a folder or before the first clone.
        pub commit: Option<String>,
        // When it was last read or refreshed; none before the first.
        #[ts(type = "number | null")]
        pub refreshed_unix_ms: Option<u64>,
        // How many plugins it lists; none before it has been read.
        pub plugin_count: Option<u32>,
        // Entries left out of the listing and why, or why the file could not be read.
        pub problems: Vec<String>,
    }
);

method!(
    /// `plugins.marketplace_list`: the marketplaces, the built-in one included. Reads no network:
    /// the official marketplace is listed before it was ever cloned, with no commit or count.
    pub PluginsMarketplaceList("plugins.marketplace_list"): PluginsMarketplaceListParams => PluginsMarketplaceListResult
);

wire_default!(
    pub struct PluginsMarketplaceListParams {}
);

wire!(
    pub struct PluginsMarketplaceListResult {
        pub marketplaces: Vec<MarketplaceInfo>,
    }
);

method!(
    /// `plugins.marketplace_refresh`: fetches a marketplace again (every enabled one without a
    /// `name`) and reports which plugins were added, removed or changed since the last read. A
    /// marketplace that cannot be refreshed keeps its last copy and carries an `error`.
    pub PluginsMarketplaceRefresh("plugins.marketplace_refresh"): PluginsMarketplaceRefreshParams => PluginsMarketplaceRefreshResult
);

wire_default!(
    pub struct PluginsMarketplaceRefreshParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub name: Option<String>,
    }
);

wire!(
    pub struct PluginsMarketplaceRefreshResult {
        pub refreshed: Vec<MarketplaceRefresh>,
    }
);

wire!(
    /// What a refresh found in one marketplace.
    pub struct MarketplaceRefresh {
        pub name: String,
        pub commit_before: Option<String>,
        pub commit_after: Option<String>,
        pub added: Vec<String>,
        pub removed: Vec<String>,
        pub changed: Vec<String>,
        pub problems: Vec<String>,
        // Why it could not be refreshed.
        pub error: Option<String>,
    }
);

method!(
    /// `plugins.marketplace_remove`: removes a marketplace the user added, with its cached clone.
    /// The built-in marketplace is turned off (`enabled = false`), not freed: its name stays
    /// reserved.
    pub PluginsMarketplaceRemove("plugins.marketplace_remove"): PluginsMarketplaceRemoveParams => PluginsMarketplaceRemoveResult
);

wire!(
    pub struct PluginsMarketplaceRemoveParams {
        pub name: String,
    }
);

wire!(
    pub struct PluginsMarketplaceRemoveResult {
        pub name: String,
        // The built-in marketplace was turned off instead of removed.
        pub disabled: bool,
    }
);

method!(
    /// `plugins.browse`: the plugins the enabled marketplaces list (one marketplace with
    /// `marketplace`), narrowed by `query` (words matched against name, description, keywords, tags
    /// and category). Reads the cached clone, making it first when there is none (a first browse of
    /// the official marketplace); runs nothing from it.
    pub PluginsBrowse("plugins.browse"): PluginsBrowseParams => PluginsBrowseResult
);

wire_default!(
    pub struct PluginsBrowseParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub marketplace: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub query: Option<String>,
    }
);

wire!(
    pub struct PluginsBrowseResult {
        pub plugins: Vec<PluginListing>,
        // Marketplaces that could not be read, with the reason.
        pub problems: Vec<String>,
    }
);

wire!(
    /// One plugin a marketplace lists.
    pub struct PluginListing {
        // `name@marketplace`; the folder's name for `plugins.inspect_folder`.
        pub id: String,
        pub name: String,
        pub marketplace: String,
        pub description: String,
        pub version: Option<String>,
        // The plugin's own claims about itself, unverified.
        pub author: Option<String>,
        pub homepage: Option<String>,
        pub license: Option<String>,
        pub category: Option<String>,
        pub keywords: Vec<String>,
        pub tags: Vec<String>,
        // `path` (inside the marketplace), `github`, `url`, `git-subdir` or `unsupported`.
        pub source_kind: String,
        // The folder, `owner/repo`, URL or source type.
        pub source: String,
        // What the plugin holds, read from the marketplace's own copy; none when its source is
        // elsewhere.
        pub components: Option<PluginComponents>,
    }
);

wire!(
    /// What a plugin inside a marketplace's repository holds.
    pub struct PluginComponents {
        pub skills: Vec<String>,
        pub commands: Vec<String>,
        pub agents: Vec<String>,
        pub hooks: u32,
        pub mcp_servers: Vec<String>,
    }
);

// ---- Inspecting and installing plugins ----

method!(
    /// `plugins.inspect`: fetches one plugin of a marketplace into a staging folder and says exactly
    /// what it would run, with the content hash to pass to `plugins.install`. Nothing in it runs: no
    /// hook, server, build step, install script or git hook. `revision` is a branch, tag or commit
    /// for a plugin that lives in its own git repository (a plugin inside the marketplace's
    /// repository has none).
    pub PluginsInspect("plugins.inspect"): PluginsInspectParams => PluginPreview
);

wire!(
    pub struct PluginsInspectParams {
        // `name@marketplace`.
        pub id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub revision: Option<String>,
    }
);

method!(
    /// `plugins.inspect_folder`: says exactly what the plugin folder installed under `name` would run,
    /// read from the folder itself: the same `PluginPreview` as `plugins.inspect`, with the content hash
    /// and run-summary digest the load-time gate computes for that folder, which is what
    /// `plugins.approval_challenge` and `plugins.approve` bind. It is for a folder that did not come
    /// from a marketplace (a pre-existing or unrecorded one) and has no `name@marketplace` to inspect:
    /// `id` is the folder's name, `marketplace` and `marketplace_source` are empty, `source_kind` is
    /// `folder` and `source` the folder's path. `name` is exactly the name of one folder of
    /// `<config>/plugins`: a path, a separator, `..`, a reserved device name, a plugin name or an id
    /// that is not that, a link, and a folder that resolves outside `<config>/plugins` are refused.
    /// Nothing in the folder runs. A paired phone cannot call it.
    pub PluginsInspectFolder("plugins.inspect_folder"): PluginsInspectFolderParams => PluginPreview
);

wire!(
    pub struct PluginsInspectFolderParams {
        // The installed folder's name, as `plugins.list` shows it at the end of `folder`.
        pub name: String,
        // `skill` approves an installed skill folder (`<config>/skills/<name>`) instead of a plugin:
        // the same single-use challenge, with the skill's content hash and a constant digest.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kind: Option<String>,
    }
);

wire!(
    /// What `plugins.inspect` found: what the trust prompt shows before a plugin is installed.
    pub struct PluginPreview {
        // `name@marketplace`.
        pub id: String,
        pub name: String,
        pub marketplace: String,
        // The marketplace's source as configured, and the commit its clone is at.
        pub marketplace_source: String,
        pub marketplace_commit: Option<String>,
        // `path` (inside the marketplace's repository), `github`, `url` or `git-subdir`.
        pub source_kind: String,
        // The folder inside the marketplace, or the git URL.
        pub source: String,
        // The exact commit the plugin was fetched at (a path plugin has the marketplace's).
        pub commit: Option<String>,
        // The plugin's own claims about itself, unverified.
        pub description: String,
        pub version: Option<String>,
        pub author: Option<String>,
        pub homepage: Option<String>,
        pub license: Option<String>,
        // Every hook, with `${CLAUDE_PLUGIN_ROOT}` expanded to where the plugin would be installed.
        pub hooks: Vec<PluginHookRun>,
        pub servers: Vec<PluginServerRun>,
        // A hook or server starts a launcher that fetches more code (`npx`, `uvx`, `@latest`). A
        // missing flag is no guarantee: any script can download and run code on its own.
        pub launcher: bool,
        pub skills: Vec<String>,
        pub commands: Vec<String>,
        pub agents: Vec<String>,
        // Commands with `!` shell lines or `allowed-tools`, which Imperium does not run itself.
        pub commands_with_shell: Vec<String>,
        // The Ratio packages in the plugin's `harnesses/`: they run with the plugin's trust, so a
        // plugin with any needs approval like one with a hook.
        #[serde(default)]
        pub harnesses: Vec<String>,
        // SHA-256 over the plugin folder's files: pass it to `plugins.install`.
        pub sha256: String,
        // The digest of what the plugin would run, which an approval is bound to.
        pub runs_digest: String,
        // What is installed under the plugin's name now, if anything.
        pub installed: Option<PluginInstalled>,
        // Problems found reading it.
        pub notes: Vec<String>,
    }
);

wire!(
    /// One hook a plugin would run.
    pub struct PluginHookRun {
        pub event: String,
        pub matcher: String,
        // The full command line; empty for an HTTP hook.
        pub command: String,
        pub url: Option<String>,
        pub launcher: bool,
    }
);

wire!(
    /// One MCP server a plugin would start.
    pub struct PluginServerRun {
        // `<plugin>_<server>`.
        pub name: String,
        // `stdio` or `http`.
        pub transport: String,
        pub command: Option<String>,
        pub args: Vec<String>,
        pub env_names: Vec<String>,
        pub url: Option<String>,
        pub header_names: Vec<String>,
        // `${VAR}` references other than `CLAUDE_PLUGIN_ROOT`.
        pub variables: Vec<String>,
        pub launcher: bool,
    }
);

wire!(
    /// What is already installed under a plugin's name.
    pub struct PluginInstalled {
        pub path: String,
        // The recorded content hash, when Imperium has a record of it.
        pub recorded_sha256: Option<String>,
        // The installed content is the content inspected.
        pub same_content: bool,
    }
);

method!(
    /// `plugins.install`: fetches the plugin again, refuses it if its content hash is not `sha256`
    /// (what `plugins.inspect` showed), a folder of that name exists (compared ignoring letter
    /// case), its manifest name differs from the marketplace entry's, or the source holds a link, then
    /// installs it under `<config>/plugins/<name>` and records it. It never approves: a plugin with
    /// hooks or MCP servers is installed withheld until the desktop app approves it.
    pub PluginsInstall("plugins.install"): PluginsInstallParams => PluginsInstallResult
);

wire!(
    pub struct PluginsInstallParams {
        // `name@marketplace`.
        pub id: String,
        pub sha256: String,
        // The same `revision` the inspection was given, if it was given one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub revision: Option<String>,
        // Not used until plugins can be turned on per environment; noted in the result when given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment: Option<String>,
        // Never read: an install cannot approve. Noted in the result when given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(skip)]
        pub approve: Option<serde_json::Value>,
    }
);

wire!(
    pub struct PluginsInstallResult {
        pub name: String,
        pub path: String,
        // The plugin is installed but does not load (it has hooks or servers and no approval).
        pub withheld: bool,
        pub reason: Option<String>,
        pub notes: Vec<String>,
    }
);

// ---- Listing and uninstalling plugins ----

method!(
    /// `plugins.list`: every folder under `<config>/plugins` that holds a plugin, recorded or not,
    /// with where it came from, its approval kind and whether the load-time gate withholds it (and
    /// why). A `dev` approval is listed as `dev`, whether or not this build honours it.
    pub PluginsList("plugins.list"): PluginsListParams => PluginsListResult
);

wire_default!(
    pub struct PluginsListParams {
        // An environment (id or name): `enabled` and `decided_by` are for its sessions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment: Option<String>,
    }
);

wire!(
    pub struct PluginsListResult {
        pub plugins: Vec<InstalledPlugin>,
        // Folders that are not plugins, and records that could not be read.
        pub problems: Vec<String>,
    }
);

wire!(
    /// One plugin folder under `<config>/plugins`.
    pub struct InstalledPlugin {
        pub name: String,
        pub folder: String,
        // `name@marketplace` for a marketplace install.
        pub id: Option<String>,
        // `marketplace`, `agent`, `user` or `preexisting`; none when there is no record.
        pub origin: Option<String>,
        // The marketplace's source (a folder or git URL) and the commit installed, from the record.
        pub source: Option<String>,
        pub commit: Option<String>,
        // `counted`, `dialog-only`, `carried-over` or `dev`; none when nothing was approved.
        pub approval: Option<String>,
        // The plugin is turned on (the switch only: a withheld plugin is off whatever this says).
        pub enabled: bool,
        // What decided `enabled`: `default`, `user` (`extensions.disabled_plugins`), `environment`
        // (the environment's lists) or `repository` (a trusted repository's file).
        pub decided_by: String,
        // The gate withholds the whole plugin from new sessions.
        pub withheld: bool,
        pub reason: Option<String>,
        pub hooks: u32,
        pub servers: Vec<String>,
        // The Ratio packages in its `harnesses/`, which count as code like a hook.
        #[serde(default)]
        pub harnesses: Vec<String>,
        // The `${VAR}` names its servers need a saved secret for (only for a plugin installed from
        // a marketplace or by an agent), and which of them have none yet.
        pub required_secrets: Vec<String>,
        pub missing_secrets: Vec<String>,
        /// The team whose sync installed it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub team: Option<String>,
    }
);

method!(
    /// `plugins.uninstall`: moves a plugin's folder to `<data>/config-trash` and removes its record,
    /// journalled so `config.undo` puts both back. `name` is the plugin's folder name or recorded name
    /// or `name@marketplace` (letter case does not matter). Its secrets are not touched.
    pub PluginsUninstall("plugins.uninstall"): PluginsUninstallParams => PluginsUninstallResult
);

wire!(
    pub struct PluginsUninstallParams {
        pub name: String,
        // Also delete the plugin's saved secrets (the folder's `${VAR}` names).
        #[serde(default)]
        pub delete_secrets: bool,
    }
);

wire!(
    pub struct PluginsUninstallResult {
        pub name: String,
        // The folder it was removed from.
        pub path: String,
        // Where the folder is kept.
        pub kept_at: String,
        // The `config.changes` entry that `config.undo` takes.
        #[ts(type = "number")]
        pub change_id: u64,
        pub notes: Vec<String>,
    }
);

// ---- Turning plugins on and off, and updating them ----

method!(
    /// `plugins.set_enabled`: turns a plugin on or off for the user (`extensions.disabled_plugins`) or,
    /// with `environment`, for one environment (its `plugins` lists). Enabling a plugin the load-time
    /// gate withholds is refused with the reason; turning a plugin off and on again never revokes
    /// its approval. A trusted repository's file that disables the plugin still wins.
    pub PluginsSetEnabled("plugins.set_enabled"): PluginsSetEnabledParams => PluginsSetEnabledResult
);

wire!(
    pub struct PluginsSetEnabledParams {
        pub name: String,
        pub enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment: Option<String>,
    }
);

wire!(
    pub struct PluginsSetEnabledResult {
        pub name: String,
        // The plugin's switch afterwards, for the user or the environment asked about.
        pub enabled: bool,
        pub decided_by: String,
        pub notes: Vec<String>,
    }
);

method!(
    /// `plugins.update`: fetches a marketplace plugin again from the source its record names (never
    /// from the folder) and replaces the installed folder when the content hash is `sha256` (what
    /// `plugins.inspect` showed) and differs from the installed one. The previous folder is kept in
    /// `<data>/config-trash`. It never approves: new content with hooks or servers is withheld until
    /// approved afresh. An equal hash answers `up_to_date`; another marketplace or source is refused.
    pub PluginsUpdate("plugins.update"): PluginsUpdateParams => PluginsUpdateResult
);

wire!(
    pub struct PluginsUpdateParams {
        // The plugin's name, or `name@marketplace` (which must be the marketplace it came from).
        pub name: String,
        pub sha256: String,
    }
);

wire!(
    pub struct PluginsUpdateResult {
        pub name: String,
        pub path: String,
        // The installed content already has the hash: nothing was changed.
        pub up_to_date: bool,
        // The folder was replaced.
        pub replaced: bool,
        // Where the previous folder is kept.
        pub kept_at: Option<String>,
        pub withheld: bool,
        pub reason: Option<String>,
        pub notes: Vec<String>,
    }
);

// ---- Approving a plugin ----

method!(
    /// `plugins.approval_challenge`: a single-use challenge for approving the installed plugin
    /// `name` (a folder name, plugin name or `name@marketplace` under `<config>/plugins`) with the
    /// content hash `sha256` and run-summary digest `runs_digest` the approval dialog shows. Answered
    /// only on the local socket, to the desktop app installed beside `imperium-core`, and only while
    /// the folder still has that hash and digest. The challenge is bound to the connection that asked
    /// and to that content, and expires after two minutes. Called by the desktop app's own process,
    /// never by its webview.
    pub PluginsApprovalChallenge("plugins.approval_challenge"): PluginsApprovalChallengeParams => PluginsApprovalChallengeResult
);

wire!(
    pub struct PluginsApprovalChallengeParams {
        pub name: String,
        pub sha256: String,
        pub runs_digest: String,
        // `skill` approves an installed skill folder (`<config>/skills/<name>`) instead of a plugin:
        // the same single-use challenge, with the skill's content hash and a constant digest.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kind: Option<String>,
    }
);

wire!(
    pub struct PluginsApprovalChallengeResult {
        pub challenge: String,
        // When the challenge stops being accepted, in Unix milliseconds.
        #[ts(type = "number")]
        pub expires_unix_ms: u64,
    }
);

method!(
    /// `plugins.approve`: approves the plugin `name` with the challenge
    /// `plugins.approval_challenge` gave this connection for the same hash and digest. The daemon
    /// checks the caller again, uses the challenge up, recomputes the folder's hash and run summary
    /// and requires them to equal the challenged ones. An approval that fails any check records
    /// nothing and says why (`approved: false` with `reason`). Until the OS presence check is built,
    /// no approval counts: a release daemon records nothing, and a debug daemon records `dev`
    /// approvals, which release daemons ignore.
    pub PluginsApprove("plugins.approve"): PluginsApproveParams => PluginsApproveResult
);

wire!(
    pub struct PluginsApproveParams {
        pub name: String,
        pub sha256: String,
        pub runs_digest: String,
        pub challenge: String,
        // `skill` approves an installed skill folder (`<config>/skills/<name>`) instead of a plugin:
        // the same single-use challenge, with the skill's content hash and a constant digest.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kind: Option<String>,
    }
);

wire!(
    pub struct PluginsApproveResult {
        pub approved: bool,
        // The approval's kind when recorded: `counted`, `dialog-only` or `dev`.
        pub kind: Option<String>,
        // Why nothing was recorded.
        pub reason: Option<String>,
    }
);

// ---- Plugin secrets ----

method!(
    /// `plugins.set_secret`: saves the value of one `${VAR}` a plugin's server needs in the secret
    /// store, as `plugin.<plugin>.<var>` (lowercased). Only a plugin installed from a marketplace or
    /// by an agent reads saved secrets, and only a variable its servers name. The value is never
    /// returned, logged or written anywhere but the secret store. Setting a secret is not an approval.
    pub PluginsSetSecret("plugins.set_secret"): PluginsSetSecretParams => PluginsSecretResult
);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PluginsSetSecretParams {
    pub name: String,
    pub variable: String,
    pub value: String,
}

// The value stays out of any `{:?}` of the request.
impl std::fmt::Debug for PluginsSetSecretParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginsSetSecretParams")
            .field("name", &self.name)
            .field("variable", &self.variable)
            .field("value", &"<hidden>")
            .finish()
    }
}

method!(
    /// `plugins.delete_secret`: removes one saved secret of a plugin.
    pub PluginsDeleteSecret("plugins.delete_secret"): PluginsDeleteSecretParams => PluginsSecretResult
);

wire!(
    pub struct PluginsDeleteSecretParams {
        pub name: String,
        pub variable: String,
    }
);

wire!(
    pub struct PluginsSecretResult {
        pub name: String,
        pub variable: String,
        // The secret store's name for it, `plugin.<plugin>.<var>`.
        pub secret: String,
        // For a delete: whether there was one.
        pub changed: bool,
    }
);

// ---- Repository suggestions ----

method!(
    /// `plugins.suggestions`: the marketplaces and plugins a trusted project's own
    /// `.imperium/config.toml` offers (`[plugins] suggest_marketplaces`, `suggest_plugins`). The text
    /// of an offer is **repository data**: show it to the user as text, never run it, and never give
    /// it to a model. An offer adds, fetches, installs and enables nothing.
    pub PluginsSuggestions("plugins.suggestions"): PluginsSuggestionsParams => PluginsSuggestionsResult
);

wire!(
    pub struct PluginsSuggestionsParams {
        // An environment (id or name).
        pub environment: String,
    }
);

wire!(
    pub struct PluginsSuggestionsResult {
        // The environment's project folder the offers come from, canonical; none when it has none.
        pub source_folder: Option<String>,
        // The folder is in `mcp.trusted_projects`. Offers of an untrusted folder are refused (see
        // `environments.config`) and none are listed.
        pub trusted: bool,
        // The user muted this folder ("no suggestions from this project"): nothing is offered.
        pub muted: bool,
        pub marketplaces: Vec<SuggestedMarketplace>,
        pub plugins: Vec<SuggestedPlugin>,
    }
);

wire!(
    pub struct SuggestedMarketplace {
        // What `plugins.dismiss_suggestion` takes.
        pub key: String,
        // A git URL, `owner/repo` or a folder, as the repository wrote it (untrusted text).
        pub source: String,
        pub revision: Option<String>,
        // The file the offer is from.
        pub file: String,
        // A marketplace with this source is already added.
        pub added: bool,
    }
);

wire!(
    pub struct SuggestedPlugin {
        // What `plugins.dismiss_suggestion` takes.
        pub key: String,
        // `name@marketplace`, as the repository wrote it (untrusted text).
        pub id: String,
        pub file: String,
        // The marketplace the id names is already added.
        pub marketplace_added: bool,
        // A plugin with this id is already installed.
        pub installed: bool,
    }
);

method!(
    /// `plugins.dismiss_suggestion`: dismisses one offer (`key`), or, with `source_folder` (the
    /// canonical folder `plugins.suggestions` gave), mutes every suggestion from that project. Give
    /// exactly one of the two. Neither adds, fetches, installs or enables anything.
    pub PluginsDismissSuggestion("plugins.dismiss_suggestion"): PluginsDismissSuggestionParams => PluginsDismissSuggestionResult
);

wire!(
    pub struct PluginsDismissSuggestionParams {
        pub environment: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub source_folder: Option<String>,
    }
);

wire!(
    pub struct PluginsDismissSuggestionResult {
        // The offer was dismissed, or the project muted.
        pub dismissed: bool,
        pub muted: bool,
    }
);
