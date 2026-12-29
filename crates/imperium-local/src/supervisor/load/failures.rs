//! Loads that failed: what the caller is told, which models are unusable, and what to use instead.

use super::*;
use crate::preflight::{self, Need};
use imperium_api::UNUSABLE_MODEL_MARKER;

impl Supervisor {
    /// Lets go of the swap, wakes the waiters and records the failed load; returns the error, and
    /// whether the model is started again with a smaller balanced pool.
    pub(super) fn fail_load(
        &self,
        swapping: OwnedMutexGuard<()>,
        boot: &Boot<'_>,
        failure: BootFailure,
    ) -> FailedLoad {
        // The next load must see the pause before it can take the swap lock.
        let recovery = if failed_device(boot, &failure.error) {
            Some(lock(&self.state).pause_for_device_loss(&boot.model.id))
        } else if failure.error.unexplained_exit {
            self.recovery_problem(&boot.model.id)
        } else {
            None
        };
        // Before another call can load it: it finds the pool to go back to, also when this start
        // paused the model, which is then not started again until the user tests it.
        let smaller_pool = !boot.cpu_pinned
            && self.falls_back(&boot.model.id, boot.served.pool_tokens, &failure.error)
            && !failed_device(boot, &failure.error)
            && !self.paused_by(boot);
        let recovery = recovery.filter(|_| !smaller_pool);
        drop(swapping);
        lock(&self.memory).load_ended(&boot.model.id, false);
        self.changed.notify_waiters();
        self.record(
            Move::failed(
                boot.load_action(),
                if recovery.is_some() {
                    Reason::Crashed
                } else {
                    boot.cause
                },
                recovery.as_ref().unwrap_or(&failure.error.message).clone(),
            )
            .took(failure.seconds, 0),
        );
        let message = recovery.unwrap_or_else(|| {
            if smaller_pool {
                // The size failed, not the model.
                failure.error.message
            } else {
                self.note_load_failure(boot.model, failure.error)
            }
        });
        FailedLoad {
            message,
            smaller_pool,
        }
    }

    /// Records a server that exited while loading `model` and returns what the caller is told:
    /// once the same cause has ended two loads running, or at once when the runtime does not
    /// know the model's kind, that the model is unusable and which one to use instead.
    fn note_load_failure(&self, model: &LocalModel, error: LaunchError) -> String {
        let LaunchError {
            message,
            exit_cause,
            ..
        } = error;
        let Some(cause) = exit_cause else {
            return message;
        };
        if model.format == Format::Gguf
            && let Some(need) = preflight::need_in_failure(&cause)
        {
            return self.note_unsupported(model, &need, cause, &message);
        }
        {
            let mut failures = lock(&self.load_failures);
            let times = match failures.get(&model.id) {
                Some(last) if last.cause == cause => last.times.saturating_add(1),
                _ => 1,
            };
            failures.insert(
                model.id.clone(),
                LoadFailure {
                    cause,
                    times,
                    unsupported: None,
                    path: model.path.clone(),
                    size_bytes: model.size_bytes,
                },
            );
            if times < UNUSABLE_AFTER {
                return message;
            }
        }
        let next = self.what_instead(model);
        format!(
            "{message}. The model `{}` {UNUSABLE_MODEL_MARKER}: it failed to load twice with \
             this error. {next}",
            model.id
        )
    }

    /// Records that the runtime refused `model` for lacking `need`: from now on the model has the
    /// problem its header would have given it, and is not tried again until the runtime changes.
    fn note_unsupported(
        &self,
        model: &LocalModel,
        need: &Need,
        cause: String,
        message: &str,
    ) -> String {
        let problem = need.problem();
        lock(&self.load_failures).insert(
            model.id.clone(),
            LoadFailure {
                cause,
                times: 1,
                unsupported: Some(problem.clone()),
                path: model.path.clone(),
                size_bytes: model.size_bytes,
            },
        );
        if let Some(listed) = Arc::make_mut(&mut lock(&self.models))
            .rows
            .iter_mut()
            .find(|listed| listed.id == model.id)
        {
            listed.info.load_problem = Some(problem.clone());
        }
        format!(
            "{message}. The model `{}` {UNUSABLE_MODEL_MARKER}: it {problem}. {}",
            model.id,
            self.what_instead(model)
        )
    }

    /// What to use instead of `model`, in a sentence.
    fn what_instead(&self, model: &LocalModel) -> String {
        match self.replacement_for(model) {
            Some(other) => format!("Switch to the local model `{other}` instead."),
            None => "No other local model here can take its place; pick a cloud model or \
                     download another."
                .to_string(),
        }
    }

    /// Gives each GGUF model the problem that llama.cpp build `build` cannot run it
    /// ([`preflight::missing`]), or that the runtime refused it when it loaded, and takes the
    /// problem off the others. A model with one is not loaded, nor named as a replacement. One
    /// that is loaded runs, whatever server is used from now on, and gets none.
    pub fn mark_support(&self, build: Option<u64>) {
        let loaded: HashSet<String> = self.loaded().into_iter().map(|m| m.model_id).collect();
        let refused: HashMap<String, String> = lock(&self.load_failures)
            .iter()
            .filter_map(|(id, failure)| Some((id.clone(), failure.unsupported.clone()?)))
            .collect();
        for model in Arc::make_mut(&mut lock(&self.models))
            .rows
            .iter_mut()
            .filter(|model| model.format == Format::Gguf)
        {
            model.info.load_problem = if loaded.contains(&model.id) {
                None
            } else {
                preflight::missing(&model.info, build)
                    .map(|need| need.problem())
                    .or_else(|| refused.get(&model.id).cloned())
            };
        }
    }

    /// Forgets which models the runtime refused: another runtime is in use, so they are tried
    /// afresh.
    pub fn forget_unsupported(&self) {
        lock(&self.load_failures).retain(|_, failure| failure.unsupported.is_none());
    }

    /// The models llama.cpp is too old for, each with its problem.
    pub fn unsupported(&self) -> Vec<(String, String)> {
        // Nothing else gives a GGUF model a load problem.
        self.catalog()
            .rows
            .iter()
            .filter(|model| model.format == Format::Gguf)
            .filter_map(|model| Some((model.id.clone(), model.info.load_problem.clone()?)))
            .collect()
    }

    /// Why `id` is flagged unusable: the cause that ended its last two loads or more.
    pub fn unusable_cause(&self, id: &str) -> Option<String> {
        lock(&self.load_failures)
            .get(id)
            .filter(|failure| failure.times >= UNUSABLE_AFTER)
            .map(|failure| failure.cause.clone())
    }

    /// The models the user switched off, which are never named as a replacement.
    pub fn set_not_offered(&self, ids: HashSet<String>) {
        *lock(&self.not_offered) = ids;
    }

    /// Another model to use instead of `failed`: a loaded one first, then the one closest to
    /// it in size. Models that are switched off, have failed to load, cannot be served or
    /// placed here, or only embed are left out.
    fn replacement_for(&self, failed: &LocalModel) -> Option<String> {
        let off = lock(&self.not_offered).clone();
        let broken: HashSet<String> = lock(&self.load_failures).keys().cloned().collect();
        let loaded: HashSet<String> = self.loaded().into_iter().map(|m| m.model_id).collect();
        self.models()
            .into_iter()
            .filter(|model| {
                let architecture = model.info.architecture.as_deref().unwrap_or_default();
                model.id != failed.id
                    && !off.contains(&model.id)
                    && !broken.contains(&model.id)
                    && model.info.load_problem.is_none()
                    && !architecture.contains("bert")
                    && !model.id.to_ascii_lowercase().contains("embed")
                    && self
                        .backends
                        .iter()
                        .any(|backend| backend.accepts(model.format))
                    && (loaded.contains(&model.id) || self.placement_when_idle(model).is_some())
            })
            .min_by_key(|model| {
                (
                    !loaded.contains(&model.id),
                    model.size_bytes.abs_diff(failed.size_bytes),
                    model.id.clone(),
                )
            })
            .map(|model| model.id)
    }
}

/// A load that gave no slot.
pub(in crate::supervisor) struct FailedLoad {
    /// What the caller is told.
    pub(in crate::supervisor) message: String,
    /// It failed with a balanced pool that has a smaller one to go back to: try again.
    pub(in crate::supervisor) smaller_pool: bool,
}

impl From<String> for FailedLoad {
    fn from(message: String) -> Self {
        FailedLoad {
            message,
            smaller_pool: false,
        }
    }
}

/// How many loads running must end the same way for a model to be flagged unusable.
const UNUSABLE_AFTER: u32 = 2;

/// How the last loads of a model ended when its server exited.
pub(in crate::supervisor) struct LoadFailure {
    cause: String,
    /// Loads running that ended with this cause.
    times: u32,
    /// The model's problem when the runtime refused it for being too old for it.
    unsupported: Option<String>,
    /// The file that failed, so a replaced one is tried afresh.
    pub(in crate::supervisor) path: PathBuf,
    pub(in crate::supervisor) size_bytes: u64,
}
