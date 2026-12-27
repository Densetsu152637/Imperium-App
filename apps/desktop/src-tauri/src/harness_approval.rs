//! Promoting a harness candidate, or granting a standing range over one of its knobs, from the
//! app: like `plugin_approval`, the challenge, the native dialog and the approval stay in Rust.
//! The webview names the candidate and never sees the challenge. The daemon raises the OS
//! presence check.

use std::time::Duration;

use imperium_protocol::methods::{
    HarnessCandidateRef, HarnessChangeKind, HarnessEvidence, HarnessEvidenceResult, HarnessPromote,
    HarnessPromoteChallenge, HarnessPromoteChallengeParams, HarnessPromoteChallengeResult,
    HarnessPromoteParams, HarnessRange, HarnessRangeGrant, HarnessRangeGrantParams, HarnessScore,
};
use tauri::{AppHandle, Runtime, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::plugin_approval::{Guard, ask, connect, own_window, show};

const QUICK: Duration = Duration::from_secs(60);
/// The presence check waits for the user.
const APPROVE: Duration = Duration::from_secs(600);

/// What the dialog says. Every value from the daemon is shown escaped.
fn summary(found: &HarnessPromoteChallengeResult, range: Option<&HarnessRange>) -> String {
    let instructions = if found.instructions_changed {
        "INSTRUCTION TEXT CHANGES."
    } else {
        "Instruction text is unchanged."
    };
    let action = match range {
        None => format!(
            "Promote version {} of {}?",
            found.version,
            show(&found.package)
        ),
        Some(range) => format!(
            "For 7 days, let sessions try these values of `{}` in {} without asking, each after \
             its evaluation and canary: {}",
            show(&range.knob),
            show(&found.package),
            range
                .values
                .iter()
                .map(|v| show(v))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    format!(
        "{action}\n\n{instructions}\nClosure hash: {}\nEvidence: {}",
        show(&found.closure_hash),
        show(&found.evidence_digest)
    )
}

/// A thought's behavior diff and evidence record, for the same dialog. Its values are model
/// text: escaped, and refused when they cannot be shown whole.
fn thought_section(
    found: &HarnessPromoteChallengeResult,
    evidence: &HarnessEvidenceResult,
) -> Result<String, String> {
    if evidence.candidate.kind != HarnessChangeKind::Thought {
        return Ok(String::new());
    }
    if evidence.digest.as_deref() != Some(found.evidence_digest.as_str()) {
        return Err("the candidate or its evidence changed: review it again".into());
    }
    if evidence.behavior_diff.len() > 16
        || evidence.behavior_diff.iter().any(|line| line.len() > 300)
    {
        return Err("the change is too long to show".into());
    }
    let score = |score: Option<&HarnessScore>| {
        score.map_or_else(
            || "none".to_owned(),
            |s| format!("{}/{} cases passed", s.passed, s.cases),
        )
    };
    let changes = evidence
        .behavior_diff
        .iter()
        .map(|line| format!("\n  {}", show(line)))
        .collect::<Vec<_>>()
        .concat();
    Ok(format!(
        "\n\nThought change, as plain text:{changes}\nBaseline: {}\nCandidate: {}\nCanary: {}",
        score(evidence.baseline.as_ref()),
        score(evidence.result.as_ref()),
        if evidence.canary_passed {
            "passed"
        } else {
            "FAILED"
        }
    ))
}

/// `false`: the user cancelled, and nothing was approved.
#[tauri::command]
pub async fn harness_approve<R: Runtime>(
    window: WebviewWindow<R>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    environment: Option<String>,
    candidate: String,
    range: Option<HarnessRange>,
    daemon: String,
) -> Result<bool, String> {
    if !own_window(window.label()) {
        return Err("harnesses are promoted only from the app's own windows".into());
    }
    if let Some(variable) = guard.refused() {
        return Err(format!(
            "{variable} is set in this app's environment: start Imperium without it"
        ));
    }
    // A range with more than the dialog can show whole is refused rather than cut.
    if range.as_ref().is_some_and(|r| {
        r.values.len() > 16 || r.values.iter().chain([&r.knob]).any(|v| v.len() > 64)
    }) {
        return Err("the range is too long to show".into());
    }
    crate::runtime_call::attached_daemon_is_local(&window, &daemon)?;
    let candidate = HarnessCandidateRef {
        environment_id: environment,
        candidate,
    };
    let mut client = connect(app.package_info().version.to_string()).await?;
    let found = ask::<HarnessPromoteChallenge>(
        &mut client,
        HarnessPromoteChallengeParams {
            candidate: candidate.clone(),
            range: range.clone(),
        },
        QUICK,
    )
    .await?;
    let mut message = summary(&found, range.as_ref());
    if range.is_none() {
        let evidence = ask::<HarnessEvidence>(&mut client, candidate.clone(), QUICK).await?;
        message.push_str(&thought_section(&found, &evidence)?);
    }
    let (answer, answered) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(message)
        .title("Imperium: harness change")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Approve".into(),
            "Cancel".into(),
        ))
        .parent(&window)
        .show(move |approved| {
            let _ = answer.send(approved);
        });
    if !answered.await.unwrap_or(false) {
        return Ok(false);
    }
    let challenge = found.challenge;
    match range {
        None => {
            let params = HarnessPromoteParams {
                candidate,
                challenge,
            };
            ask::<HarnessPromote>(&mut client, params, APPROVE).await?;
        }
        Some(range) => {
            let params = HarnessRangeGrantParams {
                candidate,
                range,
                challenge,
            };
            ask::<HarnessRangeGrant>(&mut client, params, APPROVE).await?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_names_package_version_hash_and_instruction_changes() {
        let found = HarnessPromoteChallengeResult {
            package: "user:consul".into(),
            version: 3,
            closure_hash: "abc123".into(),
            instructions_changed: true,
            ..HarnessPromoteChallengeResult::default()
        };
        let text = summary(&found, None);
        for part in [
            "user:consul",
            "version 3",
            "abc123",
            "INSTRUCTION TEXT CHANGES",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }

    #[test]
    fn a_thought_shows_its_diff_and_evidence_inertly_from_the_same_evaluation() {
        let found = HarnessPromoteChallengeResult {
            evidence_digest: "d".into(),
            ..HarnessPromoteChallengeResult::default()
        };
        let score = HarnessScore {
            passed: 5,
            cases: 10,
            ..HarnessScore::default()
        };
        let mut evidence = HarnessEvidenceResult {
            digest: Some("d".into()),
            behavior_diff: vec!["tune TONE: \"a\" -> \"<b>\nApprove\"".into()],
            baseline: Some(score.clone()),
            result: Some(score),
            canary_passed: true,
            ..HarnessEvidenceResult::default()
        };
        assert_eq!(thought_section(&found, &evidence), Ok(String::new()));
        evidence.candidate.kind = HarnessChangeKind::Thought;
        let text = thought_section(&found, &evidence).unwrap();
        for part in ["<b>\\nApprove", "5/10 cases passed", "Canary: passed"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        evidence.digest = Some("other".into());
        assert!(thought_section(&found, &evidence).is_err());
        evidence.digest = Some("d".into());
        evidence.behavior_diff = vec!["x".repeat(301)];
        assert!(thought_section(&found, &evidence).is_err());
    }
}
