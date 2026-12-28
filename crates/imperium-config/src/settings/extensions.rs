use super::*;

/// Where plugins are loaded from, besides `<config>/plugins`, and what loads up front.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ExtensionSettings {
    /// Plugin folders, or folders of plugins, in the Claude Code layout.
    #[serde(default)]
    pub plugin_dirs: Vec<PathBuf>,
    /// Plugins, by name, that are found but not loaded.
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
    /// Load skills and plugins on first use: agents start with only each one's name and
    /// description. Off, every skill's instructions are in the prompt and every plugin's
    /// servers start with the session.
    #[serde(default = "default_true")]
    pub lazy: bool,
    /// Skills and plugins, by name, loaded up front even when `lazy` is on.
    #[serde(default)]
    pub eager: Vec<String>,
}

impl Default for ExtensionSettings {
    fn default() -> Self {
        ExtensionSettings {
            plugin_dirs: Vec::new(),
            disabled_plugins: Vec::new(),
            lazy: true,
            eager: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HookSettings {
    /// `session.start`, `session.end`, `prompt.submit`, `turn.start`, `turn.end`,
    /// `tool.before`, `tool.after`, `agent.spawn`, `agent.complete`, `permission.requested`, or
    /// `github.pr.review` (Claude Code names such as `PreToolUse` also work).
    pub event: String,
    /// Tool names, `|`-separated; empty matches every tool.
    #[serde(default)]
    pub matcher: String,
    /// The command to run; or `url`, not both.
    #[serde(default)]
    pub command: String,
    /// An HTTP hook: the payload is POSTed here (`https`, or `http` to this machine).
    #[serde(default)]
    pub url: Option<String>,
    /// An HTTP hook's extra headers; a value may use `${secret:name}` (the keychain).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

/// MCP servers available to every session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct McpSettings {
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerSettings>,
    /// Project folders whose `.mcp.json` servers may start. Other projects' files are reported
    /// but not run, since a cloned repository could otherwise run any command.
    #[serde(default)]
    pub trusted_projects: Vec<PathBuf>,
    /// `[mcp.builtin]`: the servers Imperium ships.
    #[serde(default)]
    pub builtin: McpBuiltinSettings,
}

/// Whether the built-in `lookup` server is on when no file says.
pub const LOOKUP_SERVER_DEFAULT: bool = false;

/// `[mcp.builtin.lookup]`: the built-in reference server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct McpLookupSettings {
    pub enabled: bool,
}

impl Default for McpLookupSettings {
    fn default() -> Self {
        Self {
            enabled: LOOKUP_SERVER_DEFAULT,
        }
    }
}

/// `[mcp.builtin]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct McpBuiltinSettings {
    pub lookup: McpLookupSettings,
}

impl McpSettings {
    /// Whether `folder` is one of the trusted projects (compared as the same folder, whatever
    /// its spelling). Trust covers what a repository's own files would run: its `.mcp.json`
    /// servers, and the servers and plugins of an environment's `.imperium/config.toml`.
    pub fn trusts(&self, folder: &Path) -> bool {
        self.trusted_projects.iter().any(|trusted| {
            match (trusted.canonicalize(), folder.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => trusted == folder,
            }
        })
    }
}

/// One `[mcp.servers.<name>]` entry: a local command or a streamable-HTTP URL.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct McpServerSettings {
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Environment variables read from the keychain, such as API tokens:
    /// `secret_env = { GITHUB_TOKEN = { secret = "github" } }`.
    #[serde(default)]
    pub secret_env: BTreeMap<String, SecretRef>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Sent as `Authorization: Bearer <secret>` to an HTTP server.
    #[serde(default)]
    pub bearer_token: Option<SecretRef>,
    /// Tools that run without asking, by MCP tool name, or `"*"` for all of them.
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub timeout_s: Option<u64>,
    /// Lets the server ask the session's model to write replies (MCP sampling); each request
    /// still waits for the user's approval. Set in the user's own config only: a repository's
    /// servers never get it, and the connector forms leave it as it is.
    #[serde(default)]
    pub sampling: bool,
    /// Tools that only read, by MCP tool name: a Ratio harness may stop a call to one at once, and
    /// call it from a frame with fewer tools than the session. It skips no question (`allow`
    /// does). Set in the user's own config only: a server's or a repository's claim never counts,
    /// and the connector forms leave it as it is.
    #[serde(default)]
    pub read_only_tools: Vec<String>,
    /// Process caps for this local stdio connector, from the user's configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<crate::NamedLimits>,
    /// The connector catalogue entry it was added from, if any.
    #[serde(default)]
    pub catalog: Option<String>,
    /// `[mcp.servers.<name>.oauth]`: the client the user registered with the server's
    /// authorization server. From the user's own config only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpOAuthSettings>,
}

/// A client registered by hand, for a server whose authorization server offers no automatic
/// registration.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct McpOAuthSettings {
    pub client_id: String,
    /// The keychain secret holding the client secret, for a confidential client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<SecretRef>,
    /// The loopback port the redirect address was registered with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
}

impl McpServerSettings {
    /// Sets the client the user registered (`[mcp.servers.<name>.oauth]`).
    pub fn set_oauth(
        &mut self,
        client_id: impl Into<String>,
        client_secret: Option<SecretRef>,
        callback_port: Option<u16>,
    ) {
        self.oauth = Some(McpOAuthSettings {
            client_id: client_id.into(),
            client_secret,
            callback_port,
        });
    }
}

impl Default for McpServerSettings {
    fn default() -> Self {
        McpServerSettings {
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            secret_env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            bearer_token: None,
            allow: Vec::new(),
            enabled: true,
            timeout_s: None,
            sampling: false,
            read_only_tools: Vec::new(),
            limits: None,
            catalog: None,
            oauth: None,
        }
    }
}

pub(super) fn enabled() -> bool {
    true
}

/// The official marketplace's name: reserved for [`OFFICIAL_MARKETPLACE_SOURCE`] in every layer.
pub const OFFICIAL_MARKETPLACE: &str = "claude-plugins-official";

/// The official marketplace's source, pinned in the build: Anthropic's Claude Code documentation
/// (https://code.claude.com/docs/en/discover-plugins) adds it with
/// `/plugin marketplace add anthropics/claude-plugins-official`, a GitHub repository with
/// `.claude-plugin/marketplace.json` whose `name` is `claude-plugins-official`.
pub const OFFICIAL_MARKETPLACE_SOURCE: &str = "anthropics/claude-plugins-official";

/// Plugin marketplaces by name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PluginSettings {
    /// `[plugins.marketplaces.<name>]`. The official marketplace is built in (and may be turned
    /// off); an entry the user adds is read from its source.
    #[serde(default)]
    pub marketplaces: BTreeMap<String, MarketplaceSettings>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        PluginSettings {
            marketplaces: BTreeMap::from([(
                OFFICIAL_MARKETPLACE.to_string(),
                MarketplaceSettings {
                    source: OFFICIAL_MARKETPLACE_SOURCE.to_string(),
                    revision: None,
                    enabled: true,
                },
            )]),
        }
    }
}

/// One `[plugins.marketplaces.<name>]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MarketplaceSettings {
    /// A git URL, a folder on this machine, or `owner/repo` on GitHub.
    pub source: String,
    /// A branch, tag, or commit (git only).
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

/// Whether two marketplace sources name the same repository: `owner/repo` is
/// `https://github.com/owner/repo.git`, GitHub names are case-insensitive, and a trailing `/` or
/// `.git` does not matter. Any other source compares as written.
pub fn same_marketplace_source(a: &str, b: &str) -> bool {
    fn canonical(source: &str) -> String {
        let source = source.trim();
        let shorthand = source.split_once('/').is_some_and(|(owner, repo)| {
            let part = |text: &str| {
                !text.is_empty()
                    && !text.starts_with(['.', '-'])
                    && text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            };
            part(owner) && part(repo)
        });
        let github = if shorthand {
            Some(source.to_string())
        } else {
            source
                .strip_prefix("https://github.com/")
                .map(|rest| rest.trim_end_matches('/').to_string())
        };
        match github {
            Some(path) => {
                let path = path.strip_suffix(".git").unwrap_or(&path);
                format!("github:{}", path.to_ascii_lowercase())
            }
            None => source.to_string(),
        }
    }
    canonical(a) == canonical(b)
}

fn socket_on() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DaemonSettings {
    pub port: u16,
    /// Whether the daemon also listens on a same-user local socket; see `imperium-ipc`. On by
    /// default (the built-in defaults layer and a missing key alike).
    #[serde(default = "socket_on")]
    pub socket: bool,
    /// Server mode (docs/02-architecture.md#server-mode-implemented): refuses the desktop-only
    /// features and the container tier, and says so in the handshake. It only ever removes
    /// capabilities.
    #[serde(default)]
    pub server: bool,
    /// The folder of the local socket (`daemon.sock`), on Unix; unset means `<data>/ipc`. The
    /// server image sets it to a folder bind-mounted from the host, which the daemon accepts
    /// only if it is its own, a real folder and mode 0700, and where it also writes
    /// `endpoint.json` for `imperium remote connect --server-dir`. Read only from the user's own
    /// `config.toml` and the environment.
    #[serde(default)]
    pub socket_dir: Option<PathBuf>,
}
