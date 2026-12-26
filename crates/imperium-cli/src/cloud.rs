//! `imperium cloud`: sign this computer in to Imperium Cloud and out again, and show the
//! account's status and usage.
//!
//! The daemon answers sign-in and sign-out only to a process of the user's own on its local
//! socket (this command, run from the user's terminal) or the desktop app; an agent's shell gets
//! `-32005`, and the safety floor asks before it gets that far. The key never passes through
//! here: the daemon keeps it and stores it in the keychain once the account is confirmed.

use std::io::{IsTerminal, Write};
use std::time::Duration;

use anyhow::bail;
use imperium_protocol::methods::{
    CloudSignInFlow, CloudSignInPoll, CloudSignInPollParams, CloudSignInStart,
    CloudSignInStartParams, CloudSignInState, CloudSignOut, CloudSignOutParams, CloudStatus,
    CloudStatusParams, CloudUsage, CloudUsageParams,
};

use crate::rpc::{block_on, connect};

/// How often the sign-in is polled.
const POLL: Duration = Duration::from_secs(1);

/// `imperium cloud login [--device]`.
pub fn login(device: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let flow = if device {
            CloudSignInFlow::Device
        } else {
            CloudSignInFlow::Loopback
        };
        let started = client
            .call::<CloudSignInStart>(CloudSignInStartParams {
                flow,
                accepted_disclosure: false,
            })
            .await?;
        match flow {
            CloudSignInFlow::Loopback => {
                let url = started.authorization_url.unwrap_or_default();
                if started.browser_opened {
                    println!(
                        "Your browser opened Imperium Cloud's sign-in page. If it did not, open:\n\n    {url}\n"
                    );
                } else {
                    println!(
                        "Open this page in your browser to sign in or create an account:\n\n    {url}\n"
                    );
                }
            }
            CloudSignInFlow::Device => {
                println!(
                    "On any device, open {} and enter this code:\n\n    {}\n",
                    started.verification_uri.unwrap_or_default(),
                    started.user_code.unwrap_or_default()
                );
            }
        }
        println!("Waiting for the sign-in to finish (Ctrl+C cancels it)...");
        let id = started.sign_in_id;
        loop {
            let polled = client
                .call::<CloudSignInPoll>(CloudSignInPollParams {
                    sign_in_id: id.clone(),
                    confirm: None,
                })
                .await?;
            match polled.state {
                CloudSignInState::Pending => tokio::time::sleep(POLL).await,
                CloudSignInState::AwaitingConfirmation => {
                    let Some(account) = polled.account else {
                        tokio::time::sleep(POLL).await;
                        continue;
                    };
                    let confirm = ask(&format!(
                        "Signed in as {} with {}. Use this account on this computer?",
                        account.email,
                        provider(&account.provider)
                    ))?;
                    let answered = client
                        .call::<CloudSignInPoll>(CloudSignInPollParams {
                            sign_in_id: id.clone(),
                            confirm: Some(confirm),
                        })
                        .await?;
                    return report(answered.state, answered.message);
                }
                state => return report(state, polled.message),
            }
        }
    })
}

/// Asks a yes-or-no question at the terminal; anything but yes is no, and with no terminal the
/// answer is no (a confirmation is the user's, never a script's).
fn ask(question: &str) -> anyhow::Result<bool> {
    if !std::io::stdin().is_terminal() {
        println!("{question}\nNo terminal to confirm at, so the sign-in is declined.");
        return Ok(false);
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn report(state: CloudSignInState, message: Option<String>) -> anyhow::Result<()> {
    let message = message.unwrap_or_default();
    match state {
        CloudSignInState::SignedIn => {
            println!("{message}");
            println!("Models from Imperium Cloud are named imperium:<provider>/<model>.");
            Ok(())
        }
        CloudSignInState::Declined => {
            println!("{message}");
            Ok(())
        }
        CloudSignInState::Failed => bail!("{message}"),
        CloudSignInState::Pending | CloudSignInState::AwaitingConfirmation => {
            bail!("the sign-in did not finish")
        }
    }
}

fn provider(name: &str) -> &str {
    match name {
        "google" => "Google",
        "github" => "GitHub",
        "microsoft" => "Microsoft",
        _ => "another provider",
    }
}

/// `imperium cloud logout`.
pub fn logout() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client.call::<CloudSignOut>(CloudSignOutParams {}).await?;
        if !result.was_signed_in {
            println!("This computer was not signed in to Imperium Cloud.");
        } else if result.revoked {
            println!("Signed out: the key was revoked and removed from this computer.");
        } else {
            println!(
                "Signed out on this computer, but Imperium Cloud could not be reached: the key \
                 stays valid until the queued revocation goes through, or until you revoke it in \
                 the web portal."
            );
        }
        Ok(())
    })
}

/// `imperium cloud status`.
pub fn status() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let status = client.call::<CloudStatus>(CloudStatusParams {}).await?;
        if status.signed_in {
            match &status.account {
                Some(account) => println!(
                    "Signed in to Imperium Cloud as {} with {}.",
                    account.email,
                    provider(&account.provider)
                ),
                None => println!("Signed in to Imperium Cloud."),
            }
            if let Some(hint) = &status.key_hint {
                println!("Key: {hint}");
            }
        } else {
            println!("Not signed in to Imperium Cloud. Run `imperium cloud login` to sign in.");
        }
        if status.revocation_pending {
            println!(
                "A signed-out key is still waiting to be revoked: it stays valid until then, or \
                 until you revoke it in the web portal."
            );
        }
        for notice in &status.notices {
            println!("Notice ({}): {}", notice.created_at, notice.message);
        }
        Ok(())
    })
}

/// `imperium cloud usage`.
pub fn usage(from: Option<String>, to: Option<String>, by: Option<String>) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let report = client
            .call::<CloudUsage>(CloudUsageParams {
                from,
                to,
                group_by: by,
            })
            .await?;
        if report.rows.is_empty() {
            println!("No usage in that period.");
        }
        for row in &report.rows {
            println!(
                "{}  {} requests  {} in / {} out tokens{}",
                row.group,
                row.requests,
                row.prompt_tokens,
                row.completion_tokens,
                if row.estimated { "  (estimated)" } else { "" }
            );
        }
        println!("Total charged: {}", report.total_charged_display);
        Ok(())
    })
}
