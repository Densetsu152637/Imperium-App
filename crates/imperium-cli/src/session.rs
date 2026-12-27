//! Daemon session commands.

pub(crate) mod bundle;
pub(crate) mod handover;
pub(crate) mod prepare_envelope;

use imperium_protocol::methods::{
    ExportFormat, SessionControl, SessionControlParams, SessionExport, SessionExportParams,
    SessionList, SessionListParams, SessionSummary,
};
use imperium_protocol::methods::{
    Method as _, SessionBranch, SessionBranchParams, SessionBranchResult, SessionImport,
    SessionImportParams,
};

use crate::rpc::{block_on, connect};

/// Lists running sessions, or with `archived` only the archived ones.
pub fn list(archived: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client.call::<SessionList>(SessionListParams {}).await?;
        let shown: Vec<&SessionSummary> = listing
            .sessions
            .iter()
            .filter(|session| session.archived == archived)
            .collect();
        if shown.is_empty() {
            println!(
                "{}",
                if archived {
                    "No archived sessions."
                } else {
                    "No sessions. Start one with: imperium chat"
                }
            );
        }
        for session in shown {
            println!("{}", describe(session));
        }
        Ok(())
    })
}

fn describe(session: &SessionSummary) -> String {
    let title = if session.title.is_empty() {
        "(no messages yet)"
    } else {
        session.title.as_str()
    };
    let status = serde_json::to_value(session.status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default();
    format!(
        "{}  {:<15} {}  {}  {}",
        session.session_id,
        if session.archived {
            "archived"
        } else {
            &status
        },
        session.model.as_deref().unwrap_or("no model"),
        session.project_dir,
        if session.read_only {
            format!("[read-only] {title}")
        } else {
            title.to_string()
        },
    )
}

/// Archives a session (`archive`) or resumes an archived one (`unarchive`).
pub fn set_archived(session_id: String, archived: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<SessionControl>(SessionControlParams {
                session_id: session_id.clone(),
                directory: None,
                action: if archived { "archive" } else { "unarchive" }.into(),
                resume_policy: None,
                repo: None,
                pull_request: None,
                model: None,
                effort: None,
                permission_mode: None,
                pinned: None,
                title: None,
                harness: None,
                mode: None,
                summarize_with_previous: false,
                dry_run: false,
                preview_token: None,
            })
            .await?;
        println!(
            "{} session {session_id}",
            if archived { "archived" } else { "unarchived" }
        );
        Ok(())
    })
}

/// Stores a bundle as a new, archived, read-only session.
pub fn import(file: &std::path::Path, searchable: bool) -> anyhow::Result<()> {
    // The daemon reads the file, so it needs the whole path.
    let path = std::path::absolute(file)?.to_string_lossy().into_owned();
    block_on(async {
        let (mut client, _) = connect().await?;
        let imported = client
            .call::<SessionImport>(SessionImportParams { path, searchable })
            .await?;
        println!("Imported as session {}", imported.session_id);
        if let Some(notice) = imported.notice {
            println!("{notice}");
        }
        Ok(())
    })
}

/// Forks an imported session into an environment.
pub fn fork(session_id: String, environment: &str, repositories: &[String]) -> anyhow::Result<()> {
    // The daemon reads the folders, so it needs the whole paths.
    let picks = repositories
        .iter()
        .map(|folder| match folder.as_str() {
            "-" => Ok(None),
            folder => {
                std::path::absolute(folder).map(|path| Some(path.to_string_lossy().into_owned()))
            }
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    block_on(async {
        let (mut client, _) = connect().await?;
        let environment = crate::env::resolve(&mut client, environment).await?;
        let mut params = serde_json::to_value(SessionBranchParams {
            session_id,
            at: None,
            title: None,
            worktree: false,
            environment_id: Some(environment.id),
        })?;
        if !picks.is_empty() {
            // Not a field of the typed params.
            params["checkpoint_repositories"] = serde_json::json!(picks);
        }
        let forked: SessionBranchResult =
            serde_json::from_value(client.call_value(SessionBranch::NAME, params).await?)?;
        println!("Forked into session {}", forked.session_id);
        Ok(())
    })
}

/// Writes a session's transcript to `output`, or standard output.
pub fn export(
    session_id: String,
    format: &str,
    no_subagents: bool,
    output: Option<std::path::PathBuf>,
) -> anyhow::Result<()> {
    let format = match format {
        "md" | "markdown" => ExportFormat::Markdown,
        "json" => ExportFormat::Json,
        other => anyhow::bail!("unknown format {other:?}: use md or json"),
    };
    block_on(async {
        let (mut client, _) = connect().await?;
        let exported = client
            .call::<SessionExport>(SessionExportParams {
                session_id,
                format,
                include_subagents: no_subagents.then_some(false),
            })
            .await?;
        if let Some(warning) = &exported.warning {
            eprintln!("warning: {warning}");
        }
        match output {
            Some(path) => {
                std::fs::write(&path, exported.content)?;
                eprintln!("wrote {}", path.display());
            }
            None => print!("{}", exported.content),
        }
        Ok(())
    })
}
