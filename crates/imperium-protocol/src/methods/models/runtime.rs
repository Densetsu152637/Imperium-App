use super::*;

/// `runtime.status`: the llama.cpp runtime local GGUF models use, whether it runs, and whether
/// it sees the GPU, with what to do when something is wrong. It runs `llama-server --version`
/// and `--list-devices`, which load no model.
#[derive(Debug)]
pub struct RuntimeStatus;

impl Method for RuntimeStatus {
    const NAME: &'static str = "runtime.status";
    type Params = RuntimeStatusParams;
    type Result = RuntimeStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeStatusParams {}

/// `runtime.set_server`: uses an existing `llama-server` (`runtime.llamacpp.custom_path` in
/// the user's config file), or the runtime pack again when `path` is null; with `build`, that
/// installed llama.cpp build of Imperium's (a rollback). Applies to models loaded from then on.
#[derive(Debug)]
pub struct RuntimeSetServer;

impl Method for RuntimeSetServer {
    const NAME: &'static str = "runtime.set_server";
    type Params = RuntimeSetServerParams;
    type Result = RuntimeStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeSetServerParams {
    /// The `llama-server` executable; null to go back to the runtime pack.
    #[serde(default)]
    pub path: Option<String>,
    /// An installed llama.cpp build of Imperium's to use, such as `b12180` (`imperium runtime use
    /// --build`, a rollback to the one kept before an update); refused together with `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeStatusResult {
    /// `custom` (your own `llama-server`), `pack` (llama.cpp's build installed by
    /// `runtime.install`, or the one it would install when `installed` is false), or
    /// `detected` (a `llama-server` found on this machine, used while none is installed).
    #[ts(type = "\"custom\" | \"pack\" | \"detected\"")]
    pub source: String,
    /// The installed build when `source` is `pack`, such as `windows-x64-cuda13`.
    pub pack: String,
    /// The build that suits this machine best, which `runtime.install` tries first.
    pub suggested_pack: String,
    pub server_path: String,
    /// The `llama-server` file exists.
    pub installed: bool,
    /// It starts and answers.
    pub runs: bool,
    /// Its `--version` line.
    pub version: Option<String>,
    pub devices: Vec<RuntimeDevice>,
    /// Whether it sees a GPU; null when that could not be told.
    pub gpu_visible: Option<bool>,
    /// What is wrong and what to do, when something is.
    pub problem: Option<String>,
    /// How models will run, in a sentence.
    pub summary: String,
    pub llama_cpp_ref: String,
    /// Other `llama-server` executables found on this machine (on `PATH`, common build
    /// folders, and unpacked downloads in the home and Downloads folders), offered to the
    /// user. None is run or chosen automatically; `runtime.set_server` adopts one.
    pub candidates: Vec<String>,
    /// The latest runtime pack installation since the daemon started.
    pub install: Option<RuntimeInstallJob>,
    /// The backend models run on, in words: `CUDA 13`, `CUDA`, `Vulkan`, `Metal`, `ROCm`, or
    /// `CPU` (an installed build's, else the GPUs the server lists).
    pub backend: String,
    /// `runtime.llamacpp.auto_install`: the official build is offered for download the first
    /// time a local model needs one and none usable is there; it waits for the user's yes.
    pub auto_install: bool,
    /// The llama.cpp build number of the server in use (from `--version`), when known.
    #[ts(type = "number | null")]
    pub build: Option<u64>,
    /// The build number of the release Imperium pins (`llama_cpp_ref`).
    #[ts(type = "number | null")]
    pub pinned_build: Option<u64>,
    /// How the server in use was installed: `managed` (Imperium's build), `winget`, `scoop`,
    /// `chocolatey`, `homebrew`, `lmstudio`, `folder` (a checkout or unpacked archive), or
    /// `other`.
    #[ts(
        type = "\"managed\" | \"winget\" | \"scoop\" | \"chocolatey\" | \"homebrew\" | \"lmstudio\" | \"folder\" | \"other\""
    )]
    pub install_kind: String,
    /// An update the server in use can have, when it is older than the pinned release or
    /// lacks a flag Imperium passes.
    pub update: Option<RuntimeUpdateOffer>,
    /// The latest package-manager update since the daemon started.
    pub update_job: Option<RuntimeUpdateJob>,
    /// The newest llama.cpp release and whether it is newer than the server in use, as the last
    /// daily check read it (`runtime.check_update` makes one); null before the first.
    #[serde(default)]
    pub update_check: Option<RuntimeUpdateCheck>,
    /// Downloads on offer, none started: each waits for the user's yes (the Download button,
    /// or the command it names). Empty while local models are off.
    #[serde(default)]
    pub offers: Vec<RuntimeDownloadOffer>,
}

/// `runtime.check_update`: looks for a newer llama.cpp release on GitHub (`ggml-org/llama.cpp`,
/// the latest release, not the pinned one) and says what updating the server in use would
/// download and where it would go. At most one request a day unless `force`, and none when
/// `runtime.llamacpp.check_updates` is off (then only `force` asks). It downloads nothing.
/// Refused while local models are off.
#[derive(Debug)]
pub struct RuntimeCheckUpdate;

impl Method for RuntimeCheckUpdate {
    const NAME: &'static str = "runtime.check_update";
    type Params = RuntimeCheckUpdateParams;
    type Result = RuntimeUpdateCheck;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeCheckUpdateParams {
    /// Ask GitHub now, whatever the last check and the setting say (the user asked).
    #[serde(default)]
    pub force: bool,
}

/// What the check for a newer llama.cpp found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeUpdateCheck {
    /// `runtime.llamacpp.check_updates`: the daily check is on.
    pub enabled: bool,
    /// Unix seconds of the last check that reached GitHub; null before the first.
    #[ts(type = "number | null")]
    pub checked_at: Option<u64>,
    /// The newest release, such as `b12900`; null before the first check.
    pub latest: Option<String>,
    /// The release of the server in use, such as `b12823`, when known.
    pub current: Option<String>,
    /// `latest` is a newer build than `current`.
    pub available: bool,
    /// Where updating would put it: `machine` (the machine-wide folder `target_dir` names, for
    /// every user, after an administrator prompt; declined, it goes to the user's own folder),
    /// `managed` (beside Imperium's other builds in the user's folder; the one in use stays for
    /// rollback), `beside` (a new folder next to the llama.cpp folder
    /// `runtime.llamacpp.custom_path` names, which is never modified), or `unsupported` (this
    /// install is updated another way; `message` says how).
    #[ts(type = "\"machine\" | \"managed\" | \"beside\" | \"unsupported\"")]
    pub target: String,
    /// The folder the new build would be installed in.
    pub target_dir: Option<String>,
    /// The build it would install, such as `windows-x64-cuda13`.
    pub pack: Option<String>,
    /// Bytes it would download, with its runtime libraries; null when not known.
    #[ts(type = "number | null")]
    pub bytes: Option<u64>,
    /// The files it would download, each as `name sha256:<hex>`: the digest the release lists
    /// and the download is verified against. Shown with the approval.
    #[serde(default)]
    pub digests: Vec<String>,
    /// Where it is downloaded from, over HTTPS and verified against the release's SHA-256 digests.
    pub source: String,
    /// What to do, or why no update is offered, in words.
    pub message: Option<String>,
}

/// A download Imperium offers and waits for a yes to: llama.cpp when local models are on and
/// no runtime is there, or vLLM when a Hugging Face model folder needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeDownloadOffer {
    /// What it sets up: `llamacpp` or `vllm`.
    #[ts(type = "\"llamacpp\" | \"vllm\"")]
    pub runtime: String,
    /// Where it comes from.
    pub source: String,
    /// What it downloads and why, in words.
    pub message: String,
    /// Bytes to download when known (llama.cpp's, from the last check of the latest release).
    #[ts(type = "number | null")]
    pub bytes: Option<u64>,
    /// The command that approves it from a terminal; it shows the size and asks first.
    pub command: String,
}

/// `runtime.update`: installs the latest verified llama.cpp release beside the build in use and
/// switches to it once it starts and sees the GPU, reporting `runtime.install_progress`. For
/// Imperium's own build the old build stays for rollback (at most two are kept); for a
/// `runtime.llamacpp.custom_path` the new build goes in a sibling folder and `custom_path` is
/// pointed at it, and the folder it named is left as it was. The call is the user's yes:
/// clients show the size, source and digests first. Refused while local models are off.
#[derive(Debug)]
pub struct RuntimeUpdate;

impl Method for RuntimeUpdate {
    const NAME: &'static str = "runtime.update";
    type Params = RuntimeUpdateParams;
    type Result = RuntimeInstallJob;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeUpdateParams {
    /// The release the user approved, such as `b12900` (`runtime.check_update`'s `latest`). The
    /// daemon updates to exactly that release and refuses when the latest has changed since;
    /// an empty value is refused.
    #[serde(default)]
    pub release: String,
    /// The user chose `release` by tag (`imperium runtime update --tag`) rather than being
    /// offered the latest: exactly that build is read and installed, whether or not it is the
    /// latest, and it need not be newer than the build in use.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub exact: bool,
}

/// How the `llama-server` in use can be brought up to date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeUpdateOffer {
    /// `package_manager`: `runtime.update_external` runs `command` (with
    /// `update_external = "auto"` the daemon runs it by itself while no model is loaded from
    /// the server); `use_managed`: a checkout or folder Imperium never modifies, so
    /// `runtime.install` installs Imperium's build, which is preferred from then on;
    /// `managed`: Imperium's build is installing the pinned release.
    #[ts(type = "\"package_manager\" | \"use_managed\" | \"managed\"")]
    pub action: String,
    /// The package manager's upgrade, such as `winget upgrade --id ggml.llamacpp ...`.
    pub command: Option<String>,
    /// Why, in a sentence.
    pub message: String,
}

/// `runtime.update_external`: runs the package manager's upgrade of the `llama-server` in use
/// (winget, scoop, Chocolatey, or Homebrew; that package only) in the background, reporting
/// `runtime.update_progress`. Refused while a model is loaded from it or for an install no
/// package manager owns.
#[derive(Debug)]
pub struct RuntimeUpdateExternal;

impl Method for RuntimeUpdateExternal {
    const NAME: &'static str = "runtime.update_external";
    type Params = RuntimeUpdateExternalParams;
    type Result = RuntimeUpdateJob;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeUpdateExternalParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeUpdateJob {
    /// The `llama-server` being updated.
    pub server_path: String,
    /// The command run.
    pub command: String,
    #[ts(type = "\"running\" | \"done\" | \"failed\"")]
    pub state: String,
    /// What the package manager printed (the last lines), or why it could not run.
    pub output: String,
}

/// Notification sent to every client when a package-manager update starts and ends. The
/// payload is a [`RuntimeUpdateJob`].
pub const RUNTIME_UPDATE_PROGRESS: &str = "runtime.update_progress";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeDevice {
    /// Such as `CUDA0` or `Vulkan0`.
    pub id: String,
    pub description: String,
    pub gpu: bool,
}

/// `runtime.install`: downloads and installs llama.cpp's own build for this machine from the
/// GitHub release the user approved (`release`) in the background, verified against the
/// release's SHA-256 digests and
/// falling back to the next build (CUDA 13, CUDA 12, Vulkan, CPU) when one does not run here,
/// reporting `runtime.install_progress`. Once done, new model loads use it (unless a custom
/// `llama-server` is set).
#[derive(Debug)]
pub struct RuntimeInstall;

impl Method for RuntimeInstall {
    const NAME: &'static str = "runtime.install";
    type Params = RuntimeInstallParams;
    type Result = RuntimeInstallJob;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeInstallParams {
    /// The release the user approved, such as `b12900`: the latest (as `runtime.check_update`
    /// showed it) or the pinned one. The daemon installs exactly that release and refuses when
    /// the latest has changed since; an empty value is refused.
    #[serde(default)]
    pub release: String,
    /// The one build to install, such as `windows-x64-vulkan` (`imperium runtime install
    /// --pack`); left out, the builds of `runtime.llamacpp.backend` are tried, best first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pack: Option<String>,
    /// The user asked to roll the machine-wide llama.cpp back for every user of the computer
    /// (`imperium runtime install --rollback`). Without it, a release older than the
    /// machine-wide build in use is installed for this user only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub rollback: bool,
    /// The user chose `release` by tag (`imperium runtime install --tag`): exactly that build
    /// is read and installed, whether or not it is the latest or the pinned one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeInstallJob {
    /// The build being installed; it changes when one does not run here and the next is tried.
    pub pack: String,
    #[ts(type = "\"running\" | \"done\" | \"failed\"")]
    pub state: String,
    #[ts(type = "number")]
    pub done_bytes: u64,
    /// Zero until the download's size is known.
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Why it failed, or where `llama-server` was installed.
    pub message: Option<String>,
}

/// Notification sent to every client as a runtime pack installs and when it ends. The payload
/// is a [`RuntimeInstallJob`].
pub const RUNTIME_INSTALL_PROGRESS: &str = "runtime.install_progress";

/// `runtime.vllm_status`: the managed vLLM install (protocol 0.132).
#[derive(Debug)]
pub struct RuntimeVllmStatus;

impl Method for RuntimeVllmStatus {
    const NAME: &'static str = "runtime.vllm_status";
    type Params = RuntimeVllmStatusParams;
    type Result = RuntimeVllmResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmStatusParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmResult {
    /// What Imperium installed, if anything.
    #[serde(default)]
    pub managed: Option<RuntimeVllmManaged>,
    /// What the daemon would start.
    pub launch: String,
    pub modes: Vec<RuntimeVllmMode>,
    pub restart_needed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub job: Option<RuntimeVllmJob>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmManaged {
    #[ts(type = "\"venv\" | \"docker\" | \"wsl\"")]
    pub mode: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub distro: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub size_bytes: Option<u64>,
    pub present: bool,
}

/// One way of installing vLLM, and whether this computer takes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmMode {
    #[ts(type = "\"venv\" | \"docker\" | \"wsl\"")]
    pub mode: String,
    pub allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

/// The install that runs or ran last; also the `runtime.vllm_progress` notification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmJob {
    #[ts(type = "\"running\" | \"done\" | \"failed\"")]
    pub state: String,
    pub step: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// Notification carrying a [`RuntimeVllmJob`].
pub const RUNTIME_VLLM_PROGRESS: &str = "runtime.vllm_progress";

/// `runtime.vllm_setup`: the user's own call: plan an install, or run the plan shown.
#[derive(Debug)]
pub struct RuntimeVllmSetup;

impl Method for RuntimeVllmSetup {
    const NAME: &'static str = "runtime.vllm_setup";
    type Params = RuntimeVllmSetupParams;
    type Result = RuntimeVllmSetupResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmSetupParams {
    #[ts(type = "\"venv\" | \"docker\" | \"wsl\"")]
    pub mode: String,
    /// Absent or false only returns the plan.
    #[serde(default)]
    pub approved: bool,
    /// The hash of the plan the user was shown; required with `approved`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plan_hash: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmSetupResult {
    pub plan: RuntimeVllmPlan,
    pub started: bool,
}

/// What an approved setup would do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmPlan {
    #[ts(type = "\"venv\" | \"docker\" | \"wsl\"")]
    pub mode: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub distro: Option<String>,
    pub lines: Vec<String>,
    pub hash: String,
}

/// `runtime.vllm_remove`: the user's own call: remove the managed install.
#[derive(Debug)]
pub struct RuntimeVllmRemove;

impl Method for RuntimeVllmRemove {
    const NAME: &'static str = "runtime.vllm_remove";
    type Params = RuntimeVllmRemoveParams;
    type Result = RuntimeVllmRemoveResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmRemoveParams {
    /// Absent or false only says what would go.
    #[serde(default)]
    pub approved: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeVllmRemoveResult {
    pub would_remove: String,
    pub removed: bool,
}
