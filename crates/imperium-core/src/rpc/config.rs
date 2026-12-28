use super::*;

/// What a caller is told when a setting only the user's own process may change is not theirs.
pub(super) const USER_ONLY: &str = "this changes what the daemon launches or trusts (a runtime binary, path, extra arguments, the update policy or the trusted projects), so only a process of your own on the local socket may make the change (not an agent, a mod, a phone a remote client or what a system service started): the desktop app's settings do this through its own local connection, or run `imperium config set` from your own terminal";

/// Whether the caller behind `peer` is a person's own process on the local socket, never on a
/// server and never a descendant of the daemon (`daemon_pid`).
pub(super) async fn local_user(
    state: Arc<DaemonState>,
    identity: Option<Arc<crate::app_identity::Peer>>,
    peer: Option<(u32, u64)>,
    daemon_pid: u32,
) -> bool {
    let Some((pid, accepted_at)) = peer else {
        return false;
    };
    tokio::task::spawn_blocking(move || {
        !state.settings().daemon.server
            && crate::peer::judged(pid, daemon_pid, Some(accepted_at), || {
                crate::peer::is_app(&state, identity.as_deref())
            })
    })
    .await
    .unwrap_or(false)
}
use imperium_protocol::jsonrpc::server_features;
use imperium_protocol::methods::{
    Accepted, ConfigAccept, ConfigDecline, ConfigExport, ConfigExportResult, ConfigImport,
    ConfigProposals, ConfigProposalsResult, TeamBind, TeamBindResult, TeamIgnore, TeamJoin,
    TeamLeave, TeamPull, TeamPush, TeamStatus,
};
use imperium_protocol::methods::{ModLoadTrusted, ModLoadTrustedParams};

fn refused_params(message: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

/// Whether `key` is `terminal` or inside it.
fn is_terminal_setting(key: &str) -> bool {
    key == "terminal" || key.starts_with("terminal.")
}

/// A security-gated method takes an object: refused otherwise, before anything is looked up in
/// the params by name.
fn require_object(params: Option<&Value>, method: &str) -> Result<(), ErrorObject> {
    if matches!(params, Some(Value::Object(_))) {
        Ok(())
    } else {
        Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            format!("invalid params for {method}: they must be an object"),
        ))
    }
}

/// Who may change the terminal settings: never a paired device, otherwise the user's own
/// process on the local socket (`peer::may_grant`: not one an agent's command runs, which
/// carries the spawn mark, and not loopback TCP or SSH).
pub(super) fn terminal_setting_verdict(
    paired: bool,
    peer: Option<(u32, u64)>,
    may_grant: impl FnOnce(u32, u64) -> bool,
) -> Result<(), ErrorObject> {
    let refuse = |why: &str| {
        ErrorObject::new(
            codes::FORBIDDEN,
            format!("permission denied: the terminal settings are the user's own to change: {why}"),
        )
    };
    if paired {
        return Err(refuse("a paired device may not"));
    }
    let Some((pid, accepted_at)) = peer else {
        return Err(refuse("the connection did not come in on the local socket"));
    };
    if may_grant(pid, accepted_at) {
        Ok(())
    } else {
        Err(refuse(super::terminal::NOT_A_PERSON))
    }
}

impl Connection {
    /// The gate of a setting only the user changes (`imperium_policy::settings::user_only`):
    /// [`Self::user_only_widening`], refused with `USER_ONLY_SETTING` (`-32013`) so a client can
    /// tell it from a missing scope. Also the gate of `workspaces.move` and of
    /// `models.set_config`, which change such settings by other names. `what` finishes "only a
    /// process of your own on the local socket may ...".
    pub(super) fn user_only_setting_gate(&self, what: &str) -> Result<(), ErrorObject> {
        self.user_only_widening(false, what)
            .map_err(|refused| ErrorObject {
                code: codes::USER_ONLY_SETTING,
                ..refused
            })
    }

    /// Whether this connection may change the `terminal` settings (see
    /// [`terminal_setting_verdict`]).
    fn terminal_setting_admitted(&self) -> Result<(), ErrorObject> {
        #[cfg(feature = "testing")]
        if self.desktop_app_for_tests {
            return Ok(());
        }
        terminal_setting_verdict(self.allowed.is_some(), self.peer, |pid, accepted_at| {
            #[cfg(any(test, feature = "testing"))]
            if let Some(forced) = super::terminal::testing::grant_forced() {
                return forced;
            }
            crate::peer::may_grant(&self.state, self.identity.as_deref(), pid, accepted_at).is_ok()
        })
    }

    /// The `config` methods: `None` for a method of another group.
    pub(super) fn dispatch_config(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        // `config.set` (which is also how a key is unset, with a null value) is gated on its
        // *decoded* key. The terminal settings choose the program a terminal runs, outside
        // every isolation tier, so only the user's own process may change them. The connection
        // already refuses params that are not an object for every method (`Connection::handle`);
        // `require_object` stays here as defence, and also refuses absent params for these two.
        if c.method == ConfigSet::NAME {
            if let Err(refused) = require_object(c.params.as_ref(), ConfigSet::NAME) {
                return Some(Err(refused));
            }
            let key = match decode::<ConfigSet>(c.params.clone()) {
                Ok(params) => params.key,
                Err(invalid) => return Some(Err(invalid)),
            };
            if is_terminal_setting(&key)
                && let Err(refused) = self.terminal_setting_admitted()
            {
                return Some(Err(refused));
            }
        } else if c.method == ModInstall::NAME
            && let Err(refused) = require_object(c.params.as_ref(), ModInstall::NAME)
        {
            return Some(Err(refused));
        } else if c.method == ModLoadTrusted::NAME
            && let Err(refused) = require_object(c.params.as_ref(), ModLoadTrusted::NAME)
        {
            return Some(Err(refused));
        }
        Some(match c.method {
            ConfigDescribe::NAME => {
                call::<ConfigDescribe>(c.params.take(), |_: ConfigDescribeParams| {
                    crate::config::describe(&self.state)
                })
            }
            WorkspacesWhere::NAME => {
                call::<WorkspacesWhere>(c.params.take(), |_: WorkspacesWhereParams| {
                    Ok(self.state.workspaces_where())
                })
            }
            // Moving the working folders is `config.set` of `workspaces.root` by another name:
            // the user's own call (see [`Connection::user_only_setting_gate`]).
            WorkspacesMove::NAME => {
                let admitted = self.user_only_setting_gate("move the working folders");
                call_later::<WorkspacesMove, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        tokio::task::spawn_blocking(move || state.move_workspaces(&params.path))
                            .await
                            .map_err(|error| refused(error.to_string()))?
                            .map_err(refused)
                    }
                })
            }
            WorkspacesOpen::NAME => call::<WorkspacesOpen>(c.params.take(), |p| {
                self.state
                    .open_workspace(&p.environment_id, &p.target)
                    .map_err(refused)?;
                Ok(Accepted {})
            }),
            // Changing the working folders' place can move a lot of files: it runs off the
            // connection, so progress notifications go out while it works and other calls are
            // answered meanwhile. It is a user-only setting like any other (an agent could point
            // the folders at the configuration), so the gate is the same.
            ConfigSet::NAME
                if c.params
                    .as_ref()
                    .and_then(|params| params.get("key"))
                    .and_then(Value::as_str)
                    == Some(crate::state::WORKSPACES_ROOT_SETTING) =>
            {
                let admitted = self.user_only_setting_gate(&format!(
                    "change {}",
                    crate::state::WORKSPACES_ROOT_SETTING
                ));
                call_later::<ConfigSet, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        tokio::task::spawn_blocking(move || crate::config::set(&state, params))
                            .await
                            .map_err(|error| refused(error.to_string()))?
                    }
                })
            }
            // A setting that names a runtime binary, path, arguments or update policy is what the
            // daemon launches or fetches, and `mcp.trusted_projects` says which folders may start
            // MCP servers: only a person's own process on the local socket may change it (the
            // desktop app calls through its own local connection), not an agent, a mod, a
            // phone or a client over TCP. Whatever the value, null (unset) included.
            ConfigSet::NAME
                if c.params
                    .as_ref()
                    .and_then(|params| params.get("key"))
                    .and_then(Value::as_str)
                    .is_some_and(imperium_policy::permissions::user_only_setting) =>
            {
                match self.peer {
                    None => call::<ConfigSet>(c.params.take(), |_: ConfigSetParams| {
                        Err(ErrorObject::new(codes::USER_ONLY_SETTING, USER_ONLY))
                    }),
                    peer => call_later::<ConfigSet, _>(c.params.take(), c.later, |params| {
                        let state = Arc::clone(&self.state);
                        let daemon_pid = self.daemon_pid;
                        let identity = self.identity.clone();
                        async move {
                            if !local_user(Arc::clone(&state), identity, peer, daemon_pid).await {
                                return Err(ErrorObject::new(codes::USER_ONLY_SETTING, USER_ONLY));
                            }
                            tokio::task::spawn_blocking(move || crate::config::set(&state, params))
                                .await
                                .map_err(|error| refused(error.to_string()))?
                        }
                    }),
                }
            }
            ConfigSet::NAME => call::<ConfigSet>(c.params.take(), |params: ConfigSetParams| {
                if params.key == "isolation.tier" && params.value.as_str() == Some("container") {
                    self.refuse_on_server(server_features::CONTAINER_TIER)?;
                }
                // Ways into this machine and settings that widen what agents may do: setting or
                // unsetting one is the user's own call (`access::USER_ONLY_SETTINGS`, judged on
                // the decoded key; `workspaces.root`, routed above, is none of them).
                // Taking hand-overs is the operator's choice in the file alone.
                if params.key == "handover.accept" {
                    return Err(ErrorObject::new(
                        codes::INVALID_PARAMS,
                        "handover.accept can only be set in this daemon's configuration file",
                    ));
                }
                if super::access::user_only_setting(&params.key) {
                    self.user_only(&format!("change {}", params.key))?;
                }
                // The opt-in permission settings are `user_only` settings first.
                if super::access::opt_in_setting(&params.key) {
                    self.user_only_setting_gate(&format!("change {}", params.key))?;
                }
                if super::access::widening_setting(&params.key) {
                    self.user_only_widening(false, &format!("change {}", params.key))?;
                }
                // Every other setting an agent may not change (`imperium_policy::settings`: a key
                // is the user's unless it is named as one an agent may set, so a new key fails
                // closed): refused with its own error code, for a client to tell it from a
                // missing scope.
                // The terminal settings were admitted above by their own user's-process gate,
                // which makes the same may-grant check this one would repeat.
                // The task-scope settings are the user's too, except that an agent may narrow
                // them (`HarnessSettings::narrows`: turn task scopes down, never up).
                if imperium_policy::settings::user_only(&params.key)
                    && !is_terminal_setting(&params.key)
                    && !self
                        .state
                        .settings()
                        .harness
                        .narrows(&params.key, &params.value)
                {
                    self.user_only_setting_gate(&format!("change {}", params.key))?;
                }
                crate::local::refuse_unusable_default(&self.state, &params.key, &params.value)?;
                let key = params.key.clone();
                let done = crate::config::set(&self.state, params)?;
                // A cap that went up (or a changed `limits.mode`) is announced with its source.
                crate::limits::config_changed(&key, self.peer.map(|(pid, _)| pid));
                Ok(done)
            }),
            PersonalitiesList::NAME => {
                call::<PersonalitiesList>(c.params.take(), |_: PersonalitiesListParams| {
                    Ok(crate::config::personalities(&self.state))
                })
            }
            ModList::NAME => call::<ModList>(c.params.take(), |_: ModListParams| {
                let mut listing =
                    crate::mods::list(&self.state.mods_dir(), &crate::mods::bundled_roots());
                crate::mod_install::apply_approvals(&self.state, &mut listing);
                Ok(listing)
            }),
            ModInspect::NAME => {
                call_later::<ModInspect, _>(c.params.take(), c.later, |params: ModInspectParams| {
                    let state = Arc::clone(&self.state);
                    async move {
                        crate::mod_install::inspect(&state, params)
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                    }
                })
            }
            ModInstall::NAME => call_later::<ModInstall, _>(
                c.params.take(),
                c.later,
                |mut params: ModInstallParams| {
                    let state = Arc::clone(&self.state);
                    let identity = self.identity.clone();
                    let peer = self.peer;
                    let server = self.on_server();
                    async move {
                        // Only a person's own process makes a grant (see `crate::peer`), and
                        // never on a server: there it is refused before any peer is looked at.
                        let mut notes = Vec::new();
                        if server && (params.trusted || params.interactive) {
                            let why =
                                errors::unavailable_on_server(server_features::TERMINAL_GRANT);
                            if params.trusted {
                                // The command-line client installs the mod in its sandbox
                                // instead when the message starts with this.
                                return Err(errors::unavailable_on_server_with(
                                    server_features::TERMINAL_GRANT,
                                    format!(
                                        "{}: {}",
                                        imperium_protocol::errors::TRUST_NOT_GRANTED,
                                        why.message
                                    ),
                                ));
                            }
                            params.interactive = false;
                            notes.push(format!(
                                "the approval was not counted as given at a terminal: {}",
                                why.message
                            ));
                        } else if params.trusted || params.interactive {
                            let may = match peer {
                                Some((pid, accepted_at)) => {
                                    let daemon = Arc::clone(&state);
                                    let identity = identity.clone();
                                    tokio::task::spawn_blocking(move || {
                                        let identity = identity.as_deref();
                                        crate::peer::may_grant(&daemon, identity, pid, accepted_at)
                                            .is_ok()
                                    })
                                    .await
                                    .unwrap_or(false)
                                }
                                None => false,
                            };
                            if !may {
                                let why = "a grant needs a process of your own on the local socket (not one an agent ran, not over TCP or SSH): run `imperium mods install` or `update` from your own terminal";
                                if params.trusted {
                                    return Err(ErrorObject::new(
                                        codes::INVALID_PARAMS,
                                        format!(
                                            "{}: {why}",
                                            imperium_protocol::errors::TRUST_NOT_GRANTED
                                        ),
                                    ));
                                }
                                params.interactive = false;
                                notes.push(format!(
                                    "the approval was not counted as given at a terminal: {why}"
                                ));
                            }
                        }
                        let mut done = crate::mod_install::install(&state, params)
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                        done.notes.extend(notes);
                        Ok(done)
                    }
                },
            ),
            // The desktop app's alone, and never on a server, where no trust is granted: refused
            // before any caller is looked at, then for every caller that is not the installed
            // app (an agent's command, a mod's page, a phone, a plain token holder).
            ModLoadTrusted::NAME => call_later::<ModLoadTrusted, _>(
                c.params.take(),
                c.later,
                |params: ModLoadTrustedParams| {
                    let state = Arc::clone(&self.state);
                    let gate = self
                        .refuse_on_server(server_features::TERMINAL_GRANT)
                        .and_then(|()| {
                            self.require_desktop_app_for(
                                "load a mod into the app's window",
                                "load a mod into its own window",
                            )
                        });
                    async move {
                        gate?;
                        crate::mod_install::load_trusted(&state, params)
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                    }
                },
            ),
            // Which marketplaces plugins come from, and which plugins are installed, on and
            // current, widen what agents may run: the user's own calls, as `config.set` of
            // `extensions.disabled_plugins` is. Switching a plugin off stays open.
            PluginsMarketplaceAdd::NAME => {
                call_later::<PluginsMarketplaceAdd, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only_widening(false, "add a plugin marketplace");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        crate::marketplaces::add(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            PluginsMarketplaceList::NAME => call::<PluginsMarketplaceList>(
                c.params.take(),
                |_: PluginsMarketplaceListParams| {
                    crate::marketplaces::list(&self.state).map_err(refused)
                },
            ),
            PluginsMarketplaceRefresh::NAME => {
                call_later::<PluginsMarketplaceRefresh, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        crate::marketplaces::refresh(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            PluginsMarketplaceRemove::NAME => {
                call_later::<PluginsMarketplaceRemove, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only_widening(false, "remove a plugin marketplace");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        crate::marketplaces::remove(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            PluginsBrowse::NAME => {
                call_later::<PluginsBrowse, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        crate::marketplaces::browse(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            PluginsInspect::NAME => {
                call_later::<PluginsInspect, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        crate::plugin_install::inspect(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            // Reads and hashes one folder, so it runs off the connection's thread.
            PluginsInspectFolder::NAME => {
                call_later::<PluginsInspectFolder, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        tokio::task::spawn_blocking(move || {
                            crate::plugin_install::inspect_folder(&state, &params)
                        })
                        .await
                        .map_err(|error| refused(error.to_string()))?
                        .map_err(refused)
                    }
                })
            }
            PluginsInstall::NAME => {
                call_later::<PluginsInstall, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        crate::plugin_install::install(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            PluginsList::NAME => {
                call::<PluginsList>(c.params.take(), |params: PluginsListParams| {
                    crate::plugin_install::list(&self.state, params.environment.as_deref())
                        .map_err(refused)
                })
            }
            PluginsSetSecret::NAME => {
                call::<PluginsSetSecret>(c.params.take(), |params: PluginsSetSecretParams| {
                    self.secret_write_gate(true, "save a plugin's secret")?;
                    crate::plugin_install::set_secret(&self.state, params).map_err(secret_refusal)
                })
            }
            PluginsDeleteSecret::NAME => {
                call::<PluginsDeleteSecret>(c.params.take(), |params: PluginsDeleteSecretParams| {
                    self.secret_write_gate(true, "delete a plugin's secret")?;
                    crate::plugin_install::delete_secret(&self.state, params)
                        .map_err(secret_refusal)
                })
            }
            PluginsSuggestions::NAME => {
                call::<PluginsSuggestions>(c.params.take(), |params: PluginsSuggestionsParams| {
                    crate::plugin_suggestions::suggestions(&self.state, params).map_err(refused)
                })
            }
            PluginsDismissSuggestion::NAME => call::<PluginsDismissSuggestion>(
                c.params.take(),
                |params: PluginsDismissSuggestionParams| {
                    crate::plugin_suggestions::dismiss(&self.state, params).map_err(refused)
                },
            ),
            PluginsSetEnabled::NAME => {
                call::<PluginsSetEnabled>(c.params.take(), |params: PluginsSetEnabledParams| {
                    // Switching one on writes `extensions.disabled_plugins` (or an environment's
                    // switch), a widening setting.
                    if params.enabled {
                        self.user_only_widening(false, "change extensions.disabled_plugins")?;
                    }
                    crate::plugin_install::set_enabled(&self.state, params).map_err(refused)
                })
            }
            PluginsUpdate::NAME => {
                call_later::<PluginsUpdate, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only_widening(false, "update a plugin");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        crate::plugin_install::update(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            PluginsUninstall::NAME => {
                call_later::<PluginsUninstall, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only_widening(false, "uninstall a plugin");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        crate::plugin_install::uninstall(&state, params)
                            .await
                            .map_err(refused)
                    }
                })
            }
            // Synchronous: a challenge belongs to this connection, and the hash is cached.
            PluginsApprovalChallenge::NAME => call::<PluginsApprovalChallenge>(
                c.params.take(),
                |params: PluginsApprovalChallengeParams| {
                    self.refuse_on_server(server_features::PLUGIN_APPROVAL)?;
                    crate::app_identity::local_only(self.identity.as_deref()).map_err(refused)?;
                    let subject = crate::plugin_records::Subject::parse(params.kind.as_deref())
                        .map_err(refused)?;
                    let folder =
                        crate::plugin_install::resolve_subject(&self.state, subject, &params.name)
                            .map_err(refused)?;
                    let asked = crate::app_identity::Asked {
                        folder: &folder,
                        hash: &params.sha256,
                        runs: &params.runs_digest,
                        now_ms: imperium_api::time::unix_ms(),
                        subject,
                    };
                    crate::app_identity::challenge(
                        &crate::app_identity::InstalledApp::of(&self.state),
                        self.identity.as_deref(),
                        &mut self.challenges,
                        &asked,
                    )
                    .map_err(refused)
                },
            ),
            // Checks 1 to 5 now, on this connection, which holds the challenge; the presence
            // check can wait minutes for the user, so it and the record run off the connection.
            PluginsApprove::NAME => self.plugins_approve(c),
            ConfigExport::NAME => {
                // The desktop section is not part of the declared params.
                let desktop = c.params.as_ref().and_then(|p| p.get("desktop")).cloned();
                call::<ConfigExport>(c.params.take(), |_| {
                    self.bundle_gate("export your settings")?;
                    crate::sync::export(&self.state, desktop.as_ref())
                        .map(|text| ConfigExportResult { text })
                        .map_err(refused_params)
                })
            }
            ConfigImport::NAME => {
                let dry_run =
                    c.params.as_ref().and_then(|p| p.get("dry_run")) == Some(&Value::Bool(true));
                self.user_only("import settings").and_then(|()| {
                    let params = decode::<ConfigImport>(c.params.take())?;
                    let (result, desktop) = crate::sync::import(&self.state, &params.text, dry_run)
                        .map_err(refused_params)?;
                    let mut result = to_value(&result);
                    if let (Some(map), Some(desktop)) = (result.as_object_mut(), desktop) {
                        map.insert("desktop".into(), desktop);
                    }
                    Ok(result)
                })
            }
            ConfigProposals::NAME => call::<ConfigProposals>(c.params.take(), |_| {
                self.user_only("read the waiting proposals")?;
                crate::sync::proposals(&self.state)
                    .map(|proposals| ConfigProposalsResult { proposals })
                    .map_err(refused_params)
            }),
            ConfigAccept::NAME
                if c.params
                    .as_ref()
                    .and_then(|params| params.get("id"))
                    .and_then(Value::as_str)
                    .is_some_and(|id| crate::sync::pending_team(&self.state, id).is_ok()) =>
            {
                self.user_only("accept a proposal")
                    .and_then(|()| self.team_content_accept(c))
            }
            TeamBind::NAME => call::<TeamBind>(c.params.take(), |params| {
                self.user_only("bind a team template")?;
                crate::team_content::bind(&self.state, &params.template, &params.folders)
                    .map(|environment_id| TeamBindResult { environment_id })
                    .map_err(refused_params)
            }),
            ConfigAccept::NAME => call::<ConfigAccept>(c.params.take(), |params| {
                self.user_only("accept a proposal")?;
                crate::sync::accept(&self.state, &params.id)
                    .map(|()| Accepted {})
                    .map_err(refused_params)
            }),
            ConfigDecline::NAME => call::<ConfigDecline>(c.params.take(), |params| {
                self.user_only("decline a proposal")?;
                crate::sync::decline(&self.state, &params.id)
                    .map(|()| Accepted {})
                    .map_err(refused_params)
            }),
            ConfigChanges::NAME => {
                call::<ConfigChanges>(c.params.take(), |_: ConfigChangesParams| {
                    Ok(ConfigChangesResult {
                        changes: crate::config_changes::list(&self.state),
                    })
                })
            }
            // Undoing an agent's change can put back what was removed: the user's own call.
            ConfigUndo::NAME => call::<ConfigUndo>(c.params.take(), |params: ConfigUndoParams| {
                self.user_only_widening(false, "undo a change to the config")?;
                if crate::config_changes::is_setting(&self.state, params.id) {
                    self.user_only("undo a shared setting")?;
                }
                crate::config_changes::undo(&self.state, params.id)
                    .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
            }),
            TeamJoin::NAME => self.user_only("join a team").and_then(|()| {
                let params = decode::<TeamJoin>(c.params.take())?;
                self.team_fetch(c, Some(params.url))
            }),
            TeamPull::NAME => self.user_only("pull the team's settings").and_then(|()| {
                decode::<TeamPull>(c.params.take())?;
                self.team_fetch(c, None)
            }),
            TeamPush::NAME => self.user_only("publish to the team").and_then(|()| {
                let params = decode::<TeamPush>(c.params.take())?;
                let state = Arc::clone(&self.state);
                *c.later = Some(Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        let scan = crate::export::redaction::FinalScan::without_session(&state)
                            .map_err(|_| "the known secrets cannot be read".to_string())?;
                        let pushed = crate::team_push::push(
                            &crate::team::system_git,
                            &crate::team::folders(&state),
                            &crate::team_push::own_values(&state)?,
                            &scan,
                            &params.message,
                            params.dry_run,
                        )?;
                        if pushed.commit.is_some() {
                            crate::team::refresh(&state)?;
                        }
                        Ok::<_, String>(pushed)
                    })
                    .await
                    .map_err(|error| refused_params(error.to_string()))?
                    .map(|pushed| to_value(&pushed))
                    .map_err(refused_params)
                }));
                Ok(Value::Null)
            }),
            TeamIgnore::NAME => call::<TeamIgnore>(c.params.take(), |params| {
                self.user_only("change which team rules apply")?;
                crate::team::set_ignored(&crate::team::folders(&self.state), params)
                    .and_then(|()| crate::team::refresh(&self.state))
                    .map(|()| Accepted {})
                    .map_err(refused_params)
            }),
            TeamStatus::NAME => call::<TeamStatus>(c.params.take(), |_| {
                self.user_only("read the team")?;
                crate::team::status(&crate::team::folders(&self.state)).map_err(refused_params)
            }),
            TeamLeave::NAME => call::<TeamLeave>(c.params.take(), |_| {
                self.user_only("leave the team")?;
                crate::team::leave(&crate::team::folders(&self.state))
                    .and_then(|()| crate::team::refresh(&self.state))
                    .map(|()| Accepted {})
                    .map_err(refused_params)
            }),
            _ => return None,
        })
    }

    /// Accepting a team's extension fetches it, so it runs off the connection.
    fn team_content_accept(&mut self, c: &mut Dispatch<'_>) -> Result<Value, ErrorObject> {
        let params = decode::<ConfigAccept>(c.params.take())?;
        let state = Arc::clone(&self.state);
        *c.later = Some(Box::pin(async move {
            crate::team_content::accept(&state, &params.id)
                .await
                .map(|()| to_value(&Accepted {}))
                .map_err(refused_params)
        }));
        Ok(Value::Null)
    }

    /// `team.join` (with a URL) and `team.pull`: git can wait on the network, so it runs off
    /// the connection.
    fn team_fetch(
        &mut self,
        c: &mut Dispatch<'_>,
        join: Option<String>,
    ) -> Result<Value, ErrorObject> {
        let folders = crate::team::folders(&self.state);
        let state = Arc::clone(&self.state);
        *c.later = Some(Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let status = match &join {
                    Some(url) => crate::team::join(&crate::team::system_git, &folders, url),
                    None => crate::team::pull(&crate::team::system_git, &folders),
                }?;
                crate::team::refresh(&state)?;
                Ok::<_, String>(status)
            })
            .await
            .map_err(|error| refused_params(error.to_string()))?
            .map(|status| to_value(&status))
            .map_err(refused_params)
        }));
        Ok(Value::Null)
    }

    /// `plugins.approve`: refused at once over anything but the local socket or for a name that
    /// resolves to nothing; otherwise answered with `{approved, kind, reason}` once the presence
    /// check and the record are done.
    fn plugins_approve(&mut self, c: &mut Dispatch<'_>) -> Result<Value, ErrorObject> {
        let params: PluginsApproveParams = decode::<PluginsApprove>(c.params.take())?;
        self.refuse_on_server(server_features::PLUGIN_APPROVAL)?;
        crate::app_identity::local_only(self.identity.as_deref()).map_err(refused)?;
        let subject =
            crate::plugin_records::Subject::parse(params.kind.as_deref()).map_err(refused)?;
        let folder = crate::plugin_install::resolve_subject(&self.state, subject, &params.name)
            .map_err(refused)?;
        let asked = crate::app_identity::Asked {
            folder: &folder,
            hash: &params.sha256,
            runs: &params.runs_digest,
            now_ms: imperium_api::time::unix_ms(),
            subject,
        };
        let app = crate::app_identity::InstalledApp::of(&self.state);
        let redeemed = crate::app_identity::redeem(
            self.state.paths(),
            &app,
            self.identity.as_deref(),
            &mut self.challenges,
            &asked,
            &params.challenge,
        );
        let state = Arc::clone(&self.state);
        let peer = self.identity.clone();
        *c.later = Some(Box::pin(async move {
            let outcome = match redeemed {
                Ok(redeemed) => tokio::task::spawn_blocking(move || {
                    crate::app_identity::conclude(
                        state.paths(),
                        &app,
                        crate::plugin_records::production_verifier(),
                        &crate::app_identity::presence::System,
                        peer.as_deref(),
                        &redeemed,
                    )
                })
                .await
                .map_err(|error| refused(error.to_string()))?,
                Err(reason) => Err(reason),
            };
            Ok(to_value(&crate::app_identity::answer(outcome)))
        }));
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `workspaces.root` has one route: `config.set` of it moves the folders through the same
    /// `move_workspaces` that `workspaces.move` calls, so a refused place is refused with the
    /// same message both ways.
    #[test]
    fn the_working_folders_place_is_checked_the_same_through_both_routes() {
        let home = tempfile::tempdir().unwrap();
        let state = crate::DaemonState::new(
            imperium_config::Paths::under(home.path()),
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap(),
            None,
        );
        for place in ["relative/folder", "."] {
            let through_move = state.move_workspaces(place).unwrap_err();
            let through_set = crate::config::set(
                &state,
                ConfigSetParams {
                    key: crate::state::WORKSPACES_ROOT_SETTING.into(),
                    value: Value::String(place.into()),
                },
            )
            .unwrap_err();
            assert_eq!(through_set.message, through_move, "{place}");
        }
    }

    #[test]
    fn the_terminal_setting_gate_is_the_grant_check_and_nothing_else() {
        let verdict =
            |paired, peer, grant| terminal_setting_verdict(paired, peer, move |_, _| grant);
        assert!(verdict(false, Some((1, 0)), true).is_ok());
        for refused in [
            verdict(false, Some((1, 0)), false),
            verdict(false, None, true),
            verdict(true, Some((1, 0)), true),
        ] {
            assert_eq!(refused.unwrap_err().code, codes::FORBIDDEN);
        }
        // The grant check is not asked for a connection that is off the local socket.
        assert!(terminal_setting_verdict(false, None, |_, _| panic!("asked")).is_err());
    }

    #[test]
    fn a_gated_method_takes_an_object() {
        assert!(require_object(Some(&json!({"key": "a"})), "config.set").is_ok());
        for params in [None, Some(json!(["terminal.shell", []])), Some(json!("x"))] {
            let error = require_object(params.as_ref(), "config.set").unwrap_err();
            assert_eq!(error.code, codes::INVALID_PARAMS);
        }
        assert!(is_terminal_setting("terminal") && is_terminal_setting("terminal.shell"));
        assert!(!is_terminal_setting("terminals") && !is_terminal_setting("pets.fidget"));
    }

    /// Every key of the settings table is classified on purpose: a user-only root, one of the
    /// two groups (`limits`, `hardware`) the floor only asks about, or named as one an agent may set, never none. So a
    /// setting added later that nobody classified is caught here (and is the user's until then),
    /// and a name in the agents' list that is no setting any more is dropped.
    #[test]
    fn every_setting_is_user_only_or_named_as_the_agents() {
        use imperium_policy::settings::{
            AGENT_SETTABLE, agent_settable, user_only, user_only_class,
        };
        for def in imperium_config::SETTINGS {
            let key = def.key;
            let asked_about = key.starts_with("limits.")
                || key.starts_with("hardware.")
                || key.starts_with("escalation.");
            assert!(
                user_only_class(key) || asked_about || AGENT_SETTABLE.contains(&key),
                "{key} is in neither list: classify it in imperium-policy's settings.rs"
            );
            assert_eq!(user_only(key), !agent_settable(key), "{key}");
        }
        for key in AGENT_SETTABLE {
            assert!(
                imperium_config::SETTINGS.iter().any(|def| def.key == *key),
                "{key} is no setting"
            );
        }
        // What the other gates already kept to the user stays the user's.
        for group in super::access::ACCESS_SETTINGS
            .iter()
            .chain(super::access::WIDENING_SETTINGS)
        {
            assert!(user_only(group), "{group}");
        }
        for def in imperium_config::SETTINGS {
            let held_back = super::access::user_only_setting(def.key)
                || super::access::widening_setting(def.key)
                || imperium_policy::permissions::user_only_setting(def.key)
                || is_terminal_setting(def.key);
            assert!(!held_back || user_only(def.key), "{}", def.key);
        }
    }
}
