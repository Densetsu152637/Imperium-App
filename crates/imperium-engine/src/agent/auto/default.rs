//! Auto chosen as the starting mode (docs/05-tools-and-isolation.md#auto-as-the-default-mode):
//! who may start there, and what takes a session out again. Inert while [`PASSED_MODELS`] is
//! empty: no model is listed.

use std::sync::Arc;

use imperium_api::LocalModels;
use imperium_config::RoutingSettings;
use imperium_tools::Sandbox;

use super::*;

/// The only kind of default auto: what a session that started in `auto` without the user
/// choosing it carries until the user sets a mode or the session leaves `auto`.
#[derive(Clone)]
pub struct DefaultAuto {
    /// The models that may decide: [`PASSED_MODELS`], or a test's.
    pub passed: Arc<[PassedModel]>,
    /// Records that the session moved to `default`.
    pub on_leave: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for DefaultAuto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DefaultAuto")
            .field("passed", &self.passed)
            .finish_non_exhaustive()
    }
}

/// Whether `model` passed the measurement with the classifier as it stands. A local model whose
/// runtime cannot name its file's digest is not listed; a hosted one is named by its model id.
pub fn listed_model(
    passed: &[PassedModel],
    model: &ResolvedModel,
    local: Option<&dyn LocalModels>,
) -> bool {
    let digest = if model.local {
        local.and_then(|local| local.model_digest(&model.model))
    } else {
        Some(model.model.clone())
    };
    digest.is_some_and(|digest| {
        passed.iter().any(|entry| {
            entry.model_digest == digest
                && entry.endpoint_kind == model.kind
                && entry.classifier_revision == CLASSIFIER_REVISION
        })
    })
}

/// Whether commands are confined by the operating system or a container. Windows has no
/// operating-system tier: there `os` resolves to the folder policy.
pub fn confined_tier(sandbox: &Sandbox) -> bool {
    match sandbox {
        Sandbox::Container { .. } => true,
        Sandbox::Os { .. } | Sandbox::OsLandlock { .. } => !cfg!(windows),
        _ => false,
    }
}

/// What the classifier's model is chosen from before a session exists.
pub struct ClassifierChoice<'a> {
    /// `permissions.auto.model`.
    pub configured: Option<&'a str>,
    pub catalog: &'a [crate::CatalogModel],
    pub routing: &'a RoutingSettings,
    pub session_model: &'a ResolvedModel,
    pub local: Option<&'a dyn LocalModels>,
}

/// The model a new session's classifier would ask, as the gate chooses it (a model whose
/// refusals were removed never counts: nobody has confirmed it yet). `None` when the gate
/// would refuse to send a call at all.
pub fn starting_classifier(choice: ClassifierChoice<'_>) -> Option<ResolvedModel> {
    let eligible = |model: &ResolvedModel| {
        choice
            .local
            .filter(|_| model.local)
            .and_then(|local| local.refusals_removed(&model.model))
            .or_else(|| {
                imperium_config::refusals_removed(std::iter::once((
                    "its name",
                    model.spec.as_str(),
                )))
            })
            .is_none()
    };
    let tags = vec![ROUTING_TAG.to_string()];
    let request = TaskRequest {
        named: None,
        tier: Tier::Basic,
        location: choice.session_model.local.then_some(Location::Local),
        tags: &tags,
        session: None,
        needs_tools: false,
        deadline_s: None,
    };
    let local_only = crate::model::effective_location(choice.catalog, choice.routing, request)
        == Some(Location::Local);
    let configured = match choice.configured.map(str::trim).filter(|n| !n.is_empty()) {
        Some(named) => Some(
            choice
                .catalog
                .iter()
                .find(|row| row.id == named || row.model.spec == named)?,
        ),
        None => None,
    };
    let model = match configured.filter(|row| eligible(&row.model)) {
        Some(row) => row.model.clone(),
        None => {
            let rows: Vec<crate::CatalogModel> = choice
                .catalog
                .iter()
                .filter(|row| eligible(&row.model))
                .cloned()
                .collect();
            route_noted(
                &rows,
                choice.routing,
                choice.session_model,
                request,
                choice.local,
            )
            .model
        }
    };
    (eligible(&model) && (!local_only || model.local)).then_some(model)
}

impl Agent {
    /// Moves a session that is in `auto` by default to `default`, and says why. A hand-chosen
    /// `auto` is never touched.
    pub(super) fn leave_default_auto(&self, why: &str) {
        let Some(chosen) = self.shared.controls.take_default_auto() else {
            return;
        };
        self.workspace
            .permissions()
            .set_mode(PermissionMode::Default);
        self.emit(SessionEvent::Notice {
            message: format!(
                "Auto mode was chosen for this session by default, and it moved to default: \
                 {why}. You are asked as usual from now on."
            ),
        });
        (chosen.on_leave)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_container_and_non_windows_os_tiers_are_confined() {
        assert!(!confined_tier(&Sandbox::Policy));
        assert_eq!(
            confined_tier(&Sandbox::Os { network: false }),
            !cfg!(windows)
        );
        assert!(confined_tier(&Sandbox::Container {
            runtime: "docker".into(),
            image: "img".into(),
            network: false,
        }));
    }
}
