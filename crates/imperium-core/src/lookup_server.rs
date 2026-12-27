//! The reference server built into Imperium, `imperium_lookup`. It is not an `[mcp.servers]`
//! entry: the daemon's own program serves the installed packs over stdio, confined and in a
//! `lookup` cap unit, or not at all. Off by default.

use std::path::Path;
use std::time::{Duration, SystemTime};

use imperium_config::{Cap, Settings};
use imperium_lookup::hash::sha256_file;
use imperium_mcp::{BUILTIN_LOOKUP, Launch, ServerSpec};
use imperium_protocol::methods::McpBuiltinState;
use imperium_tools::CapClass;

use crate::lookup_packs::{self, LOCK, Lock, ServedPack};

/// The memory limit handed to the confinement when the setting is `auto`.
const MEMORY_MIB: u32 = 1024;

/// What the machine offers: an installed pack list, or why the server cannot run here.
fn ready(data_dir: &Path, lock: &Lock) -> Result<Vec<ServedPack>, (McpBuiltinState, String)> {
    let packs = lookup_packs::served(data_dir, lock, false, SystemTime::now());
    if packs.is_empty() {
        return Err((
            McpBuiltinState::NoPacks,
            "no lookup pack is installed (imperium lookup status)".into(),
        ));
    }
    let unavailable = |why: String| (McpBuiltinState::Unavailable, why);
    if !crate::limits::units_available() {
        return Err(unavailable(
            "this computer has no resource cap unit for it (imperium limits status)".into(),
        ));
    }
    imperium_tools::confine::available()
        .map_err(|why| unavailable(format!("it cannot be confined here: {why}")))?;
    Ok(packs)
}

/// The state `mcp.list` reports.
pub(crate) fn state(data_dir: &Path, enabled: bool) -> McpBuiltinState {
    if !enabled {
        return McpBuiltinState::Off;
    }
    match Lock::parse(LOCK) {
        Ok(lock) => ready(data_dir, &lock).map_or_else(|(state, _)| state, |_| McpBuiltinState::On),
        Err(_) => McpBuiltinState::Unavailable,
    }
}

/// Drops any other server that takes the reserved name, saying so.
fn reserve(specs: &mut Vec<ServerSpec>, notices: &mut Vec<String>) {
    let before = specs.len();
    specs.retain(|spec| !spec.name.eq_ignore_ascii_case(BUILTIN_LOOKUP));
    if specs.len() != before {
        notices.push(format!(
            "MCP server {BUILTIN_LOOKUP} is ignored: the name belongs to Imperium's built-in server"
        ));
    }
}

/// Hashes, here, each pack whose marker no longer vouches for it. The daemon holds the hash, so
/// a pack swapped together with its sidecar is refused.
fn verified(data_dir: &Path, packs: Vec<ServedPack>, notices: &mut Vec<String>) -> Vec<ServedPack> {
    packs
        .into_iter()
        .filter(|pack| {
            let Some(expected) = &pack.sha256 else {
                return true;
            };
            let matches =
                sha256_file(&pack.path).is_ok_and(|found| found.eq_ignore_ascii_case(expected));
            if !matches {
                notices.push(format!(
                    "lookup pack {} was left out: it is not the file that was installed; remove \
                     and install it again",
                    pack.name
                ));
            } else if let Err(why) =
                lookup_packs::mark_verified(data_dir, &pack.name, SystemTime::now())
            {
                tracing::warn!("lookup pack {}: {why}", pack.name);
            }
            matches
        })
        .collect()
}

/// The command: the daemon's own program, confined, serving exactly `packs`.
fn spec(program: &str, data_dir: &Path, memory_mib: u32, packs: &[ServedPack]) -> ServerSpec {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut args: Vec<String> = ["confine", "--profile", "lookup", "--"]
        .map(str::to_owned)
        .into();
    args.push(memory_mib.to_string());
    args.push(text(&data_dir.join("lookup").join("packs")));
    args.push(program.to_owned());
    args.push("lookup-serve".to_owned());
    for pack in packs {
        args.push("--pack".to_owned());
        args.push(text(&pack.path));
        if let Some(sha256) = &pack.sha256 {
            args.push("--sha256".to_owned());
            args.push(sha256.clone());
        }
    }
    ServerSpec {
        name: BUILTIN_LOOKUP.to_owned(),
        launch: Launch::Stdio {
            command: program.to_owned(),
            args,
            env: Vec::new(),
            cwd: None,
        },
        caps: Default::default(),
        cap_class: Some(CapClass::Lookup),
        allow: Vec::new(),
        timeout: Duration::from_secs(60),
        sampling: false,
        read_only: vec!["lookup".to_owned()],
    }
}

/// Adds the built-in server to a session's servers when it is on and can run.
pub(crate) fn add(
    data_dir: &Path,
    settings: &Settings,
    specs: &mut Vec<ServerSpec>,
    notices: &mut Vec<String>,
) {
    reserve(specs, notices);
    if !settings.mcp.builtin.lookup.enabled {
        return;
    }
    let started = Lock::parse(LOCK)
        .and_then(|lock| ready(data_dir, &lock).map_err(|(_, why)| why))
        .and_then(|packs| {
            let program = std::env::current_exe()
                .map_err(|error| format!("Imperium cannot find its own program: {error}"))?;
            Ok((program, verified(data_dir, packs, notices)))
        });
    match started {
        Ok((program, packs)) if !packs.is_empty() => {
            let memory = match settings.limits.lookup.memory_mb {
                Cap::Value(mib) => u32::try_from(mib).unwrap_or(MEMORY_MIB),
                Cap::Auto => MEMORY_MIB,
            };
            specs.push(spec(&program.to_string_lossy(), data_dir, memory, &packs));
        }
        Ok(_) => {}
        Err(why) => notices.push(format!("the reference server was not started: {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn other(name: &str) -> ServerSpec {
        let mut spec = spec("p", Path::new("d"), 1, &[]);
        spec.name = name.into();
        spec
    }

    fn settings(enabled: bool) -> Settings {
        let mut settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .expect("the defaults");
        settings.mcp.builtin.lookup.enabled = enabled;
        settings
    }

    #[test]
    fn off_by_default_and_the_name_is_reserved() {
        assert!(!settings(false).mcp.builtin.lookup.enabled);
        let mut specs = vec![other("Imperium_Lookup"), other("mine")];
        let mut notices = Vec::new();
        add(
            Path::new("nowhere"),
            &settings(false),
            &mut specs,
            &mut notices,
        );
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "mine");
        assert_eq!(notices.len(), 1);
        assert_eq!(state(Path::new("nowhere"), false), McpBuiltinState::Off);
    }

    #[test]
    fn missing_packs_give_one_notice_and_no_server() {
        let home = tempfile::tempdir().expect("a temporary folder");
        let (mut specs, mut notices) = (Vec::new(), Vec::new());
        add(home.path(), &settings(true), &mut specs, &mut notices);
        assert!(specs.is_empty());
        assert_eq!(notices.len(), 1);
        assert_eq!(state(home.path(), true), McpBuiltinState::NoPacks);
    }

    #[test]
    fn it_runs_confined_in_the_lookup_unit_and_a_swapped_pack_is_left_out() {
        let home = tempfile::tempdir().expect("a temporary folder");
        let path = home.path().join("pack.db");
        std::fs::write(&path, b"swapped").expect("a pack");
        let pack = ServedPack {
            name: "p".into(),
            path: path.clone(),
            sha256: Some("0".repeat(64)),
        };
        let mut notices = Vec::new();
        assert!(verified(home.path(), vec![pack.clone()], &mut notices).is_empty());
        assert_eq!(notices.len(), 1);
        let built = spec("core", home.path(), 512, &[pack]);
        assert_eq!(built.cap_class, Some(CapClass::Lookup));
        let Launch::Stdio { args, .. } = built.launch else {
            panic!("a local program");
        };
        assert_eq!(args[..5], ["confine", "--profile", "lookup", "--", "512"]);
        assert!(args.contains(&"--sha256".to_owned()));
    }
}
