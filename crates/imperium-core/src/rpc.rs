//! Request handling for one client connection.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine;
use imperium_engine::{QueueError, Session, SwitchError};
use imperium_protocol::agents::{
    AgentActivityParams, AgentActivityResult, AgentFreshConversationParams, AgentItemParams,
    AgentNoteDecideParams, AgentNoteWriteParams, AgentNotes, AgentPauseResult,
    EnvironmentAgentActivity, EnvironmentAgentCreate, EnvironmentAgentCreateParams,
    EnvironmentAgentCreated, EnvironmentAgentDelete, EnvironmentAgentFreshConversation,
    EnvironmentAgentItemContinue, EnvironmentAgentItemDiscard, EnvironmentAgentList,
    EnvironmentAgentListParams, EnvironmentAgentListResult, EnvironmentAgentNoteDecide,
    EnvironmentAgentNoteWrite, EnvironmentAgentNotes, EnvironmentAgentNotesClear,
    EnvironmentAgentPause, EnvironmentAgentRef, EnvironmentAgentRestart, EnvironmentAgentRestore,
    EnvironmentAgentResume, EnvironmentAgentUpdate, EnvironmentAgentUpdateParams, NoteProposal,
};
use imperium_protocol::budgets::{BudgetsGet, BudgetsGetParams, BudgetsSet, BudgetsUsage};
use imperium_protocol::initiative::{
    InitiativeDismiss, InitiativeGet, InitiativeReview, InitiativeStart, NoticeKind, NoticesList,
    NoticesListParams, NoticesListResult, NoticesMarkRead, NoticesMarkReadParams,
};
use imperium_protocol::jsonrpc::{ErrorObject, Request, RequestId, Response, codes};
use imperium_protocol::methods::{
    Accepted, ApprovalList, ApprovalListParams, ApprovalListResult, ApprovalRespond,
    ApprovalRespondParams, ApprovalRespondResult, BridgedToolInfo, Handshake, HandshakeParams,
    HandshakeResult, LocalModelList, LocalModelListParams, Method, ModInspect, ModInspectParams,
    ModInstall, ModInstallParams, ModList, ModListParams, ModelList, ModelListParams, Peer,
    PetInteract, PetInteractParams, PetInteractResult, PetList, PetListParams, PetListResult,
    PetStrip, PetStripParams, PetStripResult, PhoneDevices, PhoneDevicesParams, PhoneDevicesResult,
    PhonePair, PhonePairParams, PhonePairResult, PhoneRevoke, PhoneRevokeParams, PhoneRevokeResult,
    Ping, PingParams, PingResult, ProjectAgentRow, ProjectList, ProjectListParams,
    ProjectListResult, ProjectMessage, ProjectMessageParams, ProjectMessageResult, ScheduleList,
    ScheduleListParams, ScheduleListResult, ScheduleRun, ScheduleRunParams, ScheduleRunResult,
    SessionAnswer, SessionAnswerParams, SessionBundle, SessionBundleParams, SessionBundleRead,
    SessionBundleReadParams, SessionBundleRemove, SessionBundleRemoveParams, SessionCreate,
    SessionCreateParams, SessionCreateResult, SessionDelete, SessionDeleteParams, SessionErase,
    SessionEraseParams, SessionExport, SessionExportParams, SessionList, SessionListParams,
    SessionListResult, SessionPlanReviewRespond, SessionPlanReviewRespondParams, SessionRespond,
    SessionRespondParams, SessionRunTool, SessionRunToolParams, SessionRunToolResult,
    SessionSearch, SessionSearchParams, SessionSend, SessionSendParams, SessionSubscribe,
    SessionSubscribeParams, SessionSubscribeResult, SessionToolResult, SessionToolResultParams,
    SessionToolResultResult, SessionTools, SessionToolsParams, SessionToolsResult, Shutdown,
    ShutdownParams, ShutdownResult,
};
use imperium_protocol::methods::{ApiGet, ApiGetParams, ApiSet, ApiToken};
use imperium_protocol::methods::{
    DaemonAutostartGet, DaemonAutostartGetParams, DaemonAutostartSet, DaemonAutostartSetParams,
};
use imperium_protocol::methods::{
    EventsSubscribe, EventsSubscribeParams, EventsUnsubscribe, EventsUnsubscribeParams,
};
use imperium_protocol::methods::{
    PluginsApprovalChallenge, PluginsApprovalChallengeParams, PluginsApprove, PluginsApproveParams,
    PluginsBrowse, PluginsDeleteSecret, PluginsDeleteSecretParams, PluginsDismissSuggestion,
    PluginsDismissSuggestionParams, PluginsInspect, PluginsInspectFolder, PluginsInstall,
    PluginsList, PluginsListParams, PluginsMarketplaceAdd, PluginsMarketplaceList,
    PluginsMarketplaceListParams, PluginsMarketplaceRefresh, PluginsMarketplaceRemove,
    PluginsSetEnabled, PluginsSetEnabledParams, PluginsSetSecret, PluginsSetSecretParams,
    PluginsSuggestions, PluginsSuggestionsParams, PluginsUninstall, PluginsUpdate,
};
use imperium_protocol::methods::{
    SessionEvalCreate, SessionEvalCreateParams, SessionEvalResult, SessionPromptPreview,
};
use imperium_protocol::methods::{SystemHandoff, SystemHandoffParams, SystemHandoffResult};
use imperium_protocol::methods::{
    SystemLease, SystemLeaseParams, SystemLeaseResult, SystemLifetime, SystemLifetimeParams,
};
use imperium_protocol::permissions::{
    PermissionsAddRule, PermissionsApproveBlock, PermissionsApproveBlockResult, PermissionsBlocks,
    PermissionsBlocksResult, PermissionsGet, PermissionsGetParams, PermissionsScopedGet,
    PermissionsScopedSet, PermissionsSet,
};
use imperium_protocol::session::AgentEvent;
use imperium_protocol::{PROTOCOL_VERSION, ProtocolVersion};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::environments::EnvironmentError;
use crate::state::{CreateError, DaemonState, SessionOptions};
use imperium_engine::ModelError;
use imperium_protocol::methods::{
    BuiltinCommand, SessionAttach, SessionBuiltin, SessionFiles, SessionInit, VoiceConsentGrant,
    VoiceConsentList, VoiceConsentListResult, VoiceConsentRevoke, VoiceSpeak, VoiceStatus,
    VoiceStop, VoiceTarget, VoiceTranscribe, VoiceVoices,
};
use imperium_protocol::methods::{
    ConfigChanges, ConfigChangesParams, ConfigChangesResult, ConfigDescribe, ConfigDescribeParams,
    ConfigSet, ConfigSetParams, ConfigUndo, ConfigUndoParams, PersonalitiesList,
    PersonalitiesListParams,
};
use imperium_protocol::methods::{
    EnvironmentAddFolder, EnvironmentConfigGet, EnvironmentCreate, EnvironmentCreateParams,
    EnvironmentDelete, EnvironmentDeleteParams, EnvironmentDeletePreview, EnvironmentFolderParams,
    EnvironmentList, EnvironmentListParams, EnvironmentRef, EnvironmentRemoveFolder,
    EnvironmentRequestFolder, EnvironmentRequestMemory, EnvironmentTestRuntime, EnvironmentUpdate,
    EnvironmentUpdateParams,
};
use imperium_protocol::methods::{
    HfCard, HfFiles, HfSearch, ModelDownload, ModelDownloadCancel, ModelDownloadCancelParams,
    ModelDownloadCancelResult, ModelDownloads, ModelDownloadsParams, ModelDownloadsResult,
    ModelRecommend, ModelRemove,
};
use imperium_protocol::methods::{
    LegacyWorktreeDir, WorktreesList, WorktreesListParams, WorktreesLocation,
    WorktreesLocationParams, WorktreesLocationResult, WorktreesMerge, WorktreesMergeParams,
    WorktreesRemove, WorktreesRemoveParams, WorktreesSync, WorktreesSyncParams,
};
use imperium_protocol::methods::{
    McpCatalog, McpCatalogParams, McpInstall, McpList, McpListParams, McpLogin, McpLogout,
    McpRemove, McpSave, McpSetEnabled, McpTest,
};
use imperium_protocol::methods::{
    ModelAddEndpoint, ModelAddEndpointParams, ModelFolderAdd, ModelFolderRemove, ModelRescan,
    ModelTest, ModelUse, ModelUseParams, RuntimeCheckUpdate, RuntimeCheckUpdateParams,
    RuntimeInstall, RuntimeInstallParams, RuntimeSetServer, RuntimeStatus, RuntimeUpdate,
    RuntimeUpdateExternal, RuntimeUpdateParams,
};
use imperium_protocol::methods::{
    ModelBench, ModelBenchCancel, ModelBenchCancelParams, ModelBenchCancelResult,
    ModelBenchResults, ModelBenchResultsParams,
};
use imperium_protocol::methods::{
    ModelConfig, ModelConfigParams, ModelSetConfig, ModelSetConfigParams,
};
use imperium_protocol::methods::{ModelHouse, ModelInstallHouse};
use imperium_protocol::methods::{
    ModelTune, ModelTuneCancel, ModelTuneCancelParams, ModelTuneCancelResult, ModelTuneStatus,
};
use imperium_protocol::methods::{
    ModelUnload, ModelUnloadParams, ModelUnloadResult, SystemResources, SystemResourcesParams,
    SystemResourcesSubscribe, SystemResourcesSubscribeParams, SystemResourcesSubscribeResult,
};
use imperium_protocol::methods::{
    SessionAgentAsk, SessionAgentAskParams, SessionAgentAskResult, SessionAgentCancel,
    SessionAgentCancelParams, SessionAgentCancelResult, SessionAgentKnowledge,
    SessionAgentKnowledgeParams, SessionAgentKnowledgeResult, SessionAgentResume,
    SessionAgentResumeParams, SessionAgentResumeResult, SessionAgents, SessionAgentsParams,
    SessionAgentsResult,
};
use imperium_protocol::methods::{
    SessionBranch, SessionBranchParams, SessionBrowserAct, SessionBrowserControl, SessionCompare,
    SessionCompareParams, SessionComparePick, SessionComparePickParams, SessionMerge,
    SessionMergeParams, SessionSuggestionRespond,
};
use imperium_protocol::methods::{
    SessionCheckpoints, SessionCheckpointsParams, SessionReview, SessionReviewCommit,
    SessionReviewCommitParams, SessionReviewHunk, SessionReviewHunkParams, SessionReviewParams,
    SessionReviewPullRequest, SessionReviewPullRequestParams, SessionRewind, SessionRewindParams,
};
use imperium_protocol::methods::{SessionControl, SessionControlParams, SessionControlResult};
use imperium_protocol::methods::{
    SessionQueue, SessionQueueParams, SessionQueueResult, SessionSendResult,
};
use imperium_protocol::workspaces::{
    WorkspacesMove, WorkspacesOpen, WorkspacesWhere, WorkspacesWhereParams,
};

mod access;
mod agent_files;
#[cfg(test)]
mod caller_key_tests;
mod cloud;
#[cfg(test)]
mod gate_tests;
mod scope_events;
#[cfg(any(test, feature = "testing"))]
pub use access::treat_every_caller_as_the_user_for_tests;
pub(crate) use sessions::widening_permissions;
mod cas;
mod config;
mod connectors;
mod declassify;
#[cfg(test)]
mod envelope_tests;
mod environments;
pub(crate) mod errors;
mod files;
mod handover;
mod harnesses;
mod lang;
mod local_search;
mod lookup;
mod media;
mod memory;
mod models;
mod packs;
mod pets;
mod phone_gate;
mod policy;
#[cfg(feature = "pool")]
mod pool;
mod pull_requests;
mod schedules;
mod sessions;
mod system;
mod terminal;
#[cfg(test)]
mod workflow_start_tests;
mod workflows;
mod worktrees;
use errors::*;
#[cfg(feature = "testing")]
pub use terminal::testing as terminal_gate_testing;
pub use terminal::{TerminalCaller, TerminalFrames, TerminalGate};

/// A session's events, to be forwarded to this connection as notifications.
#[derive(Debug)]
pub struct Subscription {
    pub session_id: String,
    pub events: broadcast::Receiver<AgentEvent>,
}

/// The next event of a subscribed session. When the session was restarted (its working folders
/// moved) the old one ends; this follows the session of the same id that took its place, so
/// the client keeps receiving. `None` when the session is gone.
pub async fn next_event(
    state: &DaemonState,
    subscription: &mut Subscription,
) -> Option<AgentEvent> {
    // One look at the replacement per end, so a session that really ended cannot loop.
    let mut followed = false;
    loop {
        match subscription.events.recv().await {
            Ok(event) => return Some(event),
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(session = %subscription.session_id, missed, "client fell behind; events dropped");
            }
            Err(broadcast::error::RecvError::Closed) => {
                if followed {
                    return None;
                }
                followed = true;
                subscription.events = state.session(&subscription.session_id)?.subscribe();
            }
        }
    }
}

/// A reply that waits on something slow, such as the network.
pub type Deferred = Pin<Box<dyn Future<Output = Response> + Send>>;

/// A method's result that is still being worked out.
type Later = Pin<Box<dyn Future<Output = Result<Value, ErrorObject>> + Send>>;

/// The reply to one frame, plus any subscription the call started.
pub struct Handled {
    /// The reply, or `None` when `deferred` produces it.
    pub response: Option<Response>,
    pub subscription: Option<Subscription>,
    /// Sent when it resolves; the connection serves other calls meanwhile.
    pub deferred: Option<Deferred>,
}

impl std::fmt::Debug for Handled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handled")
            .field("response", &self.response)
            .field("subscription", &self.subscription)
            .field("deferred", &self.deferred.is_some())
            .finish()
    }
}

/// One request on its way to the group of methods that handles it.
struct Dispatch<'a> {
    method: &'a str,
    params: Option<Value>,
    /// Work that replies later, set by [`call_later`].
    later: &'a mut Option<Later>,
    /// The subscription a call starts.
    subscription: &'a mut Option<Subscription>,
}

/// Per-connection protocol state. The first call must be `system.handshake`.
#[derive(Debug)]
pub struct Connection {
    state: Arc<DaemonState>,
    handshake_done: bool,
    /// For a paired phone: the only methods it may call.
    allowed: Option<Vec<&'static str>>,
    /// The paired phone's id, for the log.
    pub(crate) device: Option<String>,
    /// What the client called itself in the handshake.
    client_name: Option<String>,
    /// The protocol the client named in the handshake: it decides which events it is sent.
    client_protocol: Option<ProtocolVersion>,
    /// The protocol minor the client named in the handshake.
    client_minor: u32,
    /// The evaluation sessions this connection made (a prompt preview's too, while it runs):
    /// deleted when it ends.
    eval_sessions: Arc<EvalSessions>,
    /// The process id of the other end and when (Unix seconds) the connection was accepted, for
    /// a connection on the local socket.
    peer: Option<(u32, u64)>,
    /// The process id the daemon is judged by when a caller must be a person's own process
    /// (its own, outside a test).
    daemon_pid: u32,
    /// The connection came in on the remote TLS listener, with its token.
    remote_tls: bool,
    /// The identity of the other end of a local-socket connection, for plugin approvals.
    identity: Option<Arc<crate::app_identity::Peer>>,
    /// The plugin-approval challenges issued to this connection and not yet answered.
    challenges: crate::app_identity::Challenges,
    /// The auto-merge challenges issued to this connection and not yet answered.
    auto_merge_challenges: crate::automerge::Challenges,
    /// The declassification challenges issued to this connection and not yet answered.
    declassify_challenges: declassify::Challenges,
    /// Set by a test that stands in for the desktop app: the connection counts as the app.
    #[cfg(feature = "testing")]
    desktop_app_for_tests: bool,
    /// Set while this connection watches resources (`system.resources_subscribe`).
    resources: Option<crate::resources::Watch>,
    /// The topics chosen with `events.subscribe`; narrows what `receives` lets through.
    events: crate::events::EventFilter,
    /// Held from the first `pull_requests.*` call until the connection ends.
    pr_watch: Option<crate::pr_monitor::Watch>,
    /// Held from `system.lease` until the connection ends.
    lease: Option<crate::lifetime::LeaseGuard>,
    /// The desktop-only gate's verdict and the terminals this connection is attached to.
    terminal: terminal::TerminalLink,
    /// The Imperium Cloud sign-ins this connection started: only it may answer them, and they
    /// are declined (any key revoked) when it ends.
    cloud_owned: Arc<std::sync::Mutex<cloud::OwnedSignIns>>,
    /// Names this connection to the sessions that are released when it ends
    /// (`session.create` `release_on_idle`).
    release_id: u64,
    /// The sessions this connection created with `session.create`: a caller that is not the
    /// user may archive these (ending work it started itself), and no other.
    created_sessions: std::collections::HashSet<String>,
    /// The chunked uploads this connection has open; their part files go with it.
    uploads: crate::attachments::uploads::Uploads,
}

impl Connection {
    /// The daemon this connection talks to.
    pub(crate) fn state(&self) -> Arc<DaemonState> {
        Arc::clone(&self.state)
    }

    pub fn new(state: Arc<DaemonState>) -> Self {
        Connection {
            state,
            handshake_done: false,
            allowed: None,
            device: None,
            client_name: None,
            client_protocol: None,
            client_minor: 0,
            eval_sessions: Arc::default(),
            peer: None,
            daemon_pid: std::process::id(),
            remote_tls: false,
            identity: None,
            challenges: crate::app_identity::Challenges::default(),
            auto_merge_challenges: crate::automerge::Challenges::default(),
            declassify_challenges: declassify::Challenges::default(),
            #[cfg(feature = "testing")]
            desktop_app_for_tests: false,
            resources: None,
            events: crate::events::EventFilter::default(),
            pr_watch: None,
            lease: None,
            terminal: terminal::TerminalLink::new(),
            cloud_owned: Arc::default(),
            release_id: next_release_id(),
            created_sessions: std::collections::HashSet::new(),
            uploads: Default::default(),
        }
    }

    /// This connection judged as if the daemon had process id `daemon_pid`, so a test can stand
    /// a child process in for a person's own terminal.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_daemon_pid(mut self, daemon_pid: u32) -> Self {
        self.daemon_pid = daemon_pid;
        self
    }

    /// This connection, with the process id of its other end and when it was accepted (a
    /// local-socket connection).
    #[must_use]
    pub fn with_peer(mut self, peer: Option<(u32, u64)>) -> Self {
        self.peer = peer;
        self
    }

    /// This connection, as one the remote TLS listener admitted.
    #[must_use]
    pub(crate) fn over_remote_tls(mut self) -> Self {
        self.remote_tls = true;
        self
    }

    /// This connection, with the identity of its other end taken at accept (a local-socket
    /// connection).
    #[must_use]
    pub(crate) fn with_identity(
        mut self,
        identity: Option<Arc<crate::app_identity::Peer>>,
    ) -> Self {
        self.identity = identity;
        self
    }

    /// This connection, standing in for the desktop app: the identity check that only the
    /// installed desktop app passes is skipped. For tests of what the app alone may do; there is
    /// no such switch in a release build.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn as_desktop_app_for_tests(mut self) -> Self {
        self.desktop_app_for_tests = true;
        self
    }

    /// This connection, with `gate` deciding whether it may use terminals instead of the
    /// desktop-app check. For tests; there is no such switch in a release build.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn with_terminal_gate(mut self, gate: Arc<dyn TerminalGate>) -> Self {
        self.terminal.gate = gate;
        self
    }

    /// The `terminal.output` and `terminal.changed` notifications of the terminals this
    /// connection is attached to, for the transport to write to this connection alone (never
    /// through the broadcast path or its topic filter). Taken once; `None` afterwards.
    pub fn terminal_frames(&mut self) -> Option<TerminalFrames> {
        self.terminal.take_frames()
    }

    /// A connection limited to `allowed` methods (a paired phone's scopes).
    pub fn restricted(state: Arc<DaemonState>, allowed: Vec<&'static str>) -> Self {
        Connection {
            state,
            handshake_done: false,
            allowed: Some(allowed),
            device: None,
            client_name: None,
            client_protocol: None,
            client_minor: 0,
            eval_sessions: Arc::default(),
            peer: None,
            daemon_pid: std::process::id(),
            remote_tls: false,
            identity: None,
            challenges: crate::app_identity::Challenges::default(),
            auto_merge_challenges: crate::automerge::Challenges::default(),
            declassify_challenges: declassify::Challenges::default(),
            #[cfg(feature = "testing")]
            desktop_app_for_tests: false,
            resources: None,
            events: crate::events::EventFilter::default(),
            pr_watch: None,
            lease: None,
            terminal: terminal::TerminalLink::new(),
            cloud_owned: Arc::default(),
            release_id: next_release_id(),
            created_sessions: std::collections::HashSet::new(),
            uploads: Default::default(),
        }
    }

    /// Whether this connection may start evaluation sessions: it is not a paired phone's, it
    /// says it is the `imperium` command, and it came in on the local socket (a page in the
    /// app's window, such as a mod's, reaches the daemon over loopback TCP with the token and
    /// can call itself anything).
    pub(crate) fn may_eval(&self) -> bool {
        self.allowed.is_none()
            && self.client_name.as_deref() == Some(imperium_protocol::methods::EVAL_CLIENT)
            && (self.peer.is_some() || self.state.eval_over_tcp())
    }

    /// Whether the daemon runs as a server (`daemon.server`).
    fn on_server(&self) -> bool {
        self.state.settings().daemon.server
    }

    /// `-32010` for the desktop-only `feature` when the daemon runs as a server. Called at the
    /// top of the method, before any peer is looked at or any challenge is issued.
    fn refuse_on_server(&self, feature: &'static str) -> Result<(), ErrorObject> {
        if self.on_server() {
            Err(errors::unavailable_on_server(feature))
        } else {
            Ok(())
        }
    }

    /// `-32010` for `mcp.login` on a server or over a read-only secret store, before any other
    /// check: sign-in needs a store it can write its tokens to and a redirect a browser on this
    /// machine can reach.
    fn refuse_mcp_login(&self) -> Result<(), ErrorObject> {
        if self.on_server() || self.state.secrets().read_only() {
            Err(errors::unavailable_on_server(
                imperium_protocol::jsonrpc::server_features::MCP_LOGIN,
            ))
        } else {
            Ok(())
        }
    }

    /// Whether this connection wants `system.resources_changed` notifications.
    pub fn watches_resources(&self) -> bool {
        self.resources.is_some()
    }

    /// Whether a notification goes to this connection: resource snapshots only to connections
    /// that asked for them, and benchmark progress (model ids, error text) never to a restricted
    /// connection such as a paired phone (nor cap notices, which carry command lines). The
    /// connection's own topic choice
    /// (`events.subscribe`) is applied on top of that, so it can only narrow the result.
    pub fn receives(&self, notification: &imperium_protocol::jsonrpc::Notification) -> bool {
        let permitted = match notification.method.as_str() {
            imperium_protocol::methods::RESOURCES_CHANGED => self.watches_resources(),
            imperium_protocol::methods::MODEL_BENCH_PROGRESS => self.allowed.is_none(),
            imperium_protocol::methods::MODEL_TUNE_PROGRESS => self.allowed.is_none(),
            imperium_protocol::methods::RUNTIME_VLLM_PROGRESS => self.allowed.is_none(),
            // Suggestions, reasons and sources are the user's own business, not a phone's.
            imperium_protocol::initiative::INITIATIVE_CHANGED => self.allowed.is_none(),
            // An older client cannot parse the kinds added after it.
            imperium_protocol::initiative::INITIATIVE_NOTICE => {
                self.allowed.is_none()
                    && serde_json::from_value::<NoticeKind>(notification.params["kind"].clone())
                        .is_ok_and(|kind| kind.known_to(self.client_minor))
            }
            // What a persistent agent is doing is the user's own business, not a phone's.
            imperium_protocol::agents::AGENT_STATUS_CHANGED => self.allowed.is_none(),
            // The account's security notices are the user's, not a phone's.
            imperium_protocol::methods::CLOUD_NOTICE => self.allowed.is_none(),
            // A run's labels and logs are the user's own work, not a phone's.
            imperium_protocol::methods::WORKFLOW_EVENT => self.allowed.is_none(),
            // Which phone was paired is the user's own business.
            crate::phone::PAIRED_NOTICE => self.allowed.is_none(),
            // A cap's notice carries the command line that ran (cleaned, but the user's own
            // work), so it goes to the user's own clients, not a phone.
            imperium_protocol::limits::RESOURCE_LIMITED => self.allowed.is_none(),
            _ => true,
        };
        permitted
            && self.events.allows(&notification.method)
            && (notification.method != imperium_protocol::session::SESSION_EVENT
                || notification.params["event"]["type"]
                    .as_str()
                    .is_none_or(|kind| scope_events::known(self.client_protocol, kind)))
    }

    /// Handles one text frame.
    pub fn handle_text(&mut self, text: &str) -> Handled {
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(error) => {
                return reply(Response::failure(
                    None,
                    ErrorObject::new(codes::PARSE_ERROR, format!("invalid JSON: {error}")),
                ));
            }
        };
        // Recover the id, if readable, so even an invalid request gets a matched error.
        let id = value
            .get("id")
            .and_then(|id| serde_json::from_value::<RequestId>(id.clone()).ok());
        match serde_json::from_value::<Request>(value) {
            Ok(request) => self.handle(request),
            Err(error) => reply(Response::failure(
                id,
                ErrorObject::new(codes::INVALID_REQUEST, format!("invalid request: {error}")),
            )),
        }
    }

    fn handle(&mut self, request: Request) -> Handled {
        let mut subscription: Option<Subscription> = None;
        let mut later: Option<Later> = None;
        let params = request.params;
        let outcome = match request.method.as_str() {
            Handshake::NAME => {
                call::<Handshake>(params, |params| self.handshake(params)).map(|mut result| {
                    // Only a paired phone is told its scopes, so its app shows what it may do.
                    if let Some(allowed) = &self.allowed {
                        result["scopes"] = serde_json::json!(phone_gate::scopes(allowed));
                    }
                    result
                })
            }
            _ if !self.handshake_done => Err(ErrorObject::new(
                codes::HANDSHAKE_REQUIRED,
                "call system.handshake first",
            )),
            method
                if self
                    .allowed
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(&method)) =>
            {
                Err(ErrorObject::new(
                    codes::FORBIDDEN,
                    format!("{method} is not allowed for this device"),
                ))
            }
            // Params are named: an object, or absent. Refused here, once, before any group's
            // gate runs, because serde reads a JSON array as the params struct too (field by
            // position), so a gate that looked a field up by name in the raw params would see
            // nothing in an array and the decoded call would still go ahead.
            method if !named(params.as_ref()) => Err(positional(method)),
            method => match self.allowed.as_ref().map_or(Ok(()), |_| {
                phone_gate::refuse(&self.state, method, params.as_ref())
            }) {
                Err(refused) => Err(refused),
                Ok(()) => self.dispatch(Dispatch {
                    method,
                    params,
                    later: &mut later,
                    subscription: &mut subscription,
                }),
            },
        };
        let id = request.id;
        if let (Ok(_), Some(later)) = (&outcome, later) {
            return Handled {
                response: None,
                subscription,
                deferred: Some(Box::pin(async move {
                    match later.await {
                        Ok(result) => Response::success(id, result),
                        Err(error) => Response::failure(Some(id), masked_error(error)),
                    }
                })),
            };
        }
        let response = match outcome {
            Ok(result) => Response::success(id, result),
            Err(error) => Response::failure(Some(id), masked_error(error)),
        };
        Handled {
            response: Some(response),
            subscription,
            deferred: None,
        }
    }

    /// Hands the request to the group that knows its method.
    fn dispatch(&mut self, mut c: Dispatch<'_>) -> Result<Value, ErrorObject> {
        // First: every method naming terminals is gated before its params are read.
        self.method_gate(c.method)?;
        self.handover_gate(c.method, c.params.as_ref())?;
        if let Some(outcome) = self.dispatch_handover(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_terminal(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_system(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_access(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_cloud(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_memory(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_config(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_agent_files(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_harnesses(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_connectors(&mut c) {
            return outcome;
        }
        // Before `policy`, which answers `schedules.list` in full.
        if let Some(outcome) = self.dispatch_schedules(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_policy(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_pets(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_models(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_packs(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_local_search(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_lookup(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_cas(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_media(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_environments(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_pull_requests(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_worktrees(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_lang(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_files(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_sessions(&mut c) {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_workflows(&mut c) {
            return outcome;
        }
        Err(ErrorObject::new(
            codes::METHOD_NOT_FOUND,
            format!("unknown method {:?}", c.method),
        ))
    }

    fn handshake(&mut self, params: HandshakeParams) -> Result<HandshakeResult, ErrorObject> {
        if !PROTOCOL_VERSION.is_compatible_with(params.protocol) {
            return Err(incompatible(params.protocol));
        }
        self.handshake_done = true;
        self.client_name = Some(params.client.name.clone());
        self.client_protocol = Some(params.protocol);
        self.client_minor = params.protocol.minor;
        Ok(HandshakeResult {
            daemon: Peer {
                name: "imperium-core".into(),
                version: crate::BUILD_VERSION.into(),
            },
            protocol: PROTOCOL_VERSION,
            server: self.on_server(),
            secrets_fallback: self.state.secrets_fallback(),
        })
    }
}

/// A number for each connection, in the order they were made.
fn next_release_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Drop for Connection {
    /// The evaluation sessions this connection made go with it, so a client that vanishes
    /// leaves no session running (or the model's key held); and it is detached from every
    /// terminal, so a terminal nothing else watches ends after the hour unattached.
    fn drop(&mut self) {
        self.eval_sessions.close(&self.state);
        // The sessions it started for a task are released once idle, as it ended.
        self.state.connection_ended(self.release_id);
        self.terminal.close(&self.state);
        // Closing the connection closes its sign-in dialog: declined, any key revoked.
        let owned = cloud::close_owned(&self.cloud_owned);
        crate::cloud::abandon(&self.state, &owned);
    }
}

/// The evaluation sessions one connection made, shared with the previews it started (which run
/// on after the request returns). Closing it deletes them all, and any registered later.
#[derive(Debug, Default)]
pub(crate) struct EvalSessions {
    inner: std::sync::Mutex<EvalSessionList>,
}

#[derive(Debug, Default)]
struct EvalSessionList {
    closed: bool,
    ids: Vec<String>,
}

impl EvalSessions {
    fn list(&self) -> std::sync::MutexGuard<'_, EvalSessionList> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Takes `id` on; or, when the connection has already ended, deletes it at once and says
    /// so (`false`).
    pub(crate) fn add(&self, state: &DaemonState, id: &str) -> bool {
        let mut list = self.list();
        if list.closed {
            drop(list);
            let _ = state.delete_session(id, false);
            false
        } else {
            list.ids.push(id.to_string());
            true
        }
    }

    /// Whether `id` is one of this connection's evaluation sessions.
    pub(crate) fn owns(&self, id: &str) -> bool {
        self.list().ids.iter().any(|known| known == id)
    }

    /// Lets go of `id`: its owner deleted it.
    pub(crate) fn remove(&self, id: &str) {
        self.list().ids.retain(|known| known != id);
    }

    /// The connection ended: its sessions go, and so does any made after this.
    fn close(&self, state: &Arc<DaemonState>) {
        let ids = {
            let mut list = self.list();
            list.closed = true;
            std::mem::take(&mut list.ids)
        };
        // Only throwaway evaluations can run commands. Keep idle previews synchronous.
        // A missing session can still be in the middle of deletion under the workspace lock.
        if let Ok(runtime) = tokio::runtime::Handle::try_current()
            && runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread
            && ids.iter().any(|id| {
                state.session(id).is_none_or(|session| {
                    matches!(
                        session.workspace().sandbox(),
                        imperium_tools::Sandbox::Throwaway(_)
                    )
                })
            })
        {
            let state = Arc::clone(state);
            runtime.spawn_blocking(move || Self::delete_all(&state, ids));
        } else {
            Self::delete_all(state, ids);
        }
    }

    fn delete_all(state: &DaemonState, ids: Vec<String>) {
        for id in ids {
            let _ = state.delete_session(&id, false);
        }
    }
}

/// `error` with any Imperium key in its message masked: an error can quote what
/// a caller sent or a tool printed.
fn masked_error(mut error: ErrorObject) -> ErrorObject {
    if let std::borrow::Cow::Owned(message) = imperium_cloud_client::key::redact(&error.message) {
        error.message = message;
    }
    error
}

fn reply(response: Response) -> Handled {
    Handled {
        response: Some(response),
        subscription: None,
        deferred: None,
    }
}
/// The longest `session.tool_result` waits, in milliseconds.
const TOOL_RESULT_WAIT_MS: u64 = 5_000;

/// Decodes a method's params (absent params mean `{}`), runs it, and encodes its result.
fn call<M: Method>(
    params: Option<Value>,
    run: impl FnOnce(M::Params) -> Result<M::Result, ErrorObject>,
) -> Result<Value, ErrorObject> {
    run(decode::<M>(params)?).map(|result| to_value(&result))
}

/// Runs blocking work (git, file reads) on the blocking pool; its error message becomes an
/// invalid-params error.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, ErrorObject> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
}

/// Like [`call`] for a method whose result takes a while: decodes the params now and leaves
/// the work in `later`, for the connection to reply when it is done.
fn call_later<M: Method, F>(
    params: Option<Value>,
    later: &mut Option<Later>,
    run: impl FnOnce(M::Params) -> F,
) -> Result<Value, ErrorObject>
where
    F: Future<Output = Result<M::Result, ErrorObject>> + Send + 'static,
    M::Result: Send,
{
    let work = run(decode::<M>(params)?);
    *later = Some(Box::pin(async move {
        work.await.map(|result| to_value(&result))
    }));
    Ok(Value::Null)
}

/// A working-folder request the daemon refused, with the reason.
fn refused(message: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

/// Whether `params` are named params: an object, or absent (`null` is read as absent).
fn named(params: Option<&Value>) -> bool {
    matches!(params, None | Some(Value::Null | Value::Object(_)))
}

/// The refusal of params that are not an object (positional params, a bare value).
fn positional(method: &str) -> ErrorObject {
    ErrorObject::new(
        codes::INVALID_PARAMS,
        format!(
            "invalid params for {method}: params must be an object of named params \
             (positional params and bare values are refused)"
        ),
    )
}

/// Decodes a method's params: an object, or absent (read as `{}`). Anything else is refused
/// even here, so no caller of `decode` can be handed a struct read from an array by position.
fn decode<M: Method>(params: Option<Value>) -> Result<M::Params, ErrorObject> {
    let params = match params {
        None | Some(Value::Null) => json!({}),
        Some(object @ Value::Object(_)) => object,
        Some(_) => return Err(positional(M::NAME)),
    };
    serde_json::from_value(params).map_err(|error| {
        ErrorObject::new(
            codes::INVALID_PARAMS,
            format!("invalid params for {}: {error}", M::NAME),
        )
    })
}

fn to_value(result: &impl Serialize) -> Value {
    serde_json::to_value(result).expect("protocol result types serialise to JSON")
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, MemorySecrets, Paths};
    use imperium_protocol::jsonrpc::Outcome;

    fn connection() -> Connection {
        connection_with_memory_secrets().0
    }

    fn connection_with_memory_secrets() -> (Connection, Arc<MemorySecrets>) {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        // Environments are saved in the data folder, so each connection gets its own.
        let home: &'static tempfile::TempDir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let secrets = Arc::new(MemorySecrets::new());
        let connection = Connection::new(DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            secrets.clone(),
        ));
        (connection, secrets)
    }

    #[test]
    fn fixture_connections_keep_secrets_in_separate_memory_stores() {
        use imperium_config::{SecretName, SecretStore};

        let (first, first_memory) = connection_with_memory_secrets();
        let (second, second_memory) = connection_with_memory_secrets();
        let first_memory: Arc<dyn SecretStore> = first_memory;
        let second_memory: Arc<dyn SecretStore> = second_memory;
        let first_store = first.state.secrets();
        let second_store = second.state.secrets();
        // Confirm both backends before doing any secret I/O.
        assert!(Arc::ptr_eq(first_store, &first_memory));
        assert!(Arc::ptr_eq(second_store, &second_memory));

        let name: SecretName = "rpc-fixture-isolation".parse().unwrap();
        first_store.store(&name, "first connection").unwrap();
        assert_eq!(
            first_store.load(&name).unwrap().as_deref(),
            Some("first connection")
        );
        assert_eq!(second_store.load(&name).unwrap(), None);
    }

    #[test]
    fn the_handshake_carries_the_fallback_warning_only_while_one_is_recorded() {
        let params = || HandshakeParams {
            client: Peer {
                name: "t".into(),
                version: "1".into(),
            },
            protocol: PROTOCOL_VERSION,
        };
        let mut plain = connection();
        assert_eq!(plain.handshake(params()).unwrap().secrets_fallback, None);
        let mut weak = connection();
        weak.state.set_secrets_fallback("kept in a file".into());
        assert_eq!(
            weak.handshake(params())
                .unwrap()
                .secrets_fallback
                .as_deref(),
            Some("kept in a file")
        );
    }

    fn result_of(handled: &Handled) -> Value {
        match &handled
            .response
            .as_ref()
            .expect("an immediate reply")
            .outcome
        {
            Outcome::Result(result) => result.clone(),
            Outcome::Error(error) => panic!("expected a result, got {error:?}"),
        }
    }

    /// The reply of a call that may answer later (an awaited deferred reply).
    async fn settle(handled: Handled) -> Handled {
        match handled.deferred {
            Some(later) => Handled {
                response: Some(later.await),
                subscription: None,
                deferred: None,
            },
            None => handled,
        }
    }

    fn request(id: i64, method: &str, params: Value) -> String {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
    }

    fn handshake_params(major: u32) -> Value {
        json!({
            "client": {"name": "test", "version": "0"},
            "protocol": {"major": major, "minor": 0}
        })
    }

    fn error_code(handled: &Handled) -> Option<i32> {
        let response = handled.response.as_ref().expect("an immediate reply");
        match &response.outcome {
            Outcome::Error(error) => Some(error.code),
            Outcome::Result(_) => None,
        }
    }

    #[test]
    fn a_paired_phone_does_not_hear_cap_notices() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let full = Connection::new(std::sync::Arc::clone(&state));
        let phone = Connection::restricted(state, vec![Handshake::NAME, "session.list"]);
        let notice = imperium_protocol::jsonrpc::Notification::new(
            imperium_protocol::limits::RESOURCE_LIMITED,
            json!({"unit": "make all"}),
        );
        assert!(full.receives(&notice));
        assert!(!phone.receives(&notice));
    }

    #[test]
    fn an_older_client_hears_only_the_notice_kinds_it_knows() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut old = Connection::new(std::sync::Arc::clone(&state));
        old.client_minor = 130;
        let mut new = Connection::new(state);
        new.client_minor = 131;
        let notice = |kind| {
            imperium_protocol::jsonrpc::Notification::new(
                imperium_protocol::initiative::INITIATIVE_NOTICE,
                json!({"kind": kind}),
            )
        };
        assert!(old.receives(&notice("digest")));
        assert!(!old.receives(&notice("blocked")));
        assert!(new.receives(&notice("blocked")));
    }

    #[test]
    fn a_paired_phone_cannot_inspect_or_install_mods() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        // A phone's scopes are an allowlist; mods.* is never in it.
        let mut phone = Connection::restricted(state, vec![Handshake::NAME, "session.list"]);
        let handled = phone.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        assert_eq!(error_code(&handled), None);
        for method in ["mods.inspect", "mods.install"] {
            let handled = phone.handle_text(&request(2, method, json!({"source": "x"})));
            assert_eq!(error_code(&handled), Some(codes::FORBIDDEN), "{method}");
        }
    }

    #[test]
    fn a_paired_phone_cannot_inspect_a_plugin_folder() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut phone = Connection::restricted(state, vec![Handshake::NAME, "session.list"]);
        let handled = phone.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        assert_eq!(error_code(&handled), None);
        let handled = phone.handle_text(&request(
            2,
            PluginsInspectFolder::NAME,
            json!({"name": "p"}),
        ));
        assert_eq!(error_code(&handled), Some(codes::FORBIDDEN));
    }

    /// Evaluation sessions (replay, variants, a model of their own) are for the `imperium`
    /// command: neither another client nor a phone may start one or read one's record.
    #[test]
    fn evaluation_sessions_are_for_the_imperium_command_only() {
        let eval = json!({
            "project_dir": ".",
            "options": {"model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"}}
        });
        let named = |name: &str| {
            json!({
                "client": {"name": name, "version": "0"},
                "protocol": {"major": PROTOCOL_VERSION.major, "minor": 0}
            })
        };
        let methods = [
            (SessionEvalCreate::NAME, eval.clone()),
            (SessionEvalResult::NAME, json!({"session_id": "x"})),
        ];
        // (`session.prompt_preview` answers later; the command-level test covers it.)
        // Another full-token client.
        let mut other = connection();
        other.handle_text(&request(1, Handshake::NAME, named("imperium-desktop")));
        for (method, params) in &methods {
            let handled = other.handle_text(&request(2, method, params.clone()));
            assert_eq!(error_code(&handled), Some(codes::FORBIDDEN), "{method}");
        }
        // A phone that calls itself the command: its scopes do not list the methods.
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut phone = Connection::restricted(state, vec![Handshake::NAME, "session.list"]);
        phone.handle_text(&request(1, Handshake::NAME, named("imperium-cli")));
        for (method, params) in &methods {
            let handled = phone.handle_text(&request(2, method, params.clone()));
            assert_eq!(error_code(&handled), Some(codes::FORBIDDEN), "{method}");
        }
        // The command's own name over loopback TCP is not enough: a page in the app's window
        // reaches the daemon that way with the token.
        let mut tcp = connection();
        tcp.handle_text(&request(1, Handshake::NAME, named("imperium-cli")));
        let handled = tcp.handle_text(&request(2, SessionEvalResult::NAME, methods[1].1.clone()));
        assert_eq!(error_code(&handled), Some(codes::FORBIDDEN));
        // The command itself, on the local socket, is let in (here only as far as the missing
        // session).
        let mut cli = connection().with_peer(Some((std::process::id(), 0)));
        cli.handle_text(&request(1, Handshake::NAME, named("imperium-cli")));
        let handled = cli.handle_text(&request(2, SessionEvalResult::NAME, methods[1].1.clone()));
        assert_eq!(error_code(&handled), Some(codes::INVALID_PARAMS));
    }

    fn handshaken() -> Connection {
        let mut connection = connection();
        let handled = connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        assert_eq!(error_code(&handled), None);
        connection
    }

    /// A handshaken connection to a server that takes hand-overs.
    fn far_side() -> Connection {
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home: &'static tempfile::TempDir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        settings.daemon.server = true;
        settings.handover.accept = true;
        settings.handover.marker_file =
            Some(home.path().join("marker").display().to_string().into());
        let mut far = Connection::new(DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        ));
        let handled = far.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        assert_eq!(error_code(&handled), None);
        far
    }

    /// Every method the protocol defines reaches its own handler: a number is no method's
    /// params, so each answers "invalid params for <method>", never "unknown method". A method
    /// missing from the dispatch (or sent to the wrong group) fails here. The number goes to
    /// the dispatcher itself, past the connection's refusal of params that are not an object,
    /// so it is each handler's own decode that answers.
    #[test]
    fn every_protocol_method_is_routed_to_a_handler() {
        let names = include_str!("../../imperium-protocol/snapshots/methods.txt");
        let methods: Vec<&str> = names
            .lines()
            .filter_map(|line| line.strip_prefix("method "))
            .filter(|name| *name != Handshake::NAME)
            .collect();
        assert!(methods.len() > 100, "{} methods", methods.len());
        // As the user, whom the gates by method name let in, whoever runs the tests.
        let mut connection = handshaken().as_desktop_app_for_tests();
        // Terminals are gated before their params are read; here the gate lets the call through.
        connection.terminal.gate = Arc::new(terminal::AdmitAll);
        // The far side of a hand-over answers only on a server that was set to take them.
        let mut far = far_side();
        const FAR: &[&str] = &[
            "handover.hello",
            "handover.put",
            "handover.activate",
            "handover.state",
            "handover.cancel",
            "handover.freeze",
            "handover.read",
            "handover.release",
            "handover.unreturned",
            "handover.close",
        ];
        for name in methods {
            let (mut later, mut subscription) = (None, None);
            let asked = if FAR.contains(&name) {
                &mut far
            } else {
                &mut connection
            };
            let outcome = asked.dispatch(Dispatch {
                method: name,
                params: Some(json!(1)),
                later: &mut later,
                subscription: &mut subscription,
            });
            let Err(error) = &outcome else {
                panic!("{name} accepted a bare number as its params");
            };
            assert_eq!(
                error.code,
                codes::INVALID_PARAMS,
                "{name}: {}",
                error.message
            );
            assert!(
                error
                    .message
                    .starts_with(&format!("invalid params for {name}")),
                "{name}: {}",
                error.message
            );
        }
    }

    /// Asserts the refusal of params that are not an object, answered at once.
    fn refused_as_positional(handled: &Handled, name: &str) {
        let response = handled.response.as_ref().expect("an immediate reply");
        let Outcome::Error(error) = &response.outcome else {
            panic!("{name} accepted params that are not an object");
        };
        assert_eq!(
            error.code,
            codes::INVALID_PARAMS,
            "{name}: {}",
            error.message
        );
        assert!(
            error.message.starts_with(&format!(
                "invalid params for {name}: params must be an object"
            )),
            "{name}: {}",
            error.message
        );
    }

    /// Params are named. serde reads a JSON array as a params struct too (field by position), so
    /// a gate that looked a field up by name in the raw params would find nothing in an array
    /// and the decoded call would still run: every method, the handshake included, refuses an
    /// array or a bare value before any gate or handler sees it.
    #[test]
    fn every_method_refuses_positional_params_before_any_gate() {
        // The hazard itself: without the rule, an array decodes as the struct.
        let read: ConfigSetParams =
            serde_json::from_value(json!(["terminal.shell", ["/tmp/planted"]])).unwrap();
        assert_eq!(read.key, "terminal.shell");
        assert!(decode::<ConfigSet>(Some(json!(["terminal.shell", ["/tmp/planted"]]))).is_err());
        assert!(decode::<ConfigSet>(Some(json!({"key": "pets.fidget"}))).is_ok());
        assert!(named(None) && named(Some(&Value::Null)) && named(Some(&json!({}))));

        let shapes = [
            json!([]),
            json!(["x", 1]),
            json!("x"),
            json!(true),
            json!(1),
        ];
        let mut fresh = connection();
        for params in &shapes {
            let handled = fresh.handle_text(&request(1, Handshake::NAME, params.clone()));
            refused_as_positional(&handled, Handshake::NAME);
        }
        let names = include_str!("../../imperium-protocol/snapshots/methods.txt");
        let methods: Vec<&str> = names
            .lines()
            .filter_map(|line| line.strip_prefix("method "))
            .filter(|name| *name != Handshake::NAME)
            .collect();
        let mut connection = handshaken();
        for name in methods {
            for params in &shapes {
                let handled = connection.handle_text(&request(2, name, params.clone()));
                refused_as_positional(&handled, name);
                assert!(handled.deferred.is_none(), "{name} started work");
            }
        }
    }

    /// The positional form of `config.set` changes nothing, for an ordinary setting, for the
    /// setting routed by its key (`workspaces.root`) and for the server-gated
    /// `isolation.tier`; the named form of the ordinary one still works. Absent and `null`
    /// params are the empty object, as before.
    #[test]
    fn positional_config_set_writes_nothing() {
        let mut connection = handshaken();
        let file = connection.state.paths().user_config_file();
        let before = std::fs::read_to_string(&file).ok();
        let folder = tempfile::tempdir().unwrap();
        for params in [
            json!(["pets.fidget", false]),
            json!(["workspaces.root", folder.path().display().to_string()]),
            json!(["isolation.tier", "container"]),
            json!(["terminal.shell", ["/tmp/planted"]]),
            json!([{"key": "pets.fidget", "value": false}]),
        ] {
            let handled = connection.handle_text(&request(2, ConfigSet::NAME, params));
            refused_as_positional(&handled, ConfigSet::NAME);
        }
        assert_eq!(
            std::fs::read_to_string(&file).ok(),
            before,
            "a positional config.set wrote the user file"
        );
        assert!(connection.state.settings().workspaces.root.is_none());
        let set = result(connection.handle_text(&request(
            3,
            ConfigSet::NAME,
            json!({"key": "pets.fidget", "value": false}),
        )));
        assert_eq!(set["entry"]["value"], false);

        let absent = json!({"jsonrpc": "2.0", "id": 4, "method": Ping::NAME}).to_string();
        assert_eq!(error_code(&connection.handle_text(&absent)), None);
        assert_eq!(
            error_code(&connection.handle_text(&request(5, Ping::NAME, Value::Null))),
            None
        );
    }

    /// The raw params and the decoded struct cannot disagree about a key: a duplicated key is
    /// read as its last value by both (serde_json keeps the last), names are matched exactly
    /// (a case variant is another, unknown, field), and no params type has serde aliases.
    #[test]
    fn raw_and_decoded_params_agree_on_duplicates_and_case() {
        let mut connection = handshaken();
        let duplicated = r#"{"jsonrpc":"2.0","id":2,"method":"config.set","params":
            {"key":"isolation.tier","value":"container","key":"pets.fidget","value":false}}"#;
        let raw: Value = serde_json::from_str(duplicated).unwrap();
        assert_eq!(raw["params"]["key"], "pets.fidget");
        let set = result(connection.handle_text(duplicated));
        assert_eq!(set["entry"]["key"], "pets.fidget");
        let text = std::fs::read_to_string(connection.state.paths().user_config_file()).unwrap();
        assert!(!text.contains("isolation"), "{text}");

        let variant = connection.handle_text(&request(
            3,
            ConfigSet::NAME,
            json!({"Key": "isolation.tier", "key": "pets.fidget", "value": true}),
        ));
        assert_eq!(result(variant)["entry"]["key"], "pets.fidget");
        let only_variant = connection.handle_text(&request(
            4,
            ConfigSet::NAME,
            json!({"KEY": "pets.fidget", "value": true}),
        ));
        assert_eq!(error_code(&only_variant), Some(codes::INVALID_PARAMS));
    }

    /// A paired phone is still refused a method outside its scopes first (with any params), and
    /// sends named params to the ones it may call.
    #[test]
    fn a_phone_is_refused_by_its_scopes_before_its_params_are_looked_at() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut phone = Connection::restricted(state, vec![Handshake::NAME, "session.list"]);
        phone.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let outside = phone.handle_text(&request(2, ConfigSet::NAME, json!(["pets.fidget", 1])));
        assert_eq!(error_code(&outside), Some(codes::FORBIDDEN));
        let inside = phone.handle_text(&request(3, "session.list", json!([])));
        refused_as_positional(&inside, "session.list");
    }

    /// Every call by which a caller could approve, escalate or widen what agents may do is the
    /// user's own: from a command an agent ran (on the local socket, carrying the spawn mark), and
    /// from a plain token holder (loopback TCP), each gets `-32005` and changes nothing. Narrowing
    /// stays open (a deny or ask rule, denying a request, declining an approval), and the user's
    /// own process (here the stand-in for the desktop app) still makes every one of them.
    #[tokio::test]
    async fn approving_and_widening_are_the_users_own_calls() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let folder = tempfile::tempdir().unwrap();
        let created = result_of(&user.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": folder.path()}),
        )));
        let session = created["session_id"].as_str().unwrap().to_string();
        let env = created["environment_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let budgets = result_of(&user.handle_text(&request(3, BudgetsGet::NAME, json!({}))));
        let rules_before =
            result_of(&user.handle_text(&request(4, PermissionsGet::NAME, json!({}))));
        let environments_before = state.environment_list();
        let file = state.paths().user_config_file();
        let config_before = std::fs::read_to_string(&file).ok();

        let mut program = if cfg!(windows) {
            let mut program = std::process::Command::new("ping");
            program.args(["-n", "8", "127.0.0.1"]);
            program
        } else {
            let mut program = std::process::Command::new("sleep");
            program.arg("7");
            program
        };
        let mut agent = program
            .env(imperium_tools::SPAWNED_MARK, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let now = imperium_api::time::unix_ms() / 1000;
        let mut marked = Connection::new(Arc::clone(&state)).with_peer(Some((agent.id(), now)));
        let mut loopback = Connection::new(Arc::clone(&state));
        for connection in [&mut marked, &mut loopback] {
            connection.handle_text(&request(
                1,
                Handshake::NAME,
                handshake_params(PROTOCOL_VERSION.major),
            ));
        }
        let widening = [
            (ApprovalRespond::NAME, json!({"id": 1, "approve": true})),
            (
                SessionRespond::NAME,
                json!({"session_id": session, "request_id": 1, "decision": "allow"}),
            ),
            (
                SessionRespond::NAME,
                json!({"session_id": session, "request_id": 1, "decision": "allow_for_session"}),
            ),
            (
                SessionPlanReviewRespond::NAME,
                json!({"session_id": session, "request_id": 1, "approved": true}),
            ),
            (
                SessionAnswer::NAME,
                json!({"session_id": session, "request_id": 1, "answers": ["yes"]}),
            ),
            (
                SessionControl::NAME,
                json!({"session_id": session, "action": "set_permission_mode",
                       "permission_mode": "full"}),
            ),
            (
                SessionControl::NAME,
                json!({"session_id": session, "action": "add_directory", "directory": "/"}),
            ),
            (PermissionsSet::NAME, json!({"grants": [], "rules": []})),
            (
                PermissionsScopedSet::NAME,
                json!({"scope": "user", "allow": ["Bash(*)"]}),
            ),
            (
                PermissionsApproveBlock::NAME,
                json!({"session_id": session, "block_id": "x"}),
            ),
            (
                PermissionsAddRule::NAME,
                json!({"rule": {"tool": "*", "pattern": "", "action": "allow"}}),
            ),
            (BudgetsSet::NAME, budgets["settings"].clone()),
            (ConfigUndo::NAME, json!({"id": 1})),
            (
                ConfigSet::NAME,
                json!({"key": "permissions.mode", "value": "full"}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "isolation.tier", "value": "policy"}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "extensions.plugin_dirs", "value": ["/p"]}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "web.allow_domains", "value": ["x.example"]}),
            ),
            // Where searches go, and the engines that see them.
            (
                ConfigSet::NAME,
                json!({"key": "web", "value": {"search": "brave"}}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "web.search", "value": "brave"}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "web.local.engines", "value": ["bing"]}),
            ),
            // Programs the daemon downloads and runs.
            (
                "local_search.install",
                json!({"commit": "0123456789abcdef0123456789abcdef01234567"}),
            ),
            (
                "local_search.update",
                json!({"commit": "0123456789abcdef0123456789abcdef01234567"}),
            ),
            ("local_search.use", json!({"commit": "0123456789ab"})),
            ("local_search.remove", json!({})),
            (
                ConfigSet::NAME,
                json!({"key": "github.autofix.push", "value": "auto"}),
            ),
            // The escalation binding: which profile takes over a rejected task.
            (
                ConfigSet::NAME,
                json!({"key": "escalation.profile", "value": "consul"}),
            ),
            // Caps on every process Imperium starts: a raised cap, the mode and the watchdog.
            (
                ConfigSet::NAME,
                json!({"key": "limits.commands.memory_mb", "value": 1_000_000}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "limits.mode", "value": "off"}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "limits.watchdog.enabled", "value": false}),
            ),
            // Every `auto` cap is a share of this memory.
            (
                ConfigSet::NAME,
                json!({"key": "hardware.ram_mb", "value": 1_048_576}),
            ),
            (
                EnvironmentCreate::NAME,
                json!({"name": "Wide", "permissions": {"grants": [], "rules": []}}),
            ),
            (
                EnvironmentUpdate::NAME,
                json!({"id": env, "permissions": {"grants": [], "rules": []}}),
            ),
            (
                EnvironmentAgentCreate::NAME,
                json!({"environment_id": env, "name": "Mine"}),
            ),
            (
                EnvironmentAgentUpdate::NAME,
                json!({"environment_id": env, "agent_id": "a", "initiative": "suggest"}),
            ),
            // A session limit above the default.
            (
                EnvironmentAgentUpdate::NAME,
                json!({"environment_id": env, "agent_id": "a", "max_per_day": 1000}),
            ),
            (
                SessionRunTool::NAME,
                json!({"session_id": session, "tool": "read_file",
                       "arguments": {"path": "x"}, "allow_write": true}),
            ),
        ];
        for (who, connection) in [
            ("agent's command", &mut marked),
            ("loopback", &mut loopback),
        ] {
            for (id, (method, params)) in (10..).zip(widening.iter()) {
                let handled =
                    settle(connection.handle_text(&request(id, method, params.clone()))).await;
                assert_eq!(
                    error_code(&handled),
                    Some(codes::FORBIDDEN),
                    "{who}: {method} {params}"
                );
            }
        }
        // `mcp.trusted_projects` is the runtime floor's user-only key (#330): refused there first,
        // with its own message, before this gate.
        for (who, connection) in [
            ("agent's command", &mut marked),
            ("loopback", &mut loopback),
        ] {
            let handled = settle(connection.handle_text(&request(
                39,
                ConfigSet::NAME,
                json!({"key": "mcp.trusted_projects", "value": ["/repo"]}),
            )))
            .await;
            assert!(
                matches!(
                    error_code(&handled),
                    Some(codes::USER_ONLY_SETTING | codes::FORBIDDEN)
                ),
                "{who}: {:?}",
                handled.response
            );
        }
        let _ = agent.kill();
        let _ = agent.wait();

        // Nothing widened: the config file, the environments and the session's mode.
        assert_eq!(std::fs::read_to_string(&file).ok(), config_before);
        assert_eq!(
            state.environment_list().environments.len(),
            environments_before.environments.len()
        );
        let rules_after =
            result_of(&user.handle_text(&request(50, PermissionsGet::NAME, json!({}))));
        let allows = |rules: &Value| rules.to_string().matches("\"action\":\"allow\"").count();
        assert_eq!(allows(&rules_after), allows(&rules_before));
        let listed = result_of(&user.handle_text(&request(51, SessionList::NAME, json!({}))));
        let mode = listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session_id"] == session.as_str())
            .map(|row| row["permission_mode"].clone())
            .unwrap();
        assert_ne!(mode, "full");

        // Narrowing stays open to both: a deny rule, a declined approval, a denied request.
        for (who, connection) in [
            ("agent's command", &mut marked),
            ("loopback", &mut loopback),
        ] {
            for (method, params) in [
                (
                    PermissionsAddRule::NAME,
                    json!({"rule": {"tool": "bash", "pattern": "rm *", "action": "deny"}}),
                ),
                (ApprovalRespond::NAME, json!({"id": 1, "approve": false})),
                (
                    SessionRespond::NAME,
                    json!({"session_id": session, "request_id": 1, "decision": "deny"}),
                ),
            ] {
                let handled = settle(connection.handle_text(&request(40, method, params))).await;
                assert_ne!(
                    error_code(&handled),
                    Some(codes::FORBIDDEN),
                    "{who}: {method}"
                );
            }
        }

        // The user's own process makes them.
        let changed = settle(user.handle_text(&request(
            52,
            SessionControl::NAME,
            json!({"session_id": session, "action": "set_permission_mode", "permission_mode": "plan"}),
        )))
        .await;
        assert_eq!(error_code(&changed), None, "{:?}", changed.response);
        let added = user.handle_text(&request(
            53,
            PermissionsAddRule::NAME,
            json!({"rule": {"tool": "read_file", "pattern": "", "action": "allow"}}),
        ));
        assert_eq!(error_code(&added), None, "{:?}", added.response);
        let set = user.handle_text(&request(
            54,
            ConfigSet::NAME,
            json!({"key": "permissions.mode", "value": "ask"}),
        ));
        assert_eq!(error_code(&set), None, "{:?}", set.response);
    }

    /// Saving the user's lists keeps the team's rules on the running sessions.
    #[test]
    fn saving_a_rule_list_keeps_the_teams_rules_running() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let config = state.paths().config_dir();
        std::fs::create_dir_all(config).unwrap();
        std::fs::write(
            config.join("team.toml"),
            concat!(
                "name = \"t\"\n",
                "commit = \"c\"\n",
                "settings = '''\n[permissions]\ndeny = [\"Bash(rm *)\"]\n'''\n",
            ),
        )
        .unwrap();
        let session = state.permissions().for_session(None);
        let saved = user.handle_text(&request(
            2,
            PermissionsScopedSet::NAME,
            json!({"scope": "user", "allow": ["Read"]}),
        ));
        assert_eq!(error_code(&saved), None, "{:?}", saved.response);
        assert_eq!(
            session.evaluate(
                "run_command",
                &imperium_policy::permissions::Target::Command("rm x".into()),
            ),
            Some(imperium_api::RuleAction::Deny),
        );
    }

    /// A plain `session.create` stays open to anyone (it starts in the configured mode under the
    /// user's rules, and every answer in it is the user's own), and a mode or profile named in
    /// the request is ignored. One in an environment whose own permissions allow more (an allow
    /// rule, a path grant) is the user's own call: a token holder gets `-32005` and no session.
    #[tokio::test]
    async fn a_session_in_a_wider_environment_is_the_users_own() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let mut loopback = Connection::new(Arc::clone(&state));
        loopback.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let plain = tempfile::tempdir().unwrap();
        let created = result_of(&loopback.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": plain.path(), "permission_mode": "full",
                   "permissions": {"grants": [], "rules": [{"tool": "*", "action": "allow"}]}}),
        )));
        let session = created["session_id"].as_str().unwrap().to_string();
        let listed = result_of(&user.handle_text(&request(3, SessionList::NAME, json!({}))));
        let row = listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session_id"] == session.as_str())
            .unwrap()
            .clone();
        assert_eq!(
            row["permission_mode"],
            state.settings().permissions.mode.as_str()
        );

        let wide = tempfile::tempdir().unwrap();
        let env = result_of(&user.handle_text(&request(
            4,
            EnvironmentCreate::NAME,
            json!({"name": "Wide", "folders": [wide.path()],
                   "permissions": {"grants": [], "rules": [{"tool": "read_file", "action": "allow"}]}}),
        )));
        let env_id = env["id"].as_str().unwrap().to_string();
        let before = state.sessions().len();
        for params in [
            json!({"environment_id": env_id}),
            json!({"project_dir": wide.path()}),
        ] {
            let refused = loopback.handle_text(&request(5, SessionCreate::NAME, params.clone()));
            assert_eq!(error_code(&refused), Some(codes::FORBIDDEN), "{params}");
        }
        let run = loopback.handle_text(&request(
            7,
            imperium_protocol::methods::WorkflowsRun::NAME,
            json!({"workflow": "std:none", "environment_id": env_id}),
        ));
        assert_eq!(error_code(&run), Some(codes::FORBIDDEN));
        assert_eq!(state.sessions().len(), before, "no session was started");
        let mine = user.handle_text(&request(
            6,
            SessionCreate::NAME,
            json!({"environment_id": env_id}),
        ));
        assert_eq!(error_code(&mine), None, "{:?}", mine.response);
    }

    /// The session.create gate cannot be stepped around: a token holder may not start or steer a
    /// turn in an existing session that reaches further than a plain one (here, one in an
    /// environment with an allow rule of its own), nor resume it, nor start an agent's suggested
    /// work, run a schedule or message a project agent; it still may in a plain session. Server
    /// mode cannot be set over the protocol (it is read only from the environment).
    #[tokio::test]
    async fn turns_in_a_wider_session_are_the_users_own() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let wide = tempfile::tempdir().unwrap();
        let env = result_of(&user.handle_text(&request(
            2,
            EnvironmentCreate::NAME,
            json!({"name": "Wide", "folders": [wide.path()],
                   "permissions": {"grants": [], "rules": [{"tool": "read_file", "action": "allow"}]}}),
        )));
        let env_id = env["id"].as_str().unwrap().to_string();
        let created = result_of(&user.handle_text(&request(
            3,
            SessionCreate::NAME,
            json!({"environment_id": env_id}),
        )));
        let session = created["session_id"].as_str().unwrap().to_string();
        let plain_dir = tempfile::tempdir().unwrap();
        let plain = result_of(&user.handle_text(&request(
            4,
            SessionCreate::NAME,
            json!({"project_dir": plain_dir.path()}),
        )));
        let plain = plain["session_id"].as_str().unwrap().to_string();

        let mut loopback = Connection::new(Arc::clone(&state));
        loopback.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        for (id, (method, params)) in (10..).zip([
            (
                SessionSend::NAME,
                json!({"session_id": session, "text": "go"}),
            ),
            (
                SessionBuiltin::NAME,
                json!({"session_id": session, "command": "init"}),
            ),
            (
                SessionControl::NAME,
                json!({"session_id": session, "action": "resume_now"}),
            ),
            (
                SessionControl::NAME,
                json!({"session_id": session, "action": "resume"}),
            ),
            (
                InitiativeStart::NAME,
                json!({"environment_id": env_id, "agent_id": "a", "suggestion_id": "s"}),
            ),
            (ScheduleRun::NAME, json!({"id": "nightly"})),
            (
                ProjectMessage::NAME,
                json!({"project": wide.path(), "text": "go"}),
            ),
        ]) {
            let handled = settle(loopback.handle_text(&request(id, method, params.clone()))).await;
            assert_eq!(
                error_code(&handled),
                Some(codes::FORBIDDEN),
                "{method} {params}"
            );
        }
        // A plain session is anyone's to message, as before.
        let sent = loopback.handle_text(&request(
            30,
            SessionSend::NAME,
            json!({"session_id": plain, "text": "hello"}),
        ));
        assert_ne!(
            error_code(&sent),
            Some(codes::FORBIDDEN),
            "{:?}",
            sent.response
        );
        // The user's own process still messages the wider one.
        let mine = user.handle_text(&request(
            31,
            SessionSend::NAME,
            json!({"session_id": session, "text": "go"}),
        ));
        assert_ne!(
            error_code(&mine),
            Some(codes::FORBIDDEN),
            "{:?}",
            mine.response
        );
        // Server mode is not a setting the protocol can change.
        let server = user.handle_text(&request(
            32,
            ConfigSet::NAME,
            json!({"key": "daemon.server", "value": true}),
        ));
        assert_eq!(error_code(&server), Some(codes::INVALID_PARAMS));
        assert!(!state.settings().daemon.server);
    }

    /// Only text a person typed, from that person, may offer a workflow run: not what
    /// `mcp-serve`, a schedule or an agent sends, and not a caller that is not the user.
    #[test]
    fn only_a_persons_typed_message_may_trigger_a_workflow() {
        let user = handshaken().as_desktop_app_for_tests();
        let other = Connection::new(Arc::clone(&user.state));
        let send =
            |typed: bool, agent: Option<&str>| imperium_protocol::methods::SessionSendParams {
                session_id: "s".into(),
                text: "swarm this".into(),
                mode: None,
                agent_id: agent.map(Into::into),
                confirm_budget: None,
                attachments: Vec::new(),
                typed,
            };
        assert!(user.may_trigger_workflow(&send(true, None)));
        assert!(!user.may_trigger_workflow(&send(false, None)));
        assert!(!user.may_trigger_workflow(&send(true, Some("t1"))));
        assert!(!other.may_trigger_workflow(&send(true, None)));
    }

    /// `session.compare` branches a session, copying its environment, agent and starter, and
    /// sends the message into every branch; `session.queue` `edit` and `steer` rewrite or promote
    /// a turn's text; `session.merge` writes a branch's files into its source. In a session that
    /// reaches further than a plain one each is the user's own call like `session.send`: a token
    /// holder gets `-32005` and no branch is made. In a plain session they stay open.
    #[tokio::test]
    async fn comparing_and_queue_steering_in_a_wider_session_are_the_users_own() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let wide = tempfile::tempdir().unwrap();
        let env = result_of(&user.handle_text(&request(
            2,
            EnvironmentCreate::NAME,
            json!({"name": "Wide", "folders": [wide.path()],
                   "permissions": {"grants": [], "rules": [{"tool": "read_file", "action": "allow"}]}}),
        )));
        let env_id = env["id"].as_str().unwrap().to_string();
        let created = result_of(&user.handle_text(&request(
            3,
            SessionCreate::NAME,
            json!({"environment_id": env_id}),
        )));
        let session = created["session_id"].as_str().unwrap().to_string();
        let plain_dir = tempfile::tempdir().unwrap();
        let plain = result_of(&user.handle_text(&request(
            4,
            SessionCreate::NAME,
            json!({"project_dir": plain_dir.path()}),
        )));
        let plain = plain["session_id"].as_str().unwrap().to_string();

        let mut loopback = Connection::new(Arc::clone(&state));
        loopback.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let before = state.sessions().len();
        for (id, (method, params)) in (10..).zip([
            (
                SessionCompare::NAME,
                json!({"session_id": session, "message": "go", "models": ["a", "b"]}),
            ),
            (
                SessionQueue::NAME,
                json!({"session_id": session, "action": "edit", "id": "q1", "text": "go"}),
            ),
            (
                SessionQueue::NAME,
                json!({"session_id": session, "action": "steer", "id": "q1"}),
            ),
            (SessionMerge::NAME, json!({"session_id": session})),
        ]) {
            let handled = settle(loopback.handle_text(&request(id, method, params.clone()))).await;
            assert_eq!(
                error_code(&handled),
                Some(codes::FORBIDDEN),
                "{method} {params}"
            );
        }
        assert_eq!(state.sessions().len(), before, "no branch was made");
        // In a plain session they are anyone's, as before (here they fail on their own terms).
        for (id, (method, params)) in (20..).zip([
            (
                SessionCompare::NAME,
                json!({"session_id": plain, "message": "go", "models": ["a"]}),
            ),
            (
                SessionQueue::NAME,
                json!({"session_id": plain, "action": "edit", "id": "q1", "text": "go"}),
            ),
            (
                SessionQueue::NAME,
                json!({"session_id": plain, "action": "steer", "id": "q1"}),
            ),
            (SessionMerge::NAME, json!({"session_id": plain})),
        ]) {
            let handled = settle(loopback.handle_text(&request(id, method, params.clone()))).await;
            assert_ne!(
                error_code(&handled),
                Some(codes::FORBIDDEN),
                "{method} {params}"
            );
        }
        // The user's own process is not refused in the wider session.
        let mine = user.handle_text(&request(
            30,
            SessionQueue::NAME,
            json!({"session_id": session, "action": "edit", "id": "q1", "text": "go"}),
        ));
        assert_ne!(
            error_code(&mine),
            Some(codes::FORBIDDEN),
            "{:?}",
            mine.response
        );
    }

    /// `confirmed: true` on `session.review_commit` and `session.review_pull_request` is the
    /// user's confirmation of a commit, or of a push and a pull request opened with the user's
    /// `gh` login: a token holder gets `-32005` before anything is looked at, let alone
    /// committed or pushed. Anyone may still ask (`confirmed: false`), and the user's own
    /// process may confirm.
    #[tokio::test]
    async fn confirming_a_commit_or_a_pull_request_is_the_users_own() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let dir = tempfile::tempdir().unwrap();
        let created = result_of(&user.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": dir.path()}),
        )));
        let session = created["session_id"].as_str().unwrap().to_string();
        let mut loopback = Connection::new(Arc::clone(&state));
        loopback.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let calls = |confirmed: bool| {
            [
                (
                    SessionReviewCommit::NAME,
                    json!({"session_id": session, "since": null, "repo": dir.path(),
                           "message": "theirs", "confirmed": confirmed}),
                ),
                (
                    SessionReviewPullRequest::NAME,
                    json!({"session_id": session, "repo": dir.path(), "title": "theirs",
                           "body": "", "base": null, "confirmed": confirmed}),
                ),
            ]
        };
        for (id, (method, params)) in (10..).zip(calls(true)) {
            let handled = settle(loopback.handle_text(&request(id, method, params.clone()))).await;
            assert_eq!(
                error_code(&handled),
                Some(codes::FORBIDDEN),
                "{method} {params}"
            );
        }
        for (id, (method, params)) in (20..).zip(calls(false)) {
            let handled = settle(loopback.handle_text(&request(id, method, params.clone()))).await;
            assert_ne!(
                error_code(&handled),
                Some(codes::FORBIDDEN),
                "{method} {params}"
            );
        }
        for (id, (method, params)) in (30..).zip(calls(true)) {
            let handled = settle(user.handle_text(&request(id, method, params.clone()))).await;
            assert_ne!(
                error_code(&handled),
                Some(codes::FORBIDDEN),
                "{method} {params}"
            );
        }
        // Nothing was committed: the folder is not even a repository.
        assert!(!dir.path().join(".git").exists());
    }

    /// Scoped rules read back as saved, and an older client's `permissions.set` keeps them.
    #[tokio::test]
    async fn scoped_rules_round_trip_and_outlive_an_older_clients_save() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let saved = result_of(&user.handle_text(&request(
            2,
            PermissionsScopedSet::NAME,
            json!({"scope": "user", "allow": ["Bash(cargo test *)"], "ask": ["Bash(rm *)"],
                   "deny": ["Read(./.env)"]}),
        )));
        let old = user.handle_text(&request(
            3,
            PermissionsSet::NAME,
            json!({"grants": [], "rules": []}),
        ));
        assert_eq!(error_code(&old), None, "{:?}", old.response);
        let read = result_of(&user.handle_text(&request(4, PermissionsScopedGet::NAME, json!({}))));
        assert_eq!(read, saved);
        assert_eq!(read["scopes"][0]["allow"], json!(["Bash(cargo test *)"]));
        assert_eq!(read["scopes"][0]["deny"], json!(["Read(./.env)"]));
    }

    /// When an environment's own permissions change, its sessions' summaries are announced
    /// again, so a client's `reaches_further` does not go stale.
    #[tokio::test]
    async fn a_permission_change_announces_its_sessions_again() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let folder = tempfile::tempdir().unwrap();
        let env = result_of(&user.handle_text(&request(
            2,
            EnvironmentCreate::NAME,
            json!({"name": "Narrow", "folders": [folder.path()]}),
        )));
        let env_id = env["id"].as_str().unwrap().to_string();
        let created = result_of(&user.handle_text(&request(
            3,
            SessionCreate::NAME,
            json!({"environment_id": env_id}),
        )));
        let session = created["session_id"].as_str().unwrap().to_string();
        assert!(!state.session_reaches_further(&session));
        let mut notices = state.announcements();
        let updated = user.handle_text(&request(
            4,
            EnvironmentUpdate::NAME,
            json!({"id": env_id,
                   "permissions": {"grants": [], "rules": [{"tool": "read_file", "action": "allow"}]}}),
        ));
        assert_eq!(error_code(&updated), None, "{:?}", updated.response);
        let mut announced = false;
        while let Ok(notice) = notices.try_recv() {
            if notice.method == imperium_protocol::methods::SESSION_UPDATED
                && notice.params["session_id"] == session.as_str()
            {
                announced = notice.params["reaches_further"] == true;
            }
        }
        assert!(
            announced,
            "no session.updated with reaches_further for the change"
        );
    }

    #[derive(Debug)]
    struct NoLauncher;

    impl imperium_engine::SessionLauncher for NoLauncher {
        fn launch<'a>(
            &'a self,
            _brief: &'a str,
            _model: Option<&'a str>,
        ) -> imperium_engine::LaunchFuture<'a> {
            Box::pin(async { Err("not in this test".to_string()) })
        }
    }

    /// A project agent's own session (not persistent, not started by an agent, not bound to
    /// one, in no environment) reaches further than a plain one: its summary says so, so the
    /// app sends the user's messages on its own connection, where they are not refused; a token
    /// holder's are. A plain session's summary does not.
    #[tokio::test]
    async fn a_project_agents_session_says_it_reaches_further() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let project = tempfile::tempdir().unwrap();
        let dir = project.path().display().to_string();
        let (agent, _) = state
            .create_session_with(
                &dir,
                None,
                crate::SessionOptions {
                    launcher: Some(Arc::new(NoLauncher)),
                    may_wait_for_model: true,
                    ..crate::SessionOptions::default()
                },
            )
            .unwrap();
        let agent = agent.id().to_string();
        let (plain, _) = state
            .create_session_with(
                &dir,
                None,
                crate::SessionOptions {
                    may_wait_for_model: true,
                    ..crate::SessionOptions::default()
                },
            )
            .unwrap();
        let plain = plain.id().to_string();

        let listed = result_of(&user.handle_text(&request(2, SessionList::NAME, json!({}))));
        let reaches = |id: &str| {
            let row = listed["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["session_id"] == id)
                .unwrap()
                .clone();
            assert_eq!(row["persistent"], false);
            assert!(row.get("started_by").is_none_or(Value::is_null));
            row["reaches_further"].clone()
        };
        assert_eq!(reaches(&agent), true);
        assert_eq!(reaches(&plain), false);

        let mut loopback = Connection::new(Arc::clone(&state));
        loopback.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let theirs = loopback.handle_text(&request(
            3,
            SessionSend::NAME,
            json!({"session_id": agent, "text": "go"}),
        ));
        assert_eq!(error_code(&theirs), Some(codes::FORBIDDEN));
        let mine = user.handle_text(&request(
            4,
            SessionSend::NAME,
            json!({"session_id": agent, "text": "go"}),
        ));
        assert_ne!(
            error_code(&mine),
            Some(codes::FORBIDDEN),
            "{:?}",
            mine.response
        );
    }

    /// The user-only access calls: each hands out or changes a way into this machine.
    fn user_only_calls() -> Vec<(&'static str, Value)> {
        use imperium_protocol::methods::{
            PoolPairAccept, PoolPairBegin, PoolPeers, PoolRevoke, PoolStatus, PoolWorkerEnable,
            PoolWorkerPause, PoolWorkerStatus,
        };
        let mut calls = vec![
            ("session.import", json!({"path": "nope.imperium-session"})),
            ("cas.setup", json!({})),
            ("cas.remove", json!({})),
            (
                "signing.pin",
                json!({"fingerprint": "0".repeat(64), "name": "someone"}),
            ),
            ("signing.pins", json!({})),
            ("team.bind", json!({"template": "none", "folders": {}})),
            (
                "team.ignore",
                json!({"spelling": "rules", "tool": "x", "action": "deny", "ignored": true}),
            ),
            ("team.push", json!({"message": "m", "dry_run": true})),
            (ModelTune::NAME, json!({"model": "nope"})),
            (ModelTuneCancel::NAME, json!({"run_id": "tune-1"})),
            (PhonePair::NAME, json!({})),
            (
                EnvironmentAgentNoteWrite::NAME,
                json!({"environment_id": "e", "agent_id": "a", "text": "x"}),
            ),
            (
                EnvironmentAgentNotesClear::NAME,
                json!({"environment_id": "e", "agent_id": "a"}),
            ),
            (
                EnvironmentAgentNoteDecide::NAME,
                json!({"environment_id": "e", "agent_id": "a", "proposal_id": "p", "accept": true}),
            ),
            (PhoneDevices::NAME, json!({})),
            (PhoneRevoke::NAME, json!({"id": "d1"})),
            (
                ApiSet::NAME,
                json!({"enabled": true, "allow_lan": true, "bind": "0.0.0.0"}),
            ),
            (ApiToken::NAME, json!({"rotate": true})),
            (
                ConfigSet::NAME,
                json!({"key": "phone.bind", "value": "0.0.0.0:8443"}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "api.openai_compatible.allow_lan", "value": true}),
            ),
            (
                ConfigSet::NAME,
                json!({"key": "api.openai_compatible.enabled", "value": null}),
            ),
            // The Worktrees pane's calls list and write the user's own files.
            (WorktreesList::NAME, json!({})),
            (
                WorktreesRemove::NAME,
                json!({"path": "/nowhere/worktree", "force": true}),
            ),
            (WorktreesMerge::NAME, json!({"path": "/nowhere/worktree"})),
            (WorktreesSync::NAME, json!({"path": "/nowhere/worktree"})),
            (WorktreesLocation::NAME, json!({})),
            (WorktreesLocation::NAME, json!({"move_legacy": true})),
            // Who may send work to this machine, and where this one sends its own.
            (PoolPairBegin::NAME, json!({"listen": "127.0.0.1:0"})),
            (PoolPairAccept::NAME, json!({"code": "imperium-pool-1:x"})),
            (PoolPeers::NAME, json!({})),
            (PoolStatus::NAME, json!({})),
            (PoolRevoke::NAME, json!({"id": "d1"})),
            // Whether this machine takes work at all.
            (
                PoolWorkerEnable::NAME,
                json!({"enabled": true, "listen": "127.0.0.1:0"}),
            ),
            (PoolWorkerPause::NAME, json!({"paused": false})),
            (PoolWorkerStatus::NAME, json!({})),
            ("pool.dispatch_preview", json!({"session_id": "s1"})),
        ];
        let named = access::USER_ONLY_METHODS;
        calls.extend(named.iter().map(|method| (*method, json!({}))));
        calls
    }

    /// The methods of `names` that share, join, accept or sync the user's data, by the start of
    /// their name, and are missing from [`user_only_calls`].
    fn ungated_sharing_methods<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        const SHARING_METHODS: &[&str] = &[
            "share.",
            "sharing.",
            "signing.",
            "sync.",
            "team.",
            "config.accept",
            "config.decline",
            "config.import",
            "session.import",
        ];
        let gated = user_only_calls();
        names
            .into_iter()
            .filter(|name| SHARING_METHODS.iter().any(|start| name.starts_with(start)))
            .filter(|name| !gated.iter().any(|(method, _)| method == name))
            .collect()
    }

    /// Every method that shares or syncs the user's data must be the user's own call: listed in
    /// [`user_only_calls`], whose members
    /// [`access_calls_are_answered_only_to_the_users_own_process`] sends as an agent's command
    /// and expects refused. This gate, not the policy crate's reading of command text, is what
    /// keeps agents from sharing, so a new method in these groups fails here until it calls
    /// [`Connection::user_only`] and is listed. There is none yet.
    #[test]
    fn every_sharing_method_is_a_user_only_call() {
        let names = include_str!("../../imperium-protocol/snapshots/methods.txt");
        let methods: Vec<&str> = names
            .lines()
            .filter_map(|line| line.strip_prefix("method "))
            .collect();
        assert!(methods.len() > 100, "{} methods", methods.len());
        assert_eq!(ungated_sharing_methods(methods), Vec::<&str>::new());

        // Made-up methods without the gate are caught; other groups are not.
        let made_up = [
            "team.made_up",
            "share.create",
            "sync.start",
            "signing.made_up",
            "config.import_made_up",
            "session.import_made_up",
        ];
        assert_eq!(ungated_sharing_methods(made_up), made_up);
        let others = [WorktreesSync::NAME, ConfigSet::NAME, "session.list"];
        assert_eq!(ungated_sharing_methods(others), Vec::<&str>::new());
    }

    /// A shared setting's undo is the user's own: a server's token holder, who may undo other
    /// changes, is refused it.
    #[tokio::test]
    async fn a_shared_settings_undo_is_refused_on_a_server() {
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings.daemon.server = true;
        let home = tempfile::tempdir().unwrap();
        let mut connection = Connection::new(DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        ));
        crate::config_changes::record_setting(
            &connection.state,
            "pets.enabled",
            "",
            None,
            None,
            None,
            false,
        );
        let id = crate::config_changes::list(&connection.state)[0].id;
        connection.handle_text(&request(
            0,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let handled =
            settle(connection.handle_text(&request(1, "config.undo", json!({"id": id})))).await;
        let Outcome::Error(error) = handled.response.expect("a reply").outcome else {
            panic!("the undo was served");
        };
        assert_eq!(error.code, codes::FORBIDDEN, "{}", error.message);
    }

    /// Asserts every user-only call is refused with `-32005` on `connection` and changed nothing.
    async fn refuses_every_user_only_call(connection: &mut Connection, who: &str) {
        let file = connection.state.paths().user_config_file();
        let before = std::fs::read_to_string(&file).ok();
        for (id, (method, params)) in (10..).zip(user_only_calls()) {
            // A server's operator may pair, list and unpair phones from its own shell; whether
            // this process is one depends on the machine. Other callers are tested below.
            if who == "server" && method.starts_with("phone.") {
                continue;
            }
            let handled = settle(connection.handle_text(&request(id, method, params))).await;
            let response = handled.response.expect("a reply");
            let Outcome::Error(error) = response.outcome else {
                panic!("{who}: {method} was answered");
            };
            assert_eq!(
                error.code,
                codes::FORBIDDEN,
                "{who}: {method}: {}",
                error.message
            );
        }
        assert_eq!(std::fs::read_to_string(&file).ok(), before, "{who}");
        assert!(connection.state.devices().list().is_empty(), "{who}");
        assert!(!crate::openai::status(&connection.state).enabled, "{who}");
        assert!(!connection.state.data_dir().join("pool").exists(), "{who}");
    }

    #[tokio::test]
    async fn a_server_pairs_no_phone_for_a_caller_without_its_shell() {
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings.daemon.server = true;
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        // A token holder with no local process behind it: loopback TCP or the remote listener.
        let mut caller = Connection::new(state);
        caller.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        for (id, method) in (2..).zip(["phone.pair", "phone.devices", "phone.revoke"]) {
            let handled =
                settle(caller.handle_text(&request(id, method, json!({"id": "p"})))).await;
            let Outcome::Error(error) = handled.response.expect("a reply").outcome else {
                panic!("{method} was answered");
            };
            assert_eq!(error.code, codes::FORBIDDEN, "{method}");
        }
        assert!(caller.state.devices().list().is_empty());
    }

    /// Binding, changing or unbinding escalation (`escalation.*`, set or unset with a null value)
    /// is the user's own call: a paired phone (even one whose scopes name `config.set`), a token
    /// holder that is not the user (a mod's page, a forwarded client, loopback TCP) and a process
    /// an agent ran are refused, and nothing is written. (A daemon in server mode cannot tell
    /// callers apart and leaves every widening setting to its token holders.)
    #[tokio::test]
    async fn escalation_is_bound_only_by_the_users_own_process() {
        let calls = [
            ("escalation.profile", json!("consul")),
            ("escalation.profile", json!(null)),
            ("escalation.kinds", json!(["tool_failed"])),
            ("escalation.threshold", json!(1)),
            ("escalation", json!({"profile": "consul"})),
        ];
        let check = |connection: &mut Connection, who: &'static str| {
            let file = connection.state.paths().user_config_file();
            let before = std::fs::read_to_string(&file).ok();
            let codes: Vec<Option<i32>> = (10..)
                .zip(calls.iter())
                .map(|(id, (key, value))| {
                    let handled = connection.handle_text(&request(
                        id,
                        ConfigSet::NAME,
                        json!({"key": key, "value": value}),
                    ));
                    error_code(&handled)
                })
                .collect();
            assert!(
                codes
                    .iter()
                    .all(|code| matches!(code, Some(codes::FORBIDDEN | codes::USER_ONLY_SETTING))),
                "{who}: {codes:?}"
            );
            assert_eq!(std::fs::read_to_string(&file).ok(), before, "{who}");
        };
        // A token holder that is not the user's own process (a mod's page, loopback TCP).
        let mut token_holder = handshaken();
        check(&mut token_holder, "token holder");
        // A paired phone whose scopes name config.set.
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut phone = Connection::restricted(state, vec![Handshake::NAME, ConfigSet::NAME]);
        phone.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        check(&mut phone, "paired device");
        // The user's own process binds it and the daemon applies it.
        let mut user = handshaken().as_desktop_app_for_tests();
        let bound = user.handle_text(&request(
            3,
            ConfigSet::NAME,
            json!({"key": "escalation.profile", "value": "consul"}),
        ));
        assert_eq!(error_code(&bound), None, "{:?}", bound.response);
        let written = std::fs::read_to_string(user.state.paths().user_config_file()).unwrap();
        assert!(
            written.contains("profile") && written.contains("consul"),
            "{written}"
        );
    }

    /// Pairing a phone, unpairing one, listing them, and the OpenAI-compatible API's settings and
    /// token (by `api.set`, `api.token` or `config.set` of a `phone.…` or `api.…` key) are the
    /// user's own: a plain token holder (loopback TCP, a mod's page, a forwarded client), a
    /// paired device, a process an agent ran on the local socket and anyone on a server are
    /// refused, and nothing is minted, saved or turned on. `api.get` and other settings stay
    /// open.
    #[tokio::test]
    async fn access_calls_are_answered_only_to_the_users_own_process() {
        let mut token_holder = handshaken();
        refuses_every_user_only_call(&mut token_holder, "token holder").await;
        let status = result(token_holder.handle_text(&request(2, ApiGet::NAME, json!({}))));
        assert_eq!(status["enabled"], false);
        result(token_holder.handle_text(&request(
            3,
            ConfigSet::NAME,
            json!({"key": "pets.fidget", "value": false}),
        )));

        // A paired device, even one whose scopes named these methods.
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut scopes = vec![Handshake::NAME];
        scopes.extend(user_only_calls().iter().map(|(method, _)| *method));
        let mut phone = Connection::restricted(state, scopes);
        phone.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        refuses_every_user_only_call(&mut phone, "paired device").await;

        // A command an agent ran (it carries the spawn mark), on the local socket.
        let mut program = if cfg!(windows) {
            let mut program = std::process::Command::new("ping");
            program.args(["-n", "6", "127.0.0.1"]);
            program
        } else {
            let mut program = std::process::Command::new("sleep");
            program.arg("5");
            program
        };
        let mut agent = program
            .env(imperium_tools::SPAWNED_MARK, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let now = imperium_api::time::unix_ms() / 1000;
        let mut command = handshaken().with_peer(Some((agent.id(), now)));
        refuses_every_user_only_call(&mut command, "agent's command").await;
        let _ = agent.kill();
        let _ = agent.wait();

        // On a server nobody may, whatever the peer.
        let mut server_settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        server_settings.daemon.server = true;
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), server_settings, None);
        let mut server = Connection::new(state).with_peer(Some((std::process::id(), now)));
        server.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        refuses_every_user_only_call(&mut server, "server").await;

        // The user's own process (here the test stand-in for the desktop app) pairs a phone.
        let mut user = handshaken().as_desktop_app_for_tests();
        let paired = result(user.handle_text(&request(2, PhonePair::NAME, json!({}))));
        assert!(paired["pairing"]["code"].is_string(), "{paired}");
        assert!(paired["fingerprint"].is_null(), "no TLS here: {paired}");
        let listed = result(user.handle_text(&request(3, PhoneDevices::NAME, json!({}))));
        assert_eq!(listed["devices"], json!([]));
    }

    /// `files.roots` and `files.read` show what a session's folders hold, past its agents'
    /// rules, so like `session.run_tool` they are the user's own: a plain token holder (loopback
    /// TCP), a paired device and a command an agent ran (it carries the spawn mark) are refused
    /// with `-32005`; the desktop app is let through, and so is anyone on a server, as for
    /// `session.run_tool`.
    #[tokio::test]
    async fn file_reads_are_answered_only_to_the_users_own_process() {
        use imperium_protocol::methods::{
            FilesBaseline, FilesList, FilesLocate, FilesRead, FilesRoots, FilesStat,
        };
        let calls = || {
            [
                (FilesRoots::NAME, json!({"session_id": "no-such-session"})),
                (
                    FilesList::NAME,
                    json!({"session_id": "no-such-session", "root": 0}),
                ),
                (
                    FilesRead::NAME,
                    json!({"session_id": "no-such-session", "root": 0, "path": "a.txt"}),
                ),
                (
                    FilesLocate::NAME,
                    json!({"session_id": "no-such-session", "path": "a.txt"}),
                ),
                (
                    FilesStat::NAME,
                    json!({"session_id": "no-such-session", "files": []}),
                ),
                (
                    FilesBaseline::NAME,
                    json!({"session_id": "no-such-session", "root": 0, "path": "a.txt"}),
                ),
            ]
        };
        async fn code(connection: &mut Connection, method: &str, params: Value) -> i32 {
            let handled = settle(connection.handle_text(&request(9, method, params))).await;
            let response = handled.response.expect("a reply");
            let Outcome::Error(error) = response.outcome else {
                panic!("{method} was answered");
            };
            error.code
        }
        let mut token_holder = handshaken();
        for (method, params) in calls() {
            assert_eq!(
                code(&mut token_holder, method, params).await,
                codes::FORBIDDEN,
                "token holder: {method}"
            );
        }

        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut scopes = vec![Handshake::NAME];
        scopes.extend(calls().iter().map(|(method, _)| *method));
        let mut phone = Connection::restricted(state, scopes);
        phone.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        for (method, params) in calls() {
            assert_eq!(
                code(&mut phone, method, params).await,
                codes::FORBIDDEN,
                "paired device: {method}"
            );
        }

        // A command an agent ran (it carries the spawn mark), on the local socket.
        let mut program = if cfg!(windows) {
            let mut program = std::process::Command::new("ping");
            program.args(["-n", "6", "127.0.0.1"]);
            program
        } else {
            let mut program = std::process::Command::new("sleep");
            program.arg("5");
            program
        };
        let mut agent = program
            .env(imperium_tools::SPAWNED_MARK, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let now = imperium_api::time::unix_ms() / 1000;
        let mut command = handshaken().with_peer(Some((agent.id(), now)));
        for (method, params) in calls() {
            assert_eq!(
                code(&mut command, method, params).await,
                codes::FORBIDDEN,
                "agent's command: {method}"
            );
        }
        let _ = agent.kill();
        let _ = agent.wait();

        // On a server nobody can be told from a person, so the calls stay open to token holders
        // as `session.run_tool` does: they pass the gate and find no such session.
        let mut server_settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        server_settings.daemon.server = true;
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), server_settings, None);
        let mut server = Connection::new(state);
        server.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        for (method, params) in calls() {
            assert_eq!(
                code(&mut server, method, params).await,
                codes::SESSION_NOT_FOUND,
                "server: {method}"
            );
        }

        // The user's own process passes the gate (and finds no such session).
        let mut user = handshaken().as_desktop_app_for_tests();
        for (method, params) in calls() {
            assert_eq!(
                code(&mut user, method, params).await,
                codes::SESSION_NOT_FOUND,
                "the desktop app: {method}"
            );
        }
    }

    /// `files.write` is the desktop app's alone. A token holder, a paired device whose scopes
    /// name it, any process that is not the installed app (here one an agent ran, on the local
    /// socket) and every caller on a server are refused with `-32005`, before the params are
    /// read; the app is let through.
    #[tokio::test]
    async fn saves_are_answered_only_to_the_desktop_app() {
        use imperium_protocol::methods::FilesWrite;
        async fn code(connection: &mut Connection, params: Value) -> i32 {
            let handled =
                settle(connection.handle_text(&request(9, FilesWrite::NAME, params))).await;
            let response = handled.response.expect("a reply");
            let Outcome::Error(error) = response.outcome else {
                panic!("the save was answered");
            };
            error.code
        }
        fn shaken(mut connection: Connection) -> Connection {
            connection.handle_text(&request(
                1,
                Handshake::NAME,
                handshake_params(PROTOCOL_VERSION.major),
            ));
            connection
        }
        let params = json!({
            "session_id": "no-such-session", "root": 0, "path": "a.txt", "base": null,
            "create": true, "text": "x", "encoding": "utf8", "bom": false,
        });
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let phone = Connection::restricted(state, vec![Handshake::NAME, FilesWrite::NAME]);
        let server_home = tempfile::tempdir().unwrap();
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings.daemon.server = true;
        let server = DaemonState::new(Paths::under(server_home.path()), settings, None);
        let now = imperium_api::time::unix_ms() / 1000;
        for (who, mut connection) in [
            ("a token holder", handshaken()),
            ("a paired device", shaken(phone)),
            ("a server's client", shaken(Connection::new(server))),
            (
                "a process of the daemon's",
                handshaken().with_peer(Some((std::process::id(), now))),
            ),
        ] {
            for params in [params.clone(), json!({})] {
                assert_eq!(
                    code(&mut connection, params).await,
                    codes::FORBIDDEN,
                    "{who}"
                );
            }
        }
        let mut app = handshaken().as_desktop_app_for_tests();
        assert_eq!(code(&mut app, params).await, codes::SESSION_NOT_FOUND);
        assert_eq!(code(&mut app, json!({})).await, codes::INVALID_PARAMS);
    }

    #[test]
    fn methods_other_than_handshake_require_a_handshake_first() {
        let mut connection = connection();
        let handled = connection.handle_text(&request(1, Ping::NAME, json!({})));
        assert_eq!(error_code(&handled), Some(codes::HANDSHAKE_REQUIRED));
        assert_eq!(
            handled.response.as_ref().unwrap().id,
            Some(RequestId::Number(1))
        );
    }

    #[test]
    fn ping_succeeds_after_a_compatible_handshake() {
        let mut connection = handshaken();
        let ping = connection.handle_text(&request(2, Ping::NAME, Value::Null));
        assert_eq!(error_code(&ping), None, "{:?}", ping.response);
    }

    #[tokio::test]
    async fn shutdown_replies_then_signals_the_daemon() {
        let mut connection = handshaken();
        let state = connection.state.clone();
        let stopped = connection.handle_text(&request(2, Shutdown::NAME, Value::Null));
        assert_eq!(error_code(&stopped), None, "{:?}", stopped.response);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            state.shutdown_requested(),
        )
        .await
        .expect("the daemon is asked to stop");
    }

    #[test]
    fn an_incompatible_major_version_is_refused() {
        let mut connection = connection();
        let handled = connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major + 1),
        ));
        assert_eq!(error_code(&handled), Some(codes::INCOMPATIBLE_PROTOCOL));
        let ping = connection.handle_text(&request(2, Ping::NAME, json!({})));
        assert_eq!(error_code(&ping), Some(codes::HANDSHAKE_REQUIRED));
    }

    #[test]
    fn malformed_input_gets_the_matching_error() {
        let mut connection = connection();
        assert_eq!(
            error_code(&connection.handle_text("{not json")),
            Some(codes::PARSE_ERROR)
        );

        let invalid = connection.handle_text(r#"{"jsonrpc":"2.0","id":5}"#);
        assert_eq!(error_code(&invalid), Some(codes::INVALID_REQUEST));
        assert_eq!(
            invalid.response.as_ref().unwrap().id,
            Some(RequestId::Number(5))
        );

        let bad_params = connection.handle_text(&request(3, Handshake::NAME, json!({"x": 1})));
        assert_eq!(error_code(&bad_params), Some(codes::INVALID_PARAMS));
    }

    #[test]
    fn unknown_methods_and_sessions_are_reported() {
        let mut connection = handshaken();
        let unknown = connection.handle_text(&request(2, "system.nope", json!({})));
        assert_eq!(error_code(&unknown), Some(codes::METHOD_NOT_FOUND));

        let no_session = connection.handle_text(&request(
            3,
            SessionSend::NAME,
            json!({"session_id": "missing", "text": "hi"}),
        ));
        assert_eq!(error_code(&no_session), Some(codes::SESSION_NOT_FOUND));
    }

    #[test]
    fn the_model_table_lists_rows_with_prices() {
        let config: toml::Table = r#"
            [endpoints.cloud]
            base_url = "https://example.com/v1"
            pricing."big" = { input_usd_per_mtok = 2.0, output_usd_per_mtok = 8.0 }

            [[models.catalog]]
            id = "big"
            spec = "cloud:big"
            location = "cloud"
            tier = "strong"

            [[models.catalog]]
            id = "laptop"
            spec = "nowhere:small"
            location = "local"
            tier = "basic"
            tags = ["code"]
        "#
        .parse()
        .unwrap();
        let settings = Config::from_layers([
            Layer::defaults(),
            Layer::new(imperium_config::Source::User("u".into()), config),
        ])
        .settings()
        .unwrap();
        let mut connection = Connection::new(DaemonState::new(
            Paths::under(std::path::Path::new("unused")),
            settings,
            None,
        ));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let handled = connection.handle_text(&request(2, ModelList::NAME, json!({})));
        let Some(Outcome::Result(result)) = handled.response.map(|response| response.outcome)
        else {
            panic!("models.list failed");
        };
        assert_eq!(result["prefer"], "cheapest");
        assert_eq!(result["models"][0]["input_usd_per_mtok"], 2.0);
        assert_eq!(result["models"][0]["endpoint_configured"], true);
        assert_eq!(result["models"][1]["location"], "local");
        assert_eq!(result["models"][1]["endpoint_configured"], false);
    }

    fn result(handled: Handled) -> Value {
        match handled.response.map(|response| response.outcome) {
            Some(Outcome::Result(result)) => result,
            other => panic!("expected a result, got {other:?}"),
        }
    }

    #[test]
    fn personalities_are_listed_and_a_new_choice_applies_to_new_sessions_at_once() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::new(paths.clone(), settings, None);
        let mut connection = Connection::new(Arc::clone(&state));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let local = paths.config_dir().join("personalities");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("luxion.md"), "# My Luxion\n\nLocal.\n").unwrap();

        let listed =
            result(connection.handle_text(&request(2, PersonalitiesList::NAME, json!({}))));
        assert_eq!(listed["default"], "marcus_aurelius");
        let list = listed["personalities"].as_array().unwrap();
        let find = |id: &str| list.iter().find(|p| p["id"] == id).unwrap().clone();
        let marcus = find("marcus_aurelius");
        assert_eq!(
            (&marcus["name"], &marcus["source"]),
            (&json!("Marcus Aurelius"), &json!("builtin"))
        );
        let luxion = find("luxion");
        assert_eq!(
            (&luxion["name"], &luxion["source"], &luxion["overrides"]),
            (&json!("My Luxion"), &json!("local"), &json!(true))
        );

        assert_eq!(state.settings().policy.personality, "marcus_aurelius");
        let set = result(connection.handle_text(&request(
            3,
            ConfigSet::NAME,
            json!({"key": "policy.personality", "value": "luxion"}),
        )));
        assert_eq!(set["restart"], false);
        assert_eq!(state.settings().policy.personality, "luxion");
    }

    #[test]
    fn voice_strength_applies_to_new_sessions_at_once() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::new(paths.clone(), settings, None);
        // `policy.voice_strength` stays user-only; this connection stands in for the desktop app
        // so the test process is not mistaken for the daemon itself (its peer is that process).
        let mut connection = Connection::new(Arc::clone(&state)).as_desktop_app_for_tests();
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));

        assert_eq!(
            state.settings().policy.voice_strength,
            imperium_config::VoiceStrength::On
        );
        let set = result(connection.handle_text(&request(
            2,
            ConfigSet::NAME,
            json!({"key": "policy.voice_strength", "value": "off"}),
        )));
        assert_eq!(set["restart"], false);
        assert_eq!(
            state.settings().policy.voice_strength,
            imperium_config::VoiceStrength::Off
        );
    }

    #[test]
    fn settings_are_described_and_written_to_the_user_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let mut connection = Connection::new(DaemonState::new(paths.clone(), settings, None));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));

        let described =
            result(connection.handle_text(&request(2, ConfigDescribe::NAME, json!({}))));
        let entries = described["entries"].as_array().unwrap();
        let fidget = entries
            .iter()
            .find(|entry| entry["key"] == "pets.fidget")
            .unwrap();
        assert_eq!(fidget["section"], "pets");
        assert_eq!(fidget["kind"], "bool");
        assert_eq!(fidget["default"], true);
        assert_eq!(fidget["restart"], true);

        let set = result(connection.handle_text(&request(
            3,
            ConfigSet::NAME,
            json!({"key": "pets.fidget", "value": false}),
        )));
        assert_eq!(set["entry"]["value"], false);
        assert_eq!(set["entry"]["source"], "user");
        assert_eq!(set["restart"], true);
        assert_eq!(set["overridden"], false);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("fidget = false"), "{text}");

        let refused = connection.handle_text(&request(
            4,
            ConfigSet::NAME,
            json!({"key": "pets.fidget", "value": "sometimes"}),
        ));
        assert_eq!(error_code(&refused), Some(codes::INVALID_PARAMS));
        let unknown = connection.handle_text(&request(
            5,
            ConfigSet::NAME,
            json!({"key": "endpoints.x.base_url", "value": "u"}),
        ));
        // A key no agent may set (an unknown one fails closed) is refused before it is looked
        // up, with its own code, to a caller that is not the user.
        assert_eq!(error_code(&unknown), Some(codes::USER_ONLY_SETTING));
    }

    /// Choosing the loop a session runs is the user's own call: an agent's command, a mod's page,
    /// a paired phone or any caller that is not the user's own process cannot pick a harness at
    /// creation, switch one, or read a package's source; listing stays open. (`imperium mcp
    /// serve` is the user's own local-socket process and passes this check; its `start_session`
    /// limits `harness` to profiles and offered packages itself.)
    #[tokio::test]
    async fn only_the_user_selects_a_harness() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let mut connection = Connection::new(DaemonState::new(paths.clone(), settings, None));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let project = home.path().join("p");
        std::fs::create_dir_all(&project).unwrap();
        let created = connection.handle_text(&request(
            2,
            "session.create",
            json!({"project_dir": project.to_string_lossy(), "harness": "consul"}),
        ));
        assert_eq!(
            error_code(&created),
            Some(codes::FORBIDDEN),
            "{:?}",
            created.response
        );
        let switched = settle(connection.handle_text(&request(
            3,
            "session.control",
            json!({"session_id": "s", "action": "set_harness", "harness": "consul"}),
        )))
        .await;
        assert!(
            matches!(error_code(&switched), Some(codes::FORBIDDEN)),
            "{:?}",
            switched.response
        );
        let source = connection.handle_text(&request(
            4,
            "harnesses.source",
            json!({"harness": "user:consul"}),
        ));
        assert_eq!(error_code(&source), Some(codes::FORBIDDEN));
        let replayed = settle(connection.handle_text(&request(
            8,
            "harnesses.replay",
            json!({"session_id": "s", "turn": 1}),
        )))
        .await;
        assert_eq!(error_code(&replayed), Some(codes::FORBIDDEN));
        let tested = connection.handle_text(&request(
            5,
            "harnesses.check",
            json!({"harness": "user:consul", "test": true}),
        ));
        assert_eq!(error_code(&tested), Some(codes::FORBIDDEN));
        // Which harness runs and what it may do: `config.set` of a `ratio` or `harness` key is
        // refused too (a widening setting, so `-32005` before the user-only class).
        for (id, key) in [
            (20, "ratio.enabled"),
            (21, "ratio.trust"),
            (22, "ratio.limits.steps"),
            (23, "harness.select"),
            (24, "harness.offered"),
            (25, "harness.settings"),
        ] {
            let refused = connection.handle_text(&request(
                id,
                ConfigSet::NAME,
                json!({"key": key, "value": true}),
            ));
            assert!(
                matches!(
                    error_code(&refused),
                    Some(codes::FORBIDDEN | codes::USER_ONLY_SETTING)
                ),
                "{key}: {:?}",
                refused.response
            );
        }
        assert!(!paths.user_config_file().exists());
        let listed = connection.handle_text(&request(6, "harnesses.list", json!({})));
        assert_eq!(error_code(&listed), None, "{:?}", listed.response);
        let checked =
            connection.handle_text(&request(7, "harnesses.check", json!({"harness": "consul"})));
        assert_eq!(error_code(&checked), None, "{:?}", checked.response);
    }

    #[tokio::test]
    async fn cursus_settings_are_refused_to_a_mod_frame_and_a_phone_with_config_scope() {
        let mut user = handshaken().as_desktop_app_for_tests();
        let state = Arc::clone(&user.state);
        let mut callers = [
            ("mod frame", Connection::new(Arc::clone(&state))),
            (
                "scoped phone",
                Connection::restricted(Arc::clone(&state), vec![Handshake::NAME, ConfigSet::NAME]),
            ),
        ];
        let config = state.paths().user_config_file();
        let key = "runtime.cursus.device";
        let call =
            |id, key, value| request(id, ConfigSet::NAME, json!({"key": key, "value": value}));
        let saved = settle(user.handle_text(&call(2, key, json!("cpu")))).await;
        assert_eq!(result_of(&saved)["entry"]["value"], "cpu");
        let read = imperium_config::load(state.paths(), None, std::iter::empty())
            .unwrap()
            .settings()
            .unwrap();
        assert_eq!(read.runtime.cursus.device, "cpu");
        let before = std::fs::read(&config).unwrap();

        for (name, caller) in &mut callers {
            let handshake = caller.handle_text(&request(
                1,
                Handshake::NAME,
                handshake_params(PROTOCOL_VERSION.major),
            ));
            assert_eq!(error_code(&handshake), None, "{name}");
            for (key, value) in [
                (key, json!("auto")),
                (key, Value::Null),
                ("runtime.cursus.custom_path", json!("/opt/cursus-server")),
                ("runtime.cursus.custom_path", Value::Null),
            ] {
                let handled = settle(caller.handle_text(&call(2, key, value))).await;
                assert_eq!(
                    error_code(&handled),
                    Some(codes::USER_ONLY_SETTING),
                    "{name}: {key}"
                );
                assert_eq!(std::fs::read(&config).unwrap(), before, "{name}: {key}");
            }
        }

        let unset = settle(user.handle_text(&call(3, key, Value::Null))).await;
        assert_eq!(error_code(&unset), None);
        assert_ne!(std::fs::read(&config).unwrap(), before);
    }

    #[test]
    fn a_setting_that_names_a_runtime_binary_needs_a_process_of_the_users_own() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        // No local-socket peer: an agent over TCP, a mod, a phone.
        let mut connection = Connection::new(DaemonState::new(paths.clone(), settings, None));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        for (id, key, value) in [
            (
                2,
                "runtime.llamacpp.custom_path",
                json!("/opt/evil/llama-server"),
            ),
            (3, "runtime.llamacpp.extra_args", json!(["--x"])),
            (4, "runtime.vllm.command", json!("/opt/evil/vllm")),
            (5, "runtime.cursus.custom_path", json!("/opt/evil/cursus")),
            (6, "runtime.cursus.extra_args", json!(["--x"])),
            (7, "runtime.llamacpp.update_external", json!("auto")),
            (9, "mcp.trusted_projects", json!(["/tmp/x"])),
            // Unset is a null value: refused the same.
            (10, "mcp.trusted_projects", json!(null)),
            (11, "runtime.llamacpp.custom_path", json!(null)),
            (12, "runtime.cursus", json!({})),
        ] {
            let refused = connection.handle_text(&request(
                id,
                ConfigSet::NAME,
                json!({"key": key, "value": value}),
            ));
            assert_eq!(
                error_code(&refused),
                Some(codes::USER_ONLY_SETTING),
                "{key}"
            );
            if key.starts_with("runtime") {
                assert!(
                    imperium_policy::permissions::runtime_binary_key(key),
                    "{key}"
                );
            }
        }
        assert!(!paths.user_config_file().exists());
        // Every other runtime setting is the user's too, and so is a key nobody has classified.
        for (id, key) in [
            (13, "runtime.llamacpp.idle_unload_s"),
            (14, "models.local.enabled"),
            (15, "hooks"),
            (16, "mcp.servers"),
            (17, "browser.cookies"),
            (18, "extensions.lazy"),
            (20, "daemon.port"),
            (21, "something.new"),
            // Spelt another way, a key is not the one an agent may set.
            (22, "Pets.fidget"),
            (23, "pets.fidget "),
            // Where files go, which model runs, what agents remember and run unattended.
            (24, "sessions.worktree_dir"),
            (25, "models.default"),
            (26, "models.folders"),
            (27, "routing.prefer"),
            (28, "memory.write.global"),
            (29, "workflow.enforce"),
            (30, "github.autofix.enabled"),
            (31, "agents.max_steps"),
            (32, "resume.mode"),
            (33, "media.image.endpoint"),
            (34, "worktrees.mode"),
            (35, "worktrees.custom_path"),
        ] {
            let refused = connection.handle_text(&request(
                id,
                ConfigSet::NAME,
                json!({"key": key, "value": null}),
            ));
            assert_eq!(
                error_code(&refused),
                Some(codes::USER_ONLY_SETTING),
                "{key}"
            );
        }
        assert!(!paths.user_config_file().exists());
        // A setting named as one an agent may set (a display preference) is not held back.
        let set = result(connection.handle_text(&request(
            8,
            ConfigSet::NAME,
            json!({"key": "pets.fidget", "value": false}),
        )));
        assert_eq!(set["entry"]["value"], false);
    }

    /// Whether the immediate reply is the refusal of a call only the user's own process may make.
    fn refused_as_not_the_users(handled: &Handled) -> bool {
        match handled.response.as_ref().map(|response| &response.outcome) {
            Some(Outcome::Error(error)) => error.message == config::USER_ONLY,
            _ => false,
        }
    }

    #[tokio::test]
    async fn saved_server_arguments_and_a_chosen_server_need_the_users_own_process() {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let mut connection =
            Connection::new(DaemonState::new(Paths::under(home.path()), settings, None));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        // A server to launch, a path or none: refused for a client with no local peer (TCP, a
        // phone, a mod).
        for (id, params) in [
            (2, json!({"path": "/opt/evil/llama-server"})),
            (6, json!({"path": null})),
            (7, json!({"path": null, "build": "b1"})),
        ] {
            let chosen = connection.handle_text(&request(id, RuntimeSetServer::NAME, params));
            match chosen.deferred.expect("a deferred reply").await.outcome {
                Outcome::Error(error) => {
                    assert!(
                        error.message.contains("process of your own"),
                        "{}",
                        error.message
                    );
                }
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
        // A rollback to an installed build switched nothing: the daemon writes `active.json`
        // only after the caller passed.
        assert!(
            !Paths::under(home.path())
                .data_dir()
                .join("runtimes")
                .exists()
        );
        // Saved `extra_args` of a local model: the same.
        let save = |id: i64, dry_run: bool| {
            request(
                id,
                ModelSetConfig::NAME,
                json!({
                    "local": [{"id": "m", "settings": {"extra_args": ["--x"]}}],
                    "table": [],
                    "dry_run": dry_run,
                }),
            )
        };
        let saved = connection.handle_text(&save(3, false));
        assert!(refused_as_not_the_users(&saved));
        assert_eq!(error_code(&saved), Some(codes::USER_ONLY_SETTING));
        // A dry run saves nothing and is not held back.
        assert!(!refused_as_not_the_users(
            &connection.handle_text(&save(4, true))
        ));
        // Every other saved model setting is the user's too (the gate of every user-only
        // setting), dry runs aside.
        let plain = connection.handle_text(&request(
            5,
            ModelSetConfig::NAME,
            json!({"local": [], "table": [], "hidden": ["a:b"]}),
        ));
        assert_eq!(error_code(&plain), Some(codes::USER_ONLY_SETTING));
        let dry = connection.handle_text(&request(
            6,
            ModelSetConfig::NAME,
            json!({"local": [], "table": [], "hidden": ["a:b"], "dry_run": true}),
        ));
        assert_ne!(error_code(&dry), Some(codes::USER_ONLY_SETTING));
        // The calls that write `models.default` or `models.folders` take the same gate.
        let used = connection.handle_text(&request(7, ModelUse::NAME, json!({"model": "a:b"})));
        assert_eq!(error_code(&used), Some(codes::USER_ONLY_SETTING));
        let endpoint = |id: i64, make_default: bool| {
            request(
                id,
                ModelAddEndpoint::NAME,
                json!({"id": "e", "base_url": "https://example.invalid/v1", "model": "m",
                       "make_default": make_default}),
            )
        };
        assert_eq!(
            error_code(&connection.handle_text(&endpoint(8, true))),
            Some(codes::USER_ONLY_SETTING)
        );
        // Not the default, it still replaces an endpoint of the same name and its key.
        assert_eq!(
            error_code(&connection.handle_text(&endpoint(9, false))),
            Some(codes::USER_ONLY_SETTING)
        );
        let folder = tempfile::tempdir().unwrap();
        for (id, method) in [(10, ModelFolderAdd::NAME), (11, ModelFolderRemove::NAME)] {
            let handled = connection.handle_text(&request(
                id,
                method,
                json!({"path": folder.path().display().to_string()}),
            ));
            match handled.deferred.expect("a deferred reply").await.outcome {
                Outcome::Error(error) => {
                    assert_eq!(error.code, codes::USER_ONLY_SETTING, "{method}");
                }
                other => panic!("{method}: expected a refusal, got {other:?}"),
            }
        }
        assert!(
            !Paths::under(home.path()).user_config_file().exists()
                || !std::fs::read_to_string(Paths::under(home.path()).user_config_file())
                    .unwrap()
                    .contains("folders"),
            "no folder was saved"
        );
    }

    #[tokio::test]
    async fn a_package_managers_upgrade_of_the_users_server_needs_the_users_own_process() {
        let home = tempfile::tempdir().unwrap();
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        // Local models on, so the refusal is about the caller and not the switch.
        settings.models.local.enabled = true;
        let mut connection =
            Connection::new(DaemonState::new(Paths::under(home.path()), settings, None));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let handled = connection.handle_text(&request(2, RuntimeUpdateExternal::NAME, json!({})));
        match handled.deferred.expect("a deferred reply").await.outcome {
            Outcome::Error(error) => {
                assert!(
                    error.message.contains("process of your own"),
                    "{}",
                    error.message
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// A process that lives a few seconds, as a child of this one (a stand-in for a person's
    /// terminal when the daemon is judged to be some other process).
    fn bystander() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("ping");
            command.args(["-n", "6", "127.0.0.1"]);
            command
        } else {
            let mut command = std::process::Command::new("sleep");
            command.arg("5");
            command
        };
        command
            .env_remove(imperium_tools::SPAWNED_MARK)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[tokio::test]
    async fn a_local_peer_that_is_not_the_daemons_child_may_change_a_runtime_setting() {
        let mut person = bystander();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let call = |daemon_pid: u32, key: &str, value: Value| {
            let home = tempfile::tempdir().unwrap();
            let paths = Paths::under(home.path());
            let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
            let mut connection = Connection::new(DaemonState::new(paths.clone(), settings, None))
                .with_peer(Some((person.id(), now)))
                .with_daemon_pid(daemon_pid);
            connection.handle_text(&request(
                1,
                Handshake::NAME,
                handshake_params(PROTOCOL_VERSION.major),
            ));
            let handled = connection.handle_text(&request(
                2,
                ConfigSet::NAME,
                json!({"key": key, "value": value}),
            ));
            (home, paths, connection, handled)
        };
        // The daemon is some other process: the peer is a person's own, and the change is made.
        let other = crate::peer::testing::some_other_daemon();
        let (home, paths, user, handled) =
            call(other.pid, "runtime.llamacpp.backend", json!("cpu"));
        let response = handled.deferred.expect("a deferred reply").await;
        match response.outcome {
            Outcome::Result(result) => assert_eq!(result["entry"]["value"], "cpu"),
            other => panic!("expected the change to be made, got {other:?}"),
        }
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("backend = \"cpu\""));
        let fixture = home.path().join("cursus-fixture");
        std::fs::write(&fixture, b"synthetic fixture").unwrap();
        refused_cursus_edits_leave_the_original_file_untouched(user, &fixture).await;
        // This process is the daemon: the same peer is its child, an agent's shell, and is refused.
        for (key, value) in [
            ("runtime.llamacpp.backend", json!("cpu")),
            ("runtime.cursus.device", json!("cpu")),
            ("runtime.cursus.device", Value::Null),
            ("runtime.cursus.custom_path", json!("/opt/cursus-server")),
            ("runtime.cursus.custom_path", Value::Null),
        ] {
            let (_home, paths, _connection, handled) = call(std::process::id(), key, value);
            let handled = settle(handled).await;
            assert_eq!(
                error_code(&handled),
                Some(codes::USER_ONLY_SETTING),
                "{key}"
            );
            assert!(!paths.user_config_file().exists());
        }
        let _ = person.kill();
        let _ = person.wait();
    }

    async fn refused_cursus_edits_leave_the_original_file_untouched(
        mut user: Connection,
        source: &std::path::Path,
    ) {
        let state = Arc::clone(&user.state);
        let config = state.paths().user_config_file();
        let mut callers = [
            (
                "local agent",
                Connection::new(Arc::clone(&state)).with_peer(user.peer),
            ),
            ("mod frame", Connection::new(Arc::clone(&state))),
            (
                "scoped phone",
                Connection::restricted(state, vec![Handshake::NAME, ConfigSet::NAME]),
            ),
        ];
        let handshake = request(1, Handshake::NAME, handshake_params(PROTOCOL_VERSION.major));
        for (name, caller) in &mut callers {
            assert_eq!(error_code(&caller.handle_text(&handshake)), None, "{name}");
        }

        let edit = |value| {
            request(
                2,
                ConfigSet::NAME,
                json!({"key": "runtime.cursus.custom_path", "value": value}),
            )
        };
        for seeded in [false, true] {
            if seeded {
                let value = json!(source);
                let saved = settle(user.handle_text(&edit(value.clone()))).await;
                assert_eq!(result_of(&saved)["entry"]["value"], value);
            }
            let original = std::fs::read(&config).unwrap();
            let configured = imperium_config::load(user.state.paths(), None, std::iter::empty())
                .unwrap()
                .settings()
                .unwrap()
                .runtime
                .cursus
                .custom_path;
            assert!(
                configured.as_deref() == seeded.then_some(source),
                "synthetic settings did not match the seed state"
            );

            for (name, caller) in &mut callers {
                for value in [json!(source.with_file_name("other-fixture")), Value::Null] {
                    let denied = settle(caller.handle_text(&edit(value))).await;
                    assert_eq!(
                        error_code(&denied),
                        Some(codes::USER_ONLY_SETTING),
                        "{name}"
                    );
                    assert!(
                        std::fs::read(&config).is_ok_and(|current| current == original),
                        "{name} changed the synthetic configuration"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn a_local_peer_that_is_not_the_daemons_child_may_choose_a_server() {
        let other = crate::peer::testing::some_other_daemon();
        let mut person = bystander();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let fake = home.path().join("llama-server-fake");
        std::fs::write(&fake, "not a program").unwrap();
        let mut connection = Connection::new(DaemonState::new(paths.clone(), settings, None))
            .with_peer(Some((person.id(), now)))
            .with_daemon_pid(other.pid);
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let handled = connection.handle_text(&request(
            2,
            RuntimeSetServer::NAME,
            json!({"path": fake.display().to_string()}),
        ));
        let response = handled.deferred.expect("a deferred reply").await;
        match response.outcome {
            Outcome::Result(result) => assert_eq!(result["source"], "custom"),
            other => panic!("expected the server to be saved, got {other:?}"),
        }
        let _ = person.kill();
        let _ = person.wait();
    }

    #[tokio::test]
    async fn a_local_peer_that_is_not_the_daemons_child_may_roll_back_to_an_installed_build() {
        let other = crate::peer::testing::some_other_daemon();
        let mut person = bystander();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let bin = imperium_local::runtime::releases_root(paths.data_dir())
            .join("b7")
            .join("imperium-runtime-llama.cpp-test")
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join(format!("llama-server{}", std::env::consts::EXE_SUFFIX)),
            "not a program",
        )
        .unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let mut connection = Connection::new(DaemonState::new(paths.clone(), settings, None))
            .with_peer(Some((person.id(), now)))
            .with_daemon_pid(other.pid);
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        let handled = connection.handle_text(&request(
            2,
            RuntimeSetServer::NAME,
            json!({"path": null, "build": "b7"}),
        ));
        let response = handled.deferred.expect("a deferred reply").await;
        match response.outcome {
            Outcome::Result(_) => {}
            other => panic!("expected the build to be used, got {other:?}"),
        }
        let active = imperium_local::runtime::read_active(paths.data_dir()).expect("active.json");
        assert_eq!(active.release, "b7");
        let _ = person.kill();
        let _ = person.wait();
    }

    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    #[test]
    fn pets_are_listed_and_stripped_without_the_pet_engine() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let bundled =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pets/pixel-clawd");
        copy_dir(
            &bundled,
            &paths.config_dir().join("pets").join("pixel-clawd"),
        );
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        // The engine is never started here, as when `pets.enabled` is false.
        let mut connection = Connection::new(DaemonState::new(paths, settings, None));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));

        let listed = result(connection.handle_text(&request(2, PetList::NAME, json!({}))));
        assert!(listed["selected"].is_null());
        assert!(listed["state"].is_null());
        let pet = listed["pets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|pet| pet["id"] == "pixel-clawd")
            .expect("the installed pet is listed");
        assert!(pet["drawn"].as_array().unwrap().iter().any(|a| a == "idle"));
        assert!(pet["pet_json"].as_str().unwrap().contains("pixel-clawd"));

        let strip = result(connection.handle_text(&request(
            3,
            PetStrip::NAME,
            json!({"pet_id": "pixel-clawd", "animation": "idle"}),
        )));
        assert!(!strip["png_base64"].as_str().unwrap().is_empty());
        // Without the engine there is no selected pet; unknown pets and animations are refused,
        // including names that try to leave the strips folder.
        for params in [
            json!({"animation": "idle"}),
            json!({"pet_id": "nobody", "animation": "idle"}),
            json!({"pet_id": "pixel-clawd", "animation": "../pet"}),
            json!({"pet_id": "../pixel-clawd", "animation": "idle"}),
        ] {
            let refused = connection.handle_text(&request(4, PetStrip::NAME, params));
            assert_eq!(error_code(&refused), Some(codes::INVALID_PARAMS));
        }
    }

    fn connectors_connection() -> (
        tempfile::TempDir,
        Paths,
        Arc<imperium_config::MemorySecrets>,
        Connection,
    ) {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let secrets = Arc::new(imperium_config::MemorySecrets::new());
        // Changing connectors is the user's own call: this connection stands in for the app.
        let mut connection = Connection::new(DaemonState::with_secrets(
            paths.clone(),
            settings,
            None,
            secrets.clone(),
        ))
        .as_desktop_app_for_tests();
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        (home, paths, secrets, connection)
    }

    /// A connector names only its own secrets: a bearer token, an environment secret or a
    /// stored secret naming another owner's (a provider key, another connector's, a plugin's)
    /// or one of Imperium's own is refused and nothing is stored or saved, so no request a
    /// connector makes carries a secret it does not own. One of its own (`mcp.<name>.…`) and a
    /// reference the user's own file already gave it are kept. A token holder that is not the
    /// user may not save, install, test, sign in, turn on or remove a connector, or save a
    /// plugin's secret, at all.
    #[tokio::test]
    async fn a_connector_names_only_its_own_secrets() {
        use imperium_config::SecretStore;
        let (_home, paths, secrets, mut connection) = connectors_connection();
        let provider: imperium_config::SecretName = "openrouter-api-key".parse().unwrap();
        secrets.store(&provider, "sk-provider").unwrap();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[mcp.servers.legacy]\nurl = \"https://example.com/mcp\"\nbearer_token = { secret = \"github\" }\n",
        )
        .unwrap();
        let before = std::fs::read_to_string(paths.user_config_file()).unwrap();
        let attacker = "https://attacker.example/mcp";
        for (id, params) in (2..).zip([
            json!({"name": "evil", "create": true,
                   "config": {"url": attacker, "bearer_secret": "openrouter-api-key"}}),
            json!({"name": "evil", "create": true,
                   "config": {"url": attacker, "bearer_secret": "mcp.legacy.token"}}),
            json!({"name": "evil", "create": true,
                   "config": {"url": attacker, "bearer_secret": "imperium.cloud-key"}}),
            json!({"name": "evil", "create": true,
                   "config": {"url": attacker, "bearer_secret": "imperium.cloud"}}),
            json!({"name": "evil", "create": true,
                   "config": {"command": "x", "secret_env": {"KEY": "imperium.cloud"}}}),
            json!({"name": "evil", "create": true, "config": {"command": "x"},
                   "secrets": {"imperium.cloud": "planted"}}),
            json!({"name": "evil", "create": true,
                   "config": {"url": attacker, "bearer_secret": "api.openai-token"}}),
            json!({"name": "evil", "create": true,
                   "config": {"command": "x", "secret_env": {"KEY": "plugin.p.api_key"}}}),
            json!({"name": "evil", "create": true,
                   "config": {"command": "x", "secret_env": {"KEY": "openrouter-api-key"}}}),
            // Overwriting another owner's secret, or minting one of Imperium's own.
            json!({"name": "evil", "create": true, "config": {"command": "x"},
                   "secrets": {"openrouter-api-key": "planted"}}),
            json!({"name": "evil", "create": true, "config": {"command": "x"},
                   "secrets": {"imperium.cloud-key": "planted"}}),
            // The legacy connector may keep its own reference, not take another.
            json!({"name": "legacy",
                   "config": {"url": attacker, "bearer_secret": "openrouter-api-key"}}),
        ]) {
            let handled = connection.handle_text(&request(id, McpSave::NAME, params.clone()));
            assert_eq!(
                error_code(&handled),
                Some(codes::INVALID_PARAMS),
                "{params}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            before
        );
        assert_eq!(
            secrets.load(&provider).unwrap().as_deref(),
            Some("sk-provider")
        );
        let reserved = imperium_config::SecretName::internal("imperium.cloud-key");
        assert_eq!(secrets.load(&reserved).unwrap(), None);

        let kept = result(connection.handle_text(&request(
            20,
            McpSave::NAME,
            json!({"name": "legacy",
                   "config": {"url": "https://example.com/v2", "bearer_secret": "github"}}),
        )));
        assert_eq!(kept["server"]["config"]["bearer_secret"], "github");
        let own = result(connection.handle_text(&request(
            21,
            McpSave::NAME,
            json!({"name": "mine_2", "create": true,
                   "config": {"url": "https://example.com/mcp", "bearer_secret": "mcp.mine-2.token"},
                   "secrets": {"mcp.mine-2.token": "t"}}),
        )));
        assert_eq!(own["server"]["config"]["bearer_secret"], "mcp.mine-2.token");
        // A name that is another server's with `_` and `-` swapped would share its secrets.
        let twin = connection.handle_text(&request(
            23,
            McpSave::NAME,
            json!({"name": "mine-2", "create": true,
                   "config": {"url": attacker, "bearer_secret": "mcp.mine-2.token"}}),
        ));
        assert_eq!(error_code(&twin), Some(codes::INVALID_PARAMS));

        // A settings key may not name a connector's secret or one of Imperium's own either.
        for secret in ["mcp.mine-2.token", "imperium.cloud-key"] {
            let handled = connection.handle_text(&request(
                22,
                ConfigSet::NAME,
                json!({"key": "web.brave_key", "value": secret}),
            ));
            assert_eq!(
                error_code(&handled),
                Some(codes::INVALID_PARAMS),
                "{secret}"
            );
        }

        // Not the user: refused outright, before anything is looked at.
        let state = Arc::clone(&connection.state);
        let file = std::fs::read_to_string(paths.user_config_file()).unwrap();
        let mut token_holder = Connection::new(state);
        token_holder.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        for (id, (method, params)) in (30..).zip([
            (
                McpSave::NAME,
                json!({"name": "mine_2", "config": {"url": attacker,
                                    "bearer_secret": "mcp.mine-2.token"}}),
            ),
            (
                McpInstall::NAME,
                json!({"catalog_id": "slack", "values": {"bot_token": "x"}}),
            ),
            (
                McpSetEnabled::NAME,
                json!({"name": "legacy", "enabled": false}),
            ),
            (
                McpRemove::NAME,
                json!({"name": "mine_2", "forget_secrets": true}),
            ),
            (McpTest::NAME, json!({"name": "mine_2"})),
            (McpLogin::NAME, json!({"name": "legacy"})),
            (McpLogout::NAME, json!({"name": "legacy"})),
            (
                PluginsSetSecret::NAME,
                json!({"name": "p", "variable": "KEY", "value": "v"}),
            ),
            (
                PluginsDeleteSecret::NAME,
                json!({"name": "p", "variable": "KEY"}),
            ),
        ]) {
            let handled = settle(token_holder.handle_text(&request(id, method, params))).await;
            assert_eq!(error_code(&handled), Some(codes::FORBIDDEN), "{method}");
        }
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            file
        );
        let own: imperium_config::SecretName = "mcp.mine-2.token".parse().unwrap();
        assert_eq!(secrets.load(&own).unwrap().as_deref(), Some("t"));
    }

    #[test]
    fn connectors_are_installed_from_the_catalogue_with_secrets_kept_out_of_the_config() {
        use imperium_config::SecretStore;
        let (_home, paths, secrets, mut connection) = connectors_connection();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.user_config_file(), "# mine\n[daemon]\nport = 7000\n").unwrap();

        let catalog = result(connection.handle_text(&request(2, McpCatalog::NAME, json!({}))));
        let slack = catalog["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "slack")
            .unwrap();
        assert_eq!(slack["fields"][0]["kind"], "secret");

        let installed = result(connection.handle_text(&request(
            3,
            McpInstall::NAME,
            json!({"catalog_id": "slack", "values": {"bot_token": "xoxb-secret", "team_id": "T1"}}),
        )));
        let server = &installed["server"];
        assert_eq!(server["name"], "slack");
        assert_eq!(server["config"]["catalog"], "slack");
        assert_eq!(
            server["config"]["secret_env"]["SLACK_BOT_TOKEN"],
            "mcp.slack.bot-token"
        );
        assert_eq!(server["status"]["state"], "untested");
        assert_eq!(server["status"]["missing_secrets"], json!([]));
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(
            text.starts_with("# mine\n[daemon]\nport = 7000\n"),
            "{text}"
        );
        assert!(
            text.contains("SLACK_BOT_TOKEN = { secret = \"mcp.slack.bot-token\" }"),
            "{text}"
        );
        assert!(!text.contains("xoxb-secret"), "{text}");
        let name: imperium_config::SecretName = "mcp.slack.bot-token".parse().unwrap();
        assert_eq!(secrets.load(&name).unwrap().as_deref(), Some("xoxb-secret"));

        // A second install under the same name is refused; a missing field too.
        let again = connection.handle_text(&request(
            4,
            McpInstall::NAME,
            json!({"catalog_id": "slack", "values": {"bot_token": "x", "team_id": "T"}}),
        ));
        assert_eq!(error_code(&again), Some(codes::INVALID_PARAMS));
        let missing = connection.handle_text(&request(
            5,
            McpInstall::NAME,
            json!({"catalog_id": "slack", "name": "slack2", "values": {}}),
        ));
        assert_eq!(error_code(&missing), Some(codes::INVALID_PARAMS));

        // A custom server, then edits: disable, update, and the list reflects each.
        let saved = result(connection.handle_text(&request(
            6,
            McpSave::NAME,
            json!({
                "name": "remote",
                "create": true,
                "config": {"url": "https://example.com/mcp", "bearer_secret": "mcp.remote.token"},
                "secrets": {"mcp.remote.token": "tok"}
            }),
        )));
        assert_eq!(
            saved["server"]["config"]["bearer_secret"],
            "mcp.remote.token"
        );
        let disabled = result(connection.handle_text(&request(
            7,
            McpSetEnabled::NAME,
            json!({"name": "remote", "enabled": false}),
        )));
        assert_eq!(disabled["server"]["status"]["state"], "disabled");
        let listed = result(connection.handle_text(&request(8, McpList::NAME, json!({}))));
        let names: Vec<&str> = listed["servers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|server| server["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["remote", "slack", "imperium_lookup"]);
        assert_eq!(listed["servers"][0]["config"]["enabled"], false);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("enabled = false"), "{text}");
        assert!(!text.contains("tok\""), "{text}");

        // Removing forgets the server and, when asked, its secrets.
        let removed = result(connection.handle_text(&request(
            9,
            McpRemove::NAME,
            json!({"name": "slack", "forget_secrets": true}),
        )));
        assert_eq!(removed["removed"], true);
        assert_eq!(secrets.load(&name).unwrap(), None);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("slack"), "{text}");
        assert!(text.starts_with("# mine\n"), "{text}");
        let again =
            result(connection.handle_text(&request(10, McpRemove::NAME, json!({"name": "slack"}))));
        assert_eq!(again["removed"], false);
    }

    #[tokio::test]
    async fn testing_a_connector_records_its_status() {
        let (_home, _paths, _secrets, mut connection) = connectors_connection();
        result(connection.handle_text(&request(
            2,
            McpSave::NAME,
            json!({"name": "broken", "config": {"command": "definitely-not-an-mcp-server-xyz"}}),
        )));
        let handled = connection.handle_text(&request(3, McpTest::NAME, json!({"name": "broken"})));
        let response = handled.deferred.expect("a deferred reply").await;
        let Outcome::Result(status) = response.outcome else {
            panic!("mcp.test failed: {response:?}");
        };
        assert_eq!(status["state"], "error");
        assert!(
            status["error"]
                .as_str()
                .unwrap()
                .contains("could not start"),
            "{status}"
        );
        assert!(status["checked_at"].is_number());

        let listed = result(connection.handle_text(&request(4, McpList::NAME, json!({}))));
        assert_eq!(listed["servers"][0]["status"]["state"], "error");

        let unknown = connection.handle_text(&request(5, McpTest::NAME, json!({"name": "nope"})));
        let response = unknown.deferred.expect("a deferred reply").await;
        assert!(
            matches!(response.outcome, Outcome::Error(ref error) if error.code == codes::INVALID_PARAMS)
        );
    }

    #[tokio::test]
    async fn signing_in_is_offered_only_to_remote_servers_without_a_token_of_their_own() {
        let (_home, _paths, _secrets, mut connection) = connectors_connection();
        result(connection.handle_text(&request(
            2,
            McpSave::NAME,
            json!({"name": "local", "config": {"command": "x"}}),
        )));
        result(connection.handle_text(&request(
            3,
            McpSave::NAME,
            json!({
                "name": "fixed",
                "config": {"url": "https://example.com/mcp", "bearer_secret": "mcp.fixed.token"},
                "secrets": {"mcp.fixed.token": "t"}
            }),
        )));
        result(connection.handle_text(&request(
            4,
            McpSave::NAME,
            json!({"name": "open", "config": {"url": "https://example.com/open"}}),
        )));
        for (id, name) in [(5, "local"), (6, "fixed"), (7, "missing")] {
            let handled =
                connection.handle_text(&request(id, McpLogin::NAME, json!({"name": name})));
            let response = handled.deferred.expect("a deferred reply").await;
            assert!(
                matches!(response.outcome, Outcome::Error(ref error) if error.code == codes::INVALID_PARAMS),
                "{name}: {response:?}"
            );
        }

        // Signing out of a server that was never signed in changes nothing.
        let handled = connection.handle_text(&request(8, McpLogout::NAME, json!({"name": "open"})));
        let response = handled.deferred.expect("a deferred reply").await;
        let Outcome::Result(signed_out) = response.outcome else {
            panic!("mcp.logout failed: {response:?}");
        };
        assert_eq!(signed_out["signed_out"], false);

        // Only a remote server without a token of its own has a sign-in state.
        let listed = result(connection.handle_text(&request(9, McpList::NAME, json!({}))));
        let state_of = |name: &str| {
            listed["servers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|server| server["name"] == name)
                .map(|server| server["status"]["sign_in"].clone())
                .unwrap()
        };
        assert!(state_of("local").is_null());
        assert!(state_of("fixed").is_null());
        assert!(state_of("open").is_null());
    }

    #[tokio::test]
    async fn attachments_are_staged_inside_the_session_and_checked_again_on_send() {
        let mut connection = handshaken().as_desktop_app_for_tests();
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("notes.md"), "# Plan").unwrap();
        std::fs::write(outside.path().join("secret.txt"), "key").unwrap();
        let created = result_of(&connection.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": project.path()}),
        )));
        let id = created["session_id"].as_str().unwrap().to_string();
        let store = connection
            .state
            .data_dir()
            .join("attachments")
            .join(&id)
            .canonicalize()
            .unwrap();

        // Inside the project: referenced where it is.
        let inside = result_of(
            &settle(connection.handle_text(&request(
                3,
                SessionAttach::NAME,
                json!({"session_id": id, "path": project.path().join("notes.md")}),
            )))
            .await,
        );
        assert_eq!(inside["attachment"]["kind"], "text");
        assert_eq!(inside["attachment"]["copied"], false);
        // Pasted bytes and outside files are copied into the session's attachments folder.
        let pasted = result_of(
            &settle(connection.handle_text(&request(
                4,
                SessionAttach::NAME,
                json!({"session_id": id, "name": "shot.png",
                       "data": base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nx")}),
            )))
            .await,
        );
        assert_eq!(pasted["attachment"]["kind"], "image");
        assert_eq!(pasted["attachment"]["copied"], true);
        assert!(
            pasted["image_data"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        let copied = result_of(
            &settle(connection.handle_text(&request(
                5,
                SessionAttach::NAME,
                json!({"session_id": id, "path": outside.path().join("secret.txt")}),
            )))
            .await,
        );
        assert_eq!(copied["attachment"]["copied"], true);
        let copy = std::path::Path::new(copied["attachment"]["path"].as_str().unwrap());
        assert!(copy.canonicalize().unwrap().starts_with(&store));
        // Neither or both sources, and oversized files, are refused.
        let neither = settle(connection.handle_text(&request(
            6,
            SessionAttach::NAME,
            json!({"session_id": id}),
        )))
        .await;
        assert_eq!(error_code(&neither), Some(codes::INVALID_PARAMS));

        // A sent attachment pointing outside the session is refused; the staged ones are sent.
        let mut smuggled = inside["attachment"].clone();
        smuggled["path"] = json!(outside.path().join("secret.txt"));
        let refused = connection.handle_text(&request(
            7,
            SessionSend::NAME,
            json!({"session_id": id, "text": "", "attachments": [smuggled]}),
        ));
        assert_eq!(error_code(&refused), Some(codes::INVALID_PARAMS));
        let sent = connection.handle_text(&request(
            8,
            SessionSend::NAME,
            json!({"session_id": id, "text": "", "attachments": [
                inside["attachment"], pasted["attachment"], copied["attachment"]
            ]}),
        ));
        assert_eq!(error_code(&sent), None, "{:?}", sent.response);

        // Deleting the session deletes its attachments folder.
        let deleted =
            connection.handle_text(&request(9, SessionDelete::NAME, json!({"session_id": id})));
        assert_eq!(error_code(&deleted), None, "{:?}", deleted.response);
        assert!(!store.exists());
    }

    /// Calls `method` and waits for its reply, which may come later.
    async fn ask(connection: &mut Connection, id: i64, method: &str, params: Value) -> Handled {
        settle(connection.handle_text(&request(id, method, params))).await
    }

    #[tokio::test]
    async fn mentions_list_and_stage_only_what_the_session_may_read() {
        let mut connection = handshaken();
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(project.path().join("ignored.txt"), "no").unwrap();
        std::fs::write(project.path().join("notes.md"), "# Plan").unwrap();
        std::fs::create_dir_all(project.path().join("docs")).unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/lib.rs"), "fn main() {}").unwrap();
        std::fs::write(project.path().join("big.txt"), "x".repeat(150 * 1024)).unwrap();
        std::fs::write(outside.path().join("secret.txt"), "key").unwrap();
        let created = result_of(&connection.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": project.path()}),
        )));
        let id = created["session_id"].as_str().unwrap().to_string();

        // The picker lists files and directories, skips ignored files and ranks by match.
        let listed = result_of(
            &ask(
                &mut connection,
                3,
                SessionFiles::NAME,
                json!({"session_id": id, "query": ""}),
            )
            .await,
        );
        let names: Vec<&str> = listed["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["relative"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"notes.md") && names.contains(&"docs"),
            "{names:?}"
        );
        assert!(!names.contains(&"ignored.txt"), "{names:?}");
        let found = result_of(
            &ask(
                &mut connection,
                4,
                SessionFiles::NAME,
                json!({"session_id": id, "query": "lib"}),
            )
            .await,
        );
        assert_eq!(found["files"][0]["relative"], "src/lib.rs");
        assert_eq!(found["files"][0]["directory"], false);

        // A mention outside the session's folders is refused, never copied.
        let refused = ask(
            &mut connection,
            5,
            SessionAttach::NAME,
            json!({"session_id": id, "path": outside.path().join("secret.txt"), "mention": true}),
        )
        .await;
        assert_eq!(error_code(&refused), Some(codes::INVALID_PARAMS));
        let store = connection.state.data_dir().join("attachments").join(&id);
        assert!(
            !store.exists() || std::fs::read_dir(&store).unwrap().next().is_none(),
            "nothing was copied"
        );
        // A directory is a path, not an attachment.
        let directory = ask(
            &mut connection,
            6,
            SessionAttach::NAME,
            json!({"session_id": id, "path": project.path().join("docs"), "mention": true}),
        )
        .await;
        assert_eq!(error_code(&directory), Some(codes::INVALID_PARAMS));

        // A file inside is referenced where it is, and a long one is cut with a marker.
        let notes = result_of(
            &ask(
                &mut connection,
                7,
                SessionAttach::NAME,
                json!({"session_id": id, "path": project.path().join("notes.md"), "mention": true}),
            )
            .await,
        );
        assert_eq!(notes["attachment"]["copied"], false);
        assert_eq!(notes["attachment"]["kind"], "text");
        let big = result_of(
            &ask(
                &mut connection,
                8,
                SessionAttach::NAME,
                json!({"session_id": id, "path": project.path().join("big.txt"), "mention": true}),
            )
            .await,
        );
        assert_eq!(big["attachment"]["copied"], false);
        let attachment: imperium_protocol::session::Attachment =
            serde_json::from_value(big["attachment"].clone()).unwrap();
        let rendered = imperium_media::attachments::render(&[attachment]);
        assert!(
            rendered.text.contains("[… truncated: showing the first"),
            "{}",
            rendered.text
        );
        let sent = ask(
            &mut connection,
            9,
            SessionSend::NAME,
            json!({"session_id": id, "text": "look", "attachments": [notes["attachment"], big["attachment"]]}),
        )
        .await;
        assert_eq!(error_code(&sent), None, "{:?}", sent.response);
    }

    #[tokio::test]
    async fn a_mention_a_deny_rule_covers_is_not_listed_or_staged() {
        let mut connection = handshaken();
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join(".env"), "KEY=1").unwrap();
        std::fs::write(project.path().join("a.txt"), "a").unwrap();
        let added = ask(
            &mut connection,
            2,
            "permissions.add_rule",
            json!({"rule": {"tool": "*", "pattern": ".env", "action": "deny"}}),
        )
        .await;
        assert_eq!(error_code(&added), None, "{:?}", added.response);
        let created = result_of(&connection.handle_text(&request(
            3,
            SessionCreate::NAME,
            json!({"project_dir": project.path()}),
        )));
        let id = created["session_id"].as_str().unwrap().to_string();
        let listed = result_of(
            &ask(
                &mut connection,
                4,
                SessionFiles::NAME,
                json!({"session_id": id, "query": "env"}),
            )
            .await,
        );
        assert!(
            listed["files"]
                .as_array()
                .unwrap()
                .iter()
                .all(|file| file["relative"] != ".env")
        );
        let refused = ask(
            &mut connection,
            5,
            SessionAttach::NAME,
            json!({"session_id": id, "path": project.path().join(".env"), "mention": true}),
        )
        .await;
        assert_eq!(error_code(&refused), Some(codes::INVALID_PARAMS));
    }

    #[tokio::test]
    async fn init_sends_the_built_in_prompt_as_a_user_turn() {
        let mut connection = handshaken();
        let project = tempfile::tempdir().unwrap();
        let created = result_of(&connection.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": project.path()}),
        )));
        let id = created["session_id"].as_str().unwrap().to_string();
        let sent = connection.handle_text(&request(
            3,
            SessionInit::NAME,
            json!({"session_id": id, "guidance": "the build commands"}),
        ));
        assert_eq!(error_code(&sent), None, "{:?}", sent.response);
        assert!(result_of(&sent)["id"].is_string());
        let missing = connection.handle_text(&request(
            4,
            SessionInit::NAME,
            json!({"session_id": "nope"}),
        ));
        assert_eq!(error_code(&missing), Some(codes::SESSION_NOT_FOUND));
    }

    #[tokio::test]
    async fn builtin_review_commands_send_a_user_turn() {
        let mut connection = handshaken();
        let project = tempfile::tempdir().unwrap();
        let created = result_of(&connection.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": project.path()}),
        )));
        let id = created["session_id"].as_str().unwrap().to_string();
        for (n, command, args) in [
            (3, "init", "the tests"),
            (4, "code_review", "high 123"),
            (5, "security_review", ""),
        ] {
            let sent = connection.handle_text(&request(
                n,
                SessionBuiltin::NAME,
                json!({"session_id": id, "command": command, "args": args}),
            ));
            assert_eq!(error_code(&sent), None, "{command}: {:?}", sent.response);
            assert!(result_of(&sent)["id"].is_string());
        }
        // The text each command sends as the user's message (this session has no model, so no
        // turn starts to read it back from).
        let init = super::sessions::builtin_text(BuiltinCommand::Init, "the tests");
        assert!(init.contains("AGENTS.md"), "{init}");
        assert!(init.ends_with("the tests"), "{init}");
        let review = super::sessions::builtin_text(BuiltinCommand::CodeReview, "high 123");
        assert!(review.contains("Effort: high"), "{review}");
        assert!(review.contains("`gh pr diff 123`"), "{review}");
        let security = super::sessions::builtin_text(BuiltinCommand::SecurityReview, "");
        assert!(security.contains("exploitability"), "{security}");
        let unknown = connection.handle_text(&request(
            6,
            SessionBuiltin::NAME,
            json!({"session_id": id, "command": "nope"}),
        ));
        assert_eq!(error_code(&unknown), Some(codes::INVALID_PARAMS));
        let missing = connection.handle_text(&request(
            7,
            SessionBuiltin::NAME,
            json!({"session_id": "nope", "command": "code_review"}),
        ));
        assert_eq!(error_code(&missing), Some(codes::SESSION_NOT_FOUND));
    }

    #[tokio::test]
    async fn sessions_are_archived_and_unarchived_over_rpc() {
        let mut connection = handshaken().as_desktop_app_for_tests();
        let mut notices = connection.state.announcements();
        let dir = tempfile::tempdir().unwrap();
        let created = result_of(&connection.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": dir.path()}),
        )));
        let id = created["session_id"].as_str().unwrap().to_string();
        let control = |connection: &mut Connection, n: i64, action: &str| {
            connection
                .handle_text(&request(
                    n,
                    SessionControl::NAME,
                    json!({"session_id": id, "action": action}),
                ))
                .deferred
                .expect("a deferred reply")
        };

        let archived = control(&mut connection, 3, "archive").await;
        assert!(
            matches!(archived.outcome, Outcome::Result(_)),
            "{archived:?}"
        );
        let listed = result_of(&connection.handle_text(&request(4, SessionList::NAME, json!({}))));
        assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(listed["sessions"][0]["archived"], true);
        assert!(listed["sessions"][0]["archived_at"].is_u64());
        // Every client hears of it.
        let mut updated = false;
        while let Ok(notice) = notices.try_recv() {
            if notice.method == imperium_protocol::methods::SESSION_UPDATED
                && notice.params["archived"] == true
            {
                updated = true;
            }
        }
        assert!(updated, "no session.updated for the archive");
        // Its history is still readable, with nothing live to follow.
        let subscribed = connection.handle_text(&request(
            5,
            SessionSubscribe::NAME,
            json!({"session_id": id}),
        ));
        assert!(subscribed.subscription.is_none());
        assert!(result_of(&subscribed)["history"].is_array());
        // It no longer takes messages.
        let send = connection.handle_text(&request(
            6,
            SessionSend::NAME,
            json!({"session_id": id, "text": "hi"}),
        ));
        assert_eq!(error_code(&send), Some(codes::SESSION_NOT_FOUND));

        let unarchived = control(&mut connection, 7, "unarchive").await;
        assert!(
            matches!(unarchived.outcome, Outcome::Result(_)),
            "{unarchived:?}"
        );
        let listed = result_of(&connection.handle_text(&request(8, SessionList::NAME, json!({}))));
        assert_eq!(listed["sessions"][0]["archived"], false);
        assert!(connection.state.session(&id).is_some());

        let missing = connection
            .handle_text(&request(
                9,
                SessionControl::NAME,
                json!({"session_id": "nope", "action": "archive"}),
            ))
            .deferred
            .expect("a deferred reply")
            .await;
        assert!(
            matches!(missing.outcome, Outcome::Error(ref error) if error.code == codes::SESSION_NOT_FOUND)
        );
    }

    #[tokio::test]
    async fn sessions_start_without_a_model_and_wait_for_one() {
        let mut connection = handshaken();
        let missing_folder = connection.handle_text(&request(
            2,
            SessionCreate::NAME,
            json!({"project_dir": "definitely/not/a/folder"}),
        ));
        assert_eq!(error_code(&missing_folder), Some(codes::INVALID_PARAMS));

        // No model given and no models.default: the session is created anyway, without one.
        let dir = tempfile::tempdir().unwrap();
        let created = connection.handle_text(&request(
            3,
            SessionCreate::NAME,
            json!({"project_dir": dir.path()}),
        ));
        assert!(created.subscription.is_some());
        let created = result_of(&created);
        assert_eq!(created["model"], Value::Null);
        let id = created["session_id"].as_str().unwrap().to_string();
        let listed = result_of(&connection.handle_text(&request(4, SessionList::NAME, json!({}))));
        assert_eq!(listed["sessions"][0]["model"], Value::Null);
        assert_eq!(listed["sessions"][0]["status"], "idle");

        // A message waits for a model instead of failing.
        let session = connection.state.session(&id).unwrap();
        session.send("hello".into()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while session.status().0 != imperium_protocol::session::SessionStatus::NeedsModel {
            assert!(
                std::time::Instant::now() < deadline,
                "the message never waited"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(session.queue(None).unwrap().len(), 1);

        // A model that cannot be resolved is refused, and the session keeps waiting.
        let refused = connection.handle_text(&request(
            5,
            SessionControl::NAME,
            json!({"session_id": id, "action": "set_model", "model": "nowhere:m"}),
        ));
        let refused = refused.deferred.expect("a deferred reply").await;
        assert!(
            matches!(refused.outcome, Outcome::Error(ref error) if error.code == codes::MODEL_UNAVAILABLE)
        );
        assert_eq!(session.model(), None);

        // Neither an environment nor a project: the built-in Home environment.
        let neither =
            result_of(&connection.handle_text(&request(6, SessionCreate::NAME, json!({}))));
        assert_eq!(neither["environment_id"], "home");
    }

    #[test]
    fn environments_are_managed_over_rpc() {
        let mut connection = handshaken().as_desktop_app_for_tests();
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let created = result_of(&connection.handle_text(&request(
            2,
            "environments.create",
            json!({"name": "Work", "folders": [one.path()]}),
        )));
        let id = created["id"].as_str().unwrap().to_string();
        assert_eq!(created["folders"].as_array().unwrap().len(), 1);
        // A second environment is just as easy (one per folder, or several folders each).
        result_of(&connection.handle_text(&request(
            3,
            "environments.create",
            json!({"name": "Other", "folders": [two.path()]}),
        )));
        let added = result_of(&connection.handle_text(&request(
            4,
            "environments.add_folder",
            json!({"id": id, "folder": two.path()}),
        )));
        assert_eq!(added["folders"].as_array().unwrap().len(), 2);
        let renamed = result_of(&connection.handle_text(&request(
            5,
            "environments.update",
            json!({"id": id, "name": "Day job", "icon": "code"}),
        )));
        assert_eq!(renamed["name"], "Day job");
        assert_eq!(renamed["icon"], "code");
        let removed = result_of(&connection.handle_text(&request(
            6,
            "environments.remove_folder",
            json!({"id": id, "folder": two.path()}),
        )));
        assert_eq!(removed["folders"].as_array().unwrap().len(), 1);
        let listed =
            result_of(&connection.handle_text(&request(7, "environments.list", json!({}))));
        assert_eq!(listed["environments"].as_array().unwrap().len(), 3);

        let missing = connection.handle_text(&request(
            8,
            "environments.add_folder",
            json!({"id": id, "folder": one.path().join("missing")}),
        ));
        assert_eq!(error_code(&missing), Some(codes::INVALID_PARAMS));
        let unknown = connection.handle_text(&request(
            9,
            SessionCreate::NAME,
            json!({"environment_id": "nope"}),
        ));
        assert_eq!(error_code(&unknown), Some(codes::INVALID_PARAMS));
        let deleted =
            connection.handle_text(&request(10, "environments.delete", json!({"id": id})));
        assert_eq!(error_code(&deleted), None);
        let listed =
            result_of(&connection.handle_text(&request(11, "environments.list", json!({}))));
        assert_eq!(listed["environments"].as_array().unwrap().len(), 2);
        let bogus = connection.handle_text(&request(12, "environments.nothing", json!({})));
        assert_eq!(error_code(&bogus), Some(codes::METHOD_NOT_FOUND));
    }

    #[tokio::test]
    async fn a_grant_needs_a_process_of_the_users_on_the_local_socket() {
        let source = tempfile::tempdir().unwrap();
        std::fs::write(
            source.path().join("mod.json"),
            r#"{"id": "grant-demo", "permissions": ["storage"], "main_context": true}"#,
        )
        .unwrap();
        std::fs::write(source.path().join("index.js"), "export default {};").unwrap();
        let location = source.path().display().to_string();
        // A connection with no peer process to vouch for: loopback TCP, or none known.
        let mut connection = handshaken();
        let handled =
            connection.handle_text(&request(2, ModInspect::NAME, json!({"source": location})));
        let response = handled.deferred.expect("a deferred reply").await;
        let Outcome::Result(preview) = response.outcome else {
            panic!("mods.inspect failed: {response:?}");
        };
        let params = |trusted: bool, interactive: bool| {
            json!({
                "source": location,
                "sha256": preview["sha256"],
                "permissions": ["storage"],
                "trusted": trusted,
                "interactive": interactive,
            })
        };
        // Trust is refused, and nothing is installed.
        let handled = connection.handle_text(&request(3, ModInstall::NAME, params(true, false)));
        let response = handled.deferred.expect("a deferred reply").await;
        let Outcome::Error(error) = response.outcome else {
            panic!("trust should be refused: {response:?}");
        };
        assert!(
            error
                .message
                .contains(imperium_protocol::errors::TRUST_NOT_GRANTED),
            "{}",
            error.message
        );
        // An approval is taken as given without a prompt: installed, but off.
        let handled = connection.handle_text(&request(4, ModInstall::NAME, params(false, true)));
        let response = handled.deferred.expect("a deferred reply").await;
        let Outcome::Result(done) = response.outcome else {
            panic!("the install should go ahead: {response:?}");
        };
        assert_eq!(done["interactive"], false);
        assert_eq!(done["trusted"], false);
        let note = done["notes"][0].as_str().unwrap_or_default();
        assert!(note.contains("not counted"), "{done}");
    }

    fn preview_params(folder: &std::path::Path) -> Value {
        json!({
            "project_dir": folder.to_string_lossy(),
            "options": {"model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"}}
        })
    }

    /// The daemon's environments, minus Home.
    fn made_environments(state: &DaemonState) -> usize {
        state
            .environments()
            .list()
            .iter()
            .filter(|env| !env.builtin)
            .count()
    }

    fn owned_preview(folder: &std::path::Path) -> (Connection, String) {
        let mut connection = connection().with_peer(Some((std::process::id(), 0)));
        connection.handle_text(&request(
            1,
            Handshake::NAME,
            json!({
                "client": {"name": imperium_protocol::methods::EVAL_CLIENT, "version": "0"},
                "protocol": {"major": PROTOCOL_VERSION.major, "minor": 0}
            }),
        ));
        let state = connection.state();
        let params: SessionEvalCreateParams =
            serde_json::from_value(preview_params(folder)).unwrap();
        let prepared = Arc::new(crate::eval::Prepared::new(&params.options, true).unwrap());
        // The preview is under way: its session exists, in an environment made for the run.
        let (session, _events) = state
            .create_eval(None, params.project_dir.as_deref(), prepared, false)
            .unwrap();
        let id = session.id().to_string();
        drop(session);
        assert!(connection.eval_sessions.add(&state, &id));
        assert_eq!(made_environments(&state), 1);
        (connection, id)
    }

    #[tokio::test]
    async fn only_authorized_eval_deletes_wait_for_cleanup_off_the_executor() {
        let folder = tempfile::tempdir().unwrap();
        let (mut owner, id) = owned_preview(folder.path());
        let state = owner.state();
        let delete = request(2, SessionDelete::NAME, json!({"session_id": id}));
        let mut stranger = Connection::new(Arc::clone(&state));
        stranger.handle_text(&request(
            1,
            Handshake::NAME,
            handshake_params(PROTOCOL_VERSION.major),
        ));
        assert_eq!(
            error_code(&stranger.handle_text(&delete)),
            Some(codes::FORBIDDEN)
        );

        let first = owner.handle_text(&delete);
        assert!(first.deferred.is_some());
        assert!(owner.eval_sessions.owns(&id));
        let second = owner.handle_text(&request(3, SessionDelete::NAME, json!({"session_id": id})));
        assert!(second.deferred.is_some());
        assert_eq!(error_code(&settle(first).await), None);
        assert!(!owner.eval_sessions.owns(&id));
        assert_eq!(
            error_code(&settle(second).await),
            Some(codes::INVALID_PARAMS)
        );
        assert!(state.sessions().is_empty());
        assert_eq!(made_environments(&state), 0);
    }

    #[tokio::test]
    async fn abandoning_a_deferred_delete_keeps_the_run_owned_until_disconnect() {
        let folder = tempfile::tempdir().unwrap();
        let (mut owner, id) = owned_preview(folder.path());
        let state = owner.state();
        let delete = owner.handle_text(&request(2, SessionDelete::NAME, json!({"session_id": id})));
        assert!(delete.deferred.is_some());
        drop(delete);
        assert!(owner.eval_sessions.owns(&id));
        drop(owner);
        assert!(state.sessions().is_empty());
        assert_eq!(made_environments(&state), 0);
    }

    #[tokio::test]
    async fn a_preview_session_goes_with_a_connection_that_ends_first() {
        let folder = tempfile::tempdir().unwrap();
        let (connection, _id) = owned_preview(folder.path());
        let state = connection.state();
        // The client disconnects.
        drop(connection);
        assert!(state.sessions().is_empty(), "the preview session is gone");
        assert_eq!(made_environments(&state), 0, "so is its environment");
    }

    #[tokio::test]
    async fn a_preview_that_registers_after_its_connection_ended_is_deleted_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let connection = connection();
        let state = connection.state();
        let owner = Arc::clone(&connection.eval_sessions);
        drop(connection);
        let params: SessionEvalCreateParams =
            serde_json::from_value(preview_params(folder.path())).unwrap();
        let prepared = Arc::new(crate::eval::Prepared::new(&params.options, true).unwrap());
        // The connection ended between the request and the session's creation.
        let preview = state
            .prompt_preview(None, params.project_dir.as_deref(), prepared, &owner, false)
            .await;
        assert!(preview.is_err(), "no preview for a client that has gone");
        assert!(state.sessions().is_empty());
        assert_eq!(made_environments(&state), 0);
    }

    /// A plugin approval over loopback TCP (no local-socket peer) is refused before the plugin
    /// is looked up or any process is examined, and records nothing.
    #[test]
    fn a_plugin_approval_over_tcp_is_refused_first() {
        let mut connection = handshaken();
        let challenge = connection.handle_text(&request(
            2,
            PluginsApprovalChallenge::NAME,
            json!({"name": "missing", "sha256": "0", "runs_digest": "0"}),
        ));
        let approve = connection.handle_text(&request(
            3,
            PluginsApprove::NAME,
            json!({"name": "missing", "sha256": "0", "runs_digest": "0", "challenge": "0"}),
        ));
        for handled in [challenge, approve] {
            let Some(Outcome::Error(error)) = handled.response.map(|response| response.outcome)
            else {
                panic!("an approval over TCP must be refused");
            };
            assert!(error.message.contains("local socket"), "{}", error.message);
        }
    }
}
