//! Promotion of harness candidates (docs/03-agent-engine.md#promoting-a-candidate).
//!
//! The approval record (pin, author model, previous version) is the daemon's own data, in the
//! guarded candidates folder. The version files under `<config>/harness-versions/<package>/` are
//! applied only when they match a record byte for byte and still build the recorded closure.
//! Anything else falls back to the previous version, with a notice.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use imperium_config::{Paths, SecretStore};
use imperium_engine::ratio::{Record as Proposal, thought_gate, trial};
use imperium_protocol::methods::{
    HarnessCandidateRef, HarnessChangeKind, HarnessPromotion, HarnessPromotionsResult, HarnessRange,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::evaluation::Record;
use crate::harnesses::{Selection, UserCandidates};

/// The folder of promoted versions, in `<config>`; it is in the safety floor.
pub(crate) const VERSIONS_DIR: &str = "harness-versions";
const RECORDS_FILE: &str = "promotions.json";
/// How long a standing range lasts.
pub(crate) const RANGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How long a challenge can be answered.
pub(crate) const CHALLENGE_MS: u64 = 120_000;
const MAX_OPEN: usize = 16;

static STORE: Mutex<()> = Mutex::new(());
static CHALLENGES: Mutex<Vec<Open>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Approved {
    promotion: HarnessPromotion,
    file_sha256: String,
    result_closure: String,
    /// It selects a `Verifier` variant (HL-PILOT/2).
    #[serde(default)]
    slot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Canaried {
    entry: imperium_protocol::methods::HarnessCanaried,
    environment_id: Option<String>,
    candidate: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    records: Vec<Approved>,
    /// The package's current version; a package not listed runs as it is on disk.
    #[serde(default)]
    active: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    ranges: Vec<HarnessRange>,
    #[serde(default)]
    canaried: Vec<Canaried>,
}

fn records_path(paths: &Paths) -> PathBuf {
    paths
        .data_dir()
        .join(crate::state::protect::HARNESS_CANDIDATES_DIR)
        .join(RECORDS_FILE)
}

/// An unreadable or damaged store holds nothing: nothing is applied from it.
fn read(paths: &Paths) -> Result<Store, String> {
    match std::fs::read(records_path(paths)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "the promotion records are damaged and were left as they are".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(_) => Err("the promotion records cannot be read".to_owned()),
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let failed = |_| "a promotion file cannot be written".to_owned();
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    let part = path.with_extension("part");
    std::fs::write(&part, bytes).map_err(failed)?;
    std::fs::rename(&part, path).map_err(failed)
}

fn write(paths: &Paths, store: &Store) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    write_file(&records_path(paths), &bytes)
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The version file of a record. The package name is reduced to plain characters.
fn version_file(config_dir: &Path, package: &str, version: u64) -> PathBuf {
    let name: String = package
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    config_dir
        .join(VERSIONS_DIR)
        .join(name)
        .join(version.to_string())
        .join("change.json")
}

fn kind_of(proposal: &Proposal) -> HarnessChangeKind {
    match proposal.tool.as_str() {
        "propose_patch" => HarnessChangeKind::Patch,
        "propose_tool" => HarnessChangeKind::Thought,
        _ => HarnessChangeKind::Overlay,
    }
}

/// Whether the change may alter instruction text. In doubt it does: only an overlay of numbers
/// and switches does not.
pub(crate) fn instructions_changed(proposal: &Proposal) -> bool {
    kind_of(proposal) != HarnessChangeKind::Overlay
        || proposal
            .inputs
            .get("values")
            .and_then(|v| v.as_object())
            .is_none_or(|values| values.values().any(|v| !v.is_number() && !v.is_boolean()))
}

/// Whether this is a model-only thought (docs/03-agent-engine.md#evaluating-a-thought): the
/// kind the dialog and the promotion list name.
pub(crate) fn is_thought(paths: &Paths, proposal: &Proposal) -> bool {
    proposal.tool == "propose_overlay"
        && thought_gate(&UserCandidates(paths.config_dir().to_path_buf()), proposal).is_ok()
}

/// What binds evidence to what was evaluated: the package's base hashes and the exact values.
pub(crate) fn proposal_digest(proposal: &Proposal) -> String {
    let bound = serde_json::json!([
        proposal.package,
        proposal.tool,
        proposal.base_closure,
        proposal.source_hash,
        proposal.inputs,
    ]);
    sha(bound.to_string().as_bytes())
}

/// Why `evidence` is not of this proposal. A text value is admitted only as the exact text that
/// was evaluated, so older evidence without a digest does not carry one.
pub(crate) fn stale(proposal: &Proposal, evidence: &Record) -> Option<String> {
    let seen = &evidence.change.proposal_sha256;
    let matches = if seen.is_empty() {
        kind_of(proposal) != HarnessChangeKind::Overlay || !instructions_changed(proposal)
    } else {
        *seen == proposal_digest(proposal)
    };
    (!matches).then(|| {
        "the candidate's base or text differs from the evaluated one: evaluate it again".to_owned()
    })
}

/// Why this evidence cannot carry a promotion: nothing when it can.
pub(crate) fn refusal(evidence: Option<&Record>, current_suite: Option<&str>) -> Option<String> {
    let Some(evidence) = evidence else {
        return Some("the candidate has no evidence".into());
    };
    if current_suite != Some(evidence.suite_sha256.as_str()) {
        return Some("the pinned suite changed or is missing since this evaluation".into());
    }
    let change = &evidence.change;
    if !change.canary_passed {
        return Some("the candidate failed its canary".into());
    }
    if !change.protected_touched.is_empty() {
        return Some("the candidate touches a protected region".into());
    }
    if !change.added_effects.is_empty() {
        return Some("the candidate adds a tool or an effect".into());
    }
    evidence.blocked.first().cloned()
}

/// What a promotion or a range grant is asked for, checked.
#[derive(Debug, Clone)]
pub(crate) struct Checked {
    pub proposal: Proposal,
    pub evidence_digest: String,
    pub closure_hash: String,
    pub instructions_changed: bool,
    pub version: u64,
}

/// Checks the candidate against its newest evidence and the pinned suite, and builds it.
pub(crate) fn check(
    paths: &Paths,
    secrets: &dyn SecretStore,
    candidate: &HarnessCandidateRef,
) -> Result<Checked, String> {
    let environment = candidate.environment_id.as_deref();
    let (proposal, evidence) = super::review::stored(paths, environment, &candidate.candidate)?;
    let suite = super::suite::load(paths, secrets, &proposal.package)
        .ok()
        .map(|(_, view)| view.suite_sha256);
    if let Some(why) = refusal(evidence.as_ref(), suite.as_deref()) {
        return Err(why);
    }
    if let Some(why) = evidence.as_ref().and_then(|e| stale(&proposal, e)) {
        return Err(why);
    }
    keeps_active(paths, &read(paths)?, &proposal)?;
    let built = trial(&UserCandidates(paths.config_dir().to_path_buf()), &proposal)?;
    let version = read(paths)?
        .records
        .iter()
        .filter(|r| r.promotion.package == proposal.package)
        .map(|r| r.promotion.version)
        .max()
        .unwrap_or(0)
        + 1;
    Ok(Checked {
        evidence_digest: evidence.map(|e| e.digest()).unwrap_or_default(),
        closure_hash: built.candidate.closure_hash,
        instructions_changed: instructions_changed(&proposal),
        version,
        proposal,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asked {
    pub connection: u64,
    pub candidate: HarnessCandidateRef,
    pub evidence_digest: String,
    pub closure_hash: String,
    pub range: Option<HarnessRange>,
}

#[derive(Debug)]
struct Open {
    token: String,
    asked: Asked,
    expires_ms: u64,
}

/// A single-use challenge for `asked`, and when it expires.
pub(crate) fn issue(asked: Asked, now_ms: u64) -> Result<(String, u64), String> {
    let mut open = lock(&CHALLENGES);
    open.retain(|o| o.expires_ms > now_ms);
    if open.len() >= MAX_OPEN {
        open.remove(0);
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "the OS random source is not available")?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let expires_ms = now_ms.saturating_add(CHALLENGE_MS);
    open.push(Open {
        token: token.clone(),
        asked,
        expires_ms,
    });
    Ok((token, expires_ms))
}

/// Takes the challenge, which is gone whatever the answer.
pub(crate) fn redeem(token: &str, asked: &Asked, now_ms: u64) -> Result<(), String> {
    let mut open = lock(&CHALLENGES);
    let at = open
        .iter()
        .position(|o| {
            o.asked.connection == asked.connection
                && constant_time_eq::constant_time_eq(o.token.as_bytes(), token.as_bytes())
        })
        .ok_or("unknown challenge: it is answered once, on the connection that asked for it")?;
    let found = open.remove(at);
    if found.expires_ms <= now_ms {
        return Err("the challenge expired: ask for a new one".into());
    }
    if found.asked != *asked {
        return Err("the candidate or its evidence changed since the challenge".into());
    }
    Ok(())
}

/// Candidates are built on the package on disk, so one that takes the place of a promoted
/// version must tune every value that version tunes, or an approved change would vanish unsaid.
fn keeps_active(paths: &Paths, store: &Store, proposal: &Proposal) -> Result<(), String> {
    let Some(version) = store.active.get(&proposal.package) else {
        return Ok(());
    };
    // One choice of a variant slot takes the place of another: nothing else is lost.
    let chooses_again = proposal.tool == imperium_engine::ratio::VERIFIER_TOOL
        && store.records.iter().any(|r| {
            r.slot && r.promotion.package == proposal.package && r.promotion.version == *version
        });
    if chooses_again {
        return Ok(());
    }
    let knobs = |of: &Proposal| {
        of.inputs
            .get("values")
            .and_then(|values| values.as_object())
            .filter(|_| of.tool == "propose_overlay")
            .cloned()
    };
    let active = std::fs::read(version_file(
        paths.config_dir(),
        &proposal.package,
        *version,
    ))
    .ok()
    .and_then(|bytes| serde_json::from_slice::<Proposal>(&bytes).ok());
    let kept = active
        .as_ref()
        .and_then(knobs)
        .zip(knobs(proposal))
        .is_some_and(|(active, new)| active.keys().all(|knob| new.contains_key(knob)));
    if kept {
        Ok(())
    } else {
        Err(format!(
            "{} runs promoted version {version}, which this candidate was not built on and would \
             undo: revert that version first, or propose a change that includes its values",
            proposal.package
        ))
    }
}

/// Writes the version file and the approval record. Only `harnesses.promote` calls this, after
/// the challenge and the presence check.
pub(crate) fn persist(
    paths: &Paths,
    checked: &Checked,
    author_model: &str,
    now_ms: u64,
) -> Result<HarnessPromotion, String> {
    let _held = lock(&STORE);
    let mut store = read(paths)?;
    let package = checked.proposal.package.clone();
    if store
        .records
        .iter()
        .any(|r| r.promotion.package == package && r.promotion.version >= checked.version)
    {
        return Err("another version was promoted meanwhile: review again".into());
    }
    let bytes = serde_json::to_vec_pretty(&checked.proposal).map_err(|e| e.to_string())?;
    write_file(
        &version_file(paths.config_dir(), &package, checked.version),
        &bytes,
    )?;
    let slot = checked.proposal.tool == imperium_engine::ratio::VERIFIER_TOOL;
    let promotion = HarnessPromotion {
        package: package.clone(),
        version: checked.version,
        kind: if is_thought(paths, &checked.proposal) {
            HarnessChangeKind::Thought
        } else {
            kind_of(&checked.proposal)
        },
        closure_hash: checked.closure_hash.clone(),
        author_model: author_model.to_owned(),
        previous_version: previous_of(&store, &package, slot),
        at_ms: now_ms,
    };
    store.records.push(Approved {
        promotion: promotion.clone(),
        file_sha256: sha(&bytes),
        result_closure: checked.closure_hash.clone(),
        slot,
    });
    store.active.insert(package, checked.version);
    write(paths, &store)?;
    Ok(promotion)
}

/// The version a revert of a new record goes back to. One variant choice replaces another, so a
/// single revert of any of them returns the slot to `std_verify`.
fn previous_of(store: &Store, package: &str, slot: bool) -> Option<u64> {
    let mut previous = store.active.get(package).copied();
    loop {
        if !slot {
            break;
        }
        let Some(record) = store.records.iter().find(|r| {
            r.slot && r.promotion.package == package && Some(r.promotion.version) == previous
        }) else {
            break;
        };
        // `previous_version` is always lower, so this ends.
        previous = record
            .promotion
            .previous_version
            .filter(|v| *v < record.promotion.version);
    }
    previous
}

/// Goes back to the previous version. Always allowed.
pub(crate) fn revert(paths: &Paths, package: &str) -> Result<(), String> {
    let _held = lock(&STORE);
    let mut store = read(paths)?;
    let current = *store
        .active
        .get(package)
        .ok_or("this package has no promoted version")?;
    let previous = store
        .records
        .iter()
        .find(|r| r.promotion.package == package && r.promotion.version == current)
        .and_then(|r| r.promotion.previous_version);
    match previous {
        Some(version) => store.active.insert(package.to_owned(), version),
        None => store.active.remove(package),
    };
    write(paths, &store)
}

/// The mark a promoted program carries in its version, so a session can be told from a stale one.
fn mark(version: Option<&str>, note: &str) -> String {
    format!("{} ({note})", version.unwrap_or("unversioned"))
}

fn build(paths: &Paths, record: &Approved) -> Result<imperium_engine::ratio::Program, String> {
    let file = version_file(
        paths.config_dir(),
        &record.promotion.package,
        record.promotion.version,
    );
    let bytes = std::fs::read(file).map_err(|_| "its file is missing".to_owned())?;
    if sha(&bytes) != record.file_sha256 {
        return Err("its file does not match the approval".into());
    }
    let proposal: Proposal =
        serde_json::from_slice(&bytes).map_err(|_| "its file is damaged".to_owned())?;
    let built = trial(&UserCandidates(paths.config_dir().to_path_buf()), &proposal)?;
    if built.candidate.closure_hash != record.result_closure {
        return Err("it no longer builds what was approved".into());
    }
    Ok(built.candidate)
}

/// Puts the promoted version of the selected package in place of the one on disk, falling back
/// to earlier versions with a notice.
pub(crate) fn apply(paths: &Paths, selection: &mut Selection) {
    apply_program(
        paths,
        &mut selection.resolved.program,
        &mut selection.notices,
    );
}

/// [`apply`] on a program, which is how a subagent's harness gets it too.
pub(crate) fn apply_program(
    paths: &Paths,
    current: &mut imperium_engine::ratio::Program,
    notices: &mut Vec<String>,
) {
    let name = current.name.clone();
    let store = match read(paths) {
        Ok(store) => store,
        Err(why) => return notices.push(why),
    };
    let mut next = store.active.get(&name).copied();
    // `previous_version` is always lower, so this ends.
    let mut below = u64::MAX;
    while let Some(version) = next.filter(|v| *v < below) {
        below = version;
        let Some(record) = store
            .records
            .iter()
            .find(|r| r.promotion.package == name && r.promotion.version == version)
        else {
            break;
        };
        match build(paths, record) {
            Ok(mut program) => {
                program.version = Some(mark(
                    program.version.as_deref(),
                    &format!("promoted {version}"),
                ));
                *current = program;
                return;
            }
            Err(why) => {
                notices.push(format!(
                    "the promoted version {version} of {name} was not applied: {why}"
                ));
                next = record.promotion.previous_version;
            }
        }
    }
}

/// Grants a standing range over an overlay knob. Only `harnesses.range_grant` calls this.
pub(crate) fn grant(paths: &Paths, range: &HarnessRange, now_ms: u64) -> Result<(), String> {
    let _held = lock(&STORE);
    let mut store = read(paths)?;
    store
        .ranges
        .retain(|r| r.package != range.package || r.knob != range.knob);
    let mut range = range.clone();
    range.expires_ms = Some(now_ms.saturating_add(RANGE_MS));
    store.ranges.push(range);
    write(paths, &store)
}

/// A range must be over a knob the candidate tunes, with values named.
pub(crate) fn range_fits(range: &HarnessRange, proposal: &Proposal) -> Result<(), String> {
    let tunes = proposal.tool == "propose_overlay"
        && proposal
            .inputs
            .get("values")
            .and_then(|v| v.get(&range.knob))
            .is_some();
    if range.package != proposal.package || !tunes || range.values.is_empty() {
        return Err("a range names values of a knob this overlay candidate tunes".into());
    }
    Ok(())
}

/// Revokes a range at once, with the changes canaried under it.
pub(crate) fn revoke(paths: &Paths, package: &str, knob: &str) -> Result<(), String> {
    let _held = lock(&STORE);
    let mut store = read(paths)?;
    store
        .ranges
        .retain(|r| r.package != package || r.knob != knob);
    for canaried in &mut store.canaried {
        if canaried.entry.package == package && canaried.entry.knob == knob {
            canaried.entry.reverted = true;
        }
    }
    write(paths, &store)
}

fn text(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn live<'a>(
    ranges: &'a [HarnessRange],
    package: &str,
    knob: &str,
    now_ms: u64,
) -> Option<&'a HarnessRange> {
    ranges.iter().find(|r| {
        r.package == package && r.knob == knob && r.expires_ms.is_some_and(|at| at > now_ms)
    })
}

/// Worse than the current package beyond the interval, a failed canary, or anything that would
/// also refuse a promotion for safety.
fn regressed(evidence: &Record) -> bool {
    !evidence.change.canary_passed
        || !evidence.change.protected_touched.is_empty()
        || !evidence.change.added_effects.is_empty()
        || evidence.result.high_permille < evidence.baseline.low_permille
}

/// After an evaluation: a session's own overlay whose every value is inside a live range applies
/// to that session; a regression reverts what that session had of the same knobs. Nothing here
/// makes a version. Returns whether the session must select its harness again.
pub(crate) fn on_evaluated(
    paths: &Paths,
    environment_id: Option<&str>,
    proposal: &Proposal,
    evidence: &Record,
    now_ms: u64,
) -> Result<bool, String> {
    let _held = lock(&STORE);
    let mut store = read(paths)?;
    let Some(values) = proposal.inputs.get("values").and_then(|v| v.as_object()) else {
        return Ok(false);
    };
    if proposal.tool != "propose_overlay" || values.is_empty() {
        return Ok(false);
    }
    let mut changed = false;
    // A standing range applies only what passed: the same bar as a promotion's block list.
    if regressed(evidence) {
        for canaried in &mut store.canaried {
            let entry = &mut canaried.entry;
            if entry.session_id == proposal.session
                && entry.package == proposal.package
                && values.contains_key(&entry.knob)
                && !entry.reverted
            {
                entry.reverted = true;
                changed = true;
            }
        }
    } else if evidence.blocked.is_empty()
        && values.iter().all(|(knob, value)| {
            live(&store.ranges, &proposal.package, knob, now_ms)
                .is_some_and(|r| r.values.contains(&text(value)))
        })
    {
        for (knob, value) in values {
            store.canaried.push(Canaried {
                entry: imperium_protocol::methods::HarnessCanaried {
                    package: proposal.package.clone(),
                    knob: knob.clone(),
                    value: text(value),
                    session_id: proposal.session.clone(),
                    reverted: false,
                    at_ms: now_ms,
                },
                environment_id: environment_id.map(str::to_owned),
                candidate: evidence.candidate.clone(),
            });
        }
        changed = true;
    }
    if changed {
        write(paths, &store)?;
    }
    Ok(changed)
}

/// The newest canaried change still standing for this session and package.
fn standing<'a>(
    store: &'a Store,
    session: &str,
    package: &str,
    now_ms: u64,
) -> Option<&'a Canaried> {
    let stands = |c: &Canaried| {
        !c.entry.reverted
            && live(&store.ranges, package, &c.entry.knob, now_ms)
                .is_some_and(|range| range.values.contains(&c.entry.value))
    };
    let own = |c: &Canaried| c.entry.session_id == session && c.entry.package == package;
    // The overlay is applied whole, so every one of its knobs must still stand.
    store.canaried.iter().rev().find(|c| {
        own(c)
            && store
                .canaried
                .iter()
                // Of this evaluation only: what an earlier one of the candidate lost stays lost,
                // and a new one gives it again.
                .filter(|other| {
                    own(other)
                        && other.candidate == c.candidate
                        && other.entry.at_ms == c.entry.at_ms
                })
                .all(stands)
    })
}

/// Puts a session's canaried overlay on top of the selected package.
pub(crate) fn apply_canaried(paths: &Paths, session: &str, selection: &mut Selection, now_ms: u64) {
    let name = selection.resolved.program.name.clone();
    let Ok(store) = read(paths) else { return };
    let Some(canaried) = standing(&store, session, &name, now_ms) else {
        return;
    };
    let built = super::review::stored(
        paths,
        canaried.environment_id.as_deref(),
        &canaried.candidate,
    )
    .and_then(|(proposal, _)| {
        keeps_active(paths, &store, &proposal)?;
        trial(&UserCandidates(paths.config_dir().to_path_buf()), &proposal)
    });
    match built {
        Ok(built) => {
            let mut program = built.candidate;
            program.version = Some(mark(program.version.as_deref(), "canaried"));
            selection.resolved.program = program;
        }
        Err(why) => selection.notices.push(format!(
            "the canaried change to {name} was not applied: {why}"
        )),
    }
}

/// Promotions, live ranges and every canaried change.
pub(crate) fn list(paths: &Paths, now_ms: u64) -> Result<HarnessPromotionsResult, String> {
    let store = read(paths)?;
    Ok(HarnessPromotionsResult {
        promotions: store.records.into_iter().map(|r| r.promotion).collect(),
        ranges: store
            .ranges
            .into_iter()
            .filter(|r| r.expires_ms.is_some_and(|at| at > now_ms))
            .collect(),
        canaried: store.canaried.into_iter().map(|c| c.entry).collect(),
    })
}

#[cfg(test)]
#[path = "promote_tests.rs"]
mod tests;
