//! Starting the server for a model's chosen placement.

use super::*;
use crate::preflight;

impl Supervisor {
    /// Starts the server for `boot` with the placement the plan chose and the prompt cache sized
    /// from `cache_room`, and records the load as done; on failure says how long it took.
    pub(super) async fn boot_server(
        &self,
        boot: &Boot<'_>,
        launch: &ModelLaunch,
        mut placement: Placement,
        cache_room: Budget,
    ) -> Result<Booted, BootFailure> {
        let Boot {
            model,
            backend,
            drafting,
            served,
            cpu_pinned,
            ..
        } = *boot;
        // The prompt cache takes what the setting asks of the RAM left after the model, and
        // counts against the budget like the model does.
        let cache_ram_mb = if backend.slot_aware() {
            prompt_cache_mb(self.settings.cache_ram_mb, &placement, cache_room)
        } else {
            0
        };
        let cache_bytes = cache_ram_mb * MIB;
        placement.ram_bytes += cache_bytes;
        let mut draft_notice = drafting.notice().map(str::to_string);
        if let Some(notice) = &draft_notice {
            tracing::warn!(model = %model.id, notice, "the configured draft model is not used");
        }
        let mut spec = self.launch_spec(boot, launch, &placement, cache_ram_mb);
        self.announce_load(boot, launch, &placement, &spec);
        let started = Instant::now();
        let (launched, mut draft_dropped) = self
            .start_server(
                boot,
                &mut spec,
                &mut placement,
                cache_bytes,
                &mut draft_notice,
            )
            .await;
        let mut draft_used = spec
            .draft
            .as_ref()
            .and(drafting.draft())
            .map(|draft| draft.model.id.clone());
        let server: Arc<dyn Server> = match launched {
            Ok(server) => Arc::from(server),
            Err(error) => {
                return Err(BootFailure {
                    error,
                    seconds: started.elapsed().as_secs_f64(),
                });
            }
        };
        if draft_used.is_some()
            && let Some(reason) = self.draft_unused(model, drafting, &*server).await
        {
            draft_notice = Some(reason);
            draft_used = None;
            draft_dropped = true;
        }
        // A draft that is not loaded holds no memory: release what the plan reserved for it.
        if (draft_dropped || spec.draft.is_none())
            && let Some(draft) = drafting.draft()
        {
            release_draft(&mut placement, draft.memory(served.pool_tokens, cpu_pinned));
        }
        let seconds = started.elapsed().as_secs_f64();
        Ok(Booted {
            server,
            placement,
            cache_bytes,
            draft_used,
            draft_notice,
            seconds,
        })
    }

    pub(super) fn load_move(&self, boot: &Boot<'_>, launch: &ModelLaunch, booted: &Booted) -> Move {
        let restart = lock(&self.memory).restart_of(&boot.model.id);
        Move::done(boot.load_action(), boot.cause)
            .took(
                booted.seconds,
                booted.placement.vram_bytes + booted.placement.ram_bytes,
            )
            .detail(load_detail(
                boot.model,
                &booted.placement,
                (boot.served.pool_tokens, launch.pool_tokens),
                &booted.draft_used,
                &booted.draft_notice,
                restart,
                self.memory_factor(&boot.model.id, boot.cpu_pinned)
                    .reserve_bytes,
            ))
    }

    /// What `boot.model` is started with.
    fn launch_spec(
        &self,
        boot: &Boot<'_>,
        launch: &ModelLaunch,
        placement: &Placement,
        cache_ram_mb: u64,
    ) -> LaunchSpec {
        let Boot {
            model,
            backend,
            served,
            drafting,
            cpu_pinned,
            ..
        } = *boot;
        let files = self.slot_files.as_ref().filter(|_| backend.slot_aware());
        // The runtime's own arguments, then the model's, as the plan captured them: a settings
        // change while this loads marks the new server stale instead of half-applying.
        let mut extra_args = backend.extra_args();
        extra_args.extend(
            launch
                .extra_args
                .strip_prefix(self.settings.extra_args.as_slice())
                .unwrap_or(&launch.extra_args)
                .iter()
                .cloned(),
        );
        LaunchSpec {
            backend: Arc::clone(backend),
            format: model.format,
            gpu_memory_utilization: backend.gpu_memory_utilization(placement, self.budget()),
            draft: drafting.draft().map(|draft| DraftSpec {
                path: draft.model.path.clone(),
                max: draft.max,
                min: draft.min,
                gpu_layers: draft.gpu_layers,
            }),
            model_id: model.id.clone(),
            model_path: model.path.clone(),
            mmproj: model.mmproj.clone(),
            context: served.context,
            pool_tokens: served.pool_tokens,
            slots: launch.slots,
            gpu_layers: placement.gpu_layers,
            cpu_moe_layers: if cpu_pinned {
                0
            } else {
                placement.cpu_moe_layers
            },
            cpu_only: cpu_pinned,
            cache_type_k: launch.cache_type_k.clone(),
            cache_type_v: launch.cache_type_v.clone(),
            flash_attn: launch.flash_attn.clone(),
            cache_ram_mb,
            slot_save_path: files.map(|files| lock(files).dir().to_path_buf()),
            estimate_bytes: placement.required_bytes + cache_ram_mb * MIB,
            extra_args,
        }
    }

    /// Records whether the model's experts are split between the GPU and the CPU, and logs the
    /// load about to start.
    fn announce_load(
        &self,
        boot: &Boot<'_>,
        launch: &ModelLaunch,
        placement: &Placement,
        spec: &LaunchSpec,
    ) {
        let Boot {
            model,
            served,
            cpu_pinned,
            squeezed,
            ..
        } = *boot;
        {
            let mut split = lock(&self.experts_split);
            if spec.cpu_moe_layers > 0 {
                split.insert(model.id.clone());
            } else {
                split.remove(&model.id);
            }
        }
        tracing::info!(model = %model.id, gpu_layers = placement.gpu_layers, cpu_moe_layers = spec.cpu_moe_layers, cpu_pinned, slots = launch.slots, pool_tokens = served.pool_tokens, context = served.context, squeezed, cache_ram_mb = spec.cache_ram_mb, "loading local model");
        if launch.pool_clamped {
            tracing::warn!(model = %model.id, pool_tokens = launch.pool_tokens, "the model's fixed KV pool does not fit beside its weights on the GPU; it is cut to what fits so the layers stay on the GPU");
        }
        if !cpu_pinned && !placement.all_layers_on_gpu && self.budget().vram_bytes > 0 {
            tracing::warn!(model = %model.id, gpu_layers = placement.gpu_layers, "the model's weights do not fit on the GPU beside what is loaded; some layers run on the CPU");
        }
    }

    /// Starts the server for `spec`. A quick failure, such as the process exiting while it
    /// starts, is tried once more; one that ran out the launcher's time is not. With a draft, a
    /// second quick failure is tried once without it (the draft may be what the server
    /// refused); only if that start works is the draft held to blame and left out until the
    /// settings or models change (`draft_notice` says so, and the flag returned is set).
    async fn start_server(
        &self,
        boot: &Boot<'_>,
        spec: &mut LaunchSpec,
        placement: &mut Placement,
        cache_bytes: u64,
        draft_notice: &mut Option<String>,
    ) -> (Result<Box<dyn Server>, LaunchError>, bool) {
        let Boot {
            model,
            drafting,
            cpu_pinned,
            ..
        } = *boot;
        let mut launched = self.launch_once(boot, spec, placement, draft_notice).await;
        // A runtime that does not know the model's kind refuses it the same way again. With a
        // draft it may be the draft it does not know, which the start without it below tells.
        let refused = |error: &LaunchError| {
            error
                .exit_cause
                .as_deref()
                .is_some_and(|cause| preflight::need_in_failure(cause).is_some())
        };
        if let Err(error) = &launched
            && !error.timed_out
            && !failed_device(boot, error)
            && self.recovery_problem(&spec.model_id).is_none()
            && !refused(error)
            // Out of GPU memory, the same start fails again: a smaller plan is tried instead.
            && !(memory::out_of_memory(error) && self.may_plan_smaller(boot))
        {
            tracing::warn!(model = %model.id, %error, "could not start the model; trying once more");
            launched = self.launch_once(boot, spec, placement, draft_notice).await;
        }
        let mut draft_dropped = false;
        if let Err(error) = &launched
            && !error.timed_out
            && !failed_device(boot, error)
            && self.recovery_problem(&spec.model_id).is_none()
            && let Some(draft) = drafting.draft()
            && spec.draft.is_some()
        {
            let message = error.message.clone();
            tracing::warn!(model = %model.id, error = %message, draft = %draft.model.id, "could not start the model with its draft; trying without it");
            spec.draft = None;
            launched = self.launch_once(boot, spec, placement, draft_notice).await;
            if launched.is_ok() {
                let reason = speculative::skipped(
                    &draft.model.id,
                    &format!("the server did not start with it ({message})"),
                );
                lock(&self.draft_failed)
                    .insert(model.id.clone(), (draft.model.id.clone(), reason.clone()));
                *draft_notice = Some(reason);
                draft_dropped = true;
            }
        }
        // A restart that moved layers onto the GPU ([`Supervisor::rebalance_gpu`]) and that the
        // server refused (out of memory, say) goes back to the layers it ran with.
        let prior = lock(&self.rebalance).fallback.remove(&model.id);
        if let Err(error) = &launched
            && !error.timed_out
            && !failed_device(boot, error)
            && self.recovery_problem(&spec.model_id).is_none()
            && let Some(prior) = prior
            && !prior.all_layers_on_gpu
            && (placement.all_layers_on_gpu || prior.gpu_layers < placement.gpu_layers)
        {
            tracing::warn!(model = %model.id, error = %error, from_layers = layers_on_gpu(model, placement), to_layers = layers_on_gpu(model, &prior), "could not start the model with more layers on the GPU; it starts as it ran before");
            spec.gpu_layers = prior.gpu_layers;
            spec.cpu_moe_layers = if cpu_pinned { 0 } else { prior.cpu_moe_layers };
            *placement = Placement {
                ram_bytes: prior.ram_bytes + cache_bytes,
                ..prior
            };
            launched = self.launch_once(boot, spec, placement, draft_notice).await;
        }
        (launched, draft_dropped)
    }

    /// Observe each launch before the startup fallback can put it on the GPU again.
    async fn launch_once(
        &self,
        boot: &Boot<'_>,
        spec: &mut LaunchSpec,
        placement: &Placement,
        draft_notice: &mut Option<String>,
    ) -> Result<Box<dyn Server>, LaunchError> {
        if spec.draft.is_some()
            && let Some(draft) = boot.drafting.draft()
            && self.recovery_problem(&draft.model.id).is_some()
        {
            // Recheck at each actual start. A draft can have paused while the parent
            // waited for evictions or after a failed start.
            spec.draft = None;
            *draft_notice = Some(speculative::skipped(
                &draft.model.id,
                "automatic loading is paused",
            ));
        }
        let result = self.launcher.launch(spec).await;
        if result.as_ref().is_err_and(|error| error.unexplained_exit)
            && uses_gpu(spec.cpu_only, placement)
        {
            lock(&self.state).record_startup_exit(&spec.model_id);
        }
        result
    }

    /// llama-server survives a draft it cannot use (a vocabulary that does not match, a model
    /// that cannot roll its cache back): it logs the failure and runs without speculation. Asks
    /// the running server, and holds the draft to blame when it is not in use; returns why.
    async fn draft_unused(
        &self,
        model: &LocalModel,
        drafting: &Drafting,
        server: &dyn Server,
    ) -> Option<String> {
        let draft = drafting.draft()?;
        if server.speculating().await != Some(false) {
            return None;
        }
        let reason = speculative::skipped(
            &draft.model.id,
            "llama-server started without speculative decoding (the draft's vocabulary does \
             not match the model's, or the model cannot roll its cache back; see its log)",
        );
        tracing::warn!(model = %model.id, notice = %reason, "the draft model is not in use");
        lock(&self.draft_failed).insert(model.id.clone(), (draft.model.id.clone(), reason.clone()));
        Some(reason)
    }
}
