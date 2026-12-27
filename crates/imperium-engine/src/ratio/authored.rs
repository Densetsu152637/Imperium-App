//! Harness packages a model writes during a session (RatioHost stage 10): the session's authored
//! area, and the harness that `run_harness` names in it or among the offered packages.
//!
//! **Writing.** [`AuthoredStore::write`] keeps each source as a new version of
//! `authored:session/<name>` in `<journal>.harnesses/`, checks it under Ratio's authored rules (no
//! trust site in its closure, no `@turn`, only untrusted parameters) and gives its closure hash. A
//! package with errors is kept with its diagnostics and does not run. Nothing runs here.
//!
//! **Naming.** An authored package's source is where the registry holds it, never what its text
//! says, and it is reached only as `authored:session/<name>`: a bare name is `std`, then `user`.
//!
//! What runs, and with which authority, is `harness/called.rs`; what the user let run with the
//! caller's own is `authored/approval.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ::ratio::authored::{MAX_AUTHORED_BYTES, check_authored, validate};
use ::ratio::frame::FrameOrigin;
use ::ratio::interp::Entry;
use ::ratio::names::Area;
use ::ratio::{
    Labels, Limits, MemoryRegistry, PackageId, PackageName, Prepared, RelPath, Source, StdRegistry,
    Value,
};
use serde::{Deserialize, Serialize};

use super::{Program, lock};

mod approval;

use approval::Approvals;
pub(crate) use approval::Authority;

/// The tool that stores a version of an authored package.
pub(crate) const WRITE_HARNESS: &str = "write_harness";
/// The tool that runs a harness of an authored or offered package.
pub(crate) const RUN_HARNESS: &str = "run_harness";

/// The words Imperium writes right before a closure hash in text: in a run's result, in the
/// reply to `write_harness` and in the approval question. A closure hash is a digest of source
/// that an export may redact, and a changed import gives one that no event field holds, so the
/// export finds it in text by these words ([`CLOSURE_LEADS`]). Text that names one takes its
/// words from here.
pub(crate) const CLOSURE_IN_RESULT: &str = "closure ";
pub(crate) const CLOSURE_IN_REPLY: &str = "Its closure is ";
pub(crate) const CLOSURE_IN_QUESTION: &str = "Closure: ";
/// All of them, for the export (`imperium-core`, `export/redaction/digests.rs`).
pub const CLOSURE_LEADS: [&str; 3] = [CLOSURE_IN_RESULT, CLOSURE_IN_REPLY, CLOSURE_IN_QUESTION];

/// The most names a session's area holds, and versions of one name (Ratio chapter 07).
const MAX_NAMES: usize = 16;
const MAX_VERSIONS: usize = 32;
/// The most bytes of source a session's area holds, over every version.
const MAX_AREA_BYTES: usize = 4 * 1024 * 1024;
/// The longest description of a version, in bytes.
const MAX_DESCRIPTION_BYTES: usize = 1024;
/// The most diagnostics told of one check, and the longest one, in characters.
const MAX_DIAGNOSTICS: usize = 20;
const MAX_DIAGNOSTIC_CHARS: usize = 400;
/// The largest file of a version: its source and description as JSON, which writes one byte as
/// at most six, and the fields around them.
const MAX_FILE_BYTES: u64 = 6 * (MAX_AUTHORED_BYTES + MAX_DESCRIPTION_BYTES) as u64 + 4096;

/// Where each turn's declared versions are kept, a name no package can have.
const PINS: &str = ".declared";

/// The prefix of the session's area.
const AREA_PREFIX: &str = "authored:session/";
const AREA: Source = Source::Authored(Area::Session);

/// The folder a session's authored packages are kept in, beside its journal.
pub fn harnesses_dir(journal: &Path) -> PathBuf {
    journal.with_extension(crate::spill::HARNESSES_EXT)
}

/// Lets a session's root agent write and run harnesses (`ratio.authored`).
#[derive(Debug, Clone)]
pub struct AuthoredConfig {
    /// The most one contained run may spend.
    pub budget: imperium_config::RatioContainedBudget,
    /// The interpreter's limits for a run (`ratio.limits`).
    pub limits: Limits,
    /// What the user's configuration says of the tools providers run by themselves: a contained
    /// run on a hosted model needs it to say there are none.
    pub provider_tools: imperium_config::ProviderTools,
}

/// One version of a package, as its file holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Version {
    /// The agent that wrote it.
    agent: String,
    description: String,
    source: String,
}

/// Each package's versions, oldest first: version 1 is the first.
type Packages = BTreeMap<String, Vec<Version>>;

/// What [`AuthoredStore::write`] stored and found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Written {
    /// `authored:session/<name>`.
    pub(crate) name: String,
    pub(crate) version: u32,
    /// `None` when the package has errors and so does not run.
    pub(crate) closure_hash: Option<String>,
    /// The authored packages it imports, with the version of each (`authored:session/tally@2`).
    pub(crate) imports: Vec<String>,
    /// The checker's findings, which may quote the model's text.
    pub(crate) diagnostics: Vec<String>,
    /// Each public harness: its name, and why a model may not run it, if so.
    pub(crate) harnesses: Vec<(String, Result<(), String>)>,
}

/// A session's authored packages.
#[derive(Debug)]
pub(crate) struct AuthoredStore {
    pub(crate) config: AuthoredConfig,
    dir: PathBuf,
    /// Read from the folder at the first use, so a resumed session has them again.
    packages: Mutex<Option<Packages>>,
    /// The versions the user let run with the caller's own authority. Not kept on disk: a resumed
    /// session asks again.
    pub(crate) approvals: Approvals,
    /// How many runs made calls of their own, which numbers them.
    runs: AtomicU64,
}

impl AuthoredStore {
    pub(crate) fn new(config: AuthoredConfig, journal: &Path) -> AuthoredStore {
        AuthoredStore {
            config,
            dir: harnesses_dir(journal),
            packages: Mutex::new(None),
            approvals: Approvals::default(),
            runs: AtomicU64::new(0),
        }
    }

    /// The number of the next run that makes calls of its own, from 1.
    pub(crate) fn next_run(&self) -> u64 {
        self.runs.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Stores `source` as the next version of `authored:session/<name>` and checks it.
    ///
    /// # Errors
    ///
    /// A name or size Ratio refuses, a full area, or a file that cannot be read or written: then
    /// nothing is stored.
    pub(crate) fn write(
        &self,
        agent: &str,
        name: &str,
        source: &str,
        description: &str,
    ) -> Result<Written, String> {
        let package = validate(name, source).map_err(|e| e.to_string())?;
        if description.len() > MAX_DESCRIPTION_BYTES {
            return Err(format!(
                "a description holds at most {MAX_DESCRIPTION_BYTES} bytes"
            ));
        }
        self.with(|packages| {
            let versions = packages.get(name).map_or(0, Vec::len);
            if versions >= MAX_VERSIONS {
                return Err(format!(
                    "`{name}` has {MAX_VERSIONS} versions, the most one name may have"
                ));
            }
            if versions == 0 {
                if packages.len() >= MAX_NAMES {
                    return Err(format!(
                        "this session has {MAX_NAMES} authored packages, the most it may have; \
                         write a new version of one of them"
                    ));
                }
                // One folder on a file system that ignores case.
                if let Some(other) = packages.keys().find(|k| k.eq_ignore_ascii_case(name)) {
                    return Err(format!("the name differs from `{other}` only in its case"));
                }
            }
            let held: usize = packages.values().flatten().map(|v| v.source.len()).sum();
            if held + source.len() > MAX_AREA_BYTES {
                return Err(format!(
                    "this session's authored packages would hold more than {MAX_AREA_BYTES} bytes"
                ));
            }
            let version = Version {
                agent: agent.to_owned(),
                description: description.to_owned(),
                source: source.to_owned(),
            };
            self.save(name, versions + 1, &version)?;
            packages.entry(name.to_owned()).or_default().push(version);
            Ok(written(packages, &package))
        })
    }

    /// Every authored package without errors, at its newest version, for `meta.harness`. The
    /// versions are kept for turn `turn`; a resumed turn takes the ones it kept.
    pub(super) fn declarable(
        &self,
        turn: i64,
        resumed: bool,
    ) -> Result<Vec<(String, ::ratio::Loaded)>, String> {
        let kept = self.dir.join(PINS).join(format!("{turn}.json"));
        let pins: Option<BTreeMap<String, usize>> = match resumed {
            true if kept.is_file() && !crate::spill::is_link(&kept) => {
                let text = std::fs::read(&kept).map_err(|e| e.to_string());
                Some(
                    text.and_then(|t| serde_json::from_slice(&t).map_err(|e| e.to_string()))
                        .map_err(|why| format!("the turn's declared versions are lost: {why}"))?,
                )
            }
            // Nothing was declared before the interruption, so nothing is now.
            true => Some(BTreeMap::new()),
            false => None,
        };
        let (found, versions) = self.with(|packages| {
            let mut packages = packages.clone();
            if let Some(pins) = &pins {
                packages.retain(|name, versions| {
                    versions.truncate(pins.get(name).copied().unwrap_or(0));
                    !versions.is_empty()
                });
            }
            let mut found = Vec::new();
            let mut versions = BTreeMap::new();
            for (name, held) in &packages {
                let checked = checked(&packages, &PackageName::parse(name)?);
                if checked.program.is_some() {
                    found.push((format!("{AREA_PREFIX}{name}"), checked.loaded));
                    versions.insert(name.clone(), held.len());
                }
            }
            Ok((found, versions))
        })?;
        if pins.is_none() && !versions.is_empty() {
            let failed =
                |e: std::io::Error| format!("the declared versions could not be kept: {e}");
            std::fs::create_dir_all(self.dir.join(PINS)).map_err(failed)?;
            let text = serde_json::to_vec(&versions).map_err(|e| failed(e.into()))?;
            std::fs::write(&kept, text).map_err(failed)?;
        }
        Ok(found)
    }

    /// The newest version of the package `rest` names (`vote`, or `vote.judge` for its harness
    /// `judge`), checked and ready to run.
    fn callee(&self, rest: &str) -> Result<Callee, String> {
        self.with(|packages| {
            let Some((name, harness)) = split(rest)
                .into_iter()
                .find(|(package, _)| packages.contains_key(*package))
            else {
                let have: Vec<&str> = packages.keys().map(String::as_str).collect();
                return Err(if have.is_empty() {
                    format!("this session has no authored package; write one with {WRITE_HARNESS}")
                } else {
                    format!(
                        "no authored package has that name; this session has: {}",
                        have.join(", ")
                    )
                });
            };
            let package = PackageName::parse(name)?;
            let check = checked(packages, &package);
            let (Some(closure_hash), Some(program)) = (check.closure_hash_hex(), &check.program)
            else {
                return Err(format!(
                    "{} has errors, so it does not run: {}",
                    check.name,
                    bounded(check.diagnostics()).join("; ")
                ));
            };
            let prepared = ::ratio::prepare(program).map_err(|e| format!("{}: {e}", check.name))?;
            Ok(Callee {
                version: Some(version_of(packages, name)),
                can: Some(check.summary.describe()),
                sources: sources(packages, &check),
                package: check.name,
                harness: harness.map(str::to_owned),
                closure_hash,
                prepared,
            })
        })
    }

    /// Runs `work` on the packages, read from the folder the first time.
    fn with<T>(&self, work: impl FnOnce(&mut Packages) -> Result<T, String>) -> Result<T, String> {
        let mut slot = lock(&self.packages);
        if slot.is_none() {
            *slot = Some(self.read()?);
        }
        work(slot.get_or_insert_default())
    }

    /// The packages the folder holds. What cannot be read refuses the whole area: a version left
    /// out would run an older one in its place.
    fn read(&self) -> Result<Packages, String> {
        let mut packages = Packages::new();
        if crate::spill::is_link(&self.dir) {
            return Err("the session's folder of authored packages is a link".to_owned());
        }
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(packages),
            Err(error) => {
                return Err(format!(
                    "the session's authored packages cannot be read: {error}"
                ));
            }
        };
        for entry in entries.flatten() {
            let folder = entry.file_name();
            let Some(name) = folder
                .to_str()
                .filter(|name| PackageName::parse(name).is_ok())
            else {
                continue;
            };
            if crate::spill::is_link(&entry.path()) || packages.len() >= MAX_NAMES {
                return Err(format!(
                    "the authored package `{name}` is not one this session wrote"
                ));
            }
            let mut versions = Vec::new();
            for number in 1..=MAX_VERSIONS {
                let path = self.path(name, number);
                match read_version(&path) {
                    Ok(Some(version)) => versions.push(version),
                    Ok(None) => break,
                    Err(why) => {
                        return Err(format!(
                            "version {number} of the authored package `{name}` cannot be read: \
                             {why}"
                        ));
                    }
                }
            }
            if !versions.is_empty() {
                packages.insert(name.to_owned(), versions);
            }
        }
        Ok(packages)
    }

    fn path(&self, name: &str, number: usize) -> PathBuf {
        self.dir.join(name).join(format!("{number}.json"))
    }

    /// Writes a version beside its place and moves it there, so a crash leaves no half of one.
    fn save(&self, name: &str, number: usize, version: &Version) -> Result<(), String> {
        let path = self.path(name, number);
        let folder = self.dir.join(name);
        let failed = |error: std::io::Error| format!("the harness could not be stored: {error}");
        std::fs::create_dir_all(&folder).map_err(failed)?;
        if crate::spill::is_link(&self.dir) || crate::spill::is_link(&folder) {
            return Err("the harness could not be stored: its folder is a link".to_owned());
        }
        let text = serde_json::to_vec(version).map_err(|e| failed(e.into()))?;
        let part = path.with_extension("part");
        std::fs::write(&part, text).map_err(failed)?;
        std::fs::rename(&part, &path).map_err(failed)
    }
}

/// The version in the file at `path`; `None` when there is no file.
fn read_version(path: &Path) -> Result<Option<Version>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err("it is not a file this session wrote".to_owned());
    }
    let text = std::fs::read(path).map_err(|e| e.to_string())?;
    let version: Version = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
    if version.source.len() > MAX_AUTHORED_BYTES {
        return Err("its source is too large".to_owned());
    }
    Ok(Some(version))
}

fn entry_file() -> RelPath {
    RelPath::parse("main.ratio").expect("a relative path")
}

/// `package` checked with the newest version of every package of the area.
fn checked(packages: &Packages, package: &PackageName) -> ::ratio::authored::AuthoredCheck {
    let mut registry = MemoryRegistry::new();
    for (name, versions) in packages {
        if let (Ok(name), Some(newest)) = (PackageName::parse(name), versions.last()) {
            let id = PackageId::new(AREA, name);
            registry.set_entry(&id, entry_file());
            registry.add_file(&id, entry_file(), newest.source.as_bytes().to_vec());
        }
    }
    check_authored(&registry, &StdRegistry::embedded(), Area::Session, package)
}

/// What storing the newest version of `package` found.
fn written(packages: &Packages, package: &PackageName) -> Written {
    let check = checked(packages, package);
    let imports = closure_of(&check)
        .into_iter()
        .filter(|name| *name != package.as_str())
        .map(|name| versioned(packages, name))
        .collect();
    Written {
        name: check.name.clone(),
        version: version_of(packages, package.as_str()),
        closure_hash: check.closure_hash_hex(),
        imports,
        diagnostics: bounded(check.diagnostics()),
        harnesses: check
            .offers
            .into_iter()
            .map(|offer| (offer.name, offer.runnable_by_models))
            .collect(),
    }
}

/// The version of the newest source of `name`: how many there are.
fn version_of(packages: &Packages, name: &str) -> u32 {
    u32::try_from(packages.get(name).map_or(0, Vec::len)).unwrap_or(u32::MAX)
}

/// `name` with its newest version: `authored:session/tally@2`.
fn versioned(packages: &Packages, name: &str) -> String {
    format!("{AREA_PREFIX}{name}@{}", version_of(packages, name))
}

/// The names of the area's packages that the checked one is made of, itself included, sorted.
fn closure_of(check: &::ratio::authored::AuthoredCheck) -> BTreeSet<&str> {
    let modules = check.loaded.modules.iter();
    modules
        .map(|module| &module.package)
        .filter(|id| id.source == AREA)
        .map(|id| id.name.as_str())
        .collect()
}

/// The source of every package of the area that the checked one is made of, by its name and
/// version.
fn sources(packages: &Packages, check: &::ratio::authored::AuthoredCheck) -> Vec<(String, String)> {
    closure_of(check)
        .into_iter()
        .filter_map(|name| {
            let newest = packages.get(name)?.last()?;
            Some((versioned(packages, name), newest.source.clone()))
        })
        .collect()
}

/// The first diagnostics, each shortened.
fn bounded(diagnostics: Vec<String>) -> Vec<String> {
    diagnostics
        .into_iter()
        .take(MAX_DIAGNOSTICS)
        .map(|text| imperium_api::truncate_chars(&text, MAX_DIAGNOSTIC_CHARS))
        .collect()
}

/// What `name` may mean: a package, else (a harness's name has no dot) a package and its harness.
fn split(name: &str) -> Vec<(&str, Option<&str>)> {
    let mut readings = vec![(name, None)];
    if let Some((package, harness)) = name.rsplit_once('.') {
        readings.push((package, Some(harness)));
    }
    readings
}

/// A package `run_harness` named, and the harness of it, when it named one.
pub(crate) struct Callee {
    /// The qualified name (`authored:session/vote`, `std:debate`).
    pub(crate) package: String,
    harness: Option<String>,
    pub(crate) closure_hash: String,
    /// An authored package's version; an offered one has none here.
    pub(crate) version: Option<u32>,
    /// What an authored package's closure may do, as Ratio's checker says it.
    pub(crate) can: Option<String>,
    /// The source of every authored package of the closure, by its name and version.
    pub(crate) sources: Vec<(String, String)>,
    pub(crate) prepared: Arc<Prepared>,
}

/// A harness ready to start: its arguments are decoded, each one untrusted.
pub(crate) struct Started {
    /// `<package>.<harness>`.
    pub(crate) name: String,
    pub(crate) prepared: Arc<Prepared>,
    pub(crate) entry: Entry,
    pub(crate) origin: FrameOrigin,
    pub(crate) arguments: Vec<Value>,
}

/// The package `name` names: one of the session's authored area by its qualified name, else what
/// `offered` answers for a package the user offers to models.
///
/// # Errors
///
/// No such package, one with errors, or why `offered` refuses it.
pub(crate) fn callee(
    store: &AuthoredStore,
    offered: impl Fn(&str) -> Result<Program, String>,
    name: &str,
) -> Result<Callee, String> {
    let name = name.trim();
    if let Some(rest) = name.strip_prefix("authored:") {
        let rest = rest.strip_prefix("session/").unwrap_or(rest);
        if rest.contains('/') {
            return Err(format!(
                "only this session's authored packages run: {AREA_PREFIX}<name>"
            ));
        }
        return store.callee(rest);
    }
    let mut refused = None;
    for (package, harness) in split(name) {
        match offered(package) {
            Ok(program) => {
                return Ok(Callee {
                    version: None,
                    can: None,
                    sources: Vec::new(),
                    package: program.name,
                    harness: harness.map(str::to_owned),
                    closure_hash: program.closure_hash,
                    prepared: program.prepared,
                });
            }
            // What was wrong with the name as given, not with a shorter reading of it.
            Err(why) => refused = refused.or(Some(why)),
        }
    }
    Err(refused.unwrap_or_else(|| "no harness was named".to_owned()))
}

impl Callee {
    /// The harness to run with `arguments`, a JSON object, whatever the package's source: each
    /// argument is decoded through its parameter's type as untrusted.
    ///
    /// # Errors
    ///
    /// No such harness, or several with none named; one that a model may not run (private, an
    /// entry, or with a parameter that holds trusted text), by its name; or arguments that do not
    /// fit.
    pub(crate) fn start(&self, arguments: &str, heap: u64) -> Result<Started, String> {
        let (name, entry, origin) = self.chosen()?;
        let name = format!("{}.{name}", self.package);
        ::ratio::offerable(&self.prepared, entry).map_err(|e| format!("{name} is {e}"))?;
        let arguments =
            ::ratio::decode_arguments(&self.prepared, entry, arguments, Labels::NONE, heap)
                .map_err(|e| format!("{name} did not run: {e}"))?;
        Ok(Started {
            name,
            prepared: Arc::clone(&self.prepared),
            entry,
            origin,
            arguments,
        })
    }

    fn chosen(&self) -> Result<(String, Entry, FrameOrigin), String> {
        let mut all = self.harnesses();
        let own = self.package.rsplit(['/', ':', '.']).next();
        let runnable = |(_, entry, _): &(String, Entry, FrameOrigin)| {
            ::ratio::offerable(&self.prepared, *entry).is_ok()
        };
        let names = {
            let names: Vec<&str> = all
                .iter()
                .filter(|harness| runnable(harness))
                .map(|(name, ..)| name.as_str())
                .collect();
            if names.is_empty() {
                "it has none a model may run".to_owned()
            } else {
                format!("a model may run: {}", names.join(", "))
            }
        };
        match &self.harness {
            Some(wanted) => all.retain(|(name, ..)| name == wanted),
            None => {
                all.retain(runnable);
                if all.len() > 1 {
                    all.retain(|(name, ..)| Some(name.as_str()) == own);
                }
            }
        }
        if all.len() > 1 {
            return Err(format!(
                "{} has more than one harness of that name",
                self.package
            ));
        }
        all.pop().ok_or_else(|| match &self.harness {
            Some(_) => format!("{} has no harness of that name; {names}", self.package),
            None => format!("name a harness of {} too; {names}", self.package),
        })
    }

    /// The package's own harnesses (an imported package's are not its), each with the origin its
    /// frame carries when it is started as an entry.
    fn harnesses(&self) -> Vec<(String, Entry, FrameOrigin)> {
        self.prepared
            .loaded()
            .harnesses
            .into_iter()
            .filter_map(|origin| match origin {
                FrameOrigin::Harness {
                    package,
                    entry_hash,
                    key,
                } if *package == *self.package => {
                    let (path, name) = key.rsplit_once("::")?;
                    let entry = self.prepared.find_in(&self.package, path, name)?;
                    Some((
                        name.to_owned(),
                        entry,
                        FrameOrigin::Entry {
                            package,
                            entry_hash,
                            key: Arc::clone(&key),
                        },
                    ))
                }
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
