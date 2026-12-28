//! `imperium session continue-on` and `bring-back`. The daemon does the hand-over; these show
//! what it says and ask before anything leaves or is erased.

use std::io::{IsTerminal as _, Write as _};

use imperium_protocol::methods::{
    HandoverBringBack, HandoverClose, HandoverDecide, HandoverDecideParams, HandoverParams,
    HandoverPeerParams, HandoverPreviewCall, HandoverStart,
};

use crate::rpc::{block_on, connect};

/// Shows the preview; hands the session over only with `--yes`.
pub(crate) fn continue_on(params: HandoverParams, yes: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let preview = client.call::<HandoverPreviewCall>(params.clone()).await?;
        for line in &preview.lines {
            println!("{line}");
        }
        for line in &preview.left_out {
            println!("left out: {line}");
        }
        if !yes {
            println!("nothing was sent; repeat with --yes to hand it over");
            return Ok(());
        }
        let done = client
            .call::<HandoverStart>(HandoverParams {
                token: Some(preview.token),
                ..params
            })
            .await?;
        println!(
            "the session now runs on {}",
            done.computer.as_deref().unwrap_or("the other computer")
        );
        Ok(())
    })
}

/// Brings the session home, then asks whether to erase the other copy. Without a terminal it
/// is kept.
pub(crate) fn bring_back(session_id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let params = HandoverPeerParams {
            session_id,
            epoch: 0,
        };
        let back = client.call::<HandoverBringBack>(params.clone()).await?;
        println!("the session is on this computer again");
        if let Some(files) = &back.question {
            println!("{files}");
        }
        for line in &back.unreturned {
            println!("stays there: {line}");
        }
        if !std::io::stdin().is_terminal() {
            println!("its copy there was kept");
            return Ok(());
        }
        print!("Erase its copy there, with what is listed above? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if answer.trim().eq_ignore_ascii_case("y") {
            client.call::<HandoverClose>(params).await?;
            println!("erased");
        } else {
            println!("its copy there was kept");
        }
        Ok(())
    })
}

/// Gives up the copy on a computer that cannot be reached any more.
pub(crate) fn forget_copy(session_id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<HandoverDecide>(HandoverDecideParams {
                session_id,
                choice: "forget".into(),
            })
            .await?;
        println!("forgotten; whatever is on the other computer stays there");
        Ok(())
    })
}

/// Previews the returned files against the folder; writes only when asked to.
pub(crate) fn returned_files(
    session_id: String,
    apply: bool,
    accept_held: bool,
) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let choice = match (apply, accept_held) {
            (true, _) => "apply",
            (_, true) => "apply_held",
            _ => "files",
        };
        let answer = client
            .call::<HandoverDecide>(HandoverDecideParams {
                session_id,
                choice: choice.into(),
            })
            .await?;
        if let Some(summary) = &answer.question {
            println!("{summary}");
        }
        for line in &answer.unreturned {
            println!("{line}");
        }
        Ok(())
    })
}
