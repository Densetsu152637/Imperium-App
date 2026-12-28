//! The daemon's pet: one arbiter fed by every session's events, so every client shows the same
//! pet in the same state. State changes go to clients as `pet.state` notifications. Pets see
//! agent status only, never transcript content, and never call a model.
//!
//! Its sources are the agents of every session (`<session>/<agent>`), requests from unattended
//! work (`approval:<id>`) and scheduled runs (`schedule:<id>`).
//!
//! With `pets.behaviours` on (off by default), the selected pet's own WebAssembly behaviour
//! (`imperium_pets::behaviour`) is ticked once a second on a task of its own and may ask for a
//! one-shot, which the arbiter plays only when nothing else is shown.

use imperium_api::time::unix_ms;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use imperium_pets::behaviour::Input;
use imperium_pets::{Arbiter, Behaviour, Pet, PetEvent, Shown, discover};
use imperium_protocol::jsonrpc::Notification;
use imperium_protocol::methods::{PET_STATE, PetInfo, PetStateInfo, SCHEDULE_EVENT};
use imperium_protocol::session::{AgentEvent, SessionEvent, StopCause};
use tokio::sync::{broadcast, mpsc};

use crate::DaemonState;

const TICK: Duration = Duration::from_millis(250);
const BEHAVIOUR_TICK: Duration = Duration::from_secs(1);
/// Sent once when the pet's behaviour is refused or stopped: `{pet_id, reason}`.
const PET_PROBLEM: &str = "pet.problem";

/// What the arbiter's task is told.
#[derive(Debug)]
enum Message {
    /// A source's own event.
    Event(String, PetEvent),
    /// A request that stands for a call of this session waits for an answer.
    SessionAsked(String),
    /// Such a request is over.
    SessionAnswered(String),
    /// The one-shot the pet's behaviour asks for.
    Suggested(&'static str),
}

/// What the behaviour's task reads of the arbiter.
#[derive(Debug, Default, Clone)]
struct Seen {
    animation: String,
    free: bool,
    quiet_ms: u64,
}

#[derive(Debug)]
pub struct PetEngine {
    events: mpsc::UnboundedSender<Message>,
    pets: Vec<Pet>,
    selected: String,
    /// The last state sent, and when.
    state: Mutex<Option<(PetStateInfo, Instant)>>,
    seen: Mutex<Seen>,
    /// Why the pet's behaviour no longer runs.
    behaviour_problem: Mutex<Option<String>>,
}

/// Keeps the pet waiting for the answer to one request, until dropped.
#[derive(Debug)]
pub(crate) struct PetWait {
    events: mpsc::UnboundedSender<Message>,
    /// What the pet is told at the end; taken by the drop.
    end: Option<Message>,
}

impl Drop for PetWait {
    fn drop(&mut self) {
        if let Some(end) = self.end.take() {
            let _ = self.events.send(end);
        }
    }
}

/// Imperium's mascot. Its package ships once the owner has approved the art; until then this
/// id is not installed and the first pet is shown.
pub(crate) const MASCOT_PET: &str = "galea";

/// Which installed pet shows: `chosen` (`pets.pet`), else the mascot, else the first.
fn default_pet<'a>(
    ids: impl Iterator<Item = &'a str> + Clone,
    chosen: Option<&str>,
) -> Option<usize> {
    let find = |wanted: &str| ids.clone().position(|id| id == wanted);
    chosen
        .and_then(find)
        .or_else(|| find(MASCOT_PET))
        .or_else(|| ids.clone().next().map(|_| 0))
}

impl PetEngine {
    /// Loads pets and starts the arbiter for the selected one; `None` when pets are off or no
    /// pet loads.
    pub fn start(daemon: &Arc<DaemonState>) -> Option<Arc<Self>> {
        let settings = &daemon.settings().pets;
        if !settings.enabled {
            return None;
        }
        let (pets, problems) = discover_installed(daemon);
        for problem in problems {
            tracing::warn!(%problem, "pet skipped");
        }
        let index = default_pet(
            pets.iter().map(|pet| pet.id.as_str()),
            settings.pet.as_deref(),
        )?;
        let pet = pets[index].clone();
        // Read and checked once, here: what runs until the daemon stops.
        let behaviour = settings
            .behaviours
            .then(|| Behaviour::of_pet(&pet, unix_ms() as u32))
            .flatten();
        let (events, receiver) = mpsc::unbounded_channel();
        let engine = Arc::new(PetEngine {
            events,
            selected: pet.id.clone(),
            pets,
            state: Mutex::new(None),
            seen: Mutex::new(Seen::default()),
            behaviour_problem: Mutex::new(None),
        });
        let arbiter = Arbiter::new(
            pet,
            0,
            settings.sleep_after_minutes * 60_000,
            settings.fidget,
        );
        tokio::spawn(run(
            Arc::downgrade(&engine),
            Arc::downgrade(daemon),
            arbiter,
            receiver,
            // Subscribed here, not in the task, so a run that starts at once is not missed.
            daemon.announcements(),
        ));
        engine.report("daemon".into(), PetEvent::Once("waving".into()));
        match behaviour {
            Some(Ok(behaviour)) => {
                let (engine, daemon) = (Arc::downgrade(&engine), Arc::downgrade(daemon));
                tokio::spawn(behave(engine, daemon, behaviour));
            }
            Some(Err(reason)) => engine.behaviour_failed(daemon, reason),
            None => {}
        }
        Some(engine)
    }

    /// Why the pet's behaviour was refused or stopped, when it was.
    pub fn behaviour_problem(&self) -> Option<String> {
        self.behaviour_problem
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The one place a behaviour's end is logged and reported: once, as it never runs again.
    fn behaviour_failed(&self, daemon: &DaemonState, reason: String) {
        tracing::warn!(pet = %self.selected, %reason, "pet behaviour stopped");
        *self
            .behaviour_problem
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(reason.clone());
        daemon.announce(
            PET_PROBLEM,
            serde_json::json!({"pet_id": self.selected, "reason": reason}),
        );
    }

    pub fn pets(&self) -> Vec<PetInfo> {
        self.pets.iter().map(pet_info).collect()
    }

    pub fn selected(&self) -> &str {
        &self.selected
    }

    /// The current state, as `pet.state` would send it now.
    pub fn state(&self) -> Option<PetStateInfo> {
        let (state, sent) = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        // Counted from when it was sent rather than read from the system clock, which may have
        // been set since: the time between `since_unix_ms` and this is what clients draw by.
        let now = state.now_unix_ms.map(|then| then + millis(sent));
        Some(PetStateInfo {
            now_unix_ms: now,
            ..state
        })
    }

    /// A strip PNG for an animation the pet draws; the selected pet when `pet_id` is `None`.
    pub fn strip(&self, pet_id: Option<&str>, animation: &str) -> Option<Vec<u8>> {
        strip_of(&self.pets, pet_id.unwrap_or(&self.selected), animation)
    }

    pub fn report(&self, source: String, event: PetEvent) {
        let _ = self.events.send(Message::Event(source, event));
    }

    /// The pet waits for the answer to approval request `id` until the returned value is
    /// dropped. A request that stands for a session's call (`session_id`) is no source of its
    /// own: the session's `PermissionRequested` already made the pet wait, and here only the end
    /// of that wait is told.
    pub(crate) fn wait_for_approval(&self, id: u64, session_id: Option<&str>) -> PetWait {
        let source = format!("approval:{id}");
        let (begin, end) = match session_id {
            Some(session) => (
                Message::SessionAsked(session.into()),
                Message::SessionAnswered(session.into()),
            ),
            None => (
                Message::Event(source.clone(), PetEvent::Loop("waiting".into())),
                Message::Event(source, PetEvent::Clear),
            ),
        };
        let _ = self.events.send(begin);
        PetWait {
            events: self.events.clone(),
            end: Some(end),
        }
    }

    /// Follows a session's events for the pet. Subagents are their own sources.
    pub fn watch(
        self: &Arc<Self>,
        session_id: String,
        mut events: broadcast::Receiver<AgentEvent>,
    ) {
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                let source = format!("{session_id}/{}", event.agent_id);
                for pet_event in pet_events(&event.event) {
                    engine.report(source.clone(), pet_event);
                }
            }
        });
    }
}

/// Every loadable pet and the problems found, from the folders pets may be installed in. This
/// works whether or not the daemon's own pet is on, so clients (and mods) can list pets anyway.
pub(crate) fn discover_installed(daemon: &DaemonState) -> (Vec<Pet>, Vec<String>) {
    let mut folders: Vec<PathBuf> = daemon.settings().pets.folders.clone();
    folders.push(daemon.config_dir().join("pets"));
    // Pets made for the Claude Code plugin, and the pets bundled with Imperium.
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        folders.push(PathBuf::from(home).join(".claude").join("pets"));
    }
    if let Some(bundled) = crate::state::bundled_dirs("pets")
        .into_iter()
        .find(|dir| dir.is_dir())
    {
        folders.push(bundled);
    }
    discover(&folders)
}

/// A pet as `pet.list` describes it, with its raw `pet.json` (empty if it cannot be read now).
pub(crate) fn pet_info(pet: &Pet) -> PetInfo {
    PetInfo {
        id: pet.id.clone(),
        display_name: pet.display_name.clone(),
        description: pet.description.clone(),
        author: pet.author.clone(),
        license: pet.license.clone(),
        cell_width: pet.cell_width,
        cell_height: pet.cell_height,
        drawn: pet.drawn.clone(),
        pet_json: std::fs::read_to_string(pet.dir.join("pet.json")).unwrap_or_default(),
    }
}

/// The strip PNG of a pet in `pets` for an animation it draws. `Pet::strip` keeps the path
/// inside the pet's own `strips/` folder, and ids or animations that are not known names find
/// nothing.
pub(crate) fn strip_of(pets: &[Pet], pet_id: &str, animation: &str) -> Option<Vec<u8>> {
    let pet = pets.iter().find(|pet| pet.id == pet_id)?;
    std::fs::read(pet.strip(animation)?).ok()
}

/// How agent activity maps onto the pet (docs/16-pets.md#event-mapping).
pub(crate) fn pet_events(event: &SessionEvent) -> Vec<PetEvent> {
    let once = |name: &str| PetEvent::Once(name.into());
    let state = |name: &str| PetEvent::Loop(name.into());
    match event {
        SessionEvent::TurnStarted { .. } | SessionEvent::ToolStarted { .. } => {
            vec![state("working")]
        }
        SessionEvent::PermissionRequested { .. } => vec![state("waiting")],
        SessionEvent::ToolFinished {
            ok: false, output, ..
        } if output.contains("denied") => {
            vec![state("working"), once("confused")]
        }
        SessionEvent::TaskSpawned { .. } => vec![once("summoning")],
        SessionEvent::TaskFinished { ok, .. } => vec![once(if *ok { "jumping" } else { "failed" })],
        SessionEvent::TurnCompleted { .. } => vec![PetEvent::Clear, once("jumping")],
        SessionEvent::TurnFailed {
            stopped: Some(StopCause::User),
            ..
        } => vec![PetEvent::Clear],
        SessionEvent::TurnFailed { .. } => vec![PetEvent::Clear, once("failed")],
        SessionEvent::MemorySaved { .. } => vec![once("eating")],
        _ => Vec::new(),
    }
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// `shown` as clients get it. `started` is the arbiter's zero and `now` the system clock.
fn info(pet_id: &str, shown: &Shown, started: Instant, now: u64) -> PetStateInfo {
    let shown_for = millis(started).saturating_sub(shown.since);
    PetStateInfo {
        pet_id: pet_id.to_string(),
        animation: shown.animation.name.clone(),
        frames: shown.animation.frames,
        durations: shown.animation.durations.clone(),
        looping: shown.animation.looping,
        since_unix_ms: now.saturating_sub(shown_for),
        hidden: shown.hidden,
        now_unix_ms: Some(now),
    }
}

/// How many of something are open, by name.
#[derive(Debug, Default)]
struct Open(HashMap<String, usize>);

impl Open {
    fn begin(&mut self, name: &str) {
        *self.0.entry(name.to_string()).or_default() += 1;
    }

    /// Ends one; whether it was the last.
    fn end(&mut self, name: &str) -> bool {
        match self.0.get_mut(name) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => self.0.remove(name).is_some(),
            None => false,
        }
    }
}

/// The arbiter with what is open around it.
struct Feed {
    arbiter: Arbiter,
    /// Requests waiting for an answer, by the session whose call they stand for.
    asked: Open,
    /// Runs in progress, by schedule (a schedule may allow its runs to overlap).
    runs: Open,
}

impl Feed {
    fn new(arbiter: Arbiter) -> Self {
        Feed {
            arbiter,
            asked: Open::default(),
            runs: Open::default(),
        }
    }

    fn message(&mut self, message: Message, now: u64) -> Option<Shown> {
        match message {
            Message::Event(source, event) => self.arbiter.handle(&source, event, now),
            Message::Suggested(name) => self.arbiter.suggest(name, now),
            Message::SessionAsked(session) => {
                self.asked.begin(&session);
                None
            }
            Message::SessionAnswered(session) => self
                .asked
                .end(&session)
                .then(|| self.arbiter.answered(&format!("{session}/"), now))
                .flatten(),
        }
    }

    /// A schedule's run works from its start to its end, whatever it runs. Only the schedule's
    /// id and the run's status are read, never the summary.
    fn notice(&mut self, notice: &Notification, now: u64) -> Option<Shown> {
        if notice.method != SCHEDULE_EVENT {
            return None;
        }
        let id = notice.params["schedule_id"].as_str()?;
        let event = match notice.params["status"].as_str()? {
            "started" => {
                self.runs.begin(id);
                PetEvent::Loop("working".into())
            }
            "completed" | "failed" if self.runs.end(id) => PetEvent::Clear,
            _ => return None,
        };
        self.arbiter.handle(&schedule_source(id), event, now)
    }

    /// Notices were lost, a run's end perhaps among them: no run holds the pet any longer.
    fn notices_lost(&mut self, now: u64) -> Option<Shown> {
        let runs = std::mem::take(&mut self.runs);
        runs.0.into_keys().fold(None, |changed, id| {
            self.arbiter
                .handle(&schedule_source(&id), PetEvent::Clear, now)
                .or(changed)
        })
    }
}

fn schedule_source(id: &str) -> String {
    format!("schedule:{id}")
}

async fn run(
    engine: Weak<PetEngine>,
    daemon: Weak<DaemonState>,
    arbiter: Arbiter,
    mut events: mpsc::UnboundedReceiver<Message>,
    mut notices: broadcast::Receiver<Notification>,
) {
    let mut feed = Feed::new(arbiter);
    let started = Instant::now();
    let now = || millis(started);
    let mut ticks = tokio::time::interval(TICK);
    loop {
        let changed = tokio::select! {
            event = events.recv() => match event {
                Some(message) => feed.message(message, now()),
                None => return,
            },
            notice = notices.recv() => match notice {
                Ok(notice) => feed.notice(&notice, now()),
                Err(broadcast::error::RecvError::Lagged(_)) => feed.notices_lost(now()),
                Err(broadcast::error::RecvError::Closed) => return,
            },
            _ = ticks.tick() => feed.arbiter.tick(now()),
        };
        if let Some(engine) = engine.upgrade() {
            *engine.seen.lock().unwrap_or_else(PoisonError::into_inner) = Seen {
                animation: feed.arbiter.shown().animation.name.clone(),
                free: !feed.arbiter.is_busy(),
                quiet_ms: feed.arbiter.quiet_ms(now()),
            };
        }
        let Some(shown) = changed else { continue };
        let (Some(engine), Some(daemon)) = (engine.upgrade(), daemon.upgrade()) else {
            return;
        };
        let state = info(&feed.arbiter.pet().id, &shown, started, unix_ms());
        *engine.state.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((state.clone(), Instant::now()));
        daemon.announce(PET_STATE, state);
    }
}

/// Ticks the pet's behaviour until it fails or the engine is gone.
async fn behave(engine: Weak<PetEngine>, daemon: Weak<DaemonState>, mut behaviour: Behaviour) {
    let mut ticks = tokio::time::interval(BEHAVIOUR_TICK);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last = Instant::now();
    loop {
        ticks.tick().await;
        let (Some(engine), Some(daemon)) = (engine.upgrade(), daemon.upgrade()) else {
            return;
        };
        let seen = engine
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let input = Input {
            dt_ms: millis(last),
            animation: &seen.animation,
            free: seen.free,
            quiet_ms: seen.quiet_ms,
        };
        last = Instant::now();
        match behaviour.tick(&input) {
            Ok(Some(shot)) => {
                let _ = engine.events.send(Message::Suggested(shot));
            }
            Ok(None) => {}
            Err(reason) => {
                engine.behaviour_failed(&daemon, reason);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_activity_maps_to_animations() {
        let started = SessionEvent::TurnStarted {
            text: "hi".into(),
            attachments: Vec::new(),
        };
        assert_eq!(pet_events(&started), [PetEvent::Loop("working".into())]);
        let denied = SessionEvent::ToolFinished {
            call_id: "c".into(),
            ok: false,
            output: "The user denied this action.".into(),
            tool: None,
            duration_ms: None,
        };
        assert!(pet_events(&denied).contains(&PetEvent::Once("confused".into())));
        let failed = SessionEvent::TurnFailed {
            message: "x".into(),
            stopped: None,
            reason: None,
        };
        assert_eq!(
            pet_events(&failed),
            [PetEvent::Clear, PetEvent::Once("failed".into())]
        );
        let stopped = |cause| SessionEvent::TurnFailed {
            message: "x".into(),
            stopped: Some(cause),
            reason: None,
        };
        assert_eq!(pet_events(&stopped(StopCause::User)), [PetEvent::Clear]);
        assert_eq!(
            pet_events(&stopped(StopCause::Timeout)),
            pet_events(&failed)
        );
        let text = SessionEvent::TextDelta {
            text: "secret".into(),
        };
        assert!(
            pet_events(&text).is_empty(),
            "pets never see transcript content"
        );
    }

    fn feed() -> Feed {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../pets/pixel-clawd");
        let pet = Pet::load(std::path::Path::new(folder)).unwrap();
        Feed::new(Arbiter::new(pet, 0, 300_000, false))
    }

    fn shown(feed: &Feed) -> &str {
        &feed.arbiter.shown().animation.name
    }

    fn run(status: &str) -> Notification {
        let params = serde_json::json!({
            "schedule_id": "nightly", "status": status, "session_id": null, "summary": "secret",
        });
        Notification::new(SCHEDULE_EVENT, params)
    }

    #[test]
    fn overlapping_runs_hold_the_pet_until_the_last_ends() {
        let mut feed = feed();
        feed.notice(&run("deferred"), 1_000);
        assert_eq!(shown(&feed), "idle");
        feed.notice(&run("started"), 2_000);
        feed.notice(&run("started"), 3_000);
        feed.notice(&run("completed"), 4_000);
        assert_eq!(shown(&feed), "working");
        feed.notice(&run("failed"), 5_000);
        assert_eq!(shown(&feed), "idle");
    }

    #[test]
    fn lost_notices_never_leave_the_pet_working() {
        let mut feed = feed();
        feed.notice(&run("started"), 1_000);
        feed.notices_lost(3_000);
        assert_eq!(shown(&feed), "idle");
        // The end that arrives after all changes nothing.
        assert_eq!(feed.notice(&run("completed"), 4_000), None);
    }

    #[test]
    fn a_session_waits_until_the_last_of_its_requests_is_answered() {
        let mut feed = feed();
        let waiting = PetEvent::Loop("waiting".into());
        feed.message(Message::Event("s/root".into(), waiting), 1_000);
        feed.message(Message::SessionAsked("s".into()), 1_000);
        feed.message(Message::SessionAsked("s".into()), 1_100);
        feed.message(Message::SessionAnswered("s".into()), 3_000);
        assert_eq!(shown(&feed), "waiting");
        feed.message(Message::SessionAnswered("s".into()), 4_000);
        assert_eq!(shown(&feed), "working");
    }
}

#[cfg(test)]
mod default_pet_tests {
    use super::default_pet;

    #[test]
    fn the_choice_wins_then_the_mascot_then_the_first_pet() {
        let ids = ["other", "galea", "pixel-clawd"];
        let pick = |chosen| default_pet(ids.into_iter(), chosen);
        assert_eq!(pick(None), Some(1));
        assert_eq!(pick(Some("pixel-clawd")), Some(2));
        assert_eq!(pick(Some("gone")), Some(1));
        assert_eq!(default_pet(["a", "b"].into_iter(), None), Some(0));
        assert_eq!(default_pet(std::iter::empty(), None), None);
    }
}
