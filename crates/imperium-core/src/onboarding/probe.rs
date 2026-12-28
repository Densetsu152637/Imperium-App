use super::*;

/// `models.test`.
pub(crate) async fn test_model(
    state: Arc<DaemonState>,
    params: ModelTestParams,
    may_retry: bool,
) -> Result<ModelTestResult, ErrorObject> {
    let spec = spec_of(&state, &params.model)?;
    // A test loads the model: with local models off nothing local starts, not even for a test.
    if state.settings().models.local_off_for(&spec) {
        return Err(invalid(format!(
            "{spec} is a local model and local models are off; turn them on first (models.local.enabled, or the desktop app's Local models page)"
        )));
    }
    let resolved = state
        .resolve_model(Some(&spec))
        .map_err(|error| invalid(error.to_string()))?;
    let prompt = params
        .prompt
        .filter(|prompt| !prompt.trim().is_empty())
        .unwrap_or_else(|| TEST_PROMPT.to_string());
    if resolved.kind == imperium_config::IMPERIUM_KIND {
        // A test call would bypass the client that numbers and settles its calls, and it is a
        // charged call: an Imperium Cloud model is tried by using it.
        let mut result = blank_test(spec);
        result.message = Some(
            "Imperium Cloud models are not test-called here, since every call is charged; start a session on the model instead"
                .into(),
        );
        return Ok(result);
    }
    let mut result = blank_test(spec.clone());
    let started = Instant::now();
    let mut body = json!({
        "model": resolved.model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": TEST_MAX_TOKENS,
        "stream": false,
    });
    let mut lease = None;
    let (base_url, api_key) = if resolved.local {
        match lease_local(&state, &resolved, &mut body, &mut result, may_retry).await {
            Some((held_lease, base)) => {
                lease = Some(held_lease);
                (base, None)
            }
            None => return Ok(result),
        }
    } else {
        (
            resolved.endpoint.base_url.clone(),
            resolved.endpoint.api_key.clone(),
        )
    };
    result.load_seconds = started.elapsed().as_secs_f64();
    let sent = Instant::now();
    let reporter = lease
        .as_ref()
        .and_then(|(_, held)| held.failure_reporter.as_ref());
    let Some(answer) = post_test(&base_url, api_key, &body, &mut result, sent, reporter).await
    else {
        return Ok(result);
    };
    result.tokens_per_s = answer.tokens_per_s.or_else(|| {
        (answer.completion_tokens > 0 && result.seconds > 0.0)
            .then(|| f64::from(answer.completion_tokens) / result.seconds)
    });
    if let Some((supervisor, held)) = lease {
        supervisor.record_throughput(
            &resolved.model,
            u64::from(answer.completion_tokens),
            sent.elapsed(),
        );
        drop(held);
    }
    result.ok = !answer.reply.is_empty();
    if !result.ok {
        result.message = Some("the model answered with an empty reply".into());
    }
    result.reply = answer.reply;
    result.completion_tokens = answer.completion_tokens;
    Ok(result)
}

/// Posts the test prompt and reads the reply; `None` with `result.message` saying why not.
async fn post_test(
    base_url: &str,
    api_key: Option<String>,
    body: &Value,
    result: &mut ModelTestResult,
    sent: Instant,
    reporter: Option<&imperium_api::LocalFailureReporter>,
) -> Option<Answer> {
    let http = reqwest::Client::new();
    let mut request = http
        .post(format!(
            "{}/chat/completions",
            base_url.trim_end_matches('/')
        ))
        .json(body)
        .timeout(TEST_TIMEOUT);
    if let Some(key) = api_key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await;
    result.seconds = sent.elapsed().as_secs_f64();
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            result.message = Some(format!("the request failed: {error}"));
            return None;
        }
    };
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let recovery = reporter
            .filter(|_| status.is_server_error())
            .and_then(|report| report(&text));
        result.message = Some(recovery.unwrap_or_else(|| {
            let detail: String = text.chars().take(300).collect();
            format!("the server answered {status}: {detail}")
        }));
        return None;
    }
    let answer = match serde_json::from_str::<Value>(&text) {
        Ok(body) => read_answer(&body),
        Err(error) => {
            result.message = Some(format!("the reply was not JSON: {error}"));
            return None;
        }
    };
    Some(answer)
}

/// A `models.test` result with nothing measured yet.
fn blank_test(model: String) -> ModelTestResult {
    ModelTestResult {
        model,
        ok: false,
        reply: String::new(),
        message: None,
        load_seconds: 0.0,
        seconds: 0.0,
        completion_tokens: 0,
        tokens_per_s: None,
    }
}

/// Loads the local model for a test: the lease and the server's base URL, or `None` with
/// `result.message` saying why not.
async fn lease_local(
    state: &DaemonState,
    resolved: &imperium_engine::ResolvedModel,
    body: &mut Value,
    result: &mut ModelTestResult,
    may_retry: bool,
) -> Option<(
    (
        Arc<imperium_local::supervisor::Supervisor>,
        imperium_api::LocalLease,
    ),
    String,
)> {
    let Some(local) = state.local_runtime() else {
        result.message = Some("no local models are set up; add a model folder first".into());
        return None;
    };
    let supervisor = Arc::clone(&local.supervisor);
    let request = LocalRequest {
        prompt_tokens: Some(64),
        ..LocalRequest::default()
    };
    let acquire = async {
        if may_retry {
            supervisor.acquire_for_test(&resolved.model, request).await
        } else {
            supervisor
                .acquire_with(&resolved.model, "models.test", request)
                .await
        }
    };
    let acquired = tokio::time::timeout(TEST_TIMEOUT, acquire).await;
    let held = match acquired {
        Err(_) => {
            result.message = Some(format!(
                "the model did not load within {} s",
                TEST_TIMEOUT.as_secs()
            ));
            return None;
        }
        Ok(Err(error)) => {
            result.message = Some(format!("the model could not be loaded: {error}"));
            return None;
        }
        Ok(Ok(held)) => held,
    };
    if let Some(cap) = held.max_tokens {
        body["max_tokens"] = json!(cap.clamp(1, TEST_MAX_TOKENS));
    }
    if resolved.kind == "llamacpp" {
        if let Some(slot) = held.slot {
            body["id_slot"] = json!(slot);
        }
        // A thinking model answers at once instead of spending the test's tokens on
        // reasoning (templates without the switch ignore it).
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
    let base = held.base_url.clone();
    Some(((supervisor, held), base))
}

/// The hardware the local runtime planned against, or a fresh probe when it is not running.
pub(crate) async fn hardware(state: &DaemonState) -> Hardware {
    if let Some(local) = state.local_runtime() {
        return local.hardware().clone();
    }
    let settings = state.settings().hardware.clone();
    tokio::task::spawn_blocking(move || probe(&settings))
        .await
        .unwrap_or_else(|_| probe(&imperium_config::HardwareSettings::default()))
}

/// The runtime's check (probed when the resolution has none) and whether a chosen
/// `llama-server` takes every flag Imperium passes.
async fn checked(
    resolved: &Resolved,
    hardware: &Hardware,
    suggested: &str,
) -> (imperium_local::runtime_check::RuntimeCheck, bool) {
    let server = &resolved.server;
    let check = match resolved.check.clone() {
        Some(check) => check,
        None => {
            let outcome = runtime_check::probe(server).await;
            runtime_check::explain(
                server,
                &outcome,
                hardware,
                has_cuda_backend(server),
                suggested,
            )
        }
    };
    let flags_ok = if resolved.source == "custom" && check.runs {
        runtime_check::missing_flags(server)
            .await
            .is_none_or(|missing| missing.is_empty())
    } else {
        true
    };
    (check, flags_ok)
}

/// The devices the runtime sees, for `runtime.status`.
fn runtime_devices(check: &imperium_local::runtime_check::RuntimeCheck) -> Vec<RuntimeDevice> {
    check
        .devices
        .iter()
        .map(|device| RuntimeDevice {
            id: device.id.clone(),
            description: device.description.clone(),
            gpu: device.is_gpu(),
        })
        .collect()
}

/// `runtime.status`.
pub(crate) async fn runtime_status(state: Arc<DaemonState>) -> RuntimeStatusResult {
    let settings = state.settings();
    let llamacpp = &settings.runtime.llamacpp;
    let hardware = hardware(&state).await;
    let suggested = pack_for(&llamacpp.backend, &hardware);
    let home = home_dir();
    let resolved = resolve(llamacpp, &state.runtime_roots(), &hardware, home.as_deref()).await;
    // A runtime installed or found since the local runtime chose its server is used from now
    // on, such as one `imperium runtime install` put in place.
    if let Some(local) = state.local_runtime()
        && local.server() != (resolved.label(), resolved.server.clone())
    {
        local.set_server(resolved.label(), resolved.server.clone());
    }
    let server = resolved.server.clone();
    let (check, flags_ok) = checked(&resolved, &hardware, &suggested).await;
    // With the models this build is too old for, and the update that runs them.
    state.check_runtime_support().await;
    let check = check.with_unsupported(
        &state
            .local_runtime()
            .map(|local| local.supervisor.unsupported())
            .unwrap_or_default(),
    );
    let (kind, _, update) =
        crate::llama_runtime::offer(&state, &resolved, check.version.as_deref(), flags_ok);
    let device_ids: Vec<(String, bool)> = check
        .devices
        .iter()
        .map(|device| (device.id.clone(), device.is_gpu()))
        .collect();
    let backend = crate::llama_runtime::backend_label(&resolved, &device_ids);
    let build = build_number(check.version.as_deref());
    // While local models are off nothing about the runtime is checked, offered or installed.
    let local_on = settings.models.local.enabled;
    let cached = if local_on {
        read_cache(state.data_dir())
    } else {
        None
    };
    let current = build.or_else(|| {
        state
            .runtime_roots()
            .installed_ref(&server)
            .as_deref()
            .and_then(ref_build)
    });
    let update_check = local_on.then(|| {
        crate::llama_runtime::describe(
            &state,
            &resolved,
            current,
            &hardware,
            cached.as_ref(),
            llamacpp.check_updates,
        )
    });
    let offers = if local_on {
        download_offers(&state, &resolved, &hardware, cached.as_ref())
    } else {
        Vec::new()
    };
    // Unverified downloads are listed last and only run once the user picks one.
    let candidates = find_existing(home.as_deref())
        .into_iter()
        .chain(find_unverified(home.as_deref()))
        .filter(|candidate| candidate != &server)
        .map(|candidate| candidate.display().to_string())
        .collect();
    let devices = runtime_devices(&check);
    RuntimeStatusResult {
        source: resolved.source.into(),
        pack: resolved.pack,
        suggested_pack: suggested,
        server_path: server.display().to_string(),
        installed: server.is_file(),
        runs: check.runs,
        version: check.version,
        devices,
        gpu_visible: check.gpu_visible,
        problem: check.problem,
        summary: check.summary,
        llama_cpp_ref: llama_cpp_ref().into(),
        candidates,
        install: state
            .runtime_install
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
        backend,
        auto_install: llamacpp.auto_install,
        build,
        pinned_build: pinned_build(),
        install_kind: kind.name().into(),
        update,
        update_job: state
            .runtime_update
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
        update_check,
        offers,
    }
}

/// The downloads on offer, none started: llama.cpp when local models are on and no usable
/// runtime is there (the size comes from the last check of the latest release, when there is
/// one), and vLLM when a vLLM model folder is listed and no vLLM is set up. Each waits for the
/// user's yes.
pub(super) fn download_offers(
    state: &DaemonState,
    resolved: &Resolved,
    hardware: &Hardware,
    checked: Option<&Checked>,
) -> Vec<RuntimeDownloadOffer> {
    let mut offers = Vec::new();
    let packs = install_packs(state, hardware);
    let why = match crate::llama_runtime::decide(state, resolved, hardware) {
        AutoInstall::Keep => None,
        AutoInstall::Missing => Some("No llama.cpp runtime is installed.".to_string()),
        AutoInstall::CpuOnly => Some(
            "The llama-server found here runs on the CPU only, and this computer has a GPU."
                .to_string(),
        ),
        AutoInstall::Outdated => Some(format!(
            "Imperium's llama.cpp build is older than {}.",
            llama_cpp_ref()
        )),
    };
    if let Some(why) = why {
        let bytes = checked
            .and_then(|checked| plan(&checked.release, &packs, GITHUB_API).ok())
            .map(|planned| planned.bytes);
        offers.push(RuntimeDownloadOffer {
            runtime: "llamacpp".into(),
            source: SOURCE.into(),
            message: format!(
                "{why} Imperium can download llama.cpp's latest release for this computer ({}) \
                 from {SOURCE}, verified against its SHA-256 checksums, and use it. Nothing is \
                 downloaded until you approve it.",
                packs[0]
            ),
            bytes,
            command: "imperium runtime install".into(),
        });
    }
    offers.extend(vllm_offer(state));
    offers
}

/// vLLM is on offer when a Hugging Face model folder (`vllm:<id>`) is listed and neither a
/// `runtime.vllm.command` nor the managed environment is there. Setting it up is
/// `imperium runtime vllm setup`, which shows what it needs and asks first.
pub(super) fn vllm_offer(state: &DaemonState) -> Option<RuntimeDownloadOffer> {
    if !state.settings().runtime.vllm.command.trim().is_empty()
        || imperium_local::vllm_env::managed(state.data_dir()).is_some()
    {
        return None;
    }
    let needed = state
        .local_models()
        .models
        .iter()
        .any(|row| row.runtime == "vllm");
    needed.then(|| RuntimeDownloadOffer {
        runtime: "vllm".into(),
        source: "pypi.org (vLLM, installed with uv) or Docker Hub".into(),
        message:
            "A model folder needs vLLM, which is not set up. Imperium can create its own vLLM \
                  environment (about 10 to 15 GiB, on Linux or WSL2 with an NVIDIA GPU); the \
                  command shows the requirements and asks before downloading anything. Nothing is \
                  downloaded until you approve it."
                .into(),
        bytes: None,
        command: if cfg!(windows) {
            "imperium runtime vllm setup --wsl".into()
        } else {
            "imperium runtime vllm setup".into()
        },
    })
}
