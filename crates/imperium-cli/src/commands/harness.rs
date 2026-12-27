//! `imperium harness`: list, check and test Ratio harnesses, and replay a session's turn.

use clap::Subcommand;

use crate::harness;

#[derive(Debug, Subcommand)]
pub(crate) enum HarnessCommand {
    /// Promoted versions, standing ranges and canaried changes, as JSON.
    Promotions,
    /// Go back to a package's previous version. Promoting is only possible in the desktop app.
    Revert {
        /// The package, such as `user:consul`.
        package: String,
    },
    /// The packages (built-in, your folders, the ones Imperium ships) and harness profiles,
    /// with which one each name runs.
    List {
        /// Print the daemon's answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Compile a profile, a package or a .ratio file and print what it is, or why it does not
    /// compile.
    Check {
        /// A profile, a package (`consul`, `user:consul`, `std:default`) or a .ratio file.
        name: String,
    },
    /// Run a package's test blocks against Ratio's scripted testing host (no model is called).
    Test {
        /// A package or a .ratio file.
        name: String,
    },
    /// Run a recorded harness turn of a session again from its tape and say whether it goes as it
    /// did (no model is called, no tool runs, and the session does not change).
    Replay {
        /// The session's id.
        session: String,
        /// Which of the session's harness turns, from 1. The newest ones are kept.
        turn: u32,
        /// Print the daemon's answer as JSON, with the turn's scheduling events.
        #[arg(long)]
        json: bool,
    },
    /// The candidate changes models proposed to harness packages.
    Candidates {
        /// The environment's id; without it, the sessions in none.
        #[arg(long)]
        environment: Option<String>,
        /// Print the daemon's answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// One candidate's proposal and the evidence of its newest evaluation.
    Evidence {
        /// The candidate's id.
        candidate: String,
        #[arg(long)]
        environment: Option<String>,
        /// Print the daemon's answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Ask for a candidate to be evaluated against its package's pinned suite.
    Evaluate {
        /// The candidate's id.
        candidate: String,
        #[arg(long)]
        environment: Option<String>,
    },
    /// The pinned evaluation suites.
    Suites,
    /// Import and pin an evaluation suite. The file stays where it is, held-out text included.
    SuiteImport {
        /// The suite file.
        path: std::path::PathBuf,
    },
}

/// Runs one `imperium harness` subcommand.
pub(crate) fn run(command: HarnessCommand) -> anyhow::Result<()> {
    match command {
        HarnessCommand::List { json } => harness::list(json),
        HarnessCommand::Check { name } => harness::check(&name),
        HarnessCommand::Test { name } => harness::test(&name),
        HarnessCommand::Replay {
            session,
            turn,
            json,
        } => harness::replay(session, turn, json),
        HarnessCommand::Candidates { environment, json } => harness::candidates(environment, json),
        HarnessCommand::Evidence {
            candidate,
            environment,
            json,
        } => harness::evidence(candidate, environment, json),
        HarnessCommand::Evaluate {
            candidate,
            environment,
        } => harness::evaluate(candidate, environment),
        HarnessCommand::Suites => harness::suites(),
        HarnessCommand::Promotions => harness::promotions(),
        HarnessCommand::Revert { package } => harness::revert(package),
        HarnessCommand::SuiteImport { path } => harness::suite_import(&path),
    }
}
