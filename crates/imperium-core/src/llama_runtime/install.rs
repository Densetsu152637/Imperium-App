use super::*;

/// How often a load waiting for an installation looks whether it has finished.
pub(super) const INSTALL_POLL: Duration = Duration::from_millis(500);
/// How long a package manager's upgrade may take.
pub(super) const UPDATE_TIMEOUT: Duration = Duration::from_secs(900);
/// Lines of a package manager's output kept for the panel.
pub(super) const OUTPUT_LINES: usize = 40;

/// What the launcher asks the daemon before and after a llama.cpp model loads.
#[derive(Debug)]
pub(crate) struct Hooks {
    state: Weak<DaemonState>,
    /// Whether a load with a server present has already looked for a better build this run.
    checked: AtomicBool,
}

impl Hooks {
    pub(crate) fn new(state: &Arc<DaemonState>) -> Arc<Self> {
        Arc::new(Hooks {
            state: Arc::downgrade(state),
            checked: AtomicBool::new(false),
        })
    }
}

impl RuntimeHooks for Hooks {
    fn ensure(
        &self,
        program: PathBuf,
        present: bool,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<PathBuf, String>> + Send>> {
        let state = self.state.upgrade();
        let first_check = present && !self.checked.swap(true, Ordering::SeqCst);
        Box::pin(async move {
            let Some(state) = state else {
                return Ok(program);
            };
            if present {
                // The server there serves this load; a package manager's upgrade may follow
                // for later loads when the user chose `update_external = "auto"`.
                if first_check {
                    tokio::spawn(improve(state));
                }
                return Ok(program);
            }
            install_missing(state, program).await
        })
    }

    fn started(&self, program: &Path) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let data_dir = state.data_dir().to_path_buf();
        if installed_ref(&data_dir, program).as_deref() == Some(llama_cpp_ref()) {
            // The pinned build has loaded a model: the earlier one kept as a fallback goes.
            tokio::task::spawn_blocking(move || remove_earlier_releases(&data_dir, true));
        }
    }
}

/// Whether an installation was already tried since the daemon started.
pub(super) fn install_tried(state: &DaemonState) -> bool {
    state
        .runtime_install
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

pub(super) fn install_running(state: &DaemonState) -> bool {
    state
        .runtime_install
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|job| job.state == "running")
}

/// The [`AutoInstall`] decision for what `resolve` chose.
pub(crate) fn decide(state: &DaemonState, resolved: &Resolved, hardware: &Hardware) -> AutoInstall {
    let settings = state.settings();
    // Nothing local installs while local models are off, not even to fix the runtime.
    if !settings.models.local.enabled {
        return AutoInstall::Keep;
    }
    let release = state.runtime_roots().installed_ref(&resolved.server);
    auto_install(
        &settings.runtime.llamacpp,
        resolved,
        release.as_deref(),
        hardware,
        install_tried(state),
    )
}

/// No `llama-server` is at `program`: uses one found since, or waits for the installation the
/// user approved (if one is running), so the load that asked goes ahead with it. Without one
/// the load fails and says how to approve the download: nothing is downloaded unasked.
pub(super) async fn install_missing(
    state: Arc<DaemonState>,
    program: PathBuf,
) -> Result<PathBuf, String> {
    let hardware = crate::onboarding::hardware(&state).await;
    let settings = state.settings();
    let resolved = resolve(
        &settings.runtime.llamacpp,
        &state.runtime_roots(),
        &hardware,
        home_dir().as_deref(),
    )
    .await;
    if resolved.server.is_file() {
        use_resolved(&state, &resolved);
        return Ok(resolved.server);
    }
    if !install_running(&state) {
        let failed = state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|job| job.state == "failed")
            .and_then(|job| job.message.clone());
        return Err(match failed {
            Some(why) => format!(
                "{} Installing llama.cpp's build failed: {why}",
                missing_runtime(&program)
            ),
            None => format!(
                "{} Imperium does not download llama.cpp without your approval: approve it on \
                 the Local models page, or run `imperium runtime install`.",
                missing_runtime(&program)
            ),
        });
    }
    while install_running(&state) {
        tokio::time::sleep(INSTALL_POLL).await;
    }
    let server = state
        .local_runtime()
        .map_or_else(|| program.clone(), |local| local.server().1);
    if server.is_file() {
        return Ok(server);
    }
    let why = state
        .runtime_install
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|job| job.message.clone())
        .unwrap_or_else(|| "no reason given".into());
    Err(format!(
        "{} Installing llama.cpp's build failed: {why}",
        missing_runtime(&program)
    ))
}

/// Points the local runtime at `resolved` when it uses something else.
pub(super) fn use_resolved(state: &DaemonState, resolved: &Resolved) {
    if let Some(local) = state.local_runtime()
        && local.server() != (resolved.label(), resolved.server.clone())
    {
        local.set_server(resolved.label(), resolved.server.clone());
    }
}

/// A server is there; in the background, runs a package manager's upgrade when
/// `update_external = "auto"` (the user's standing choice). Nothing is downloaded otherwise.
pub(super) async fn improve(state: Arc<DaemonState>) {
    if !state.settings().models.local.enabled {
        return;
    }
    let hardware = crate::onboarding::hardware(&state).await;
    let settings = state.settings();
    let resolved = resolve(
        &settings.runtime.llamacpp,
        &state.runtime_roots(),
        &hardware,
        home_dir().as_deref(),
    )
    .await;
    let version = resolved
        .check
        .as_ref()
        .and_then(|check| check.version.clone());
    let offer = offer(&state, &resolved, version.as_deref(), true);
    if let ExternalUpdate::Auto(_) = offer.1
        && let Err(error) = update_external(Arc::clone(&state)).await
    {
        tracing::info!(error = %error.message, "llama.cpp not updated by its package manager");
    }
}

/// How the server `resolved` names was installed.
pub(crate) fn kind(state: &DaemonState, resolved: &Resolved) -> InstallKind {
    if resolved.source == SOURCE_PACK
        || state
            .runtime_roots()
            .installed_ref(&resolved.server)
            .is_some()
    {
        return InstallKind::Managed;
    }
    // A link (Homebrew's in /usr/local/bin, winget's in Links) reads as where it points.
    let real = std::fs::canonicalize(&resolved.server).unwrap_or_else(|_| resolved.server.clone());
    let managed = state.data_dir().join("runtimes");
    let by_link = install_kind(&resolved.server, &managed);
    match install_kind(&real, &managed) {
        InstallKind::Other => by_link,
        kind => kind,
    }
}

/// The install kind of the server in use, its update decision, and the offer shown for it.
/// `flags_ok`: its `--help` lists every flag Imperium passes (or that is not known).
pub(crate) fn offer(
    state: &DaemonState,
    resolved: &Resolved,
    version: Option<&str>,
    flags_ok: bool,
) -> (InstallKind, ExternalUpdate, Option<RuntimeUpdateOffer>) {
    let kind = kind(state, resolved);
    let settings = state.settings();
    let pinned = pinned_build();
    let build = build_number(version);
    if kind == InstallKind::Managed {
        let release = state.runtime_roots().installed_ref(&resolved.server);
        // Older than the pinned release; a build newer than it (an update's) is not outdated.
        let outdated = resolved.server.is_file()
            && release.as_deref().is_some_and(|release| {
                matches!((ref_build(release), pinned_build()), (Some(build), Some(pinned)) if build < pinned)
            });
        let offer = outdated.then(|| RuntimeUpdateOffer {
            action: "managed".into(),
            command: None,
            message: format!(
                "Imperium's build of llama.cpp is older than {}. Choose Update to download the \
                 latest release (it asks first and keeps this build for rollback).",
                llama_cpp_ref()
            ),
        });
        return (kind, ExternalUpdate::None, offer);
    }
    if resolved.source != SOURCE_DETECTED && resolved.source != SOURCE_CUSTOM {
        return (kind, ExternalUpdate::None, None);
    }
    let decision = external_update(
        &kind,
        build,
        pinned,
        flags_ok,
        &settings.runtime.llamacpp.update_external,
        cfg!(windows),
    );
    let older = match (build, pinned) {
        (Some(build), Some(pinned)) if build < pinned => {
            format!("llama.cpp build {build} is older than {}", llama_cpp_ref())
        }
        _ => "This llama-server lacks flags Imperium passes".to_string(),
    };
    let offer = match &decision {
        ExternalUpdate::None => None,
        ExternalUpdate::Offer(command) | ExternalUpdate::Auto(command) => {
            Some(RuntimeUpdateOffer {
                action: "package_manager".into(),
                command: Some(command.join(" ")),
                message: format!("{older}. Update available through {}.", kind.name()),
            })
        }
        ExternalUpdate::UseManaged => Some(RuntimeUpdateOffer {
            action: "use_managed".into(),
            command: None,
            message: format!(
                "{older}. Imperium does not modify this folder; install Imperium's build to use \
                 it instead."
            ),
        }),
    };
    (kind, decision, offer)
}

/// Whether a model loaded with `server` is still running.
pub(super) fn loaded_from(state: &DaemonState, server: &Path) -> bool {
    let Some(local) = state.local_runtime() else {
        return false;
    };
    local.server().1 == server && state.local_models().models.iter().any(|row| row.loaded)
}

pub(super) fn set_job(state: &DaemonState, job: RuntimeUpdateJob) {
    *state
        .runtime_update
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(job.clone());
    state.announce(RUNTIME_UPDATE_PROGRESS, job);
}

/// `runtime.update_external`: runs the package manager's upgrade of the `llama-server` in use,
/// in the background, unless one is running, a model is loaded from that server, or no package
/// manager owns it.
pub(crate) async fn update_external(
    state: Arc<DaemonState>,
) -> Result<RuntimeUpdateJob, ErrorObject> {
    let invalid = |message: String| ErrorObject::new(codes::INVALID_PARAMS, message);
    crate::onboarding::require_local_on(&state, "updating the llama.cpp runtime")?;
    if let Some(running) = state
        .runtime_update
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .filter(|job| job.state == "running")
    {
        return Ok(running.clone());
    }
    let hardware = crate::onboarding::hardware(&state).await;
    let settings = state.settings();
    let resolved = resolve(
        &settings.runtime.llamacpp,
        &state.runtime_roots(),
        &hardware,
        home_dir().as_deref(),
    )
    .await;
    let server = resolved.server.clone();
    let kind = kind(&state, &resolved);
    let Some(command) = upgrade_command(&kind, cfg!(windows)) else {
        return Err(invalid(format!(
            "{} was not installed by a package manager Imperium can run (winget, scoop, \
             Chocolatey, Homebrew)",
            server.display()
        )));
    };
    if loaded_from(&state, &server) {
        return Err(invalid(
            "a model is loaded from this llama-server; update it once the local models are \
             unloaded"
                .into(),
        ));
    }
    let job = RuntimeUpdateJob {
        server_path: server.display().to_string(),
        command: command.join(" "),
        state: "running".into(),
        output: String::new(),
    };
    set_job(&state, job.clone());
    tracing::info!(command = %job.command, "updating llama.cpp with its package manager");
    let updating = Arc::clone(&state);
    let started = job.clone();
    tokio::spawn(async move {
        let state = updating;
        let (ok, output) = run(&command).await;
        if ok {
            crate::onboarding::apply_server(&state);
        }
        tracing::info!(ok, command = %started.command, "llama.cpp package-manager update ended");
        set_job(
            &state,
            RuntimeUpdateJob {
                state: if ok { "done" } else { "failed" }.into(),
                output,
                ..started
            },
        );
    });
    Ok(job)
}
