//! What the agents' `diagnostics` tool (66/E13) reads from the language servers: the lists they
//! published for open files, and the built-in checks. Nothing here starts a server.

use std::path::Path;
use std::sync::{Arc, Weak};

use imperium_protocol::methods::{LangDiagnostic, LangSeverity};
use imperium_tools::diagnostics::{DiagnosticsSource, FileProblems, Problem, Report};

use super::{LangHost, hooks};
use crate::DaemonState;

struct Source(Weak<DaemonState>);

fn severity(severity: &LangSeverity) -> &'static str {
    match severity {
        LangSeverity::Error => "error",
        LangSeverity::Warning => "warning",
        LangSeverity::Info => "info",
        LangSeverity::Hint => "hint",
    }
}

fn problem(found: &LangDiagnostic) -> Problem {
    Problem {
        line: found.line,
        column: found.column,
        severity: severity(&found.severity),
        message: found.message.clone(),
        source: found.source.clone(),
    }
}

/// The published lists of the running servers of `root`, with each file's buffer text.
fn collect(
    host: &LangHost,
    root: &Path,
    path: Option<&Path>,
) -> (bool, Vec<(FileProblems, String)>) {
    let same = |a: &Path, b: &Path| imperium_lsp::inside(a, b) && imperium_lsp::inside(b, a);
    let inner = host.lock();
    let mut running = false;
    let mut files = Vec::new();
    for (_, server) in inner.running.iter().filter(|(key, _)| same(&key.0, root)) {
        running |= path.is_none_or(|path| server.docs.keys().any(|open| same(open, path)));
        for (file, doc) in &server.docs {
            if path.is_some_and(|path| !same(file, path)) {
                continue;
            }
            let Some((found, stale)) = server.problems.get(file) else {
                continue;
            };
            let problems = FileProblems {
                path: file.clone(),
                problems: found.iter().map(problem).collect(),
                from_unsaved_buffer: false,
                stale: *stale,
            };
            files.push((problems, doc.text.clone()));
        }
    }
    (running, files)
}

impl DiagnosticsSource for Source {
    fn report(&self, root: &Path, path: Option<&Path>) -> Report {
        let Some(state) = self.0.upgrade() else {
            return Report::default();
        };
        let (running, files) = collect(&state.lang, root, path);
        Report {
            // The disk is read with the servers' lock released.
            files: files
                .into_iter()
                .map(|(mut file, text)| {
                    file.from_unsaved_buffer =
                        std::fs::read_to_string(&file.path).ok().as_deref() != Some(text.as_str());
                    file
                })
                .collect(),
            running,
            paused: hooks::paused(&state, root).is_some(),
        }
    }

    fn check(&self, path: &str, text: &str) -> Option<Vec<Problem>> {
        let found = imperium_lsp::check::check(path, text).ok()?;
        Some(
            found
                .into_iter()
                .map(|found| Problem {
                    line: found.line,
                    column: found.column,
                    severity: "error",
                    message: found.message,
                    source: Some(found.source.to_string()),
                })
                .collect(),
        )
    }
}

/// Makes this daemon's servers readable by the tool; once for each daemon.
pub(crate) fn register(daemon: &Weak<DaemonState>) {
    let Some(state) = daemon.upgrade() else {
        return;
    };
    if !std::mem::replace(&mut state.lang.lock().diagnosable, true) {
        imperium_tools::diagnostics::add_diagnostics_source(Arc::new(Source(daemon.clone())));
    }
}
