//! A Ratio package compiled for a turn: loaded through a registry (the daemon's sources, or a
//! test's), checked, lowered and prepared, with the identity a run reports and pins (its
//! qualified name, version, IR hash and closure hash) and its `@turn` entry.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ::ratio::frame::FrameOrigin;
use ::ratio::interp::Entry;
use ::ratio::ir::{ItemId, ItemKind};
use ::ratio::{Prepared, QualifiedName, Registry, StdRegistry};

/// Why a package could not be compiled: its diagnostics, as text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{name}: {problems}")]
pub struct ProgramError {
    pub name: String,
    pub problems: String,
}

/// A harness a program declares with `tool`, which its model can call, and what its closure can
/// do: itself with every function, harness and tool it can reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramTool {
    /// The name the model calls it by (`ratio__<package>__<tool>`).
    pub name: String,
    /// What the package says it does, as the model reads it.
    pub description: String,
    /// The built-ins with effects its closure uses. A frame it runs in may allow fewer.
    pub effects: BTreeSet<String>,
    /// The engine's tools its closure names. A tool it picks at run time is not among them, so
    /// this is never a list of all it can call.
    pub named_tools: BTreeSet<String>,
}

/// A package ready to run.
#[derive(Debug, Clone)]
pub struct Program {
    /// Tuned values the root turn runs with: only a candidate being evaluated has any.
    pub overlay: Option<Arc<::ratio::overlay::ApprovedOverlay>>,
    /// The qualified name (`user:consul`).
    pub name: String,
    /// The `version` of its `meta`, when it has one.
    pub version: Option<String>,
    /// The IR hash of the package, in hexadecimal.
    pub hash: String,
    /// The closure hash (the package with everything it imports), in hexadecimal.
    pub closure_hash: String,
    pub prepared: Arc<Prepared>,
    /// The load `prepared` came from, which a turn composes its declared packages with.
    pub(super) loaded: Arc<::ratio::Loaded>,
    /// Where the packages the user's settings name are loaded from, when the host has one.
    pub(super) registry: Option<super::declared::Declarable>,
    /// Every built-in that makes an effect, by name, over the whole program (imports included).
    pub effects: BTreeSet<String>,
    /// The harnesses declared with `tool`, over the whole program, in source order.
    pub tools: Vec<ProgramTool>,
    /// The IR's `prompts` lines (`prompts "<builtin>" <sha256>`): the built-in prompt texts the
    /// package uses, which its hash covers.
    pub prompts: Vec<String>,
    /// The package's fixed texts (`main.ratio::ROLE`, `main.ratio::greet.instruct[0]`) and
    /// their text, from the IR, for `--print-prompt --harness`.
    pub constants: Vec<(String, String)>,
    /// The `@turn` entry: its module path, its name and the origin its frame carries.
    turn: Option<(String, String)>,
    /// The `@task` entry (a subagent's), as `turn` is found.
    task: Option<(String, String)>,
    /// Why the package's `@turn` entry cannot run, when it has one that cannot. None since
    /// Ratio 0.7.0: an entry is found in the package's own modules (`Prepared::find_in`), so
    /// an imported package's item of the same module path and name never stands in for it.
    pub turn_problem: Option<String>,
    /// The profile hooks of the entry module ([`super::hooks`]).
    pub hooks: super::hooks::Hooks,
}

impl Program {
    /// The registry `meta.harness` packages named by settings are loaded from.
    pub fn declare_from(&mut self, registry: super::declared::Declarable) {
        self.registry = Some(registry);
    }

    /// The `@turn` entry, as the evaluation starts it, and the origin its frame carries.
    pub fn turn_entry(&self) -> Option<(Entry, FrameOrigin)> {
        self.entry_of(self.turn.as_ref()?)
    }

    /// The `@task` entry, as a subagent starts it, and the origin its frame carries.
    pub fn task_entry(&self) -> Option<(Entry, FrameOrigin)> {
        self.entry_of(self.task.as_ref()?)
    }

    /// Whether the package has a `@task` entry.
    pub fn has_task(&self) -> bool {
        self.task.is_some()
    }

    fn entry_of(&self, (path, name): &(String, String)) -> Option<(Entry, FrameOrigin)> {
        // In this package only: an import's `main.ratio::turn` (Emperor imports Consul) is
        // never the entry.
        let entry = self.prepared.find_in(&self.name, path, name)?;
        let key = format!("{path}::{name}");
        let origin = self
            .prepared
            .loaded()
            .harnesses
            .into_iter()
            .find_map(|h| match h {
                FrameOrigin::Harness {
                    package,
                    entry_hash,
                    key: k,
                } if *k == *key && *package == *self.name => Some(FrameOrigin::Entry {
                    package,
                    entry_hash,
                    key: k,
                }),
                _ => None,
            })?;
        Some((entry, origin))
    }
}

fn error(name: &str, problems: impl IntoIterator<Item = String>) -> ProgramError {
    let problems: Vec<String> = problems.into_iter().take(20).collect();
    ProgramError {
        name: name.to_owned(),
        problems: problems.join("; "),
    }
}

/// The names of the built-ins with effects in a lowered program: every effect node's built-in.
pub(super) fn effects_of(program: &::ratio::ir::Program) -> BTreeSet<String> {
    // The IR's debug form names every effect node as `Effect { builtin: "<name>", .. }`; reading
    // it keeps this independent of the IR's expression forms, which change between releases.
    quoted_after(&format!("{program:?}"), EFFECT_NODE).collect()
}

/// How the IR's debug form writes an effect node, up to its built-in's name.
pub(super) const EFFECT_NODE: &str = "Effect { builtin: \"";

/// Where the IR's debug form writes the name of an engine's tool: in a tool set or typed as one,
/// and as the fixed first argument of `tools.call_tool`.
const TOOL_NAMES: [&str; 2] = [
    "ToolName(\"",
    "Effect { builtin: \"tools.call_tool\", args: [Expr { kind: Lit(Str(\"",
];

/// The modules whose built-ins act outside the program.
pub(super) const ACTING: [&str; 7] = [
    "tools.",
    "model.",
    "agents.",
    "memory.",
    "commitments.",
    "session.",
    "context.",
];

/// Each text in `debug` that follows `marker` up to the closing quote. The debug form escapes the
/// quotes in a program's own strings, so none of those reads as a marker that ends in one.
pub(super) fn quoted_after<'a>(
    debug: &'a str,
    marker: &'a str,
) -> impl Iterator<Item = String> + 'a {
    debug.match_indices(marker).filter_map(move |(at, _)| {
        let rest = &debug[at + marker.len()..];
        rest.find('"').map(|end| rest[..end].to_owned())
    })
}

/// The items that `debug`, an item's debug form, refers to.
pub(super) fn references(debug: &str) -> impl Iterator<Item = ItemId> + '_ {
    const MARKER: &str = "ItemId { module: ";
    debug.match_indices(MARKER).filter_map(|(at, _)| {
        let rest = &debug[at + MARKER.len()..];
        let (module, item) = rest[..rest.find(" }")?].split_once(", item: ")?;
        Some(ItemId {
            module: module.parse().ok()?,
            item: item.parse().ok()?,
        })
    })
}

/// Every lowered item of `program`, by its id.
pub(super) fn items(
    program: &::ratio::ir::Program,
) -> impl Iterator<Item = (ItemId, &::ratio::ir::Item)> {
    (0u32..).zip(&program.modules).flat_map(|(module, m)| {
        (0u32..)
            .zip(&m.items)
            .filter_map(move |(item, i)| Some((ItemId { module, item }, i.as_ref()?)))
    })
}

/// The program's `tool` declarations with what each one's closure can do.
fn tools_of(program: &::ratio::ir::Program) -> Vec<ProgramTool> {
    let declared: Vec<_> = items(program)
        .filter_map(|(id, item)| match &item.kind {
            ItemKind::Harness {
                tool: Some(tool), ..
            } => Some((id, tool)),
            _ => None,
        })
        .collect();
    if declared.is_empty() {
        return Vec::new();
    }
    let forms: BTreeMap<ItemId, String> = items(program)
        .map(|(id, item)| (id, format!("{:?}", item.kind)))
        .collect();
    declared
        .iter()
        .map(|(id, tool)| {
            let mut reached = BTreeSet::from([*id]);
            let mut waiting = vec![*id];
            let mut effects = BTreeSet::new();
            let mut named_tools = BTreeSet::new();
            while let Some(form) = waiting.pop().map(|id| forms.get(&id)) {
                let Some(form) = form else { continue };
                effects.extend(quoted_after(form, EFFECT_NODE));
                // A built-in passed on as a value is called wherever the value goes.
                effects.extend(
                    quoted_after(form, "Builtin(\"")
                        .filter(|name| ACTING.iter().any(|module| name.starts_with(module))),
                );
                named_tools.extend(TOOL_NAMES.iter().flat_map(|at| quoted_after(form, at)));
                // A tool it offers to a model is named, not referred to, and runs under it.
                let offered = declared
                    .iter()
                    .filter(|(_, t)| form.contains(&format!("\"{}\"", t.name)))
                    .map(|(own, _)| *own);
                waiting.extend(
                    references(form)
                        .chain(offered)
                        .filter(|next| reached.insert(*next)),
                );
            }
            named_tools.retain(|name| !declared.iter().any(|(_, t)| t.name == *name));
            ProgramTool {
                name: tool.name.clone(),
                description: tool.description.clone(),
                effects,
                named_tools,
            }
        })
        .collect()
}

/// Compiles package `name` (`user:consul`) from `registry`, with this release's built-in
/// packages (`std:`).
///
/// # Errors
///
/// When the package does not load, check, lower or prepare, with its diagnostics.
pub fn compile(registry: &dyn Registry, name: &str) -> Result<Program, ProgramError> {
    let qualified = QualifiedName::parse(name)
        .map_err(|e| error(name, [format!("not a package name: {e}")]))?;
    let builtin = StdRegistry::embedded();
    let loaded = ::ratio::Loader::new(registry, &builtin).load(&qualified);
    compile_loaded(&loaded, name)
}

/// [`compile`] for a package already loaded, as a candidate patch gives one.
pub(super) fn compile_loaded(
    loaded: &::ratio::Loaded,
    name: &str,
) -> Result<Program, ProgramError> {
    if !loaded.is_clean() {
        let mut problems: Vec<String> =
            loaded.diagnostics.iter().map(ToString::to_string).collect();
        for m in &loaded.modules {
            problems.extend(m.syntax.iter().map(|d| format!("{}: {d}", m.describe())));
        }
        if loaded.entry.is_none() {
            problems.push("the package was not found".to_owned());
        }
        return Err(error(name, problems));
    }
    let checked = ::ratio::check(loaded);
    if !checked.is_clean() {
        return Err(error(
            name,
            checked
                .diagnostics
                .iter()
                .filter(|d| !d.code.is_warning())
                .map(ToString::to_string),
        ));
    }
    let program = ::ratio::lower(loaded, &checked).map_err(|e| error(name, [e.to_string()]))?;
    let prepared = ::ratio::prepare(&program).map_err(|e| error(name, [e.to_string()]))?;
    let index = program.packages.iter().position(|p| p.name == name);
    let prompts = index
        .and_then(|i| ::ratio::ir::canon::canonical_text(&program, i))
        .map(|text| {
            text.lines()
                .filter(|line| line.starts_with("prompts "))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let constants = index
        .map(|i| {
            ::ratio::constant_texts(&program, i)
                .into_iter()
                .map(|t| (t.name(), t.text))
                .collect()
        })
        .unwrap_or_default();
    let package = program
        .packages
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| {
            error(
                name,
                ["the lowered program does not hold the package".to_owned()],
            )
        })?;
    let version = loaded
        .entry
        .and_then(|id| loaded.module(id))
        .and_then(|m| ::ratio::names::version_of(&m.ast))
        .map(|v| v.to_string());
    let entry = |kind: &str| {
        program.signatures.iter().find_map(|sig| {
            if sig.entry.as_deref() != Some(kind) {
                return None;
            }
            let module = program.modules.get(sig.item.module as usize)?;
            if module.package != name {
                return None;
            }
            let item = module.items.get(sig.item.item as usize)?.as_ref()?;
            Some((module.path.clone(), item.name.clone()))
        })
    };
    let turn = entry("turn");
    let task = entry("task");
    let turn_problem = None;
    let at = turn
        .as_ref()
        .or(task.as_ref())
        .map_or("main.ratio", |(path, _)| path.as_str());
    let hooks =
        super::hooks::load(&program, &prepared, name, at).map_err(|why| error(name, [why]))?;
    Ok(Program {
        loaded: Arc::new(loaded.clone()),
        registry: None,
        overlay: None,
        name: name.to_owned(),
        version,
        hash: package.hash_hex(),
        closure_hash: package.closure_hash_hex(),
        effects: effects_of(&program),
        tools: tools_of(&program),
        prompts,
        constants,
        prepared,
        turn,
        task,
        turn_problem,
        hooks,
    })
}

/// How the `@turn` entry sets the main conversation's system prompt: `system` (replace) or
/// `system_append` (append), with its rendered text, for `--print-prompt --harness`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainSystemText {
    Replace(String),
    Append(String),
}

impl Program {
    /// The entry's main system prompt, found by opening the entry on Ratio's scripted host with
    /// no script: the entry's frame is opened (where the prompt is rendered) and the first
    /// effect after it fails, so no model is called and nothing outside the process is touched.
    /// `None` when the entry sets neither or the package has no `@turn` entry.
    pub fn main_system(&self) -> Option<MainSystemText> {
        use ::ratio::frame::{Context, MainSystem, Scope};
        let (entry, origin) = self.turn_entry()?;
        let mut scope = Scope::session();
        scope.context = Context::Main;
        let host = Arc::new(::ratio::ScriptedHost::new("turn", scope));
        host.load(&self.prepared);
        host.start_entry(origin);
        let session = host.session();
        let turn = ::ratio::Value::record(vec![
            ("message", ::ratio::Value::text("")),
            ("payloads", ::ratio::Value::list(Vec::new()).ok()?),
            ("attachments", ::ratio::Value::list(Vec::new()).ok()?),
            ("index", ::ratio::Value::int(0)),
            ("resumed", ::ratio::Value::bool(false)),
        ])
        .ok()?;
        let limits = ::ratio::Limits {
            steps: 200_000,
            ..::ratio::Limits::default()
        };
        let evaluation = ::ratio::evaluate_with(
            Arc::clone(&self.prepared),
            entry,
            vec![turn],
            limits,
            ::ratio::CancelToken::new(),
            &session,
            Arc::clone(&host) as Arc<dyn ::ratio::Host>,
        )
        .ok()?;
        let _ = ::ratio::block_on(evaluation);
        host.main_systems()
            .into_iter()
            .next()
            .map(|system| match system {
                MainSystem::Replace(text) => MainSystemText::Replace(text.to_string()),
                MainSystem::Append(text) => MainSystemText::Append(text.to_string()),
            })
    }
}
