//! The low-memory watchdog: it samples the machine's free memory and stops Imperium's own units,
//! lowest value first, before the machine runs out, whatever is causing the shortage.
//!
//! The decisions ([`Watchdog::tick`]) read the machine through [`Reader`] and act through
//! [`Machine`], so they run on injected readings. It never stops the daemon or any program
//! Imperium did not start: its only targets are the units `imperium-limits` lists, which leave
//! out the user's own terminals. `limits.watchdog.enabled` is its one switch; `limits.mode` does
//! not turn it off.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use imperium_api::time::unix_ms;
use imperium_config::Effective;
use imperium_limits::Class;
use imperium_local::monitor::{Probe, SystemProbe};
use imperium_local::supervisor::Supervisor;
use imperium_protocol::methods::{UnitUsage, WatchdogEvent};
use imperium_tools::{CapSource, LimitNotice};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::limits::LimitsState;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// A unit using less than this is not worth stopping.
const MIN_VICTIM: u64 = 256 * MIB;
/// How far back a unit's growth is measured.
const GROWTH: Duration = Duration::from_secs(10);
/// The least time between two acts.
const SPACING: Duration = Duration::from_secs(2);
/// How long memory stays below half the reserve before a busy model is stopped.
const MODEL_AFTER: Duration = Duration::from_secs(5);
/// How long memory stays above twice the reserve before an external cause is forgotten.
const CALM: Duration = Duration::from_secs(60);
/// The samples after a stop that say whether it helped.
const CHECKS: u8 = 3;
/// How often disks are read, the free space that is worth a notice, and the pagefile volume's
/// free space that counts as memory pressure.
const DISK_EVERY: Duration = Duration::from_secs(30);
const DISK_LOW: u64 = 2 * GIB;
const PAGEFILE_LOW: u64 = GIB;
/// Processes named when the cause is external.
const OUTSIDERS: usize = 5;
/// Events kept for the resource monitor.
const EVENTS: usize = 20;
/// Longest program name a row or an event carries, in characters.
const NAME_CHARS: usize = 40;
/// The name of a program that cannot be told apart from what follows it.
const UNNAMED: &str = "a process";

/// Free space on one volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Disk {
    /// What the volume holds: `data`, `temporary` or `pagefile`.
    pub(crate) name: &'static str,
    pub(crate) free_bytes: u64,
}

/// One reading of the machine's memory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    /// Available physical memory.
    pub(crate) free_bytes: u64,
    /// Windows: the commit charge still available, when it is known.
    pub(crate) commit_free_bytes: Option<u64>,
    /// Linux: `Shmem`, which stays charged after its unit is stopped.
    pub(crate) shmem_bytes: Option<u64>,
    /// The volumes, on the samples that read them (every 30 s).
    pub(crate) disks: Option<Vec<Disk>>,
}

/// One GPU's memory, for notices. The watchdog stops nothing for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Vram {
    pub(crate) index: u32,
    pub(crate) used_bytes: u64,
    pub(crate) total_bytes: u64,
}

/// A process Imperium did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outsider {
    pub(crate) name: String,
    pub(crate) pid: u32,
    pub(crate) memory_bytes: u64,
}

/// Where the readings come from.
pub(crate) trait Reader {
    /// The memory now; `None` when it could not be read, on which nothing is stopped.
    fn read(&mut self, now: Instant) -> Option<Reading>;
    fn vram(&mut self) -> Vec<Vram>;
    /// The `count` processes outside Imperium using the most memory. Read only.
    fn outsiders(&mut self, count: usize) -> Vec<Outsider>;
}

/// A unit the watchdog may stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) id: u64,
    pub(crate) class: Class,
    pub(crate) session: Option<String>,
    /// The unit's description (a command line, a server's name).
    pub(crate) label: String,
    pub(crate) memory_bytes: u64,
    pub(crate) background: bool,
    pub(crate) lingering: bool,
}

/// What the watchdog tells the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) class: &'static str,
    pub(crate) session: Option<String>,
    /// The unit's full description; empty when the report is about no unit.
    pub(crate) unit: String,
    /// `system_pressure` or `disk`.
    pub(crate) limit: &'static str,
    /// The reserve (or the disk's threshold), in bytes.
    pub(crate) value: u64,
    /// What was free, in bytes.
    pub(crate) peak: u64,
    /// `stopped` or `warned`.
    pub(crate) action: &'static str,
    /// The whole notice.
    pub(crate) message: String,
    /// The same without other programs' names, for the resource monitor.
    pub(crate) summary: String,
}

/// What the watchdog acts on.
pub(crate) trait Machine {
    /// Every unit that still runs, with its memory now.
    fn units(&mut self) -> Vec<Candidate>;
    fn stop(&mut self, id: u64);
    /// Asks the residency controller to unload idle models; `false` when there is none.
    fn unload_idle_models(&mut self) -> bool;
    fn report(&mut self, report: Report);
}

/// The settings in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(crate) enabled: bool,
    pub(crate) reserve_bytes: u64,
}

impl From<&Effective> for Settings {
    /// `limits.mode` is not read: in `warn` the watchdog still acts, being the last line of
    /// defence with a switch of its own.
    fn from(effective: &Effective) -> Self {
        Self {
            enabled: effective.watchdog_enabled,
            reserve_bytes: effective.reserve_bytes,
        }
    }
}

/// The order units are stopped in, lowest first; `None` for models, which go last and only when
/// the residency controller could not free enough.
fn rank(unit: &Candidate) -> Option<u8> {
    Some(match unit.class {
        Class::Model => return None,
        // The local search server starts again at the next search.
        Class::Internal | Class::Browser | Class::Search => 0,
        Class::Command if unit.lingering && !unit.background => 1,
        Class::Command if unit.background => 2,
        Class::Mcp | Class::Hook | Class::Lookup | Class::Lsp => 2,
        Class::Cas | Class::Script => 3,
        // Only a terminal reached from outside the gate is listed, capped as a command (L13).
        Class::Command | Class::Terminal => 4,
    })
}

/// A stop whose effect is still being measured.
struct Check {
    free_before: u64,
    used: u64,
    samples: u8,
    best: u64,
}

/// The watchdog's memory between samples.
#[derive(Default)]
pub(crate) struct Watchdog {
    /// Each unit's memory over the last [`GROWTH`].
    history: HashMap<u64, VecDeque<(Instant, u64)>>,
    /// Units already told to stop, which may be listed for a moment more.
    stopped: HashSet<u64>,
    below: u32,
    critical_since: Option<Instant>,
    calm_since: Option<Instant>,
    last_act: Option<Instant>,
    check: Option<Check>,
    external: bool,
    unload_asked: bool,
    disks: Vec<Disk>,
    disks_low: HashSet<&'static str>,
}

impl Watchdog {
    /// Takes one sample and acts at most once.
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        settings: Settings,
        reader: &mut dyn Reader,
        machine: &mut dyn Machine,
    ) {
        let reserve = settings.reserve_bytes;
        if !settings.enabled || reserve == 0 {
            *self = Self::default();
            return;
        }
        let Some(reading) = reader.read(now) else {
            self.below = 0;
            self.critical_since = None;
            return;
        };
        if let Some(disks) = &reading.disks {
            self.disk_notices(disks, &reading, reader, machine);
        }
        let mut free = reading
            .commit_free_bytes
            .map_or(reading.free_bytes, |commit| reading.free_bytes.min(commit));
        // The pagefile cannot grow, so the commit limit cannot either: pressure, not critical.
        if self
            .disks
            .iter()
            .any(|disk| disk.name == "pagefile" && disk.free_bytes < PAGEFILE_LOW)
        {
            free = free.min(reserve.saturating_sub(1));
        }
        let units = self.sample_units(now, machine);
        self.follow_calm(now, free, reserve);
        self.follow_check(free, reserve, &units, &reading, reader, machine);

        if free >= reserve {
            self.below = 0;
            self.critical_since = None;
            self.unload_asked = false;
            return;
        }
        self.below = self.below.saturating_add(1);
        let critical = free < reserve / 2;
        if critical {
            self.critical_since.get_or_insert(now);
        } else {
            self.critical_since = None;
        }
        let spaced = self
            .last_act
            .is_none_or(|last| now.duration_since(last) >= SPACING);
        if self.below < 2 || !spaced || self.check.is_some() || (self.external && !critical) {
            return;
        }

        if let Some(victim) = self.victim(&units) {
            self.stop(now, victim, free, reserve, &reading, reader, machine);
            return;
        }
        if !self.unload_asked && machine.unload_idle_models() {
            self.unload_asked = true;
            self.last_act = Some(now);
            let message = format!(
                "Low memory: asked for idle models to be unloaded. {}",
                self.readings(free, reserve, &reading, reader)
            );
            machine.report(Report {
                class: Class::Model.as_str(),
                session: None,
                unit: String::new(),
                limit: "system_pressure",
                value: reserve,
                peak: free,
                action: "warned",
                summary: message.clone(),
                message,
            });
            return;
        }
        let model = units
            .iter()
            .filter(|unit| unit.class == Class::Model && unit.memory_bytes > MIN_VICTIM)
            .max_by_key(|unit| (self.growth(unit), unit.memory_bytes))
            .cloned();
        match model {
            Some(model) => {
                if self
                    .critical_since
                    .is_some_and(|since| now.duration_since(since) >= MODEL_AFTER)
                {
                    self.stop(now, model, free, reserve, &reading, reader, machine);
                }
            }
            // Nothing of Imperium's is left to stop: the shortage is someone else's.
            None => self.declare_external(free, reserve, &reading, reader, machine),
        }
    }

    fn sample_units(&mut self, now: Instant, machine: &mut dyn Machine) -> Vec<Candidate> {
        let mut units = machine.units();
        let present: HashSet<u64> = units.iter().map(|unit| unit.id).collect();
        self.history.retain(|id, _| present.contains(id));
        self.stopped.retain(|id| present.contains(id));
        units.retain(|unit| !self.stopped.contains(&unit.id));
        for unit in &units {
            let samples = self.history.entry(unit.id).or_default();
            samples.push_back((now, unit.memory_bytes));
            while samples
                .front()
                .is_some_and(|(at, _)| now.duration_since(*at) > GROWTH)
            {
                samples.pop_front();
            }
        }
        units
    }

    /// Memory the unit gained over the last [`GROWTH`].
    fn growth(&self, unit: &Candidate) -> u64 {
        let oldest = self
            .history
            .get(&unit.id)
            .and_then(|samples| samples.front())
            .map_or(unit.memory_bytes, |(_, bytes)| *bytes);
        unit.memory_bytes.saturating_sub(oldest)
    }

    /// The lowest-ranked unit over [`MIN_VICTIM`], and in that rank the fastest-growing, then
    /// the largest.
    fn victim(&self, units: &[Candidate]) -> Option<Candidate> {
        let eligible = || {
            units
                .iter()
                .filter(|unit| unit.memory_bytes > MIN_VICTIM)
                .filter_map(|unit| Some((rank(unit)?, unit)))
        };
        let lowest = eligible().map(|(rank, _)| rank).min()?;
        eligible()
            .filter(|(rank, _)| *rank == lowest)
            .map(|(_, unit)| unit)
            .max_by_key(|unit| (self.growth(unit), unit.memory_bytes))
            .cloned()
    }

    #[allow(clippy::too_many_arguments)]
    fn stop(
        &mut self,
        now: Instant,
        unit: Candidate,
        free: u64,
        reserve: u64,
        reading: &Reading,
        reader: &mut dyn Reader,
        machine: &mut dyn Machine,
    ) {
        machine.stop(unit.id);
        self.stopped.insert(unit.id);
        self.last_act = Some(now);
        self.check = Some(Check {
            free_before: free,
            used: unit.memory_bytes,
            samples: 0,
            best: 0,
        });
        let message = format!(
            "Low memory: stopped {} ({}), which used {}. {}",
            unit_name(unit.class, &unit.label),
            unit.class.as_str(),
            gib(unit.memory_bytes),
            self.readings(free, reserve, reading, reader)
        );
        machine.report(Report {
            class: unit.class.as_str(),
            session: unit.session,
            unit: unit.label,
            limit: "system_pressure",
            value: reserve,
            peak: free,
            action: "stopped",
            summary: message.clone(),
            message,
        });
    }

    fn follow_calm(&mut self, now: Instant, free: u64, reserve: u64) {
        if free <= reserve.saturating_mul(2) {
            self.calm_since = None;
        } else if now.duration_since(*self.calm_since.get_or_insert(now)) >= CALM {
            self.external = false;
        }
    }

    /// Whether the last stop helped: free memory back by at least half of what the unit used
    /// within [`CHECKS`] samples. If not, or if memory is still short with nothing left to stop,
    /// the cause is external.
    fn follow_check(
        &mut self,
        free: u64,
        reserve: u64,
        units: &[Candidate],
        reading: &Reading,
        reader: &mut dyn Reader,
        machine: &mut dyn Machine,
    ) {
        let Some(check) = &mut self.check else {
            return;
        };
        check.samples += 1;
        check.best = check.best.max(free);
        if check.samples < CHECKS {
            return;
        }
        let recovered = check.best >= check.free_before.saturating_add(check.used / 2);
        self.check = None;
        let nothing_left = !units.iter().any(|unit| unit.memory_bytes > MIN_VICTIM);
        if !recovered || (free < reserve && nothing_left) {
            self.declare_external(free, reserve, reading, reader, machine);
        }
    }

    /// Stops acting except when critical, and says so once, naming the largest outsiders.
    fn declare_external(
        &mut self,
        free: u64,
        reserve: u64,
        reading: &Reading,
        reader: &mut dyn Reader,
        machine: &mut dyn Machine,
    ) {
        if self.external {
            return;
        }
        self.external = true;
        let summary = format!(
            "Low memory with a cause outside Imperium: it now acts only if free memory falls \
             below {}. {}",
            gib(reserve / 2),
            self.readings(free, reserve, reading, reader)
        );
        let outsiders: Vec<String> = reader
            .outsiders(OUTSIDERS)
            .iter()
            .map(|p| format!("{} (pid {}, {})", p.name, p.pid, gib(p.memory_bytes)))
            .collect();
        let message = if outsiders.is_empty() {
            summary.clone()
        } else {
            format!(
                "{summary} Largest other programs (nothing was done to them): {}.",
                outsiders.join(", ")
            )
        };
        machine.report(Report {
            class: "system",
            session: None,
            unit: String::new(),
            limit: "system_pressure",
            value: reserve,
            peak: free,
            action: "warned",
            message,
            summary,
        });
    }

    fn disk_notices(
        &mut self,
        disks: &[Disk],
        reading: &Reading,
        reader: &mut dyn Reader,
        machine: &mut dyn Machine,
    ) {
        self.disks = disks.to_vec();
        for disk in disks {
            if disk.free_bytes >= DISK_LOW {
                self.disks_low.remove(disk.name);
                continue;
            }
            if !self.disks_low.insert(disk.name) {
                continue;
            }
            let message = format!(
                "Low disk space on the {} volume: {} free.{}",
                disk.name,
                gib(disk.free_bytes),
                extras(reading, &reader.vram())
            );
            machine.report(Report {
                class: "system",
                session: None,
                unit: String::new(),
                limit: "disk",
                value: DISK_LOW,
                peak: disk.free_bytes,
                action: "warned",
                summary: message.clone(),
                message,
            });
        }
    }

    /// The free memory, the reserve and the other resources a notice carries.
    fn readings(
        &self,
        free: u64,
        reserve: u64,
        reading: &Reading,
        reader: &mut dyn Reader,
    ) -> String {
        let mut text = format!("Free memory {}, reserve {}.", gib(free), gib(reserve));
        for disk in &self.disks {
            text.push_str(&format!(
                " Disk ({}) {} free.",
                disk.name,
                gib(disk.free_bytes)
            ));
        }
        text.push_str(&extras(reading, &reader.vram()));
        text
    }
}

fn extras(reading: &Reading, vram: &[Vram]) -> String {
    let mut text = String::new();
    for gpu in vram {
        text.push_str(&format!(
            " VRAM (GPU {}) {} of {}.",
            gpu.index,
            gib(gpu.used_bytes),
            gib(gpu.total_bytes)
        ));
    }
    if let Some(shmem) = reading.shmem_bytes {
        text.push_str(&format!(" Shared memory (Shmem) {}.", gib(shmem)));
    }
    text
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / GIB as f64)
}

/// The name of a unit for snapshots and notices. Not every label is a command line: an MCP
/// server's is `MCP server <name>: <command>`, the browser's is a phrase and a model's is its
/// id, so the class says how to read it. Anything else is read by [`program`].
fn unit_name(class: Class, label: &str) -> String {
    let fixed = match class {
        Class::Mcp => label
            .strip_prefix("MCP server ")
            .map(|rest| rest.split_once(": ").map_or(rest, |(name, _)| name)),
        Class::Browser => Some("browser"),
        Class::Search => Some("local search"),
        Class::Lookup => Some("reference lookup"),
        // A model registered by file has a path for an id: keep the last part only.
        Class::Model => label.rsplit(['/', '\\']).next(),
        _ => None,
    };
    fixed.map_or_else(|| program(label), shown)
}

/// `name` without control characters, cut to the length a row shows.
fn shown(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_CHARS)
        .collect();
    if name.is_empty() {
        UNNAMED.to_owned()
    } else {
        name
    }
}

/// The program a description starts with, without its folders, arguments or leading
/// `NAME=value` assignments, any of which may hold something private. A quoted program is read
/// to its closing quote. A word that may run on into the following ones (part quoted, escaped,
/// substituted or an unfinished bracket) hides the whole name, as does an assignment's.
fn program(label: &str) -> String {
    let word = program_word(label).unwrap_or(UNNAMED);
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    if name.contains('=') {
        return UNNAMED.to_owned();
    }
    shown(name)
}

/// The whole program word of a description, or `None` where its end cannot be told.
fn program_word(label: &str) -> Option<&str> {
    let mut rest = label.trim_start();
    loop {
        if let Some(quote @ ('"' | '\'')) = rest.chars().next() {
            let (word, after) = rest[1..].split_once(quote)?;
            let ends = after
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || ";&|<>)".contains(c));
            return ends.then_some(word);
        }
        let word = rest.split_whitespace().next()?;
        let quoted = word.contains(['"', '\'', '`']);
        if !word.contains('=') {
            let open = |start, end| word.contains(start) && !word.contains(end);
            let runs_on = quoted
                || word.ends_with('\\')
                || word.contains("$(")
                || open('(', ')')
                || open('{', '}');
            return (!runs_on).then_some(word);
        }
        if quoted || word.contains(['(', '{']) || word.ends_with(['\\', '=']) {
            return None;
        }
        rest = rest[word.len()..].trim_start();
    }
}

static EVENT_LOG: Mutex<VecDeque<WatchdogEvent>> = Mutex::new(VecDeque::new());
static NEXT_EVENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
type Unload = Box<dyn Fn() + Send + Sync>;
static UNLOAD: OnceLock<Unload> = OnceLock::new();

/// The latest events, oldest first.
pub(crate) fn recent_events() -> Vec<WatchdogEvent> {
    EVENT_LOG
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .cloned()
        .collect()
}

fn remember(message: String) {
    let mut log = EVENT_LOG.lock().unwrap_or_else(PoisonError::into_inner);
    log.push_back(WatchdogEvent {
        id: NEXT_EVENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        at_ms: unix_ms(),
        message,
    });
    while log.len() > EVENTS {
        log.pop_front();
    }
}

/// The resource monitor's rows: each unit's memory against its cap.
pub(crate) fn unit_rows(state: &LimitsState) -> Vec<UnitUsage> {
    state
        .live_units()
        .into_iter()
        .map(|unit| UnitUsage {
            class: unit.class.as_str().to_owned(),
            name: unit_name(unit.class, &unit.label),
            session_id: unit.session,
            memory_bytes: unit.usage.memory_bytes,
            memory_cap_bytes: unit.memory_cap_bytes,
            processes: unit.usage.processes,
            background: unit.background,
            lingering: unit.lingering,
        })
        .collect()
}

/// Gives the watchdog the residency controller. Only the first call counts.
pub(crate) fn connect_models(supervisor: &Arc<Supervisor>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let supervisor: Weak<Supervisor> = Arc::downgrade(supervisor);
    let _ = UNLOAD.set(Box::new(move || {
        if let Some(supervisor) = supervisor.upgrade() {
            runtime.spawn(async move { supervisor.unload_idle_now(Duration::ZERO).await });
        }
    }));
}

/// The daemon's units, models and clients.
struct Daemon {
    state: Arc<LimitsState>,
}

impl Machine for Daemon {
    fn units(&mut self) -> Vec<Candidate> {
        self.state
            .live_units()
            .into_iter()
            .map(|unit| Candidate {
                id: unit.id,
                class: unit.class,
                session: unit.session,
                label: unit.label,
                memory_bytes: unit.usage.memory_bytes,
                background: unit.background,
                lingering: unit.lingering,
            })
            .collect()
    }

    fn stop(&mut self, id: u64) {
        self.state.stop_unit(id);
    }

    fn unload_idle_models(&mut self) -> bool {
        let Some(unload) = UNLOAD.get() else {
            return false;
        };
        unload();
        true
    }

    fn report(&mut self, report: Report) {
        remember(report.summary);
        self.state.notice(LimitNotice {
            session_id: report.session,
            agent_id: None,
            class: report.class,
            unit: report.unit,
            limit: report.limit,
            value: report.value,
            peak: report.peak,
            action: report.action,
            setting: "limits.watchdog.reserve_mb".to_owned(),
            message: report.message,
        });
    }
}

/// This machine, read through `sysinfo`.
struct SystemReader {
    system: System,
    data_dir: PathBuf,
    gpus: Option<SystemProbe>,
    disks_read: Option<Instant>,
}

impl SystemReader {
    fn disks(&self) -> Vec<Disk> {
        let mut volumes = vec![
            ("data", self.data_dir.clone()),
            ("temporary", std::env::temp_dir()),
        ];
        // Windows keeps the pagefile on the system drive unless it was moved.
        if cfg!(windows)
            && let Some(drive) = std::env::var_os("SystemDrive")
        {
            let mut root = drive;
            root.push("\\");
            volumes.push(("pagefile", PathBuf::from(root)));
        }
        volumes
            .into_iter()
            .filter_map(|(name, path)| {
                Some(Disk {
                    name,
                    free_bytes: imperium_local::hardware::free_bytes_at(&path)?,
                })
            })
            .collect()
    }
}

/// `Shmem` in bytes from `/proc/meminfo`'s text.
fn shmem(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|line| line.starts_with("Shmem:"))?;
    line.split_whitespace()
        .nth(1)?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

impl Reader for SystemReader {
    fn read(&mut self, now: Instant) -> Option<Reading> {
        self.system.refresh_memory();
        // A failed query reads as zero, which must not stop anything.
        let free_bytes = self.system.available_memory();
        if self.system.total_memory() == 0 || free_bytes == 0 {
            return None;
        }
        // Windows: swap is the commit limit and charge beyond physical memory, so what is free
        // of it is the commit still available only once the charge exceeds physical memory.
        let commit_free_bytes =
            (cfg!(windows) && self.system.used_swap() > 0).then(|| self.system.free_swap());
        let due = self
            .disks_read
            .is_none_or(|last| now.duration_since(last) >= DISK_EVERY);
        let disks = due.then(|| {
            self.disks_read = Some(now);
            self.disks()
        });
        Some(Reading {
            free_bytes,
            commit_free_bytes,
            shmem_bytes: cfg!(target_os = "linux")
                .then(|| std::fs::read_to_string("/proc/meminfo").ok())
                .flatten()
                .and_then(|text| shmem(&text)),
            disks,
        })
    }

    fn vram(&mut self) -> Vec<Vram> {
        self.gpus
            .get_or_insert_with(SystemProbe::new)
            .sample(&[])
            .gpus
            .into_iter()
            .map(|gpu| Vram {
                index: gpu.index,
                used_bytes: gpu.vram_used_bytes,
                total_bytes: gpu.vram_total_bytes,
            })
            .collect()
    }

    fn outsiders(&mut self, count: usize) -> Vec<Outsider> {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        let processes = self.system.processes();
        let daemon = Pid::from_u32(std::process::id());
        // The daemon and everything under it is Imperium's.
        let ours = |mut pid: Pid| {
            for _ in 0..64 {
                if pid == daemon {
                    return true;
                }
                match processes.get(&pid).and_then(sysinfo::Process::parent) {
                    Some(parent) => pid = parent,
                    None => return false,
                }
            }
            false
        };
        let mut others: Vec<Outsider> = processes
            .iter()
            .filter(|(pid, process)| process.thread_kind().is_none() && !ours(**pid))
            .map(|(pid, process)| Outsider {
                name: program(&process.name().to_string_lossy().replace(' ', "_")),
                pid: pid.as_u32(),
                memory_bytes: process.memory(),
            })
            .filter(|process| !process.name.starts_with("imperium"))
            .collect();
        others.sort_by_key(|process| std::cmp::Reverse(process.memory_bytes));
        others.truncate(count);
        others
    }
}

/// Starts the watchdog's own thread for the daemon's life. It takes no lock a session holds.
pub(crate) fn start(state: Arc<LimitsState>) {
    let started = std::thread::Builder::new()
        .name("imperium-watchdog".to_owned())
        .spawn(move || {
            let system = match System::new() {
                Ok(system) => system,
                Err(error) => {
                    tracing::warn!(%error, "resource caps: the low-memory watchdog could not start");
                    return;
                }
            };
            let mut reader = SystemReader {
                system,
                data_dir: state.data_dir(),
                gpus: None,
                disks_read: None,
            };
            let mut daemon = Daemon {
                state: Arc::clone(&state),
            };
            let mut watchdog = Watchdog::default();
            loop {
                let settings = Settings::from(&state.effective());
                watchdog.tick(Instant::now(), settings, &mut reader, &mut daemon);
                let near =
                    reader.system.available_memory() < settings.reserve_bytes.saturating_mul(2);
                std::thread::sleep(Duration::from_millis(if near { 250 } else { 1000 }));
            }
        });
    if let Err(error) = started {
        tracing::warn!(%error, "resource caps: the low-memory watchdog could not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESERVE: u64 = 4 * GIB;

    #[derive(Default)]
    struct Fake {
        free: u64,
        shmem: Option<u64>,
        disks: Option<Vec<Disk>>,
    }

    impl Reader for Fake {
        fn read(&mut self, _now: Instant) -> Option<Reading> {
            Some(Reading {
                free_bytes: self.free,
                commit_free_bytes: None,
                shmem_bytes: self.shmem,
                disks: self.disks.take(),
            })
        }

        fn vram(&mut self) -> Vec<Vram> {
            vec![Vram {
                index: 0,
                used_bytes: 6 * GIB,
                total_bytes: 8 * GIB,
            }]
        }

        fn outsiders(&mut self, _count: usize) -> Vec<Outsider> {
            vec![Outsider {
                name: "other-editor".into(),
                pid: 42,
                memory_bytes: 9 * GIB,
            }]
        }
    }

    #[derive(Default)]
    struct Units {
        units: Vec<Candidate>,
        stopped: Vec<u64>,
        unloads: u32,
        reports: Vec<Report>,
    }

    impl Machine for Units {
        fn units(&mut self) -> Vec<Candidate> {
            self.units.clone()
        }

        fn stop(&mut self, id: u64) {
            self.stopped.push(id);
            self.units.retain(|unit| unit.id != id);
        }

        fn unload_idle_models(&mut self) -> bool {
            self.unloads += 1;
            true
        }

        fn report(&mut self, report: Report) {
            self.reports.push(report);
        }
    }

    fn unit(id: u64, class: Class, gib: u64) -> Candidate {
        Candidate {
            id,
            class,
            session: None,
            label: format!("SECRET=1 /usr/bin/tool{id} --flag"),
            memory_bytes: gib * GIB,
            background: false,
            lingering: false,
        }
    }

    const ON: Settings = Settings {
        enabled: true,
        reserve_bytes: RESERVE,
    };

    /// Samples every half second; `free(n)` is the reading of sample `n`.
    struct Run {
        start: Instant,
        sample: u32,
        watchdog: Watchdog,
        reader: Fake,
        machine: Units,
    }

    impl Run {
        fn new(units: Vec<Candidate>) -> Self {
            Self {
                start: Instant::now(),
                sample: 0,
                watchdog: Watchdog::default(),
                reader: Fake::default(),
                machine: Units {
                    units,
                    ..Units::default()
                },
            }
        }

        fn tick(&mut self, free: u64) {
            self.reader.free = free;
            let now = self.start + Duration::from_millis(500) * self.sample;
            self.sample += 1;
            self.watchdog
                .tick(now, ON, &mut self.reader, &mut self.machine);
        }

        fn ticks(&mut self, count: u32, free: u64) {
            for _ in 0..count {
                self.tick(free);
            }
        }
    }

    #[test]
    fn the_lowest_value_unit_stops_on_the_second_sample_below_the_reserve() {
        let mut run = Run::new(vec![unit(1, Class::Command, 8), unit(2, Class::Browser, 1)]);
        run.tick(3 * GIB);
        assert!(run.machine.stopped.is_empty(), "one sample is not enough");
        run.tick(3 * GIB);
        assert_eq!(run.machine.stopped, [2]);
        let report = &run.machine.reports[0];
        assert_eq!(
            (report.limit, report.action),
            ("system_pressure", "stopped")
        );
        assert!(!report.message.contains("SECRET"), "{}", report.message);
        // A browser is named by what it is, not by its command line.
        assert!(
            report.message.contains("stopped browser (browser)"),
            "{}",
            report.message
        );
    }

    #[test]
    fn victims_go_in_the_order_of_their_value() {
        let mut background = unit(3, Class::Command, 1);
        background.background = true;
        let mut lingering = unit(2, Class::Command, 1);
        lingering.lingering = true;
        let mut run = Run::new(vec![
            unit(5, Class::Command, 9),
            unit(4, Class::Script, 1),
            background,
            lingering,
            unit(1, Class::Internal, 1),
        ]);
        for _ in 0..40 {
            // Each stop gives back half of what the unit used, which counts as help, and
            // memory stays short until the last one.
            let freed: u64 = run
                .machine
                .stopped
                .iter()
                .map(|id| if *id == 5 { 9 * GIB / 2 } else { GIB / 2 })
                .sum();
            run.tick(GIB + freed);
        }
        assert_eq!(run.machine.stopped, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_capped_terminal_stops_with_the_commands_after_scripts() {
        let mut run = Run::new(vec![
            unit(1, Class::Terminal, 2),
            unit(2, Class::Script, 1),
            unit(3, Class::Mcp, 1),
        ]);
        for _ in 0..40 {
            let freed = run.machine.stopped.len() as u64 * GIB / 2;
            run.tick(GIB + freed);
        }
        assert_eq!(run.machine.stopped, [3, 2, 1]);
    }

    #[test]
    fn the_fastest_growing_unit_of_a_group_goes_first_then_the_largest() {
        let mut run = Run::new(vec![
            unit(1, Class::Mcp, 6),
            unit(2, Class::Hook, 1),
            unit(3, Class::Mcp, 2),
        ]);
        run.ticks(4, 10 * GIB);
        run.machine.units[1].memory_bytes = 3 * GIB;
        run.ticks(2, 3 * GIB);
        assert_eq!(run.machine.stopped, [2], "it grew the most");

        let mut run = Run::new(vec![unit(1, Class::Mcp, 2), unit(2, Class::Mcp, 6)]);
        run.ticks(2, 3 * GIB);
        assert_eq!(run.machine.stopped, [2], "neither grows: the largest");
    }

    #[test]
    fn a_stop_that_does_not_help_means_an_external_cause() {
        let mut run = Run::new(vec![unit(1, Class::Internal, 2), unit(2, Class::Mcp, 2)]);
        run.ticks(30, 3 * GIB);
        assert_eq!(run.machine.stopped, [1], "no more stops below the reserve");
        let external: Vec<_> = run
            .machine
            .reports
            .iter()
            .filter(|r| r.class == "system")
            .collect();
        assert_eq!(external.len(), 1, "said once");
        assert!(external[0].message.contains("other-editor"));
        assert!(!external[0].summary.contains("other-editor"));

        run.ticks(1, GIB);
        assert_eq!(run.machine.stopped, [1, 2], "critical still acts");
    }

    #[test]
    fn calm_for_a_minute_forgets_the_external_cause() {
        let mut run = Run::new(vec![unit(1, Class::Internal, 2), unit(2, Class::Mcp, 2)]);
        run.ticks(10, 3 * GIB);
        assert!(run.watchdog.external);
        run.ticks(121, 9 * GIB);
        assert!(!run.watchdog.external);
        run.ticks(2, 3 * GIB);
        assert_eq!(run.machine.stopped, [1, 2]);
    }

    #[test]
    fn a_busy_model_is_stopped_only_when_nothing_else_is_left_and_memory_stays_critical() {
        let mut run = Run::new(vec![unit(1, Class::Model, 8), unit(2, Class::Internal, 1)]);
        run.ticks(2, GIB);
        assert_eq!(run.machine.stopped, [2]);
        run.ticks(6, GIB);
        assert_eq!(run.machine.unloads, 1, "idle models are asked for first");
        assert_eq!(run.machine.stopped, [2]);
        run.ticks(10, GIB);
        assert_eq!(run.machine.stopped, [2, 1]);

        let mut run = Run::new(vec![unit(1, Class::Model, 8)]);
        run.ticks(40, 3 * GIB);
        assert!(run.machine.stopped.is_empty(), "above half the reserve");
    }

    #[test]
    fn notices_carry_the_vram_disk_and_shared_memory_readings() {
        let mut run = Run::new(vec![unit(1, Class::Internal, 1)]);
        run.reader.shmem = Some(5 * GIB);
        run.reader.disks = Some(vec![Disk {
            name: "data",
            free_bytes: GIB,
        }]);
        run.ticks(2, 3 * GIB);
        let [disk, stop] = &run.machine.reports[..] else {
            panic!("{:?}", run.machine.reports);
        };
        assert_eq!((disk.limit, disk.action), ("disk", "warned"));
        for text in [&stop.message, &stop.summary] {
            assert!(text.contains("VRAM (GPU 0) 6.0 GiB of 8.0 GiB"), "{text}");
            assert!(text.contains("Disk (data) 1.0 GiB free"), "{text}");
            assert!(text.contains("Shared memory (Shmem) 5.0 GiB"), "{text}");
        }
    }

    #[test]
    fn a_full_pagefile_volume_is_memory_pressure() {
        let mut run = Run::new(vec![unit(1, Class::Internal, 1)]);
        run.reader.disks = Some(vec![Disk {
            name: "pagefile",
            free_bytes: GIB / 2,
        }]);
        run.ticks(2, 20 * GIB);
        assert_eq!(run.machine.stopped, [1]);
    }

    #[test]
    fn warn_mode_still_acts_and_only_its_own_switch_stops_it() {
        let mut limits = imperium_config::LimitsSettings {
            mode: imperium_config::LimitMode::Warn,
            ..Default::default()
        };
        let settings = Settings::from(&limits.effective(64 * GIB));
        assert!(settings.enabled);
        let mut run = Run::new(vec![unit(1, Class::Internal, 1)]);
        for n in 0..2 {
            run.reader.free = GIB;
            let now = run.start + Duration::from_secs(n);
            run.watchdog
                .tick(now, settings, &mut run.reader, &mut run.machine);
        }
        assert_eq!(run.machine.stopped, [1]);

        limits.watchdog.enabled = false;
        let off = Settings::from(&limits.effective(64 * GIB));
        let mut run = Run::new(vec![unit(1, Class::Internal, 1)]);
        for n in 0..5 {
            let now = run.start + Duration::from_secs(n);
            run.watchdog
                .tick(now, off, &mut run.reader, &mut run.machine);
        }
        assert!(run.machine.stopped.is_empty());
    }

    #[test]
    fn the_program_name_leaves_out_folders_arguments_and_assignments() {
        assert_eq!(program("A=b C=d \"/opt/x/cargo\" build"), "cargo");
        assert_eq!(program(r"C:\tools\node.exe server.js"), "node.exe");
        assert_eq!(program(""), "a process");
        for (label, name) in [
            (r#""C:\Users\Jane Doe\tools\run.exe" x"#, "run.exe"),
            (
                r#""C:\Program Files\nodejs\node.exe" server.js"#,
                "node.exe",
            ),
            ("A=b '/home/jane doe/run' x", "run"),
            (r#""${CLAUDE_PLUGIN_ROOT}/check.sh" --x"#, "check.sh"),
            ("${CLAUDE_PLUGIN_ROOT}/check.sh", "check.sh"),
        ] {
            assert_eq!(program(label), name, "{label}");
        }
        for label in [
            "TOKEN=\"abc def\" ./run",
            "TOKEN='abc def' ./run",
            "TOKEN=abc\\ def ./run",
            "TOKEN=$(cat secret file) ./run",
            "TOKEN=`cat secret` ./run",
            "TOKEN=${OTHER:-abc def} ./run",
            "KEYS=(abc def) ./run",
            "$env:TOKEN= 'abc def'; ./run",
            "\"/home/jane doe/run x",
            "\"/home/jane doe\"/bin/run",
            "/home/\"jane doe\"/run",
            "/home/jane\\ doe/run",
            "$(/home/jane doe/find)/run",
            "${ROOT:-/home/jane doe}/run",
            "(/home/jane doe/run)",
            "\"TOKEN=abc def\" ./run",
        ] {
            assert_eq!(program(label), "a process", "{label}");
        }
        for (class, label, name) in [
            (Class::Mcp, "MCP server files: npx -y server", "files"),
            (Class::Mcp, "MCP server my notes: TOKEN=abc run", "my notes"),
            (Class::Mcp, "MCP server a\u{7}b: run", "ab"),
            (Class::Browser, "the browser", "browser"),
            (Class::Search, "local search", "local search"),
            (Class::Lookup, "MCP server lookup: run", "reference lookup"),
            (Class::Model, "org/model-GGUF", "model-GGUF"),
            (
                Class::Model,
                r"C:\Users\Jane Doe\my model.gguf",
                "my model.gguf",
            ),
            // Only the class that writes a fixed form is read as one.
            (Class::Command, "MCP server files: npx", "MCP"),
        ] {
            assert_eq!(unit_name(class, label), name, "{label}");
        }
        assert_eq!(unit_name(Class::Mcp, &"n".repeat(60)), "n".repeat(60)[..40]);
        assert_eq!(shmem("MemFree: 1 kB\nShmem:  2048 kB\n"), Some(2048 * 1024));
    }
}
