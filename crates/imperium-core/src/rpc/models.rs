use super::*;
use imperium_protocol::methods::{ModelCheckStep, ModelsCheck};
use imperium_protocol::methods::{
    RuntimeVllmRemove, RuntimeVllmSetup, RuntimeVllmStatus, RuntimeWhisperInstall,
    RuntimeWhisperInstallParams, RuntimeWhisperStatus, RuntimeWhisperUpdate,
};

impl Connection {
    /// The `models` methods: `None` for a method of another group.
    pub(super) fn dispatch_models(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            ModelUnload::NAME => call_later::<ModelUnload, _>(
                c.params.take(),
                c.later,
                |params: ModelUnloadParams| {
                    // Unloading stops a model other sessions may be using.
                    let admitted = self.user_only_widening(false, "unload a model");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        state
                            .unload_local_model(&params.model)
                            .await
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                        Ok(ModelUnloadResult { unloaded: true })
                    }
                },
            ),
            ModelList::NAME => call::<ModelList>(c.params.take(), |_: ModelListParams| {
                Ok(self.state.model_table())
            }),
            ModelConfig::NAME => call::<ModelConfig>(c.params.take(), |_: ModelConfigParams| {
                Ok(crate::model_config::config(&self.state))
            }),
            // A saved `extra_args` is a command-line tail the daemon starts a model server with
            // (models.toml): only a person's own process on the local socket may change it.
            ModelSetConfig::NAME
                if c.params.as_ref().is_some_and(|params| {
                    serde_json::from_value::<ModelSetConfigParams>(params.clone()).is_ok_and(
                        |params| {
                            !params.dry_run
                                && params
                                    .local
                                    .iter()
                                    .any(|update| update.settings.extra_args.is_some())
                        },
                    )
                }) =>
            {
                match self.peer {
                    None => call::<ModelSetConfig>(c.params.take(), |_: ModelSetConfigParams| {
                        Err(ErrorObject::new(
                            codes::USER_ONLY_SETTING,
                            super::config::USER_ONLY,
                        ))
                    }),
                    peer => call_later::<ModelSetConfig, _>(
                        c.params.take(),
                        c.later,
                        |params: ModelSetConfigParams| {
                            let state = Arc::clone(&self.state);
                            let daemon_pid = self.daemon_pid;
                            let identity = self.identity.clone();
                            async move {
                                if !super::config::local_user(
                                    Arc::clone(&state),
                                    identity,
                                    peer,
                                    daemon_pid,
                                )
                                .await
                                {
                                    return Err(ErrorObject::new(
                                        codes::USER_ONLY_SETTING,
                                        super::config::USER_ONLY,
                                    ));
                                }
                                tokio::task::spawn_blocking(move || {
                                    crate::model_config::set_config(&state, params).map_err(
                                        |message| ErrorObject::new(codes::INVALID_PARAMS, message),
                                    )
                                })
                                .await
                                .map_err(|error| {
                                    ErrorObject::new(codes::INTERNAL_ERROR, error.to_string())
                                })?
                            }
                        },
                    ),
                }
            }
            // Every other saved model setting is the user's too: the model a session runs on
            // and what it may use (`hidden`, `disabled`, a row's endpoint, context and launch
            // settings) are what `models.*` settings say, which only the user changes. A dry run
            // saves nothing and stays open. Model cards are the exception: an agent writes them
            // with its `set_model_card` tool (recorded, and undone with `config.undo`), which does
            // not come through here.
            ModelSetConfig::NAME => {
                call::<ModelSetConfig>(c.params.take(), |params: ModelSetConfigParams| {
                    if !params.dry_run {
                        self.user_only_setting_gate("save model settings")?;
                    }
                    crate::model_config::set_config(&self.state, params)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                })
            }
            // The listing, with the free space of the download drive (a disk query, so off the
            // connection's task).
            LocalModelList::NAME => call_later::<LocalModelList, _>(
                c.params.take(),
                c.later,
                |_: LocalModelListParams| {
                    let state = Arc::clone(&self.state);
                    async move {
                        state.check_runtime_support().await;
                        let mut listing = state.local_models();
                        if let Some(hardware) = listing.hardware.as_mut() {
                            let dir = state.settings().models.download_dir(state.data_dir());
                            hardware.download_dir_free_bytes =
                                tokio::task::spawn_blocking(move || {
                                    imperium_local::hardware::free_bytes_at(&dir)
                                })
                                .await
                                .ok()
                                .flatten();
                        }
                        Ok(listing)
                    }
                },
            ),
            // `models.add_folder`, `models.remove_folder` and `models.use` write `models.folders`
            // and `models.default`, settings only the user changes: the same gate as
            // `config.set` of them (`-32013`).
            ModelFolderAdd::NAME => {
                let admitted = self.user_only_setting_gate("change models.folders");
                call_later::<ModelFolderAdd, _>(c.params.take(), c.later, |params| {
                    let work = crate::onboarding::add_folder(Arc::clone(&self.state), params);
                    async move {
                        admitted?;
                        work.await
                    }
                })
            }
            ModelFolderRemove::NAME => {
                let admitted = self.user_only_setting_gate("change models.folders");
                call_later::<ModelFolderRemove, _>(c.params.take(), c.later, |params| {
                    let work = crate::onboarding::remove_folder(Arc::clone(&self.state), params);
                    async move {
                        admitted?;
                        work.await
                    }
                })
            }
            ModelRescan::NAME => call_later::<ModelRescan, _>(c.params.take(), c.later, |_| {
                crate::onboarding::rescan_models(Arc::clone(&self.state))
            }),
            ModelUse::NAME => match self.user_only_setting_gate("change models.default") {
                Err(refused) => call::<ModelUse>(c.params.take(), |_: ModelUseParams| Err(refused)),
                Ok(()) => call_later::<ModelUse, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        // What the runtime cannot run is known before the model is chosen.
                        state.check_runtime_support().await;
                        crate::local::refuse_unusable_default(
                            &state,
                            "models.default",
                            &Value::String(params.model.clone()),
                        )?;
                        crate::onboarding::use_model(&state, params)
                    }
                }),
            },
            // Adding an endpoint writes the user's settings whether or not it becomes the
            // default (`models.default`): an endpoint of the same name has its `base_url` and its
            // `<id>-api-key` secret replaced, which would send the user's work and key elsewhere.
            ModelAddEndpoint::NAME => {
                call::<ModelAddEndpoint>(c.params.take(), |params: ModelAddEndpointParams| {
                    self.user_only_setting_gate("add or change a model endpoint")?;
                    crate::onboarding::add_endpoint(&self.state, params)
                })
            }
            ModelTest::NAME => self.handle_model_test(c),
            RuntimeStatus::NAME => call_later::<RuntimeStatus, _>(c.params.take(), c.later, |_| {
                let state = Arc::clone(&self.state);
                async move { Ok(crate::onboarding::runtime_status(state).await) }
            }),
            // Choosing the binary models are started with (a path, a build, or back to the
            // installed runtime), and downloads, are a person's own calls: only a process of the
            // user's own on the local socket makes them (not an agent's, a mod's, a phone's, or
            // one over TCP).
            RuntimeSetServer::NAME => {
                call_later::<RuntimeSetServer, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    let peer = self.peer;
                    let daemon_pid = self.daemon_pid;
                    let identity = self.identity.clone();
                    async move {
                        local_user(
                            &state,
                            identity,
                            peer,
                            daemon_pid,
                            "choosing a llama-server",
                        )
                        .await?;
                        crate::onboarding::set_server(state, params).await
                    }
                })
            }
            RuntimeInstall::NAME => call_later::<RuntimeInstall, _>(
                c.params.take(),
                c.later,
                |params: RuntimeInstallParams| {
                    let state = Arc::clone(&self.state);
                    let peer = self.peer;
                    let daemon_pid = self.daemon_pid;
                    let identity = self.identity.clone();
                    async move {
                        crate::onboarding::require_local_on(
                            &state,
                            "installing the llama.cpp runtime",
                        )?;
                        local_user(&state, identity, peer, daemon_pid, "installing llama.cpp")
                            .await?;
                        crate::onboarding::install_runtime(
                            state,
                            params.release,
                            params.pack,
                            params.rollback,
                            params.exact,
                        )
                        .await
                    }
                },
            ),
            RuntimeCheckUpdate::NAME => call_later::<RuntimeCheckUpdate, _>(
                c.params.take(),
                c.later,
                |params: RuntimeCheckUpdateParams| {
                    crate::llama_runtime::check_update(Arc::clone(&self.state), params.force)
                },
            ),
            RuntimeWhisperInstall::NAME => call_later::<RuntimeWhisperInstall, _>(
                c.params.take(),
                c.later,
                |params: RuntimeWhisperInstallParams| {
                    let state = Arc::clone(&self.state);
                    let peer = self.peer;
                    let daemon_pid = self.daemon_pid;
                    let identity = self.identity.clone();
                    async move {
                        local_user(&state, identity, peer, daemon_pid, "installing whisper")
                            .await?;
                        crate::whisper::install(state, params, false).await
                    }
                },
            ),
            RuntimeWhisperUpdate::NAME => call_later::<RuntimeWhisperUpdate, _>(
                c.params.take(),
                c.later,
                |params: RuntimeWhisperInstallParams| {
                    let state = Arc::clone(&self.state);
                    let peer = self.peer;
                    let daemon_pid = self.daemon_pid;
                    let identity = self.identity.clone();
                    async move {
                        local_user(&state, identity, peer, daemon_pid, "installing whisper")
                            .await?;
                        crate::whisper::install(state, params, true).await
                    }
                },
            ),
            RuntimeVllmStatus::NAME => {
                call_later::<RuntimeVllmStatus, _>(c.params.take(), c.later, |params| {
                    crate::vllm_setup::status(Arc::clone(&self.state), params)
                })
            }
            // Both are the user's own calls (`access.rs`).
            RuntimeVllmSetup::NAME => {
                call_later::<RuntimeVllmSetup, _>(c.params.take(), c.later, |params| {
                    crate::vllm_setup::setup(Arc::clone(&self.state), params)
                })
            }
            RuntimeVllmRemove::NAME => {
                call_later::<RuntimeVllmRemove, _>(c.params.take(), c.later, |params| {
                    crate::vllm_setup::remove(Arc::clone(&self.state), params)
                })
            }
            RuntimeWhisperStatus::NAME => {
                call_later::<RuntimeWhisperStatus, _>(c.params.take(), c.later, |_| {
                    crate::whisper::status(Arc::clone(&self.state))
                })
            }
            RuntimeUpdate::NAME => call_later::<RuntimeUpdate, _>(
                c.params.take(),
                c.later,
                |params: RuntimeUpdateParams| {
                    let state = Arc::clone(&self.state);
                    let peer = self.peer;
                    let daemon_pid = self.daemon_pid;
                    let identity = self.identity.clone();
                    async move {
                        crate::onboarding::require_local_on(
                            &state,
                            "updating the llama.cpp runtime",
                        )?;
                        local_user(&state, identity, peer, daemon_pid, "updating llama.cpp")
                            .await?;
                        crate::llama_runtime::update(state, params.release, params.exact).await
                    }
                },
            ),
            // A package manager's upgrade replaces the binary of the user's own llama-server:
            // the user's own call too.
            RuntimeUpdateExternal::NAME => {
                call_later::<RuntimeUpdateExternal, _>(c.params.take(), c.later, |_| {
                    let state = Arc::clone(&self.state);
                    let peer = self.peer;
                    let daemon_pid = self.daemon_pid;
                    let identity = self.identity.clone();
                    async move {
                        crate::onboarding::require_local_on(
                            &state,
                            "updating the llama.cpp runtime",
                        )?;
                        local_user(&state, identity, peer, daemon_pid, "updating llama-server")
                            .await?;
                        crate::llama_runtime::update_external(state).await
                    }
                })
            }
            HfFiles::NAME => call_later::<HfFiles, _>(c.params.take(), c.later, |params| {
                crate::downloads::files(Arc::clone(&self.state), params)
            }),
            ModelDownload::NAME => {
                call_later::<ModelDownload, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only_widening(false, "download a model");
                    let work = crate::downloads::start(Arc::clone(&self.state), params);
                    async move {
                        admitted?;
                        work.await
                    }
                })
            }
            HfSearch::NAME => call_later::<HfSearch, _>(c.params.take(), c.later, |params| {
                crate::downloads::search(Arc::clone(&self.state), params)
            }),
            HfCard::NAME => call_later::<HfCard, _>(c.params.take(), c.later, |params| {
                crate::downloads::card(Arc::clone(&self.state), params)
            }),
            ModelRecommend::NAME => {
                call_later::<ModelRecommend, _>(c.params.take(), c.later, |params| {
                    crate::downloads::recommend(Arc::clone(&self.state), params)
                })
            }
            // Deleting files is the user's own call, as reading a session's files is: never a
            // paired phone, a command an agent ran, or a plain token holder over TCP.
            ModelRemove::NAME => {
                let admitted = self.user_only_widening(false, "remove a downloaded model");
                call_later::<ModelRemove, _>(c.params.take(), c.later, |params| {
                    let work = crate::downloads::remove(Arc::clone(&self.state), params);
                    async move {
                        admitted?;
                        work.await
                    }
                })
            }
            ModelHouse::NAME => {
                call::<ModelHouse>(c.params.take(), |_| Ok(crate::house::status(&self.state)))
            }
            ModelInstallHouse::NAME => call::<ModelInstallHouse>(c.params.take(), |_| {
                self.user_only_widening(false, "install the Princeps model")?;
                crate::house::install(Arc::clone(&self.state))
            }),
            ModelDownloads::NAME => {
                call::<ModelDownloads>(c.params.take(), |_: ModelDownloadsParams| {
                    Ok(ModelDownloadsResult {
                        jobs: self.state.downloads().list(),
                    })
                })
            }
            ModelDownloadCancel::NAME => {
                call::<ModelDownloadCancel>(c.params.take(), |params: ModelDownloadCancelParams| {
                    Ok(ModelDownloadCancelResult {
                        found: self.state.downloads().cancel(&self.state, &params.job_id),
                    })
                })
            }
            ModelTune::NAME => call::<ModelTune>(c.params.take(), |params| {
                self.user_only("tune a model")?;
                crate::local::tune::start(Arc::clone(&self.state), params)
            }),
            ModelTuneStatus::NAME => call::<ModelTuneStatus>(c.params.take(), |_| {
                Ok(crate::local::tune::status(&self.state))
            }),
            ModelTuneCancel::NAME => {
                call::<ModelTuneCancel>(c.params.take(), |params: ModelTuneCancelParams| {
                    self.user_only("cancel a tuning run")?;
                    Ok(ModelTuneCancelResult {
                        found: crate::local::tune::cancel(&self.state, &params.run_id),
                    })
                })
            }
            ModelsCheck::NAME => {
                call_later::<ModelsCheck, _>(c.params.take(), c.later, |params| {
                    // Only the smoke test loads a model; the other steps read what is known.
                    let admitted = match params.step {
                        ModelCheckStep::Smoke => {
                            self.user_only_widening(false, "run a model's smoke test")
                        }
                        ModelCheckStep::Header | ModelCheckStep::Preview => Ok(()),
                    };
                    let work = crate::model_check::check(Arc::clone(&self.state), params);
                    async move {
                        admitted?;
                        work.await
                    }
                })
            }
            ModelBench::NAME => call::<ModelBench>(c.params.take(), |params| {
                self.user_only_widening(false, "benchmark a model")?;
                crate::bench::start(Arc::clone(&self.state), params)
            }),
            ModelBenchResults::NAME => {
                call::<ModelBenchResults>(c.params.take(), |params: ModelBenchResultsParams| {
                    Ok(crate::bench::results(&self.state, params))
                })
            }
            ModelBenchCancel::NAME => {
                call::<ModelBenchCancel>(c.params.take(), |params: ModelBenchCancelParams| {
                    Ok(ModelBenchCancelResult {
                        found: self.state.bench().cancel(&self.state, &params.run_id),
                    })
                })
            }
            _ => return None,
        })
    }

    /// Ordinary server tests still run, but retrying a GPU pause requires the local user.
    fn handle_model_test(&self, c: &mut Dispatch<'_>) -> Result<Value, ErrorObject> {
        call_later::<ModelTest, _>(c.params.take(), c.later, |params| {
            let admitted = self.user_only_widening(false, "test a model");
            let may_retry = !self.on_server() && self.is_the_user();
            let work = crate::onboarding::test_model(Arc::clone(&self.state), params, may_retry);
            async move {
                admitted?;
                work.await
            }
        })
    }
}

/// Refuses `what` unless the caller is a person's own process on the local socket
/// ([`super::config::local_user`]); never on a server, over TCP, or from an agent's shell, a mod
/// or a paired phone.
async fn local_user(
    state: &Arc<crate::DaemonState>,
    identity: Option<Arc<crate::app_identity::Peer>>,
    peer: Option<(u32, u64)>,
    daemon_pid: u32,
    what: &str,
) -> Result<(), imperium_protocol::jsonrpc::ErrorObject> {
    let may = super::config::local_user(Arc::clone(state), identity, peer, daemon_pid).await;
    if may {
        return Ok(());
    }
    Err(imperium_protocol::jsonrpc::ErrorObject::new(
        imperium_protocol::jsonrpc::codes::INVALID_PARAMS,
        format!(
            "{what} needs a process of your own on the local socket (not one an agent ran, not \
             over TCP or SSH, not a server): use the Local models panel in the app, or run the \
             `imperium runtime` command from your own terminal"
        ),
    ))
}
