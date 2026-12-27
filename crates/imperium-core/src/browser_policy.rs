//! Which cookies a session's browser tools may use: `browser.cookies`, sessions nobody attends,
//! turns nobody typed, and the user's per-session opt-out and clearing.

use std::sync::{Arc, Weak};

use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::Accepted;
use imperium_protocol::methods::BrowserSessionParams;
use imperium_web::browser::{BrowserPolicy, ProfileMode};

use crate::DaemonState;

/// The key a session's record holds its opt-out under.
pub(crate) const RECORD_KEY: &str = "browser_off";

/// The mode `browser.cookies` asks for. Only the user's own config file counts: a project file
/// or an environment variable cannot change it.
pub(crate) fn configured_mode<'a>(
    user_tables: impl Iterator<Item = &'a toml::Table>,
) -> ProfileMode {
    let value = user_tables
        .filter_map(|table| table.get("browser")?.get("cookies")?.as_str())
        .last();
    match value {
        None | Some("shared") => ProfileMode::Shared,
        Some("per_session") => ProfileMode::PerSession,
        // `off`, and anything unreadable.
        Some(_) => ProfileMode::Off,
    }
}

/// A session's answer to the browser service.
pub(crate) struct SessionCookiePolicy {
    pub state: Weak<DaemonState>,
    pub session_id: String,
    /// A background or pre-approved session: always `off`.
    pub unattended: bool,
}

impl std::fmt::Debug for SessionCookiePolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionCookiePolicy")
            .field("unattended", &self.unattended)
            .finish_non_exhaustive()
    }
}

impl BrowserPolicy for SessionCookiePolicy {
    fn mode(&self) -> ProfileMode {
        let Some(state) = self.state.upgrade() else {
            return ProfileMode::Off;
        };
        if self.unattended {
            return ProfileMode::Off;
        }
        match state.config_layers() {
            Some(layers) => configured_mode(
                layers
                    .iter()
                    .filter(|layer| matches!(layer.source(), imperium_config::Source::User(_)))
                    .map(|layer| layer.table()),
            ),
            None => ProfileMode::Shared,
        }
    }

    fn unattended_turn(&self) -> bool {
        // A session that cannot be found is treated as unattended.
        let Some(session) = self
            .state
            .upgrade()
            .and_then(|state| state.session(&self.session_id))
        else {
            return true;
        };
        session.workspace().permissions().is_capped()
            || session
                .turn_message()
                .is_some_and(|id| imperium_engine::is_daemon_turn(&id))
    }
}

/// `browser.cookies_opt_out`. The caller has passed the user's gate.
pub(crate) async fn opt_out(
    state: Arc<DaemonState>,
    params: BrowserSessionParams,
) -> Result<Accepted, ErrorObject> {
    let id = params
        .session_id
        .ok_or_else(|| ErrorObject::new(codes::INVALID_PARAMS, "name the session to opt out"))?;
    if state.session(&id).is_none() {
        return Err(ErrorObject::new(
            codes::SESSION_NOT_FOUND,
            format!("no session {id}"),
        ));
    }
    // Recorded first, so a restart in between keeps the opt-out.
    state.record_browser_opt_out(&id)?;
    if let Some(browser) = state.browser_of(&id) {
        browser.opt_out().await;
    }
    Ok(Accepted {})
}

/// `browser.clear_data`. The caller has passed the user's gate.
pub(crate) async fn clear_data(
    state: Arc<DaemonState>,
    params: BrowserSessionParams,
) -> Result<Accepted, ErrorObject> {
    let cleared = match params.session_id {
        Some(id) => match state.browser_of(&id) {
            Some(browser) => browser.clear_own_data().await,
            None => Err("that session has no browser".into()),
        },
        None => state.clear_shared_browser_data().await,
    };
    cleared.map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
    Ok(Accepted {})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> toml::Table {
        text.parse().unwrap()
    }

    #[test]
    fn a_fresh_configuration_is_shared_and_an_unknown_value_is_off() {
        assert_eq!(configured_mode(std::iter::empty()), ProfileMode::Shared);
        let off = table("[browser]\ncookies = \"off\"");
        assert_eq!(configured_mode([&off].into_iter()), ProfileMode::Off);
        let per = table("[browser]\ncookies = \"per_session\"");
        assert_eq!(
            configured_mode([&off, &per].into_iter()),
            ProfileMode::PerSession
        );
        let odd = table("[browser]\ncookies = \"everything\"");
        assert_eq!(configured_mode([&odd].into_iter()), ProfileMode::Off);
    }

    #[test]
    fn a_background_session_is_off_and_a_lost_one_is_unattended() {
        let policy = SessionCookiePolicy {
            state: Weak::new(),
            session_id: "s".into(),
            unattended: true,
        };
        assert_eq!(policy.mode(), ProfileMode::Off);
        assert!(policy.unattended_turn());
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[tokio::test]
    async fn a_scheduled_delivery_is_marked_as_a_turn_nobody_typed() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        // A session needs a model; nothing listens here, and the session is held below.
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[models]\ndefault = \"a:m\"\n[endpoints.a]\nbase_url = \"http://127.0.0.1:9/v1\"\n",
        )
        .unwrap();
        let settings = imperium_config::load(&paths, None, Vec::new())
            .unwrap()
            .settings()
            .unwrap();
        let state = DaemonState::new(paths, settings, None);
        let (session, _events) = state
            .create_session(&project.path().display().to_string(), None)
            .unwrap();
        // Held, so that the message is still waiting when it is looked at.
        session.stop();
        state.send_unattended(&session, "go".into(), "schedule:x");
        // The session takes the message off its way in on its own task.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while session.queue(None).unwrap().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the message waits");
        let queued = session.queue(None).unwrap();
        assert_eq!(queued.len(), 1);
        assert!(imperium_engine::is_daemon_turn(&queued[0].id));
    }
}
