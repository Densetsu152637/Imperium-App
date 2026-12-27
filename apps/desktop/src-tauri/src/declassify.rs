//! Lifting a conversation's secret labels (`session.declassify`, spec 03 "When a conversation
//! becomes labelled"). The webview only names the session: the native dialog, the single-use
//! challenge and the call are made here, on one connection, so no page, mod or agent can answer.

use std::time::Duration;

use imperium_protocol::session::{
    SessionDeclassify, SessionDeclassifyChallenge, SessionDeclassifyChallengeParams,
    SessionDeclassifyParams,
};
use serde::Serialize;
use tauri::{AppHandle, Runtime, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::plugin_approval::{Guard, ask, connect, own_window, show};
use crate::runtime_call::attached_daemon_is_local;

const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// What the webview is told.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Outcome {
    /// The labels are lifted.
    pub declassified: bool,
    /// The user closed the dialog without confirming: nothing was sent.
    pub cancelled: bool,
    /// Why they were not lifted.
    pub reason: Option<String>,
}

impl Outcome {
    fn refused(reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::default()
        }
    }
}

/// What the dialog says. It names no secret: the app has none.
fn confirmation(session: &str) -> String {
    format!(
        "Declassify the conversation of session {}?\n\nIt has read secret data. After this, \
         hosted models can be given the whole conversation, the secrets in it included. This \
         cannot be undone.",
        show(session)
    )
}

/// Shows the dialog and waits: `true` only for *Declassify*.
async fn confirm<R: Runtime>(app: &AppHandle<R>, window: &WebviewWindow<R>, text: String) -> bool {
    let (answer, answered) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(text)
        .title("Declassify conversation")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Declassify".into(),
            "Cancel".into(),
        ))
        .parent(window)
        .show(move |confirmed| {
            let _ = answer.send(confirmed);
        });
    answered.await.unwrap_or(false)
}

async fn flow<R: Runtime>(
    app: &AppHandle<R>,
    window: &WebviewWindow<R>,
    session: &str,
) -> Result<Outcome, String> {
    if !confirm(app, window, confirmation(session)).await {
        return Ok(Outcome {
            cancelled: true,
            ..Outcome::default()
        });
    }
    let mut client = connect(app.package_info().version.to_string()).await?;
    let challenge = ask::<SessionDeclassifyChallenge>(
        &mut client,
        SessionDeclassifyChallengeParams {
            session_id: session.to_string(),
        },
        CALL_TIMEOUT,
    )
    .await?;
    let answer = ask::<SessionDeclassify>(
        &mut client,
        SessionDeclassifyParams {
            session_id: session.to_string(),
            challenge: challenge.challenge,
        },
        CALL_TIMEOUT,
    )
    .await;
    Ok(match answer {
        Ok(_) => Outcome {
            declassified: true,
            ..Outcome::default()
        },
        Err(reason) => Outcome::refused(reason),
    })
}

/// Lifts a session's secret labels after the user confirms it in a native dialog.
#[tauri::command]
pub async fn declassify_conversation<R: Runtime>(
    window: WebviewWindow<R>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    session: String,
    daemon: String,
) -> Result<Outcome, String> {
    if !own_window(window.label()) {
        return Err("a conversation is declassified only from the app's own windows".into());
    }
    if let Some(variable) = guard.refused() {
        return Ok(Outcome::refused(format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it. Nothing was sent."
        )));
    }
    if session.is_empty() || session.chars().count() > 256 || session.chars().any(char::is_control)
    {
        return Err("the session id must be 1 to 256 characters of plain text".into());
    }
    if let Err(reason) = attached_daemon_is_local(&window, &daemon) {
        return Ok(Outcome::refused(reason));
    }
    flow(&app, &window, &session).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_escapes_the_session_id_and_says_what_follows() {
        let text = confirmation("a\u{202e}b");
        assert!(!text.contains('\u{202e}'));
        assert!(text.contains("hosted models can be given the whole conversation"));
    }
}
