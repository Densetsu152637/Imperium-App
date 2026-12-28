//! `imperium search local status|install|update|use|remove`: the search server the daemon runs on
//! this computer for `web.search = "local"`. The daemon does the work and answers the changes only
//! to a process of the user's own; `install` and `update` show every download and ask first.

use std::time::Duration;

use clap::Subcommand;
use imperium_client::Client;
use imperium_protocol::methods::{
    LocalSearchInstall, LocalSearchInstallParams, LocalSearchJob, LocalSearchOffer,
    LocalSearchRemove, LocalSearchRemoveParams, LocalSearchStatus, LocalSearchStatusParams,
    LocalSearchStatusResult, LocalSearchUpdate, LocalSearchUse, LocalSearchUseParams,
};

use crate::rpc::{block_on, connect};
use crate::vllm::confirm;

/// How often a running install is asked how far it is.
const POLL: Duration = Duration::from_millis(500);

/// What the user is told before the install and with the status.
const DISCLOSURE: &str = "Local search runs SearXNG on this computer. Your searches do not go to \
    an Imperium server or a search API: SearXNG sends each one from your internet address to the \
    search engines that are on. They see your address and the search, but no cookies or account, \
    and SearXNG presents itself to them as a web browser. An engine can block searches from your \
    address; Imperium says so and does not try to get around it.";

#[derive(Debug, Subcommand)]
pub(crate) enum SearchCommand {
    /// Local web search: SearXNG, run by Imperium on this computer.
    Local {
        #[command(subcommand)]
        command: LocalCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum LocalCommand {
    /// Whether local search is installed and running, which engines are paused, and what
    /// installing it would download.
    Status,
    /// Download and install the SearXNG this Imperium pins. Shows every download, its source and
    /// the licence, and asks first.
    Install {
        /// Do not ask: the list that is shown is approved.
        #[arg(long)]
        yes: bool,
    },
    /// Update to the SearXNG this Imperium pins; the one in use is kept to go back to. Shows
    /// every download and asks first.
    Update {
        /// Do not ask: the list that is shown is approved.
        #[arg(long)]
        yes: bool,
    },
    /// Switch to an install that is on this computer, or let the one in use start again after it
    /// kept failing. Downloads nothing.
    Use {
        /// The commit, or at least its first twelve characters, as `status` shows it.
        commit: String,
    },
    /// Stop local search and delete it. The settings stay as they are.
    Remove {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
}

pub(crate) fn run(command: SearchCommand) -> anyhow::Result<()> {
    let SearchCommand::Local { command } = command;
    match command {
        LocalCommand::Status => block_on(async {
            let (mut client, _) = connect().await?;
            print!("{}", describe(&status(&mut client).await?));
            Ok(())
        }),
        LocalCommand::Install { yes } => {
            refuse_for_agents("installing local search")?;
            block_on(install(false, yes))
        }
        LocalCommand::Update { yes } => {
            refuse_for_agents("updating local search")?;
            block_on(install(true, yes))
        }
        LocalCommand::Use { commit } => {
            refuse_for_agents("switching local search")?;
            block_on(async {
                let (mut client, _) = connect().await?;
                let params = LocalSearchUseParams { commit };
                print!(
                    "{}",
                    describe(&client.call::<LocalSearchUse>(params).await?)
                );
                Ok(())
            })
        }
        LocalCommand::Remove { yes } => {
            refuse_for_agents("removing local search")?;
            if !confirm("Stop local search and delete it?", yes)? {
                println!("Nothing was removed.");
                return Ok(());
            }
            block_on(async {
                let (mut client, _) = connect().await?;
                client
                    .call::<LocalSearchRemove>(LocalSearchRemoveParams {})
                    .await?;
                println!("Local search was removed. web.search was left as it is.");
                Ok(())
            })
        }
    }
}

/// The daemon refuses an agent's command too; this says it before anything is asked.
fn refuse_for_agents(what: &str) -> anyhow::Result<()> {
    crate::local::judge_caller(what, "Settings, Web and search").map(drop)
}

async fn status(client: &mut Client) -> anyhow::Result<LocalSearchStatusResult> {
    Ok(client
        .call::<LocalSearchStatus>(LocalSearchStatusParams {})
        .await?)
}

/// Shows what would be downloaded, asks, and follows the install to its end. The daemon is given
/// the commit that was shown and installs no other.
async fn install(update: bool, yes: bool) -> anyhow::Result<()> {
    let (mut client, _) = connect().await?;
    let now = status(&mut client).await?;
    if update && now.commit.is_none() {
        anyhow::bail!(
            "local search is not installed: install it with `imperium search local install`"
        );
    }
    let Some(offer) = &now.offer else {
        println!("Local search is installed and up to date.");
        return Ok(());
    };
    println!("{DISCLOSURE}\n");
    print!("{}", list_downloads(offer, &now.licence, &now.source));
    if !confirm("Download and install it?", yes)? {
        println!("Nothing was downloaded.");
        return Ok(());
    }
    let params = LocalSearchInstallParams {
        commit: offer.commit.clone(),
    };
    let job = if update {
        client.call::<LocalSearchUpdate>(params).await?
    } else {
        client.call::<LocalSearchInstall>(params).await?
    };
    follow(&mut client, job).await?;
    println!("Local search is installed.");
    if !now.selected {
        println!("Use it with `imperium config set web.search local`.");
    }
    Ok(())
}

/// Prints each step of `job` until it ends; an error when it failed.
async fn follow(client: &mut Client, mut job: LocalSearchJob) -> anyhow::Result<()> {
    let mut step = String::new();
    loop {
        if job.step != step {
            println!("{}", job.step);
            step.clone_from(&job.step);
        }
        match job.state.as_str() {
            "running" => tokio::time::sleep(POLL).await,
            "done" => return Ok(()),
            _ => anyhow::bail!(
                "local search could not be installed: {}{}",
                job.message.as_deref().unwrap_or("no reason given"),
                job.log
                    .iter()
                    .map(|line| format!("\n  {line}"))
                    .collect::<String>()
            ),
        }
        job = status(client)
            .await?
            .job
            .ok_or_else(|| anyhow::anyhow!("the daemon no longer knows of the install"))?;
    }
}

/// Every download of `offer` with its source, size and digest, the licence and where it goes.
fn list_downloads(offer: &LocalSearchOffer, licence: &str, source: &str) -> String {
    let mut text = format!(
        "SearXNG {} (licence {licence}, source {source})\nThis downloads:\n",
        offer.commit
    );
    for download in &offer.downloads {
        text.push_str(&format!(
            "  {} from {}, about {} MiB\n",
            download.what, download.from, download.approx_mib
        ));
        if let Some(sha256) = &download.sha256 {
            text.push_str(&format!("    SHA-256 {sha256}\n"));
        }
    }
    text.push_str(&format!(
        "It goes in {} and takes about {} MiB there.\n",
        offer.destination, offer.disk_mib
    ));
    if !offer.ignored_environment.is_empty() {
        text.push_str(&format!(
            "These environment variables are ignored: {}\n",
            offer.ignored_environment.join(", ")
        ));
    }
    text
}

/// The status in words.
fn describe(status: &LocalSearchStatusResult) -> String {
    let state = match status.state.as_str() {
        "not_installed" => "not installed",
        "stopped" => "installed; the next search starts it",
        "starting" => "starting",
        "running" => "running",
        "failed" => "failed, and not started again",
        other => other,
    };
    let mut text = format!("Local search: {state}\n");
    if let Some(commit) = &status.commit {
        text.push_str(&format!("SearXNG {commit}\n"));
    }
    if let Some(previous) = &status.previous {
        text.push_str(&format!(
            "Kept to go back to: {previous} (`imperium search local use <commit>`)\n"
        ));
    }
    if !status.selected {
        text.push_str("web.search and web.search_fallback do not name local, so it is not used.\n");
    }
    if let Some(problem) = &status.problem {
        text.push_str(&format!("{problem}\n"));
    }
    if status.state == "failed" {
        text.push_str("Try it again with `imperium search local use <commit>`.\n");
    }
    text.push_str("Engines:\n");
    for engine in &status.engines {
        let paused = engine
            .suspended
            .as_ref()
            .map(|reason| {
                let until = engine
                    .suspended_until_ms
                    .and_then(|ms| i64::try_from(ms).ok())
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map_or_else(String::new, |at| {
                        format!(" until {}", at.format("%Y-%m-%d %H:%M UTC"))
                    });
                format!(", paused{until} ({})", reason.replace('_', " "))
            })
            .unwrap_or_default();
        let on = if engine.enabled { "on" } else { "off" };
        text.push_str(&format!("  {}: {on}{paused}\n", engine.name));
    }
    if let Some(job) = status.job.as_ref().filter(|job| job.state != "done") {
        text.push_str(&format!(
            "Latest {}: {}, {}",
            job.action, job.state, job.step
        ));
        if let Some(message) = &job.message {
            text.push_str(&format!(": {message}"));
        }
        text.push('\n');
    }
    // No offer to someone who chose another provider or none.
    if let Some(offer) = status.offer.as_ref().filter(|_| status.selected) {
        let verb = if status.update_available {
            "update"
        } else {
            "install"
        };
        text.push_str(&format!("\n{DISCLOSURE}\n\n"));
        text.push_str(&list_downloads(offer, &status.licence, &status.source));
        text.push_str(&format!(
            "Nothing is downloaded until you approve it with `imperium search local {verb}`.\n"
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use imperium_protocol::methods::{LocalSearchDownload, LocalSearchEngine};

    use super::*;

    fn fresh() -> LocalSearchStatusResult {
        LocalSearchStatusResult {
            state: "not_installed".into(),
            selected: true,
            commit: None,
            previous: None,
            pinned: "c0ffee".into(),
            update_available: false,
            offer: Some(LocalSearchOffer {
                commit: "c0ffee".into(),
                downloads: vec![LocalSearchDownload {
                    what: "SearXNG source".into(),
                    from: "api.github.com".into(),
                    approx_mib: 10,
                    sha256: Some("abcd".into()),
                }],
                disk_mib: 300,
                destination: "/data/runtimes/searxng".into(),
                ignored_environment: vec!["UV_INDEX".into()],
            }),
            job: None,
            engines: vec![LocalSearchEngine {
                name: "google".into(),
                enabled: true,
                suspended: None,
                suspended_until_ms: None,
            }],
            problem: None,
            licence: "AGPL-3.0".into(),
            source: "https://github.com/searxng/searxng".into(),
        }
    }

    #[test]
    fn the_offer_names_every_download_the_licence_and_how_to_approve_it() {
        let text = describe(&fresh());
        for part in [
            "not installed",
            "SearXNG c0ffee (licence AGPL-3.0, source https://github.com/searxng/searxng)",
            "SearXNG source from api.github.com, about 10 MiB",
            "SHA-256 abcd",
            "/data/runtimes/searxng",
            "UV_INDEX",
            "from your internet address",
            "`imperium search local install`",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }

    #[test]
    fn someone_who_chose_another_provider_gets_no_offer() {
        let text = describe(&LocalSearchStatusResult {
            selected: false,
            ..fresh()
        });
        assert!(text.contains("it is not used"), "{text}");
        assert!(!text.contains("This downloads"), "{text}");
    }

    #[test]
    fn a_paused_engine_says_why_and_until_when() {
        let mut status = fresh();
        status.engines[0].suspended = Some("too_many_requests".into());
        status.engines[0].suspended_until_ms = Some(0);
        let text = describe(&status);
        assert!(
            text.contains("google: on, paused until 1970-01-01 00:00 UTC (too many requests)"),
            "{text}"
        );
    }
}
