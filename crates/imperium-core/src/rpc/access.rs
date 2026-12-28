use super::pull_requests::forbidden;
use super::*;
use imperium_protocol::methods::{RemoteDisable, RemoteEnable, RemoteParams, RemoteStatus};

/// The settings that are ways into this machine (the phone listener and the address a pairing QR
/// code sends a phone to, the OpenAI-compatible API): only the user changes them through `config.set` ([`Connection::user_only`]), and nobody on a
/// server.
pub(super) const ACCESS_SETTINGS: &[&str] = &["phone", "api"];

/// The settings that widen what agents may do without asking: permission modes and the auto
/// classifier, the isolation tier, the projects whose `.mcp.json` servers start, plugin folders
/// and the plugins switched off, every web setting (the search provider and its engines, domains
/// fetched without asking), and the GitHub auto-fix and
/// auto-merge switches and the Ratio harness keys. A token holder that is not the user (an
/// agent's command, a mod's page) changing one would widen its own work, so `config.set` of one
/// passes [`Connection::user_only_widening`]. The worktree keys are the user's through
/// imperium-policy's user-only class instead (`-32013`).
///
/// Every key of both lists is user-only in imperium-policy, which the desktop app mirrors as
/// `AGENT_SETTABLE` (the agents' keys; every other key is the user's).
pub(super) const WIDENING_SETTINGS: &[&str] = &[
    "permissions",
    "isolation",
    "mcp.trusted_projects",
    // How many workflow runs spend and occupy the hardware at once.
    "workflow.max_concurrent_runs",
    // Whether runs spend again after a restart.
    "workflow.resume_on_start",
    "extensions.plugin_dirs",
    "extensions.disabled_plugins",
    // Where searches and fetches go and what they may reach without asking.
    "web",
    "github.autofix.push",
    "github.autofix.comment",
    "github.automerge.allowed",
    "github.session_gh",
    // Ratio harnesses: whether they run, which one runs and what
    // it is configured with are the user's own choices.
    "ratio",
    "harness.select",
    "harness.offered",
    "profile.select",
    "profile.offered",
    "profile.remote",
    "harness.settings",
    // Resource caps: a raised cap, `limits.mode` and the watchdog's switch are the user's own
    // call, never an agent's (its command carries the spawn mark, so it is not the user).
    "limits",
    // The memory every `auto` cap is a share of: a larger value raises them all.
    "hardware.ram_mb",
    // The binding of a takeover of a subagent task that keeps being rejected: whether it
    // happens and which profile takes over is the user's own choice.
    "escalation",
];

/// The permission changes that are off until the user turns them on (the read-only command set,
/// redirect targets, `accept_edits` commands, a classifier without refusals, the classifier's
/// version and whether it judges every command): `user_only` settings,
/// so `config.set` of one from anyone but the user's own process (the MCP bridge, a harness client, an agent's command) is
/// refused with `USER_ONLY_SETTING` (`-32013`), before the older widening gate looks at it.
pub(super) const OPT_IN_SETTINGS: &[&str] = &[
    "permissions.read_only_commands",
    "permissions.check_redirect_targets",
    "permissions.accept_edits_commands",
    "permissions.disable_bypass_mode",
    "permissions.disable_auto_mode",
    "permissions.auto.flagged_model",
    "permissions.auto.classifier",
    "permissions.auto.classify_all_shell",
];

/// Whether `key` is one of [`OPT_IN_SETTINGS`].
pub(super) fn opt_in_setting(key: &str) -> bool {
    OPT_IN_SETTINGS.contains(&key)
}

/// Whether `key` is one of `groups` or inside one. Setting keys are matched exactly by the
/// registry, so a prefix test covers every spelling the daemon would write.
fn in_groups(groups: &[&str], key: &str) -> bool {
    groups.iter().any(|group| {
        key == *group
            || key
                .strip_prefix(group)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Whether `key` is one of [`ACCESS_SETTINGS`].
pub(super) fn user_only_setting(key: &str) -> bool {
    in_groups(ACCESS_SETTINGS, key)
}

/// Whether `key` is one of [`WIDENING_SETTINGS`].
pub(super) fn widening_setting(key: &str) -> bool {
    in_groups(WIDENING_SETTINGS, key)
}

/// For tests in other crates that drive the daemon over loopback TCP standing in for the user's
/// own command (the CLI's): every caller passes [`Connection::user_only`]. There is no such
/// switch in a release build. A test program that runs its tests in one process switches one
/// daemon instead ([`DaemonState::treat_every_caller_as_the_user_for_tests`]).
#[cfg(any(test, feature = "testing"))]
static EVERY_CALLER_IS_THE_USER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Turns [`EVERY_CALLER_IS_THE_USER`] on or off, for the whole process.
#[cfg(any(test, feature = "testing"))]
pub fn treat_every_caller_as_the_user_for_tests(on: bool) {
    EVERY_CALLER_IS_THE_USER.store(on, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(any(test, feature = "testing"))]
impl DaemonState {
    /// [`treat_every_caller_as_the_user_for_tests`] for the callers of this daemon alone, so
    /// that tests sharing a process (plain `cargo test`) do not switch each other's daemons.
    pub fn treat_every_caller_as_the_user_for_tests(&self, on: bool) {
        self.every_caller_is_the_user
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The answer to every `pool.*` call in a build without the machine pool; `None` for any other
/// method.
#[cfg(any(test, not(feature = "pool")))]
fn not_in_this_build(method: &str) -> Option<ErrorObject> {
    method.starts_with("pool.").then(|| not_built(method))
}

/// The answer to a method this build does not serve.
pub(crate) fn not_built(method: &str) -> ErrorObject {
    let message = format!("{method} is not available in this build");
    ErrorObject::new(codes::METHOD_NOT_FOUND, message)
}

/// Methods only a process of the user's own on the local socket may call, on a server nobody
/// ([`Connection::user_only`]). The gate is applied by name before dispatch, so a method is
/// gated from the day it is served; its handler may narrow it further, never widen it.
pub(super) const USER_ONLY_METHODS: &[&str] = &[
    "config.import",
    "config.accept",
    "config.decline",
    "session.import",
    "signing.pin",
    "signing.pins",
    "team.join",
    "team.pull",
    "team.leave",
    "team.status",
    "team.ignore",
    "team.bind",
    "team.push",
    "system.handoff",
    "handover.decide",
    "remote.enable",
    "remote.disable",
    "remote.status",
    "session.declassify_challenge",
    "session.declassify",
    "projects.trust",
    "projects.untrust",
    "permissions.trust",
    "lang.open",
    "lang.change",
    "lang.did_save",
    "lang.close",
    "lang.resume",
    "lang.keep_paused",
    "lang.approve_program",
    "lang.set_build_code",
    "lang.consent",
    "lang.completion",
    "lang.hover",
    "lang.actions",
    "lang.format",
    "lang.run_action",
    "lang.semantic_tokens",
    "memory.history",
    "memory.show",
    "memory.restore",
    "memory.history_purge",
    "memory.forget",
    "memory.consolidate",
    "memory.overlay_list",
    "memory.overlay_apply",
    "memory.overlay_drop",
    "pool.dispatch_decide",
    "pool.audit",
    "pool.relay.set",
    "pool.relay.status",
    "runtime.vllm_setup",
    "runtime.vllm_remove",
    "packs.check",
    "packs.accept",
    "packs.reject",
    "lookup.install",
    "lookup.remove",
    "media.setup",
    "voice.consent_grant",
    "voice.consent_revoke",
    "harnesses.evaluate",
    "harnesses.evaluate_cancel",
    "harnesses.suite_import",
    "harnesses.promote_challenge",
    "harnesses.promote",
    "harnesses.revert",
    "harnesses.range_grant",
    "harnesses.range_revoke",
    "browser.sites_revoke",
    "browser.clear_data",
];

/// Methods that approve or widen, which a server's token holders may call too
/// ([`Connection::user_only_widening`], never a paired phone).
pub(super) const WIDENING_METHODS: &[&str] = &[
    "permissions.scoped_set",
    "permissions.approve_block",
    "session.plan_review_respond",
    "schedules.approve",
    "schedules.kill_switch",
    "scope.read",
    "environments.delete_preview",
    "runtime.whisper_install",
    "runtime.whisper_update",
];

/// Methods a full-scope token may also call over the remote TLS listener or on a server
/// ([`Connection::bundle_gate`]): the redacted export and moving a conversation between the
/// user's own computers.
pub(super) const REMOTE_USER_METHODS: &[&str] = &[
    "config.export",
    "handover.preview",
    "handover.start",
    "handover.status",
    "handover.bring_back",
    "handover.close",
    "handover.branch_here",
    "handover.hello",
    "handover.put",
    "handover.activate",
    "handover.state",
    "handover.cancel",
    "handover.freeze",
    "handover.read",
    "handover.release",
    "handover.unreturned",
];

/// On a server, pairing, listing and unpairing phones are the operator's, from its own shell.
const OPERATOR_PHONE_METHODS: &[&str] = &["phone.pair", "phone.devices", "phone.revoke"];

/// What a refused caller is told to do instead.
const USE_YOUR_OWN: &str = "run the `imperium` command from your own terminal, or use the \
     desktop app";

impl Connection {
    /// The gate a method has by its name ([`USER_ONLY_METHODS`], [`WIDENING_METHODS`],
    /// [`REMOTE_USER_METHODS`]), applied before its params are read. Other methods pass.
    pub(super) fn method_gate(&self, method: &str) -> Result<(), ErrorObject> {
        let what = format!("call {method}");
        // Nobody is "the user" on a server: its operator settles hand-overs from its own shell.
        if (method == "handover.decide" || OPERATOR_PHONE_METHODS.contains(&method))
            && self.on_server()
        {
            self.operator_gate()
        } else if USER_ONLY_METHODS.contains(&method) {
            self.user_only(&what)
        } else if WIDENING_METHODS.contains(&method) {
            self.user_only_widening(false, &what)
        } else if REMOTE_USER_METHODS.contains(&method) {
            self.bundle_gate(&what)
        } else {
            Ok(())
        }
    }

    /// `handover.decide` on a server: the operator's local or SSH shell, never a remote token, a
    /// phone, a forwarded socket or a process an agent ran.
    fn operator_gate(&self) -> Result<(), ErrorObject> {
        let operator = self.allowed.is_none()
            && !self.remote_tls
            && self
                .peer
                .is_some_and(|(pid, at)| crate::peer::may_operate(pid, at));
        if operator {
            Ok(())
        } else {
            Err(forbidden(
                "only this server's operator, in the server's own shell, may do this",
            ))
        }
    }

    /// The user's own call, or on a server its operator's.
    fn owner_or_operator(&self, what: &str) -> Result<(), ErrorObject> {
        if self.on_server() {
            self.operator_gate()
        } else {
            self.user_only(what)
        }
    }

    /// The `access` methods: `None` for a method of another group.
    ///
    /// Every one but `api.get` hands out or changes a way into this machine (a pairing code, a
    /// paired device, the OpenAI-compatible API and its token), so each is the user's own call:
    /// it is answered only to a process of the user's own on the local socket
    /// ([`Self::user_only`]). `api.get` says whether the API is on and where; it holds no token.
    pub(super) fn dispatch_access(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            PhonePair::NAME => {
                // `noise` is the CLI's own addition to the parameters: it asks for what a
                // version 2 pairing link needs. Only that caller is told the secret.
                let noise = c
                    .params
                    .as_mut()
                    .and_then(Value::as_object_mut)
                    .and_then(|params| params.remove("noise"))
                    == Some(Value::Bool(true));
                call::<PhonePair>(c.params.take(), |params: PhonePairParams| {
                    self.owner_or_operator("pair a phone")?;
                    if self.on_server() && self.state.settings().phone.bind.is_none() {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "the phone listener is off: set phone.bind in the server's \
                             configuration file",
                        ));
                    }
                    let scopes = crate::phone::pairing_scopes(params.scopes.as_deref())
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                    if !noise && !crate::phone::code_may_grant(&scopes) {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "these scopes are paired by the QR link only: `imperium phone pair \
                             --qr`",
                        ));
                    }
                    if params.new_certificate == Some(true) {
                        self.state
                            .regenerate_phone_certificate()
                            .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
                    }
                    Ok(PhonePairResult {
                        pairing: self.state.devices().new_code_for(scopes),
                        url: self.state.phone_url(),
                        fingerprint: self.state.phone_fingerprint(),
                        spki_sha256: self
                            .state
                            .phone_spki_sha256()
                            .map(|spki| crate::tls_listener::normalise_fingerprint(&spki)),
                    })
                })
                .and_then(|mut result| {
                    if noise {
                        let devices = self.state.devices();
                        let key = devices
                            .noise_key(self.state.secrets().as_ref())
                            .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
                        result["noise_key"] =
                            Value::String(imperium_api::encoding::hex(&key.public().0));
                        let secret = devices.new_secret();
                        if let Some(offer) =
                            crate::remote::link::pairing_offer(&self.state, &secret)
                        {
                            result["relay_addr"] = Value::String(offer.addr);
                            result["relay_host"] = Value::String(offer.host);
                            result["relay_ticket"] = Value::String(offer.ticket);
                        }
                        result["pair_secret"] = Value::String(secret);
                    }
                    Ok(result)
                })
            }
            PhoneDevices::NAME => call::<PhoneDevices>(c.params.take(), |_: PhoneDevicesParams| {
                self.owner_or_operator("list the paired phones")?;
                Ok(PhoneDevicesResult {
                    devices: self.state.devices().list(),
                })
            }),
            PhoneRevoke::NAME => {
                call::<PhoneRevoke>(c.params.take(), |params: PhoneRevokeParams| {
                    self.owner_or_operator("unpair a phone")?;
                    let found = self
                        .state
                        .devices()
                        .revoke(&params.id)
                        .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
                    Ok(PhoneRevokeResult { found })
                })
            }
            ApiGet::NAME => call::<ApiGet>(c.params.take(), |_: ApiGetParams| {
                Ok(crate::openai::status(&self.state))
            }),
            ApiSet::NAME => call_later::<ApiSet, _>(c.params.take(), c.later, |params| {
                let admitted = self.user_only("change the OpenAI-compatible API");
                let state = Arc::clone(&self.state);
                async move {
                    admitted?;
                    crate::openai::set(state, params).await
                }
            }),
            ApiToken::NAME => call::<ApiToken>(c.params.take(), |params| {
                self.secret_write_gate(params.rotate, "read or rotate the API token")?;
                crate::openai::token(&self.state, params)
            }),
            RemoteEnable::NAME => call::<RemoteEnable>(c.params.take(), |_: RemoteParams| {
                self.refuse_on_server("remote access")?;
                self.user_only("turn remote access on")?;
                crate::remote::enable(&self.state)
            }),
            RemoteDisable::NAME => call::<RemoteDisable>(c.params.take(), |_: RemoteParams| {
                self.refuse_on_server("remote access")?;
                self.user_only("turn remote access off")?;
                crate::remote::disable(&self.state)
            }),
            RemoteStatus::NAME => call::<RemoteStatus>(c.params.take(), |_: RemoteParams| {
                self.refuse_on_server("remote access")?;
                self.user_only("read the state of remote access")?;
                Ok(crate::remote::status(&self.state))
            }),
            #[cfg(feature = "pool")]
            _ => return self.dispatch_pool(c),
            #[cfg(not(feature = "pool"))]
            method => return not_in_this_build(method).map(Err),
        })
    }

    /// Whether this connection is a process of the user's own on the local socket
    /// ([`crate::peer::may_grant`]): refused (`-32005`) for a paired device, for a connection
    /// that is not on the local socket (loopback TCP, which a mod's page or anything holding the
    /// token can open, or a client forwarded from another machine), for a process an agent ran
    /// (`run_command`, a hook, an MCP server or a plugin's process, which carry the spawn mark),
    /// for one under `sshd`, and for everyone on a server, where nobody makes grants. `what`
    /// finishes "a paired device cannot ...".
    pub(super) fn user_only(&self, what: &str) -> Result<(), ErrorObject> {
        self.user_or_phone(false, what)
    }

    /// Whether this connection passes [`Self::user_only`]: a process of the user's own on the
    /// local socket. False for every other caller, and for everyone on a server, where nobody can
    /// be told from a person: the checks kept for callers that are not the user (the protected
    /// folders, mention semantics for attachments) then apply to every caller.
    pub(super) fn is_the_user(&self) -> bool {
        self.user_or_phone(false, "act as the user").is_ok()
    }

    /// [`Self::user_only`] for a call that writes a secret (`writes`), except that while the store
    /// is read-only (a server's Docker secrets) the call is let through to be refused by the
    /// store itself, with `-32010` naming the secret: it can write nothing, and the user-only
    /// gate would otherwise answer first with "nobody may ... on a server", hiding what to do.
    pub(super) fn secret_write_gate(&self, writes: bool, what: &str) -> Result<(), ErrorObject> {
        if writes && self.state.secrets().read_only() {
            return Ok(());
        }
        self.user_only(what)
    }

    /// [`Self::user_only_widening`] for a call that starts or steers a turn in session `id`, when
    /// that session reaches further than a plain one
    /// ([`crate::DaemonState::session_reaches_further`]): a persistent or project agent's session,
    /// one bound to an agent, one in an environment whose own permissions allow more, or one in
    /// `accept_edits`, `auto` or `full`. A plain session stays open, since every answer in it is
    /// the user's own. A paired phone that may send keeps sending where only the mode reaches
    /// further.
    pub(super) fn steering_gate(&self, id: &str, what: &str) -> Result<(), ErrorObject> {
        if self.state.session_reaches_further(id) {
            // A phone the user paired and allowed to send is the user: a permission mode does
            // not take that away. Agents, bridged callers, mod pages and plain token holders
            // are not paired devices.
            let phone_may = self
                .allowed
                .as_ref()
                .is_some_and(|methods| methods.contains(&SessionSend::NAME))
                && self.state.further_by_mode_only(id);
            self.user_only_widening(phone_may, what)?;
        }
        Ok(())
    }

    /// The gate of every call that approves, escalates or widens what agents may do (a
    /// permission answer, a permission mode, the rules, a widening setting, an agent's profile):
    /// [`Self::user_or_phone`] on a desktop. **On a server** no caller can be told from a person
    /// (`peer::may_grant` makes no grant there, and remote clients come in over SSH), so these
    /// stay open to every token holder as before, and an agent's command that reaches the socket
    /// can still answer for itself there: the residual of server mode
    /// until agents' commands are kept off the socket.
    pub(super) fn user_only_widening(
        &self,
        phone_may: bool,
        what: &str,
    ) -> Result<(), ErrorObject> {
        if self.on_server() && self.allowed.is_none() {
            return Ok(());
        }
        self.user_or_phone(phone_may, what)
    }

    /// The gate of `session.bundle` and of reading and deleting a bundle: what leaves is redacted
    /// and previewed, so whoever holds a full-scope token may ask for it over the remote TLS
    /// listener, where [`Self::user_only`] lets nobody in. Refused to a paired phone, to an
    /// agent's process and over loopback TCP, which a mod's page can open. **On a server** an
    /// agent's command cannot be told from a person, as in [`Self::user_only_widening`].
    pub(super) fn bundle_gate(&self, what: &str) -> Result<(), ErrorObject> {
        if self.allowed.is_none() && (self.remote_tls || self.on_server()) {
            return Ok(());
        }
        self.user_only(what)
    }

    /// [`Self::user_only_widening`] for the options of an evaluation session, which a person logged
    /// in over SSH from another machine may give too ([`crate::peer::is_remote_ssh`]). No other
    /// call has this exception.
    pub(super) fn evaluation_options_gate(&self) -> Result<(), ErrorObject> {
        let refused = match self.user_only_widening(
            false,
            "start an evaluation session with its own mode, harness, agent or plugins",
        ) {
            Ok(()) => return Ok(()),
            Err(refused) => refused,
        };
        let Some((pid, accepted_at)) = self.peer.filter(|_| self.may_eval()) else {
            return Err(refused);
        };
        if crate::peer::is_remote_ssh(&self.state, pid, accepted_at) {
            return Ok(());
        }
        Err(forbidden(
            "only you may start an evaluation session with its own mode, harness, agent or \
             plugins: run the `imperium` command from your own terminal on this machine, or in an \
             SSH session from another machine. Refused: a process an agent ran (a command, a \
             hook, an MCP server), the app's Terminal pane, a client forwarded over SSH, a process \
             with more privileges than the daemon, such as an administrator's SSH session on \
             Windows (use an account that is not an administrator, or this machine's own \
             unelevated terminal), and an SSH session that comes from this machine (a container \
             or virtual machine on it included; on Windows every SSH session is refused while one \
             from this machine is open), from an IPv6 link-local address (connect to another \
             address), or whose client the system does not show, as on macOS or on Linux without \
             systemd-logind. Without these options the run starts from here too",
        ))
    }

    /// Whether this connection may be given the caller key of a session it creates
    /// (`session.create` `caller_key`, see `crate::state::caller_keys`): never on a server, and
    /// otherwise only when it passes the person check of [`Self::user_only`] (a process of the
    /// user's own on the local socket, not a paired device, not loopback TCP, not one an agent
    /// ran). `Err` says why not, for the creation's warning.
    pub(super) fn caller_key_grantable(&self) -> Result<(), ErrorObject> {
        if self.on_server() {
            return Err(forbidden(
                "no caller key is given on a daemon in server mode, where nobody makes grants",
            ));
        }
        self.user_or_phone(false, "be given a session's caller key")
    }

    /// The gate of `session.respond` allowing request `request_id` of `session` (id
    /// `session_id`) with caller key `key`, in place of [`Self::user_only_widening`].
    ///
    /// **On a server** nothing changes: the call is judged exactly as one without a key. Off one,
    /// a paired device is refused, and so is a process an agent ran wherever the daemon can tell
    /// (a local-socket peer that fails [`crate::peer::may_grant`] as not a person): a key it got
    /// hold of answers nothing. Over loopback TCP the daemon cannot see the process, and the key
    /// alone stands for the creator: it was minted only for a creating connection that passed the
    /// person check, it is a 256-bit secret the creator never shows, and it answers only this
    /// session. The key must be this session's, and the request one this session raised that is
    /// not the user's alone (an extension write the daemon marked `user_only`, an MCP server's
    /// sampling request, a bridged call's request): those stay the user's own call.
    pub(super) fn caller_key_gate(
        &self,
        session: &Session,
        session_id: &str,
        request_id: u64,
        key: &str,
    ) -> Result<(), ErrorObject> {
        const WHAT: &str = "allow a permission request";
        if self.on_server() {
            return self.user_only_widening(false, WHAT);
        }
        if self.allowed.is_some() {
            return Err(forbidden(format!("a paired device cannot {WHAT}")));
        }
        if let Some((pid, accepted_at)) = self.peer
            && crate::peer::may_grant(&self.state, self.identity.as_deref(), pid, accepted_at)
                == Err(crate::peer::Refused::NotAPerson)
        {
            return Err(forbidden(format!(
                "only the process that created this session, or one of your own, may {WHAT}, \
                 not one an agent ran (a command, a hook, an MCP server) or one over SSH, even \
                 with the session's caller key: {USE_YOUR_OWN}"
            )));
        }
        if !self.state.caller_key_matches(session_id, key) {
            return Err(forbidden(format!(
                "this caller key is not session {session_id}'s: a caller key answers only the \
                 session it was given for, to the connection that created it; allowing any other \
                 request is the user's own call: {USE_YOUR_OWN}"
            )));
        }
        let (history, _) = session.subscribe_with_history();
        let asked = history.iter().rev().find_map(|event| match &event.event {
            imperium_protocol::session::SessionEvent::PermissionRequested {
                request_id: id,
                tool,
                summary,
                user_only,
                ..
            } if *id == request_id => Some((tool, summary, *user_only)),
            _ => None,
        });
        let Some((tool, summary, user_only)) = asked else {
            return Err(forbidden(format!(
                "session {session_id} raised no permission request {request_id}, so its caller \
                 key cannot allow it"
            )));
        };
        if user_only == Some(true)
            || tool == "mcp_sampling"
            || summary.starts_with(imperium_engine::bridge::SUMMARY_PREFIX)
        {
            return Err(forbidden(format!(
                "request {request_id} is one only the user may answer (an extension write, an \
                 MCP server's sampling request or a bridged call), with or without a caller \
                 key: {USE_YOUR_OWN}"
            )));
        }
        Ok(())
    }

    /// [`Self::user_only`], except that a paired phone is let in too when `phone_may` (it has
    /// already passed its scopes, which only the phone listener sets, after the device token: a
    /// loopback or local-socket client never has them, so it cannot pass as a phone).
    pub(super) fn user_or_phone(&self, phone_may: bool, what: &str) -> Result<(), ErrorObject> {
        if phone_may && self.allowed.is_some() {
            return Ok(());
        }
        if self.allowed.is_some() {
            return Err(forbidden(format!("a paired device cannot {what}")));
        }
        #[cfg(feature = "testing")]
        if self.desktop_app_for_tests
            || EVERY_CALLER_IS_THE_USER.load(std::sync::atomic::Ordering::SeqCst)
            || self
                .state
                .every_caller_is_the_user
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(());
        }
        let Some((pid, accepted_at)) = self.peer else {
            return Err(forbidden(format!(
                "only a process of your own on the local socket may {what}, and this connection \
                 is not on it (loopback TCP or a forwarded client): {USE_YOUR_OWN}"
            )));
        };
        crate::peer::may_grant(&self.state, self.identity.as_deref(), pid, accepted_at).map_err(
            |refused| {
                forbidden(match refused {
                    crate::peer::Refused::Server => {
                        format!("nobody may {what} on a daemon in server mode")
                    }
                    crate::peer::Refused::NotAPerson => format!(
                        "only you at this machine may {what}, and this caller is not: {}. \
                     {USE_YOUR_OWN}",
                        crate::peer::EVIDENCE
                    ),
                })
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, Paths};
    use imperium_protocol::jsonrpc::Outcome;

    /// A personal setting applies on import without a review, so it may be none of the settings
    /// that widen agents or open the machine; nothing that opens the machine syncs at all.
    #[test]
    fn no_personal_sync_unit_widens_agents_and_no_access_setting_syncs() {
        use imperium_config::{SYNC_UNITS, SyncScope};
        for unit in SYNC_UNITS {
            assert!(!user_only_setting(unit.key), "{}", unit.key);
            if unit.scope == SyncScope::Personal {
                assert!(!widening_setting(unit.key), "{}", unit.key);
                assert!(!opt_in_setting(unit.key), "{}", unit.key);
            }
        }
    }

    /// This crate's tests are built with the `pool` feature, so this looks at the answer itself;
    /// `scripts/ci/default-build-pool.py` asks a daemon built without it.
    #[test]
    fn a_build_without_the_pool_says_so_for_every_pool_call() {
        let names = include_str!("../../../imperium-protocol/snapshots/methods.txt");
        let (pool, others): (Vec<&str>, Vec<&str>) = names
            .lines()
            .filter_map(|line| line.strip_prefix("method "))
            .partition(|name| name.starts_with("pool."));
        assert!(pool.contains(&"pool.worker.enable"), "{pool:?}");
        for method in pool {
            let error = not_in_this_build(method).expect(method);
            assert!(
                error.message.ends_with("is not available in this build"),
                "{}",
                error.message
            );
        }
        for method in others {
            assert_eq!(not_in_this_build(method), None);
        }
    }

    /// Consolidating memory and deciding on a branch's waiting changes are the user's own calls,
    /// so an agent cannot approve its own change over the token.
    #[test]
    fn memory_consolidation_and_overlays_are_refused_to_a_token_holder() {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let connection = Connection::new(state);
        for method in [
            "memory.consolidate",
            "memory.overlay_list",
            "memory.overlay_apply",
            "memory.overlay_drop",
            "memory.forget",
        ] {
            let refused = connection.method_gate(method).expect_err(method);
            assert_eq!(refused.code, codes::FORBIDDEN, "{method}");
        }
    }

    /// The calls of protocol 0.132 that only the user makes, with params each one takes.
    fn user_only_of_0_132() -> [(&'static str, Value); 5] {
        [
            ("runtime.vllm_setup", json!({"mode": "venv"})),
            ("runtime.vllm_remove", json!({})),
            ("packs.check", json!({"name": "p"})),
            ("packs.accept", json!({"name": "p", "hash": "h"})),
            ("packs.reject", json!({"name": "p"})),
        ]
    }

    /// The reads of protocol 0.132: any local client, never a paired phone.
    fn reads_of_0_132() -> [(&'static str, Value); 3] {
        [
            ("runtime.vllm_status", json!({})),
            ("packs.list", json!({})),
            ("packs.diff", json!({"name": "p"})),
        ]
    }

    fn daemon_state(home: &std::path::Path) -> Arc<DaemonState> {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        DaemonState::new(Paths::under(home), settings, None)
    }

    fn greeted(mut connection: Connection) -> Connection {
        let hello = json!({"jsonrpc": "2.0", "id": 1, "method": Handshake::NAME, "params": {
            "client": {"name": "test", "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        }});
        connection.handle_text(&hello.to_string());
        connection
    }

    /// What `method` is answered with.
    async fn outcome_of(connection: &mut Connection, method: &str, params: Value) -> Outcome {
        let request = json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params});
        let handled = connection.handle_text(&request.to_string());
        let response = match handled.deferred {
            Some(later) => later.await,
            None => handled.response.expect("an immediate reply"),
        };
        response.outcome
    }

    /// The error `method` is answered with.
    async fn error_of(connection: &mut Connection, method: &str, params: Value) -> ErrorObject {
        match outcome_of(connection, method, params).await {
            Outcome::Error(error) => error,
            Outcome::Result(result) => panic!("{method} was answered: {result}"),
        }
    }

    /// A paired phone holding every read and approval scope, and `more` besides.
    fn phone(state: &Arc<DaemonState>, more: Option<&'static str>) -> Connection {
        let mut allowed = vec![Handshake::NAME];
        allowed.extend(more);
        allowed.extend_from_slice(crate::phone::READ_METHODS);
        allowed.extend_from_slice(crate::phone::APPROVE_METHODS);
        greeted(Connection::restricted(Arc::clone(state), allowed))
    }

    /// Installing and removing vLLM and deciding on a pack's update are the user's own calls:
    /// an agent's command, a mod's frame, a paired phone and a TCP caller are refused.
    #[tokio::test]
    async fn vllm_setup_and_pack_decisions_are_answered_only_to_the_user() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon_state(home.path());
        // A process an agent ran: it carries the spawn mark.
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("ping");
            command.args(["-n", "8", "127.0.0.1"]);
            command
        } else {
            let mut command = std::process::Command::new("sleep");
            command.arg("7");
            command
        };
        let mut agent = command
            .env(imperium_tools::SPAWNED_MARK, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let accepted = imperium_api::time::unix_ms() / 1000;
        for (method, params) in user_only_of_0_132() {
            let callers = [
                (
                    "an agent's command",
                    greeted(
                        Connection::new(Arc::clone(&state)).with_peer(Some((agent.id(), accepted))),
                    ),
                ),
                // A mod's frame reaches the daemon over loopback TCP with the token, naming
                // itself anything.
                ("a mod frame", greeted(Connection::new(Arc::clone(&state)))),
                ("a paired phone", phone(&state, Some(method))),
                ("a TCP caller", greeted(Connection::new(Arc::clone(&state)))),
            ];
            for (who, mut caller) in callers {
                let error = error_of(&mut caller, method, params.clone()).await;
                assert_eq!(
                    error.code,
                    codes::FORBIDDEN,
                    "{who}: {method}: {}",
                    error.message
                );
            }
            let mut user = greeted(Connection::new(Arc::clone(&state))).as_desktop_app_for_tests();
            match (method, outcome_of(&mut user, method, params).await) {
                // Local models are off by default, so no install is planned or run.
                ("runtime.vllm_setup", Outcome::Error(error)) => assert_eq!(
                    (error.code, error.message),
                    (
                        codes::INVALID_PARAMS,
                        crate::onboarding::local_off_message("setting up vLLM")
                    )
                ),
                // Without `approved` a removal only says what would go: nothing is set up here.
                ("runtime.vllm_remove", Outcome::Result(result)) => assert_eq!(
                    result,
                    json!({
                        "would_remove": "No managed vLLM environment is set up.",
                        "removed": false
                    })
                ),
                // No pack source is configured here, so no pack has that name.
                (_, Outcome::Error(error)) if method.starts_with("packs.") => {
                    assert_eq!(
                        error.code,
                        codes::INVALID_PARAMS,
                        "{method}: {}",
                        error.message
                    );
                }
                (_, outcome) => panic!("{method}: {outcome:?}"),
            }
        }
        let _ = agent.kill();
        let _ = agent.wait();
    }

    #[tokio::test]
    async fn the_new_reads_answer_a_local_client_and_no_paired_phone() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon_state(home.path());
        for (method, params) in reads_of_0_132() {
            let mut local = greeted(Connection::new(Arc::clone(&state)));
            match (method, outcome_of(&mut local, method, params.clone()).await) {
                ("packs.list", Outcome::Result(result)) => assert_eq!(result, json!([])),
                ("packs.diff", Outcome::Error(error)) => assert_eq!(
                    error.code,
                    codes::INVALID_PARAMS,
                    "{method}: {}",
                    error.message
                ),
                // Nothing is set up here, and with local models off no mode is allowed.
                ("runtime.vllm_status", Outcome::Result(result)) => {
                    assert!(result["managed"].is_null(), "{result}");
                    let modes = result["modes"].as_array().expect("modes");
                    // Venv, Docker and WSL mode.
                    assert_eq!(modes.len(), 3, "{result}");
                    assert!(
                        modes.iter().all(|mode| mode["allowed"] == json!(false)),
                        "{result}"
                    );
                }
                (_, outcome) => panic!("{method}: {outcome:?}"),
            }
            let error = error_of(&mut phone(&state, None), method, params).await;
            assert_eq!(error.code, codes::FORBIDDEN, "{method}: {}", error.message);
        }
    }

    /// Every method of protocol 0.132 is built: none is answered as one this build lacks.
    #[tokio::test]
    async fn no_method_of_0_132_says_it_is_not_available_in_this_build() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon_state(home.path());
        let mut user = greeted(Connection::new(state)).as_desktop_app_for_tests();
        for (method, params) in user_only_of_0_132().into_iter().chain(reads_of_0_132()) {
            if let Outcome::Error(error) = outcome_of(&mut user, method, params).await {
                assert_ne!(
                    error.code,
                    codes::METHOD_NOT_FOUND,
                    "{method}: {}",
                    error.message
                );
            }
        }
    }

    /// `phone.public_url` is where a pairing QR code sends a phone, so only the user sets or
    /// unsets it: a loopback token holder and a paired phone get `-32005`, and nothing is saved.
    #[test]
    fn the_phone_pairing_address_is_set_only_by_the_user() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::new(paths.clone(), settings, None);
        let outcome = |connection: &mut Connection, id: i64, method: &str, params: Value| {
            let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            connection
                .handle_text(&request.to_string())
                .response
                .expect("an immediate reply")
                .outcome
        };
        for (who, mut connection) in [
            ("a token holder", Connection::new(Arc::clone(&state))),
            (
                "a paired phone",
                Connection::restricted(Arc::clone(&state), vec![Handshake::NAME, ConfigSet::NAME]),
            ),
        ] {
            let hello = json!({
                "client": {"name": "test", "version": "0"},
                "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
            });
            let greeted = outcome(&mut connection, 1, Handshake::NAME, hello);
            assert!(matches!(greeted, Outcome::Result(_)), "{who}: {greeted:?}");
            for value in [json!("wss://other.example.ts.net"), Value::Null] {
                let params = json!({"key": "phone.public_url", "value": value});
                match outcome(&mut connection, 2, ConfigSet::NAME, params) {
                    Outcome::Error(refused) => {
                        assert_eq!(refused.code, codes::FORBIDDEN, "{who}: {}", refused.message);
                        assert_eq!(refused.code, -32005);
                    }
                    Outcome::Result(set) => panic!("{who} set it: {set}"),
                }
            }
        }
        let saved = std::fs::read_to_string(paths.user_config_file()).unwrap_or_default();
        assert!(!saved.contains("public_url"), "{saved}");
    }

    /// The quoted words between `marker` (which ends with the list's opening `[`) and the next
    /// `];` of `source`, skipping `//` comment lines.
    fn names_after(source: &str, marker: &str) -> Vec<String> {
        let from = source
            .find(marker)
            .unwrap_or_else(|| panic!("{marker:?} is not in the source"))
            + marker.len();
        let body = &source[from..from + source[from..].find("];").expect("the list ends")];
        body.lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .flat_map(|line| line.split('"').skip(1).step_by(2))
            .map(str::to_string)
            .collect()
    }

    /// The daemon (imperium-policy's `AGENT_SETTABLE`), the Tauri command that lets the user's
    /// own window change every other key and the app's `userOnlySettings.ts` name the same
    /// settings as the agents': a key one of them leaves out is refused by the daemon but cannot
    /// be saved from Settings, or the other way round. And no setting the older gates keep to
    /// the user is one of them.
    #[test]
    fn the_user_only_setting_lists_agree_in_the_daemon_and_the_desktop_app() {
        let expected: Vec<String> = imperium_policy::settings::AGENT_SETTABLE
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        assert!(!expected.is_empty());
        let tauri = include_str!("../../../../apps/desktop/src-tauri/src/runtime_call.rs");
        let typescript = include_str!("../../../../apps/desktop/src/settings/userOnlySettings.ts");
        for (file, listed) in [
            (
                "runtime_call.rs",
                names_after(tauri, "const AGENT_SETTABLE: &[&str] = &["),
            ),
            (
                "userOnlySettings.ts",
                names_after(
                    typescript,
                    "export const AGENT_SETTABLE: readonly string[] = [",
                ),
            ),
        ] {
            assert_eq!(
                listed, expected,
                "{file} lists other settings than imperium-policy's AGENT_SETTABLE"
            );
        }
        for group in ACCESS_SETTINGS
            .iter()
            .chain(WIDENING_SETTINGS)
            .chain(&["terminal", "runtime"])
        {
            assert!(
                !expected
                    .iter()
                    .any(|key| key == group || key.starts_with(&format!("{group}."))),
                "{group} is kept to the user, so no agent setting is in it"
            );
        }
    }

    /// The worktree keys and their deprecated folder are the user's: in imperium-policy's
    /// user-only class (answered `-32013` to anyone but the user's own process), not the older
    /// widening gate's (`-32005`).
    #[test]
    fn the_worktree_keys_and_their_deprecated_folder_are_the_users() {
        use imperium_policy::settings::{user_only, user_only_class};
        for key in [
            "worktrees",
            "worktrees.mode",
            "worktrees.location",
            "worktrees.custom_path",
            "worktrees.branch_prefix",
            "worktrees.base",
            "worktrees.cleanup",
            "worktrees.keep_unmerged",
            "worktrees.max_worktrees",
            "worktrees.max_disk_gb",
            "sessions.worktree_dir",
        ] {
            assert!(user_only_class(key) && user_only(key), "{key}");
            assert!(!widening_setting(key), "{key}");
        }
        for key in ["sessions.auto_archive_after_days", "sessions", "worktreesx"] {
            assert!(!user_only_class(key), "{key}");
        }
    }
}

#[cfg(test)]
mod profile_name_tests {
    use super::*;

    #[test]
    fn only_the_user_sets_the_profile_keys() {
        for key in ["profile.select", "profile.offered", "profile.remote"] {
            assert!(imperium_policy::settings::user_only_class(key), "{key}");
            assert!(widening_setting(key), "{key}");
        }
    }
}
