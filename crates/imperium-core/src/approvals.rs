//! Approval requests from unattended work (an auto-fix push, for example). They wait here
//! until a client answers with `approvals.respond`; every client is told when one arrives, and
//! when one is taken back unanswered. The requests end with the daemon, but their ids go on after
//! a restart (`Ids`), so an answer never reaches another request than the one it was given for.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use chrono::Local;
use imperium_protocol::methods::{
    APPROVAL_REQUESTED, APPROVAL_WITHDRAWN, ApprovalInfo, ApprovalWithdrawnParams,
};
use tokio::sync::oneshot;

use crate::DaemonState;
use crate::pets::PetWait;

/// The answer to a request whose text may be edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub approve: bool,
    /// The text the user sent instead of the proposed one.
    pub text: Option<String>,
}

#[derive(Debug)]
enum Reply {
    Plain(oneshot::Sender<bool>),
    Text(oneshot::Sender<Answer>),
}

#[derive(Debug)]
struct Pending {
    info: ApprovalInfo,
    reply: Reply,
    /// Keeps the pet waiting; dropped with the request, however it ends.
    _pet: Option<PetWait>,
}

/// Why an answer was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RespondError {
    /// Text was sent for a request whose text cannot be edited.
    NoText,
    /// The request was asked before the daemon last started, and ended with that run.
    EarlierRun,
}

/// The id before the first one of a data folder that has no saved id. Versions that saved none
/// counted from 1 in every run: an answer to one of their requests is below every new id.
const BEFORE_FIRST_ID: u64 = 10_000;

/// The highest saved id that is taken as one; more is a damaged file. Clients written in
/// JavaScript read ids exactly up to 2^53.
const MAX_SAVED_ID: u64 = 1 << 52;

/// Gives each request an id that no request of this data folder had before, also across restarts.
/// The last id is saved before it is used. Ids count up by one, so they stay short enough to type;
/// only when the last id cannot be read or saved do they go on from the time in seconds, which is
/// above every id given before (requests come far less than once a second).
#[derive(Debug)]
struct Ids {
    path: PathBuf,
    last: Mutex<u64>,
    /// The last id an earlier run may have given.
    before: u64,
}

impl Ids {
    fn load(path: PathBuf) -> Self {
        let before = match std::fs::read_to_string(&path) {
            Ok(text) => text
                .trim()
                .parse()
                .ok()
                .filter(|id| *id <= MAX_SAVED_ID)
                .unwrap_or_else(|| {
                    tracing::warn!(path = %path.display(), "the last approval id is not a number; ids go on from the time");
                    imperium_api::time::unix_secs()
                }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BEFORE_FIRST_ID,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not read the last approval id; ids go on from the time");
                imperium_api::time::unix_secs()
            }
        };
        Self {
            path,
            last: Mutex::new(before),
            before,
        }
    }

    fn next(&self) -> u64 {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        *last += 1;
        if let Err(error) = save_id(&self.path, *last) {
            tracing::warn!(path = %self.path.display(), %error, "could not save the last approval id; ids go on from the time");
            *last = (*last).max(imperium_api::time::unix_secs());
        }
        *last
    }
}

/// Saves `id` so that a crash leaves the old number or the new one.
fn save_id(path: &Path, id: u64) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temporary = path.with_extension("tmp");
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(id.to_string().as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)?;
    // The new name must outlast a power cut too; a file system that cannot promise it is only noted.
    #[cfg(unix)]
    if let Some(folder) = path.parent()
        && let Err(error) = std::fs::File::open(folder).and_then(|folder| folder.sync_all())
    {
        tracing::debug!(%error, "the folder of the last approval id could not be flushed");
    }
    Ok(())
}

/// Whose call a request stands for: an agent of a session.
struct Asker {
    session_id: String,
    agent_id: String,
}

#[derive(Debug)]
pub struct Approvals {
    ids: Ids,
    pending: Mutex<BTreeMap<u64, Pending>>,
    turns: Mutex<Turns>,
    /// What the user said with a decline, until the waiting call takes it.
    comments: Mutex<HashMap<u64, String>>,
}

/// Which turns of agent sessions nobody is waiting for, by session and message id.
#[derive(Debug, Default)]
struct Turns {
    /// Turns answering a message the daemon sent.
    unattended: HashSet<(String, String)>,
    /// Turns the user steered, whatever started them.
    steered: HashSet<(String, String)>,
}

/// More noted turns than this and the oldest notes are dropped all at once: a turn that lost
/// its note is taken as attended, which only means its requests do not expire.
const MAX_TURN_NOTES: usize = 4096;

/// Who an agent's request is from and how long it waits.
#[derive(Debug, Default)]
pub(crate) struct AgentCard {
    pub(crate) environment_id: Option<String>,
    pub(crate) persistent_agent_id: Option<String>,
    pub(crate) agent_name: String,
    pub(crate) request_id: u64,
    /// `None` never expires.
    pub(crate) expires_in: Option<std::time::Duration>,
    pub(crate) questions: Vec<imperium_protocol::session::Question>,
}

impl Approvals {
    /// An empty queue whose ids go on after the last one saved in `data_dir`.
    pub fn load(data_dir: &Path) -> Self {
        Self {
            ids: Ids::load(data_dir.join("last-approval-id")),
            pending: Mutex::default(),
            turns: Mutex::default(),
            comments: Mutex::default(),
        }
    }

    fn queue(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
        (text, asker): (Option<String>, Option<Asker>),
        reply: Reply,
    ) -> u64 {
        self.queue_card(daemon, kind, summary, (text, asker), None, reply)
    }

    fn queue_card(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
        (text, asker): (Option<String>, Option<Asker>),
        card: Option<AgentCard>,
        reply: Reply,
    ) -> u64 {
        let id = self.ids.next();
        let (session_id, agent_id) = asker
            .map(|asker| (asker.session_id, asker.agent_id))
            .unzip();
        let card = card.unwrap_or_default();
        let agent = !card.agent_name.is_empty();
        let info = ApprovalInfo {
            id,
            kind: kind.to_string(),
            summary,
            requested_at: Local::now().to_rfc3339(),
            text,
            session_id,
            agent_id,
            request_id: agent.then_some(card.request_id),
            environment_id: card.environment_id,
            persistent_agent_id: card.persistent_agent_id,
            agent_name: agent.then_some(card.agent_name),
            expires_at: card.expires_in.and_then(|wait| {
                chrono::Duration::from_std(wait)
                    .ok()
                    .map(|wait| (Local::now() + wait).to_rfc3339())
            }),
            questions: card.questions,
            computer_only: false,
        };
        // The pet is told the request's id, or the session it stands for, and nothing it says.
        let pet = daemon
            .pets()
            .map(|pets| pets.wait_for_approval(id, info.session_id.as_deref()));
        self.lock().insert(
            id,
            Pending {
                info: info.clone(),
                reply,
                _pet: pet,
            },
        );
        daemon.announce(APPROVAL_REQUESTED, info);
        id
    }

    /// Queues a request and announces it; the receiver yields the answer (`false` if the
    /// daemon drops the request).
    pub fn request(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
    ) -> oneshot::Receiver<bool> {
        let (answer, receiver) = oneshot::channel();
        self.queue(daemon, kind, summary, (None, None), Reply::Plain(answer));
        receiver
    }

    /// Like [`Self::request`], also returning the request's id (the one `approvals.list` shows),
    /// for a caller that tells someone else which request to answer.
    pub fn request_with_id(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
    ) -> (u64, oneshot::Receiver<bool>) {
        let (answer, receiver) = oneshot::channel();
        let id = self.queue(daemon, kind, summary, (None, None), Reply::Plain(answer));
        (id, receiver)
    }

    /// Like [`Self::request`], for a request a session's call waits on: the card is tied to
    /// the session by its id, so [`Self::deny_session`] finds it whatever the summary says, and
    /// names the agent of it that asks (`ROOT_AGENT` for the main one).
    /// Also returns the card's id, for [`Self::withdraw`].
    pub fn request_for_session(
        &self,
        daemon: &DaemonState,
        kind: &str,
        session_id: &str,
        agent_id: &str,
        summary: String,
    ) -> (u64, oneshot::Receiver<bool>) {
        let (answer, receiver) = oneshot::channel();
        let id = self.queue(
            daemon,
            kind,
            summary,
            (
                None,
                Some(Asker {
                    session_id: session_id.to_string(),
                    agent_id: agent_id.to_string(),
                }),
            ),
            Reply::Plain(answer),
        );
        (id, receiver)
    }

    /// Like [`Self::request_for_session`], for a persistent or project agent's session: the
    /// card names the agent and says when it expires.
    pub(crate) fn request_for_agent(
        &self,
        daemon: &DaemonState,
        kind: &str,
        session_id: &str,
        agent_id: &str,
        summary: String,
        card: AgentCard,
    ) -> (u64, oneshot::Receiver<bool>) {
        let (answer, receiver) = oneshot::channel();
        let asker = Asker {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
        };
        let id = self.queue_card(
            daemon,
            kind,
            summary,
            (None, Some(asker)),
            Some(card),
            Reply::Plain(answer),
        );
        (id, receiver)
    }

    /// Takes the card `id` back if it still has a time to expire at (the user steering its turn
    /// takes that away). Nothing is approved.
    pub(crate) fn expire(&self, daemon: &DaemonState, id: u64) -> bool {
        if !self
            .lock()
            .get(&id)
            .is_some_and(|pending| pending.info.expires_at.is_some())
        {
            return false;
        }
        self.withdraw(daemon, id, "not answered")
    }

    /// Whether a card waits that will expire: the daemon stays up for it.
    pub(crate) fn expiring(&self) -> Vec<u64> {
        self.lock()
            .iter()
            .filter(|(_, pending)| pending.info.expires_at.is_some())
            .map(|(id, _)| *id)
            .collect()
    }

    fn turns(&self) -> std::sync::MutexGuard<'_, Turns> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that the daemon, not the user, sent this message: the turn on it is unattended.
    /// Call before the message is sent.
    pub(crate) fn mark_unattended(&self, session_id: &str, message_id: &str) {
        let mut turns = self.turns();
        if turns.unattended.len() >= MAX_TURN_NOTES {
            turns.unattended.clear();
        }
        turns
            .unattended
            .insert((session_id.to_string(), message_id.to_string()));
    }

    /// The user steered the session's running turn: it is attended from now on, and what it
    /// already asked no longer expires.
    pub(crate) fn user_steered(&self, session_id: &str, turn: Option<String>) {
        if let Some(turn) = turn {
            let mut turns = self.turns();
            if turns.steered.len() >= MAX_TURN_NOTES {
                turns.steered.clear();
            }
            turns.steered.insert((session_id.to_string(), turn));
        }
        for pending in self.lock().values_mut() {
            if pending.info.session_id.as_deref() == Some(session_id) {
                pending.info.expires_at = None;
            }
        }
    }

    /// Whether nobody waits for this turn: the daemon's message started it (`review`: an
    /// initiative turn), and the user has not steered it.
    pub(crate) fn is_unattended(
        &self,
        session_id: &str,
        turn: Option<String>,
        review: bool,
    ) -> bool {
        let Some(turn) = turn else {
            return review;
        };
        let key = (session_id.to_string(), turn);
        let turns = self.turns();
        // The id of a daemon's message says so by itself: the notes above are lost with a
        // restart, the id is not.
        !turns.steered.contains(&key)
            && (review
                || turns.unattended.contains(&key)
                || imperium_engine::is_daemon_turn(&key.1))
    }

    /// Keeps what the user said with a decline for the call that waits for the card `id`.
    pub(crate) fn set_comment(&self, id: u64, comment: String) {
        if self.lock().contains_key(&id) {
            self.comments
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id, comment);
        }
    }

    pub(crate) fn take_comment(&self, id: u64) -> Option<String> {
        self.comments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id)
    }

    /// Takes the request `id` back unanswered and tells every client why. Returns `false`, and
    /// says nothing, when it was already answered. Nothing is ever approved this way.
    pub fn withdraw(&self, daemon: &DaemonState, id: u64, reason: &str) -> bool {
        if self.lock().remove(&id).is_none() {
            return false;
        }
        daemon.announce(
            APPROVAL_WITHDRAWN,
            ApprovalWithdrawnParams {
                id,
                reason: reason.to_string(),
            },
        );
        true
    }

    /// Queues a request for `text`, which the user may replace before approving it.
    pub fn request_text(
        &self,
        daemon: &DaemonState,
        kind: &str,
        summary: String,
        text: String,
    ) -> oneshot::Receiver<Answer> {
        let (answer, receiver) = oneshot::channel();
        self.queue(
            daemon,
            kind,
            summary,
            (Some(text), None),
            Reply::Text(answer),
        );
        receiver
    }

    pub fn list(&self) -> Vec<ApprovalInfo> {
        self.lock()
            .values()
            .map(|pending| pending.info.clone())
            .collect()
    }

    /// Answers a request; false when there is no such pending request.
    pub fn respond(&self, id: u64, approve: bool) -> bool {
        self.respond_with(id, approve, None).unwrap_or(false)
    }

    /// Answers a request, with the user's own text for one whose text may be edited. Text for
    /// any other request is refused, and that request stays pending. So is an answer to a request
    /// from before the daemon last started.
    pub fn respond_with(
        &self,
        id: u64,
        approve: bool,
        text: Option<String>,
    ) -> Result<bool, RespondError> {
        if id <= self.ids.before {
            return Err(RespondError::EarlierRun);
        }
        let mut pending = self.lock();
        if text.is_some()
            && pending
                .get(&id)
                .is_some_and(|p| matches!(p.reply, Reply::Plain(_)))
        {
            return Err(RespondError::NoText);
        }
        let Some(Pending { reply, .. }) = pending.remove(&id) else {
            return Ok(false);
        };
        match reply {
            Reply::Plain(answer) => {
                let _ = answer.send(approve);
            }
            Reply::Text(answer) => {
                let _ = answer.send(Answer {
                    approve,
                    text: text.filter(|_| approve),
                });
            }
        }
        Ok(true)
    }

    /// Declines every request of `kind` that stands for a call of `session_id`. The session is
    /// matched by the id stored with the request, never looked for in a summary (which quotes
    /// text the model wrote).
    pub fn deny_session(&self, session_id: &str, kind: &str) {
        let ids: Vec<u64> = self
            .lock()
            .iter()
            .filter(|(_, p)| {
                p.info.kind == kind && p.info.session_id.as_deref() == Some(session_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.respond(id, false);
        }
    }

    /// Takes every request of `kind` that stands for `session_id` back unanswered and tells
    /// every client why. Nothing is ever approved this way.
    pub fn withdraw_session(&self, daemon: &DaemonState, session_id: &str, kind: &str) {
        let ids: Vec<u64> = self
            .lock()
            .iter()
            .filter(|(_, p)| {
                p.info.kind == kind && p.info.session_id.as_deref() == Some(session_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if self.respond(id, false) {
                daemon.announce(
                    APPROVAL_WITHDRAWN,
                    ApprovalWithdrawnParams {
                        id,
                        reason: "the session was archived".to_string(),
                    },
                );
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use imperium_protocol::session::ROOT_AGENT;

    use super::*;

    fn daemon() -> (tempfile::TempDir, std::sync::Arc<DaemonState>) {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        (home, state)
    }

    #[test]
    fn a_session_card_is_matched_by_its_id_not_by_its_summary() {
        let (home, state) = daemon();
        let approvals = Approvals::load(home.path());
        let (_, mut a) =
            approvals.request_for_session(&state, "tool", "A", ROOT_AGENT, "run_command".into());
        let (_, mut b) = approvals.request_for_session(
            &state,
            "tool",
            "B",
            ROOT_AGENT,
            "run_command in session B: echo in session A: x".into(),
        );
        approvals.deny_session("A", "tool");
        assert_eq!(a.try_recv(), Ok(false));
        assert!(b.try_recv().is_err(), "B's card was answered");
        assert_eq!(approvals.list().len(), 1);
    }

    #[test]
    fn a_request_names_its_session_and_agent_to_every_client_and_one_without_names_none() {
        let (home, state) = daemon();
        let approvals = Approvals::load(home.path());
        let mut notices = state.announcements();
        let _tool =
            approvals.request_for_session(&state, "tool", "A", "task-1", "run_command".into());
        let _push = approvals.request(&state, "push", "push it".into());
        let tool = notices.try_recv().unwrap().params;
        assert_eq!(tool["session_id"], "A");
        assert_eq!(tool["agent_id"], "task-1");
        let push = notices.try_recv().unwrap().params;
        assert_eq!(push.get("session_id"), None, "a request of no session");
        assert_eq!(push.get("agent_id"), None, "a request of no session");
        let listed: Vec<_> = approvals
            .list()
            .into_iter()
            .map(|a| (a.session_id, a.agent_id))
            .collect();
        assert_eq!(
            listed,
            [
                (Some("A".to_string()), Some("task-1".to_string())),
                (None, None)
            ]
        );
    }

    #[test]
    fn a_withdrawn_request_is_gone_and_every_client_is_told_why() {
        let (home, state) = daemon();
        let approvals = Approvals::load(home.path());
        let (id, mut answer) =
            approvals.request_for_session(&state, "tool", "A", ROOT_AGENT, "run_command".into());
        let mut notices = state.announcements();
        assert!(approvals.withdraw(&state, id, "waited too long"));
        assert!(approvals.list().is_empty());
        assert!(answer.try_recv() != Ok(true), "nothing is approved");
        let notice = notices.try_recv().unwrap();
        assert_eq!(notice.method, APPROVAL_WITHDRAWN);
        assert_eq!(
            notice.params,
            serde_json::json!({"id": id, "reason": "waited too long"})
        );
        // Gone already: nothing more is said, and an answer finds nothing.
        assert!(!approvals.withdraw(&state, id, "again"));
        assert!(notices.try_recv().is_err());
        assert_eq!(approvals.respond_with(id, true, None), Ok(false));
    }

    #[test]
    fn text_is_taken_only_for_a_request_that_has_text() {
        let (home, state) = daemon();
        let approvals = Approvals::load(home.path());
        let (plain, _answer) = approvals.request_with_id(&state, "push", "push it".into());
        assert_eq!(
            approvals.respond_with(plain, true, Some("x".into())),
            Err(RespondError::NoText)
        );
        assert_eq!(approvals.list().len(), 1);
        let mut reply = approvals.request_text(&state, "reply", "reply".into(), "draft".into());
        assert_eq!(approvals.list()[1].text.as_deref(), Some("draft"));
        assert_eq!(
            approvals.respond_with(plain + 1, true, Some("mine".into())),
            Ok(true)
        );
        assert_eq!(
            reply.try_recv(),
            Ok(Answer {
                approve: true,
                text: Some("mine".into())
            })
        );
    }

    #[test]
    fn a_damaged_or_unwritable_saved_id_never_gives_an_id_again() {
        let (home, state) = daemon();
        let now = imperium_api::time::unix_secs();
        let ask = |approvals: &Approvals| approvals.request_with_id(&state, "push", "p".into()).0;
        let saved = home.path().join("last-approval-id");
        for damaged in ["", "12x", "-1", "99999999999999999999", "9007199254740993"] {
            std::fs::write(&saved, damaged).unwrap();
            assert!(ask(&Approvals::load(home.path())) > now, "{damaged:?}");
        }

        // A folder in the place of the temporary file: nothing can be saved.
        std::fs::write(&saved, "10007").unwrap();
        std::fs::create_dir(home.path().join("last-approval-id.tmp")).unwrap();
        let approvals = Approvals::load(home.path());
        let first = ask(&approvals);
        assert!(first >= now, "{first}");
        assert!(ask(&approvals) > first);
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "10007");
    }

    #[test]
    fn archiving_takes_back_and_announces_each_request() {
        let (home, state) = daemon();
        let approvals = Approvals::load(home.path());
        // Queue two requests for session A and one for session B.
        let (id_a1, mut a1) =
            approvals.request_for_session(&state, "tool", "A", ROOT_AGENT, "run_command".into());
        let (id_a2, mut a2) =
            approvals.request_for_session(&state, "tool", "A", ROOT_AGENT, "run_command".into());
        let (id_b, mut b) =
            approvals.request_for_session(&state, "tool", "B", ROOT_AGENT, "run_command".into());
        let mut notices = state.announcements();
        // Withdraw session A.
        approvals.withdraw_session(&state, "A", "tool");
        // Both of session A's requests are gone.
        assert_eq!(a1.try_recv(), Ok(false), "nothing is approved");
        assert_eq!(a2.try_recv(), Ok(false), "nothing is approved");
        // And exactly two notices were sent.
        let notice1 = notices.try_recv().unwrap();
        assert_eq!(notice1.method, APPROVAL_WITHDRAWN);
        assert_eq!(
            notice1.params,
            serde_json::json!({"id": id_a1, "reason": "the session was archived"})
        );
        let notice2 = notices.try_recv().unwrap();
        assert_eq!(notice2.method, APPROVAL_WITHDRAWN);
        assert_eq!(
            notice2.params,
            serde_json::json!({"id": id_a2, "reason": "the session was archived"})
        );
        // Check that there is no third notice:
        assert!(notices.try_recv().is_err(), "only two notices");
        // Session B's request is still there.
        assert!(b.try_recv().is_err(), "b was answered");
        assert_eq!(approvals.list().len(), 1, "B's card is still present");
        assert_eq!(approvals.list()[0].id, id_b);
    }
}

#[cfg(test)]
mod agent_cards {
    use std::time::Duration;

    use imperium_protocol::session::ROOT_AGENT;

    use super::*;

    fn card(expires_in: Option<Duration>) -> AgentCard {
        AgentCard {
            agent_name: "keeper".into(),
            request_id: 7,
            expires_in,
            ..AgentCard::default()
        }
    }

    fn daemon() -> (tempfile::TempDir, std::sync::Arc<DaemonState>) {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        (home, state)
    }

    #[test]
    fn an_unattended_card_names_its_agent_expires_and_cannot_be_approved_afterwards() {
        let (home, state) = daemon();
        let approvals = Approvals::load(home.path());
        let (id, mut answer) = approvals.request_for_agent(
            &state,
            "tool",
            "A",
            ROOT_AGENT,
            "run_command".into(),
            card(Some(Duration::from_secs(60))),
        );
        let listed = &approvals.list()[0];
        assert_eq!(listed.agent_name.as_deref(), Some("keeper"));
        assert!(!listed.requested_at.is_empty());
        assert!(listed.expires_at.is_some());
        assert_eq!(approvals.expiring(), [id]);
        assert!(approvals.expire(&state, id));
        assert!(approvals.expiring().is_empty(), "no work is left");
        assert_eq!(approvals.respond_with(id, true, None), Ok(false));
        assert!(answer.try_recv() != Ok(true));
    }

    #[test]
    fn a_daemon_message_is_unattended_without_a_note() {
        let home = tempfile::tempdir().unwrap();
        let approvals = Approvals::load(home.path());
        let id = imperium_engine::daemon_turn_id("q7");
        assert!(approvals.is_unattended("A", Some(id.clone()), false));
        approvals.user_steered("A", Some(id.clone()));
        assert!(!approvals.is_unattended("A", Some(id), false));
    }

    #[test]
    fn steering_a_turn_stops_its_cards_expiring_and_an_attended_card_never_does() {
        let (home, state) = daemon();
        let approvals = Approvals::load(home.path());
        let (steered, _a) = approvals.request_for_agent(
            &state,
            "tool",
            "A",
            ROOT_AGENT,
            "x".into(),
            card(Some(Duration::from_secs(60))),
        );
        let (attended, _b) =
            approvals.request_for_agent(&state, "tool", "B", ROOT_AGENT, "x".into(), card(None));
        approvals.mark_unattended("A", "q1");
        assert!(approvals.is_unattended("A", Some("q1".into()), false));
        assert!(!approvals.is_unattended("A", Some("q2".into()), false));
        approvals.user_steered("A", Some("q1".into()));
        assert!(!approvals.is_unattended("A", Some("q1".into()), false));
        assert!(!approvals.expire(&state, steered));
        assert!(!approvals.expire(&state, attended));
        assert_eq!(approvals.list().len(), 2);
    }
}
