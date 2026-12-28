//! What the user sees of the candidates of an environment and of their evidence: the answers of
//! `harnesses.candidates`, `harnesses.evidence` and `harnesses.evaluate`
//! (docs/03-agent-engine.md#reviewing-candidates).

use imperium_config::{Paths, SecretStore};
use imperium_engine::ratio::{CandidateDisk, Record as Proposal};
use imperium_protocol::methods::{
    HarnessCandidate, HarnessChangeKind, HarnessEvidenceResult, HarnessSuite,
};

use super::evaluation::Record;
use super::suite::Suite;

fn disk(paths: &Paths, environment_id: Option<&str>) -> CandidateDisk {
    CandidateDisk::new(crate::state::protect::candidates_dir(paths, environment_id))
}

/// Every stored proposal with its id: the name of its file, which its content gives.
fn proposals(disk: &CandidateDisk) -> Vec<(String, Proposal)> {
    disk.candidates(&mut Vec::new())
        .into_iter()
        .filter_map(|(path, record)| Some((path.file_stem()?.to_str()?.to_owned(), record)))
        .collect()
}

/// The newest evaluation of the candidate `id`.
fn latest(disk: &CandidateDisk, package: &str, id: &str) -> Option<Record> {
    disk.evidence(&mut Vec::new())
        .into_iter()
        .filter(|(_, kept)| kept.package == package)
        .filter_map(|(_, kept)| Some((kept.at, serde_json::from_value::<Record>(kept.data).ok()?)))
        .filter(|(_, record)| record.candidate == id && record.package == package)
        .max_by_key(|(at, _)| *at)
        .map(|(_, record)| record)
}

fn view(id: String, proposal: &Proposal, evidence: Option<&Record>) -> HarnessCandidate {
    HarnessCandidate {
        id,
        package: proposal.package.clone(),
        kind: match proposal.tool.as_str() {
            "propose_patch" => HarnessChangeKind::Patch,
            "propose_tool" => HarnessChangeKind::Thought,
            _ => HarnessChangeKind::Overlay,
        },
        base_hash: proposal
            .base_closure
            .clone()
            .or_else(|| proposal.source_hash.clone())
            .unwrap_or_default(),
        hypothesis: proposal.hypothesis.clone(),
        predicted_effect: proposal.predicted_effect.clone(),
        evaluated: evidence.is_some(),
        improved: evidence.map(|e| e.improved),
    }
}

fn find(disk: &CandidateDisk, id: &str) -> Result<Proposal, String> {
    proposals(disk)
        .into_iter()
        .find(|(known, _)| known == id)
        .map(|(_, proposal)| proposal)
        .ok_or_else(|| "no such candidate in this environment".to_owned())
}

/// A stored proposal with its newest evaluation.
pub(crate) fn stored(
    paths: &Paths,
    environment_id: Option<&str>,
    id: &str,
) -> Result<(Proposal, Option<Record>), String> {
    let disk = disk(paths, environment_id);
    let proposal = find(&disk, id)?;
    let record = latest(&disk, &proposal.package, id);
    Ok((proposal, record))
}

/// Stores one candidate for each shipped `Verifier` variant of `user:aedile`, so the user can
/// evaluate and select one (HL-PILOT/2). A stored one is left as it is. Storing selects nothing.
/// A package that does not compile offers none.
pub(crate) fn offer_verifiers(paths: &Paths, environment_id: Option<&str>) {
    let targets = crate::harnesses::UserCandidates(paths.config_dir().to_path_buf());
    let Ok(records) = imperium_engine::ratio::verifier_records(&targets) else {
        return;
    };
    let disk = disk(paths, environment_id);
    let held: Vec<_> = proposals(&disk)
        .into_iter()
        .filter(|(_, p)| p.tool == imperium_engine::ratio::VERIFIER_TOOL)
        .map(|(_, p)| (p.inputs, p.base_closure))
        .collect();
    for record in records {
        if !held.contains(&(record.inputs.clone(), record.base_closure.clone())) {
            // A full store keeps what it has.
            let _ = disk.put(record);
        }
    }
}

/// The candidates of an environment, or of the sessions in none.
#[must_use]
pub(crate) fn candidates(paths: &Paths, environment_id: Option<&str>) -> Vec<HarnessCandidate> {
    let disk = disk(paths, environment_id);
    proposals(&disk)
        .into_iter()
        .map(|(id, proposal)| {
            let evidence = latest(&disk, &proposal.package, &id);
            view(id, &proposal, evidence.as_ref())
        })
        .collect()
}

/// What stands for and against one candidate. Without current evidence there is no digest, so
/// nothing can be promoted.
///
/// # Errors
///
/// No such candidate.
pub(crate) fn evidence(
    paths: &Paths,
    secrets: &dyn SecretStore,
    environment_id: Option<&str>,
    id: &str,
) -> Result<HarnessEvidenceResult, String> {
    let disk = disk(paths, environment_id);
    let proposal = find(&disk, id)?;
    let record = latest(&disk, &proposal.package, id);
    let mut result = HarnessEvidenceResult {
        candidate: view(id.to_owned(), &proposal, record.as_ref()),
        source_diff: serde_json::to_string_pretty(&proposal.inputs).unwrap_or_default(),
        instructions_changed: super::promote::instructions_changed(&proposal),
        ..HarnessEvidenceResult::default()
    };
    if super::promote::is_thought(paths, &proposal) {
        result.candidate.kind = HarnessChangeKind::Thought;
    }
    let Some(record) = record else {
        result.blocked = vec!["not evaluated".into()];
        return Ok(result);
    };
    let pinned = super::suite::load(paths, secrets, &proposal.package);
    let current = pinned.is_ok_and(|(_, view)| view.suite_sha256 == record.suite_sha256);
    result.blocked.clone_from(&record.blocked);
    result
        .blocked
        .extend(super::promote::stale(&proposal, &record));
    if current {
        result.digest = Some(record.digest());
    } else {
        result
            .blocked
            .push("the pinned suite changed or is missing since this evaluation".into());
    }
    result.behavior_diff = record.change.behavior_diff;
    result.canary_passed = record.change.canary_passed;
    result.baseline = Some(record.baseline);
    result.result = Some(record.result);
    result.tokens = record.tokens;
    result.wall_ms = record.wall_ms;
    Ok(result)
}

/// What an evaluation of the candidate `id` needs: the proposal and its package's pinned suite.
///
/// # Errors
///
/// No such candidate, or no usable pinned suite for its package.
pub(crate) fn prepare(
    paths: &Paths,
    secrets: &dyn SecretStore,
    environment_id: Option<&str>,
    id: &str,
) -> Result<(Proposal, Suite, HarnessSuite), String> {
    let proposal = find(&disk(paths, environment_id), id)?;
    let (suite, pinned) = super::suite::load(paths, secrets, &proposal.package)?;
    Ok((proposal, suite, pinned))
}

#[cfg(test)]
mod tests {
    use imperium_config::MemorySecrets;

    use super::*;
    use crate::eval::evaluation::{Change, score};

    fn proposal() -> Proposal {
        Proposal {
            version: 1,
            package: "user:consul".into(),
            tool: "propose_patch".into(),
            inputs: serde_json::json!({ "source": "new text" }),
            base_closure: Some("abc".into()),
            source_hash: None,
            hypothesis: "shorter".into(),
            predicted_effect: "better".into(),
            session: "s".into(),
            used: 0,
            promoted: false,
        }
    }

    #[test]
    fn a_candidate_is_listed_and_without_a_pinned_suite_has_no_digest() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::in_one_folder(home.path());
        let secrets = MemorySecrets::new();
        disk(&paths, None).put(proposal()).unwrap();
        let listed = candidates(&paths, None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, HarnessChangeKind::Patch);
        assert!(!listed[0].evaluated);
        let id = listed[0].id.clone();
        let shown = evidence(&paths, &secrets, None, &id).unwrap();
        assert_eq!(
            (shown.digest, shown.blocked),
            (None, vec!["not evaluated".to_owned()])
        );
        assert!(prepare(&paths, &secrets, None, &id).is_err());
        assert!(evidence(&paths, &secrets, None, "other").is_err());

        Record {
            package: "user:consul".into(),
            candidate: id.clone(),
            suite_sha256: "s".into(),
            seed: 1,
            cases: Vec::new(),
            baseline: score(0, 0),
            result: score(0, 0),
            confirm: score(0, 0),
            change: Change::default(),
            prediction: "better".into(),
            improved: true,
            tokens: 7,
            wall_ms: 0,
            steps: 0,
            blocked: Vec::new(),
        }
        .store(&paths, None)
        .unwrap();
        let shown = evidence(&paths, &secrets, None, &id).unwrap();
        assert_eq!((shown.tokens, shown.candidate.improved), (7, Some(true)));
        assert!(shown.digest.is_none() && !shown.blocked.is_empty());
    }
}
