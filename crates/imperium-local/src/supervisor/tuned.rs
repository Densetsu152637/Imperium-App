//! What a tuned profile ([`crate::tuning`]) does to a load: the stored profiles, the switch that
//! turns their use off, and the one configuration a running tuning search is trying.

use super::*;
use crate::planner::DraftMemory;
use crate::tuning::{TunedSettings, UserSet};

/// The supervisor's tuning state.
#[derive(Debug)]
pub(super) struct Tuned {
    /// Profiles that are valid for their model, the runtime and this machine, by model id.
    profiles: HashMap<String, TunedSettings>,
    /// Whether loads use them.
    in_use: bool,
    /// The model a tuning run is measuring and what it loads with; `None` settings load it
    /// untuned. Replaces the stored profile whatever the switch says.
    trial: Option<(String, Option<TunedSettings>)>,
}

impl Default for Tuned {
    fn default() -> Self {
        Tuned {
            profiles: HashMap::new(),
            in_use: true,
            trial: None,
        }
    }
}

impl Supervisor {
    /// Replaces the tuned profiles. Loaded models whose launch changed restart once idle.
    pub fn set_tuned_profiles(&self, profiles: HashMap<String, TunedSettings>) {
        lock(&self.tuned).profiles = profiles;
        self.mark_stale();
    }

    /// Turns the use of tuned profiles on or off (`models.local.tuned_profiles`).
    pub fn set_use_tuned_profiles(&self, in_use: bool) {
        lock(&self.tuned).in_use = in_use;
        self.mark_stale();
    }

    /// Makes `id` load with `settings`, or untuned with `None`, until
    /// [`Supervisor::end_tuning_trial`].
    pub fn begin_tuning_trial(&self, id: &str, settings: Option<TunedSettings>) {
        lock(&self.tuned).trial = Some((id.to_string(), settings));
        // A configuration that failed to load says nothing about the next one.
        lock(&self.load_failures).remove(id);
        self.mark_stale();
    }

    /// Whether a tuning run is measuring `id` now.
    pub(super) fn in_tuning_trial(&self, id: &str) -> bool {
        lock(&self.tuned)
            .trial
            .as_ref()
            .is_some_and(|(trial, _)| trial == id)
    }

    /// Whether a tuning run or a tuned profile in use decides how `id` loads.
    pub(super) fn tuning_decides(&self, id: &str) -> bool {
        let tuned = lock(&self.tuned);
        tuned.trial.as_ref().is_some_and(|(trial, _)| trial == id)
            || (tuned.in_use && tuned.profiles.contains_key(id))
    }

    /// Ends the tuning trial of `id`, so it loads as the settings say again.
    pub fn end_tuning_trial(&self, id: &str) {
        {
            let mut tuned = lock(&self.tuned);
            if tuned.trial.as_ref().is_some_and(|(trial, _)| trial == id) {
                tuned.trial = None;
            }
        }
        lock(&self.load_failures).remove(id);
        self.mark_stale();
    }

    /// What the user set for `id` themselves, from the settings in effect now.
    pub fn tuning_user_set(&self, id: &str) -> UserSet {
        let mut settings = self.settings.clone();
        settings.models.clone_from(&lock(&self.model_settings));
        UserSet::of(&settings, id)
    }

    /// The planner's placement of `id` started with `launch` under `tuned`, on the whole budget:
    /// the memory check of the tuning search. `None` when it does not fit or `id` is unknown.
    pub fn plan_tuned(
        &self,
        id: &str,
        launch: &ModelLaunch,
        tuned: &TunedSettings,
    ) -> Option<Placement> {
        let models = self.catalog();
        let model = models.get(id)?;
        let wanted = planner::apply_profile(launch, tuned, self.tuning_user_set(id));
        let draft = self.draft_memory(model, &wanted, &models);
        planner::tuned_placement(model, launch, tuned, draft, self.budget())
    }

    fn draft_memory(
        &self,
        model: &LocalModel,
        launch: &ModelLaunch,
        models: &Catalog,
    ) -> DraftMemory {
        self.drafting_in(model, launch, launch.pool_tokens, models)
            .draft()
            .map(|draft| draft.memory(launch.pool_tokens, false))
            .unwrap_or_default()
    }

    /// `sized` with the running trial's settings, else the model's tuned profile when its use is
    /// on and it still fits. A CPU-lane model and another runtime's model take neither.
    pub(super) fn tuned_over(
        &self,
        model: &LocalModel,
        sized: ModelLaunch,
        models: &Catalog,
    ) -> ModelLaunch {
        if model.format != Format::Gguf || self.cpu_slots(&model.id).is_some() {
            return sized;
        }
        let (trial, profile) = {
            let tuned = lock(&self.tuned);
            let trial = tuned
                .trial
                .as_ref()
                .filter(|(id, _)| *id == model.id)
                .map(|(_, settings)| settings.clone());
            let profile = tuned
                .profiles
                .get(&model.id)
                .filter(|_| tuned.in_use)
                .cloned();
            (trial, profile)
        };
        if let Some(trial) = trial {
            return match trial {
                Some(settings) => {
                    planner::apply_profile(&sized, &settings, self.tuning_user_set(&model.id))
                }
                None => sized,
            };
        }
        if profile.is_none() {
            return sized;
        }
        let user = self.tuning_user_set(&model.id);
        let draft = profile
            .as_ref()
            .map(|settings| planner::apply_profile(&sized, settings, user))
            .map(|wanted| self.draft_memory(model, &wanted, models))
            .unwrap_or_default();
        planner::tuned_launch(
            model,
            &sized,
            profile.as_ref(),
            user,
            draft,
            self.start_budget,
        )
    }
}
