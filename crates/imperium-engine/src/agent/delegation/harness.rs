use crate::agent::*;

impl Agent {
    /// The Ratio harness a new subagent runs, if any: `called` (the call's `harness`), else the
    /// agent file's `harness`, resolved by the daemon's registry under the rules for whoever
    /// named it, with the authority the subagent may never exceed ([`Self::delegation_scope`])
    /// and, when a harness frame starts it, its budget carved from what that frame has left.
    /// `Ok(None)` for the native loop.
    ///
    /// A run may choose for its subagents (`--subagent-harness`): then the package is its choice,
    /// for every subagent that a harness can run (a single_call or knowledge one keeps the native
    /// loop).
    pub(super) fn subagent_harness(
        &self,
        called: Option<&str>,
        file: Option<&imperium_extensions::AgentDef>,
        single_call: bool,
        knowledge: bool,
        budget: Option<&SpawnBudget>,
    ) -> Result<Option<SubHarness>, String> {
        let asked = called;
        let called = called
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != "native");
        let from_file = file.and_then(|def| {
            def.harness
                .as_deref()
                .map(str::trim)
                .filter(|harness| *harness != "native")
                .map(|harness| (def, harness))
        });
        match self.run_choice(asked, file)? {
            crate::ratio::RunChoice::Harness(chosen) if !single_call && !knowledge => {
                let name = chosen.harness.program.name.clone();
                return self.sub_harness(&name, budget, || Ok(*chosen)).map(Some);
            }
            crate::ratio::RunChoice::Native => return no_harness(budget),
            crate::ratio::RunChoice::Harness(_) | crate::ratio::RunChoice::AsNamed => {}
        }
        let (name, by) = match (called, from_file) {
            (None, None) => return no_harness(budget),
            (Some(_), Some((def, _))) => {
                return Err(format!(
                    "harness cannot be given for the agent {}: its file names the harness it runs",
                    def.name
                ));
            }
            (Some(name), None) => (name, crate::ratio::HarnessNamer::Model),
            (None, Some((def, harness))) => (
                harness,
                crate::ratio::HarnessNamer::AgentFile {
                    origin: &def.origin,
                    settings: &def.harness_settings,
                },
            ),
        };
        let name = name.strip_prefix("ratio:").unwrap_or(name);
        if single_call {
            return Err(
                "a harness cannot be combined with single_call: a single_call subagent answers in \
                 one model call, which no harness runs"
                    .into(),
            );
        }
        if knowledge {
            return Err(
                "a harness subagent cannot be kept as a knowledge agent: a knowledge agent's \
                 questions run the native loop"
                    .into(),
            );
        }
        let Some(registry) = &self.shared.subagent_harnesses else {
            return Err(format!(
                "the harness {name} was refused: this session runs no Ratio harness for a subagent"
            ));
        };
        self.sub_harness(name, budget, || registry.resolve(name, by))
            .map(Some)
    }

    /// What the run chose for a new subagent; `asked` and `file` are the call's `harness` and the
    /// subagent's agent file.
    fn run_choice(
        &self,
        asked: Option<&str>,
        file: Option<&imperium_extensions::AgentDef>,
    ) -> Result<crate::ratio::RunChoice, String> {
        let Some(registry) = &self.shared.subagent_harnesses else {
            return Ok(crate::ratio::RunChoice::AsNamed);
        };
        let named = asked.is_some_and(|name| !name.trim().is_empty())
            || file.is_some_and(|def| def.harness.is_some());
        registry
            .of_run(named)
            .map_err(|message| format!("the run's subagent harness was refused: {message}"))
    }

    /// The harness `name`, as `resolve` gives it, as a new subagent's loop: within the authority
    /// of whoever starts it, with its budget carved from what a harness frame has left.
    fn sub_harness(
        &self,
        name: &str,
        budget: Option<&SpawnBudget>,
        resolve: impl FnOnce() -> Result<crate::ratio::SubagentHarness, String>,
    ) -> Result<SubHarness, String> {
        let parent = self.delegation_scope();
        // Refused now, not at its first turn, when it could not open within the parent.
        crate::ratio::subagent_scope(&parent, &::ratio::frame::Scope::session())
            .map_err(|message| format!("the harness {name} was refused: {message}"))?;
        let resolved =
            resolve().map_err(|message| format!("the harness {name} was refused: {message}"))?;
        // Its run is charged to the frame of this call; nothing is held until a turn runs.
        let frame = self
            .dispatch_ledger
            .clone()
            .map(crate::ratio::RunFrame::new);
        let carve =
            crate::ratio::Carve::new(budget.map_or(::ratio::frame::Caps::NONE, SpawnBudget::caps));
        carve
            .check(frame.as_ref())
            .map_err(|message| format!("the harness {name} was refused: {message}"))?;
        Ok(SubHarness {
            resolved,
            parent,
            carve,
            frame,
        })
    }
}

impl SubHarness {
    /// Gives the subagent no more than `tokens`, keeping the rest of the call's budget.
    pub(super) fn narrow_tokens(
        &mut self,
        budget: Option<&SpawnBudget>,
        tokens: u64,
    ) -> Result<(), String> {
        let caps = budget.map_or(::ratio::frame::Caps::NONE, SpawnBudget::caps);
        let carve = crate::ratio::Carve::new(::ratio::frame::Caps {
            tokens: Some(caps.tokens.map_or(tokens, |given| given.min(tokens))),
            ..caps
        });
        carve
            .check(self.frame.as_ref())
            .map_err(|message| format!("the harness spawn hook's budget was refused: {message}"))?;
        self.carve = carve;
        Ok(())
    }
}

/// `spawn_agent`'s `budget`: the most a harness subagent may spend in its life, carved from
/// the frame that starts it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SpawnBudget {
    #[serde(default)]
    pub(super) tokens: Option<u64>,
    /// In US dollars.
    #[serde(default)]
    cost_usd: Option<f64>,
    #[serde(default)]
    model_calls: Option<u64>,
}

impl SpawnBudget {
    /// As Ratio caps (cost in micro-units).
    fn caps(&self) -> ::ratio::frame::Caps {
        ::ratio::frame::Caps {
            tokens: self.tokens,
            // Saturating, and never negative: a budget never widens.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            cost: self
                .cost_usd
                .map(|usd| (usd.max(0.0) * 1_000_000.0).round() as u64),
            model_calls: self.model_calls,
            ..::ratio::frame::Caps::NONE
        }
    }
}

/// A subagent on the native loop, which takes no harness budget.
fn no_harness(budget: Option<&SpawnBudget>) -> Result<Option<SubHarness>, String> {
    if budget.is_some() {
        return Err("budget is for a subagent that runs a Ratio harness; give harness too".into());
    }
    Ok(None)
}

/// A new subagent's harness: the package, the authority it may not exceed, its budget and the
/// frame its first run is charged to.
pub(super) struct SubHarness {
    pub(super) resolved: crate::ratio::SubagentHarness,
    pub(super) parent: ::ratio::frame::Scope,
    pub(super) carve: crate::ratio::Carve,
    pub(super) frame: Option<crate::ratio::RunFrame>,
}
