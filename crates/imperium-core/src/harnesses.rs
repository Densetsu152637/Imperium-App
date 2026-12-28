//! The harness registry: where a Ratio package named by a run
//! comes from, and the trust it has.
//!
//! | Name | Source | Trust |
//! | --- | --- | --- |
//! | `std:<name>` | the pinned `ratio-lang`'s built-in packages | `std` |
//! | `user:<name>` | `<config>/harnesses/<name>/`, else the package this build ships from `harnesses/` | `user` |
//! | a bare name | `std`, then `user` | as found |
//! | `plugin:<plugin>/<name>` | `harnesses/<name>/` of an enabled, approved plugin ([`Sources`]) | `plugin` |
//! | `project:<name>` | `.imperium/harnesses/<name>/` of a project in `ratio.trusted_projects` ([`Sources`]) | `project` |
//! | `pack:<pack>/<name>` | a workflow pack's `ratio.packages`, once approved ([`pack`]) | `pack` |
//! | a path ending `.ratio` | the file's own folder, the file its entry | `user` under `<config>/harnesses/`, else `project` |
//!
//! A path is judged on its canonical form, so `<config>/harnesses/../x.ratio` is outside the
//! folder. Links are refused by one rule everywhere: `<config>/harnesses` itself when it is a
//! link, the file and its folder, any folder on the path given that resolves into
//! `<config>/harnesses`, and every component of every file a package reads (the registry's
//! duties of Ratio's `Registry` trait). A package reads only its entry file and what that imports,
//! through the loader, once, and is compiled from what was read. Authored packages are the
//! engine's (`imperium_engine::ratio`, the session's own area): no name resolves to one here. A
//! plugin's or a project's package is found only through [`Sources`], which the daemon fills with what it has already vetted (a plugin the
//! load-time gate let through, a project folder in `ratio.trusted_projects`); a name that
//! `Sources` does not cover resolves to nothing, whatever is on disk.
//!
//! One registry serves every `user:` package at once ([`UserRegistry`]), so a package loaded by
//! path or from `<config>/harnesses/` can import another `user:` package (the user's own folder
//! first, then the shipped one).
//!
//! **Selection** ([`select`], RatioHost D8): what `--harness`, `--profile`, `session.create`'s
//! `harness`, `set_harness` and `harness.select` name is a harness profile, a package or a
//! file. A bare name is a profile when one has that name (the user's `<config>/agents/`, then the
//! built-in profiles named after the shipped packages), else a package (`std`, then `user`); a
//! qualified name is a package; a path ending `.ratio` is a package of its own root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_extensions::AgentDef;

use imperium_engine::ratio::lang::{
    MemoryRegistry, PackageId, PackageName, Registry, RegistryError, RelPath, Source,
};
use imperium_engine::ratio::{Program, compile};

pub mod pack;

/// The packages this build ships: `(package, file, source)`, from `harnesses/` at build time.
const SHIPPED: &[(&str, &str, &str)] = include!(concat!(env!("OUT_DIR"), "/shipped_harnesses.rs"));

/// A package ready to run, and where it came from.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub program: Program,
    /// `std`, `user (shipped)`, `user` or `project`.
    pub source: String,
    /// The folder or file it was read from; `None` for a built-in or shipped package.
    pub path: Option<PathBuf>,
}

/// Where plugins' and projects' packages may be read from. The daemon builds it from what it
/// already vetted: the plugins its load-time gate lets through (enabled, approved, pinned by
/// content hash) and the project folder, when it is in `ratio.trusted_projects`. A plugin or
/// project it does not list has no packages, whatever is on disk.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    /// Plugin name (the manifest's) to the plugin's folder.
    plugins: BTreeMap<String, PathBuf>,
    /// The project folder whose `.imperium/harnesses/` loads.
    project: Option<PathBuf>,
    /// The workflow packs' packages, and what the user approved of them.
    packs: Vec<pack::PackSource>,
    approvals: pack::Approvals,
}

impl Sources {
    /// No plugin and no project: only `std:` and `user:` packages.
    pub fn none() -> Sources {
        Sources::default()
    }

    /// Adds approved plugins: `(manifest name, folder)`.
    #[must_use]
    pub fn with_plugins(mut self, plugins: impl IntoIterator<Item = (String, PathBuf)>) -> Sources {
        self.plugins.extend(plugins);
        self
    }

    /// Adds workflow packs' packages; one runs only at a hash in `approvals`.
    #[must_use]
    pub fn with_packs(
        mut self,
        packs: impl IntoIterator<Item = pack::PackSource>,
        approvals: pack::Approvals,
    ) -> Sources {
        self.packs.extend(packs);
        self.approvals = approvals;
        self
    }

    /// Adds `project_dir`'s harnesses when it is one of `trusted` (`ratio.trusted_projects`, the
    /// user's own configuration), compared as the same folder whatever its spelling. An untrusted
    /// folder adds nothing.
    #[must_use]
    pub fn with_project(mut self, project_dir: &Path, trusted: &[PathBuf]) -> Sources {
        let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => a == b,
        };
        if trusted.iter().any(|t| same(t, project_dir)) {
            self.project = Some(project_dir.to_path_buf());
        }
        self
    }

    /// Every covered source with its label, plugins by name then the project.
    fn sources(&self) -> Vec<(Source, &'static str)> {
        let mut all: Vec<(Source, &'static str)> = self
            .plugins
            .keys()
            .filter_map(|name| {
                imperium_engine::ratio::lang::PluginName::parse(name)
                    .ok()
                    .map(|plugin| (Source::Plugin(plugin), "plugin"))
            })
            .collect();
        if self.project.is_some() {
            all.push((Source::Project, "project"));
        }
        all
    }

    /// Whether a project's harnesses load.
    pub fn project_trusted(&self) -> bool {
        self.project.is_some()
    }

    /// The `harnesses/` folder holding the packages of `source`; `None` when that source is not
    /// one of these (or is not covered).
    fn folder(&self, source: &Source) -> Option<PathBuf> {
        match source {
            Source::Plugin(plugin) => self
                .plugins
                .get(plugin.as_str())
                .map(|root| root.join("harnesses")),
            Source::Project => self
                .project
                .as_ref()
                .map(|root| root.join(".imperium").join("harnesses")),
            _ => None,
        }
    }

    /// The package `name` of `source` on disk: `Ok(None)` when the source is not covered or the
    /// folder holds none of that name; a link anywhere above the package is refused.
    fn package(
        &self,
        source: &Source,
        name: &PackageName,
    ) -> Result<Option<DiskPackage>, RegistryError> {
        let Some(folder) = self.folder(source) else {
            return Ok(None);
        };
        // Neither `harnesses` nor the folder above it (the plugin's folder, or a project's
        // `.imperium`) may be a link: a link would let a package read what its source never held.
        if is_link(&folder) || folder.parent().is_some_and(is_link) {
            return Err(RegistryError::Link);
        }
        let root = folder.join(name.as_str());
        if !root.exists() && !is_link(&root) {
            return Ok(None);
        }
        Ok(Some(DiskPackage {
            id: PackageId::new(source.clone(), name.clone()),
            root,
            entry: RelPath::parse("main.ratio").expect("a relative path"),
        }))
    }
}

/// The names of the packages this build ships.
pub fn shipped() -> Vec<&'static str> {
    let mut names: Vec<&str> = SHIPPED.iter().map(|(p, _, _)| *p).collect();
    names.dedup();
    names
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink() || reparse(&m))
}

#[cfg(windows)]
fn reparse(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn reparse(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Whether the open file has more than one name (a hard link), from its handle.
#[cfg(unix)]
fn hard_linked(_file: &std::fs::File, metadata: &std::fs::Metadata) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(metadata.nlink() > 1)
}

/// Whether the open file has more than one name (a hard link), from its handle
/// (`GetFileInformationByHandle`'s `nNumberOfLinks`).
#[cfg(windows)]
fn hard_linked(file: &std::fs::File, _metadata: &std::fs::Metadata) -> std::io::Result<bool> {
    Ok(imperium_ipc::link_count(file)? > 1)
}

#[cfg(not(any(unix, windows)))]
fn hard_linked(_file: &std::fs::File, _metadata: &std::fs::Metadata) -> std::io::Result<bool> {
    Ok(false)
}

fn package_id(source: Source, name: &str) -> Result<PackageId, String> {
    let name =
        PackageName::parse(name).map_err(|e| format!("`{name}` is not a package name: {e}"))?;
    Ok(PackageId::new(source, name))
}

fn link_refused(path: &Path) -> String {
    format!(
        "{} is a link, which a harness is never loaded through",
        path.display()
    )
}

/// `<config>/harnesses`, refused when it is itself a link (for a `user:` package and a path alike).
fn harness_folder(config_dir: &Path) -> Result<PathBuf, String> {
    let folder = config_dir.join("harnesses");
    if is_link(&folder) {
        return Err(link_refused(&folder));
    }
    Ok(folder)
}

/// Whether the folder open as `dir` holds an entry named exactly `name` (even on a
/// case-insensitive file system), read from the handle.
#[cfg(unix)]
fn holds_exactly(dir: &rustix::fd::OwnedFd, name: &str) -> Result<bool, RegistryError> {
    let mut entries = rustix::fs::Dir::read_from(dir).map_err(|_| RegistryError::Other)?;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(|_| RegistryError::Other)?;
        if entry.file_name().to_bytes() == name.as_bytes() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `components` under `root`, walked by handle: `root` opened without following a link, then
/// each folder with `openat(O_NOFOLLOW | O_DIRECTORY)` on the one before and the file with
/// `openat(O_NOFOLLOW)`, so a link anywhere on the way is refused and nothing is looked up by
/// path again.
#[cfg(unix)]
fn open_beneath(root: &Path, components: &[&str]) -> Result<std::fs::File, RegistryError> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let refused = |error: Errno| match error {
        Errno::NOENT => RegistryError::NotFound,
        Errno::LOOP | Errno::NOTDIR | Errno::MLINK => RegistryError::Link,
        _ => RegistryError::Other,
    };
    let folder = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut dir = rustix::fs::open(root, folder, Mode::empty()).map_err(refused)?;
    let Some((last, folders)) = components.split_last() else {
        return Err(RegistryError::NotFound);
    };
    for component in folders {
        if !holds_exactly(&dir, component)? {
            return Err(RegistryError::NotFound);
        }
        dir = rustix::fs::openat(&dir, *component, folder, Mode::empty()).map_err(refused)?;
    }
    if !holds_exactly(&dir, last)? {
        return Err(RegistryError::NotFound);
    }
    let file = rustix::fs::openat(
        &dir,
        *last,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(refused)?;
    Ok(std::fs::File::from(file))
}

/// The Windows equivalent of the walk by handle: each folder from `root` down is opened as
/// itself (`FILE_FLAG_OPEN_REPARSE_POINT`, so a reparse point is opened, seen and refused rather
/// than followed) and held open without `FILE_SHARE_DELETE` until the file is open, so none of
/// them can be renamed, removed or replaced by a link meanwhile; the file is opened the same way.
#[cfg(windows)]
fn open_beneath(root: &Path, components: &[&str]) -> Result<std::fs::File, RegistryError> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let open = |at: &Path, folder: bool| -> Result<std::fs::File, RegistryError> {
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        if folder {
            // Held without `FILE_SHARE_DELETE`: the folder cannot be renamed or removed.
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        let handle = options.open(at).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => RegistryError::NotFound,
            _ => RegistryError::Other,
        })?;
        let metadata = handle.metadata().map_err(|_| RegistryError::Other)?;
        if crate::plugin_records::is_link(&metadata) || reparse(&metadata) {
            return Err(RegistryError::Link);
        }
        if folder && !metadata.is_dir() {
            return Err(RegistryError::NotFound);
        }
        Ok(handle)
    };
    let mut held = vec![open(root, true)?];
    let mut at = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        // The name on disk must be exactly this one: the folder is held, so its listing is of
        // the folder the walk is in.
        let exact = std::fs::read_dir(&at)
            .map_err(|_| RegistryError::Other)?
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_str() == Some(*component));
        if !exact {
            return Err(RegistryError::NotFound);
        }
        at.push(component);
        if index + 1 == components.len() {
            let file = open(&at, false)?;
            drop(held);
            return Ok(file);
        }
        held.push(open(&at, true)?);
    }
    Err(RegistryError::NotFound)
}

#[cfg(not(any(unix, windows)))]
fn open_beneath(root: &Path, components: &[&str]) -> Result<std::fs::File, RegistryError> {
    let mut at = root.to_path_buf();
    for component in components {
        at.push(component);
        if is_link(&at) {
            return Err(RegistryError::Link);
        }
    }
    crate::plugin_records::open_nofollow(&at).map_err(|_| RegistryError::Link)
}

/// One package on disk, read lazily through Ratio's loader: only its entry file and the files it
/// imports are opened. Each file is reached by handle from the package's root
/// ([`open_beneath`]), refusing links and names that only match case-insensitively, and the
/// file's own handle checked (a regular file, not a reparse point, a single name) and read, up
/// to the loader's limit.
struct DiskPackage {
    id: PackageId,
    root: PathBuf,
    entry: RelPath,
}

impl DiskPackage {
    fn open(&self, path: &RelPath, max_bytes: usize) -> Result<Vec<u8>, RegistryError> {
        if is_link(&self.root) {
            return Err(RegistryError::Link);
        }
        let components: Vec<&str> = path.as_str().split('/').collect();
        // Reached by handle from the package's root, one component at a time, so no folder on
        // the way can be swapped for a link between a check and the open; every check on the
        // file is then made on its own handle, so it cannot be swapped before the read.
        let file = open_beneath(&self.root, &components)?;
        let metadata = file.metadata().map_err(|_| RegistryError::Other)?;
        if crate::plugin_records::is_link(&metadata) {
            return Err(RegistryError::Link);
        }
        if !metadata.is_file() {
            return Err(RegistryError::NotFound);
        }
        if hard_linked(&file, &metadata).map_err(|_| RegistryError::Other)? {
            return Err(RegistryError::Link);
        }
        if metadata.len() > max_bytes as u64 {
            return Err(RegistryError::TooLarge);
        }
        let mut bytes = Vec::new();
        let limit = u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        std::io::Read::read_to_end(&mut std::io::Read::take(file, limit), &mut bytes)
            .map_err(|_| RegistryError::Other)?;
        if bytes.len() > max_bytes {
            return Err(RegistryError::TooLarge);
        }
        Ok(bytes)
    }
}

impl Registry for DiskPackage {
    fn find(&self, source: &Source, name: &PackageName) -> Result<Option<RelPath>, RegistryError> {
        Ok((*source == self.id.source && *name == self.id.name).then(|| self.entry.clone()))
    }

    fn read(
        &self,
        package: &PackageId,
        path: &RelPath,
        max_bytes: usize,
    ) -> Result<Vec<u8>, RegistryError> {
        if *package != self.id {
            return Err(RegistryError::NotFound);
        }
        self.open(path, max_bytes)
    }
}

/// Every package this build ships, as `user:` packages.
fn shipped_registry() -> Result<MemoryRegistry, String> {
    let mut registry = MemoryRegistry::new();
    for name in shipped() {
        let id = package_id(Source::User, name)?;
        for (_, path, source) in SHIPPED.iter().filter(|(p, _, _)| *p == name) {
            let rel = RelPath::parse(path).map_err(|e| format!("{path}: {e:?}"))?;
            registry.add_file(&id, rel, source.as_bytes().to_vec());
        }
        registry.set_entry(
            &id,
            RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?,
        );
    }
    Ok(registry)
}

/// The registry an evaluation builds a candidate from: only `user:` packages take candidates.
pub(crate) struct UserCandidates(pub(crate) PathBuf);

impl imperium_engine::ratio::CandidateTargets for UserCandidates {
    fn registry(
        &self,
        name: &str,
    ) -> Result<Box<dyn imperium_engine::ratio::lang::Registry>, String> {
        if !name.starts_with("user:") {
            return Err(format!("`{name}` takes no candidates"));
        }
        let registry = UserRegistry::new(&self.0, None, &Sources::none())?;
        Ok(Box::new(registry))
    }
}

/// The registry a package is compiled from: the package itself when it is a file of its own
/// root, and every `user:` package, from `<config>/harnesses/<name>/` when the user has that
/// folder, else the one this build ships. A user's folder replaces the shipped package of its
/// name whole: their files are never mixed.
struct UserRegistry {
    folder: PathBuf,
    primary: Option<DiskPackage>,
    shipped: MemoryRegistry,
    sources: Sources,
}

impl UserRegistry {
    fn new(
        config_dir: &Path,
        primary: Option<DiskPackage>,
        sources: &Sources,
    ) -> Result<UserRegistry, String> {
        Ok(UserRegistry {
            folder: config_dir.join("harnesses"),
            primary,
            shipped: shipped_registry()?,
            sources: sources.clone(),
        })
    }

    /// The user's own folder of package `name`, when there is one (or a link where it would be,
    /// which [`DiskPackage::open`] then refuses).
    fn user_folder(&self, name: &PackageName) -> Option<DiskPackage> {
        let root = self.folder.join(name.as_str());
        (root.exists() || is_link(&root) || is_link(&self.folder)).then(|| DiskPackage {
            id: PackageId::new(Source::User, name.clone()),
            root,
            entry: RelPath::parse("main.ratio").expect("a relative path"),
        })
    }
}

impl Registry for UserRegistry {
    fn find(&self, source: &Source, name: &PackageName) -> Result<Option<RelPath>, RegistryError> {
        if let Some(primary) = &self.primary
            && primary.id.source == *source
            && primary.id.name == *name
        {
            return Ok(Some(primary.entry.clone()));
        }
        if matches!(source, Source::Plugin(_) | Source::Project) {
            return Ok(self.sources.package(source, name)?.map(|disk| disk.entry));
        }
        if *source != Source::User {
            return Ok(None);
        }
        match self.user_folder(name) {
            Some(disk) => Ok(Some(disk.entry)),
            None => self.shipped.find(source, name),
        }
    }

    fn read(
        &self,
        package: &PackageId,
        path: &RelPath,
        max_bytes: usize,
    ) -> Result<Vec<u8>, RegistryError> {
        if let Some(primary) = &self.primary
            && primary.id == *package
        {
            return primary.open(path, max_bytes);
        }
        if matches!(package.source, Source::Plugin(_) | Source::Project) {
            return match self.sources.package(&package.source, &package.name)? {
                Some(disk) => disk.open(path, max_bytes),
                None => Err(RegistryError::NotFound),
            };
        }
        if package.source != Source::User {
            return Err(RegistryError::NotFound);
        }
        if is_link(&self.folder) {
            return Err(RegistryError::Link);
        }
        match self.user_folder(&package.name) {
            Some(disk) => disk.open(path, max_bytes),
            None => self.shipped.read(package, path, max_bytes),
        }
    }
}

fn compiled(
    registry: &dyn Registry,
    name: &str,
    source: &str,
    path: Option<PathBuf>,
) -> Result<Resolved, String> {
    let program = compile(registry, name).map_err(|e| e.to_string())?;
    Ok(Resolved {
        program,
        source: source.to_owned(),
        path,
    })
}

/// A `user:` package: the user's folder when it has one, else the shipped package.
fn user_package(
    name: &str,
    config_dir: &Path,
    sources: &Sources,
) -> Result<Option<Resolved>, String> {
    let qualified = format!("user:{name}");
    let package = config_dir.join("harnesses").join(name);
    let registry = UserRegistry::new(config_dir, None, sources)?;
    if package.exists() || is_link(&package) {
        harness_folder(config_dir)?;
        return compiled(&registry, &qualified, "user", Some(package)).map(Some);
    }
    if !shipped().contains(&name) {
        return Ok(None);
    }
    compiled(&registry, &qualified, "user (shipped)", None).map(Some)
}

fn std_package(name: &str) -> Result<Option<Resolved>, String> {
    if !imperium_engine::ratio::lang::std_packages()
        .iter()
        .any(|p| p.name == name)
    {
        return Ok(None);
    }
    compiled(&MemoryRegistry::new(), &format!("std:{name}"), "std", None).map(Some)
}

/// Whether `path` lies in `folder`, lexically or once resolved.
fn within(path: &Path, folder: &Path, real_folder: Option<&Path>) -> bool {
    path.starts_with(folder)
        || real_folder.is_some_and(|real| path.canonicalize().is_ok_and(|p| p.starts_with(real)))
}

/// A package loaded by path: `user` trust only for a file whose canonical path is under
/// `<config>/harnesses/`, `project` trust otherwise; links refused.
fn path_package(path: &Path, config_dir: &Path, sources: &Sources) -> Result<Resolved, String> {
    if !path.is_absolute() {
        return Err(format!(
            "the harness file {} must be given as an absolute path",
            path.display()
        ));
    }
    let folder = config_dir.join("harnesses");
    let real_folder = folder.canonicalize().ok();
    let parent = path.parent().ok_or("a harness file has a folder")?;
    // The file and its folder, and every folder on the path given that lies in (or resolves
    // into) `<config>/harnesses`, the folder itself included.
    if is_link(path) {
        return Err(link_refused(path));
    }
    for ancestor in path.ancestors().skip(1) {
        let inside = ancestor == parent || within(ancestor, &folder, real_folder.as_deref());
        if inside && is_link(ancestor) {
            return Err(link_refused(ancestor));
        }
    }
    let real = path
        .canonicalize()
        .map_err(|e| format!("the harness file {}: {e}", path.display()))?;
    let trusted = real_folder.as_ref().is_some_and(|f| real.starts_with(f));
    if trusted {
        // One rule for a linked `<config>/harnesses`, as for a `user:` package.
        harness_folder(config_dir)?;
    }
    let stem = real
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or("a harness file has a name")?;
    let (source, label) = if trusted {
        (Source::User, "user")
    } else {
        (Source::Project, "project")
    };
    let entry = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let disk = DiskPackage {
        id: package_id(source, &stem)?,
        root: real
            .parent()
            .ok_or("a harness file has a folder")?
            .to_path_buf(),
        entry: RelPath::parse(&entry).map_err(|e| format!("{entry}: {e:?}"))?,
    };
    let registry = UserRegistry::new(config_dir, Some(disk), sources)?;
    compiled(&registry, &format!("{label}:{stem}"), label, Some(real))
}

/// Loads the package of the scorer file `real` (canonical), as a run's suite names it.
///
/// # Errors
///
/// A file whose folder name is no package name, or a package that does not load.
pub(crate) fn load_scorer(
    real: &Path,
    config_dir: &Path,
) -> Result<imperium_engine::ratio::lang::Loaded, String> {
    use imperium_engine::ratio::lang::{Loader, QualifiedName, StdRegistry};
    let stem = real
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or("a scorer file has a name")?;
    let entry = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = match real.parent().and_then(Path::file_name) {
        Some(folder) if stem == "main" => folder.to_string_lossy().into_owned(),
        _ => stem,
    };
    let disk = DiskPackage {
        id: package_id(Source::Project, &stem)?,
        root: real
            .parent()
            .ok_or("a scorer file has a folder")?
            .to_path_buf(),
        entry: RelPath::parse(&entry).map_err(|e| format!("{entry}: {e:?}"))?,
    };
    let registry = UserRegistry::new(config_dir, Some(disk), &Sources::none())?;
    let name = QualifiedName::parse(&format!("project:{stem}"))
        .map_err(|e| format!("the scorer folder's name `{stem}`: {e}"))?;
    let loaded = Loader::new(&registry, &StdRegistry::embedded()).load(&name);
    Ok(loaded)
}

/// Resolves what a run names as its harness: a package or the absolute path of a `.ratio` file.
/// Only `std:` and `user:` packages and files resolve; see [`resolve_in`] for plugins' and
/// projects'.
///
/// # Errors
///
/// As [`resolve_in`].
pub fn resolve(spec: &str, config_dir: &Path) -> Result<Resolved, String> {
    resolve_in(spec, config_dir, &Sources::none())
}

/// [`resolve`], with the plugins' and the project's packages `sources` covers.
///
/// # Errors
///
/// An unknown package, a plugin that is not enabled and approved, a project whose folder is not
/// in `ratio.trusted_projects`, a refused link, or a package that does not compile, with its
/// diagnostics.
pub fn resolve_in(spec: &str, config_dir: &Path, sources: &Sources) -> Result<Resolved, String> {
    let mut resolved = resolve_package(spec, config_dir, sources)?;
    // What `meta.harness` loads of the user's, a plugin's or a trusted project's packages.
    if resolved.program.effects.contains("meta.harness") {
        let registry = UserRegistry::new(config_dir, None, sources)?;
        resolved
            .program
            .declare_from(imperium_engine::ratio::Declarable::new(registry));
    }
    Ok(resolved)
}

fn resolve_package(spec: &str, config_dir: &Path, sources: &Sources) -> Result<Resolved, String> {
    let spec = spec.trim();
    if spec.ends_with(".ratio") {
        return path_package(Path::new(spec), config_dir, sources);
    }
    match spec.split_once(':') {
        Some(("std", name)) => {
            std_package(name)?.ok_or_else(|| format!("no built-in package `std:{name}`"))
        }
        Some(("user", name)) => user_package(name, config_dir, sources)?
            .ok_or_else(|| format!("no package `user:{name}` in your harnesses or Imperium's")),
        Some(("plugin", rest)) => plugin_package(spec, rest, config_dir, sources),
        Some(("pack", rest)) => pack::resolve(spec, rest, sources),
        Some(("project", name)) => project_package(spec, name, config_dir, sources),
        Some((source, _)) => Err(format!(
            "`{spec}`: packages from `{source}` load in a later RatioHost stage; use a `std:`, \
             `user:`, `plugin:` or `project:` package, or a file"
        )),
        None => match std_package(spec)? {
            Some(found) => Ok(found),
            None => user_package(spec, config_dir, sources)?.ok_or_else(|| {
                format!(
                    "no harness `{spec}`: not a built-in package, not in {} and not one Imperium \
                     ships ({})",
                    config_dir.join("harnesses").display(),
                    shipped().join(", ")
                )
            }),
        },
    }
}

/// `plugin:<plugin>/<name>`: a package of an enabled, approved plugin.
fn plugin_package(
    spec: &str,
    rest: &str,
    config_dir: &Path,
    sources: &Sources,
) -> Result<Resolved, String> {
    let (plugin, name) = rest
        .split_once('/')
        .ok_or_else(|| format!("`{spec}` needs the form `plugin:<plugin>/<name>`"))?;
    let source = Source::Plugin(
        imperium_engine::ratio::lang::PluginName::parse(plugin)
            .map_err(|e| format!("`{spec}`: {e}"))?,
    );
    let id = package_id(source.clone(), name)?;
    if sources.folder(&source).is_none() {
        return Err(format!(
            "no package `{spec}`: the plugin {plugin} is not enabled and approved (a plugin with \
             harnesses loads only once you approve it; its name must also be one identifier)"
        ));
    }
    registry_package(config_dir, sources, &id, spec, "plugin")
        .map_err(|e| e.unwrap_or_else(|| format!("no package `{spec}` in the plugin {plugin}")))
}

/// `project:<name>`: a package of a trusted project's `.imperium/harnesses/`.
fn project_package(
    spec: &str,
    name: &str,
    config_dir: &Path,
    sources: &Sources,
) -> Result<Resolved, String> {
    let id = package_id(Source::Project, name)?;
    if !sources.project_trusted() {
        return Err(format!(
            "no package `{spec}`: a project's harnesses load only when its folder is in \
             `ratio.trusted_projects` in your own config.toml"
        ));
    }
    registry_package(config_dir, sources, &id, spec, "project")
        .map_err(|e| e.unwrap_or_else(|| format!("no package `{spec}` in this project")))
}

/// Compiles `id` through the registry. `Err(None)` when the source has no such package.
fn registry_package(
    config_dir: &Path,
    sources: &Sources,
    id: &PackageId,
    spec: &str,
    label: &str,
) -> Result<Resolved, Option<String>> {
    let registry = UserRegistry::new(config_dir, None, sources).map_err(Some)?;
    match registry.find(&id.source, &id.name) {
        Ok(Some(_)) => {}
        Ok(None) => return Err(None),
        Err(RegistryError::Link) => {
            return Err(Some(format!(
                "`{spec}` is reached through a link, which a harness is never loaded through"
            )));
        }
        Err(_) => return Err(Some(format!("`{spec}` could not be read"))),
    }
    let folder = sources
        .folder(&id.source)
        .map(|folder| folder.join(id.name.as_str()));
    compiled(&registry, spec, label, folder).map_err(Some)
}

/// `ratio.limits` as the interpreter's limits, clamped to Ratio's maxima.
pub fn limits(settings: &imperium_config::RatioLimits) -> imperium_engine::ratio::lang::Limits {
    imperium_engine::ratio::lang::Limits {
        steps: settings.steps,
        heap: settings.heap_mb.saturating_mul(1024 * 1024),
        call_depth: u32::try_from(settings.call_depth).unwrap_or(u32::MAX),
    }
    .clamped()
}

/// What a selection names: the native loop, or a package with what its profile adds.
#[derive(Debug, Clone)]
pub enum Choice {
    Native {
        /// The profile that chose it, when one did.
        profile: Option<String>,
        /// That profile's file, whose `model`, `tools` and body apply to the session's root
        /// (RatioHost D8: they keep their meaning).
        agent: Option<Box<AgentDef>>,
    },
    Ratio(Box<Selection>),
}

impl Choice {
    /// The profile's file when one was selected: what the session's root takes its model,
    /// tools and instructions from.
    pub fn agent(&self) -> Option<&AgentDef> {
        match self {
            Choice::Native { agent, .. } => agent.as_deref(),
            Choice::Ratio(selection) => selection.agent.as_ref(),
        }
    }
}

/// A selected package, pinned: the compiled program is what runs until the user selects again.
#[derive(Debug, Clone)]
pub struct Selection {
    pub resolved: Resolved,
    /// The harness profile the name was, when it was one.
    pub profile: Option<String>,
    /// Where that profile came from (`user`, `builtin`, `plugin:<name>`, `project`).
    pub profile_origin: Option<String>,
    /// The profile's file (its `model`, `tools` and body apply to the root).
    pub agent: Option<AgentDef>,
    /// `[harness.settings]` for this agent: the user's own, with the profile's
    /// `harness_settings` merged in for the package when the profile is the user's or built in.
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    /// What to tell the user (a plugin or project profile's settings that were ignored).
    pub notices: Vec<String>,
}

/// The profiles a bare name can be: the user's own (`<config>/agents/`), any others the caller
/// found (plugins', a trusted project's), then the built-in ones named after the shipped
/// packages; the first of a name wins.
///
/// The names of the built-in profiles are reserved for harness profiles: an agent file of such
/// a name with no `harness` of its own (a plain subagent) is left out, with a notice, so it
/// cannot turn `--harness consul` into a native run. It stays a subagent for `spawn_agent`; a
/// file that does name a `harness` replaces the built-in profile as the plan says.
pub fn profiles(config_dir: &Path, others: &[AgentDef]) -> (Vec<AgentDef>, Vec<String>) {
    let (user, mut notices) =
        imperium_extensions::agents::discover(&[imperium_extensions::AgentFolder::new(
            config_dir.join("agents"),
            "user",
        )]);
    let reserved = shipped();
    let mut all: Vec<AgentDef> = Vec::new();
    let builtin = imperium_extensions::builtin_profiles(&reserved);
    for agent in user
        .into_iter()
        .chain(others.iter().cloned())
        .chain(builtin)
    {
        if agent.harness.is_none() && reserved.contains(&agent.name.as_str()) {
            notices.push(format!(
                "the agent {} ({}) was not used as a harness profile: `{}` names a built-in \
                 harness profile, and a plain agent file cannot replace it; rename the file or \
                 give it a `harness`",
                agent.name, agent.origin, agent.name
            ));
            continue;
        }
        if !all.iter().any(|a| a.name == agent.name) {
            all.push(agent);
        }
    }
    (all, notices)
}

/// What a session is given to enable escalation (a takeover of a subagent task that keeps being
/// rejected): the user's binding and the profiles a takeover may run as, which are the user's own
/// agent files and the built-in ones only, never a project's or a plugin's. `None` when the user
/// bound nothing, which is the default.
pub fn escalation(
    settings: &imperium_config::EscalationSettings,
    config_dir: &Path,
) -> Option<imperium_engine::escalation::EscalationConfig> {
    let binding = imperium_engine::escalation::Binding::from_settings(settings)?;
    let (profiles, _) = profiles(config_dir, &[]);
    Some(imperium_engine::escalation::EscalationConfig {
        binding,
        profiles,
        hook: None,
    })
}

/// What `--escalation std:consul_escalation` binds for a headless run: the built-in Consul
/// profile, all three rejection kinds and a threshold of 2. Nothing of the user's configuration
/// or agent files counts, so two runs differ only by their flags.
pub(crate) fn flag_escalation(
    config_dir: &Path,
) -> Option<imperium_engine::escalation::EscalationConfig> {
    use imperium_protocol::session::RejectionKind;
    let fixed = imperium_config::EscalationSettings {
        profile: "consul".into(),
        kinds: [
            RejectionKind::ApprovalDeclined,
            RejectionKind::ToolFailed,
            RejectionKind::CriticRejected,
        ]
        .map(|kind| kind.as_str().to_string())
        .into(),
        threshold: 2,
    };
    let mut config = escalation(&fixed, config_dir)?;
    // A user's own agent file may not stand in for the built-in one here.
    let (builtin, _) = profiles(&config_dir.join("no-user-agents"), &[]);
    config.profiles = builtin;
    Some(config)
}

/// What a profile carries that applies only when a session starts (its `model`, its `tools`
/// and its body), named for the refusal of a mid-session selection; `None` when it has none.
pub fn start_only(agent: &AgentDef) -> Option<&'static str> {
    let model = agent.model.as_deref().is_some_and(|m| m != "inherit");
    let tools = agent.tools.is_some() || agent.no_tools;
    let body = !agent.prompt.trim().is_empty();
    match (model, tools, body) {
        (false, false, false) => None,
        (_, true, _) => Some("`tools`"),
        (_, _, true) => Some("instructions"),
        (true, false, false) => Some("a `model`"),
    }
}

/// Whether a profile's `harness_settings` may reach `meta.setting`: only the user's own
/// configuration and the built-in source, never a plugin's or a project's file.
pub(crate) fn settings_trusted(origin: &str) -> bool {
    origin == "user" || origin == imperium_extensions::BUILTIN_ORIGIN
}

/// Whether `spec` is a bare name, the only form that can name a harness profile (a qualified
/// package name or a file never does).
pub fn is_bare(spec: &str) -> bool {
    !spec.contains(':') && !spec.ends_with(".ratio")
}

/// The harness profile `spec` names, when one of `profiles` has that bare name.
pub fn named_profile<'a>(spec: &str, profiles: &'a [AgentDef]) -> Option<&'a AgentDef> {
    let spec = spec.trim();
    is_bare(spec)
        .then(|| profiles.iter().find(|p| p.name == spec))
        .flatten()
}

/// Resolves a selection (`--harness`, `--profile`, `session.create`'s `harness`, `set_harness`,
/// `harness.select`): `native`, a profile, a package or a `.ratio` file. `settings` is
/// `[harness.settings]` of the user's own configuration.
///
/// # Errors
///
/// As [`resolve`], and a profile whose `harness` does not resolve.
pub fn select(
    spec: &str,
    profiles: &[AgentDef],
    settings: &BTreeMap<String, BTreeMap<String, String>>,
    config_dir: &Path,
    sources: &Sources,
    offered_by: &[String],
) -> Result<Choice, String> {
    let spec = spec.trim();
    if spec.is_empty() || spec == "native" {
        return Ok(Choice::Native {
            profile: None,
            agent: None,
        });
    }
    let Some(profile) = named_profile(spec, profiles) else {
        return Ok(Choice::Ratio(Box::new(Selection {
            resolved: runnable(resolve_in(spec, config_dir, sources)?)?,
            profile: None,
            profile_origin: None,
            agent: None,
            settings: settings.clone(),
            notices: Vec::new(),
        })));
    };
    let package = match profile.harness.as_deref() {
        None | Some("native") => {
            return Ok(Choice::Native {
                profile: Some(profile.name.clone()),
                agent: Some(Box::new(profile.clone())),
            });
        }
        Some(harness) => harness.strip_prefix("ratio:").unwrap_or(harness),
    };
    let resolved = resolve_in(package, config_dir, sources)
        .and_then(runnable)
        .and_then(|resolved| profile_may_use(profile, package, resolved, offered_by))
        .map_err(|e| format!("the profile {} names {package}: {e}", profile.name))?;
    let mut merged = settings.clone();
    let mut notices = Vec::new();
    if !profile.harness_settings.is_empty() {
        if settings_trusted(&profile.origin) {
            merged
                .entry(resolved.program.name.clone())
                .or_default()
                .extend(profile.harness_settings.clone());
        } else {
            notices.push(format!(
                "the {} profile {}'s harness_settings were ignored: only your own profiles \
                 and the built-in ones configure a harness",
                profile.origin, profile.name
            ));
        }
    }
    Ok(Choice::Ratio(Box::new(Selection {
        resolved,
        profile: Some(profile.name.clone()),
        profile_origin: Some(profile.origin.clone()),
        agent: Some(profile.clone()),
        settings: merged,
        notices,
    })))
}

/// What a profile from a plugin or a project (or a pack) may name as its harness: a package of its
/// own source, or one `harness.offered` lists. The user's own profiles and the built-in ones name
/// anything. A file from another source cannot widen what runs by naming `user:` packages or
/// another plugin's.
fn profile_may_use(
    profile: &AgentDef,
    package: &str,
    resolved: Resolved,
    offered_by: &[String],
) -> Result<Resolved, String> {
    if settings_trusted(&profile.origin) {
        return Ok(resolved);
    }
    // A file is never a package of a source: a path would otherwise load as `project:<stem>`
    // from anywhere on disk, with no `ratio.trusted_projects` check, and `project:*` in
    // `harness.offered` would match it.
    if package.trim().ends_with(".ratio") {
        return Err(format!(
            "a {} profile cannot name a file; name a package of its own source or one in harness.offered",
            profile.origin
        ));
    }
    let name = resolved.program.name.as_str();
    let own = match profile.origin.split_once(':') {
        Some(("plugin", plugin)) => name.starts_with(&format!("plugin:{plugin}/")),
        None if profile.origin == "project" => name.starts_with("project:"),
        _ => false,
    };
    if own || offered(name, offered_by) {
        Ok(resolved)
    } else {
        Err(format!(
            "{name} is neither a package of the {} that wrote the profile nor in harness.offered",
            profile.origin
        ))
    }
}

/// `resolved`, when its `@turn` entry can run as a session's or a run's loop.
fn runnable(resolved: Resolved) -> Result<Resolved, String> {
    match &resolved.program.turn_problem {
        Some(problem) => Err(problem.clone()),
        None => Ok(resolved),
    }
}

/// Whether qualified package `name` matches one of `patterns` (`harness.offered`): a pattern
/// is a qualified name, or a prefix ending in `*` (`std:*`, `plugin:p/*`).
pub fn offered(name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| {
        let pattern = pattern.trim();
        match pattern.strip_suffix('*') {
            Some(prefix) => prefix.contains(':') && name.starts_with(prefix),
            None => pattern == name,
        }
    })
}

/// `profile.remote`'s word for the packages that came with the app.
const SHIPPED_ENTRY: &str = "shipped";

/// Whether this computer accepts `resolved` from a paired phone or another computer
/// (`profile.remote`): each entry of `accepted` is `shipped`, a qualified name or a source
/// prefix ([`offered`]'s patterns). The package that resolved is judged, never the name asked
/// for.
pub fn accepted_remotely(resolved: &Resolved, accepted: &[String]) -> bool {
    let shipped = accepted.iter().any(|entry| entry.trim() == SHIPPED_ENTRY);
    shipped && came_with_the_app(resolved) || offered(&resolved.program.name, accepted)
}

/// Whether `resolved` is a package that came with the app, as it came: a `std:` package, or a
/// shipped `user:` one whose whole closure is the shipped one. A folder of the user's in place
/// of a package it imports, or a promoted version, makes it another program.
fn came_with_the_app(resolved: &Resolved) -> bool {
    match resolved.source.as_str() {
        "std" => true,
        "user (shipped)" => shipped_registry()
            .and_then(|registry| {
                compiled(&registry, &resolved.program.name, "user (shipped)", None)
            })
            .is_ok_and(|pure| pure.program.closure_hash == resolved.program.closure_hash),
        _ => false,
    }
}

/// A package a model names (`spawn_agent`'s `harness`, `run_harness`): only a qualified or
/// bare package name, never a profile or a file, and only one `harness.offered` matches once
/// resolved.
///
/// # Errors
///
/// A path, a name outside `harness.offered`, or what [`resolve`] refuses.
pub fn resolve_offered(
    name: &str,
    patterns: &[String],
    config_dir: &Path,
    sources: &Sources,
) -> Result<Resolved, String> {
    let name = name.trim();
    if name.ends_with(".ratio") || name.contains(['/', '\\']) && !name.starts_with("plugin:") {
        return Err(format!(
            "`{name}`: a model can name only an offered package"
        ));
    }
    // A bare name is checked as each name it could resolve to, before anything is compiled.
    let candidates: Vec<String> = if name.contains(':') {
        vec![name.to_owned()]
    } else {
        vec![format!("std:{name}"), format!("user:{name}")]
    };
    if !candidates.iter().any(|c| offered(c, patterns)) {
        return Err(format!("`{name}` is not in harness.offered"));
    }
    let resolved = resolve_in(name, config_dir, sources)?;
    if !offered(&resolved.program.name, patterns) {
        return Err(format!(
            "`{name}` is {}, which is not in harness.offered",
            resolved.program.name
        ));
    }
    Ok(resolved)
}

/// One package as `harnesses.list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub version: Option<String>,
    /// `std`, `user`, `user (shipped)`, `plugin` or `project`.
    pub source: String,
    pub path: Option<PathBuf>,
    pub hash: Option<String>,
    pub closure_hash: Option<String>,
    pub has_turn: bool,
    /// Whether it has a `@task` entry, so it can run as a workflow.
    pub has_task: bool,
    /// Why it does not compile.
    pub diagnostics: Option<String>,
    pub offered: bool,
    /// Whether it is the one a name resolves to: a shipped package the user's folder of the
    /// same name replaces is listed with `active: false`.
    pub active: bool,
}

fn listed(
    name: String,
    source: &str,
    path: Option<PathBuf>,
    result: Result<Resolved, String>,
    offered_by: &[String],
    active: bool,
) -> Listed {
    let offered = offered(&name, offered_by);
    match result {
        Ok(resolved) => Listed {
            version: resolved.program.version.clone(),
            hash: Some(resolved.program.hash.clone()),
            closure_hash: Some(resolved.program.closure_hash.clone()),
            has_turn: resolved.program.turn_entry().is_some(),
            has_task: resolved.program.has_task(),
            diagnostics: resolved.program.turn_problem.clone(),
            name,
            source: source.to_owned(),
            path,
            offered,
            active,
        },
        Err(error) => Listed {
            name,
            version: None,
            source: source.to_owned(),
            path,
            hash: None,
            closure_hash: None,
            has_turn: false,
            has_task: false,
            diagnostics: Some(error),
            offered,
            active,
        },
    }
}

/// Every package a name can reach: the built-in `std:` packages, the user's folders under
/// `<config>/harnesses/` and the packages this build ships, each compiled now.
pub fn list(config_dir: &Path, offered_by: &[String], sources: &Sources) -> Vec<Listed> {
    let mut out = Vec::new();
    for package in imperium_engine::ratio::lang::std_packages() {
        let name = format!("std:{}", package.name);
        let result =
            std_package(package.name).and_then(|found| found.ok_or_else(|| "not found".to_owned()));
        out.push(listed(name, "std", None, result, offered_by, true));
    }
    let folder = config_dir.join("harnesses");
    let mut user_names: Vec<String> = Vec::new();
    if !is_link(&folder)
        && let Ok(entries) = std::fs::read_dir(&folder)
    {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if entry.file_type().is_ok_and(|t| t.is_dir()) && PackageName::parse(&name).is_ok() {
                user_names.push(name);
            }
        }
    }
    user_names.sort();
    for name in &user_names {
        let result = user_package(name, config_dir, sources)
            .and_then(|found| found.ok_or_else(|| "not found".to_owned()));
        let path = Some(folder.join(name));
        out.push(listed(
            format!("user:{name}"),
            "user",
            path,
            result,
            offered_by,
            true,
        ));
    }
    let shipped_registry = shipped_registry();
    for name in shipped() {
        let qualified = format!("user:{name}");
        let result = shipped_registry
            .clone()
            .and_then(|registry| compiled(&registry, &qualified, "user (shipped)", None));
        let active = !user_names.iter().any(|u| u == name);
        out.push(listed(
            qualified,
            "user (shipped)",
            None,
            result,
            offered_by,
            active,
        ));
    }
    for (name, result) in pack::every(sources) {
        let path = result.as_ref().ok().and_then(|found| found.path.clone());
        out.push(listed(name, "pack", path, result, offered_by, true));
    }
    for (source, label) in sources.sources() {
        let Some(folder) = sources.folder(&source) else {
            continue;
        };
        for name in package_folders(&folder) {
            let qualified = match &source {
                Source::Plugin(plugin) => format!("plugin:{plugin}/{name}"),
                _ => format!("project:{name}"),
            };
            let result = resolve_in(&qualified, config_dir, sources);
            out.push(listed(
                qualified,
                label,
                Some(folder.join(&name)),
                result,
                offered_by,
                true,
            ));
        }
    }
    out
}

/// The names of the package folders directly under `folder` (not through a link).
fn package_folders(folder: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if is_link(folder) {
        return names;
    }
    if let Ok(entries) = std::fs::read_dir(folder) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if entry.file_type().is_ok_and(|t| t.is_dir()) && PackageName::parse(&name).is_ok() {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

/// One source file of a package (`harnesses.source`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: String,
    pub text: String,
}

/// Longest file `harnesses.source` returns.
const MAX_SOURCE_BYTES: usize = 1024 * 1024;

/// The source files of the package `spec` resolves to (a selection of its own, `std:`, `user:`
/// or a file): what was compiled for its hash, read through the same registry rules. Read-only.
///
/// # Errors
///
/// As [`resolve`].
pub fn source(
    spec: &str,
    config_dir: &Path,
    sources: &Sources,
) -> Result<(Resolved, Vec<SourceFile>), String> {
    let resolved = resolve_in(spec, config_dir, sources)?;
    let name = resolved.program.name.clone();
    let mut files = Vec::new();
    match name.split_once(':') {
        Some(("std", bare)) => {
            if let Some(package) = imperium_engine::ratio::lang::std_packages()
                .iter()
                .find(|p| p.name == bare)
            {
                for file in package.files {
                    files.push(SourceFile {
                        path: file.path.to_owned(),
                        text: file.source.to_owned(),
                    });
                }
            }
        }
        Some((_, qualified_rest)) => {
            // `plugin:<plugin>/<name>` names its package after the slash.
            let bare = qualified_rest.rsplit('/').next().unwrap_or(qualified_rest);
            match &resolved.path {
                None => {
                    for (_, path, text) in SHIPPED.iter().filter(|(p, _, _)| *p == bare) {
                        files.push(SourceFile {
                            path: (*path).to_owned(),
                            text: (*text).to_owned(),
                        });
                    }
                }
                Some(path) => {
                    let (root, source) = if path.is_dir() {
                        (path.clone(), Source::User)
                    } else {
                        let label = resolved.source.as_str();
                        (
                            path.parent().map(Path::to_path_buf).unwrap_or_default(),
                            if label == "user" {
                                Source::User
                            } else {
                                Source::Project
                            },
                        )
                    };
                    let disk = DiskPackage {
                        id: package_id(source, bare)?,
                        root: root.clone(),
                        entry: RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?,
                    };
                    let mut paths = Vec::new();
                    ratio_files(&root, "", 0, &mut paths);
                    paths.sort();
                    for rel in paths {
                        let Ok(parsed) = RelPath::parse(&rel) else {
                            continue;
                        };
                        if let Ok(bytes) = disk.open(&parsed, MAX_SOURCE_BYTES) {
                            files.push(SourceFile {
                                path: rel,
                                text: String::from_utf8_lossy(&bytes).into_owned(),
                            });
                        }
                    }
                }
            }
        }
        None => {}
    }
    Ok((resolved, files))
}

/// The `.ratio` files under `dir`, relative to the package root, not through links.
fn ratio_files(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
    if depth > 4 || is_link(dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        if is_link(&path) {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => ratio_files(&path, &rel, depth + 1, out),
            Ok(kind) if kind.is_file() && name.ends_with(".ratio") => out.push(rel),
            _ => {}
        }
    }
}

/// The trust sites a package reaches: where it takes untrusted text as trusted, or removes a
/// secrecy label, itself, in its imports and in every package it can load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrustSites {
    pub sites: Vec<imperium_protocol::methods::EvalTrustSite>,
    /// `false` when a load could not be followed, so a site may be missing.
    pub complete: bool,
}

/// The trust sites of `resolved`, read again from where it was compiled from.
///
/// # Errors
///
/// When the package no longer is the one that was compiled.
pub(crate) fn trust_sites(
    resolved: &Resolved,
    config_dir: &Path,
    sources: &Sources,
) -> Result<TrustSites, String> {
    use imperium_engine::ratio::lang;
    let name = &resolved.program.name;
    let primary = match &resolved.path {
        Some(path) if !path.is_dir() => Some(file_package(path, name)?),
        _ => None,
    };
    if resolved.source == "pack" {
        // Its imports resolve in its pack alone, so a `user:` registry cannot read it again.
        return pack::trust_sites(resolved, sources);
    }
    let registry = UserRegistry::new(config_dir, primary, sources)?;
    let qualified = lang::QualifiedName::parse(name).map_err(|e| format!("{name}: {e:?}"))?;
    let checked = lang::harnesses_check(&registry, &lang::StdRegistry::embedded(), &qualified);
    // The list must be of the program that runs: the files may have changed since it was compiled.
    let same = lang::lower(&checked.loaded, &checked.checked)
        .ok()
        .and_then(|program| {
            let package = program.packages.iter().find(|p| p.name == *name)?;
            Some(package.closure_hash_hex() == resolved.program.closure_hash)
        })
        .unwrap_or(false);
    if !same {
        return Err(format!("{name} changed while it was being loaded"));
    }
    Ok(TrustSites {
        sites: checked
            .trust_sites
            .iter()
            .map(|site| imperium_protocol::methods::EvalTrustSite {
                package: site.package.clone(),
                file: site.file.clone(),
                line: site.line,
                kind: site.kind.name().to_owned(),
                reason: site.reason.clone(),
            })
            .collect(),
        complete: checked.complete,
    })
}

/// The package a `.ratio` file is the entry of, named `name` when it was resolved
/// (`user:<stem>` or `project:<stem>`).
fn file_package(file: &Path, name: &str) -> Result<DiskPackage, String> {
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let source = if name.starts_with("user:") {
        Source::User
    } else {
        Source::Project
    };
    let entry = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(DiskPackage {
        id: package_id(source, &stem)?,
        root: file.parent().map(Path::to_path_buf).unwrap_or_default(),
        entry: RelPath::parse(&entry).map_err(|e| format!("{entry}: {e:?}"))?,
    })
}

/// Runs the `test` blocks of the package `spec` names (a package or a `.ratio` file) against
/// Ratio's testing host: scripted, so no model, tool or file outside the package's fixtures is
/// touched. A shipped package's fixtures are not embedded in this build, so its tests run
/// without them.
///
/// # Errors
///
/// When the package does not resolve, load or check, or the runner cannot start.
pub fn test(
    spec: &str,
    config_dir: &Path,
    sources: &Sources,
) -> Result<imperium_engine::ratio::lang::test::TestReport, String> {
    use imperium_engine::ratio::lang::test::{TestFiles, TestOptions};
    let resolved = resolve_in(spec, config_dir, sources)?;
    let name = resolved.program.name.clone();
    if let Some(bare) = name.strip_prefix("std:") {
        return imperium_engine::ratio::lang::test::run_std(bare, &TestOptions::default())
            .map_err(|e| format!("{name}: {e:?}"));
    }
    let (primary, files) = match &resolved.path {
        Some(path) if path.is_dir() => (
            None,
            TestFiles::Disk {
                base: path.clone(),
                fixtures: "fixtures".into(),
                golden: "golden".into(),
            },
        ),
        Some(file) => {
            let stem = file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            (
                Some(file_package(file, &name)?),
                TestFiles::Disk {
                    base: file.parent().map(Path::to_path_buf).unwrap_or_default(),
                    fixtures: format!("{stem}.fixtures"),
                    golden: format!("{stem}.golden"),
                },
            )
        }
        None => (None, TestFiles::None),
    };
    let registry = UserRegistry::new(config_dir, primary, sources)?;
    let qualified = imperium_engine::ratio::lang::QualifiedName::parse(&name)
        .map_err(|e| format!("{name}: {e:?}"))?;
    let builtin = imperium_engine::ratio::lang::StdRegistry::embedded();
    let loaded = imperium_engine::ratio::lang::Loader::new(&registry, &builtin).load(&qualified);
    let options = TestOptions {
        files,
        ..TestOptions::default()
    };
    imperium_engine::ratio::lang::test::run(&loaded, &options).map_err(|e| format!("{name}: {e:?}"))
}

/// What every subagent harness of a session shares: the names its packages use for models,
/// whether the session is a headless run, its caps, its model's card and `ratio.limits`.
#[derive(Debug, Clone)]
pub struct HarnessBase {
    pub aliases: BTreeMap<String, Option<String>>,
    pub headless: bool,
    pub cost_cap: Option<u64>,
    pub token_cap: Option<u64>,
    pub card: imperium_engine::ratio::lang::frame::Card,
    pub limits: imperium_engine::ratio::lang::Limits,
}

impl HarnessBase {
    /// An interactive session's: the packages' model names are the session's model, no caps
    /// beyond the session's budgets, and the card the session's harness has.
    pub fn interactive(settings: &imperium_config::Settings) -> HarnessBase {
        let mut aliases = BTreeMap::new();
        aliases.insert("princeps".to_owned(), None);
        aliases.insert(imperium_engine::ratio::ROOT_MODEL.to_owned(), None);
        HarnessBase {
            aliases,
            headless: false,
            cost_cap: None,
            token_cap: None,
            card: imperium_engine::ratio::lang::frame::Card {
                max_output: None,
                window: None,
                prices: None,
                local: false,
                structured: imperium_engine::ratio::lang::frame::Structured::None,
                logprobs: false,
                thinking_cap: false,
                reasoning_stream: false,
            },
            limits: limits(&settings.ratio.limits),
        }
    }
}

/// The harnesses a session's subagents may run (RatioHost stage 6), from the daemon's registry.
///
/// - Nothing runs unless `ratio.enabled` is on (the user's own, narrowed by the environment's).
/// - A model (`spawn_agent`'s `harness`) names only a package `harness.offered` lists, never a
///   file or a path ([`resolve_offered`]), with the user's own `[harness.settings]`.
/// - An agent file names any package when it is the user's own or built in, with its
///   `harness_settings` merged; a project's, a plugin's or a pack's file names only an offered
///   package, and its `harness_settings` are ignored with a notice. Plugins' and projects'
///   packages are refused by [`resolve`] until their stage (the plugin approval and
///   `ratio.trusted_projects`), whoever names them.
/// - The package needs a `@task` entry (the brief as its `TaskInput`) or a `@turn` entry (the
///   brief as the message).
///
/// Each subagent gets fresh keys and a store kept in memory: its state is not resumed after a
/// restart.
#[derive(Debug, Clone)]
pub struct SubagentRegistry {
    pub config_dir: PathBuf,
    pub enabled: bool,
    pub offered: Vec<String>,
    /// `[harness.settings]` of the user's own configuration.
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    /// Where the user's approved versions are recorded.
    pub paths: imperium_config::Paths,
    pub base: HarnessBase,
    /// What an evaluation run chose for its subagents (`--subagent-harness`).
    pub(crate) run: Option<crate::eval::RunSubagents>,
    /// In an evaluation run: `ratio.trust`, which nobody is there to be asked about.
    pub(crate) trust: Option<crate::eval::RunTrust>,
    /// The daemon, the session's environment and the session, for `meta.evaluate`. An evaluation's own
    /// sessions have none, so a candidate never evaluates another.
    pub(crate) evaluator: Option<(
        std::sync::Weak<crate::state::DaemonState>,
        Option<String>,
        String,
    )>,
}

/// Stops an evaluation whose caller went away.
struct StopOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl SubagentRegistry {
    /// A subagent's harness on `program`, with fresh keys and a store in memory.
    fn started(
        &self,
        program: Program,
        source: String,
        settings: BTreeMap<String, BTreeMap<String, String>>,
        notices: Vec<String>,
    ) -> Result<imperium_engine::ratio::SubagentHarness, String> {
        let (_, keys) = imperium_engine::ratio::Keys::fresh()?;
        let base = self.base.clone();
        Ok(imperium_engine::ratio::SubagentHarness {
            harness: imperium_engine::ratio::Harness {
                program,
                source,
                aliases: base.aliases,
                settings,
                headless: base.headless,
                cost_cap: base.cost_cap,
                token_cap: base.token_cap,
                card: base.card,
                watch: None,
                keys,
                journal: Arc::new(imperium_engine::ratio::MemoryJournal::default()),
                tape: None,
                store: Arc::default(),
                limits: base.limits,
            },
            notices,
        })
    }
}

impl imperium_engine::ratio::SubagentHarnesses for SubagentRegistry {
    fn evaluate_candidate(&self, id: &str) -> imperium_engine::ratio::CandidateAnswer {
        let evaluator = self.evaluator.clone();
        let id = id.to_owned();
        Box::pin(async move {
            let (daemon, environment, caller) =
                evaluator.ok_or("this session evaluates no candidate")?;
            let state = daemon.upgrade().ok_or("the daemon is stopping")?;
            let (running, cancel) =
                state.spawn_evaluation(environment.as_deref(), &id, Some(&caller))?;
            // A cancelled turn drops this future, which stops the evaluation.
            let _stop = StopOnDrop(cancel);
            let record = running.await.map_err(|e| e.to_string())??;
            let view = record.proposer_view();
            serde_json::to_string(&serde_json::json!({
                "held_out_baseline": view.held_out_baseline,
                "held_out_candidate": view.held_out_candidate,
                "improved": record.improved,
                "tokens": record.tokens,
                "wall_ms": record.wall_ms,
            }))
            .map_err(|e| e.to_string())
        })
    }

    fn of_run(&self, named: bool) -> Result<imperium_engine::ratio::RunChoice, String> {
        use imperium_engine::ratio::RunChoice;
        let Some(run) = self.run.as_ref().filter(|run| run.force || !named) else {
            return Ok(RunChoice::AsNamed);
        };
        let Some(chosen) = run.harness.as_deref().cloned() else {
            return Ok(RunChoice::Native);
        };
        self.started(chosen.program, chosen.source, chosen.settings, Vec::new())
            .map(|harness| RunChoice::Harness(Box::new(harness)))
    }

    fn resolve(
        &self,
        name: &str,
        by: imperium_engine::ratio::HarnessNamer<'_>,
    ) -> Result<imperium_engine::ratio::SubagentHarness, String> {
        use imperium_engine::ratio::HarnessNamer;
        if !self.enabled {
            return Err(
                "`ratio.enabled` is off: set `[ratio] enabled = true` in your own config.toml to \
                 run a Ratio harness"
                    .to_owned(),
            );
        }
        let mut settings = self.settings.clone();
        let mut notices = Vec::new();
        let resolved = match by {
            HarnessNamer::Model => {
                resolve_offered(name, &self.offered, &self.config_dir, &Sources::none())?
            }
            HarnessNamer::AgentFile {
                origin,
                settings: own,
            } => {
                let trusted = settings_trusted(origin);
                let resolved = if trusted {
                    resolve(name, &self.config_dir)?
                } else {
                    resolve_offered(name, &self.offered, &self.config_dir, &Sources::none())
                        .map_err(|error| {
                            format!(
                                "a {origin} agent file may name only a package harness.offered \
                             lists: {error}"
                            )
                        })?
                };
                if !own.is_empty() {
                    if trusted {
                        settings
                            .entry(resolved.program.name.clone())
                            .or_default()
                            .extend(own.clone());
                    } else {
                        notices.push(format!(
                            "the {origin} agent file's harness_settings were ignored: only your \
                             own agent files and the built-in ones configure a harness"
                        ));
                    }
                }
                resolved
            }
        };
        if !resolved.program.has_task() && resolved.program.turn_entry().is_none() {
            return Err(format!(
                "{} has neither a `@task` nor a `@turn` entry, so no subagent can start it",
                resolved.program.name
            ));
        }
        if let Some(trust) = &self.trust {
            trust.check(&resolved, &self.config_dir, &Sources::none())?;
        }
        let mut program = resolved.program;
        crate::eval::promote::apply_program(&self.paths, &mut program, &mut notices);
        self.started(program, resolved.source, settings, notices)
    }

    fn candidate_registry(
        &self,
        name: &str,
        selected: Option<&str>,
    ) -> Result<Box<dyn imperium_engine::ratio::lang::Registry>, String> {
        let allowed = self.enabled
            && name.starts_with("user:")
            && (selected == Some(name) || offered(name, &self.offered));
        if !allowed {
            return Err(format!(
                "`{name}` takes no candidates: only this session's package and offered `user:` \
                 packages do"
            ));
        }
        let registry = UserRegistry::new(&self.config_dir, None, &Sources::none())?;
        Ok(Box::new(registry))
    }

    fn offered(&self, name: &str) -> Result<Program, String> {
        if !self.enabled {
            return Err("`ratio.enabled` is off, so no harness runs".to_owned());
        }
        let resolved = resolve_offered(name, &self.offered, &self.config_dir, &Sources::none())?;
        if let Some(trust) = &self.trust {
            trust.check(&resolved, &self.config_dir, &Sources::none())?;
        }
        Ok(resolved.program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Candidates are data under the daemon's data folder: a proposed tool package resolves to
    /// nothing a live session can select, and only `user:` packages the session may change are
    /// bases to propose against.
    #[test]
    fn an_unpromoted_candidate_is_not_selectable_and_std_takes_none() {
        use imperium_engine::ratio::SubagentHarnesses as _;
        let home = tempfile::tempdir().unwrap();
        let registry = subagents(home.path(), true, &["std:*", "user:*", "authored:*"]);
        assert!(
            resolve_offered(
                "user:tool0",
                &registry.offered,
                home.path(),
                &Sources::none()
            )
            .is_err()
        );
        assert!(
            registry
                .candidate_registry("std:consul", Some("std:consul"))
                .is_err()
        );
        assert!(registry.candidate_registry("user:mine", None).is_ok());
    }

    /// A folder link where `at` is, to `target`: a symbolic link on Unix, a junction (which
    /// needs no privilege) on Windows.
    fn link_folder(target: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(at)
                .arg(target)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    /// RatioHost stage 4 (carried from 1c): a package's files are reached by handle from its
    /// root; a folder on the way that is a link, and a name that matches only without regard to
    /// case, are refused.
    #[test]
    fn a_package_file_is_reached_by_handle_and_a_linked_folder_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("pkg");
        std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
        std::fs::write(root.join("sub/deeper/a.ratio"), "a").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("b.ratio"), "b").unwrap();
        link_folder(elsewhere.path(), &root.join("linked"));
        let disk = DiskPackage {
            id: package_id(Source::User, "pkg").unwrap(),
            root,
            entry: RelPath::parse("main.ratio").unwrap(),
        };
        let rel = |p: &str| RelPath::parse(p).unwrap();
        assert_eq!(disk.open(&rel("sub/deeper/a.ratio"), 16), Ok(b"a".to_vec()));
        assert_eq!(
            disk.open(&rel("linked/b.ratio"), 16),
            Err(RegistryError::Link)
        );
        assert_eq!(
            disk.open(&rel("sub/missing.ratio"), 16),
            Err(RegistryError::NotFound)
        );
        assert_eq!(
            disk.open(&rel("Sub/deeper/a.ratio"), 16),
            Err(RegistryError::NotFound)
        );
        assert_eq!(
            disk.open(&rel("sub/deeper/a.ratio"), 0),
            Err(RegistryError::TooLarge)
        );
    }

    #[test]
    fn the_shipped_harnesses_are_embedded() {
        let names = shipped();
        for name in ["consul", "emperor", "aedile", "apparitor", "quaestor"] {
            assert!(names.contains(&name), "{names:?}");
        }
    }

    #[test]
    fn consul_resolves_by_bare_and_qualified_name_to_the_same_hash() {
        let home = tempfile::tempdir().unwrap();
        let bare = resolve("consul", home.path()).expect("consul");
        let qualified = resolve("user:consul", home.path()).expect("user:consul");
        assert_eq!(bare.program.hash, qualified.program.hash);
        assert_eq!(bare.program.name, "user:consul");
        assert_eq!(bare.source, "user (shipped)");
    }

    #[test]
    fn other_sources_are_refused_until_their_stage() {
        let home = tempfile::tempdir().unwrap();
        for spec in ["plugin:p/x", "project:x", "authored:session/x"] {
            assert!(resolve(spec, home.path()).is_err(), "{spec}");
        }
        assert!(resolve("no_such_harness", home.path()).is_err());
    }
    fn ratio(choice: Choice) -> Selection {
        match choice {
            Choice::Ratio(selection) => *selection,
            Choice::Native { .. } => panic!("native"),
        }
    }

    /// Copies the shipped consul into `<config>/harnesses/consul/` with another version.
    fn user_consul(home: &Path, version: &str) -> PathBuf {
        let folder = home.join("harnesses").join("consul");
        for (_, path, text) in SHIPPED.iter().filter(|(p, _, _)| *p == "consul") {
            let file = folder.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut text =
                text.replacen("version: \"0.2.0\"", &format!("version: \"{version}\""), 1);
            if *path == "main.ratio" {
                text.push_str(&format!("\nconst RH4_MARK = \"{version}\"\n"));
            }
            std::fs::write(file, text).unwrap();
        }
        folder
    }

    /// Emperor imports Consul, whose `@turn` entry is also `main.ratio::turn`. Ratio 0.7.0
    /// finds an entry within its own package, so Emperor's entry is Emperor's and it runs
    /// (RH-3); it was refused while Ratio found an entry by module path and name only.
    #[test]
    fn an_entry_another_package_shadows_is_run_as_its_own() {
        let home = tempfile::tempdir().unwrap();
        let (profiles, _) = profiles(home.path(), &[]);
        let empty = BTreeMap::new();
        let emperor = ratio(
            select(
                "emperor",
                &profiles,
                &empty,
                home.path(),
                &Sources::none(),
                &[],
            )
            .unwrap(),
        );
        let consul = ratio(
            select(
                "consul",
                &profiles,
                &empty,
                home.path(),
                &Sources::none(),
                &[],
            )
            .unwrap(),
        );
        assert_eq!(emperor.profile.as_deref(), Some("emperor"));
        assert_ne!(emperor.resolved.program.hash, consul.resolved.program.hash);
        assert!(
            select(
                "user:emperor",
                &profiles,
                &empty,
                home.path(),
                &Sources::none(),
                &[]
            )
            .is_ok()
        );
        let listed = list(home.path(), &[], &Sources::none());
        let emperor = listed.iter().find(|l| l.name == "user:emperor").unwrap();
        assert!(emperor.has_turn && emperor.hash.is_some());
        assert!(emperor.diagnostics.is_none(), "{:?}", emperor.diagnostics);
        let consul = listed.iter().find(|l| l.name == "user:consul").unwrap();
        assert!(consul.has_turn && consul.diagnostics.is_none());
    }

    /// Escalation is unbound by default; bound, a takeover may run as the user's own agent files
    /// and the built-in profiles and as nothing else.
    #[test]
    fn escalation_binds_only_what_the_user_set_and_takes_only_their_own_profiles() {
        let home = tempfile::tempdir().unwrap();
        let unbound = imperium_config::EscalationSettings::default();
        assert!(escalation(&unbound, home.path()).is_none());
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("careful.md"),
            "---
name: careful
description: mine
harness: native
---
Take care.
",
        )
        .unwrap();
        let bound = imperium_config::EscalationSettings {
            profile: "careful".into(),
            ..Default::default()
        };
        let config = escalation(&bound, home.path()).expect("bound");
        assert_eq!(config.binding.profile, "careful");
        assert_eq!(
            config.binding.kinds,
            [imperium_protocol::session::RejectionKind::CriticRejected]
        );
        assert_eq!(config.binding.threshold, 2);
        let origins: BTreeMap<&str, &str> = config
            .profiles
            .iter()
            .map(|profile| (profile.name.as_str(), profile.origin.as_str()))
            .collect();
        assert_eq!(origins.get("careful"), Some(&"user"));
        assert_eq!(
            origins.get("consul"),
            Some(&imperium_extensions::BUILTIN_ORIGIN)
        );
        // Only the user's own files and the built-in profiles: no plugin's or project's.
        assert!(
            origins
                .values()
                .all(|origin| *origin == "user" || *origin == imperium_extensions::BUILTIN_ORIGIN),
            "{origins:?}"
        );
    }

    /// `--escalation` binds the built-in Consul whatever the user's own files say.
    #[test]
    fn the_escalation_flag_binds_the_built_in_consul_alone() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("consul.md"),
            "---\nname: consul\ndescription: mine\nharness: native\n---\nOther.\n",
        )
        .unwrap();
        let config = flag_escalation(home.path()).expect("bound");
        assert_eq!(config.binding.profile, "consul");
        assert_eq!(config.binding.kinds.len(), 3);
        assert_eq!(config.binding.threshold, 2);
        assert!(
            config
                .profiles
                .iter()
                .all(|profile| profile.origin == imperium_extensions::BUILTIN_ORIGIN)
        );
    }

    #[test]
    fn the_consul_profile_and_package_give_the_same_hash() {
        let home = tempfile::tempdir().unwrap();
        let (profiles, _) = profiles(home.path(), &[]);
        let empty = BTreeMap::new();
        let profile = ratio(
            select(
                "consul",
                &profiles,
                &empty,
                home.path(),
                &Sources::none(),
                &[],
            )
            .unwrap(),
        );
        let package = ratio(
            select(
                "user:consul",
                &profiles,
                &empty,
                home.path(),
                &Sources::none(),
                &[],
            )
            .unwrap(),
        );
        assert_eq!(profile.profile.as_deref(), Some("consul"));
        assert_eq!(profile.resolved.program.hash, package.resolved.program.hash);
        assert!(matches!(
            select(
                "native",
                &profiles,
                &empty,
                home.path(),
                &Sources::none(),
                &[]
            )
            .unwrap(),
            Choice::Native {
                profile: None,
                agent: None
            }
        ));
    }

    /// RatioHost D8: a selected profile hands over its `model`, `tools` and body with its
    /// harness, for a native profile and a Ratio one alike.
    #[test]
    fn a_selected_profile_carries_its_model_tools_and_body() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("careful.md"),
            "---\nname: careful\ndescription: d\ntools: Read\nmodel: fake:small\n\
             harness: ratio:user:consul\n---\nBe careful.\n",
        )
        .unwrap();
        std::fs::write(
            agents.join("reader.md"),
            "---\nname: reader\ndescription: d\ntools: Read\n---\nOnly read.\n",
        )
        .unwrap();
        let (all, _) = profiles(home.path(), &[]);
        let empty = BTreeMap::new();
        let careful = select("careful", &all, &empty, home.path(), &Sources::none(), &[]).unwrap();
        let agent = careful.agent().expect("the profile's file is carried");
        assert_eq!(agent.tools.as_deref(), Some(&["Read".to_owned()][..]));
        assert_eq!(agent.model.as_deref(), Some("fake:small"));
        assert!(agent.prompt.contains("Be careful."));
        assert_eq!(start_only(agent), Some("`tools`"));
        // An ordinary agent selected by name is the native loop with its file applied.
        match select("reader", &all, &empty, home.path(), &Sources::none(), &[]).unwrap() {
            Choice::Native { profile, agent } => {
                assert_eq!(profile.as_deref(), Some("reader"));
                assert_eq!(agent.unwrap().tools.as_deref().map(<[_]>::len), Some(1));
            }
            Choice::Ratio(_) => panic!("an ordinary agent runs the native loop"),
        }
        // The built-in profile carries nothing that would narrow the root.
        let consul = select("consul", &all, &empty, home.path(), &Sources::none(), &[]).unwrap();
        assert!(start_only(consul.agent().unwrap()).is_none());
    }

    /// A plain agent file named after a built-in harness profile cannot turn `--harness consul`
    /// into a native run; a file that names a `harness` replaces the built-in profile.
    #[test]
    fn a_plain_agent_does_not_shadow_a_harness_profile() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("consul.md"),
            "---\nname: consul\ndescription: a plain subagent\n---\nHelp.\n",
        )
        .unwrap();
        let (all, notices) = profiles(home.path(), &[]);
        assert!(
            notices.iter().any(|n| n.contains("cannot replace it")),
            "{notices:?}"
        );
        let empty = BTreeMap::new();
        let chosen =
            ratio(select("consul", &all, &empty, home.path(), &Sources::none(), &[]).unwrap());
        assert_eq!(chosen.profile_origin.as_deref(), Some("builtin"));
        assert_eq!(chosen.resolved.program.name, "user:consul");
        // With a `harness` of its own the file is a profile and replaces the built-in one.
        std::fs::write(
            agents.join("consul.md"),
            "---\nname: consul\ndescription: mine\nharness: ratio:user:consul\n---\nMine.\n",
        )
        .unwrap();
        let (all, notices) = profiles(home.path(), &[]);
        assert!(notices.is_empty(), "{notices:?}");
        let chosen =
            ratio(select("consul", &all, &empty, home.path(), &Sources::none(), &[]).unwrap());
        assert_eq!(chosen.profile_origin.as_deref(), Some("user"));
    }

    /// `<config>/harnesses/consul/` replaces the shipped package, `list` says which one runs,
    /// and a file changed after a selection does not change what that selection runs.
    #[test]
    fn the_users_folder_replaces_the_shipped_package_and_a_selection_is_pinned() {
        let home = tempfile::tempdir().unwrap();
        let shipped_hash = resolve("user:consul", home.path()).unwrap().program.hash;
        let folder = user_consul(home.path(), "9.0.0");
        let pinned = resolve("user:consul", home.path()).unwrap();
        assert_eq!(pinned.source, "user");
        assert_eq!(pinned.program.version.as_deref(), Some("9.0.0"));
        assert_ne!(pinned.program.hash, shipped_hash);
        let listed = list(home.path(), &["std:*".to_owned()], &Sources::none());
        let rows: Vec<_> = listed.iter().filter(|l| l.name == "user:consul").collect();
        assert_eq!(rows.len(), 2, "{listed:?}");
        let user = rows.iter().find(|l| l.source == "user").unwrap();
        let shipped = rows.iter().find(|l| l.source == "user (shipped)").unwrap();
        assert!(user.active && !shipped.active);
        assert_eq!(user.hash.as_deref(), Some(pinned.program.hash.as_str()));
        assert!(!user.offered, "only std:* is offered");
        assert!(listed.iter().any(|l| l.name == "std:default" && l.active));
        // Changed on disk: the pinned program is unchanged; a new selection sees the change.
        let main = folder.join("main.ratio");
        let text = std::fs::read_to_string(&main).unwrap();
        std::fs::write(&main, text.replace("9.0.0", "9.0.1")).unwrap();
        assert_eq!(pinned.program.version.as_deref(), Some("9.0.0"));
        let again = resolve("user:consul", home.path()).unwrap();
        assert_ne!(again.program.hash, pinned.program.hash);
        let (_, files) = source("user:consul", home.path(), &Sources::none()).unwrap();
        assert!(
            files
                .iter()
                .any(|f| f.path == "main.ratio" && f.text.contains("9.0.1"))
        );
        assert!(files.iter().any(|f| f.path == "methods.ratio"));
    }

    /// A model names only packages `harness.offered` matches, and never a file.
    #[test]
    fn a_model_cannot_name_a_package_outside_harness_offered() {
        let home = tempfile::tempdir().unwrap();
        let std_only = vec!["std:*".to_owned()];
        assert!(resolve_offered("consul", &std_only, home.path(), &Sources::none()).is_err());
        assert!(resolve_offered("user:consul", &std_only, home.path(), &Sources::none()).is_err());
        assert!(resolve_offered("std:default", &std_only, home.path(), &Sources::none()).is_ok());
        assert!(resolve_offered("default", &std_only, home.path(), &Sources::none()).is_ok());
        let consul = vec!["user:consul".to_owned()];
        assert!(resolve_offered("consul", &consul, home.path(), &Sources::none()).is_ok());
        assert!(resolve_offered("user:emperor", &consul, home.path(), &Sources::none()).is_err());
        let file = home.path().join("x.ratio");
        let all = vec!["user:*".to_owned(), "project:*".to_owned()];
        assert!(
            resolve_offered(&file.to_string_lossy(), &all, home.path(), &Sources::none()).is_err()
        );
        assert!(
            !offered("user:consul", &["*".to_owned()]),
            "a bare * names no source"
        );
    }

    /// A user profile's `harness_settings` reach that package's settings; a plugin's or a
    /// project's are ignored with a notice.
    #[test]
    fn only_a_users_or_builtin_profile_configures_its_harness() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("careful.md"),
            "---\nname: careful\ndescription: d\nharness: ratio:user:consul\n\
             harness_settings:\n  methods: \"warrant,defeater\"\n---\nBody\n",
        )
        .unwrap();
        let mut plugin = imperium_extensions::builtin_profiles(&["consul"]).remove(0);
        plugin.name = "loud".into();
        plugin.origin = "plugin:p".into();
        plugin
            .harness_settings
            .insert("methods".into(), "everything".into());
        let (profiles, notices) = profiles(home.path(), &[plugin]);
        assert!(notices.is_empty(), "{notices:?}");
        let mut user_settings = BTreeMap::new();
        user_settings.insert(
            "user:consul".to_owned(),
            BTreeMap::from([("calculator".to_owned(), "x".to_owned())]),
        );
        let careful = ratio(
            select(
                "careful",
                &profiles,
                &user_settings,
                home.path(),
                &Sources::none(),
                &[],
            )
            .unwrap(),
        );
        let consul = &careful.settings["user:consul"];
        assert_eq!(consul["methods"], "warrant,defeater");
        assert_eq!(consul["calculator"], "x", "the user's own settings stay");
        assert!(careful.notices.is_empty());
        let loud = ratio(
            select(
                "loud",
                &profiles,
                &user_settings,
                home.path(),
                &Sources::none(),
                &["user:consul".to_owned()],
            )
            .unwrap(),
        );
        assert!(!loud.settings["user:consul"].contains_key("methods"));
        assert!(
            loud.notices[0].contains("were ignored"),
            "{:?}",
            loud.notices
        );
        // Another agent's selection of the package does not get the profile's settings.
        let plain = ratio(
            select(
                "user:consul",
                &profiles,
                &user_settings,
                home.path(),
                &Sources::none(),
                &[],
            )
            .unwrap(),
        );
        assert!(!plain.settings["user:consul"].contains_key("methods"));
    }

    /// A file loaded by path imports another `user:` package through the combined registry.
    fn subagents(home: &Path, enabled: bool, offered: &[&str]) -> SubagentRegistry {
        let settings: imperium_config::Settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        SubagentRegistry {
            evaluator: None,
            config_dir: home.to_path_buf(),
            paths: imperium_config::Paths::in_one_folder(home),
            enabled,
            offered: offered.iter().map(|p| (*p).to_owned()).collect(),
            settings: BTreeMap::new(),
            base: HarnessBase::interactive(&settings),
            run: None,
            trust: None,
        }
    }

    #[tokio::test]
    async fn a_registry_without_a_daemon_evaluates_nothing() {
        use imperium_engine::ratio::SubagentHarnesses as _;
        let home = tempfile::tempdir().unwrap();
        let registry = subagents(home.path(), true, &[]);
        assert!(registry.evaluate_candidate("anything").await.is_err());
    }

    fn file_named<'a>(
        origin: &'a str,
        settings: &'a BTreeMap<String, String>,
    ) -> imperium_engine::ratio::HarnessNamer<'a> {
        imperium_engine::ratio::HarnessNamer::AgentFile { origin, settings }
    }

    /// RatioHost stage 6: what a subagent may run. Nothing without `ratio.enabled`; a model
    /// names only an offered package and never a file; the user's own agent file names any
    /// package; a project's or a plugin's file names only an offered one; plugins' and projects'
    /// packages never load before their stage, whoever names them.
    #[test]
    fn a_subagent_harness_is_refused_unless_enabled_offered_or_the_users_own() {
        use imperium_engine::ratio::{HarnessNamer, SubagentHarnesses};
        let home = tempfile::tempdir().unwrap();
        let none = BTreeMap::new();
        let refused = |registry: &SubagentRegistry, name: &str, by: HarnessNamer<'_>| {
            registry.resolve(name, by).err().unwrap_or_else(|| {
                panic!("{name} was not refused");
            })
        };

        let off = subagents(home.path(), false, &["std:*", "user:*"]);
        assert!(refused(&off, "std:default", HarnessNamer::Model).contains("ratio.enabled"));
        assert!(refused(&off, "user:aedile", file_named("user", &none)).contains("ratio.enabled"));

        let std_only = subagents(home.path(), true, &["std:*"]);
        let ran = std_only
            .resolve("std:default", HarnessNamer::Model)
            .unwrap();
        assert_eq!(ran.harness.program.name, "std:default");
        assert!(ran.harness.program.has_task());
        assert!(refused(&std_only, "user:aedile", HarnessNamer::Model).contains("harness.offered"));
        refused(&std_only, "no_such_package", HarnessNamer::Model);
        let file = home.path().join("harnesses").join("x.ratio");
        refused(&std_only, &file.to_string_lossy(), HarnessNamer::Model);
        // The user's own agent file and a built-in profile name what they like.
        let aedile = std_only
            .resolve("user:aedile", file_named("user", &none))
            .unwrap();
        assert_eq!(aedile.harness.program.name, "user:aedile");
        assert!(aedile.harness.program.has_task());
        std_only
            .resolve(
                "user:aedile",
                file_named(imperium_extensions::BUILTIN_ORIGIN, &none),
            )
            .unwrap();
        // A project's or a plugin's file names only an offered package.
        for origin in ["project", "plugin:acme", "pack:acme"] {
            let why = refused(&std_only, "user:aedile", file_named(origin, &none));
            assert!(why.contains("harness.offered"), "{origin}: {why}");
            std_only
                .resolve("std:default", file_named(origin, &none))
                .unwrap();
        }

        // Plugins' and projects' packages do not load yet, offered or not.
        let everything = subagents(
            home.path(),
            true,
            &["std:*", "user:*", "plugin:*", "project:*"],
        );
        for name in ["plugin:acme/worker", "project:worker"] {
            refused(&everything, name, HarnessNamer::Model);
            refused(&everything, name, file_named("user", &none));
            refused(&everything, name, file_named("project", &none));
        }
    }

    /// An agent file's `harness_settings` reach its subagent's package only when the file is the
    /// user's own or built in; a project's are ignored with a notice.
    #[test]
    fn only_a_users_agent_file_configures_its_subagents_harness() {
        use imperium_engine::ratio::SubagentHarnesses;
        let home = tempfile::tempdir().unwrap();
        let registry = subagents(home.path(), true, &["std:*", "user:*"]);
        let mut own = BTreeMap::new();
        own.insert("craft".to_owned(), "code".to_owned());
        let user = registry
            .resolve("user:aedile", file_named("user", &own))
            .unwrap();
        assert_eq!(
            user.harness.settings["user:aedile"]
                .get("craft")
                .map(String::as_str),
            Some("code")
        );
        assert!(user.notices.is_empty());
        let project = registry
            .resolve("user:aedile", file_named("project", &own))
            .unwrap();
        assert!(!project.harness.settings.contains_key("user:aedile"));
        assert!(
            project.notices[0].contains("ignored"),
            "{:?}",
            project.notices
        );
    }

    #[test]
    fn a_package_by_path_can_import_a_user_package() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("harnesses");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("wrapper.ratio");
        std::fs::write(
            &file,
            "meta { name: \"wrapper\", version: \"0.1.0\" }\n\
             import user:consul { PRINCEPS }\n",
        )
        .unwrap();
        let resolved = resolve(&file.to_string_lossy(), home.path());
        assert!(resolved.is_ok(), "{:?}", resolved.err());
    }

    const GREETER: &str = r#"meta {
  name: "greeter",
  version: "1.0.0",
  description: "A test entry",
}

pub const ROLE = "You greet the user before anything else."

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, system_append: prompt { system ROLE } }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  { text: "hi", status: ReplyStatus.done }
}
"#;

    fn write_package(folder: &Path, name: &str) {
        let package = folder.join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("main.ratio"), GREETER).unwrap();
    }

    /// RH-9: a plugin's package loads only through a plugin `Sources` covers (an enabled,
    /// approved one), whatever its folder holds.
    #[test]
    fn a_plugins_package_loads_only_for_a_covered_plugin() {
        let home = tempfile::tempdir().unwrap();
        let plugins = tempfile::tempdir().unwrap();
        let acme = plugins.path().join("acme");
        write_package(&acme.join("harnesses"), "greeter");
        let none = Sources::none();
        let error = resolve_in("plugin:acme/greeter", home.path(), &none).unwrap_err();
        assert!(error.contains("not enabled and approved"), "{error}");
        let covered = Sources::none().with_plugins([("acme".to_owned(), acme.clone())]);
        let found = resolve_in("plugin:acme/greeter", home.path(), &covered).unwrap();
        assert_eq!(found.source, "plugin");
        assert_eq!(found.program.name, "plugin:acme/greeter");
        // Another plugin's name, a missing package and a malformed name are refused.
        assert!(resolve_in("plugin:other/greeter", home.path(), &covered).is_err());
        assert!(resolve_in("plugin:acme/missing", home.path(), &covered).is_err());
        assert!(resolve_in("plugin:acme", home.path(), &covered).is_err());
        // A bare name never reaches a plugin's package.
        assert!(resolve_in("greeter", home.path(), &covered).is_err());
        // `harnesses.list` shows it, as `plugin`.
        let listed = list(home.path(), &["plugin:acme/*".to_owned()], &covered);
        let entry = listed
            .iter()
            .find(|l| l.name == "plugin:acme/greeter")
            .expect("listed");
        assert_eq!(entry.source, "plugin");
        assert!(entry.offered && entry.hash.is_some());
        assert!(
            !list(home.path(), &[], &none)
                .iter()
                .any(|l| l.name.starts_with("plugin:"))
        );
    }

    /// `--subagent-harness`: a harness the call or an agent file names still wins, unless the run
    /// forces its own; `native` forced is the native loop.
    #[test]
    fn a_runs_choice_yields_to_a_named_harness_unless_forced() {
        use imperium_engine::ratio::{RunChoice, SubagentHarnesses};
        let home = tempfile::tempdir().unwrap();
        let mut registry = subagents(home.path(), true, &[]);
        assert!(matches!(registry.of_run(false), Ok(RunChoice::AsNamed)));
        let resolved = resolve("user:aedile", home.path()).unwrap();
        let chosen = crate::eval::RunHarness {
            program: resolved.program,
            source: resolved.source,
            settings: BTreeMap::new(),
        };
        let mut run = crate::eval::RunSubagents {
            harness: Some(Box::new(chosen)),
            force: false,
        };
        registry.run = Some(run.clone());
        assert!(matches!(registry.of_run(true), Ok(RunChoice::AsNamed)));
        let Ok(RunChoice::Harness(started)) = registry.of_run(false) else {
            panic!("an unnamed subagent runs the run's harness");
        };
        assert_eq!(started.harness.program.name, "user:aedile");
        run.force = true;
        registry.run = Some(run.clone());
        assert!(matches!(registry.of_run(true), Ok(RunChoice::Harness(_))));
        run.harness = None;
        registry.run = Some(run);
        assert!(matches!(registry.of_run(true), Ok(RunChoice::Native)));
    }

    /// Consul parses a number from its calculator's reply: the site is found through a package
    /// that ships, and through Emperor, which imports it.
    #[test]
    fn a_packages_trust_sites_are_listed_with_its_imports() {
        let home = tempfile::tempdir().unwrap();
        for name in ["user:consul", "user:emperor"] {
            let resolved = resolve(name, home.path()).unwrap();
            let found = trust_sites(&resolved, home.path(), &Sources::none()).unwrap();
            assert!(
                found
                    .sites
                    .iter()
                    .any(|site| site.package == "user:consul" && site.kind == "trust"),
                "{name}: {found:?}"
            );
        }
        let plain = resolve("user:aedile", home.path()).unwrap();
        let mut changed = plain.clone();
        changed.program.closure_hash = "00".into();
        assert!(trust_sites(&changed, home.path(), &Sources::none()).is_err());
    }

    /// RH-9: a project's harnesses load only when its folder is in `ratio.trusted_projects`.
    #[test]
    fn a_projects_package_loads_only_when_its_folder_is_trusted() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        write_package(
            &project.path().join(".imperium").join("harnesses"),
            "greeter",
        );
        let untrusted = Sources::none().with_project(project.path(), &[]);
        let elsewhere = tempfile::tempdir().unwrap();
        let other = Sources::none().with_project(project.path(), &[elsewhere.path().to_path_buf()]);
        for sources in [&untrusted, &other] {
            let error = resolve_in("project:greeter", home.path(), sources).unwrap_err();
            assert!(error.contains("ratio.trusted_projects"), "{error}");
            assert!(
                !list(home.path(), &[], sources)
                    .iter()
                    .any(|l| l.name.starts_with("project:"))
            );
        }
        let trusted = Sources::none().with_project(project.path(), &[project.path().to_path_buf()]);
        let found = resolve_in("project:greeter", home.path(), &trusted).unwrap();
        assert_eq!(found.source, "project");
        assert_eq!(found.program.name, "project:greeter");
        assert!(resolve_in("project:missing", home.path(), &trusted).is_err());
    }

    /// RH-9: a harness folder that is a link, or sits under one, is never read.
    #[cfg(unix)]
    #[test]
    fn a_linked_harness_folder_of_a_plugin_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let plugins = tempfile::tempdir().unwrap();
        let real = plugins.path().join("real");
        write_package(&real, "greeter");
        let acme = plugins.path().join("acme");
        std::fs::create_dir_all(&acme).unwrap();
        std::os::unix::fs::symlink(&real, acme.join("harnesses")).unwrap();
        let covered = Sources::none().with_plugins([("acme".to_owned(), acme)]);
        let error = resolve_in("plugin:acme/greeter", home.path(), &covered).unwrap_err();
        assert!(error.contains("link"), "{error}");
    }

    /// RH-9: a profile from a plugin or a project names a package of its own source or one
    /// `harness.offered` lists; the user's own profile names anything.
    #[test]
    fn a_foreign_profile_is_held_to_its_own_source_or_the_offered_list() {
        let home = tempfile::tempdir().unwrap();
        let plugins = tempfile::tempdir().unwrap();
        let acme = plugins.path().join("acme");
        write_package(&acme.join("harnesses"), "greeter");
        write_package(&home.path().join("harnesses"), "mine");
        let covered = Sources::none().with_plugins([("acme".to_owned(), acme)]);
        let agent = |origin: &str, harness: &str| {
            let text =
                format!("---\nname: p\ndescription: d\nharness: ratio:{harness}\n---\nBody.\n");
            imperium_extensions::agents::parse(&text, origin, Path::new("p.md"))
                .expect("parses")
                .0
        };
        let empty = BTreeMap::new();
        let pick = |origin: &str, harness: &str, offered: &[String]| {
            select(
                "p",
                &[agent(origin, harness)],
                &empty,
                home.path(),
                &covered,
                offered,
            )
        };
        // Its own plugin's package: fine. Another source's: refused unless offered.
        assert!(pick("plugin:acme", "plugin:acme/greeter", &[]).is_ok());
        let error = pick("plugin:other", "plugin:acme/greeter", &[]).unwrap_err();
        assert!(error.contains("harness.offered"), "{error}");
        assert!(pick("plugin:acme", "user:mine", &[]).is_err());
        assert!(pick("project", "user:mine", &[]).is_err());
        assert!(pick("plugin:acme", "user:mine", &["user:mine".to_owned()]).is_ok());
        assert!(
            pick(
                "plugin:other",
                "plugin:acme/greeter",
                &["plugin:acme/*".to_owned()]
            )
            .is_ok()
        );
        // A bare name is judged by what it resolves to.
        assert!(pick("project", "mine", &[]).is_err());
        // A file path is refused for a foreign profile, offered or not.
        let file = home.path().join("harnesses").join("x.ratio");
        std::fs::write(&file, GREETER).unwrap();
        let file = file.to_string_lossy().into_owned();
        assert!(pick("project", &file, &[]).is_err());
        assert!(pick("project", &file, &["project:*".to_owned()]).is_err());
        // The user's own profile and the built-in ones are not held to it.
        assert!(pick("user", "user:mine", &[]).is_ok());
        assert!(pick(imperium_extensions::BUILTIN_ORIGIN, "user:mine", &[]).is_ok());
    }
}
