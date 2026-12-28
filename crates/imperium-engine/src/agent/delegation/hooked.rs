//! What a pinned harness's `hook_spawn` may do to a delegation of its root agent: refuse it, or
//! name the model (and keep it local, or give a harness subagent fewer tokens). The engine takes
//! every answer as a request: the model passes the checks of one the delegating agent named, one
//! the user or an agent file named wins over it, and a hook that asks for what may not be is
//! passed over with a notice. A harness that defines the hook also gets a fixed limit on the
//! subagents one turn may start.

use ::ratio::frame::Location as HookLocation;

use crate::agent::*;
use crate::ratio::{Harness, HookKind, PinnedHooks, ProfileHook, SpawnBounds, SpawnRequest};

/// The most subagents one turn starts while the harness defines a spawn hook.
pub(in crate::agent) const MAX_HOOKED_SPAWNS_PER_TURN: usize = 16;

/// The spawn hook of the turn's harness, and how many subagents the turn has started.
#[derive(Debug, Default)]
pub(in crate::agent) struct TurnSpawns {
    hooks: Option<PinnedHooks>,
    started: usize,
}

impl TurnSpawns {
    /// For a turn that runs `harness` (`None`: the native loop, which has no hooks).
    pub(in crate::agent) fn of(harness: Option<&Harness>) -> Self {
        Self {
            // A harness is only pinned while Ratio is enabled.
            hooks: harness
                .map(|harness| PinnedHooks::new(&harness.program, true))
                .filter(|hooks| hooks.defines(HookKind::Spawn)),
            started: 0,
        }
    }

    /// Refuses `count` more subagents past the turn's limit.
    pub(super) fn admit(&self, count: usize) -> Result<(), String> {
        if self.hooks.is_some() && self.started.saturating_add(count) > MAX_HOOKED_SPAWNS_PER_TURN {
            return Err(format!(
                "this turn has started {} subagents and may start {MAX_HOOKED_SPAWNS_PER_TURN} \
                 while its harness chooses them; {count} more were refused",
                self.started
            ));
        }
        Ok(())
    }

    pub(super) fn count(&mut self, started: usize) {
        self.started = self.started.saturating_add(started);
    }
}

/// A delegation as routing left it, which the hook is asked about.
pub(super) struct Routed<'a> {
    pub(super) brief: &'a str,
    pub(super) role: &'a str,
    /// The model the call or the agent file asked for; empty when none.
    pub(super) requested: &'a str,
    pub(super) model: ResolvedModel,
    /// The user or an agent file named the model, which the hook does not change.
    pub(super) explicit: bool,
    /// What routing was asked, without a named model.
    pub(super) request: TaskRequest<'a>,
    /// The lowest tier a model may be of.
    pub(super) floor: Tier,
    /// The token budget the call gave a harness subagent.
    pub(super) tokens: Option<u64>,
}

/// What the delegation is started with.
#[derive(Debug)]
pub(super) struct Chosen {
    pub(super) model: ResolvedModel,
    /// The hook gave the subagent fewer tokens than it would have had.
    pub(super) tokens: Option<u64>,
    pub(super) notes: Vec<String>,
}

fn hook_location(location: Option<Location>) -> HookLocation {
    match location {
        Some(Location::Local) => HookLocation::Local,
        Some(Location::Cloud) => HookLocation::Cloud,
        None => HookLocation::Any,
    }
}

impl Agent {
    /// Asks the turn's spawn hook about `routed`. `Err` when the hook refuses the delegation, or
    /// keeps it on this machine where nothing local can take it.
    pub(super) fn ask_spawn_hook(&self, routed: Routed<'_>) -> Result<Chosen, String> {
        let kept = |notes| Chosen {
            model: routed.model.clone(),
            tokens: None,
            notes,
        };
        let Some(hooks) = &self.turn_spawns.hooks else {
            return Ok(kept(Vec::new()));
        };
        let confined = crate::model::effective_location(
            &self.shared.catalog,
            &self.shared.routing,
            routed.request,
        );
        let models: Vec<String> = self
            .shared
            .catalog
            .iter()
            .flat_map(|row| [row.id.clone(), row.model.spec.clone()])
            .chain([self.model.spec.clone()])
            .collect();
        let asked = hooks.spawn(
            SpawnRequest {
                task: routed.brief,
                role: routed.role,
                requested: routed.requested,
                model: &routed.model.spec,
                location: hook_location(confined),
                tokens: routed.tokens.unwrap_or(0),
            },
            SpawnBounds {
                models: &models,
                location: hook_location(confined),
                tokens: routed.tokens,
            },
        );
        let mut notes = Vec::new();
        let runs_on = |spec: &str| format!("the task runs on {spec}");
        if let Some(notice) = asked.notice {
            notes.push(format!("{notice}; {}", runs_on(&routed.model.spec)));
        }
        let choice = asked.value;
        if choice.refused {
            return Err("the harness's spawn hook refused this subagent".into());
        }
        // A hook only keeps a task closer to home: it never sends a local one to a hosted model.
        let local_only = !routed.explicit && choice.location == Some(HookLocation::Local);
        let mut model = None;
        if let Some(named) = choice.model.as_deref().filter(|_| !routed.explicit) {
            match self.hooked_model(named, &routed, local_only) {
                Ok(found) => model = Some(found),
                Err(why) => notes.push(format!(
                    "the model the harness's spawn hook chose was not used ({why}); {}",
                    runs_on(&routed.model.spec)
                )),
            }
        }
        let model = match model {
            Some(model) => model,
            None if local_only && !routed.model.local => {
                let request = TaskRequest {
                    location: Some(Location::Local),
                    ..routed.request
                };
                let local = self
                    .spawn_named_rule()
                    .route(request)
                    .map_err(|why| why.to_string())?
                    .model;
                if !local.local {
                    return Err(
                        "the harness's spawn hook keeps this task local, and no local model can \
                         take it"
                            .into(),
                    );
                }
                local
            }
            None => routed.model.clone(),
        };
        Ok(Chosen {
            model,
            tokens: choice
                .tokens
                .filter(|tokens| routed.tokens.is_none_or(|given| *tokens < given)),
            notes,
        })
    }

    fn spawn_named_rule(&self) -> crate::model::NamedRule<'_> {
        crate::model::NamedRule {
            catalog: &self.shared.catalog,
            routing: &self.shared.routing,
            session: &self.model,
            local: self.shared.local.as_deref(),
            users_choice: None,
        }
    }

    /// The model the hook named, held to everything a model the delegating agent names is.
    fn hooked_model(
        &self,
        named: &str,
        routed: &Routed<'_>,
        local_only: bool,
    ) -> Result<ResolvedModel, String> {
        let request = TaskRequest {
            named: Some(named),
            ..routed.request
        };
        let rule = self.spawn_named_rule();
        let found = rule.route(request).map_err(|why| why.to_string())?.model;
        let confined = crate::model::effective_location(
            &self.shared.catalog,
            &self.shared.routing,
            routed.request,
        );
        if confined.is_some_and(|wanted| !crate::model::is_in(&self.shared.catalog, &found, wanted))
            || (local_only && !found.local)
        {
            return Err(format!("{} is outside the task's location", found.spec));
        }
        if self.row_fits(&found.spec, routed.request, routed.floor) == Some(false) {
            return Err(format!(
                "{} does not meet what the task requires",
                found.spec
            ));
        }
        if self.shared.keeps_off(&found.spec) {
            return Err(format!(
                "this session is local, and {} is hosted",
                found.spec
            ));
        }
        self.refuse_hosted_if_labelled(&found)?;
        if let Some(gate) = &self.shared.budget_gate
            && let crate::BudgetVerdict::Blocked(message) = gate.check(&found.spec)
        {
            return Err(message);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawns(hooked: bool, started: usize) -> TurnSpawns {
        use ::ratio::names::Source;
        use ::ratio::{MemoryRegistry, PackageId, PackageName, RelPath};

        let hook = "pub const HOOKS_VERSION = 1\npub harness hook_spawn(task: Untrusted<Str>, \
                    model: Untrusted<Str>, location: Untrusted<Str>, tokens: Int, \
                    role: Untrusted<Str>, requested: Untrusted<Str>) -> Json {\n  \
                    json.parse(r\"\"\"{}\"\"\")\n}\n";
        let source = format!(
            "meta {{ name: \"p\", version: \"0.1.0\", description: \"cap\" }}\n{}",
            if hooked { hook } else { "pub const X = 1\n" }
        );
        let mut registry = MemoryRegistry::new();
        let id = PackageId::new(Source::User, PackageName::parse("p").expect("a name"));
        let entry = RelPath::parse("main.ratio").expect("a path");
        registry.set_entry(&id, entry.clone());
        registry.add_file(&id, entry, source.into_bytes());
        let program = crate::ratio::compile(&registry, "user:p").expect("the package loads");
        TurnSpawns {
            hooks: Some(PinnedHooks::new(&program, true))
                .filter(|hooks| hooks.defines(HookKind::Spawn)),
            started,
        }
    }

    #[test]
    fn a_hooked_turn_starts_no_subagent_past_the_limit() {
        let mut turn = spawns(true, 0);
        assert!(turn.admit(MAX_HOOKED_SPAWNS_PER_TURN).is_ok());
        assert!(turn.admit(MAX_HOOKED_SPAWNS_PER_TURN + 1).is_err());
        turn.count(MAX_HOOKED_SPAWNS_PER_TURN);
        assert!(turn.admit(1).is_err());
    }

    #[test]
    fn a_turn_without_a_spawn_hook_has_no_limit() {
        assert!(spawns(false, 1000).admit(1000).is_ok());
        assert!(TurnSpawns::of(None).admit(1000).is_ok());
    }
}
