//! The clean environment of a sandboxed command: built from nothing, never inherited.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::SandboxError;

/// What goes into a command's environment.
pub struct EnvSpec<'a> {
    /// The folders `PATH` lists: the system's program folders and read grants that hold programs.
    pub path_dirs: &'a [PathBuf],
    /// The run's `home/` (also `USERPROFILE`, `APPDATA`, `LOCALAPPDATA` on Windows).
    pub home: &'a Path,
    /// The run's `tmp/` (`TMPDIR`, `TEMP`, `TMP`).
    pub tmp: &'a Path,
    /// Names passed through from the parent (`--sandbox-env`).
    pub pass_through: &'a [String],
    /// The run's `--api-key-env` name, which is never passed on.
    pub api_key_env: Option<&'a str>,
}

/// The variables the sandbox sets itself; passing one through would override it.
const FIXED: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "TERM",
    "SYSTEMROOT",
    "COMSPEC",
    "IMPERIUM_SPAWNED_BY_DAEMON",
    "IMPERIUM_SANDBOX",
];

fn refuse(name: &str, reason: &str) -> SandboxError {
    SandboxError::EnvRefused {
        name: name.to_owned(),
        reason: reason.to_owned(),
    }
}

/// Whether a variable may be passed into the sandbox: secret-shaped names (the run's API key
/// variable, `IMPERIUM_*`, `GH_TOKEN`, `GITHUB_TOKEN`, `*_TOKEN`, `*_KEY`, `*_SECRET`, `AWS_*`)
/// and the names the sandbox sets itself are refused.
///
/// # Errors
///
/// [`SandboxError::EnvRefused`] with the reason.
pub fn refuse_env_name(name: &str, api_key_env: Option<&str>) -> Result<(), SandboxError> {
    if name.is_empty() || name.contains(['=', '\0']) {
        return Err(refuse(name, "it is not a variable name"));
    }
    let upper = name.to_uppercase();
    if api_key_env.is_some_and(|key| key.eq_ignore_ascii_case(name)) {
        return Err(refuse(name, "it holds the run's API key"));
    }
    if upper.starts_with("IMPERIUM_")
        || upper.starts_with("AWS_")
        || upper == "GH_TOKEN"
        || upper == "GITHUB_TOKEN"
        || upper.ends_with("_TOKEN")
        || upper.ends_with("_KEY")
        || upper.ends_with("_SECRET")
    {
        return Err(refuse(name, "its name looks like a secret"));
    }
    if FIXED.contains(&upper.as_str()) {
        return Err(refuse(name, "the sandbox sets it itself"));
    }
    Ok(())
}

/// Names that change what the launcher or the container client does, outside the sandbox.
const LAUNCHER: &[&str] = &[
    "LD_",
    "DYLD_",
    "DOCKER_",
    "PODMAN_",
    "CONTAINER_",
    "CONTAINERS_",
    "XDG_",
    "SSL_",
];

/// Whether a secret the user granted by name may be passed in. The name heuristic does not apply
/// (the user chose it), but Imperium's own secrets, the sandbox's variables and names that would
/// change the program that starts the sandbox stay refused.
///
/// # Errors
///
/// [`SandboxError::EnvRefused`] with the reason.
pub fn refuse_granted_name(name: &str) -> Result<(), SandboxError> {
    let identifier = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let upper = name.to_uppercase();
    if upper.starts_with("IMPERIUM.") || upper.starts_with("IMPERIUM_") {
        return Err(refuse(name, "it is Imperium's own"));
    }
    if !identifier {
        return Err(refuse(name, "it is not a variable name"));
    }
    if FIXED.contains(&upper.as_str()) {
        return Err(refuse(name, "the sandbox sets it itself"));
    }
    if LAUNCHER.iter().any(|prefix| upper.starts_with(prefix))
        || upper.ends_with("_PROXY")
        || ["BASH_ENV", "ENV", "IFS"].contains(&upper.as_str())
    {
        return Err(refuse(name, "it would change how the sandbox is started"));
    }
    Ok(())
}

/// Builds the environment from nothing: the fixed variables, and only the named ones that the
/// parent has (`parent` reads the parent's environment).
///
/// # Errors
///
/// [`SandboxError::EnvRefused`] for a secret-shaped or reserved name.
pub fn build_environment(
    spec: &EnvSpec<'_>,
    parent: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Vec<(OsString, OsString)>, SandboxError> {
    for name in spec.pass_through {
        refuse_env_name(name, spec.api_key_env)?;
    }
    let path = std::env::join_paths(spec.path_dirs).map_err(|error| {
        SandboxError::Invalid(format!("a program folder cannot be on PATH: {error}"))
    })?;
    let mut out: Vec<(OsString, OsString)> = vec![
        ("PATH".into(), path),
        ("HOME".into(), spec.home.into()),
        ("TMPDIR".into(), spec.tmp.into()),
        ("TEMP".into(), spec.tmp.into()),
        ("TMP".into(), spec.tmp.into()),
        ("LANG".into(), "C.UTF-8".into()),
        ("LC_ALL".into(), "C.UTF-8".into()),
        ("TERM".into(), "dumb".into()),
        ("IMPERIUM_SPAWNED_BY_DAEMON".into(), "1".into()),
        ("IMPERIUM_SANDBOX".into(), "throwaway".into()),
    ];
    if cfg!(windows) {
        out.push(("USERPROFILE".into(), spec.home.into()));
        out.push(("APPDATA".into(), spec.home.into()));
        out.push(("LOCALAPPDATA".into(), spec.home.into()));
        // Winsock and `cmd` need these two.
        out.push((
            "SystemRoot".into(),
            parent("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
        ));
        out.push((
            "ComSpec".into(),
            parent("ComSpec").unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into()),
        ));
    }
    for name in spec.pass_through {
        if let Some(value) = parent(name) {
            out.push((name.into(), value));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod granted_tests {
    use super::refuse_granted_name;

    #[test]
    fn a_granted_secret_name_passes_but_imperium_and_launcher_names_do_not() {
        for name in ["FOO_API_KEY", "GH_TOKEN", "AWS_SECRET_ACCESS_KEY"] {
            assert!(refuse_granted_name(name).is_ok(), "{name}");
        }
        for name in [
            "imperium.remote.noise",
            "IMPERIUM_TOKEN",
            "PATH",
            "LD_PRELOAD",
            "DOCKER_HOST",
            "CONTAINERS_CONF",
            "CONTAINERS_CONF_OVERRIDE",
            "https_proxy",
            "A=B",
            "",
        ] {
            assert!(refuse_granted_name(name).is_err(), "{name}");
        }
    }
}
