//! The profile hooks: the choices a harness package may take over from the engine (compaction,
//! spawning, review, tool gating), each with the engine's behaviour as the default.
//!
//! A hook is an optional `pub harness hook_<name>` in the package's entry module, beside a
//! `pub const HOOKS_VERSION`. It is pure: a package whose hook can make any effect or touch
//! package state does not load, and it runs with no host, so an effect has nothing to answer it.
//! Its answer can only narrow what the engine already allows: a tool verdict has no "allow", and
//! a spawn choice is cut to what the delegating agent could have asked for itself. A hook that
//! fails leaves the engine default with a notice, except tool gating, which denies the call.
//!
//! The floor and the permission rules stay the engine's: a call site asks the hook before the
//! permission decision, which is taken as it would be without it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ::ratio::frame::{Context, Location, Mode, Scope, Sees, Session, ToolPat, ToolSet};
use ::ratio::interp::{Entry, Machine, Suspend};
use ::ratio::ir::{ItemId, ItemKind};
use ::ratio::{CancelToken, Labels, Limits, Outcome, Prepared};
use serde::Deserialize;

use super::Program;
use super::program::{ACTING, EFFECT_NODE, items, quoted_after, references};

/// The version of the hook interface: what a package with hooks declares as `HOOKS_VERSION`.
pub const HOOKS_VERSION: i64 = 1;

/// Names under this prefix are kept for hooks.
const PREFIX: &str = "hook_";

/// How a model-authored package is named. Such a package gets no hooks.
const AUTHORED: &str = "authored:";

/// The responsibility a hook takes over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HookKind {
    /// `hook_compact(tokens: Int, window: Int)`
    Compact,
    /// `hook_spawn(task, model, location: Untrusted<Str>, tokens: Int, role, requested:
    /// Untrusted<Str>)`
    Spawn,
    /// `hook_review(summary: Untrusted<Str>, required: Bool)`
    Review,
    /// `hook_tool(tool: Untrusted<Str>, arguments: Untrusted<Str>)`
    Tool,
}

impl HookKind {
    const ALL: [HookKind; 4] = [Self::Compact, Self::Spawn, Self::Review, Self::Tool];

    /// The harness's name in the package.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Compact => "hook_compact",
            Self::Spawn => "hook_spawn",
            Self::Review => "hook_review",
            Self::Tool => "hook_tool",
        }
    }
}

/// The hooks a package defines, as found when it was loaded.
#[derive(Debug, Clone, Default)]
pub struct Hooks {
    entries: BTreeMap<HookKind, Entry>,
    /// What the session is told about the package's hooks (a `hook_*` name that is none).
    pub notices: Vec<String>,
}

impl Hooks {
    /// The hooks the package defines.
    #[must_use]
    pub fn defined(&self) -> Vec<HookKind> {
        self.entries.keys().copied().collect()
    }
}

/// The hooks of `package`, from the harnesses of its entry module `path`.
///
/// # Errors
///
/// A hook that has an effect or uses state, that cannot be given its arguments, or a package
/// with hooks and no `HOOKS_VERSION` this engine knows. The package does not load: dropping a
/// gating hook would open what it was written to deny.
pub(super) fn load(
    program: &::ratio::ir::Program,
    prepared: &Prepared,
    package: &str,
    path: &str,
) -> Result<Hooks, String> {
    let mut hooks = Hooks::default();
    if package.starts_with(AUTHORED) {
        return Ok(hooks);
    }
    let found: BTreeSet<String> = prepared
        .loaded()
        .harnesses
        .into_iter()
        .filter_map(|origin| match origin {
            ::ratio::frame::FrameOrigin::Harness {
                package: own, key, ..
            } if *own == *package => {
                let (at, name) = key.rsplit_once("::")?;
                (at == path && name.starts_with(PREFIX)).then(|| name.to_owned())
            }
            _ => None,
        })
        .collect();
    for name in found {
        let Some(kind) = HookKind::ALL.into_iter().find(|k| k.name() == name) else {
            hooks.notices.push(format!(
                "{package} declares `{name}`, which is no hook of this engine: it is not run"
            ));
            continue;
        };
        let entry = prepared
            .find_in(package, path, &name)
            .ok_or_else(|| format!("the hook `{name}` cannot be run"))?;
        ::ratio::offerable(prepared, entry).map_err(|e| format!("the hook `{name}` is {e}"))?;
        if let Some(effect) = effect_of(program, package, path, &name) {
            return Err(format!(
                "the hook `{name}` uses `{effect}`: a hook may have no effect"
            ));
        }
        hooks.entries.insert(kind, entry);
    }
    if !hooks.entries.is_empty() && version_of(program, package, path) != Some(HOOKS_VERSION) {
        return Err(format!(
            "a package with hooks declares `pub const HOOKS_VERSION = {HOOKS_VERSION}`"
        ));
    }
    Ok(hooks)
}

/// The id of the item `name` of `package`'s module at `path`.
fn item_id(
    program: &::ratio::ir::Program,
    package: &str,
    path: &str,
    name: &str,
) -> Option<ItemId> {
    items(program).map(|(id, _)| id).find(|id| {
        program.modules.get(id.module as usize).is_some_and(|m| {
            m.package == package
                && m.path == path
                && m.items
                    .get(id.item as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|item| item.name == name)
        })
    })
}

/// The `HOOKS_VERSION` of the module, when it is written as a number.
fn version_of(program: &::ratio::ir::Program, package: &str, path: &str) -> Option<i64> {
    let id = item_id(program, package, path, "HOOKS_VERSION")?;
    let (_, item) = items(program).find(|(at, _)| *at == id)?;
    let ItemKind::Const { value, .. } = &item.kind else {
        return None;
    };
    let form = format!("{:?}", value.kind);
    form.strip_prefix("Lit(Int(")?
        .strip_suffix("))")?
        .parse()
        .ok()
}

/// An effect or a use of state anywhere the harness `name` reaches, if there is one.
fn effect_of(
    program: &::ratio::ir::Program,
    package: &str,
    path: &str,
    name: &str,
) -> Option<String> {
    let all: BTreeMap<ItemId, &::ratio::ir::Item> = items(program).collect();
    let Some(start) = item_id(program, package, path, name) else {
        return Some("an item that was not found".to_owned());
    };
    let mut reached = BTreeSet::from([start]);
    let mut waiting = vec![start];
    while let Some(id) = waiting.pop() {
        let Some(item) = all.get(&id) else { continue };
        if matches!(item.kind, ItemKind::State { .. }) {
            return Some("state".to_owned());
        }
        let form = format!("{:?}", item.kind);
        let called = quoted_after(&form, EFFECT_NODE).next();
        let passed = quoted_after(&form, "Builtin(\"").find(|builtin| {
            builtin.starts_with("state.") || ACTING.iter().any(|m| builtin.starts_with(m))
        });
        if let Some(effect) = called.or(passed) {
            return Some(effect);
        }
        waiting.extend(references(&form).filter(|next| reached.insert(*next)));
    }
    None
}

/// What a hook answered, or the default and why.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hooked<T> {
    pub value: T,
    /// For the session, when the hook failed or asked for more than it may.
    pub notice: Option<String>,
}

/// What the compaction hook may set: only when to compact.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompactChoice {
    /// The conversation size, in the model's tokens, above which it is compacted: between half
    /// the window and the window. The engine never waits past its own fit budget.
    pub at_tokens: Option<u64>,
}

impl CompactChoice {
    fn at_tokens_outside(&self, least: u64, most: u64) -> bool {
        self.at_tokens.is_some_and(|at| at < least || at > most)
    }
}

/// What the review hook may set: more review, never less.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReviewChoice {
    pub require: bool,
    pub instructions: Option<String>,
    /// What to do with a subagent's report; `None` leaves it to the engine.
    pub decision: Option<ReviewDecision>,
}

/// What the review hook says to do with a subagent's report. Retries stay within the engine's
/// own limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Accept,
    Retry,
    Stop,
}

/// What a spawn is about to be started with.
#[derive(Debug, Clone, Copy)]
pub struct SpawnRequest<'a> {
    pub task: &'a str,
    pub role: &'a str,
    /// The model the call or the agent file asked for; empty when none.
    pub requested: &'a str,
    pub model: &'a str,
    pub location: Location,
    pub tokens: u64,
}

/// What the delegating agent could have asked for itself under the user's settings.
#[derive(Debug, Clone, Copy)]
pub struct SpawnBounds<'a> {
    pub models: &'a [String],
    pub location: Location,
    /// `None`: no budget of its own to stay within.
    pub tokens: Option<u64>,
}

/// What the spawn hook changes; `None` keeps the engine's choice.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpawnChoice {
    /// The subagent is not to start.
    pub refused: bool,
    pub model: Option<String>,
    pub location: Option<Location>,
    pub tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SpawnAnswer {
    refuse: bool,
    model: Option<String>,
    location: Option<String>,
    tokens: Option<u64>,
}

/// What the tool hook says about a call. There is no "allow": the engine still decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolVerdict {
    #[default]
    Keep,
    /// Not offered to the model, and refused when called.
    Hide,
    Deny,
}

impl ToolVerdict {
    /// Whether the call may run, given whether the engine's own decision lets it.
    #[must_use]
    pub fn narrow(self, engine_allows: bool) -> bool {
        engine_allows && self == Self::Keep
    }
}

/// The hooks of an agent's pinned harness; every default is what the engine does without one.
pub trait ProfileHook {
    fn compact(&self, _tokens: u64, _window: u64) -> Hooked<CompactChoice> {
        Hooked::default()
    }

    fn spawn(&self, _request: SpawnRequest<'_>, _bounds: SpawnBounds<'_>) -> Hooked<SpawnChoice> {
        Hooked::default()
    }

    fn review(&self, _summary: &str, required: bool) -> Hooked<ReviewChoice> {
        Hooked {
            value: ReviewChoice {
                require: required,
                instructions: None,
                decision: None,
            },
            notice: None,
        }
    }

    fn tool(&self, _tool: &str, _arguments: &str) -> Hooked<ToolVerdict> {
        Hooked::default()
    }
}

/// An agent with no pinned harness.
#[derive(Debug, Clone, Copy, Default)]
pub struct EngineDefaults;

impl ProfileHook for EngineDefaults {}

/// What one hook call may use.
#[derive(Debug, Clone, Copy)]
pub struct HookLimits {
    pub interpreter: Limits,
    pub timeout: Duration,
}

impl Default for HookLimits {
    fn default() -> Self {
        Self {
            interpreter: Limits {
                steps: 200_000,
                // Room for the arguments of a large write, which are decoded into it.
                heap: 32 * 1024 * 1024,
                call_depth: 64,
            },
            timeout: Duration::from_millis(250),
        }
    }
}

/// The hooks of a pinned package, for every agent that runs it, root or subagent.
#[derive(Debug, Clone)]
pub struct PinnedHooks {
    package: String,
    prepared: Arc<Prepared>,
    hooks: Hooks,
    limits: HookLimits,
}

impl PinnedHooks {
    /// With `ratio.enabled` off there is no hook at all.
    #[must_use]
    pub fn new(program: &Program, ratio_enabled: bool) -> Self {
        Self {
            package: program.name.clone(),
            prepared: Arc::clone(&program.prepared),
            hooks: if ratio_enabled {
                program.hooks.clone()
            } else {
                Hooks::default()
            },
            limits: HookLimits::default(),
        }
    }

    /// Whether the package has this hook.
    #[must_use]
    pub fn defines(&self, kind: HookKind) -> bool {
        self.hooks.entries.contains_key(&kind)
    }

    #[must_use]
    pub fn with_limits(mut self, limits: HookLimits) -> Self {
        self.limits = limits;
        self
    }

    /// What the hook returned, as JSON; `None` when the package has no such hook. The error
    /// says how it failed in fixed words: nothing the hook or its arguments wrote.
    fn call(
        &self,
        kind: HookKind,
        arguments: &serde_json::Value,
    ) -> Option<Result<String, &'static str>> {
        let entry = *self.hooks.entries.get(&kind)?;
        Some(self.evaluate(entry, &arguments.to_string()))
    }

    fn evaluate(&self, entry: Entry, arguments: &str) -> Result<String, &'static str> {
        let limits = self.limits.interpreter;
        let started = Instant::now();
        let arguments =
            ::ratio::decode_arguments(&self.prepared, entry, arguments, Labels::NONE, limits.heap)
                .map_err(|_| "could not be given its arguments")?;
        let session = Session {
            scope: Scope {
                tools: ToolSet::of(std::iter::empty::<ToolPat>()),
                mode: Mode::Plan,
                sees: Sees::NONE,
                attended: false,
                memory_writes: false,
                commitments: Default::default(),
                context: Context::Fresh,
                ..Scope::session()
            },
            root: Arc::from("hook"),
        };
        let mut machine = Machine::with_session(
            Arc::clone(&self.prepared),
            entry,
            arguments,
            limits,
            CancelToken::new(),
            &session,
        )
        .map_err(|_| "did not start")?;
        loop {
            if started.elapsed() >= self.limits.timeout {
                return Err("ran out of time");
            }
            match machine.run() {
                Suspend::Yield => {}
                Suspend::Done(Outcome::Returned(value)) if value.scan().is_empty() => {
                    return Ok(::ratio::interp::to_json_text(&self.prepared, &value));
                }
                Suspend::Done(Outcome::Returned(_)) => return Err("returned a secret"),
                Suspend::Done(Outcome::Raised(_)) => {
                    return Err("raised an error or passed a limit");
                }
                _ => return Err("asked for something a hook may not have"),
            }
        }
    }

    fn failed(&self, kind: HookKind, how: &str, then: &str) -> Option<String> {
        Some(format!(
            "the hook `{}` of {} {how}; {then}",
            kind.name(),
            self.package
        ))
    }

    /// The answer of a hook whose failure leaves the engine's default.
    fn answer<T: serde::de::DeserializeOwned>(
        &self,
        kind: HookKind,
        arguments: &serde_json::Value,
    ) -> Option<Result<T, Option<String>>> {
        let answered = self.call(kind, arguments)?.and_then(|json| {
            serde_json::from_str(&json).map_err(|_| "answered in the wrong shape")
        });
        Some(answered.map_err(|how| self.failed(kind, how, "the engine's default is used")))
    }
}

impl ProfileHook for PinnedHooks {
    fn compact(&self, tokens: u64, window: u64) -> Hooked<CompactChoice> {
        let arguments = serde_json::json!({ "tokens": tokens, "window": window });
        match self.answer::<CompactChoice>(HookKind::Compact, &arguments) {
            None => EngineDefaults.compact(tokens, window),
            Some(Ok(value)) => {
                let least = (window as f64 * crate::compact::MIN_TRIGGER) as u64;
                let out = value.at_tokens_outside(least, window);
                if out {
                    let then = "the engine's default is used";
                    return Hooked {
                        value: CompactChoice::default(),
                        notice: self.failed(HookKind::Compact, "answered out of range", then),
                    };
                }
                Hooked {
                    value,
                    notice: None,
                }
            }
            Some(Err(notice)) => Hooked {
                notice,
                ..Hooked::default()
            },
        }
    }

    fn spawn(&self, request: SpawnRequest<'_>, bounds: SpawnBounds<'_>) -> Hooked<SpawnChoice> {
        let arguments = serde_json::json!({
            "task": request.task,
            "model": request.model,
            "location": location_name(request.location),
            "tokens": request.tokens,
            "role": request.role,
            "requested": request.requested,
        });
        let answer: SpawnAnswer = match self.answer(HookKind::Spawn, &arguments) {
            None => return EngineDefaults.spawn(request, bounds),
            Some(Ok(answer)) => answer,
            Some(Err(notice)) => {
                return Hooked {
                    notice,
                    ..Hooked::default()
                };
            }
        };
        if answer.refuse {
            return Hooked {
                value: SpawnChoice {
                    refused: true,
                    ..SpawnChoice::default()
                },
                notice: None,
            };
        }
        let mut refused = Vec::new();
        let model = answer.model.filter(|model| {
            let may = bounds.models.contains(model);
            if !may {
                refused.push("model");
            }
            may
        });
        let location = answer.location.and_then(|name| {
            let location = Location::ALL
                .into_iter()
                .find(|l| location_name(*l) == name)
                .filter(|l| bounds.location == Location::Any || *l == bounds.location);
            if location.is_none() {
                refused.push("location");
            }
            location
        });
        let tokens = answer
            .tokens
            .map(|tokens| bounds.tokens.map_or(tokens, |most| tokens.min(most)));
        let notice = (!refused.is_empty())
            .then(|| {
                let then = "the engine's own is used";
                let how = format!("asked for a {} the agent may not", refused.join(" and a "));
                self.failed(HookKind::Spawn, &how, then)
            })
            .flatten();
        Hooked {
            value: SpawnChoice {
                refused: false,
                model,
                location,
                tokens,
            },
            notice,
        }
    }

    fn review(&self, summary: &str, required: bool) -> Hooked<ReviewChoice> {
        let arguments = serde_json::json!({ "summary": summary, "required": required });
        match self.answer::<ReviewChoice>(HookKind::Review, &arguments) {
            None => EngineDefaults.review(summary, required),
            Some(Ok(mut value)) => {
                value.require |= required;
                Hooked {
                    value,
                    notice: None,
                }
            }
            Some(Err(notice)) => Hooked {
                notice,
                ..EngineDefaults.review(summary, required)
            },
        }
    }

    fn tool(&self, tool: &str, arguments: &str) -> Hooked<ToolVerdict> {
        let input = serde_json::json!({ "tool": tool, "arguments": arguments });
        let Some(answered) = self.call(HookKind::Tool, &input) else {
            return Hooked::default();
        };
        match answered
            .and_then(|json| serde_json::from_str(&json).map_err(|_| "answered in the wrong shape"))
        {
            Ok(value) => Hooked {
                value,
                notice: None,
            },
            Err(how) => Hooked {
                value: ToolVerdict::Deny,
                notice: self.failed(HookKind::Tool, how, "the call is denied"),
            },
        }
    }
}

fn location_name(location: Location) -> &'static str {
    match location {
        Location::Local => "local",
        Location::Cloud => "cloud",
        Location::Any => "any",
    }
}

#[cfg(test)]
mod tests;
