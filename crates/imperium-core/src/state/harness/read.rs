//! Read-only harness RPC state operations.

use std::path::Path;
use std::sync::{Arc, PoisonError};

use imperium_engine::ratio::Program;
use imperium_protocol::methods::{
    HarnessInfo, HarnessPackage, HarnessProfile, HarnessSourceFile, HarnessTool,
    HarnessesCheckResult, HarnessesListResult, HarnessesReplayResult, HarnessesSourceResult,
};

use super::{DaemonState, info, package_info};
use crate::harnesses::Choice;
use crate::ratio_tapes::Tapes;

/// The kind of the error a replay that left its tape raises.
const DIVERGED: &str = "Replay";

/// The most scheduling events a replayed turn's result carries.
const MAX_REPLAY_EVENTS: usize = 10_000;

/// A recorded harness turn, ready to run again.
struct RecordedTurn {
    resolved: crate::harnesses::Resolved,
    setup: imperium_engine::ratio::TurnSetup,
    tape: String,
    keys: imperium_engine::ratio::Keys,
}

/// The harnesses `program` declares with `tool`, as clients see them.
fn tools_of(program: &Program) -> Vec<HarnessTool> {
    program
        .tools
        .iter()
        .map(|tool| HarnessTool {
            name: tool.name.clone(),
            description: tool.description.clone(),
            effects: tool.effects.iter().cloned().collect(),
            named_tools: tool.named_tools.iter().cloned().collect(),
        })
        .collect()
}

impl DaemonState {
    /// `harnesses.list`.
    pub(crate) fn harnesses_list(&self) -> HarnessesListResult {
        let settings = self.settings();
        let packages = crate::harnesses::list(
            self.paths.config_dir(),
            &settings.harness.offered,
            &self.harness_sources(None, &self.settings(), None),
        )
        .into_iter()
        .map(|l| HarnessPackage {
            name: l.name,
            version: l.version,
            source: l.source,
            path: l.path.map(|p| p.display().to_string()),
            hash: l.hash,
            closure_hash: l.closure_hash,
            has_turn: l.has_turn,
            diagnostics: l.diagnostics,
            offered: l.offered,
            active: l.active,
        })
        .collect();
        let profiles = self
            .harness_profiles()
            .into_iter()
            .filter(|p| p.harness.is_some())
            .map(|p| HarnessProfile {
                harness: p.harness.clone().unwrap_or_default(),
                settings: p.harness_settings.keys().cloned().collect(),
                name: p.name,
                description: p.description,
                origin: p.origin,
            })
            .collect();
        HarnessesListResult {
            packages,
            profiles,
            enabled: settings.ratio.enabled,
            select: settings
                .harness
                .select
                .clone()
                .unwrap_or_else(|| "native".into()),
        }
    }

    /// `harnesses.check`: whatever `ratio.enabled` says, a package can be checked; with
    /// `test`, its `test` blocks run against Ratio's testing host. With `session`, the package
    /// is looked up where that session's harness is.
    ///
    /// # Errors
    ///
    /// An explicitly supplied session must be open.
    pub(crate) fn harnesses_check(
        &self,
        spec: &str,
        test: bool,
        session: Option<&str>,
    ) -> Result<HarnessesCheckResult, String> {
        let sources = self.check_sources(session)?;
        let mut result = self.harnesses_check_only(spec, &sources);
        // A package that compiles but cannot be selected (its entry cannot run) still has
        // tests: they run against the package `spec` names.
        let selected = result.harness.as_ref().map(|h| h.name.clone());
        if test && selected.as_deref() != Some("native") {
            let target = match selected {
                Some(name) if !spec.trim().ends_with(".ratio") => name,
                _ => spec.trim().to_owned(),
            };
            match crate::harnesses::test(&target, self.paths.config_dir(), &sources) {
                Ok(report) => {
                    result.tests = Some(imperium_protocol::methods::HarnessTestReport {
                        build_hash: report.build_hash.clone(),
                        passed: u32::try_from(report.passed).unwrap_or(u32::MAX),
                        failed: u32::try_from(report.failed).unwrap_or(u32::MAX),
                        tests: report
                            .tests
                            .iter()
                            .map(|t| imperium_protocol::methods::HarnessTestResult {
                                name: t.name.clone(),
                                outcome: t.outcome.name().to_owned(),
                                kind: t.kind.clone(),
                                message: t.message.clone(),
                            })
                            .collect(),
                    });
                }
                Err(error) => result.tests_error = Some(error),
            }
        }
        Ok(result)
    }

    /// The plugins' and the project's packages a check may reach: the user's own, or those of
    /// `session` while it is open.
    fn check_sources(&self, session: Option<&str>) -> Result<crate::harnesses::Sources, String> {
        let Some(id) = session else {
            return Ok(self.harness_sources(None, &self.settings(), None));
        };
        let session = self
            .session(id)
            .ok_or_else(|| format!("no open session {id:?}"))?;
        let environment_id = self
            .placements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session.id())
            .and_then(|p| p.environment_id.clone());
        Ok(self.harness_sources(
            Some(Path::new(session.project_dir())),
            &self.session_settings(session.id()),
            environment_id.as_deref(),
        ))
    }

    fn harnesses_check_only(
        &self,
        spec: &str,
        sources: &crate::harnesses::Sources,
    ) -> HarnessesCheckResult {
        match crate::harnesses::select(
            spec,
            &self.harness_profiles(),
            &self.settings().harness.settings,
            self.paths.config_dir(),
            sources,
            &self.settings().harness.offered,
        ) {
            Ok(Choice::Native { profile, .. }) => HarnessesCheckResult {
                ok: true,
                harness: Some(HarnessInfo {
                    profile,
                    ..HarnessInfo::native()
                }),
                has_turn: true,
                ..HarnessesCheckResult::default()
            },
            Ok(Choice::Ratio(selection)) => HarnessesCheckResult {
                ok: true,
                has_turn: selection.resolved.program.turn_entry().is_some(),
                effects: selection.resolved.program.effects.iter().cloned().collect(),
                tools: tools_of(&selection.resolved.program),
                harness: Some(info(&selection)),
                notices: selection.notices.clone(),
                diagnostics: None,
                tests: None,
                tests_error: None,
            },
            Err(error) => HarnessesCheckResult {
                ok: false,
                diagnostics: Some(error),
                ..HarnessesCheckResult::default()
            },
        }
    }

    /// `harnesses.source`.
    ///
    /// # Errors
    ///
    /// What [`crate::harnesses::source`] refuses.
    pub(crate) fn harnesses_source(&self, spec: &str) -> Result<HarnessesSourceResult, String> {
        let (resolved, files) = crate::harnesses::source(
            spec,
            self.paths.config_dir(),
            &self.harness_sources(None, &self.settings(), None),
        )?;
        Ok(HarnessesSourceResult {
            harness: package_info(&resolved),
            files: files
                .into_iter()
                .map(|f| HarnessSourceFile {
                    path: f.path,
                    text: f.text,
                })
                .collect(),
        })
    }

    /// `harnesses.replay`: runs recorded turn `turn` of session `id` again from its tape, on the
    /// package it was recorded with. The session is neither read nor changed beyond its tape.
    ///
    /// # Errors
    ///
    /// No such session or recorded turn, a tape that changed or is another version's, or a package
    /// that changed since.
    pub(crate) async fn harnesses_replay(
        self: Arc<Self>,
        id: String,
        turn: u32,
    ) -> Result<HarnessesReplayResult, String> {
        let state = Arc::clone(&self);
        let opened = tokio::task::spawn_blocking(move || state.open_recorded_turn(&id, turn));
        let recorded = opened.await.map_err(|error| error.to_string())??;
        let program = &recorded.resolved.program;
        let replayed = imperium_engine::ratio::replay_turn(
            program,
            &recorded.setup,
            &recorded.tape,
            &recorded.keys,
            imperium_engine::ratio::lang::CancelToken::new(),
        )
        .await?;
        let (reply, status, error, stopped) = match replayed.reply {
            Ok(reply) => {
                let text = if reply.labels.is_empty() {
                    reply.text
                } else {
                    imperium_engine::ratio::redacted(&recorded.keys.redact(), &reply.text)
                };
                (Some(text), Some(reply.status), None, false)
            }
            Err((kind, message)) => {
                let stopped = kind == DIVERGED;
                (None, None, Some(format!("{kind}: {message}")), stopped)
            }
        };
        let omitted = replayed.events.len().saturating_sub(MAX_REPLAY_EVENTS);
        Ok(HarnessesReplayResult {
            harness: package_info(&recorded.resolved),
            turn,
            ok: !stopped && replayed.report.diverged.is_empty(),
            reply,
            status,
            error,
            entries: replayed.report.entries,
            replayed: replayed.report.replayed,
            redacted: replayed.report.redacted,
            diverged: replayed.report.diverged,
            events: replayed
                .events
                .into_iter()
                .take(MAX_REPLAY_EVENTS)
                .collect(),
            events_omitted: omitted as u64,
        })
    }

    /// The tape of session `id`'s recorded turn, the package it ran and the session's keys.
    fn open_recorded_turn(&self, id: &str, turn: u32) -> Result<RecordedTurn, String> {
        // The id names a file: only one this daemon could have given.
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if id.is_empty() || !id.chars().all(plain) {
            return Err(format!("no session {id:?}"));
        }
        let journal = self
            .remembered_journal(id)
            .ok_or_else(|| format!("no session {id}"))?;
        let (header, tape) = Tapes::of(&journal).read(turn)?;
        // A project's package loads only from a trusted folder: the session's own, when it is
        // open.
        let project = self.session(id).map(|s| s.project_dir().to_owned());
        let sources = self.harness_sources(
            project.as_deref().map(Path::new),
            &self.session_settings(id),
            None,
        );
        let resolved =
            crate::harnesses::resolve_in(&header.spec, self.paths.config_dir(), &sources)?;
        let program = &resolved.program;
        if program.hash != header.hash || program.closure_hash != header.closure_hash {
            return Err(format!(
                "{} changed since turn {turn} was recorded (it was {}, it is {}), so the turn \
                 cannot be replayed",
                program.name, header.hash, program.hash
            ));
        }
        let keys = crate::ratio_state::session_keys(self.secrets().as_ref(), id)?;
        Ok(RecordedTurn {
            resolved,
            setup: header.setup,
            tape,
            keys,
        })
    }
}
