//! Sessions started on git worktrees: each environment folder inside a git repository is
//! replaced by a new worktree of that repository on a new branch, so the session's changes stay
//! apart from the checkout the user works in. Folders outside a repository are used as they are.
//!
//! Where they go is a [`Layout`] built from `[worktrees]` (`location`, `base` and the limits)
//! and an environment's own worktree folder: `<folder>/<repo name>/<branch>` for the latter,
//! and otherwise inside the repository in `.worktrees/<branch>` (added to the repository's
//! `.git/info/exclude` so it is never committed), under the data folder, beside the
//! repository, or at a custom path. Removing one keeps its branch.
//!
//! The limits count the worktrees the daemon made: those in the folders it makes them in or
//! that a session records, not those on a branch with a given prefix.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use imperium_config::{Settings, WorktreeLocation};
use imperium_protocol::methods::SessionWorktree;
use imperium_tools::WorktreeGit;
use sha2::{Digest, Sha256};

/// Where a repository's worktrees go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// `<repo>/.worktrees/<branch>`, excluded from git.
    InRepo,
    /// `<dir>/<repo name>/<branch>`: an environment's own folder.
    Under(PathBuf),
    /// `<data>/worktrees/<repo name>-<8 hex of the repository path's hash>/<branch>`.
    Data(PathBuf),
    /// `<repo>/../<repo name>.worktrees/<branch>`.
    Sibling,
    /// An absolute template with `{repo}`, `{branch}`, `{session}` and `{task}`.
    Custom(String),
}

/// How worktrees are made: where, from what, and how many.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub place: Place,
    /// `worktrees.base`: `head`, `default` or a ref name.
    pub base: String,
    /// What the branch of a session's or writer's worktree starts with.
    pub prefix: String,
    pub max_worktrees: u32,
    pub max_disk_bytes: u64,
    /// The daemon's data folder, whose `worktrees` folder holds the worktrees of `data`.
    pub data_dir: Option<PathBuf>,
    /// The worktree folders sessions are recorded as working in. With the folders the daemon
    /// makes them in, these are the worktrees counted against the limits.
    pub recorded: Vec<String>,
    /// The session and writer task a worktree is for, for a custom path's `{session}`/`{task}`.
    pub session: String,
    pub task: String,
}

impl Layout {
    /// The defaults with the given folder as `<folder>/<repo>/<branch>` (no folder: in the
    /// repository): from `HEAD`, no more limits than the defaults. Sessions use
    /// [`Self::from_settings`]; this is for a writer set made without settings.
    pub fn legacy(dir: Option<&Path>) -> Layout {
        Layout {
            place: dir.map_or(Place::InRepo, |dir| Place::Under(dir.to_path_buf())),
            base: "head".into(),
            prefix: "imperium/".into(),
            max_worktrees: 20,
            max_disk_bytes: 50 << 30,
            data_dir: None,
            recorded: Vec::new(),
            session: String::new(),
            task: String::new(),
        }
    }

    /// The layout `settings` describe. `env_dir` is the environment's own worktree folder, which
    /// wins over `[worktrees]`; `data_dir` is the daemon's data folder.
    pub fn from_settings(
        settings: &Settings,
        env_dir: Option<PathBuf>,
        data_dir: &Path,
        session: &str,
    ) -> Layout {
        let tree = &settings.worktrees;
        let place = match env_dir {
            Some(dir) => Place::Under(dir),
            None => {
                let effective = tree.effective_location(&settings.sessions);
                match effective.location {
                    WorktreeLocation::InRepo => Place::InRepo,
                    WorktreeLocation::Data => Place::Data(data_dir.to_path_buf()),
                    WorktreeLocation::Sibling => Place::Sibling,
                    WorktreeLocation::Custom => Place::Custom(effective.custom_path),
                }
            }
        };
        Layout {
            place,
            base: tree.base.clone(),
            prefix: tree.branch_prefix.clone(),
            max_worktrees: tree.max_worktrees,
            max_disk_bytes: u64::from(tree.max_disk_gb) << 30,
            data_dir: Some(data_dir.to_path_buf()),
            recorded: Vec::new(),
            session: session.to_string(),
            task: String::new(),
        }
    }

    /// The same layout for a writer's task.
    pub fn for_task(&self, task: &str) -> Layout {
        Layout {
            task: task.to_string(),
            ..self.clone()
        }
    }

    /// The folder for `branch`'s worktree of `repo`. Does not make it.
    fn target(&self, repo: &Path, branch: &str) -> Result<PathBuf, String> {
        let name = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into());
        let folder = folder_name(branch);
        match &self.place {
            Place::InRepo => Ok(repo.join(".worktrees").join(folder)),
            Place::Under(dir) => Ok(dir.join(&name).join(folder)),
            Place::Data(data) => Ok(data_folder(data, repo, &name).join(folder)),
            Place::Sibling => {
                let parent = repo
                    .parent()
                    .ok_or_else(|| format!("{} has no parent folder", repo.display()))?;
                Ok(parent.join(format!("{name}.worktrees")).join(folder))
            }
            Place::Custom(template) => {
                let path = template
                    .replace("{repo}", &name)
                    .replace("{branch}", &folder)
                    .replace("{session}", &folder_name(&self.session))
                    .replace("{task}", &folder_name(&self.task));
                if path.contains('{') || path.contains('}') {
                    return Err(format!(
                        "worktrees.custom_path {template:?} has a placeholder other than \
                         {{repo}}, {{branch}}, {{session}} and {{task}}"
                    ));
                }
                Ok(PathBuf::from(path))
            }
        }
    }
}

/// `<data>/worktrees/<repo name>-<8 hex of the repository path's hash>`: where the worktrees of
/// `repo` go with `location = "data"`.
fn data_folder(data: &Path, repo: &Path, name: &str) -> PathBuf {
    let digest = Sha256::digest(plain(repo).as_bytes());
    let hash: String = digest
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    data.join("worktrees").join(format!("{name}-{hash}"))
}

/// `path` resolved as far as it exists (links and `..` followed), with what does not exist yet
/// put back on the end.
fn resolved(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut here = path;
    loop {
        if let Ok(found) = here.canonicalize() {
            let mut full = PathBuf::from(plain(&found));
            full.extend(missing.iter().rev());
            return full;
        }
        match (here.parent(), here.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                here = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// A folder as text for comparing: resolved ([`resolved`]), slash-separated, without a trailing
/// slash, and lower case on Windows (whose paths do not tell `C:\Repo` from `c:/repo`).
pub(crate) fn normalised(path: &Path) -> String {
    let mut text = plain(&resolved(path)).replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    if cfg!(windows) {
        text = text.to_lowercase();
    }
    text
}

/// Whether the normalised `folder` is `root` or inside it.
pub(crate) fn within(folder: &str, root: &str) -> bool {
    folder == root
        || folder
            .strip_prefix(root)
            .is_some_and(|rest| root.ends_with('/') || rest.starts_with('/'))
}

/// Runs git in `dir` with nothing from the repository's config able to run (hooks and
/// fsmonitor off, no network; [`crate::safe_git`]), returning its trimmed output or its error
/// message.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    crate::safe_git::run(crate::safe_git::command(dir).args(args))
        .map(|out| crate::safe_git::text(&out))
}

/// Refuses a repository whose own config names programs a checkout would run (filter drivers;
/// the review's commit list): `worktree add` checks files out in the daemon.
fn check_filters(repo: &Path) -> Result<(), String> {
    crate::review::check_repository_config(repo, crate::review::Step::Checkout, "add the worktree")
}

/// The top folder of the repository `folder` is in, if it is in one.
pub(crate) fn repository(folder: &Path) -> Option<PathBuf> {
    let top = git(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    // git prints forward slashes on Windows; compare canonical paths (written plainly, since
    // git does not take Windows' `\\?\` paths).
    let top = PathBuf::from(top).canonicalize().ok()?;
    Some(PathBuf::from(plain(&top)))
}

/// Whether `folder` looks like it is inside a git repository: it or a parent holds `.git`. A
/// cheap check for listings; starting worktrees asks git itself.
pub(crate) fn in_repository(folder: &Path) -> bool {
    folder.ancestors().any(|dir| dir.join(".git").exists())
}

/// The branch name as a single folder name.
fn folder_name(branch: &str) -> String {
    branch
        .chars()
        .map(|c| if c == '/' || c == '\\' { '-' } else { c })
        .collect()
}

/// A path as people write it: without Windows' `\\?\` prefix.
fn plain(path: &Path) -> String {
    let shown = path.display().to_string();
    match shown.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
        _ => shown,
    }
}

/// Adds `.worktrees/` to the repository's `info/exclude` unless it is there.
fn exclude_worktrees(repo: &Path) -> Result<(), String> {
    let common = git(repo, &["rev-parse", "--git-common-dir"])?;
    let common = if Path::new(&common).is_absolute() {
        PathBuf::from(common)
    } else {
        repo.join(common)
    };
    let info = common.join("info");
    std::fs::create_dir_all(&info).map_err(|error| error.to_string())?;
    let exclude = info.join("exclude");
    let text = std::fs::read_to_string(&exclude).unwrap_or_default();
    if text.lines().any(|line| line.trim() == ".worktrees/") {
        return Ok(());
    }
    let mut next = text;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(".worktrees/\n");
    std::fs::write(&exclude, next).map_err(|error| error.to_string())
}

/// Starts `folders` on worktrees on `branch`: each folder in a git repository gets a new
/// worktree (one per repository, shared by folders in the same one) and is replaced by the same
/// place inside it. Returns the folders to use and, for each replaced folder, its worktree. On
/// failure, worktrees already made are removed again.
pub(crate) fn create(
    folders: &[String],
    branch: &str,
    layout: &Layout,
) -> Result<(Vec<String>, Vec<SessionWorktree>), String> {
    // Each repository's worktree root and start commit, once made.
    let mut roots: Vec<(PathBuf, String, Option<String>)> = Vec::new();
    let mut records = Vec::new();
    let mut used = Vec::new();
    for folder in folders {
        let Some(repo) = repository(Path::new(folder)) else {
            used.push(folder.clone());
            continue;
        };
        let inside = Path::new(folder)
            .canonicalize()
            .ok()
            .and_then(|canonical| {
                PathBuf::from(plain(&canonical))
                    .strip_prefix(&repo)
                    .ok()
                    .map(Path::to_path_buf)
            })
            .unwrap_or_default();
        let (root, base) = match roots.iter().find(|(known, _, _)| *known == repo) {
            Some((_, root, base)) => (root.clone(), base.clone()),
            None => match make(&repo, branch, layout) {
                Ok((root, base)) => {
                    roots.push((repo.clone(), root.clone(), base.clone()));
                    (root, base)
                }
                Err(error) => {
                    for (repo, root, _) in &roots {
                        let _ = git(repo, &["worktree", "remove", "--force", root]);
                    }
                    return Err(format!("{folder}: {error}"));
                }
            },
        };
        let path = if inside.as_os_str().is_empty() {
            root
        } else {
            plain(&Path::new(&root).join(&inside))
        };
        used.push(path.clone());
        records.push(SessionWorktree {
            folder: folder.clone(),
            path,
            branch: branch.to_string(),
            repo: plain(&repo),
            base,
        });
    }
    Ok((used, records))
}

/// Whether `repo` is itself a linked worktree (its git folder is not the common one).
fn is_linked_worktree(repo: &Path) -> bool {
    let (Ok(dir), Ok(common)) = (
        git(repo, &["rev-parse", "--absolute-git-dir"]),
        git(
            repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ),
    ) else {
        return false;
    };
    match (
        Path::new(&dir).canonicalize(),
        Path::new(&common).canonicalize(),
    ) {
        (Ok(dir), Ok(common)) => dir != common,
        _ => dir != common,
    }
}

/// The commit a new worktree starts from, per `worktrees.base`: `None` is the repository's
/// current `HEAD`. A repository that is itself a linked worktree (a delegator's own) always
/// gives `None`, so a writer starts from where its delegator is.
fn start_point(repo: &Path, base: &str) -> Result<Option<String>, String> {
    if base == "head" || base.is_empty() || is_linked_worktree(repo) {
        return Ok(None);
    }
    if base == "default" {
        // The remote's default branch, else HEAD.
        let Ok(reference) = git(repo, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"]) else {
            return Ok(None);
        };
        return Ok(git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{reference}^{{commit}}"),
            ],
        )
        .ok());
    }
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base}^{{commit}}"),
        ],
    )
    .map(Some)
    .map_err(|_| format!("worktrees.base {base:?} is not a commit of this repository"))
}

/// Most entries one worktree's disk figure counts.
const WALK_LIMIT: usize = 200_000;
/// How long a worktree's disk figure is reused before the folder is walked again.
const FIGURE_LIFE: Duration = Duration::from_secs(300);

/// Bytes under `root`, not following links, and whether the walk stopped after `limit` entries
/// (so the figure is lower than the truth).
fn walk_bytes(root: &Path, limit: usize) -> (u64, bool) {
    let mut total = 0;
    let mut seen = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > limit {
                return (total, true);
            }
            // A directory entry's own type: a link is neither a directory nor a file here, so
            // it is never followed out of the worktree.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file()
                && let Ok(meta) = entry.metadata()
            {
                total += meta.len();
            }
        }
    }
    (total, false)
}

/// A disk figure: when it was measured, the bytes, and whether the walk stopped at its limit.
type Figure = (Instant, u64, bool);

/// The disk figures measured so far, by normalised folder.
fn figures() -> &'static Mutex<HashMap<String, Figure>> {
    static FIGURES: OnceLock<Mutex<HashMap<String, Figure>>> = OnceLock::new();
    FIGURES.get_or_init(Mutex::default)
}

/// Drops the disk figure kept for `tree`: a worktree was made or removed there, so what was
/// measured is not what is there.
fn forget_figure(tree: &Path) {
    figures()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&normalised(tree));
}

/// The bytes the worktree `tree` takes, and whether the walk stopped at its limit (so the
/// figure is lower than the truth), reused for [`FIGURE_LIFE`] so a busy repository's worktrees
/// are not walked for every new one or every listing. A walk that stops at its limit is logged:
/// the figure, and so the disk limit, then undercounts. Blocking: callers run it off the RPC
/// thread.
pub(crate) fn disk_use(tree: &Path) -> (u64, bool) {
    let figures = figures();
    let key = normalised(tree);
    if let Some((at, bytes, truncated)) = figures
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        && at.elapsed() < FIGURE_LIFE
    {
        return (*bytes, *truncated);
    }
    let (bytes, truncated) = walk_bytes(tree, WALK_LIMIT);
    if truncated {
        tracing::warn!(
            worktree = %tree.display(),
            limit = WALK_LIMIT,
            "the disk walk of a worktree stopped at its entry limit: worktrees.max_disk_gb counts less than the worktree takes"
        );
    }
    figures
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, (Instant::now(), bytes, truncated));
    (bytes, truncated)
}

/// The bytes the worktree `tree` takes ([`disk_use`]).
fn tree_bytes(tree: &Path) -> u64 {
    disk_use(tree).0
}

/// The folder a custom template starts with, up to its first placeholder (`/trees` for
/// `/trees/{repo}/{branch}`); `None` when that is no folder of its own (a drive or `/`).
fn custom_root(template: &str) -> Option<PathBuf> {
    let fixed = &template[..template.find('{').unwrap_or(template.len())];
    let root = Path::new(fixed.get(..fixed.rfind(['/', '\\'])?)?);
    root.components()
        .any(|part| matches!(part, Component::Normal(_)))
        .then(|| root.to_path_buf())
}

/// The folders the daemon makes worktrees of `repo` in, wherever `[worktrees]` has pointed
/// them: each place, not only the current one, so a changed `location` still counts what it
/// made before.
fn made_roots(repo: &Path, layout: &Layout) -> Vec<PathBuf> {
    let name = repo
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let mut roots = vec![repo.join(".worktrees")];
    if let Some(parent) = repo.parent() {
        roots.push(parent.join(format!("{name}.worktrees")));
    }
    if let Some(data) = &layout.data_dir {
        roots.push(data_folder(data, repo, &name));
    }
    match &layout.place {
        Place::Under(dir) => roots.push(dir.join(&name)),
        Place::Custom(template) => roots.extend(custom_root(template)),
        Place::InRepo | Place::Data(_) | Place::Sibling => {}
    }
    roots
}

/// The linked worktrees of `repo` the daemon made, as folders: those in a folder it makes them
/// in ([`made_roots`]) or that a session or writer records ([`Layout::recorded`]). A worktree
/// the user made, on whatever branch, is not counted, and one the daemon made is whatever its
/// branch is called.
fn made_worktrees(repo: &Path, layout: &Layout) -> Vec<PathBuf> {
    let Ok(listed) = git(repo, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };
    let roots: Vec<String> = made_roots(repo, layout)
        .iter()
        .map(|root| normalised(root))
        .collect();
    let recorded: Vec<String> = layout
        .recorded
        .iter()
        .map(|path| normalised(Path::new(path)))
        .collect();
    listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        // The first is the main checkout.
        .skip(1)
        .filter(|folder| {
            let here = normalised(Path::new(folder));
            roots.iter().any(|root| within(&here, root))
                || recorded.iter().any(|path| within(path, &here))
        })
        .map(PathBuf::from)
        .collect()
}

/// Refuses a new worktree of `repo` above the layout's limits.
fn check_limits(repo: &Path, layout: &Layout) -> Result<(), String> {
    let made = made_worktrees(repo, layout);
    if made.len() >= layout.max_worktrees as usize {
        return Err(format!(
            "{} already has {} worktrees made by Imperium (worktrees.max_worktrees = {}); remove \
             some or raise the limit",
            repo.display(),
            made.len(),
            layout.max_worktrees
        ));
    }
    if !made.is_empty() {
        let used: u64 = made.iter().map(|tree| tree_bytes(tree)).sum();
        if used >= layout.max_disk_bytes {
            return Err(format!(
                "the worktrees of {} take {} MiB (worktrees.max_disk_gb = {} GB); remove some or \
                 raise the limit",
                repo.display(),
                used >> 20,
                layout.max_disk_bytes >> 30
            ));
        }
    }
    Ok(())
}

/// Makes the worktree for `repo`, returning its folder and the commit it started from.
fn make(repo: &Path, branch: &str, layout: &Layout) -> Result<(String, Option<String>), String> {
    check_limits(repo, layout)?;
    let path = layout.target(repo, branch)?;
    // A custom folder inside the repository would show in its status (it is not excluded).
    if matches!(layout.place, Place::Custom(_)) && within(&normalised(&path), &normalised(repo)) {
        return Err(format!(
            "worktrees.custom_path puts the worktree at {} inside the repository {}; choose a \
             folder outside it",
            path.display(),
            repo.display()
        ));
    }
    // Everything that can refuse comes before anything is written.
    check_filters(repo)?;
    let start = start_point(repo, &layout.base)?;
    add(repo, branch, &path, start.as_deref(), true, layout)
}

/// Runs `git worktree add` for `path` and checks it out: on a new `branch` from `start`, or on
/// the existing `branch` when `new_branch` is false.
fn add(
    repo: &Path,
    branch: &str,
    path: &Path,
    start: Option<&str>,
    new_branch: bool,
    layout: &Layout,
) -> Result<(String, Option<String>), String> {
    if layout.place == Place::InRepo {
        exclude_worktrees(repo)?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let shown = plain(path);
    // Nothing is checked out by `worktree add` itself: the git it starts for the checkout reads
    // the config under the new worktree's own folder and branch (`includeIf "gitdir:"` and
    // `"onbranch:"`), which the check and the driver listing here, in `repo`, do not see.
    let mut command = vec!["worktree", "add", "--no-checkout"];
    if new_branch {
        command.extend(["-b", branch, "--", &shown]);
        command.extend(start);
    } else {
        command.extend(["--", &shown, branch]);
    }
    git(repo, &command)?;
    forget_figure(path);
    if let Err(error) = check_out(Path::new(&shown)) {
        // The branch is kept, as removing a session's worktrees keeps it.
        let _ = git(repo, &["worktree", "remove", "--force", "--", &shown]);
        return Err(error);
    }
    let base = git(Path::new(&shown), &["rev-parse", "HEAD"]).ok();
    Ok((shown, base))
}

/// A worktree made for one named branch.
pub(crate) struct Added {
    pub(crate) path: String,
    /// The commit it was made from.
    pub(crate) base: Option<String>,
    /// Whether the branch was created with it.
    pub(crate) new_branch: bool,
}

/// Makes a worktree of `repo` on `branch`, in the folder the layout derives for it: an existing
/// branch is checked out, a new one starts at `base` (else where the layout says). `allowed`
/// judges the resolved folder before anything is written.
pub(crate) fn add_for_branch(
    repo: &Path,
    branch: &str,
    base: Option<&str>,
    layout: &Layout,
    allowed: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Added, String> {
    let reference = format!("refs/heads/{branch}");
    if branch.starts_with('-') || git(repo, &["check-ref-format", &reference]).is_err() {
        return Err(format!("{branch:?} is not a branch name"));
    }
    let new_branch = git(repo, &["rev-parse", "--verify", "--quiet", &reference]).is_err();
    let listed = git(repo, &["worktree", "list", "--porcelain"])?;
    let held = format!("branch {reference}");
    if let Some(at) = listed.split("\n\n").find_map(|entry| {
        let mut lines = entry.lines().map(str::trim_end);
        let folder = lines.next()?.strip_prefix("worktree ")?;
        lines.any(|line| line == held).then_some(folder)
    }) {
        return Err(format!(
            "the branch {branch} is already checked out at {at}"
        ));
    }
    let start = match base {
        Some(_) if !new_branch => {
            return Err(format!(
                "the branch {branch} exists, so it is checked out as it is; leave base out"
            ));
        }
        Some(base) => Some(
            git(
                repo,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &format!("{base}^{{commit}}"),
                ],
            )
            .map_err(|_| format!("base {base:?} is not a commit of this repository"))?,
        ),
        None if new_branch => start_point(repo, &layout.base)?,
        None => None,
    };
    check_limits(repo, layout)?;
    let path = contained(repo, layout, &layout.target(repo, branch)?)?;
    if matches!(layout.place, Place::Custom(_)) && within(&normalised(&path), &normalised(repo)) {
        return Err("worktrees.custom_path puts the worktree inside the repository".into());
    }
    allowed(&resolved(&path))?;
    check_filters(repo)?;
    let (path, base) = add(repo, branch, &path, start.as_deref(), new_branch, layout)?;
    Ok(Added {
        path,
        base,
        new_branch,
    })
}

/// `target`, refused unless it lies below the folder the layout makes worktrees in by plain
/// names only, with no link or junction on the way there.
fn contained(repo: &Path, layout: &Layout, target: &Path) -> Result<PathBuf, String> {
    let root = match &layout.place {
        Place::InRepo => Some(repo.to_path_buf()),
        Place::Under(dir) | Place::Data(dir) => Some(dir.clone()),
        Place::Sibling => repo.parent().map(Path::to_path_buf),
        Place::Custom(template) => custom_root(template),
    };
    let outside = || {
        format!(
            "{} is not inside the worktree folder; nothing was made",
            target.display()
        )
    };
    let root = root.filter(|root| root.is_absolute()).ok_or_else(outside)?;
    let below = target.strip_prefix(&root).map_err(|_| outside())?;
    let mut here = root;
    for part in below.components() {
        let Component::Normal(name) = part else {
            return Err(outside());
        };
        here.push(name);
        if std::fs::symlink_metadata(&here).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!(
                "{} is a link or junction; a worktree is not made through one",
                here.display()
            ));
        }
    }
    Ok(here)
}

/// Checks out the new worktree `tree`'s branch, after checking its config as git sees it there
/// ([`check_filters`]), with the drivers it names neutralised there ([`crate::safe_git::command`]).
fn check_out(tree: &Path) -> Result<(), String> {
    check_filters(tree)?;
    git(tree, &["reset", "-q", "--hard", "HEAD"]).map(|_| ())
}

/// The folders a resumed session uses: each folder recorded with a worktree is replaced by it.
pub(crate) fn apply(folders: &[String], worktrees: &[SessionWorktree]) -> Vec<String> {
    folders
        .iter()
        .map(|folder| {
            worktrees
                .iter()
                .find(|tree| tree.folder == *folder)
                .map_or_else(|| folder.clone(), |tree| tree.path.clone())
        })
        .collect()
}

/// The linked worktree (from the repository's own list) that holds the recorded folder `path`.
/// Refused when a link stands at the recorded folder or between it and that worktree's top:
/// the folder would then lead into some other worktree.
pub(crate) fn registered_root(repo: &Path, path: &Path) -> Result<String, String> {
    let listed = git(repo, &["worktree", "list", "--porcelain"])?;
    let wanted = path
        .canonicalize()
        .map_err(|error| format!("the worktree is gone: {error}"))?;
    let (_, root, canonical_root) = listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        // The first is the main checkout, which is never removed.
        .skip(1)
        .filter_map(|tree| {
            let canonical = Path::new(tree).canonicalize().ok()?;
            wanted
                .starts_with(&canonical)
                .then(|| (canonical.components().count(), plain(&canonical), canonical))
        })
        .max()
        .ok_or_else(|| "not a linked worktree of its repository".to_string())?;
    let moved = "a link stands at the recorded worktree folder; remove the worktree by hand";
    // The recorded folder itself, as its parent sees it.
    let through_parent = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => parent.canonicalize().ok().map(|p| p.join(name)),
        _ => None,
    };
    if through_parent.as_ref() != Some(&wanted) {
        return Err(moved.into());
    }
    // And each folder from the worktree's top down to it.
    let depth = wanted
        .strip_prefix(&canonical_root)
        .map_or(0, |inside| inside.components().count());
    if path.ancestors().take(depth + 1).any(|folder| {
        std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.file_type().is_symlink())
    }) {
        return Err(moved.into());
    }
    Ok(root)
}

/// What commands in the OS tier may use of git outside the worktrees `records`, which the daemon
/// made. A record that cannot be verified gets nothing, so its commands cannot commit.
pub(crate) fn command_git(records: &[SessionWorktree]) -> Vec<WorktreeGit> {
    records
        .iter()
        .filter_map(|record| match worktree_git(record) {
            Ok(git) => Some(git),
            Err(reason) => {
                tracing::warn!(
                    worktree = %record.path,
                    %reason,
                    "the sandbox does not open the git folder of this worktree"
                );
                None
            }
        })
        .collect()
}

/// The git folders of `record`'s worktree, found from the repository the daemon recorded and
/// never from the worktree's `.git` file, which a session can rewrite.
fn worktree_git(record: &SessionWorktree) -> Result<WorktreeGit, String> {
    let repo = Path::new(&record.repo);
    let root = registered_root(repo, Path::new(&record.path))?;
    let (common, own) = git_folders(repo, Path::new(&root))?;
    // What tells git where its repository, worktree and config are. An empty `config.worktree`
    // is made where there is none, so that a command cannot make one.
    match std::fs::File::create_new(own.join("config.worktree")) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(format!("config.worktree could not be made: {error}"));
        }
        _ => {}
    }
    let read_only: Vec<PathBuf> = ["commondir", "gitdir", "config.worktree"]
        .iter()
        .map(|name| own.join(name))
        .collect();
    // A link could be replaced, and its target is not what a read-only mount would hold.
    if !read_only
        .iter()
        .all(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
    {
        return Err("the worktree's git folder holds something other than its own files".into());
    }
    // A link among them could lead anywhere, so only real folders are opened.
    let writable = ["objects", "refs", "logs", "reftable"]
        .iter()
        .map(|name| common.join(name))
        .chain([own.clone()])
        .filter(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()))
        .collect();
    Ok(WorktreeGit {
        common,
        writable,
        read_only,
    })
}

/// The repository's common git folder and, inside it, the one folder git keeps for the linked
/// worktree at `root`, refused unless that folder's `commondir` leads back to the former: a
/// sandboxed command can write there, and git reads its config from wherever `commondir` says.
fn git_folders(repo: &Path, root: &Path) -> Result<(PathBuf, PathBuf), String> {
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let common = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let common = Path::new(&common)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let own: Vec<PathBuf> = std::fs::read_dir(common.join("worktrees"))
        .map_err(|error| error.to_string())?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|admin| {
            std::fs::read_to_string(admin.join("gitdir")).is_ok_and(|named| {
                admin
                    .join(named.trim())
                    .parent()
                    .and_then(|tree| tree.canonicalize().ok())
                    .is_some_and(|tree| tree == root)
            })
        })
        .collect();
    let [own] = own.as_slice() else {
        return Err(format!(
            "{} git folders claim the worktree, not one",
            own.len()
        ));
    };
    if !crate::safe_git::names_common(own, &common) {
        return Err(
            "its git folder's `commondir` does not name the repository; \
                    remove the worktree by hand"
                .into(),
        );
    }
    Ok((common, own.clone()))
}

/// Whether git's own folder for the worktree `tree` is one of `repo`'s linked-worktree folders
/// (`<common dir>/worktrees/<name>`). A session can rewrite the `.git` file in its worktree to
/// point at another repository, whose status would then be read as the worktree's.
fn belongs_to(tree: &Path, repo: &Path) -> bool {
    let (Ok(dir), Ok(common)) = (
        git(tree, &["rev-parse", "--absolute-git-dir"]),
        git(
            repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        ),
    ) else {
        return false;
    };
    let wanted = normalised(&Path::new(&common).join("worktrees"));
    Path::new(&dir)
        .parent()
        .is_some_and(|parent| normalised(parent) == wanted)
}

/// Whether a submodule of the worktree `tree` is checked out (its folder holds anything).
/// `git status` is told to ignore submodules, so what is changed inside one would not show.
pub(crate) fn has_populated_submodule(tree: &Path) -> bool {
    let Ok(listed) =
        crate::safe_git::run(crate::safe_git::command(tree).args(["ls-files", "--stage", "-z"]))
    else {
        // Unreadable: assume there is.
        return true;
    };
    String::from_utf8_lossy(&listed)
        .split('\0')
        // `<mode> <object> <stage>\t<path>`; a submodule is a `160000` entry.
        .filter_map(|entry| entry.strip_prefix("160000 "))
        .filter_map(|entry| entry.split_once('\t'))
        .any(|(_, path)| {
            std::fs::read_dir(tree.join(path)).is_ok_and(|mut folder| folder.next().is_some())
        })
}

/// Whether the worktree `record`, which is registered at `root` ([`registered_root`], checked by
/// the caller first), holds work that removing it would lose: uncommitted changes, a checked-out
/// submodule, or commits its start commit lacks (all of them, when the start commit was not
/// recorded). Files git ignores are not looked at, so they are not protected. A worktree git
/// cannot vouch for as one of the repository's own counts as holding work.
pub(crate) fn holds_work(record: &SessionWorktree, root: &Path) -> bool {
    if !root.is_dir() {
        return false;
    }
    if !belongs_to(root, Path::new(&record.repo)) {
        return true;
    }
    let dirty = crate::safe_git::run(&mut crate::safe_git::status(root))
        .map_or(true, |status| !crate::safe_git::text(&status).is_empty());
    if dirty || has_populated_submodule(root) {
        return true;
    }
    match &record.base {
        Some(base) => git(root, &["rev-list", "--count", &format!("{base}..HEAD")])
            .map_or(true, |count| count != "0"),
        None => true,
    }
}

/// What automatic cleanup did with a set of worktrees.
#[derive(Debug, Default)]
pub struct Cleaned {
    pub removed: Vec<String>,
    /// Worktrees kept because they hold work (`worktrees.keep_unmerged`), as `<folder>`.
    pub kept: Vec<String>,
    pub failed: Vec<String>,
}

/// Removes the worktrees `records` name, except, with `keep_unmerged`, those that hold work
/// ([`holds_work`]). Branches are kept. A record whose folder is not a linked worktree of its
/// repository is never asked about its work (git there would answer for whatever its `.git`
/// names): it is left to [`remove`], which reports it as failed.
pub(crate) fn remove_unless_unmerged(records: &[SessionWorktree], keep_unmerged: bool) -> Cleaned {
    let mut cleaned = Cleaned::default();
    let mut doomed = Vec::new();
    for record in records {
        let holds = keep_unmerged
            && registered_root(Path::new(&record.repo), Path::new(&record.path))
                .is_ok_and(|root| holds_work(record, Path::new(&root)));
        if holds {
            cleaned.kept.push(record.path.clone());
        } else {
            doomed.push(record.clone());
        }
    }
    let (removed, failed) = remove(&doomed);
    cleaned.removed = removed;
    cleaned.failed = failed;
    cleaned
}

/// Removes the worktrees `records` name (one per repository, whatever is in them), keeping
/// their branches. Returns the folders removed and the failures.
pub(crate) fn remove(records: &[SessionWorktree]) -> (Vec<String>, Vec<String>) {
    let mut removed: Vec<String> = Vec::new();
    let mut failed = Vec::new();
    for record in records {
        // The worktree is looked up in the repository's own list (never by asking git inside
        // the session's folder, whose `.git` the session could have rewritten): the linked
        // worktree that holds the recorded path.
        let root = match registered_root(Path::new(&record.repo), Path::new(&record.path)) {
            Ok(root) => root,
            Err(error) => {
                failed.push(format!("{}: {error}", record.path));
                continue;
            }
        };
        let same = |known: &String| {
            Path::new(known).canonicalize().ok() == Path::new(&root).canonicalize().ok()
        };
        if removed.iter().any(same) {
            continue;
        }
        match remove_tree(Path::new(&record.repo), &root, true) {
            Ok(()) => {
                forget_figure(Path::new(&root));
                removed.push(root);
            }
            Err(error) => failed.push(format!("{root}: {error}")),
        }
    }
    (removed, failed)
}

/// One worktree git lists for a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    /// The folder, as git spells it.
    pub(crate) path: String,
    /// The commit HEAD is at.
    pub(crate) head: Option<String>,
    /// The branch checked out (short name); `None` when detached.
    pub(crate) branch: Option<String>,
    /// Whether it is the repository's main checkout (git lists it first).
    pub(crate) main: bool,
}

/// The worktrees of the repository `repo` is in (its main checkout first), without those whose
/// folder is gone (prunable) and bare repositories.
pub(crate) fn listed(repo: &Path) -> Result<Vec<Listed>, String> {
    let text = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut found = Vec::new();
    for (index, block) in text.split("\n\n").enumerate() {
        let mut path = None;
        let mut head = None;
        let mut branch = None;
        let mut skip = false;
        for line in block.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(folder) = line.strip_prefix("worktree ") {
                path = Some(folder.to_string());
            } else if let Some(sha) = line.strip_prefix("HEAD ") {
                head = Some(sha.to_string()).filter(|sha| sha.chars().any(|c| c != '0'));
            } else if let Some(name) = line.strip_prefix("branch ") {
                branch = Some(name.strip_prefix("refs/heads/").unwrap_or(name).to_string());
            } else if line == "bare" || line.starts_with("prunable") {
                skip = true;
            }
        }
        if let Some(path) = path
            && !skip
        {
            found.push(Listed {
                path,
                head,
                branch,
                main: index == 0,
            });
        }
    }
    Ok(found)
}

/// Whether the worktree at `tree` has uncommitted changes or untracked files (a folder that
/// cannot be read counts as dirty).
pub(crate) fn is_dirty(tree: &Path) -> bool {
    if !tree.is_dir() {
        return false;
    }
    crate::safe_git::run(&mut crate::safe_git::status(tree))
        .map_or(true, |status| !crate::safe_git::text(&status).is_empty())
}

/// The commit a worktree's base line is at now, per `worktrees.base`: the remote's default
/// branch, a named ref, or the repository's own `HEAD`.
pub(crate) fn base_tip(repo: &Path, base: &str) -> Option<String> {
    match start_point(repo, base) {
        Ok(Some(commit)) => Some(commit),
        _ => git(repo, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .ok()
            .filter(|sha| !sha.is_empty()),
    }
}

/// How far the commit `head` is ahead of and behind `target`, counted in `repo` (commits `head`
/// has that `target` lacks, and the other way round); `None` when git could not count them.
pub(crate) fn divergence(repo: &Path, target: &str, head: &str) -> Option<(u32, u32)> {
    let counts = git(
        repo,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{target}...{head}"),
        ],
    )
    .ok()?;
    let mut numbers = counts.split_whitespace().map(|n| n.parse::<u32>().ok());
    let behind = numbers.next().flatten()?;
    let ahead = numbers.next().flatten()?;
    Some((ahead, behind))
}

/// The best common ancestor of two commits.
pub(crate) fn merge_base(repo: &Path, one: &str, other: &str) -> Option<String> {
    git(repo, &["merge-base", one, other])
        .ok()
        .filter(|sha| !sha.is_empty())
}

/// `git worktree remove` of the listed worktree `root`, refused unless git's own folder for it
/// still names `repo` ([`git_folders`]), with the drivers git sees in the worktree neutralised
/// too: git runs a status there first (unless `force`).
fn remove_tree(repo: &Path, root: &str, force: bool) -> Result<(), String> {
    let canonical = Path::new(root)
        .canonicalize()
        .map_err(|error| format!("the worktree is gone: {error}"))?;
    git_folders(repo, &canonical)?;
    let mut command = crate::safe_git::command_also(repo, Path::new(root));
    command.args(["worktree", "remove"]);
    if force {
        command.arg("--force");
    }
    command.args(["--", root]);
    crate::safe_git::run(&mut command).map(|_| ())
}

/// Removes the linked worktree at `path` of `repo`: looked up in the repository's own list
/// ([`registered_root`]) and removed with `git worktree remove` (`--force` with `force`, which
/// takes uncommitted changes with it). Its branch stays. Returns the folder removed.
pub(crate) fn remove_one(repo: &Path, path: &Path, force: bool) -> Result<String, String> {
    let root = registered_root(repo, path)?;
    remove_tree(repo, &root, force)?;
    forget_figure(Path::new(&root));
    Ok(root)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repository with one commit, and its top folder.
    fn repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let top = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
        run(&top, &["init", "-q"]);
        run(&top, &["config", "core.autocrlf", "false"]);
        std::fs::write(top.join("a.txt"), "a\n").unwrap();
        run(&top, &["add", "-A"]);
        run(&top, &["commit", "-q", "-m", "init"]);
        (dir, top)
    }

    /// A repository whose `.txt` files use the filter `x`, with a linked worktree beside it.
    fn repo_with_worktree() -> (tempfile::TempDir, PathBuf, PathBuf, tempfile::TempDir) {
        let (dir, top) = repo();
        std::fs::write(top.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        run(&top, &["add", "-A"]);
        run(&top, &["commit", "-q", "-m", "attributes"]);
        let outside = tempfile::tempdir().unwrap();
        let tree = PathBuf::from(plain(&outside.path().canonicalize().unwrap())).join("tree");
        run(
            &top,
            &["worktree", "add", "-q", "-b", "side", &plain(&tree)],
        );
        (dir, top, tree, outside)
    }

    /// Makes a status in `tree` compare `a.txt` by content again, which runs its clean filter.
    fn touch(tree: &Path) {
        std::fs::File::options()
            .write(true)
            .open(tree.join("a.txt"))
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000))
            .unwrap();
    }

    /// A filter that leaves `marker` behind when git runs it.
    fn marking_config(marker: &Path) -> String {
        let marker = plain(marker).replace('\\', "/");
        format!("[filter \"x\"]\n\tclean = \"echo ran >'{marker}'; cat\"\n")
    }

    #[test]
    fn a_redirected_commondir_refuses_removal_and_runs_nothing() {
        let (_dir, top, tree, outside) = repo_with_worktree();
        let marker = outside.path().join("marker");
        // Another repository's folder, holding a config of its own.
        let other = outside.path().join("other");
        run(
            &top,
            &["clone", "-q", "--bare", &plain(&top), &plain(&other)],
        );
        let mut config = std::fs::read_to_string(other.join("config")).unwrap();
        config.push_str(&marking_config(&marker));
        config = config.replace("bare = true", "bare = false");
        std::fs::write(other.join("config"), config).unwrap();
        let own = top.join(".git").join("worktrees").join("tree");
        std::fs::write(
            own.join("commondir"),
            format!("{}\n", plain(&other).replace('\\', "/")),
        )
        .unwrap();
        touch(&tree);

        for force in [false, true] {
            let refused = remove_one(&top, &tree, force).unwrap_err();
            assert!(refused.contains("commondir"), "{refused}");
        }
        let refused = git(&tree, &["status", "--porcelain"]).unwrap_err();
        assert!(refused.contains("commondir"), "{refused}");
        let record = SessionWorktree {
            folder: plain(&top),
            repo: plain(&top),
            path: plain(&tree),
            branch: "side".into(),
            base: None,
        };
        assert!(command_git(std::slice::from_ref(&record)).is_empty());
        let (removed, failed) = remove(&[record]);
        assert!(removed.is_empty() && failed.len() == 1, "{failed:?}");
        assert!(tree.join("a.txt").is_file());
        assert!(!marker.exists());
    }

    #[test]
    fn removal_neutralises_the_drivers_only_the_worktree_sees() {
        let (_dir, top, tree, outside) = repo_with_worktree();
        let marker = outside.path().join("marker");
        run(&top, &["config", "extensions.worktreeConfig", "true"]);
        let own = top.join(".git").join("worktrees").join("tree");
        std::fs::write(own.join("config.worktree"), marking_config(&marker)).unwrap();
        touch(&tree);

        remove_one(&top, &tree, false).unwrap();
        assert!(!marker.exists());
        assert!(!tree.exists());
    }

    #[test]
    fn a_custom_template_is_rooted_at_its_fixed_start() {
        assert_eq!(
            custom_root("/trees/{repo}/{branch}"),
            Some(PathBuf::from("/trees"))
        );
        assert_eq!(custom_root("/a/b/{session}"), Some(PathBuf::from("/a/b")));
        // No folder of its own to count worktrees in.
        assert_eq!(custom_root("/{repo}"), None);
        assert_eq!(custom_root("{repo}"), None);
    }

    #[test]
    fn folders_are_compared_as_normalised_text() {
        assert!(within("/a/b", "/a/b"));
        assert!(within("/a/b/c", "/a/b"));
        assert!(!within("/a/bc", "/a/b"));
        let base = tempfile::tempdir().unwrap();
        let plain_spelling = normalised(&base.path().join("x"));
        // `..` and a trailing slash name the same folder, and a folder that is not there yet
        // is resolved through the part that is.
        std::fs::create_dir(base.path().join("y")).unwrap();
        let odd = format!("{}/y/../x/", base.path().display());
        assert_eq!(normalised(Path::new(&odd)), plain_spelling);
        assert!(!plain_spelling.contains('\\'));
        if cfg!(windows) {
            assert_eq!(plain_spelling, plain_spelling.to_lowercase());
        }
    }

    #[test]
    fn the_limits_count_the_worktrees_the_daemon_made_whatever_their_branches_are_called() {
        let (_keep, top) = repo();
        let layout = Layout::legacy(None);
        let (_, records) = create(&[plain(&top)], "feature/x", &layout).unwrap();
        assert_eq!(records.len(), 1);
        // One the user made by hand on a branch with the daemon's prefix is not counted.
        let outside = tempfile::tempdir().unwrap();
        let theirs = outside.path().join("theirs");
        run(
            &top,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "imperium/by-hand",
                "--",
                &plain(&theirs),
            ],
        );
        let made = made_worktrees(&top, &layout);
        assert_eq!(made.len(), 1, "{made:?}");
        assert!(
            normalised(&made[0]).ends_with("/.worktrees/feature-x"),
            "{made:?}"
        );
        // One a session records is.
        let mut recorded = layout.clone();
        recorded.recorded = vec![plain(&theirs)];
        assert_eq!(made_worktrees(&top, &recorded).len(), 2);
    }

    #[test]
    fn a_custom_folder_inside_the_repository_is_refused_before_anything_is_made() {
        let (_keep, top) = repo();
        let inside = format!("{}/trees/{{branch}}", plain(&top));
        let layout = Layout {
            place: Place::Custom(inside),
            ..Layout::legacy(None)
        };
        let refused = create(&[plain(&top)], "imperium/x", &layout).unwrap_err();
        assert!(refused.contains("inside the repository"), "{refused}");
        assert!(!top.join("trees").exists(), "no folder was made");
    }

    /// A plain folder (no placeholders) is resolved as `<folder>/{repo}/{branch}` by the one
    /// resolver, and the inside-the-repository refusal applies to it as to a template.
    #[test]
    fn a_plain_custom_folder_resolves_with_repo_and_branch_and_is_refused_inside_the_repository() {
        let (_keep, top) = repo();
        let data = tempfile::tempdir().unwrap();
        let settings = |folder: &str| {
            let toml = format!("[worktrees]\nlocation = 'custom'\ncustom_path = '{folder}'");
            imperium_config::Config::from_layers([
                imperium_config::Layer::defaults(),
                imperium_config::Layer::new(
                    imperium_config::Source::User("u".into()),
                    toml.parse().unwrap(),
                ),
            ])
            .settings()
            .unwrap()
        };
        let outside = tempfile::tempdir().unwrap();
        let layout =
            Layout::from_settings(&settings(&plain(outside.path())), None, data.path(), "s");
        let name = top.file_name().unwrap().to_string_lossy().into_owned();
        let target = layout.target(&top, "imperium/x").unwrap();
        assert_eq!(
            normalised(&target),
            normalised(&outside.path().join(&name).join(folder_name("imperium/x")))
        );

        let inside = Layout::from_settings(
            &settings(&format!("{}/trees", plain(&top))),
            None,
            data.path(),
            "s",
        );
        let refused = create(&[plain(&top)], "imperium/x", &inside).unwrap_err();
        assert!(refused.contains("inside the repository"), "{refused}");
        assert!(!top.join("trees").exists(), "no folder was made");
    }

    #[test]
    fn a_checked_out_submodule_is_work_and_an_unregistered_folder_is_never_asked() {
        let (_keep, top) = repo();
        // A gitlink is all `git ls-files` needs to list a submodule.
        let head = git(&top, &["rev-parse", "HEAD"]).unwrap();
        run(
            &top,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{head},sub"),
            ],
        );
        run(&top, &["commit", "-q", "-m", "sub"]);
        let (_, records) = create(&[plain(&top)], "imperium/t", &Layout::legacy(None)).unwrap();
        let root = PathBuf::from(registered_root(&top, Path::new(&records[0].path)).unwrap());
        assert!(
            !holds_work(&records[0], &root),
            "a clean worktree holds none"
        );
        // What is inside a submodule does not show in `git status`.
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("x.txt"), "x\n").unwrap();
        assert!(holds_work(&records[0], &root));
        let cleaned = remove_unless_unmerged(&records, true);
        assert_eq!(cleaned.kept.len(), 1, "{cleaned:?}");
        assert!(cleaned.removed.is_empty());
        std::fs::remove_file(root.join("sub").join("x.txt")).unwrap();
        let cleaned = remove_unless_unmerged(&records, true);
        assert_eq!(cleaned.removed.len(), 1, "{cleaned:?}");

        // A folder the repository does not list is reported as failed, not asked about its work.
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("note.txt"), "n\n").unwrap();
        let stray = SessionWorktree {
            folder: plain(other.path()),
            path: plain(other.path()),
            branch: "imperium/stray".into(),
            repo: plain(&top),
            base: None,
        };
        let cleaned = remove_unless_unmerged(&[stray], true);
        assert!(
            cleaned.kept.is_empty() && cleaned.removed.is_empty(),
            "{cleaned:?}"
        );
        assert_eq!(cleaned.failed.len(), 1);
        assert!(other.path().join("note.txt").is_file());
    }
}
