//! `imperium runtime whisper`: the managed `whisper-server`, through the daemon.

use imperium_protocol::methods::{
    RuntimeWhisperInstall, RuntimeWhisperInstallParams, RuntimeWhisperParams, RuntimeWhisperResult,
    RuntimeWhisperStatus, RuntimeWhisperUpdate,
};

use crate::rpc::{block_on, connect};

pub(crate) fn status() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let found = client
            .call::<RuntimeWhisperStatus>(RuntimeWhisperParams {})
            .await?;
        print(&found);
        Ok(())
    })
}

fn print(found: &RuntimeWhisperResult) {
    println!(
        "installed: {}",
        found.installed.as_deref().unwrap_or("none")
    );
    println!(
        "binary: {}",
        found.binary.as_deref().unwrap_or("none found")
    );
    if let Some(why) = &found.unsupported {
        println!("{why}");
    }
}

/// `install` (or `update`): says what would be fetched, asks, then fetches. A failed checksum is
/// an error, so the command exits non-zero with the old install in place.
pub(crate) fn install(update: bool, yes: bool) -> anyhow::Result<()> {
    crate::local::refuse_for_agents("installing whisper")?;
    block_on(async {
        let (mut client, _) = connect().await?;
        let ask = RuntimeWhisperInstallParams::default();
        let offer = if update {
            client.call::<RuntimeWhisperUpdate>(ask).await?
        } else {
            client.call::<RuntimeWhisperInstall>(ask).await?
        };
        let version = offer.available.clone().unwrap_or_default();
        if offer.installed.as_deref() == Some(version.as_str()) {
            println!("whisper-server {version} is already installed.");
            return Ok(());
        }
        let question = format!(
            "Download whisper-server {version} ({} MB) from {}?",
            offer.bytes.unwrap_or(0) >> 20,
            offer.source.as_deref().unwrap_or("?")
        );
        if !crate::vllm::confirm(&question, yes)? {
            println!("Nothing was downloaded.");
            return Ok(());
        }
        let approved = RuntimeWhisperInstallParams {
            approved: true,
            model: None,
        };
        let done = if update {
            client.call::<RuntimeWhisperUpdate>(approved).await?
        } else {
            client.call::<RuntimeWhisperInstall>(approved).await?
        };
        print(&done);
        Ok(())
    })
}
