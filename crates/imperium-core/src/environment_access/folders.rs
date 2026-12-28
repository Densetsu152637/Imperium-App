//! Which folders an environment may never be given, whoever asks and whatever a rule says: the
//! filesystem root, the user's home folder (or any folder holding it), system folders, the
//! stores of credentials and sign-ins, and the daemon's own data. A folder is checked as given
//! and again as it resolves, so a link cannot lead round the list.

use std::path::{Path, PathBuf};

use imperium_policy::permissions::{home_dir, refused_access, refused_write};
use imperium_protocol::methods::UNSORTED_ENVIRONMENT;

use crate::state::DaemonState;

/// How a listed path blocks a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Block {
    /// The folder is the path, inside it, or holds it.
    Around,
    /// The folder is the path or holds it (a folder inside it is fine).
    Holding,
    /// The path is `workspaces.root`: the folder is the path, holds it, or is an environment's
    /// working folder in it (its memory and its sessions' scratch folders) or inside one. The
    /// user may keep projects next to those (the server image's `/workspaces`), which are fine.
    /// The names are the ids of the environments there are.
    WorkingFolders(Vec<String>),
}

impl Block {
    /// Whether a folder inside the path is blocked; `rest` is what follows the path, folded.
    fn covers(&self, rest: &str) -> bool {
        match self {
            Block::Around => true,
            Block::Holding => false,
            Block::WorkingFolders(ids) => names_working_folder(rest, ids),
        }
    }
}

/// Whether `rest`, a path relative to `workspaces.root`, is an environment's working folder or
/// inside one. An environment's folder is named by its id, so besides the `ids` there are, the
/// folder of the sessions outside every environment counts and every name shaped like a generated
/// id: a deleted environment's memory stays on disk. A `..` could lead into one, so it is refused.
fn names_working_folder(rest: &str, ids: &[String]) -> bool {
    let mut parts = rest
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .peekable();
    let first = parts.peek().copied();
    parts.any(|part| part == "..")
        || first.is_none_or(|name| {
            name.eq_ignore_ascii_case(UNSORTED_ENVIRONMENT)
                || crate::environments::is_generated_id(name)
                || ids.iter().any(|id| name.eq_ignore_ascii_case(id))
        })
}

/// A path no environment may reach, and why.
#[derive(Debug, Clone)]
pub(super) struct Protected {
    path: PathBuf,
    block: Block,
    why: &'static str,
    /// A folder inside which `path` blocks nothing (the user's own home, inside the folder of
    /// everyone's homes).
    except: Vec<PathBuf>,
}

/// Folders under the home folder that keep credentials, sign-ins or keys. Both separators'
/// spellings are covered by comparing folded paths.
const CREDENTIAL_STORES: &[&str] = &[
    ".ssh",
    ".claude",
    ".codex",
    ".cargo",
    ".config",
    ".local/share/keyrings",
    "AppData/Roaming",
    "AppData/Local/Packages",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    ".azure",
    ".password-store",
    ".config/gcloud",
    ".config/gh",
    ".config/op",
    ".mozilla",
    ".config/google-chrome",
    ".config/chromium",
    "Library/Keychains",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "AppData/Roaming/gnupg",
    "AppData/Roaming/Mozilla/Firefox",
    "AppData/Roaming/Microsoft/Credentials",
    "AppData/Roaming/Microsoft/Protect",
    "AppData/Roaming/Microsoft/Vault",
    "AppData/Local/Microsoft/Credentials",
    "AppData/Local/Microsoft/Vault",
    "AppData/Local/Microsoft/Edge/User Data",
    "AppData/Local/Google/Chrome/User Data",
];

/// System folders, as absolute POSIX paths; `std::env` names the Windows ones.
const SYSTEM_FOLDERS: &[&str] = &[
    "/etc",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/root",
    "/System",
    "/Library",
    "/private/etc",
];

const WINDOWS_SYSTEM_VARIABLES: &[&str] = &[
    "SystemRoot",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramData",
];

/// The user's home folder: `USERPROFILE` first on Windows (`HOME` may be an MSYS path there).
fn home_folder() -> Option<PathBuf> {
    let profile = std::env::var("USERPROFILE")
        .ok()
        .filter(|p| !p.trim().is_empty());
    let home = if cfg!(windows) {
        profile.or_else(home_dir)
    } else {
        home_dir()
    };
    home.map(PathBuf::from)
}

/// The entries that follow from the home folder: the credential stores, the home folder itself
/// and every other user's home folder (its siblings).
fn home_entries(home: &Path) -> Vec<Protected> {
    let entry = |path: PathBuf, block, why, except| Protected {
        path,
        block,
        why,
        except,
    };
    let mut list: Vec<Protected> = CREDENTIAL_STORES
        .iter()
        .map(|store| {
            entry(
                home.join(store),
                Block::Around,
                "it keeps credentials, keys or sign-ins",
                Vec::new(),
            )
        })
        .collect();
    list.push(entry(
        home.to_path_buf(),
        Block::Holding,
        "it is the home folder, which holds credentials and every other project",
        Vec::new(),
    ));
    if let Some(homes) = home.parent().filter(|parent| parent.parent().is_some()) {
        list.push(entry(
            homes.to_path_buf(),
            Block::Around,
            "it is another user's home folder",
            vec![home.to_path_buf()],
        ));
    }
    list
}

/// The system folders.
fn system_entries() -> Vec<Protected> {
    let system = |path: PathBuf| Protected {
        path,
        block: Block::Around,
        why: "it is a system folder",
        except: Vec::new(),
    };
    SYSTEM_FOLDERS
        .iter()
        .map(|folder| system(PathBuf::from(folder)))
        .chain(
            WINDOWS_SYSTEM_VARIABLES
                .iter()
                .filter_map(std::env::var_os)
                .map(|path| system(PathBuf::from(path))),
        )
        .collect()
}

/// Everything this daemon refuses to put in an environment. Each path is listed as written and,
/// where it exists, as it resolves, so a junction or symlink on the way (a profile moved behind
/// a link, `/var` for `/private/var`) cannot hide it.
pub(super) fn protected(state: &DaemonState) -> Vec<Protected> {
    let own = "it holds Imperium's own configuration, data or memory";
    let environments = state.environments().list();
    let ids = environments.into_iter().map(|env| env.id).collect();
    // The default `workspaces.root` lies in the data folder, whose own entry keeps all of it closed.
    let daemon = [
        (state.paths().config_dir().to_path_buf(), Block::Around),
        (state.paths().data_dir().to_path_buf(), Block::Around),
        (state.workspaces_root(), Block::WorkingFolders(ids)),
    ]
    .into_iter()
    .map(|(path, block)| Protected {
        path,
        block,
        why: own,
        except: Vec::new(),
    });
    let listed: Vec<Protected> = home_folder()
        .map(|home| home_entries(&home))
        .into_iter()
        .flatten()
        .chain(system_entries())
        .chain(daemon)
        .collect();
    with_resolved(listed)
}

/// `listed` and, for each entry that exists, the copy that names where it resolves to. Every
/// copy keeps the exceptions of both spellings, so a candidate given one way and resolved the
/// other is judged alike (a home folder that is itself a link).
fn with_resolved(listed: Vec<Protected>) -> Vec<Protected> {
    let with_both = |entry: &Protected| {
        let mut except = entry.except.clone();
        except.extend(
            entry
                .except
                .iter()
                .filter_map(|path| path.canonicalize().ok()),
        );
        except
    };
    let resolved: Vec<Protected> = listed
        .iter()
        .filter_map(|entry| {
            let real = entry.path.canonicalize().ok()?;
            Some(Protected {
                path: PathBuf::from(plain(&real.display().to_string())),
                except: with_both(entry),
                ..entry.clone()
            })
        })
        .collect();
    let written = listed.into_iter().map(|entry| Protected {
        except: with_both(&entry),
        ..entry
    });
    written.chain(resolved).collect()
}

/// `text` without the `\\?\` prefix a resolved Windows path carries: `\\?\C:\a` is `C:\a`
/// and `\\?\UNC\server\share` is `\\\\server\share`, never a relative path.
pub(super) fn plain(text: &str) -> String {
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(text).to_string()
    }
}

/// Why `folder` may not join an environment, or `None` when nothing in `list`, the filesystem
/// root or the daemon's refused-path lists stands in the way. `folder` is checked as given and
/// as `resolved`.
pub(super) fn refusal(folder: &str, resolved: &Path, list: &[Protected]) -> Option<String> {
    [Path::new(folder), resolved]
        .into_iter()
        .find_map(|path| refusal_of(path, resolved, list))
}

/// Why `path` is refused. `resolved` is the same folder in its long, resolved spelling: a user's
/// own folder given in its Windows 8.3 short form (`RUNNER~1` for `runneradmin`) matches no
/// exception by name, so an exception also holds when `resolved` lies inside it. Only the
/// exception (the user's own home) is judged this way; every other entry still blocks `path`
/// by its own spelling, and a folder that does not resolve never gets here (the caller refuses).
fn refusal_of(path: &Path, resolved: &Path, list: &[Protected]) -> Option<String> {
    let key = fold(path);
    if path.parent().is_none() || key.is_empty() || key.ends_with(':') {
        return Some("it is a filesystem root".into());
    }
    for entry in list {
        let blocked = fold(&entry.path);
        let holding = within(&blocked, &key);
        let inside = key
            .strip_prefix(&blocked)
            .filter(|rest| rest.starts_with('/'))
            .is_some_and(|rest| entry.block.covers(rest));
        let long = fold(resolved);
        let excepted = entry.except.iter().any(|keep| {
            let keep = fold(keep);
            within(&key, &keep) || within(&long, &keep)
        });
        if !excepted && (holding || inside) {
            return Some(format!(
                "{} is refused: {} ({})",
                path.display(),
                entry.why,
                entry.path.display()
            ));
        }
    }
    let shown = path.display().to_string().replace('\\', "/");
    if refused_access(&shown) || refused_write(&shown) {
        return Some(format!(
            "{} is refused: the daemon keeps file tools out of it",
            path.display()
        ));
    }
    None
}

/// A path as compared: `/` separators, no `\\?\` prefix, no trailing `/`, folded to lower case
/// where file names are.
fn fold(path: &Path) -> String {
    let text = plain(&path.display().to_string()).replace('\\', "/");
    let text = text.trim_end_matches('/');
    if cfg!(any(windows, target_os = "macos")) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

/// Whether `inner` is `outer` or lies under it.
fn within(inner: &str, outer: &str) -> bool {
    inner == outer
        || inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether two folder spellings name the same folder.
pub(super) fn same_folder(one: &str, other: &str) -> bool {
    fold(Path::new(one)) == fold(Path::new(other))
}

/// `path` as it is on disk: its longest existing part resolved and the rest as written, or all of
/// it as written when nothing of it exists. `None` when a part that is there cannot be resolved (a
/// link that leads nowhere, or one that may not be followed).
pub(super) fn resolve_existing(path: &Path) -> Option<PathBuf> {
    let mut existing = path;
    let mut rest = Vec::new();
    loop {
        if let Ok(real) = existing.canonicalize() {
            return Some(rest.iter().rev().fold(real, |at, part| at.join(part)));
        }
        let missing = existing
            .symlink_metadata()
            .is_err_and(|error| error.kind() != std::io::ErrorKind::PermissionDenied);
        if !missing {
            return None;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return Some(path.to_path_buf()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, block: Block) -> Protected {
        Protected {
            path: PathBuf::from(path),
            block,
            why: "because",
            except: Vec::new(),
        }
    }

    fn refused(folder: &str, list: &[Protected]) -> bool {
        refusal(folder, Path::new(folder), list).is_some()
    }

    #[test]
    fn a_protected_folder_is_refused_with_what_is_inside_and_what_holds_it() {
        let list = [
            entry("/h/u/.ssh", Block::Around),
            entry("/h/u", Block::Holding),
        ];
        assert!(refused("/h/u/.ssh", &list), "the folder itself");
        assert!(refused("/h/u/.ssh/keys", &list), "inside it");
        assert!(refused("/h/u", &list), "the home folder holds it");
        assert!(refused("/h", &list), "so does the folder above");
        assert!(!refused("/h/u/project", &list), "a project inside home");
        assert!(
            !refused("/h/u/.sshfs", &list),
            "a sibling that only shares a prefix"
        );
    }

    #[test]
    fn a_project_beside_the_working_folders_is_allowed_and_an_environments_own_is_not() {
        let list = [
            entry(
                "/workspaces",
                Block::WorkingFolders(vec!["home".into(), "0123456789ab".into()]),
            ),
            entry("/var/lib/imperium/data", Block::Around),
        ];
        for closed in [
            "/workspaces",
            "/workspaces/",
            "/workspaces/.",
            "/workspaces/home",
            "/workspaces/home/sessions/0123456789abcdef",
            "/workspaces/0123456789ab",
            "/workspaces//0123456789ab/sessions",
            "/workspaces/./0123456789AB",
            // A deleted environment's memory, and the sessions outside every environment.
            "/workspaces/fedcba987654",
            "/workspaces/unsorted",
            // Written so that it leads into one, or out of the folder.
            "/workspaces/smoke/../0123456789ab",
            "/workspaces/../var/lib/imperium/data",
            "/var/lib/imperium/data/projects/x",
            "/var/lib/imperium",
        ] {
            assert!(refused(closed, &list), "{closed}");
        }
        for open in [
            "/workspaces/smoke",
            "/workspaces/smoke/src/home",
            "/workspaces/homepage",
            "/workspaces/unsorted-notes",
            "/workspaces/0123456789abc",
            "/workspaces-old/home",
        ] {
            assert!(!refused(open, &list), "{open}");
        }
    }

    #[test]
    fn a_link_beside_the_working_folders_is_judged_by_where_it_leads() {
        let dir = tempfile::tempdir().unwrap();
        // The root itself is reached through a link too.
        let (real, root) = (dir.path().join("volume"), dir.path().join("workspaces"));
        let data = dir.path().join("data");
        for folder in ["0123456789ab", "project"] {
            std::fs::create_dir_all(real.join(folder)).unwrap();
        }
        std::fs::create_dir_all(data.join("sessions")).unwrap();
        make_link(&real, &root);
        make_link(&real.join("0123456789ab"), &real.join("to-memory"));
        make_link(&data, &real.join("to-data"));
        make_link(&real, &real.join("to-root"));
        make_link(&real.join("project"), &real.join("to-project"));
        let list = with_resolved(vec![
            Protected {
                path: root.clone(),
                ..entry("", Block::WorkingFolders(Vec::new()))
            },
            Protected {
                path: data,
                ..entry("", Block::Around)
            },
        ]);
        let judged = |folder: PathBuf| {
            let resolved = folder.canonicalize().unwrap();
            refusal(&folder.display().to_string(), &resolved, &list)
        };
        for base in [&root, &real] {
            for closed in ["", "0123456789ab", "to-memory", "to-data", "to-root"] {
                assert!(judged(base.join(closed)).is_some(), "{closed}");
            }
            assert!(judged(base.join("to-data").join("sessions")).is_some());
            for open in ["project", "to-project"] {
                assert_eq!(judged(base.join(open)), None, "{open}");
            }
        }
    }

    #[test]
    fn the_filesystem_root_is_refused() {
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        assert!(refused(root, &[]));
    }

    #[test]
    fn spellings_of_one_folder_are_the_same_folder() {
        assert!(same_folder("/a/b/", "/a/b"));
        assert!(same_folder(r"\\?\C:\a\b", r"C:\a\b"));
        assert!(!same_folder("/a/b", "/a/bc"));
    }

    #[test]
    fn a_link_is_judged_by_where_it_leads() {
        let list = [entry("/secret", Block::Around)];
        assert!(refusal("/project/link", Path::new("/secret/inside"), &list).is_some());
        assert!(refusal("/project/link", Path::new("/project/real"), &list).is_none());
    }

    #[test]
    fn credential_stores_and_other_homes_are_refused_but_a_project_in_home_is_not() {
        let list = home_entries(Path::new("/home/me"));
        for refused in [
            "/home/me/.ssh",
            "/home/me/.claude",
            "/home/me/.cargo/registry",
            "/home/me/.config",
            "/home/me/AppData/Roaming/x",
            "/home/me",
            "/home",
            "/home/other",
            "/home/other/project",
        ] {
            assert!(refused_by(refused, &list), "{refused}");
        }
        for allowed in ["/home/me/project", "/home/me/code/app"] {
            assert!(!refused_by(allowed, &list), "{allowed}");
        }
    }

    fn refused_by(folder: &str, list: &[Protected]) -> bool {
        refusal(folder, Path::new(folder), list).is_some()
    }

    #[test]
    fn system_folders_are_refused() {
        let list = system_entries();
        let probe = if cfg!(windows) {
            std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())
        } else {
            "/etc".into()
        };
        assert!(refused_by(&probe, &list), "{probe}");
        assert!(refused_by(&format!("{probe}/sub"), &list));
    }

    #[test]
    fn a_unc_path_stays_absolute_and_is_not_confused_with_a_local_one() {
        assert_eq!(plain(r"\\?\UNC\srv\share\d"), r"\\srv\share\d");
        assert_eq!(plain(r"\\?\C:\a"), r"C:\a");
        assert_eq!(plain("/a/b"), "/a/b");
        assert!(same_folder(r"\\?\UNC\srv\share\d", r"\\srv\share\d"));
    }

    #[test]
    fn a_home_that_is_a_link_does_not_refuse_its_own_projects() {
        let dir = tempfile::tempdir().unwrap();
        let (real, others) = (dir.path().join("real"), dir.path().join("users"));
        std::fs::create_dir_all(real.join("project")).unwrap();
        std::fs::create_dir_all(&others).unwrap();
        let home = others.join("me");
        make_link(&real, &home);
        let both = with_resolved(home_entries(&home));
        let written = home.join("project");
        let real_project = written.canonicalize().unwrap();
        assert!(refusal(&written.display().to_string(), &real_project, &both).is_none());
        assert!(refusal(&real_project.display().to_string(), &real_project, &both).is_none());
        let stranger = others.join("other");
        std::fs::create_dir_all(&stranger).unwrap();
        assert!(refusal(&stranger.display().to_string(), &stranger, &both).is_some());
    }

    /// `path` in its Windows 8.3 short form, asked of `cmd` (the crate forbids `unsafe`, so no
    /// `GetShortPathNameW`); `None` when the volume keeps no short names.
    #[cfg(windows)]
    fn short_form(path: &Path) -> Option<PathBuf> {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("cmd")
            .arg("/C")
            .raw_arg(format!("for %I in (\"{}\") do @echo %~sI", path.display()))
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!text.is_empty() && !text.eq_ignore_ascii_case(&path.display().to_string()))
            .then(|| PathBuf::from(text))
    }

    #[cfg(windows)]
    #[test]
    fn a_short_form_folder_under_the_users_own_home_is_allowed_and_a_strangers_is_not() {
        let dir = tempfile::Builder::new()
            .prefix("a-long-folder-name-")
            .tempdir()
            .unwrap();
        let (users, home) = (
            dir.path().join("Users"),
            dir.path().join("Users/Long Home Name"),
        );
        let project = home.join("a project folder");
        let stranger = users.join("Another Stranger Home");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(stranger.join("their project")).unwrap();
        let list = with_resolved(home_entries(&home));
        let Some(short) = short_form(&project) else {
            return; // no 8.3 names on this volume: nothing to spell short
        };
        let resolved = project.canonicalize().unwrap();
        assert_ne!(fold(&short), fold(&project), "the short form differs");
        assert!(refusal(&short.display().to_string(), &resolved, &list).is_none());
        let theirs = stranger.join("their project");
        let theirs_resolved = theirs.canonicalize().unwrap();
        assert!(refusal(&theirs.display().to_string(), &theirs_resolved, &list).is_some());
        let theirs_short = short_form(&theirs).unwrap();
        assert!(refusal(&theirs_short.display().to_string(), &theirs_resolved, &list).is_some());
    }

    #[test]
    fn a_short_spelling_is_judged_by_the_long_path_it_resolves_to() {
        let list = home_entries(Path::new("/home/me"));
        assert!(
            refusal("/home/ME~1/x", Path::new("/home/me/x"), &list).is_none(),
            "the user's own folder, spelled short"
        );
        assert!(
            refusal("/home/OTHER~1/x", Path::new("/home/other/x"), &list).is_some(),
            "another user's folder, spelled short"
        );
    }

    #[test]
    fn a_folder_that_resolves_outside_the_home_gets_no_exception_from_its_spelling() {
        let list = home_entries(Path::new("/home/me"));
        assert!(refusal("/home/me/x", Path::new("/home/other/x"), &list).is_some());
        assert!(refusal("/home/me/x", Path::new("/home"), &list).is_some());
    }

    #[test]
    fn a_path_resolves_as_far_as_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let (folder, link) = (dir.path().join("folder"), dir.path().join("link"));
        std::fs::create_dir(&folder).unwrap();
        make_link(&folder, &link);
        assert_eq!(resolve_existing(&link), Some(real.join("folder")));
        assert_eq!(
            resolve_existing(&link.join("new").join("deep")),
            Some(real.join("folder").join("new").join("deep"))
        );
        std::fs::remove_dir(&folder).unwrap();
        assert_eq!(resolve_existing(&link), None, "a link that leads nowhere");
        assert_eq!(resolve_existing(&link.join("new")), None);
    }

    fn make_link(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    /// WSL runtimes whose folders lie on this machine's own drives.
    #[cfg(windows)]
    mod on_a_drive {
        use std::path::{Path, PathBuf};
        use std::sync::Arc;

        use imperium_config::{Config, Layer, MemorySecrets, Paths};
        use imperium_protocol::methods::{EnvironmentCreateParams, EnvironmentRuntime};

        use super::{make_link, short_form};
        use crate::environment_access::{protected_folder_guard, wsl_path};
        use crate::environments::{EnvironmentError, FolderGuard};
        use crate::state::DaemonState;

        const MEMORY: &str = "0123456789ab";

        /// A daemon whose `workspaces.root` is a folder of its own, with an environment's working
        /// folder and two projects in it.
        struct Fixture {
            state: Arc<DaemonState>,
            root: PathBuf,
            dir: tempfile::TempDir,
        }

        fn fixture() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("working folders");
            for folder in [MEMORY, "smoke", "other"] {
                std::fs::create_dir_all(root.join(folder)).unwrap();
            }
            let paths = Paths::under(&dir.path().join("the daemon's own home"));
            std::fs::create_dir_all(paths.data_dir()).unwrap();
            let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
            settings.workspaces.root = Some(root.clone());
            let secrets = Arc::new(MemorySecrets::new());
            let state = DaemonState::with_secrets(paths, settings, None, secrets);
            Fixture { state, root, dir }
        }

        fn in_wsl(folder: &Path) -> String {
            wsl_path(&folder.display().to_string())
        }

        /// What the guard and the store, asked for a WSL environment, say to `folder`: the folder
        /// kept, or `None` when both refuse.
        fn kept(fixture: &Fixture, folder: &Path) -> Option<String> {
            let guard = protected_folder_guard(&fixture.state);
            let given = in_wsl(folder);
            let judged = guard(&given, &given);
            let made = fixture.state.environments().create_guarded(
                EnvironmentCreateParams {
                    name: "In WSL".into(),
                    folders: vec![given],
                    runtime: Some(EnvironmentRuntime::Wsl {
                        distro: "Ubuntu".into(),
                    }),
                    ..Default::default()
                },
                Some(&guard as FolderGuard<'_>),
            );
            match made {
                Ok(env) => {
                    assert_eq!(judged, None, "{}", folder.display());
                    Some(env.folders[0].clone())
                }
                Err(EnvironmentError::Refused(_)) => {
                    assert!(judged.is_some(), "{}", folder.display());
                    None
                }
                Err(error) => panic!("{}: {error}", folder.display()),
            }
        }

        fn real(folder: &Path) -> String {
            let real = folder.canonicalize().unwrap();
            wsl_path(&super::super::plain(&real.display().to_string()))
        }

        #[test]
        fn a_wsl_folder_is_judged_and_kept_as_the_folder_its_links_lead_to() {
            let fixture = fixture();
            let project = fixture.root.join("smoke");
            let data = fixture.state.paths().data_dir().to_path_buf();
            let gone = fixture.dir.path().join("gone");
            std::fs::create_dir(&gone).unwrap();
            for (name, target) in [
                ("to-memory", &fixture.root.join(MEMORY)),
                ("to-data", &data),
                ("to-root", &fixture.root),
                ("to-other", &fixture.root.join("other")),
                ("to-nowhere", &gone),
            ] {
                make_link(target, &project.join(name));
            }
            std::fs::remove_dir(&gone).unwrap();
            for closed in [
                fixture.root.join(MEMORY),
                data,
                project.join("to-memory"),
                project.join("to-memory").join("not made yet"),
                project.join("to-data"),
                project.join("to-root"),
                project.join("to-nowhere"),
            ] {
                assert_eq!(kept(&fixture, &closed), None, "{}", closed.display());
            }

            // Ordinary projects stay allowed, one that WSL has yet to make too.
            assert_eq!(kept(&fixture, &project), Some(real(&project)));
            let new = kept(&fixture, &project.join("new")).expect("a new folder is allowed");
            assert_eq!(new, format!("{}/new", real(&project)));
            let other = real(&fixture.root.join("other"));
            assert_eq!(kept(&fixture, &project.join("to-other")), Some(other));
        }

        #[test]
        fn a_wsl_folder_given_by_its_short_name_is_judged_by_its_long_one() {
            let fixture = fixture();
            let data = fixture.state.paths().data_dir().to_path_buf();
            for (long, open) in [
                (fixture.root.join(MEMORY), false),
                (data, false),
                (fixture.root.join("smoke"), true),
            ] {
                // The last two are short through the folder that holds them.
                let Some(short) = short_form(&long).filter(|short| {
                    let long_name = |name: &str| name.contains('~');
                    short
                        .file_name()
                        .is_some_and(|name| long_name(&name.to_string_lossy()))
                        || short
                            .parent()
                            .and_then(Path::file_name)
                            .is_some_and(|name| long_name(&name.to_string_lossy()))
                }) else {
                    eprintln!(
                        "skipped: this volume makes no short names ({})",
                        long.display()
                    );
                    return;
                };
                let expected = open.then(|| real(&long));
                assert_eq!(kept(&fixture, &short), expected, "{}", short.display());
            }
        }

        #[test]
        fn a_wsl_folder_is_removed_by_the_link_it_was_added_by() {
            let fixture = fixture();
            let link = fixture.root.join("smoke").join("to-other");
            make_link(&fixture.root.join("other"), &link);
            let environments = fixture.state.environments();
            let env = environments
                .create(EnvironmentCreateParams {
                    name: "In WSL".into(),
                    folders: vec![in_wsl(&link)],
                    runtime: Some(EnvironmentRuntime::Wsl {
                        distro: "Ubuntu".into(),
                    }),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(env.folders, [real(&link)]);
            let sub = crate::environments::narrowed_folder(
                &env.runtime,
                &env.folders,
                &link.join("src").display().to_string(),
            );
            assert_eq!(sub.unwrap(), format!("{}/src", real(&link)));
            let left = environments.remove_folder(&env.id, &link.display().to_string());
            assert!(left.unwrap().folders.is_empty());
        }
    }
}
