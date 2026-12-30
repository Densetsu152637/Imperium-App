//! `local_search.*`: the search server the daemon runs on this computer (`web.search = "local"`):
//! what is installed, and installing, updating, switching and removing it.

use super::*;

method!(
    /// `local_search.status`: whether local search is installed and running, what installing it would
    /// download, and what its engines last said. It downloads nothing and starts nothing.
    pub LocalSearchStatus("local_search.status"): LocalSearchStatusParams => LocalSearchStatusResult
);

method!(
    /// `local_search.install`: downloads and installs the SearXNG this Imperium pins, in the
    /// background; `local_search.status` reports the job. The call is the user's yes: `commit` is the
    /// one of the offer that was shown, and any other is refused. Only a process of the user's own on
    /// the local socket may call it, like every method here but `local_search.status`.
    pub LocalSearchInstall("local_search.install"): LocalSearchInstallParams => LocalSearchJob
);

method!(
    /// `local_search.update`: [`LocalSearchInstall`] for a computer that has an older one, which is
    /// kept to go back to.
    pub LocalSearchUpdate("local_search.update"): LocalSearchInstallParams => LocalSearchJob
);

method!(
    /// `local_search.use`: switches to an install that is on this computer already, and lets one that
    /// kept failing start again. It downloads nothing.
    pub LocalSearchUse("local_search.use"): LocalSearchUseParams => LocalSearchStatusResult
);

method!(
    /// `local_search.remove`: stops the server and deletes every install of it. The settings stay as
    /// they are, `web.search` included.
    pub LocalSearchRemove("local_search.remove"): LocalSearchRemoveParams => LocalSearchStatusResult
);

wire_default!(
    pub struct LocalSearchStatusParams {}
);

wire_default!(
    pub struct LocalSearchInstallParams {
        /// The full commit of the offer the user approved (`LocalSearchOffer.commit`). An empty
        /// value, or a commit this Imperium does not pin, is refused.
        #[serde(default)]
        pub commit: String,
    }
);

wire_default!(
    pub struct LocalSearchUseParams {
        /// An installed commit, or at least its first twelve characters.
        #[serde(default)]
        pub commit: String,
    }
);

wire_default!(
    pub struct LocalSearchRemoveParams {}
);

wire!(
    pub struct LocalSearchStatusResult {
        /// `stopped` is installed and idle: the next search starts it. `failed` is installed and not
        /// started any more, with the reason in `problem`.
        #[ts(type = "\"not_installed\" | \"stopped\" | \"starting\" | \"running\" | \"failed\"")]
        pub state: String,
        /// Whether `web.search` or `web.search_fallback` names `local`.
        pub selected: bool,
        /// The commit in use.
        pub commit: Option<String>,
        /// The one kept to go back to.
        pub previous: Option<String>,
        /// The commit this Imperium installs.
        pub pinned: String,
        /// The one in use is not `pinned`.
        pub update_available: bool,
        /// What installing or updating downloads; `None` when `pinned` is in use.
        pub offer: Option<LocalSearchOffer>,
        /// The latest install or update since the daemon started.
        pub job: Option<LocalSearchJob>,
        pub engines: Vec<LocalSearchEngine>,
        /// Why the server failed last, with the end of its log; `None` once it started again.
        pub problem: Option<String>,
        /// The licence of SearXNG, and where its source is.
        pub licence: String,
        pub source: String,
    }
);

wire!(
    pub struct LocalSearchOffer {
        /// What `local_search.install` or `local_search.update` takes as the approval.
        pub commit: String,
        pub downloads: Vec<LocalSearchDownload>,
        /// Estimated disk space once installed, in MiB.
        #[ts(type = "number")]
        pub disk_mib: u64,
        /// The folder it goes in.
        pub destination: String,
        /// Names of `UV_*` and `PIP_*` environment variables that are set and that the install
        /// ignores.
        pub ignored_environment: Vec<String>,
    }
);

wire!(
    pub struct LocalSearchDownload {
        pub what: String,
        pub from: String,
        /// An estimate.
        #[ts(type = "number")]
        pub approx_mib: u64,
        /// The digest it must have; `None` where each file is checked against a list of its own.
        pub sha256: Option<String>,
    }
);

wire!(
    pub struct LocalSearchJob {
        #[ts(type = "\"install\" | \"update\"")]
        pub action: String,
        pub commit: String,
        #[ts(type = "\"running\" | \"done\" | \"failed\"")]
        pub state: String,
        /// What it is doing, or did last.
        pub step: String,
        /// The last lines the install printed.
        pub log: Vec<String>,
        /// Why it failed.
        pub message: Option<String>,
    }
);

wire!(
    pub struct LocalSearchEngine {
        pub name: String,
        /// `web.local.engines` has it.
        pub enabled: bool,
        /// The kind of refusal it is paused for; `None` when it is not paused.
        #[ts(type = "\"captcha\" | \"too_many_requests\" | \"access_denied\" | \"other\" | null")]
        pub suspended: Option<String>,
        /// Until when, in milliseconds since 1970.
        #[ts(type = "number | null")]
        pub suspended_until_ms: Option<u64>,
    }
);
