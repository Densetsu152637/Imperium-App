//! `auto` as the default mode (docs/05-tools-and-isolation.md#auto-as-the-default-mode): which
//! new sessions start in it, and what the daemon records when one leaves. With the built-in
//! passed-models list empty, none does.

use super::*;
use imperium_engine::{
    ClassifierChoice, DefaultAuto, PASSED_MODELS, PassedModel, confined_tier, listed_model,
    starting_classifier,
};

/// The mark, in the data folder, that the user was told once.
const NOTICE_FILE: &str = "auto-default-notice";

/// What the user reads the first time a session starts in `auto` by default.
const NOTICE: &str = "This session starts in Auto mode: a classifier model decides whether a call \
that would ask you runs, and refuses it otherwise. Set permissions.mode to choose another \
starting mode, or permissions.disable_auto_mode to turn Auto off.";

/// What the start of a session says about it.
pub(super) struct DefaultAutoFacts<'a> {
    pub options: &'a SessionOptions,
    /// The settings the session is made from (the environment's narrowed ones).
    pub settings: &'a Settings,
    pub workspace: &'a Workspace,
    pub model: Option<&'a ResolvedModel>,
    pub catalog: &'a [imperium_engine::CatalogModel],
}

impl DaemonState {
    /// Replaces the passed-models list. For tests: the built-in list is the only one a daemon
    /// uses, and no setting reaches this.
    #[doc(hidden)]
    pub fn set_passed_models(&self, passed: Vec<PassedModel>) {
        *self
            .passed_models
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(passed.into());
    }

    pub(super) fn passed_models(&self) -> Arc<[PassedModel]> {
        self.passed_models
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| PASSED_MODELS.into())
    }

    /// Whether anyone set `permissions.mode`, in any layer. Unknown layers read as set.
    fn user_set_mode(&self, settings: &Settings) -> bool {
        let unset = imperium_api::PermissionMode::Default;
        if settings.permissions.mode != unset || self.settings().permissions.mode != unset {
            return true;
        }
        let Some(layers) = self.config_layers() else {
            return true;
        };
        Config::from_layers(layers)
            .explain("permissions.mode")
            .is_some_and(|found| {
                !matches!(found.source, None | Some(imperium_config::Source::Default))
            })
    }

    /// Whether a new session starts in `auto` although nobody chose it: attended, confined,
    /// classifier v2 on a measured model, auto not disabled and no mode set.
    pub(super) fn starts_in_default_auto(&self, facts: &DefaultAutoFacts<'_>) -> bool {
        let DefaultAutoFacts {
            options,
            settings,
            workspace,
            model,
            catalog,
        } = *facts;
        let passed = self.passed_models();
        if passed.is_empty()
            || options.permission_mode.is_some()
            || options.resume_id.is_some()
            || options.background
            || options.persistent
            || options.capped
            || options.eval.is_some()
            || options.schedule.is_some()
            || options.launcher.is_some()
            || options.agent_id.is_some()
            || options.started_by.is_some()
            || !options.pre_approved.is_empty()
            || !session_attended(options)
            || settings.permissions.disable_auto_mode
            || self.settings().permissions.disable_auto_mode
            || workspace.runtime().is_some()
            || !confined_tier(workspace.sandbox())
            || self.user_set_mode(settings)
        {
            return false;
        }
        let Some(model) = model else {
            return false;
        };
        let local = self.local.get().map(|local| {
            let supervisor: Arc<dyn LocalModels> = local.supervisor.clone();
            supervisor
        });
        let chosen = starting_classifier(ClassifierChoice {
            configured: settings.permissions.auto.model.as_deref(),
            catalog,
            routing: &settings.routing,
            session_model: model,
            local: local.as_deref(),
        });
        chosen.is_some_and(|chosen| listed_model(&passed, &chosen, local.as_deref()))
    }

    /// The notice for the first session that starts in `auto` by default, once.
    pub(super) fn default_auto_notice(&self) -> Option<String> {
        let path = self.data_dir().join(NOTICE_FILE);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => Some(NOTICE.to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
            // Better told twice than never.
            Err(error) => {
                tracing::warn!(%error, "could not record the auto-mode notice");
                Some(NOTICE.to_string())
            }
        }
    }

    /// What the session `id` carries while it is in `auto` by default.
    pub(super) fn default_auto_mark(&self, id: &str) -> DefaultAuto {
        let me = self.me.clone();
        let id = id.to_string();
        DefaultAuto {
            passed: self.passed_models(),
            on_leave: Arc::new(move || {
                let Some(state) = me.upgrade() else {
                    return;
                };
                state.update_meta(&id, |meta| {
                    meta.insert(
                        "permission_mode".into(),
                        imperium_api::PermissionMode::Default.as_str().into(),
                    );
                    meta.insert("auto_by_default".into(), false.into());
                });
                if let Some(session) = state.session(&id) {
                    state.announce(
                        imperium_protocol::methods::SESSION_UPDATED,
                        state.summary(&session),
                    );
                }
            }),
        }
    }

    /// Whether the record of the resumed session `id` says `auto` was chosen by default.
    /// Older records have no mark.
    pub(super) fn recorded_default_auto(&self, id: &str) -> bool {
        std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|meta| meta["auto_by_default"].as_bool() == Some(true))
    }
}
