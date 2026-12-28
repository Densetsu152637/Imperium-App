//! Whether this computer would take work now, and why not: the user pauses it, the user's own
//! sessions, keyboard, mouse and GPU programs and the machine's load come first, and work on
//! battery is the user's choice.

use std::time::Duration;

use imperium_api::Load;
use imperium_config::{PoolAvailability, PoolGpuUse, PoolWorkerSettings};
use imperium_protocol::methods::PoolUnavailable;

use super::activity::{self, Idle, Power};
use super::worker::{State, Worker};
use crate::DaemonState;
/// The user's own use of this computer, apart from their sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Activity {
    /// The user is at the keyboard or mouse.
    AtInput,
    /// There is a graphical session whose idle time cannot be read, so the user counts as there.
    IdleUnreadable,
    /// Another program uses the GPU.
    GpuInUse,
}

impl Activity {
    pub(super) fn words(self) -> &'static str {
        match self {
            Activity::AtInput => "its user is at the keyboard or mouse",
            Activity::IdleUnreadable => {
                "input idle time cannot be read here, so its user counts as present"
            }
            Activity::GpuInUse => "another program is using its GPU",
        }
    }
}

/// What the decision is made from.
#[derive(Debug, Clone, Copy)]
struct Inputs {
    worker_on: bool,
    paused: bool,
    /// The user's sessions with a turn running.
    users_turns: u32,
    load: Load,
    on_battery: bool,
}

/// The policy of `[pool.worker]` over one reading of the user's activity.
fn activity_of(settings: &PoolWorkerSettings, idle: Idle, gpu_busy: bool) -> Option<Activity> {
    if gpu_busy && settings.gpu == PoolGpuUse::Pause {
        return Some(Activity::GpuInUse);
    }
    let needed = match settings.when {
        PoolAvailability::Always => return None,
        PoolAvailability::IdleOrAway => settings.idle_s,
        PoolAvailability::Away => settings.away_s,
    };
    match idle {
        Idle::NoSession => None,
        Idle::Unreadable => Some(Activity::IdleUnreadable),
        Idle::For(idle) if idle >= Duration::from_secs(needed) => None,
        Idle::For(_) => Some(Activity::AtInput),
    }
}

/// How the user is using this computer now, when that stops pool work.
pub(super) fn user_activity(daemon: &DaemonState) -> Option<Activity> {
    let sample = activity::sample();
    activity_of(&daemon.settings().pool.worker, sample.idle, sample.gpu_busy)
}

/// Why a call already accepted must stop now: worker mode was paused or turned off, the user is
/// using the computer, or it went on battery against the user's choice. The machine's load does
/// not count: a call would stop itself by its own.
pub(super) fn yields(daemon: &DaemonState, worker: &Worker) -> Option<&'static str> {
    let state = worker.state();
    if !worker.is_on() || state.paused || daemon.working_sessions().0 > 0 {
        return Some("this computer takes no pool work now");
    }
    if let Some(activity) = user_activity(daemon) {
        return Some(activity.words());
    }
    on_battery_against_choice(&state, activity::sample().power).then_some("it runs on battery")
}

/// Whether the computer runs on battery and the worker's own setting does not allow that.
fn on_battery_against_choice(state: &State, power: Power) -> bool {
    !state.on_battery && power == Power::Battery
}

/// Why this computer takes no work now; `None` when it does.
pub(super) fn unavailable(daemon: &DaemonState, worker: &Worker) -> Option<PoolUnavailable> {
    let state = worker.state();
    let inputs = Inputs {
        worker_on: worker.is_on(),
        paused: state.paused,
        // Counted here too: the load view is sampled every few seconds, and a turn that just
        // started already comes first.
        users_turns: daemon.working_sessions().0,
        load: daemon.load_view().level(),
        on_battery: state.on_battery,
    };
    judge(
        inputs,
        || user_activity(daemon).is_some(),
        || activity::sample().power,
    )
}

fn judge(
    inputs: Inputs,
    user_active: impl FnOnce() -> bool,
    power: impl FnOnce() -> Power,
) -> Option<PoolUnavailable> {
    if !inputs.worker_on {
        return Some(PoolUnavailable::Off);
    }
    if inputs.paused {
        return Some(PoolUnavailable::Paused);
    }
    if inputs.users_turns > 0 || inputs.load != Load::Quiet || user_active() {
        return Some(PoolUnavailable::Busy);
    }
    if inputs.on_battery {
        return None;
    }
    match power() {
        Power::Mains => None,
        Power::Battery => Some(PoolUnavailable::OnBattery),
        Power::Unknown => Some(PoolUnavailable::PowerUnknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(when: PoolAvailability, gpu: PoolGpuUse) -> PoolWorkerSettings {
        PoolWorkerSettings {
            when,
            gpu,
            idle_s: 300,
            away_s: 1800,
            ..PoolWorkerSettings::default()
        }
    }

    #[test]
    fn input_and_gpu_rules_over_injected_samples() {
        use PoolAvailability::{Always, Away, IdleOrAway};
        let idle = |seconds| Idle::For(Duration::from_secs(seconds));
        let judged = |when, input, gpu| activity_of(&settings(when, PoolGpuUse::Pause), input, gpu);
        assert_eq!(
            judged(IdleOrAway, idle(299), false),
            Some(Activity::AtInput)
        );
        assert_eq!(judged(IdleOrAway, idle(300), false), None);
        assert_eq!(judged(Away, idle(300), false), Some(Activity::AtInput));
        assert_eq!(judged(Away, idle(1800), false), None);
        assert_eq!(judged(Always, idle(0), false), None);
        // No graphical session: nobody is at it. One that cannot be read: somebody is.
        assert_eq!(judged(IdleOrAway, Idle::NoSession, false), None);
        let unreadable = judged(IdleOrAway, Idle::Unreadable, false);
        assert_eq!(unreadable, Some(Activity::IdleUnreadable));
        assert_eq!(judged(Always, idle(0), true), Some(Activity::GpuInUse));
        let shared = settings(Always, PoolGpuUse::Share);
        assert_eq!(activity_of(&shared, idle(0), true), None);
    }

    #[test]
    fn an_active_user_a_battery_and_a_pause_each_stop_work() {
        let inputs = Inputs {
            worker_on: true,
            paused: false,
            users_turns: 0,
            load: Load::Quiet,
            on_battery: false,
        };
        let judged = |inputs, active, power| judge(inputs, || active, || power);
        assert_eq!(judged(inputs, false, Power::Mains), None);
        let busy = Some(PoolUnavailable::Busy);
        assert_eq!(judged(inputs, true, Power::Mains), busy);
        let unplugged = judged(inputs, false, Power::Battery);
        assert_eq!(unplugged, Some(PoolUnavailable::OnBattery));
        let unknown = judged(inputs, false, Power::Unknown);
        assert_eq!(unknown, Some(PoolUnavailable::PowerUnknown));
        let allowed = Inputs {
            on_battery: true,
            ..inputs
        };
        assert_eq!(judged(allowed, false, Power::Battery), None);
        let paused = Inputs {
            paused: true,
            ..inputs
        };
        let stopped = judged(paused, false, Power::Mains);
        assert_eq!(stopped, Some(PoolUnavailable::Paused));
    }

    #[test]
    fn a_worker_that_is_off_stops_a_running_call() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let daemon = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let worker = Worker::default();
        assert_eq!(
            yields(&daemon, &worker),
            Some("this computer takes no pool work now")
        );
    }

    /// A call already running looks again at both: the pause, and a turn of the user's own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pause_and_the_users_own_turn_each_stop_a_running_call() {
        const NOT_NOW: Option<&str> = Some("this computer takes no pool work now");
        // It takes connections and never answers, so a turn goes on.
        let model = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let config = format!(
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://{}/v1\"\n\
             [workflow]\nenabled = false\n[memory]\nenabled = false\n",
            model.local_addr().unwrap()
        );
        let mut settings = imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("test".into()),
                config.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap();
        // Whoever is at this machine's keyboard or GPU does not decide the test.
        settings.pool.worker.when = PoolAvailability::Always;
        settings.pool.worker.gpu = PoolGpuUse::Share;
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let daemon = DaemonState::with_secrets(
            imperium_config::Paths::under(home.path()),
            settings,
            None,
            std::sync::Arc::new(imperium_config::MemorySecrets::new()),
        );
        let loopback = "127.0.0.1:0".parse().unwrap();
        crate::pool::enable(&daemon, true, Some(loopback), Some(true))
            .await
            .unwrap();
        let pool = crate::pool::of(&daemon).unwrap();
        assert_eq!(yields(&daemon, &pool.worker), None);

        crate::pool::pause(&daemon, true).await.unwrap();
        assert_eq!(yields(&daemon, &pool.worker), NOT_NOW);
        crate::pool::pause(&daemon, false).await.unwrap();
        assert_eq!(yields(&daemon, &pool.worker), None);

        let (session, _events) = daemon
            .create_session(&project.path().display().to_string(), None)
            .unwrap();
        session.send("a turn of my own".into()).unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            while daemon.working_sessions().0 == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the turn starts");
        assert_eq!(yields(&daemon, &pool.worker), NOT_NOW);
    }

    #[test]
    fn a_running_call_follows_the_battery_choice_of_the_worker() {
        let refused = State::default();
        assert!(on_battery_against_choice(&refused, Power::Battery));
        assert!(!on_battery_against_choice(&refused, Power::Mains));
        let allowed = State {
            on_battery: true,
            ..State::default()
        };
        assert!(!on_battery_against_choice(&allowed, Power::Battery));
    }
}
