//! Whether this computer would take work now, and why not: the user pauses it, the user's own
//! sessions and the machine's load come first, and work on battery is the user's choice. The
//! user's keyboard and mouse, and other programs on the GPU, are not looked at yet.

use std::path::Path;

use imperium_api::Load;
use imperium_protocol::methods::PoolUnavailable;

use super::worker::Worker;
use crate::DaemonState;

/// What this computer runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Power {
    Mains,
    Battery,
    /// Not known on this system.
    Unknown,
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
    judge(inputs, power)
}

fn judge(inputs: Inputs, power: impl FnOnce() -> Power) -> Option<PoolUnavailable> {
    if !inputs.worker_on {
        return Some(PoolUnavailable::Off);
    }
    if inputs.paused {
        return Some(PoolUnavailable::Paused);
    }
    if inputs.users_turns > 0 || inputs.load != Load::Quiet {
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

fn power() -> Power {
    if cfg!(target_os = "linux") {
        read_power(Path::new("/sys/class/power_supply"))
    } else {
        Power::Unknown
    }
}

/// What the kernel's `supplies` folder says: mains when a charger is connected or no battery of
/// the computer itself is discharging.
fn read_power(supplies: &Path) -> Power {
    let Ok(entries) = std::fs::read_dir(supplies) else {
        return Power::Unknown;
    };
    let mut discharging = false;
    for supply in entries.flatten() {
        let read = |name: &str| {
            let text = std::fs::read_to_string(supply.path().join(name)).unwrap_or_default();
            text.trim().to_string()
        };
        if read("type") == "Battery" {
            // A battery with the scope `Device` is a mouse's or a headset's.
            discharging |= read("scope") != "Device" && read("status") == "Discharging";
        } else if read("online") == "1" {
            return Power::Mains;
        }
    }
    if discharging {
        Power::Battery
    } else {
        Power::Mains
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: Inputs = Inputs {
        worker_on: true,
        paused: false,
        users_turns: 0,
        load: Load::Quiet,
        on_battery: false,
    };

    #[test]
    fn the_user_comes_first() {
        let judged = |inputs| judge(inputs, || Power::Mains);
        assert_eq!(judged(FREE), None);
        let off = Inputs {
            worker_on: false,
            paused: true,
            ..FREE
        };
        assert_eq!(judged(off), Some(PoolUnavailable::Off));
        let paused = Inputs {
            paused: true,
            users_turns: 1,
            ..FREE
        };
        assert_eq!(judged(paused), Some(PoolUnavailable::Paused));
        let working = Inputs {
            users_turns: 1,
            ..FREE
        };
        assert_eq!(judged(working), Some(PoolUnavailable::Busy));
        for load in [Load::Busy, Load::Saturated] {
            assert_eq!(judged(Inputs { load, ..FREE }), Some(PoolUnavailable::Busy));
        }
    }

    #[test]
    fn on_battery_or_when_that_is_unknown_it_takes_work_only_if_the_user_said_so() {
        for (power, reason) in [
            (Power::Battery, PoolUnavailable::OnBattery),
            (Power::Unknown, PoolUnavailable::PowerUnknown),
        ] {
            assert_eq!(judge(FREE, || power), Some(reason));
            let allowed = Inputs {
                on_battery: true,
                ..FREE
            };
            assert_eq!(judge(allowed, || power), None);
        }
    }

    #[test]
    fn power_is_read_from_the_computers_own_supplies() {
        let supplies = tempfile::tempdir().unwrap();
        let supply = |name: &str, files: &[(&str, &str)]| {
            let dir = supplies.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for (file, text) in files {
                std::fs::write(dir.join(file), format!("{text}\n")).unwrap();
            }
        };
        assert_eq!(read_power(&supplies.path().join("none")), Power::Unknown);
        // A desktop has no supplies at all.
        assert_eq!(read_power(supplies.path()), Power::Mains);
        let mouse = [
            ("type", "Battery"),
            ("scope", "Device"),
            ("status", "Discharging"),
        ];
        supply("mouse", &mouse);
        assert_eq!(read_power(supplies.path()), Power::Mains);
        supply("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        supply("AC", &[("type", "Mains"), ("online", "0")]);
        assert_eq!(read_power(supplies.path()), Power::Battery);
        supply("AC", &[("online", "1")]);
        assert_eq!(read_power(supplies.path()), Power::Mains);
    }
}
