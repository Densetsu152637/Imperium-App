use super::*;

/// Applies a setting `config.set` just saved, for the settings this module applies live
/// (`models.default`, `models.folders`, `runtime.llamacpp.custom_path`, `policy.personality`,
/// `policy.voice_strength`, the search provider and `web.local.*`); others are left for a restart. New folders are scanned in the
/// background.
pub(crate) fn apply_setting(state: &DaemonState, key: &str) {
    let applied = match key {
        "models.default" => apply_saved(state, |next, fresh| {
            next.models.default.clone_from(&fresh.models.default);
        }),
        // What `projects.trust` and `projects.untrust` save: the next read asks for consent
        // against it, and the next trust adds to it.
        "mcp.trusted_projects" => apply_saved(state, |next, fresh| {
            next.mcp
                .trusted_projects
                .clone_from(&fresh.mcp.trusted_projects);
        }),
        "models.folders" => apply_saved(state, |next, fresh| {
            next.models.folders.clone_from(&fresh.models.folders);
            next.models.local.enabled = fresh.models.local.enabled;
        }),
        // Routing, selection and the listings read it at once; models are not started or
        // stopped here (turning it off stops new use; a loaded model is unloaded when idle).
        "models.local.tuned_profiles" => {
            let applied = apply_saved(state, |next, fresh| {
                next.models.local.tuned_profiles = fresh.models.local.tuned_profiles;
            });
            if let Some(local) = state.local_runtime() {
                local.apply_model_settings(&state.settings());
            }
            applied
        }
        "models.local.enabled" => apply_saved(state, |next, fresh| {
            next.models.local.enabled = fresh.models.local.enabled;
        }),
        // Read when a session starts, so new sessions use it at once.
        "policy.personality" | "policy.voice_strength" => apply_saved(state, |next, fresh| {
            next.policy.clone_from(&fresh.policy);
        }),
        // Read when a session is created and by `harnesses.list`, so new sessions and the
        // desktop's profile picker use them at once; a running session keeps its pinned harness.
        "ratio.enabled" => apply_saved(state, |next, fresh| {
            next.ratio.enabled = fresh.ratio.enabled;
        }),
        "harness.select" | "profile.select" => apply_saved(state, |next, fresh| {
            next.harness.select.clone_from(&fresh.harness.select);
        }),
        // Read when a session is created, so new sessions use it at once; a running session
        // keeps what it started with.
        "harness.code_mode" => apply_saved(state, |next, fresh| {
            next.harness.code_mode = fresh.harness.code_mode;
        }),
        // Read when a session's tools are built, so new sessions use it at once.
        "web.search" => apply_saved(state, |next, fresh| {
            next.web.search.clone_from(&fresh.web.search);
        }),
        "web.search_fallback" => apply_saved(state, |next, fresh| {
            next.web
                .search_fallback
                .clone_from(&fresh.web.search_fallback);
        }),
        // The next search starts the server again with them.
        key if key.starts_with("web.local.") => apply_saved(state, |next, fresh| {
            next.web.local.clone_from(&fresh.web.local);
        })
        .map(|()| state.local_search_settings_changed()),
        "runtime.llamacpp.custom_path" => apply_saved(state, |next, fresh| {
            next.runtime
                .llamacpp
                .custom_path
                .clone_from(&fresh.runtime.llamacpp.custom_path);
        })
        .map(|()| apply_server(state)),
        key if crate::openai::is_api_setting(key) => {
            apply_saved(state, |next, fresh| next.api.clone_from(&fresh.api))
                .map(|()| crate::openai::reconcile_later(state))
        }
        _ => return,
    };
    if let Err(error) = applied {
        tracing::warn!(%key, error = %error.message, "the saved setting could not be applied");
        return;
    }
    if key == "models.folders"
        && let Some(state) = state.this()
        && tokio::runtime::Handle::try_current().is_ok()
    {
        tokio::task::spawn_blocking(move || state.rescan_local_models());
    }
}

/// Points the running local runtime at the `llama-server` the live settings name.
pub(crate) fn apply_server(state: &DaemonState) {
    if let Some(local) = state.local_runtime() {
        local.use_server(state.paths(), &state.settings());
    }
}

/// `runtime.set_server`.
pub(crate) async fn set_server(
    state: Arc<DaemonState>,
    params: RuntimeSetServerParams,
) -> Result<RuntimeStatusResult, ErrorObject> {
    if let Some(build) = params.build.as_deref() {
        if params
            .path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty())
        {
            return Err(invalid(
                "name a llama-server path or an installed build, not both",
            ));
        }
        // A rollback (or going forward again) to a build already installed: nothing is
        // downloaded. The daemon switches `active.json` itself, after the caller was found to be
        // the user's own, and goes back to the installed runtime so that build is the one used.
        // Only the user's own builds switch here; the machine-wide install needs an
        // administrator and, while it is installed, is the one used unless the user prefers
        // their own builds (`runtime.llamacpp.prefer_user_build`).
        let roots = state.runtime_roots();
        if let Some(shared) = roots.readable_shared()
            && !imperium_local::runtime::installed_refs(shared).is_empty()
            && !state.settings().runtime.llamacpp.prefer_user_build
        {
            return Err(invalid(format!(
                "llama.cpp is installed machine-wide in {} and is the build used; switching \
                 builds changes only this user's own installs, so turn on \
                 runtime.llamacpp.prefer_user_build first, or install the build you want",
                imperium_local::runtime::releases_root(shared).display()
            )));
        }
        let data_dir = state.data_dir().to_path_buf();
        let build = build.to_string();
        tokio::task::spawn_blocking(move || imperium_local::runtime::use_build(&data_dir, &build))
            .await
            .map_err(|error| invalid(error.to_string()))?
            .map_err(invalid)?;
    }
    let value = match params.path.as_deref().map(str::trim) {
        None | Some("") => Value::Null,
        // Checked as `config.set` checks it (`imperium_config::check_llama_server`), when
        // `save` writes it.
        Some(path) => {
            let path = PathBuf::from(path);
            Value::String(path.display().to_string())
        }
    };
    save(
        &state,
        "runtime.llamacpp.custom_path",
        &value,
        |next, fresh| {
            next.runtime
                .llamacpp
                .custom_path
                .clone_from(&fresh.runtime.llamacpp.custom_path);
        },
    )?;
    apply_server(&state);
    Ok(runtime_status(state).await)
}

/// Points `runtime.llamacpp.custom_path` at `server`, a build an update installed beside the
/// user's own folder, and applies it to the running daemon.
pub(crate) fn use_custom_server(state: &DaemonState, server: &Path) -> Result<(), ErrorObject> {
    let value = Value::String(server.display().to_string());
    save(
        state,
        "runtime.llamacpp.custom_path",
        &value,
        |next, fresh| {
            next.runtime
                .llamacpp
                .custom_path
                .clone_from(&fresh.runtime.llamacpp.custom_path);
        },
    )?;
    apply_server(state);
    Ok(())
}

/// Starts a job in the install slot (`runtime.install` and `runtime.update` share it): the new
/// job, or the one already running.
pub(crate) fn begin_job(
    state: &DaemonState,
    pack: &str,
) -> Result<RuntimeInstallJob, RuntimeInstallJob> {
    let job = {
        let mut slot = state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = slot.as_ref().filter(|job| job.state == "running") {
            return Err(running.clone());
        }
        let job = RuntimeInstallJob {
            pack: pack.to_string(),
            state: "running".into(),
            done_bytes: 0,
            total_bytes: 0,
            message: None,
        };
        *slot = Some(job.clone());
        job
    };
    state.announce(RUNTIME_INSTALL_PROGRESS, &job);
    Ok(job)
}

/// A progress callback for an installation: it announces the job's bytes at most every
/// [`PROGRESS_INTERVAL`].
pub(crate) fn job_progress(state: Arc<DaemonState>) -> impl Fn(&str, u64, u64) + Send + Sync {
    let last = std::sync::Mutex::new(
        Instant::now()
            .checked_sub(PROGRESS_INTERVAL)
            .unwrap_or_else(Instant::now),
    );
    move |installing: &str, done: u64, total: u64| {
        let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
        if last.elapsed() < PROGRESS_INTERVAL && done != 0 {
            return;
        }
        *last = Instant::now();
        update_install(&state, |job| {
            installing.clone_into(&mut job.pack);
            job.done_bytes = done;
            job.total_bytes = total;
        });
    }
}

/// Ends the running job: done with `message` (where the server is), or failed with the reason.
pub(crate) fn finish_job(state: &DaemonState, ok: bool, message: String) {
    update_install(state, |job| {
        job.state = if ok { "done" } else { "failed" }.into();
        if ok {
            job.done_bytes = job.total_bytes.max(job.done_bytes);
        }
        job.message = Some(message);
    });
}

pub(super) fn update_install(state: &DaemonState, change: impl FnOnce(&mut RuntimeInstallJob)) {
    let job = {
        let mut slot = state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(job) = slot.as_mut() else {
            return;
        };
        change(job);
        job.clone()
    };
    state.announce(RUNTIME_INSTALL_PROGRESS, job);
}

/// `runtime.install`: starts installing llama.cpp's build for this machine (or for
/// `runtime.llamacpp.backend`) from the GitHub release the user approved (`approved`, a tag),
/// falling back to the next build when one does not run here, unless an installation is
/// running. When the latest release is no longer the one approved, nothing is downloaded.
pub(crate) async fn install_runtime(
    state: Arc<DaemonState>,
    approved: String,
    pack: Option<String>,
    rollback: bool,
    exact: bool,
) -> Result<RuntimeInstallJob, ErrorObject> {
    require_local_on(&state, "installing the llama.cpp runtime")?;
    if !valid_ref(&approved) {
        return Err(invalid(
            "name the release you approved, such as b12900 (runtime.check_update shows it)",
        ));
    }
    // A build is a folder name under `<data>/runtimes`: only `[a-z0-9-]`, never a path.
    if let Some(pack) = &pack
        && !valid_pack(pack)
    {
        return Err(invalid(format!(
            "{pack} is not a llama.cpp build such as windows-x64-vulkan"
        )));
    }
    let hardware = hardware(&state).await;
    let packs = match pack {
        Some(pack) => vec![pack],
        None => install_packs(&state, &hardware),
    };
    let pack = packs[0].clone();
    let job = {
        let mut slot = state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = slot.as_ref().filter(|job| job.state == "running") {
            return Ok(running.clone());
        }
        let job = RuntimeInstallJob {
            pack: pack.clone(),
            state: "running".into(),
            done_bytes: 0,
            total_bytes: 0,
            message: None,
        };
        *slot = Some(job.clone());
        job
    };
    state.announce(RUNTIME_INSTALL_PROGRESS, &job);
    tokio::spawn(run_install(
        Arc::clone(&state),
        approved,
        packs,
        pack,
        hardware,
        rollback,
        exact,
    ));
    Ok(job)
}

/// The install job's task: downloads and installs the approved release, reporting progress
/// through the job and ending it `done` or `failed`.
async fn run_install(
    state: Arc<DaemonState>,
    approved: String,
    packs: Vec<String>,
    pack: String,
    hardware: Hardware,
    rollback: bool,
    exact: bool,
) {
    let last = std::sync::Mutex::new(
        Instant::now()
            .checked_sub(PROGRESS_INTERVAL)
            .unwrap_or_else(Instant::now),
    );
    let progress = |installing: &str, done: u64, total: u64| {
        let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
        if last.elapsed() < PROGRESS_INTERVAL && done != 0 {
            return;
        }
        *last = Instant::now();
        update_install(&state, |job| {
            installing.clone_into(&mut job.pack);
            job.done_bytes = done;
            job.total_bytes = total;
        });
    };
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default();
    let fetched = if exact {
        fetch_exact(&http, GITHUB_API, &approved).await
    } else {
        fetch_approved(&http, GITHUB_API, &approved).await
    };
    let result = match fetched {
        Ok(release) => {
            // Machine-wide after one administrator prompt, else for this user only; a
            // release older than the machine-wide build only when the user asked to roll
            // it back.
            install_for_machine(
                &http,
                &release,
                &state.runtime_roots(),
                &packs,
                &smoke_test(&hardware, false),
                &progress,
                ELEVATE_WITH_HELPER,
                rollback,
            )
            .await
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(placed) => {
            let installed = &placed.installed;
            tracing::info!(
                pack = %installed.pack,
                release = %installed.release,
                server = %installed.server.display(),
                machine_wide = placed.shared,
                skipped = ?installed.skipped,
                "llama.cpp runtime installed"
            );
            // New loads use it from now on (switched to where it was installed); the
            // build used before stays for rollback and no more than two are kept.
            apply_server(&state);
            update_install(&state, |job| {
                job.state = "done".into();
                job.pack.clone_from(&installed.pack);
                job.done_bytes = job.total_bytes.max(job.done_bytes);
                job.message = Some(format!("{}; {}", installed.server.display(), placed.note));
            });
        }
        Err(error) => {
            tracing::warn!(%pack, %error, "runtime pack installation failed");
            let hint = if packs.iter().all(|pack| !pack.ends_with("-cpu")) {
                "; on a machine with a GPU only GPU builds are installed (what the \
                 approval showed): set runtime.llamacpp.backend to cpu to install the CPU \
                 build instead"
            } else {
                ""
            };
            update_install(&state, |job| {
                job.state = "failed".into();
                job.message = Some(format!("{error}{hint}"));
            });
        }
    }
}

/// Whether `pack` can name a build (`linux-x64-cuda12`): lowercase letters, digits and inner
/// dashes, so nothing else is ever joined onto a path.
pub(super) fn valid_pack(pack: &str) -> bool {
    !pack.is_empty()
        && pack.len() <= 64
        && !pack.starts_with('-')
        && !pack.ends_with('-')
        && pack
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// The builds `runtime.install` tries, and the plan the app shows before it asks, the same
/// list as an update's: best first, and without the CPU build on a machine with a GPU, so what
/// downloads is what was shown (the CPU build is installed there only by choosing
/// `runtime.llamacpp.backend = "cpu"`).
pub(crate) fn install_packs(state: &DaemonState, hardware: &Hardware) -> Vec<String> {
    update_packs(&state.settings().runtime.llamacpp.backend, hardware)
}
