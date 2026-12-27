//! Candidate changes a model proposes to a harness package (`harness_knobs`, `propose_overlay`,
//! `propose_tool`, `propose_patch`, `candidate_status`). Ratio checks every proposal
//! (`ratio::candidate::ops::dispatch`); this module only persists what passed, per environment,
//! and bounds it.
//!
//! **Candidates are data.** Nothing here is a registry: no harness name ever resolves to a
//! candidate, so no session runs one. An evaluation builds one on purpose.
//!
//! The folder holds `candidates/<digest>.json` and `evidence/<digest>.json`. A file that does
//! not parse, or has a version this build does not know, is skipped with a notice and never
//! overwritten. Promoted records are never evicted.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ::ratio::behavioral_diff::Version;
use ::ratio::candidate::ops::{CheckedBase, OperationContext, PatchContext, dispatch};
use ::ratio::candidate::{CandidateId, CandidateStore, Rationale, SessionKey};
use ::ratio::frame::Scope;
use ::ratio::host::{HostError, OpFamily, Operation};
use ::ratio::overlay::{ApprovedOverlay, Overlay};
use ::ratio::suite::{BuiltinCanary, CanaryRun, InputKind, LabEntry, LabOverlay};
use ::ratio::{CancelToken, Labels, Loaded, Prepared, QualifiedName, Registry, StdRegistry, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Program;
use super::lock;

/// The candidate tools, as the model names them.
pub(crate) const CANDIDATE_TOOLS: [&str; 5] = [
    "harness_knobs",
    "propose_overlay",
    "propose_tool",
    "propose_patch",
    "candidate_status",
];

/// An agent that has any of these is not offered the candidate tools: what it proposes could
/// otherwise reach the store by another route, or be done by an agent it starts.
pub(crate) const BARRED_TOOLS: [&str; 14] = [
    "run_command",
    "run_background",
    "run_script",
    "spawn_agent",
    "await_tasks",
    "steer_agent",
    "queue_agent",
    "list_agents",
    "resume_agent",
    "list_knowledge_agents",
    "ask_agent",
    "keep_as_knowledge",
    "delegate_chunks",
    "run_board",
];

pub(super) const RECORD_VERSION: u32 = 1;
const MAX_PACKAGES: usize = 16;
const MAX_CANDIDATES: usize = 32;
const MAX_EVIDENCE: usize = 64;
const KEY_BYTES: usize = 32;

/// One lock for every store: two sessions of one environment write the same folder.
static STORE_LOCK: Mutex<()> = Mutex::new(());

/// The checked bases a session may propose against.
pub trait CandidateTargets {
    /// The registry that holds `name`, when the session may change it: its selected package or
    /// an offered `user:` package, never `std:`.
    fn registry(&self, name: &str) -> Result<Box<dyn Registry>, String>;
}

/// One stored proposal: the model's inputs and what they were checked against.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    pub package: String,
    pub tool: String,
    pub inputs: serde_json::Value,
    pub base_closure: Option<String>,
    pub source_hash: Option<String>,
    /// Untrusted plain text, as the model wrote it.
    pub hypothesis: String,
    pub predicted_effect: String,
    /// The session that proposed it, whose key gives its id.
    pub session: String,
    /// Higher is more recently used.
    pub used: u64,
    pub promoted: bool,
}

/// One evidence record of a package.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub version: u32,
    pub package: String,
    pub at: u64,
    pub promoted: bool,
    pub data: serde_json::Value,
}

/// The files of one environment's candidates.
#[derive(Debug, Clone)]
pub struct CandidateDisk {
    dir: PathBuf,
}

impl CandidateDisk {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The readable candidate records, and a notice for each file left alone.
    pub fn candidates(&self, notices: &mut Vec<String>) -> Vec<(PathBuf, Record)> {
        read_all(&self.dir.join("candidates"), notices, |r: &Record| {
            r.version
        })
    }

    /// The readable evidence records.
    pub fn evidence(&self, notices: &mut Vec<String>) -> Vec<(PathBuf, Evidence)> {
        read_all(&self.dir.join("evidence"), notices, |r: &Evidence| {
            r.version
        })
    }

    /// Stores `record`, or refreshes it when the same proposal is stored already, and evicts
    /// what the bounds say.
    ///
    /// # Errors
    ///
    /// When the package holds only promoted candidates and is full, when the file of this
    /// proposal is unreadable (it is left as it is), or when it cannot be written.
    pub fn put(&self, mut record: Record) -> Result<PathBuf, String> {
        let _held = lock(&STORE_LOCK);
        let folder = self.dir.join("candidates");
        let path = folder.join(format!("{}.json", digest(&record)));
        let mut all = self.candidates(&mut Vec::new());
        record.used = all.iter().map(|(_, r)| r.used).max().unwrap_or(0) + 1;
        if path.exists() {
            let Some(at) = all.iter().position(|(p, _)| *p == path) else {
                return Err("a stored candidate file is unreadable and was left as it is".into());
            };
            record.promoted = all[at].1.promoted;
            write(&path, &record, true)?;
            return Ok(path);
        }
        // Room in the package: the least recently used unpromoted candidate goes.
        let mut same: Vec<_> = all
            .iter()
            .filter(|(_, r)| r.package == record.package)
            .cloned()
            .collect();
        same.sort_by_key(|(_, r)| r.used);
        let mut held = same.len();
        let mut gone = Vec::new();
        for (old, r) in &same {
            if held < MAX_CANDIDATES {
                break;
            }
            if !r.promoted {
                gone.push(old.clone());
                held -= 1;
            }
        }
        if held >= MAX_CANDIDATES {
            return Err(format!(
                "{} holds {MAX_CANDIDATES} promoted candidates, so it takes no more",
                record.package
            ));
        }
        write(&path, &record, false)?;
        remove(&gone);
        all.retain(|(p, _)| !gone.contains(p));
        all.push((path.clone(), record.clone()));
        // Room among packages with live (unpromoted) candidates.
        let mut live: BTreeMap<&str, u64> = BTreeMap::new();
        for (_, r) in all.iter().filter(|(_, r)| !r.promoted) {
            let used = live.entry(&r.package).or_default();
            *used = (*used).max(r.used);
        }
        let mut order: Vec<(u64, &str)> = live.iter().map(|(p, u)| (*u, *p)).collect();
        order.sort_unstable();
        let over = order.len().saturating_sub(MAX_PACKAGES);
        for (_, package) in order.into_iter().take(over) {
            let gone: Vec<PathBuf> = all
                .iter()
                .filter(|(_, r)| !r.promoted && r.package == package)
                .map(|(p, _)| p.clone())
                .collect();
            remove(&gone);
        }
        Ok(path)
    }

    /// Marks a candidate as used now.
    pub fn touch(&self, path: &Path) {
        let _held = lock(&STORE_LOCK);
        let all = self.candidates(&mut Vec::new());
        let next = all.iter().map(|(_, r)| r.used).max().unwrap_or(0) + 1;
        if let Some((path, record)) = all.into_iter().find(|(p, _)| p == path) {
            let _ = write(
                &path,
                &Record {
                    used: next,
                    ..record
                },
                true,
            );
        }
    }

    /// Adds an evidence record of `package`, evicting the oldest unpromoted one when it has
    /// [`MAX_EVIDENCE`].
    ///
    /// # Errors
    ///
    /// When every record of the package is promoted, or it cannot be written.
    pub fn add_evidence(&self, package: &str, data: serde_json::Value) -> Result<PathBuf, String> {
        let _held = lock(&STORE_LOCK);
        let all = self.evidence(&mut Vec::new());
        let at = all.iter().map(|(_, r)| r.at).max().unwrap_or(0) + 1;
        let mut same: Vec<_> = all
            .into_iter()
            .filter(|(_, r)| r.package == package)
            .collect();
        same.sort_by_key(|(_, r)| r.at);
        let mut gone = Vec::new();
        if same.len() >= MAX_EVIDENCE {
            let Some((oldest, _)) = same.iter().find(|(_, r)| !r.promoted) else {
                return Err(format!(
                    "{package} holds {MAX_EVIDENCE} promoted evidence records, so it takes no more"
                ));
            };
            gone.push(oldest.clone());
        }
        let record = Evidence {
            version: RECORD_VERSION,
            package: package.to_owned(),
            at,
            promoted: false,
            data,
        };
        let path = self
            .dir
            .join("evidence")
            .join(format!("{}.json", digest(&record)));
        write(&path, &record, false)?;
        remove(&gone);
        Ok(path)
    }
}

/// The candidate tools of one session.
pub struct Candidates {
    disk: CandidateDisk,
    session: String,
    store: Mutex<CandidateStore>,
    key: [u8; KEY_BYTES],
    /// Candidate ids of this session and the files that hold them.
    ids: Mutex<HashMap<u64, PathBuf>>,
    /// The answer each candidate's evaluation gave: one per candidate and session, so that a
    /// program cannot probe the held-out cases by asking again.
    evaluated: Mutex<HashMap<u64, String>>,
    loaded: Mutex<bool>,
}

impl Candidates {
    /// The session's candidates in the environment folder `dir`. Its key is kept in
    /// `key_path`, beside the session's journal, and made on first use.
    ///
    /// # Errors
    ///
    /// When the key can neither be read nor made.
    pub fn open(dir: PathBuf, key_path: &Path, session: &str) -> Result<Self, String> {
        let key = session_key(key_path)?;
        Ok(Self {
            disk: CandidateDisk::new(dir),
            session: session.to_owned(),
            store: Mutex::new(CandidateStore::new(SessionKey::new(key))),
            key,
            ids: Mutex::default(),
            evaluated: Mutex::default(),
            loaded: Mutex::new(false),
        })
    }

    /// The stored name of this session's candidate `id`.
    pub(crate) fn stored_name(&self, id: u64) -> Option<String> {
        lock(&self.ids)
            .get(&id)
            .and_then(|path| Some(path.file_stem()?.to_str()?.to_owned()))
    }

    /// What the evaluation of `id` answered earlier in this session.
    pub(crate) fn evaluation(&self, id: u64) -> Option<String> {
        lock(&self.evaluated).get(&id).cloned()
    }

    pub(crate) fn keep_evaluation(&self, id: u64, answer: &str) {
        lock(&self.evaluated).insert(id, answer.to_owned());
    }

    /// Runs one candidate tool. `notices` receives what the user should be told.
    ///
    /// # Errors
    ///
    /// What the model is told of a refusal.
    pub fn call(
        &self,
        tool: &str,
        arguments: &str,
        targets: &dyn CandidateTargets,
        notices: &mut Vec<String>,
    ) -> Result<String, String> {
        self.load(targets, notices);
        let inputs: serde_json::Value =
            serde_json::from_str(arguments).map_err(|e| format!("invalid arguments: {e}"))?;
        if tool == "candidate_status" {
            let id = inputs["id"].as_i64().ok_or("`id` must be an integer")?;
            let operation = operation(tool, vec![("id", Value::int(id))]);
            let prepared = any_prepared()?;
            let answer = run(&self.store, &operation, &prepared, None, None, &|_| {})?;
            let path = u64::try_from(id)
                .ok()
                .and_then(|id| lock(&self.ids).get(&id).cloned());
            if let Some(path) = path {
                self.disk.touch(&path);
            }
            return Ok(answer);
        }
        let name = text(&inputs, "name")?;
        if tool == "harness_knobs" {
            let base = Base::load(targets, name)?;
            let operation = operation(tool, vec![("name", Value::text(name))]);
            return run(
                &self.store,
                &operation,
                &base.prepared,
                Some(&base),
                None,
                &|_| {},
            );
        }
        // Untrusted plain text: only its length and form are checked.
        let hypothesis = text(&inputs, "hypothesis")?.to_owned();
        let predicted_effect = text(&inputs, "predicted_effect")?.to_owned();
        Rationale::new(&hypothesis, &predicted_effect)
            .map_err(|_| "hypothesis and predicted_effect must be short plain text".to_owned())?;
        let (id, checked) = propose(&self.store, tool, &inputs, targets, &|_| {})?;
        let path = self.disk.put(Record {
            version: RECORD_VERSION,
            package: checked.package,
            tool: tool.to_owned(),
            inputs: inputs.clone(),
            base_closure: checked.base_closure,
            source_hash: checked.source_hash,
            hypothesis,
            predicted_effect,
            session: self.session.clone(),
            used: 0,
            promoted: false,
        })?;
        lock(&self.ids).insert(id, path);
        Ok(id.to_string())
    }

    /// Once per session: every stored candidate is checked again through Ratio. This session's
    /// own go back into its store, which gives them their ids again.
    fn load(&self, targets: &dyn CandidateTargets, notices: &mut Vec<String>) {
        let mut loaded = lock(&self.loaded);
        if std::mem::replace(&mut *loaded, true) {
            return;
        }
        let mut records = self.disk.candidates(notices);
        records.sort_by_key(|(_, r)| r.used);
        // A throwaway store for the others, so they use none of this session's limits.
        for (path, record) in records {
            let mine = record.session == self.session;
            let other = Mutex::new(CandidateStore::new(SessionKey::new(self.key)));
            let store = if mine { &self.store } else { &other };
            match propose(store, &record.tool, &record.inputs, targets, &|_| {}) {
                Ok((id, checked))
                    if checked.base_closure == record.base_closure
                        && checked.source_hash == record.source_hash =>
                {
                    if mine {
                        lock(&self.ids).insert(id, path);
                    }
                }
                _ => notices.push(format!(
                    "A stored candidate of {} no longer passes its checks; it was skipped.",
                    record.package
                )),
            }
        }
    }
}

struct Checked {
    package: String,
    base_closure: Option<String>,
    source_hash: Option<String>,
}

/// A checked base package.
struct Base {
    name: String,
    registry: Box<dyn Registry>,
    program: ::ratio::ir::Program,
    index: usize,
    summary: ::ratio::checker::HarnessCheck,
    prepared: Arc<Prepared>,
    /// The `version` of its `meta`, which a patch names.
    version: Option<String>,
}

impl Base {
    fn load(targets: &dyn CandidateTargets, name: &str) -> Result<Self, String> {
        if name.starts_with("std:") {
            return Err("built-in packages take no candidates".into());
        }
        let registry = targets.registry(name)?;
        let version = super::compile(registry.as_ref(), name)
            .map_err(|e| e.to_string())?
            .version;
        let qualified = QualifiedName::parse(name).map_err(|e| e.to_string())?;
        let builtin = StdRegistry::embedded();
        let loaded = ::ratio::Loader::new(registry.as_ref(), &builtin).load(&qualified);
        let mut checked = ::ratio::check(&loaded);
        let summary = checked.harness_check(&loaded);
        let program = ::ratio::lower(&loaded, &checked).map_err(|e| e.to_string())?;
        let prepared = ::ratio::prepare(&program).map_err(|e| e.to_string())?;
        let index = program
            .packages
            .iter()
            .position(|p| p.name == name)
            .ok_or_else(|| format!("no package `{name}`"))?;
        Ok(Self {
            name: name.to_owned(),
            registry,
            program,
            index,
            summary,
            prepared,
            version,
        })
    }

    fn version(&self) -> Version<'_> {
        Version {
            program: &self.program,
            package: self.index,
            summary: &self.summary,
        }
    }
}

/// Proposes `inputs` to `store` through Ratio; gives the id and what it was checked against.
fn propose(
    store: &Mutex<CandidateStore>,
    tool: &str,
    inputs: &serde_json::Value,
    targets: &dyn CandidateTargets,
    observe: &dyn Fn(&Loaded),
) -> Result<(u64, Checked), String> {
    let name = text(inputs, "name")?;
    let value = |key: &'static str| text(inputs, key).map(|v| (key, Value::text(v)));
    let (args, base) = match tool {
        "propose_tool" => (vec![value("name")?, value("source")?], None),
        "propose_overlay" => {
            let values = inputs
                .get("values")
                .filter(|v| v.is_object())
                .ok_or("`values` must be an object")?;
            let values = Value::json_from_str(&values.to_string(), Labels::NONE)
                .map_err(|_| "`values` is too large".to_owned())?;
            let args = vec![
                value("name")?,
                ("values", values),
                value("hypothesis")?,
                value("predicted_effect")?,
            ];
            (args, Some(Base::load(targets, name)?))
        }
        "propose_patch" => {
            let ops = inputs["ops"].as_array().ok_or("`ops` must be an array")?;
            let ops = ops
                .iter()
                .map(|op| {
                    Value::record(vec![
                        ("at", Value::text(text(op, "at")?)),
                        ("replace", Value::text(text(op, "replace")?)),
                    ])
                    .map_err(|_| "an op is too large".to_owned())
                })
                .collect::<Result<Vec<_>, String>>()?;
            let ops = Value::list(ops).map_err(|_| "too many ops".to_owned())?;
            let args = vec![
                value("name")?,
                ("ops", ops),
                value("hypothesis")?,
                value("predicted_effect")?,
            ];
            (args, Some(Base::load(targets, name)?))
        }
        _ => return Err("unknown candidate tool".into()),
    };
    let prepared = match &base {
        Some(base) => base.prepared.clone(),
        None => any_prepared()?,
    };
    let patch = base.as_ref().filter(|_| tool == "propose_patch");
    let patch = match patch {
        Some(base) => Some((
            base,
            base.version
                .clone()
                .ok_or("this package has no version in its meta, so it takes no patch")?,
        )),
        None => None,
    };
    let answer = run(
        store,
        &operation(tool, args),
        &prepared,
        base.as_ref(),
        patch.as_ref().map(|(_, version)| version.as_str()),
        observe,
    )?;
    let id: u64 = answer
        .trim()
        .parse()
        .map_err(|_| "the proposal gave no id".to_owned())?;
    let store = lock(store);
    let candidate = store
        .review(CandidateId(id))
        .ok_or("the proposal was not stored")?;
    Ok((
        id,
        Checked {
            package: candidate.name().to_owned(),
            base_closure: candidate.base_closure_hash().map(hex),
            source_hash: candidate.source_hash().map(hex),
        },
    ))
}

fn run(
    store: &Mutex<CandidateStore>,
    operation: &Operation,
    prepared: &Arc<Prepared>,
    base: Option<&Base>,
    patch_version: Option<&str>,
    observe: &dyn Fn(&Loaded),
) -> Result<String, String> {
    let builtin = StdRegistry::embedded();
    let allowed_models = BTreeSet::new();
    let canary = |candidate: &Loaded| {
        observe(candidate);
        base.is_some_and(|base| passes_canary(candidate, &base.name, None))
    };
    let context = OperationContext {
        prepared,
        base: base.map(|base| CheckedBase {
            name: &base.name,
            version: base.version(),
        }),
        patch: base.zip(patch_version).map(|(base, version)| PatchContext {
            name: &base.name,
            base_version: version,
            registry: base.registry.as_ref(),
            builtin: &builtin,
            allowed_models: &allowed_models,
            canary: &canary,
        }),
    };
    match dispatch(store, operation, &context) {
        Ok(value) => Ok(::ratio::interp::to_json_text(prepared, &value)),
        Err(HostError::Invalid { message } | HostError::NotFound { message }) => Err(message),
        Err(_) => Err("candidate operation refused".into()),
    }
}

/// A stored proposal as a harness one evaluation can run, and what it changes. Nothing
/// registers it: no harness name ever resolves to it.
#[derive(Debug, Clone)]
pub struct Trial {
    pub baseline: Program,
    pub candidate: Program,
    pub canary_passed: bool,
    pub behavior_diff: Vec<String>,
    pub protected_touched: Vec<String>,
    pub added_effects: Vec<String>,
    pub uncovered: Vec<String>,
}

/// Builds the [`Trial`] of `record`, checked again against the package as it is now.
///
/// # Errors
///
/// A new tool (it adds an effect, so it can never pass the gate), a package that changed since
/// the proposal, or a proposal that no longer checks.
pub fn trial(targets: &dyn CandidateTargets, record: &Record) -> Result<Trial, String> {
    if record.tool == "propose_tool" {
        return Err("a new tool adds an effect, so it cannot pass the gate".into());
    }
    let base = Base::load(targets, &record.package)?;
    let baseline =
        super::compile(base.registry.as_ref(), &record.package).map_err(|e| e.to_string())?;
    let closure = base
        .program
        .packages
        .get(base.index)
        .ok_or("the package is missing")?
        .closure_hash_hex();
    if record.base_closure.as_deref() != Some(closure.as_str()) {
        return Err("the package changed since this proposal".into());
    }
    let mut trial = Trial {
        candidate: baseline.clone(),
        baseline,
        canary_passed: false,
        behavior_diff: Vec::new(),
        protected_touched: Vec::new(),
        added_effects: Vec::new(),
        uncovered: Vec::new(),
    };
    if record.tool == super::variants::VERIFIER_TOOL {
        let variant = record
            .inputs
            .get("variant")
            .and_then(serde_json::Value::as_str)
            .ok_or("the proposal names no variant")?;
        trial.candidate = super::variants::admit(base.registry.as_ref(), &trial.baseline, variant)?;
        trial.added_effects = trial
            .candidate
            .effects
            .difference(&trial.baseline.effects)
            .cloned()
            .collect();
        // Ratio's built-in canary runs a package's `main`, which this package does not have.
        // The admission above stands in for it: both closures checked, the variant pinned by
        // hash, and no model tool added.
        trial.canary_passed = true;
        trial.behavior_diff = vec![format!("verify slot: std_verify -> {variant}")];
        return Ok(trial);
    }
    if record.tool == "propose_overlay" {
        let values = record
            .inputs
            .get("values")
            .ok_or("the proposal has no values")?;
        let document = serde_json::json!({
            "package": record.package,
            "base_closure_hash": closure,
            "values": values,
        });
        let overlay = Overlay::load(&base.program, &document.to_string())
            .map_err(|e| format!("the overlay no longer fits the package: {e:?}"))?;
        let loaded = ::ratio::Loader::new(base.registry.as_ref(), &StdRegistry::embedded())
            .load(&QualifiedName::parse(&record.package).map_err(|e| e.to_string())?);
        trial.canary_passed = passes_canary(&loaded, &record.package, Some(&overlay));
        // What behaves differently, from Ratio's own review of the overlay. The names and values
        // are the model's: every client shows them as plain text.
        match ::ratio::behavioral_diff::overlay_diff(base.version(), &overlay) {
            Some(diff) => {
                trial.behavior_diff = diff
                    .tuning
                    .iter()
                    .map(|change| {
                        format!(
                            "tune {}: {} -> {}",
                            change.name.text, change.before.text, change.after.text
                        )
                    })
                    .chain(
                        diff.groups
                            .iter()
                            .filter(|group| !group.added.is_empty() || !group.removed.is_empty())
                            .map(|group| format!("changes {:?}", group.kind)),
                    )
                    .collect();
            }
            None => {
                trial.uncovered = vec!["the behavior of this change cannot be compared".into()];
                trial.behavior_diff = values
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, value)| format!("tune {name} = {value}"))
                    .collect();
            }
        }
        let pin = overlay.pin();
        // The user's request to evaluate approves the pin for the throwaway runs only.
        let approved = ApprovedOverlay::new(overlay, pin).map_err(|e| format!("{e:?}"))?;
        trial.candidate.overlay = Some(Arc::new(approved));
        return Ok(trial);
    }
    let patched = Mutex::new(None);
    let store = Mutex::new(CandidateStore::new(SessionKey::new([0; KEY_BYTES])));
    let observe = |loaded: &Loaded| {
        let Ok(program) = super::program::compile_loaded(loaded, &record.package) else {
            return;
        };
        let mut checked = ::ratio::check(loaded);
        let summary = checked.harness_check(loaded);
        let diff = ::ratio::lower(loaded, &checked).ok().and_then(|lowered| {
            let package = lowered
                .packages
                .iter()
                .position(|p| p.name == record.package)?;
            ::ratio::behavioral_diff::behavioral_diff(
                base.version(),
                Version {
                    program: &lowered,
                    package,
                    summary: &summary,
                },
            )
        });
        let canary = passes_canary(loaded, &record.package, None);
        *lock(&patched) = Some((program, diff, canary));
    };
    let proposed = propose(&store, &record.tool, &record.inputs, targets, &observe);
    let Some((program, diff, canary)) = lock(&patched).take() else {
        return Err(proposed
            .err()
            .unwrap_or_else(|| "the patch did not build".into()));
    };
    trial.canary_passed = canary && proposed.is_ok();
    match diff {
        Some(diff) => {
            trial.behavior_diff = diff
                .groups
                .iter()
                .map(|group| format!("{group:?}"))
                .chain(diff.tuning.iter().map(|change| format!("{change:?}")))
                .collect();
            trial.uncovered = diff.uncovered.iter().map(|u| format!("{u:?}")).collect();
            trial.protected_touched = diff
                .lite_removed
                .iter()
                .map(|module| format!("lite dialect removed: {module:?}"))
                .collect();
        }
        None => trial.uncovered = vec!["the behavior of this change cannot be compared".into()],
    }
    let names = |program: &Program| -> BTreeSet<String> {
        program
            .effects
            .iter()
            .cloned()
            .chain(program.tools.iter().map(|t| format!("tool {}", t.name)))
            .collect()
    };
    trial.added_effects = names(&program)
        .difference(&names(&trial.baseline))
        .cloned()
        .collect();
    trial.candidate = program;
    Ok(trial)
}

/// Ratio's built-in canary on a patched package's `main.ratio::main`, which fails closed: a
/// candidate it cannot run does not pass.
fn passes_canary(candidate: &Loaded, package: &str, overlay: Option<&Overlay>) -> bool {
    let mut checked = ::ratio::check(candidate);
    let summary = checked.harness_check(candidate);
    let Ok(program) = ::ratio::lower(candidate, &checked) else {
        return false;
    };
    let Some(index) = program.packages.iter().position(|p| p.name == package) else {
        return false;
    };
    let canary = BuiltinCanary::new(
        package.to_owned(),
        LabEntry {
            path: "main.ratio".to_owned(),
            name: "main".to_owned(),
            input: InputKind::Text,
        },
        Scope::session(),
        true,
    );
    canary
        .run(&CanaryRun {
            pinned_canary: BuiltinCanary::digest(),
            candidate: &Version {
                program: &program,
                package: index,
                summary: &summary,
            },
            overlay: overlay.map(|overlay| LabOverlay {
                overlay,
                lab_pin: overlay.pin(),
            }),
            cancel: CancelToken::new(),
        })
        .is_some_and(|evidence| {
            evidence.enabled
                && !evidence.fixtures.is_empty()
                && evidence
                    .fixtures
                    .iter()
                    .all(|f| f.passed && !f.capability_expanded)
        })
}

/// The pin of Ratio's built-in canary: a suite pinned against another canary is imported again.
#[must_use]
pub fn builtin_canary_pin() -> String {
    hex_of(&Sha256::digest(format!("{:?}", BuiltinCanary::digest())))
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The interpreter's values are written as JSON by a prepared program; for operations with no
/// base, any one does.
fn any_prepared() -> Result<Arc<Prepared>, String> {
    let name = ::ratio::std_packages()
        .first()
        .map(|p| format!("std:{}", p.name))
        .ok_or("no built-in package")?;
    super::compile(&::ratio::MemoryRegistry::new(), &name)
        .map(|program| program.prepared)
        .map_err(|e| e.to_string())
}

fn operation(tool: &str, args: Vec<(&str, Value)>) -> Operation {
    Operation {
        family: OpFamily::Meta,
        builtin: format!("meta.{tool}").into(),
        args: args.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        rendered: Vec::new(),
        secret: false,
    }
}

fn text<'a>(value: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("`{key}` must be a string"))
}

fn hex(bytes: [u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The file name of a record: what makes it the same record, not when it was used.
fn digest<T: Serialize>(record: &T) -> String {
    let mut value = serde_json::to_value(record).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("used");
        fields.remove("promoted");
    }
    hex(Sha256::digest(value.to_string().as_bytes()).into())
}

fn session_key(path: &Path) -> Result<[u8; KEY_BYTES], String> {
    let unreadable = |e: std::io::Error| format!("no candidate session key: {e}");
    match std::fs::read(path) {
        Ok(bytes) => bytes
            .try_into()
            .map_err(|_| "the candidate session key is damaged".to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut key = [0u8; KEY_BYTES];
            getrandom::fill(&mut key).map_err(|e| format!("no candidate session key: {e}"))?;
            create(path, &key).map_err(unreadable)?;
            Ok(key)
        }
        Err(e) => Err(unreadable(e)),
    }
}

/// Writes a new file, never over one that is there.
fn create(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// `replace` only for a record that was just read and understood.
fn write<T: Serialize>(path: &Path, record: &T, replace: bool) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("the candidate could not be stored: {e}");
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|e| format!("the candidate could not be stored: {e}"))?;
    if !replace {
        return create(path, &bytes).map_err(failed);
    }
    let part = path.with_extension("part");
    std::fs::write(&part, bytes).map_err(failed)?;
    std::fs::rename(&part, path).map_err(failed)
}

fn remove(paths: &[PathBuf]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

fn read_all<T: serde::de::DeserializeOwned>(
    folder: &Path,
    notices: &mut Vec<String>,
    version: impl Fn(&T) -> u32,
) -> Vec<(PathBuf, T)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json")
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let record = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<T>(&bytes).ok())
            .filter(|record| version(record) == RECORD_VERSION);
        match record {
            Some(record) => records.push((path, record)),
            None => notices.push(format!(
                "The candidate file {} is unreadable or from another version; it was left as it is.",
                entry.file_name().to_string_lossy()
            )),
        }
    }
    records
}

#[cfg(test)]
#[path = "candidates_tests.rs"]
mod tests;

/// Whether a standing range may cover `knob`: an evolvable number or unit enum of the package,
/// with every named value inside its declaration. The checker refuses an evolvable tune that an
/// invariant or obligation reads, so none of those is evolvable here.
pub fn range_allows(
    targets: &dyn CandidateTargets,
    package: &str,
    knob: &str,
    values: &[String],
) -> Result<(), String> {
    let base = Base::load(targets, package)?;
    knob_takes_range(&base.program, base.index, knob, values)
}

fn knob_takes_range(
    program: &::ratio::ir::Program,
    index: usize,
    knob: &str,
    values: &[String],
) -> Result<(), String> {
    use ::ratio::checker::tune::Range;
    let range = program
        .packages
        .get(index)
        .into_iter()
        .flat_map(|package| package.modules.iter())
        .filter_map(|module| program.modules.get(*module as usize))
        .flat_map(|module| module.items.iter().flatten())
        .find_map(|item| match &item.kind {
            ::ratio::ir::ItemKind::Const {
                tune: Some(tune), ..
            } if tune.evolvable && item.name.as_str() == knob => Some(&tune.range),
            _ => None,
        })
        .ok_or("no range: the knob is not evolvable, or an invariant or obligation covers it")?;
    let inside = match range {
        Range::Int { first, last } => values.iter().all(|value| {
            value
                .parse::<i64>()
                .is_ok_and(|n| (first..=last).contains(&&n))
        }),
        Range::Enum { choices, .. } => values.iter().all(|value| choices.contains(value)),
        _ => return Err("no range over a text or list knob".into()),
    };
    if !inside || values.is_empty() {
        return Err("a range names values inside the knob's declaration".into());
    }
    Ok(())
}
