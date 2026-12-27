//! `imperium config export`, `import`, `proposals`, `accept` and `decline`, through the daemon.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use imperium_protocol::methods::{
    ConfigAccept, ConfigDecline, ConfigExport, ConfigExportParams, ConfigImport,
    ConfigImportParams, ConfigProposal, ConfigProposalRef, ConfigProposals, ConfigProposalsParams,
    ProposalState,
};

use crate::rpc::{block_on, connect};

const MAX_FILE_BYTES: u64 = 1024 * 1024;

pub(super) fn export(output: Option<PathBuf>) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let exported = client.call::<ConfigExport>(ConfigExportParams {}).await?;
        match output {
            Some(file) => std::fs::write(&file, exported.text)
                .with_context(|| format!("could not write {}", file.display()))?,
            None => print!("{}", exported.text),
        }
        Ok(())
    })
}

pub(super) fn import(file: &Path) -> anyhow::Result<()> {
    let size = std::fs::metadata(file)
        .with_context(|| format!("could not read {}", file.display()))?
        .len();
    if size > MAX_FILE_BYTES {
        bail!("{} is over 1 MiB", file.display());
    }
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("could not read {}", file.display()))?;
    let desktop = text.contains("[desktop");
    block_on(async {
        let (mut client, _) = connect().await?;
        let imported = client
            .call::<ConfigImport>(ConfigImportParams { text })
            .await?;
        for notice in &imported.notices {
            println!("note: {notice}");
        }
        for proposal in &imported.proposals {
            println!("{}", describe(proposal));
        }
        if !imported.proposals.is_empty() {
            println!("Accept one with `imperium config accept <id>`.");
        }
        if desktop {
            println!("To apply the desktop preferences, import the file in the desktop app.");
        }
        Ok(())
    })
}

pub(super) fn proposals() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listed = client
            .call::<ConfigProposals>(ConfigProposalsParams {})
            .await?;
        if listed.proposals.is_empty() {
            println!("No proposals.");
        }
        for proposal in &listed.proposals {
            println!("{}", describe(proposal));
        }
        Ok(())
    })
}

pub(super) fn accept(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<ConfigAccept>(ConfigProposalRef { id })
            .await?;
        println!("Accepted.");
        Ok(())
    })
}

pub(super) fn decline(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<ConfigDecline>(ConfigProposalRef { id })
            .await?;
        println!("Declined.");
        Ok(())
    })
}

/// A proposal as lines. The values come from a file, so they are printed escaped.
fn describe(proposal: &ConfigProposal) -> String {
    let state = match proposal.state {
        ProposalState::Pending => "waiting",
        ProposalState::Accepted => "accepted",
        ProposalState::Declined => "declined",
    };
    let shown = |value: &Option<serde_json::Value>| {
        value
            .as_ref()
            .map_or_else(|| "(none)".to_string(), ToString::to_string)
    };
    let mut text = format!(
        "{} {state} {} {:?} from {}\n    before: {}\n    after: {}",
        proposal.id,
        proposal.unit,
        proposal.entry_id,
        proposal.source,
        shown(&proposal.before),
        shown(&proposal.after)
    );
    if let Some(note) = &proposal.note {
        text.push_str(&format!("\n    {note}"));
    }
    text
}
