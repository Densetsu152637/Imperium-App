use super::*;

/// Pets (see docs/16-pets.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PetSettings {
    pub enabled: bool,
    /// The pet's id; the first found when unset.
    pub pet: Option<String>,
    /// Folders of Pixel Pets v3 packages, besides `<config>/pets`.
    pub folders: Vec<PathBuf>,
    pub sleep_after_minutes: u64,
    pub fidget: bool,
    /// Run the selected pet package's WebAssembly behaviour (`imperium.behaviour`). Off by
    /// default, and only the user turns it on: it is code from the package.
    pub behaviours: bool,
}

impl Default for PetSettings {
    fn default() -> Self {
        PetSettings {
            enabled: true,
            pet: None,
            folders: Vec::new(),
            sleep_after_minutes: 5,
            fidget: true,
            behaviours: false,
        }
    }
}

/// Local web search: how the SearXNG the daemon runs on this computer searches. The daemon reads
/// it when it starts the server, and starts it again when a search finds that it changed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalSearchSettings {
    /// The search engines that are on: names of [`local_search_engines`].
    pub engines: Vec<String>,
    /// `off`, `moderate` or `strict`.
    pub safe_search: String,
    /// How long one engine may take to answer, in seconds.
    pub timeout_s: u64,
    /// Without a search for this long the server stops, in seconds; 0 keeps it running.
    pub idle_stop_s: u64,
}

impl Default for LocalSearchSettings {
    fn default() -> Self {
        LocalSearchSettings {
            engines: default_local_search_engines(),
            safe_search: "off".into(),
            timeout_s: 3,
            idle_stop_s: 30 * 60,
        }
    }
}

impl LocalSearchSettings {
    /// The engines that are on and that this Imperium can run. A saved name can stop being usable
    /// when an update changes the pinned SearXNG; it is left out then, never an error at start.
    pub fn usable_engines(&self) -> Vec<String> {
        let known = local_search_engines();
        let mut usable: Vec<String> = Vec::new();
        for name in &self.engines {
            if known.contains(name) && !usable.contains(name) {
                usable.push(name.clone());
            }
        }
        usable
    }

    /// What loading checks.
    pub(super) fn validate(&self) -> Result<(), String> {
        if !matches!(self.safe_search.as_str(), "off" | "moderate" | "strict") {
            return Err("web.local.safe_search must be off, moderate, or strict".into());
        }
        if !(1..=30).contains(&self.timeout_s) {
            return Err("web.local.timeout_s must be between 1 and 30".into());
        }
        if self.idle_stop_s > 7 * 24 * 3600 {
            return Err("web.local.idle_stop_s must be at most 604800 (7 days)".into());
        }
        Ok(())
    }
}

/// Whether `engines` may be saved as `web.local.engines`: at least one, each of
/// [`local_search_engines`]. Checked when the setting is written; loading only leaves out what
/// cannot be used ([`LocalSearchSettings::usable_engines`]).
pub fn check_local_search_engines(engines: &[String]) -> Result<(), String> {
    if engines.is_empty() {
        return Err(
            "web.local.engines needs at least one engine; to turn search off set web.search to none"
                .into(),
        );
    }
    let known = local_search_engines();
    let listed = |list, name: &str| engine_names(list).any(|other| other == name);
    for name in engines {
        if listed(ENGINES_REFUSED, name) {
            return Err(format!(
                "web.local.engines may not have {name}: it solves a challenge page to get its \
                 results, and Imperium never gets past bot protection"
            ));
        }
        if listed(ENGINES_OPTIONAL, name) {
            return Err(format!(
                "web.local.engines may not have {name}: it starts only with a contact address that \
                 is sent to its operator, and there is no setting for one"
            ));
        }
        if !known.contains(name) {
            return Err(format!(
                "web.local.engines has {name:?}; each entry must be one of {}",
                known.join(", ")
            ));
        }
    }
    Ok(())
}

// The lists of the pinned SearXNG, which `scripts/searxng-pin.sh` and its reviewer keep.
const ENGINES: &str = include_str!("../../../../runtimes/searxng/engines.txt");
const ENGINES_EXTRA: &str = include_str!("../../../../runtimes/searxng/engines-extra.txt");
const ENGINES_EXCLUDED: &str = include_str!("../../../../runtimes/searxng/engines-excluded.txt");
const ENGINES_OPTIONAL: &str = include_str!("../../../../runtimes/searxng/engines-optional.txt");
const ENGINES_REFUSED: &str = include_str!("../../../../runtimes/searxng/engines-refused.txt");

/// The names in one of those lists.
fn engine_names(list: &'static str) -> impl Iterator<Item = &'static str> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// The engines local search uses unless the user chose others: upstream's defaults for web search
/// and the ones Imperium adds.
pub fn default_local_search_engines() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in engine_names(ENGINES).chain(engine_names(ENGINES_EXTRA)) {
        if !names.iter().any(|known| known == name) {
            names.push(name.into());
        }
    }
    names
}

/// Every engine `web.local.engines` may name: the defaults, then the ones that are off by default.
pub fn local_search_engines() -> Vec<String> {
    let mut names = default_local_search_engines();
    for name in engine_names(ENGINES_EXCLUDED) {
        let unusable = engine_names(ENGINES_OPTIONAL)
            .chain(engine_names(ENGINES_REFUSED))
            .any(|other| other == name);
        if !unusable && !names.iter().any(|known| known == name) {
            names.push(name.into());
        }
    }
    names
}

/// Web tools (see docs/05-tools-and-isolation.md#built-in-tools).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WebSettings {
    /// Offer `web_fetch` and `web_search` to agents.
    pub enabled: bool,
    /// `local` (SearXNG run by the daemon, once the user installed it), `searxng`, `brave`,
    /// `tavily`, `kagi`, `exa`, or `none`, which turns search off.
    pub search: String,
    /// The SearXNG of `local`.
    pub local: LocalSearchSettings,
    /// A SearXNG instance with the JSON format enabled.
    pub searxng_url: String,
    /// The key for Brave, Tavily, Kagi, or Exa, from the keychain; a provider's own key
    /// below wins over it.
    pub api_key: Option<SecretRef>,
    /// Providers tried in this order after `search` when it is blocked, fails or finds
    /// nothing: names from `local`, `searxng`, `brave`, `tavily`, `kagi`, `exa`. Empty: no fallback.
    pub search_fallback: Vec<String>,
    /// Brave Search API key, from the keychain.
    pub brave_key: Option<SecretRef>,
    /// Tavily key, from the keychain.
    pub tavily_key: Option<SecretRef>,
    /// Kagi Search API token, from the keychain.
    pub kagi_key: Option<SecretRef>,
    /// Exa key, from the keychain.
    pub exa_key: Option<SecretRef>,
    /// When `web_fetch` meets a CAPTCHA or bot-protection challenge, ask the Wayback Machine
    /// for an archived copy of a public page (and say it is archived). Off by default.
    pub archive_fallback: bool,
    /// Domains `web_fetch` may read without asking (subdomains included).
    pub allow_domains: Vec<String>,
    /// How long `web_fetch` reuses a page it has read, in seconds; 0 turns the cache off.
    pub cache_ttl_s: u64,
    /// The most disk the `web_fetch` cache may use, in MB; 0 turns the cache off.
    pub cache_max_mb: u64,
    /// `respect` (refuse pages `robots.txt` disallows) or `off`.
    pub robots: String,
    /// With `respect`, what an unreadable `robots.txt` (a server error, no connection) means:
    /// `allow` (fail open) or `deny` (fail closed).
    pub robots_unreachable: String,
    /// Offer browser tools (Chrome, Chromium, or Edge over CDP).
    pub browser: bool,
    /// The browser to drive; found automatically when empty.
    pub browser_path: Option<PathBuf>,
    /// Run the browser without a window (the desktop app mirrors it either way).
    pub headless: bool,
    /// The folder `browser_download` saves into; empty means a `downloads` folder inside the
    /// session's scratch folder (or its working folder when it has none).
    pub download_dir: Option<PathBuf>,
    /// The largest file `browser_download` saves, in MB; 0 turns downloads off.
    pub download_max_mb: u64,
}

impl Default for WebSettings {
    fn default() -> Self {
        WebSettings {
            enabled: true,
            search: "local".into(),
            local: LocalSearchSettings::default(),
            searxng_url: String::new(),
            api_key: None,
            search_fallback: Vec::new(),
            brave_key: None,
            tavily_key: None,
            kagi_key: None,
            exa_key: None,
            archive_fallback: false,
            allow_domains: Vec::new(),
            cache_ttl_s: 900,
            cache_max_mb: 50,
            robots: "respect".into(),
            robots_unreachable: "allow".into(),
            browser: true,
            browser_path: None,
            headless: true,
            download_dir: None,
            download_max_mb: 25,
        }
    }
}
