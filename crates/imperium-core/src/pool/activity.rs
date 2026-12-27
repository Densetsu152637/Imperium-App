//! Readings of the user's activity and the computer's power, taken from the operating system's
//! own facilities (no hook, no network). A reading that cannot be taken is never taken to mean
//! that nobody is there.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::lock;

/// How old a reading may be before it is taken again.
const STALE: Duration = Duration::from_secs(2);

/// Utilisation above which another program uses the GPU, for two samples in a row.
const BUSY_PERCENT: u32 = 30;
/// Utilisation above which one that also holds more than [`HELD_MB`] uses it.
const HOLDING_PERCENT: u32 = 10;
const HELD_MB: u64 = 1024;

/// The keyboard and mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
pub(super) enum Idle {
    For(Duration),
    /// There is no graphical session, so nobody is at them.
    NoSession,
    Unreadable,
}

/// What this computer runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Power {
    Mains,
    Battery,
    /// Not known on this system.
    Unknown,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Sample {
    pub(super) idle: Idle,
    /// Another program uses the GPU.
    pub(super) gpu_busy: bool,
    pub(super) power: Power,
}

#[derive(Default)]
struct Cache {
    read: Option<(Instant, Idle, Power)>,
    gpu_started: Option<Instant>,
    /// The programs above [`BUSY_PERCENT`] in the last GPU sample.
    gpu_hot: HashSet<u32>,
    gpu_busy: bool,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// The latest reading. The GPU is read on a thread of its own, since its tool can be slow.
pub(super) fn sample() -> Sample {
    let mut cache = lock(&CACHE);
    let cache = cache.get_or_insert_with(Cache::default);
    let now = Instant::now();
    let (idle, power) = match cache.read {
        Some((at, idle, power)) if now.duration_since(at) < STALE => (idle, power),
        _ => {
            let read = (input_idle(), power());
            cache.read = Some((now, read.0, read.1));
            read
        }
    };
    if cache
        .gpu_started
        .is_none_or(|at| now.duration_since(at) >= STALE)
    {
        cache.gpu_started = Some(now);
        std::thread::spawn(read_gpu);
    }
    Sample {
        idle,
        gpu_busy: cache.gpu_busy,
        power,
    }
}

/// One program on the GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GpuProgram {
    pid: u32,
    percent: u32,
    memory_mb: u64,
}

/// Whether another program uses the GPU, and the ones hot now for the next sample. `own` (this
/// daemon and its runtimes) never counts.
fn gpu_in_use(
    programs: &[GpuProgram],
    hot_before: &HashSet<u32>,
    own: &HashSet<u32>,
) -> (bool, HashSet<u32>) {
    let others = || {
        programs
            .iter()
            .filter(|program| !own.contains(&program.pid))
    };
    let hot: HashSet<u32> = others()
        .filter(|program| program.percent > BUSY_PERCENT)
        .map(|program| program.pid)
        .collect();
    let busy = hot.iter().any(|pid| hot_before.contains(pid))
        || others().any(|program| program.memory_mb > HELD_MB && program.percent > HOLDING_PERCENT);
    (busy, hot)
}

/// The rows of `nvidia-smi pmon`, whose columns differ between drivers and so are found by the
/// header. A value the driver does not give (`-`) is zero.
fn parse_pmon(text: &str) -> Vec<GpuProgram> {
    let mut columns: HashMap<&str, usize> = HashMap::new();
    let mut programs = Vec::new();
    for line in text.lines() {
        if let Some(header) = line.strip_prefix('#') {
            if columns.is_empty() {
                columns = header.split_whitespace().zip(0..).collect();
            }
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let number = |name: &str| {
            columns
                .get(name)
                .and_then(|&at| fields.get(at))
                .and_then(|field| field.parse::<u64>().ok())
        };
        let Some(pid) = number("pid").and_then(|pid| u32::try_from(pid).ok()) else {
            continue;
        };
        programs.push(GpuProgram {
            pid,
            percent: number("sm").map_or(0, |percent| u32::try_from(percent).unwrap_or(100)),
            memory_mb: number("fb").unwrap_or(0),
        });
    }
    programs
}

/// Where the GPU cannot be read (no `nvidia-smi`), it counts as not in use.
fn read_gpu() {
    let programs = output("nvidia-smi", &["pmon", "-c", "1", "-s", "um"])
        .map(|text| parse_pmon(&text))
        .unwrap_or_default();
    let own = if programs.is_empty() {
        HashSet::new()
    } else {
        own_processes()
    };
    let mut cache = lock(&CACHE);
    let cache = cache.get_or_insert_with(Cache::default);
    let (busy, hot) = gpu_in_use(&programs, &cache.gpu_hot, &own);
    cache.gpu_busy = busy;
    cache.gpu_hot = hot;
}

/// This process and everything it started, which is where its model runtimes are.
fn own_processes() -> HashSet<u32> {
    let mut own = HashSet::from([std::process::id()]);
    let Ok(mut system) = sysinfo::System::new() else {
        return own;
    };
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    loop {
        let before = own.len();
        for (pid, process) in system.processes() {
            if process
                .parent()
                .is_some_and(|parent| own.contains(&parent.as_u32()))
            {
                own.insert(pid.as_u32());
            }
        }
        if own.len() == before {
            return own;
        }
    }
}

fn output(program: &str, arguments: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new(program);
    command.args(arguments).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashes up each time.
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(windows)]
fn input_idle() -> Idle {
    imperium_limits::user_presence::input_idle().map_or(Idle::Unreadable, Idle::For)
}

#[cfg(target_os = "macos")]
fn input_idle() -> Idle {
    output("/usr/sbin/ioreg", &["-c", "IOHIDSystem", "-d", "4"])
        .and_then(|text| parse_ioreg(&text))
        .map_or(Idle::Unreadable, Idle::For)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn input_idle() -> Idle {
    if !graphical_session() {
        return Idle::NoSession;
    }
    // X11 only; a Wayland session without it cannot be read.
    output("xprintidle", &[])
        .and_then(|text| text.trim().parse().ok())
        .map_or(Idle::Unreadable, |ms| Idle::For(Duration::from_millis(ms)))
}

/// A daemon started by a service manager has no `DISPLAY` while its user sits at a desktop, so
/// the display sockets are looked for too.
#[cfg(all(unix, not(target_os = "macos")))]
fn graphical_session() -> bool {
    let has_entry = |dir: &Path, prefix: &str| {
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        })
    };
    std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
        || has_entry(Path::new("/tmp/.X11-unix"), "X")
        || std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|dir| has_entry(Path::new(&dir), "wayland-"))
}

/// `HIDIdleTime`, in nanoseconds.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_ioreg(text: &str) -> Option<Duration> {
    let line = text.lines().find(|line| line.contains("\"HIDIdleTime\""))?;
    let value = line.split('=').nth(1)?.trim().parse().ok()?;
    Some(Duration::from_nanos(value))
}

#[cfg(windows)]
fn power() -> Power {
    match imperium_limits::user_presence::on_mains() {
        Some(true) => Power::Mains,
        Some(false) => Power::Battery,
        None => Power::Unknown,
    }
}

#[cfg(target_os = "macos")]
fn power() -> Power {
    output("/usr/bin/pmset", &["-g", "batt"]).map_or(Power::Unknown, |text| parse_pmset(&text))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn power() -> Power {
    read_power(Path::new("/sys/class/power_supply"))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_pmset(text: &str) -> Power {
    if text.contains("'AC Power'") {
        Power::Mains
    } else if text.contains("'Battery Power'") {
        Power::Battery
    } else {
        Power::Unknown
    }
}

/// What the kernel's `supplies` folder says: mains when a charger is connected or no battery of
/// the computer itself is discharging.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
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

    fn program(pid: u32, percent: u32, memory_mb: u64) -> GpuProgram {
        GpuProgram {
            pid,
            percent,
            memory_mb,
        }
    }

    #[test]
    fn a_busy_gpu_needs_two_samples_or_held_memory_and_own_runtimes_never_count() {
        let none = HashSet::new();
        let game = [program(7, 80, 100)];
        let (first, hot) = gpu_in_use(&game, &none, &none);
        assert!(!first);
        assert!(gpu_in_use(&game, &hot, &none).0);
        assert!(gpu_in_use(&[program(7, 11, 1025)], &none, &none).0);
        // A compositor or browser that only holds memory.
        assert!(!gpu_in_use(&[program(7, 5, 4096)], &none, &none).0);
        let own = HashSet::from([7]);
        assert!(!gpu_in_use(&[program(7, 90, 8000)], &hot, &own).0);
    }

    #[test]
    fn the_tools_outputs_are_read() {
        let pmon = "# gpu        pid  type    sm   mem   enc   dec    fb   command\n\
                    # Idx          #   C/G     %     %     %     %    MB   name\n\
                    \x20   0       4242     C    45    10     -     -  1500   game\n\
                    \x20   0          -     -     -     -     -     -     -   -\n";
        assert_eq!(parse_pmon(pmon), [program(4242, 45, 1500)]);
        let ioreg = "  |   \"HIDIdleTime\" = 301000000000\n";
        assert_eq!(parse_ioreg(ioreg), Some(Duration::from_secs(301)));
        assert_eq!(parse_pmset("Now drawing from 'AC Power'\n"), Power::Mains);
        let on_battery = parse_pmset("Now drawing from 'Battery Power'\n");
        assert_eq!(on_battery, Power::Battery);
        assert_eq!(parse_pmset(""), Power::Unknown);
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
