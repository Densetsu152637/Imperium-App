//! `imperium lookup`: the offline lookup packs on the daemon's computer.

use clap::Subcommand;
use imperium_protocol::methods::{
    LookupInstall, LookupInstallParams, LookupPacks, LookupPacksParams, LookupPacksResult,
    LookupRemove, LookupRemoveParams,
};

#[derive(Debug, Subcommand)]
pub(crate) enum LookupCommand {
    /// Show the lookup packs and which are installed.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Download and install packs.
    Install {
        #[arg(required = true)]
        packs: Vec<String>,
        /// A licence you accept, by its name; repeat for each.
        #[arg(long = "accept-licence", value_name = "LICENCE")]
        accept_licences: Vec<String>,
    },
    /// Remove installed packs.
    Remove {
        #[arg(required = true)]
        packs: Vec<String>,
    },
}

/// One line per pack. A pack the lock has not published has no size.
fn table(result: &LookupPacksResult) -> String {
    let mut out = String::new();
    for pack in &result.packs {
        let state = if pack.installed {
            "installed"
        } else if pack.url.is_empty() {
            "not published yet"
        } else {
            "not installed"
        };
        out.push_str(&format!(
            "{} {}  {}{}  {} MB  {}\n",
            pack.id,
            pack.version,
            state,
            if pack.core { " (core)" } else { "" },
            pack.bytes.div_ceil(1 << 20),
            pack.licence,
        ));
    }
    out
}

/// Runs one `imperium lookup` subcommand.
pub(crate) fn run(command: LookupCommand) -> anyhow::Result<()> {
    crate::rpc::block_on(async {
        let (mut client, _) = crate::rpc::connect().await?;
        let mut json = false;
        let result = match command {
            LookupCommand::Status { json: as_json } => {
                json = as_json;
                client.call::<LookupPacks>(LookupPacksParams {}).await?
            }
            LookupCommand::Install {
                packs,
                accept_licences,
            } => {
                let params = LookupInstallParams {
                    packs,
                    licences_accepted: accept_licences,
                };
                client.call::<LookupInstall>(params).await?
            }
            LookupCommand::Remove { packs } => {
                client
                    .call::<LookupRemove>(LookupRemoveParams { packs })
                    .await?
            }
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else {
            print!("{}", table(&result));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_protocol::methods::LookupPack;

    #[test]
    fn status_says_what_is_installed_or_unpublished() {
        let pack = |installed, url: &str| LookupPack {
            id: "wordnet".into(),
            url: url.into(),
            installed,
            ..LookupPack::default()
        };
        let text = table(&LookupPacksResult {
            packs: vec![pack(true, "u"), pack(false, ""), pack(false, "u")],
        });
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("  installed"));
        assert!(lines[1].contains("not published yet"));
        assert!(lines[2].contains("not installed"));
    }
}
