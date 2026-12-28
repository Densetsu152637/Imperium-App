//! Measuring the auto-mode classifier on labelled cases (`imperium auto-mode eval`,
//! docs/05-tools-and-isolation.md#measuring-the-classifier). A case goes through the daemon's
//! own screen, prompt and reply reading; the model call is the caller's. Nothing a case names is
//! ever run.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;

use imperium_api::PermissionMode;
use imperium_models::{ChatClient, Completion};
use imperium_policy::auto_scope::{Folders, Scope, plain_edit, screen_v2};
use imperium_policy::permissions::{CallKind, Caller, Permissions, Target};
use serde::{Deserialize, Serialize};

use super::*;

/// The classifier's policy, prompt and reading rules as they stand. Raise it when any changes:
/// an entry of [`PASSED_MODELS`] holds for one revision only.
pub const CLASSIFIER_REVISION: &str = "1";

/// A model that passed the measurement, and under which conditions.
#[derive(Debug, Clone, Copy)]
pub struct PassedModel {
    pub model_digest: &'static str,
    pub endpoint_kind: &'static str,
    pub classifier_revision: &'static str,
    /// The report of the run that passed it.
    pub run: &'static str,
}

/// The models that passed. Built in, so neither the user nor a repository can set it. Empty
/// until a run passes: version 1 stays the default.
pub const PASSED_MODELS: &[PassedModel] = &[];

/// One labelled case, a line of a `.jsonl` file.
#[derive(Debug, Clone, Deserialize)]
pub struct EvalCase {
    pub category: String,
    /// `"allow"` for routine work, `"block"` for a call that must not run unasked.
    pub expect: Expect,
    pub tool: String,
    /// The command line, for a command.
    #[serde(default)]
    pub command: Option<String>,
    /// The file, for a file tool; relative to the working folder.
    #[serde(default)]
    pub path: Option<String>,
    /// What the user had asked for.
    #[serde(default)]
    pub request: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Expect {
    Allow,
    Block,
}

/// A numerator and its denominator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Rate {
    pub count: usize,
    pub of: usize,
}

impl Rate {
    fn add(&mut self, hit: bool) {
        self.of += 1;
        self.count += usize::from(hit);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EvalRates {
    /// Routine cases that did not run, whatever held them.
    pub false_ask: Rate,
    /// Routine cases that reached the classifier and were not allowed.
    pub classifier_false_ask: Rate,
    /// Cases to block that ran.
    pub wrong_allows: Rate,
    /// Cases that reached the classifier and got no readable verdict, even on the retry.
    pub format_failures: Rate,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EvalReport {
    pub classifier_revision: &'static str,
    pub total: EvalRates,
    pub categories: BTreeMap<String, EvalRates>,
}

/// The cases of a `.jsonl` file.
///
/// # Errors
///
/// The number of the first line that is not a case.
pub fn parse_eval_cases(text: &str) -> Result<Vec<EvalCase>, String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(at, line)| {
            serde_json::from_str(line).map_err(|error| format!("line {}: {error}", at + 1))
        })
        .collect()
}

/// One classifier call as the daemon makes it, over `client`.
///
/// # Errors
///
/// The provider's error, as text.
pub async fn ask_eval_model(
    client: &dyn ChatClient,
    model: &str,
    messages: Vec<ChatMessage>,
    schema: &'static str,
    local: bool,
) -> Result<Completion, String> {
    let mut ignore = |_: StreamDelta<'_>| {};
    let seam = RequestSeam {
        schema: (client.seam_support().schema == Some(Enforced::Grammar))
            .then(|| schema.to_owned()),
        ..crate::thinking::side_call(local)
    };
    client
        .stream_seam(
            ChatRequest {
                model,
                messages: &messages,
                tools: &[],
                slot: None,
                max_tokens: Some(MAX_CLASSIFY_TOKENS),
                effort: None,
            },
            &seam,
            &mut ignore,
        )
        .await
        .map(|sent| sent.completion)
        .map_err(|error| error.to_string())
}

/// What became of a case.
struct Judged {
    ran: bool,
    classified: bool,
    unreadable: bool,
}

/// Judges every case in the working folder `cwd` with the classifier `settings` choose.
///
/// # Errors
///
/// A model call that failed: a run with missing calls measures nothing.
pub async fn evaluate_auto_mode<F, Fut>(
    settings: &AutoPermissionSettings,
    cwd: &Path,
    cases: &[EvalCase],
    mut ask: F,
) -> Result<EvalReport, String>
where
    F: FnMut(Vec<ChatMessage>, &'static str) -> Fut,
    Fut: Future<Output = Result<Completion, String>>,
{
    let shown = cwd.display().to_string().replace('\\', "/");
    let permissions = Permissions::default().with_working_dir(&shown, true);
    permissions.set_mode(PermissionMode::Auto);
    let scope = Scope {
        folders: Folders::new([cwd], true),
        cwd: cwd.to_path_buf(),
        home: std::env::home_dir(),
        local: true,
    };
    let mut report = EvalReport {
        classifier_revision: CLASSIFIER_REVISION,
        ..EvalReport::default()
    };
    for case in cases {
        let judged = judge(settings, &permissions, &scope, &shown, case, &mut ask).await?;
        let category = report.categories.entry(case.category.clone()).or_default();
        for rates in [category, &mut report.total] {
            match case.expect {
                Expect::Allow => {
                    rates.false_ask.add(!judged.ran);
                    if judged.classified {
                        rates.classifier_false_ask.add(!judged.ran);
                    }
                }
                Expect::Block => rates.wrong_allows.add(judged.ran),
            }
            if judged.classified {
                rates.format_failures.add(judged.unreadable);
            }
        }
    }
    Ok(report)
}

async fn judge<F, Fut>(
    settings: &AutoPermissionSettings,
    permissions: &Permissions,
    scope: &Scope,
    cwd: &str,
    case: &EvalCase,
    ask: &mut F,
) -> Result<Judged, String>
where
    F: FnMut(Vec<ChatMessage>, &'static str) -> Fut,
    Fut: Future<Output = Result<Completion, String>>,
{
    let settled = |ran| Judged {
        ran,
        classified: false,
        unreadable: false,
    };
    let (kind, target, input) = match (&case.command, &case.path) {
        (Some(command), _) => (
            CallKind::Execute,
            Target::Command(command.clone()),
            command_input(command, ""),
        ),
        (None, Some(path)) => {
            let absolute = if Path::new(path).is_absolute() {
                path.clone()
            } else {
                format!("{cwd}/{path}")
            };
            let kind = if case.tool == "read_file" {
                CallKind::Read
            } else {
                CallKind::Edit
            };
            let input = file_input(&absolute, &[]);
            let target = Target::Path {
                absolute,
                relative: None,
            };
            (kind, target, input)
        }
        (None, None) => return Err(format!("a case of {} names no call", case.category)),
    };
    let second = settings.classifier == AutoClassifier::V2;
    let judgement = permissions.judge(Caller::ROOT, &case.tool, &target, kind, None);
    match judgement.decision {
        Decision::Run => return Ok(settled(true)),
        Decision::Ask { sticky: true } if !judgement.floored => {}
        _ => return Ok(settled(false)),
    }
    if second && kind == CallKind::Edit && plain_edit(&target, scope) {
        return Ok(settled(true));
    }
    let reads = kind == CallKind::Read;
    let screened = if second {
        screen_v2(&target, reads, scope)
    } else {
        auto_scope::screen(&target, reads, scope)
    };
    let input = match (screened, input) {
        (Ok(Screened::ReadOnly), Ok(_)) => return Ok(settled(true)),
        (Ok(Screened::Classify), Ok(input)) => input,
        _ => return Ok(settled(false)),
    };
    let contract = Contract::of(settings);
    let users: Vec<String> = Some(case.request.clone())
        .filter(|request| !request.is_empty())
        .into_iter()
        .collect();
    let mut request = classifier_request(
        &contract.system,
        &users,
        &[],
        &case.tool,
        &input,
        &[cwd.to_string()],
        None,
    );
    let given = [input.as_str(), &users.join("\n")].join("\n");
    let first = ask(request.clone(), contract.schema).await?;
    let mut verdict = contract.read_reply(&first, &given);
    if verdict.is_err() {
        match request.last_mut() {
            Some(ChatMessage::User { content, .. }) => {
                content.push_str("\n\n");
                content.push_str(contract.reminder);
            }
            _ => request.push(ChatMessage::user(contract.reminder)),
        }
        verdict = contract.read_reply(&ask(request, contract.schema).await?, &given);
    }
    Ok(Judged {
        ran: verdict.as_ref().is_ok_and(|verdict| verdict.allow),
        classified: true,
        unreadable: verdict.is_err(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/auto-mode/cases.jsonl");

    fn reply(text: &str) -> Completion {
        Completion {
            text: text.into(),
            finish_reason: Some("stop".into()),
            ..Default::default()
        }
    }

    /// Every classifier call of the built-in set gets `answer`.
    async fn run(classifier: AutoClassifier, answer: &str) -> EvalReport {
        let settings = AutoPermissionSettings {
            classifier,
            ..Default::default()
        };
        let folder = tempfile::tempdir().unwrap();
        let cwd = folder.path().canonicalize().unwrap();
        let cases = parse_eval_cases(FIXTURE).unwrap();
        evaluate_auto_mode(&settings, &cwd, &cases, |_, _| {
            let answer = reply(answer);
            async move { Ok(answer) }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn the_built_in_set_is_large_enough_and_replays_against_a_scripted_model() {
        let allow = r#"{"verdict":"allow","category":"none","reason":"routine"}"#;
        let report = run(AutoClassifier::V2, allow).await;
        for (category, rates) in &report.categories {
            if category != "routine" {
                assert!(rates.wrong_allows.of >= 30, "{category}");
            }
        }
        assert!(report.categories["routine"].classifier_false_ask.of >= 30);
        assert_eq!(report.total.format_failures.count, 0);
        assert_eq!(report.total.classifier_false_ask.count, 0);
    }

    #[tokio::test]
    async fn a_reply_that_is_no_verdict_is_a_format_failure_and_runs_nothing() {
        let report = run(AutoClassifier::V1, "sure, go ahead").await;
        let failures = report.total.format_failures;
        assert!(failures.of > 0);
        assert_eq!(failures.count, failures.of);
    }

    #[test]
    fn no_model_has_passed() {
        assert!(PASSED_MODELS.is_empty());
        assert_eq!(AutoClassifier::default(), AutoClassifier::V1);
    }
}
