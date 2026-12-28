//! The machine-wide hardware leases other programs share (Hardware-Lock's ledger), as scheduled
//! runs see them; `scheduler.hardware_lock` says whether they are read and taken.
//!
//! - **Reading.** `<root>/v2/leases/*/lease.json` (version 2) and the external holder records of
//!   other programs in `<root>/v2/external`. A live claim on the GPU or its memory holds back a
//!   run on a local model; a live exclusive lease holds back every run. What cannot be read, or
//!   has a version this does not know, counts as no lease and is logged once.
//! - **Taking.** While a scheduled run holds a local model the daemon keeps one external holder
//!   record of its own for GPU compute (the memory is [`crate::runtime_lock`]'s record). It is
//!   the only thing written here: nothing under `v2/leases` is ever touched.
//!
//! With no lock folder there is no lease, silently. Every name read is another program's text: it
//! is only shown, cut and without control characters.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use imperium_config::HardwareLockMode;
use serde_json::Value;

use super::lock;
use crate::runtime_lock::{START_SLACK_MS, identity, now_ms, root_from_env};

/// How far a heartbeat may be from now, either way, for its lease to be live.
const HEARTBEAT_MS: u64 = 120_000;
/// A longer record is not one of the ledger's.
const RECORD_BYTES: u64 = 64 * 1024;
const HOLDER_CHARS: usize = 80;
/// The GPU compute a scheduled run holding a local model asks for, in load units of 100.
const GPU_LOAD: u32 = 50;

#[derive(Debug)]
pub(crate) struct Lease {
    root: Option<PathBuf>,
    warned: AtomicBool,
    /// The runs that share the one record.
    holds: Mutex<u32>,
    /// The workflow agents that each add their own share to it. Locked after `holds`.
    agents: Mutex<u32>,
    identify: fn(u32) -> Option<(String, u64)>,
    now: fn() -> u64,
}

/// A share of the daemon's GPU record; the last one dropped removes it.
pub(super) struct Held<'a>(&'a Lease);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut holds = lock(&self.0.holds);
        *holds = holds.saturating_sub(1);
        if *holds == 0 {
            self.0.settle(0);
        }
    }
}

/// One workflow agent's share of the GPU, given back when it is dropped.
#[derive(Debug)]
pub(crate) struct AgentLease(Arc<Lease>);

impl Drop for AgentLease {
    fn drop(&mut self) {
        let holds = lock(&self.0.holds);
        let mut agents = lock(&self.0.agents);
        *agents = agents.saturating_sub(1);
        drop(agents);
        self.0.settle(*holds);
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if *lock(&self.holds) > 0 || *lock(&self.agents) > 0 {
            self.remove();
        }
    }
}

impl Lease {
    pub(crate) fn from_env() -> Self {
        Lease::new(root_from_env(), identity, now_ms)
    }

    pub(super) fn new(
        root: Option<PathBuf>,
        identify: fn(u32) -> Option<(String, u64)>,
        now: fn() -> u64,
    ) -> Self {
        Lease {
            root,
            warned: AtomicBool::new(false),
            holds: Mutex::new(0),
            agents: Mutex::new(0),
            identify,
            now,
        }
    }

    /// The lock folder, when there is one.
    fn folder(&self) -> Option<&Path> {
        self.root.as_deref().filter(|root| root.is_dir())
    }

    /// Who holds what a run would need, if anyone does. `local` is whether it uses a local model.
    pub(super) fn busy(&self, mode: HardwareLockMode, local: bool) -> Option<String> {
        if mode == HardwareLockMode::Off {
            return None;
        }
        let v2 = self.folder()?.join("v2");
        let leases = self.entries(&v2.join("leases")).into_iter();
        leases
            .filter_map(|dir| self.lease(&dir.join("lease.json"), local))
            .chain(
                self.entries(&v2.join("external"))
                    .into_iter()
                    .filter_map(|file| self.external(&file, local)),
            )
            .next()
    }

    fn entries(&self, folder: &Path) -> Vec<PathBuf> {
        match std::fs::read_dir(folder) {
            Ok(entries) => {
                let mut paths: Vec<PathBuf> =
                    entries.filter_map(Result::ok).map(|e| e.path()).collect();
                paths.sort();
                paths
            }
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    self.warn(&error.to_string());
                }
                Vec::new()
            }
        }
    }

    fn warn(&self, why: &str) {
        if !self.warned.swap(true, Ordering::Relaxed) {
            tracing::warn!(%why, "the hardware lease ledger cannot be read; counting no lease");
        }
    }

    /// The record at `path` if it has `version`. A missing file is a lease that just ended.
    fn record(&self, path: &Path, version: u64) -> Option<Value> {
        let text = std::fs::metadata(path).and_then(|meta| {
            if meta.len() > RECORD_BYTES {
                return Err(std::io::Error::other("a record is too long"));
            }
            std::fs::read_to_string(path)
        });
        let text = match text {
            Ok(text) => text,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    self.warn(&error.to_string());
                }
                return None;
            }
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(record) if record["v"].as_u64() == Some(version) => Some(record),
            _ => {
                self.warn("a record is unreadable or of an unknown version");
                None
            }
        }
    }

    fn lease(&self, path: &Path, local: bool) -> Option<String> {
        let record = self.live_lease(path)?;
        (exclusive(&record) || local && claims_gpu(&record["amounts"])).then(|| holder(&record))
    }

    /// A lease of the ledger, while its heartbeat (and booking) is current.
    fn live_lease(&self, path: &Path) -> Option<Value> {
        let record = self.record(path, 2)?;
        let now = (self.now)();
        let heartbeat = record["heartbeatAt"].as_u64()?;
        if now.abs_diff(heartbeat) > HEARTBEAT_MS {
            return None;
        }
        if record["kind"] == "reservation" && now > record["reservedUntil"].as_u64().unwrap_or(0) {
            return None;
        }
        Some(record)
    }

    /// Another program's external holder record, while its process runs.
    fn external(&self, path: &Path, local: bool) -> Option<String> {
        if !local {
            return None;
        }
        let record = self.live_external(path)?;
        claims_gpu(&record["amounts"]).then(|| holder(&record))
    }

    fn live_external(&self, path: &Path) -> Option<Value> {
        let name = path.file_name()?.to_str()?;
        if !name.ends_with(".json") || name.starts_with("imperium-") {
            return None;
        }
        let record = self.record(path, 1)?;
        let pid = u32::try_from(record["pid"].as_u64()?).ok()?;
        let (image, started) = (self.identify)(pid)?;
        let same = record["image"].as_str().is_none_or(|name| name == image)
            && record["procStartedAt"]
                .as_u64()
                .is_none_or(|at| at.abs_diff(started) <= START_SLACK_MS);
        same.then_some(record)
    }

    /// Takes one workflow agent's share of GPU compute, if what others and this daemon claim
    /// leaves room; else says who holds it. `None` when nothing is counted: leases are off, or
    /// there is no lock folder. `read` counts this daemon's own agents and writes nothing.
    pub(crate) fn agent(
        self: &Arc<Self>,
        mode: HardwareLockMode,
    ) -> Result<Option<AgentLease>, String> {
        if mode == HardwareLockMode::Off {
            return Ok(None);
        }
        let Some(v2) = self.folder().map(|root| root.join("v2")) else {
            return Ok(None);
        };
        let holds = lock(&self.holds);
        let mut agents = lock(&self.agents);
        let others: Vec<Value> = self
            .entries(&v2.join("leases"))
            .iter()
            .filter_map(|dir| self.live_lease(&dir.join("lease.json")))
            .chain(
                self.entries(&v2.join("external"))
                    .iter()
                    .filter_map(|file| self.live_external(file)),
            )
            .collect();
        if let Some(record) = others.iter().find(|record| exclusive(record)) {
            return Err(holder(record));
        }
        let claimed: f64 = others
            .iter()
            .map(|record| gpu_load(&record["amounts"]))
            .sum();
        let ours = f64::from(GPU_LOAD) * f64::from(u32::from(*holds > 0) + *agents);
        if claimed + ours + f64::from(GPU_LOAD) > 100.0 {
            return Err(others
                .iter()
                .find(|record| gpu_load(&record["amounts"]) > 0.0)
                .map_or_else(|| "other Imperium runs".to_string(), holder));
        }
        *agents += 1;
        drop(agents);
        self.settle(*holds);
        Ok(Some(AgentLease(Arc::clone(self))))
    }

    /// Writes the daemon's one record for what it holds now, or removes it. The caller holds
    /// `holds` and passes its value.
    fn settle(&self, holds: u32) {
        let shares = u32::from(holds > 0) + *lock(&self.agents);
        if shares == 0 {
            self.remove();
        } else if let Err(error) = self.write(shares) {
            tracing::warn!(%error, "could not record the hardware lease");
        }
    }

    /// Takes a share of the GPU record for a run, when the mode and the run call for one.
    pub(super) fn hold(&self, mode: HardwareLockMode, local: bool) -> Option<Held<'_>> {
        let takes = matches!(mode, HardwareLockMode::Auto | HardwareLockMode::Lease);
        if !takes || !local {
            return None;
        }
        self.folder()?;
        let mut holds = lock(&self.holds);
        if *holds == 0
            && let Err(error) = self.write(1 + *lock(&self.agents))
        {
            tracing::warn!(%error, "could not record the scheduled run's hardware lease");
            return None;
        }
        *holds += 1;
        Some(Held(self))
    }

    fn path(&self) -> Option<PathBuf> {
        let folder = self.root.as_ref()?.join("v2").join("external");
        Some(folder.join(format!("imperium-sched-{}.json", std::process::id())))
    }

    fn write(&self, shares: u32) -> std::io::Result<()> {
        let pid = std::process::id();
        let gone = || std::io::Error::other("this process cannot be read");
        let (image, started) = (self.identify)(pid).ok_or_else(gone)?;
        let path = self.path().ok_or_else(gone)?;
        let folder = path.parent().ok_or_else(gone)?;
        std::fs::create_dir_all(folder)?;
        let record = serde_json::json!({
            "v": 1,
            "id": format!("imperium-sched-{pid}"),
            "pid": pid,
            "hardware": "imperium scheduled run",
            "reason": "a scheduled run on a local model",
            "amounts": { "gpu": GPU_LOAD.saturating_mul(shares).min(100) },
            "acquiredAt": (self.now)(),
            "image": image,
            "procStartedAt": started,
        });
        // Not named `imperium-*`, which the runtime's clean-up may remove while it is written.
        let temp = folder.join(format!(".sched-{pid}.tmp"));
        std::fs::write(&temp, record.to_string())?;
        std::fs::rename(&temp, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }

    fn remove(&self) {
        if let Some(path) = self.path()
            && let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not remove the scheduled run's hardware lease");
        }
    }
}

fn exclusive(record: &Value) -> bool {
    record["exclusive"]
        .as_array()
        .is_some_and(|ids| !ids.is_empty())
}

/// The GPU compute `amounts` claims of the first GPU, in load units of 100.
fn gpu_load(amounts: &Value) -> f64 {
    amounts.as_object().map_or(0.0, |amounts| {
        amounts
            .iter()
            .filter(|(id, _)| matches!(id.as_str(), "gpu" | "gpu-0"))
            .map(|(_, amount)| amount.as_f64().unwrap_or(100.0).max(0.0))
            .sum()
    })
}

/// Whether `amounts` claims GPU compute or memory, of all GPUs or one.
fn claims_gpu(amounts: &Value) -> bool {
    amounts.as_object().is_some_and(|amounts| {
        amounts.iter().any(|(id, amount)| {
            let kind = id.split_once('-').map_or(id.as_str(), |(kind, _)| kind);
            matches!(kind, "gpu" | "vram") && amount.as_f64().is_some_and(|n| n > 0.0)
        })
    })
}

fn holder(record: &Value) -> String {
    let name: String = record["hardware"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(HOLDER_CHARS)
        .collect();
    if name.trim().is_empty() {
        "another program".to_string()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HardwareLockMode::{Auto, Off, Read};

    /// The fixtures' reference clock.
    fn clock() -> u64 {
        1_700_000_100_000
    }

    fn process(_: u32) -> Option<(String, u64)> {
        Some(("tool.exe".into(), 1_000))
    }

    fn fixture(name: &str) -> String {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lease-v2");
        std::fs::read_to_string(folder.join(name)).expect("fixture")
    }

    fn ledger(records: &[&str]) -> (tempfile::TempDir, Lease) {
        let root = tempfile::tempdir().unwrap();
        for (index, text) in records.iter().enumerate() {
            let dir = root.path().join(format!("v2/leases/{index}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("lease.json"), text).unwrap();
        }
        let lease = Lease::new(Some(root.path().into()), process, clock);
        (root, lease)
    }

    fn own_record(root: &Path) -> PathBuf {
        root.join("v2/external")
            .join(format!("imperium-sched-{}.json", std::process::id()))
    }

    #[test]
    fn the_fixtures_are_read_as_the_contract_says() {
        let busy = |name: &str, local| ledger(&[&fixture(name)]).1.busy(Read, local);
        assert_eq!(
            busy("exclusive.json", false).as_deref(),
            Some("gpu profiling")
        );
        for name in [
            "weighted.json",
            "reservation.json",
            "stale.json",
            "unknown-version.json",
        ] {
            assert_eq!(busy(name, true), None, "{name}");
        }
        let gpu = fixture("weighted.json").replace("\"cpu\": 4", "\"gpu-1\": 4");
        assert_eq!(
            ledger(&[&gpu]).1.busy(Auto, true).as_deref(),
            Some("compile")
        );
        assert_eq!(ledger(&[&gpu]).1.busy(Auto, false), None);
        let old = fixture("stale.json").replace("\"cpu\": 4", "\"vram\": 4");
        assert_eq!(ledger(&[&old]).1.busy(Auto, true), None);
        let booked = fixture("reservation.json").replace("\"cpu\": 4", "\"vram\": 4");
        assert!(ledger(&[&booked]).1.busy(Read, true).is_some());
        let over = booked.replace("1700000120000", "1700000099999");
        assert_eq!(ledger(&[&over]).1.busy(Read, true), None);
        assert_eq!(ledger(&["not json", "{}"]).1.busy(Read, true), None);
    }

    #[test]
    fn another_programs_live_holder_counts_and_ours_does_not() {
        let (root, lease) = ledger(&[]);
        let folder = root.path().join("v2/external");
        std::fs::create_dir_all(&folder).unwrap();
        let record = r#"{"v":1,"pid":7,"hardware":"trainer","amounts":{"vram":100},
            "image":"tool.exe","procStartedAt":1000}"#;
        std::fs::write(folder.join("imperium-7.json"), record).unwrap();
        assert_eq!(lease.busy(Read, true), None);
        std::fs::write(folder.join("trainer-7.json"), record).unwrap();
        assert_eq!(lease.busy(Read, true).as_deref(), Some("trainer"));
        assert_eq!(lease.busy(Off, true), None);
    }

    #[test]
    fn auto_takes_for_a_local_model_and_only_reads_otherwise() {
        let (root, lease) = ledger(&[]);
        assert!(lease.hold(Auto, false).is_none());
        assert!(lease.hold(Read, true).is_none());
        assert!(lease.hold(Off, true).is_none());
        assert!(!own_record(root.path()).exists());
        let first = lease.hold(Auto, true).expect("taken");
        let second = lease.hold(Auto, true).expect("shared");
        let text = std::fs::read_to_string(own_record(root.path())).unwrap();
        assert!(text.contains(r#""gpu":50"#) && !text.contains("vram"));
        assert!(!root.path().join("v2/leases").exists());
        drop(first);
        assert!(own_record(root.path()).exists());
        drop(second);
        assert!(!own_record(root.path()).exists());
    }

    #[tokio::test]
    async fn a_killed_run_leaves_no_record() {
        let (root, lease) = ledger(&[]);
        let lease = std::sync::Arc::new(lease);
        let held = lease.clone();
        let run = tokio::spawn(async move {
            let _held = held.hold(Auto, true);
            std::future::pending::<()>().await;
        });
        while !own_record(root.path()).exists() {
            tokio::task::yield_now().await;
        }
        run.abort();
        let _ = run.await;
        assert!(!own_record(root.path()).exists());
    }

    #[tokio::test]
    async fn two_agents_fit_an_idle_gpu_and_a_third_never_does() {
        let (root, lease) = ledger(&[]);
        let lease = Arc::new(lease);
        let first = lease.agent(Auto).expect("room").expect("taken");
        let _second = lease.agent(Auto).expect("room").expect("taken");
        assert!(lease.agent(Auto).is_err());
        drop(first);
        let again = lease.agent(HardwareLockMode::Lease).expect("room");
        let held = lease.clone();
        // Killing a run's task drops what it held; nothing of the run is left.
        let run = tokio::spawn(async move {
            let _again = again;
            let _held = held;
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        run.abort();
        let _ = run.await;
        drop(_second);
        assert!(!own_record(root.path()).exists());
    }

    #[test]
    fn an_agent_is_refused_by_another_holder_and_off_or_no_ledger_counts_nothing() {
        let gpu = fixture("weighted.json").replace("\"cpu\": 4", "\"gpu\": 80");
        let (root, lease) = ledger(&[&gpu]);
        let lease = Arc::new(lease);
        assert_eq!(lease.agent(Auto).unwrap_err(), "compile");
        assert!(lease.agent(Off).expect("off").is_none());
        assert!(!own_record(root.path()).exists());
        let none = Arc::new(Lease::new(Some(root.path().join("absent")), process, clock));
        assert!(none.agent(Auto).expect("no ledger").is_none());
        let (_root, garbled) = ledger(&["not json"]);
        assert!(Arc::new(garbled).agent(Auto).expect("unreadable").is_some());
    }

    #[test]
    fn no_lock_folder_is_no_lease() {
        let root = tempfile::tempdir().unwrap();
        let lease = Lease::new(Some(root.path().join("absent")), process, clock);
        assert_eq!(lease.busy(Auto, true), None);
        assert!(lease.hold(Auto, true).is_none());
        assert!(!root.path().join("absent").exists());
    }
}
