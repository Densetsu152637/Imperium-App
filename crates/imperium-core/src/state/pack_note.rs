//! What every agent of a session is told about the bundled workflow pack: its text is read by
//! reference, and which of its Node tools an agent may run, and how.

use std::path::{Path, PathBuf};

use imperium_api::{ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec};
use imperium_workflow::ContextIndex;

use super::helpers::{bundled_pack, same_path};

/// A Node tool of the bundled pack that is meant for agents.
struct AgentTool {
    /// Its file in the pack's `scripts` folder.
    file: &'static str,
    arguments: &'static str,
    purpose: &'static str,
}

/// The pack does not declare which scripts are for agents (the others serve another host, its
/// hooks or the pack's own upkeep), so they are listed here; a test checks them against the pack.
const AGENT_TOOLS: [AgentTool; 3] = [
    AgentTool {
        file: "plan.mjs",
        arguments: "ready --plan PLAN_FOLDER",
        purpose: "the roadmap tool, here listing the nodes of a plan that are ready",
    },
    AgentTool {
        file: "ledger.mjs",
        arguments: "board",
        purpose: "the work ledger, shared by every session and host on this machine: change only \
                  your own items",
    },
    AgentTool {
        file: "changelog-assemble.mjs",
        arguments: "--version X.Y.Z --dry-run",
        purpose: "changelog fragments into a release's section",
    },
];

/// Tells every agent of a session, subagents included, how to use the bundled pack. It offers no
/// tool of its own: the pack's tools run through the shell, under its permission checks.
#[derive(Debug)]
pub(super) struct BundledPackNote(String);

impl BundledPackNote {
    /// The note for a session whose packs are `index`: `None` unless the bundled pack is one of
    /// them. `local` when commands run on this machine: elsewhere (a remote runtime or a
    /// container) they cannot see the pack, so no path is named.
    pub(super) fn of(index: &ContextIndex, local: bool) -> Option<Self> {
        let folder = bundled_pack()?;
        let bundled = folder.to_string_lossy();
        let pack = index
            .packs()
            .iter()
            .find(|active| same_path(&active.root.to_string_lossy(), &bundled))?;
        let mut note = text_note(&pack.name);
        if local {
            let path = std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
                .unwrap_or_default();
            if let Some(tools) = tools_note(&folder, &path) {
                note.push(' ');
                note.push_str(&tools);
            }
        } else {
            note.push_str(" Its scripts cannot run where this session's commands run.");
        }
        Some(Self(note))
    }
}

impl ToolProvider for BundledPackNote {
    fn instructions(&self) -> Option<&str> {
        Some(&self.0)
    }

    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    fn handles(&self, _name: &str) -> bool {
        false
    }

    fn check(&self, name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Err(format!("there is no tool {name}"))
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move { Err(format!("there is no tool {name}")) })
    }
}

/// How the text of the pack `name` is read.
fn text_note(name: &str) -> String {
    format!(
        "Read the text of the workflow pack {name} only by reference (`{name}:<path>` or \
         `skill:...`, as its links give them) with context_load, never by path: file tools refuse \
         its folder."
    )
}

/// The tools of `pack` meant for agents, given the folders of `PATH`. Node is looked for as a
/// file only: no process is started, so its version is not checked.
fn tools_note(pack: &Path, path: &[PathBuf]) -> Option<String> {
    // Node runs nothing from a `\\?\` path, yet exits 0. The desktop app's resource folder is
    // one on Windows, and `absolute` keeps the prefix.
    let scripts = crate::safe_git::plain(&std::path::absolute(pack.join("scripts")).ok()?);
    let commands: Vec<String> = AGENT_TOOLS
        .iter()
        .filter(|tool| scripts.join(tool.file).is_file())
        .map(|tool| {
            format!(
                "`node \"{}\" {}` ({})",
                scripts.join(tool.file).display(),
                tool.arguments,
                tool.purpose
            )
        })
        .collect();
    if commands.is_empty() {
        return None;
    }
    let node = if cfg!(windows) { "node.exe" } else { "node" };
    // A relative entry would be resolved against the daemon's folder, not the agent's.
    let found = path
        .iter()
        .any(|folder| folder.is_absolute() && is_program(&folder.join(node)));
    Some(if found {
        format!(
            "Its Node 24+ tools for agents are: {}. Running one asks the user as any command does. \
             Its other scripts are not for you to run.",
            commands.join("; ")
        )
    } else {
        "The bundled pack tools are unavailable: Node 24 or newer is not installed.".into()
    })
}

#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(file: &Path) -> bool {
    file.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = if cfg!(windows) { "node.exe" } else { "node" };

    /// A pack with every agent tool and a script that is not one, and a folder holding a `node`
    /// program, both under paths with spaces.
    fn pack_and_node(base: &Path) -> (PathBuf, PathBuf) {
        let pack = base.join("a pack");
        std::fs::create_dir_all(pack.join("scripts")).unwrap();
        for file in AGENT_TOOLS
            .iter()
            .map(|tool| tool.file)
            .chain(["other.mjs"])
        {
            std::fs::write(pack.join("scripts").join(file), "").unwrap();
        }
        let bin = base.join("node bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(NODE), "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(bin.join(NODE), mode).unwrap();
        }
        (pack, bin)
    }

    #[test]
    fn the_note_gives_each_agent_tool_as_a_whole_command() {
        let base = tempfile::tempdir().unwrap();
        let (pack, bin) = pack_and_node(base.path());
        let note = tools_note(&pack, &[base.path().join("empty"), bin]).unwrap();
        let scripts = std::path::absolute(pack.join("scripts")).unwrap();
        assert!(scripts.is_absolute());
        for tool in &AGENT_TOOLS {
            let command = format!(
                "`node \"{}\" {}`",
                scripts.join(tool.file).display(),
                tool.arguments
            );
            assert!(note.contains(&command), "{note}");
        }
        assert!(note.contains("asks the user as any command does"), "{note}");
        // Its data is not this session's alone.
        assert!(
            note.contains("shared by every session and host on this machine: change only your own"),
            "{note}"
        );
        // No other script is named, nor the folder alone.
        assert!(!note.contains("other.mjs"), "{note}");
        let folder = scripts.display().to_string();
        assert_eq!(note.matches(&folder).count(), AGENT_TOOLS.len(), "{note}");
        assert!(!note.contains('\n'), "{note}");
    }

    #[test]
    fn without_node_the_note_says_the_tools_are_unavailable() {
        let base = tempfile::tempdir().unwrap();
        let (pack, _) = pack_and_node(base.path());
        // A folder called `node` is not Node, and a relative entry is not searched.
        let folder = base.path().join("folder");
        std::fs::create_dir_all(folder.join(NODE)).unwrap();
        for path in [vec![], vec![folder], vec![PathBuf::from(".")]] {
            let note = tools_note(&pack, &path).unwrap();
            assert!(note.contains("unavailable"), "{note}");
            assert!(note.contains("Node 24 or newer is not installed"), "{note}");
            assert!(!note.contains("a pack"), "{note}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_verbatim_pack_path_is_shown_without_its_prefix() {
        let base = tempfile::tempdir().unwrap();
        let (pack, bin) = pack_and_node(base.path());
        let pack = pack.canonicalize().unwrap();
        assert!(pack.display().to_string().starts_with(r"\\?\"));
        let note = tools_note(&pack, &[bin]).unwrap();
        assert!(!note.contains(r"\\?\"), "{note}");
        let plan = crate::safe_git::plain(&pack.join("scripts").join("plan.mjs"));
        assert!(note.contains(&format!("\"{}\"", plan.display())), "{note}");
    }

    #[test]
    fn a_pack_without_agent_tools_has_no_tools_note() {
        let base = tempfile::tempdir().unwrap();
        let (_, bin) = pack_and_node(base.path());
        assert_eq!(tools_note(base.path(), &[bin]), None);
    }

    /// The list is this file's, so it is checked against the pack that ships.
    #[test]
    fn every_listed_tool_is_in_the_bundled_pack() {
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../policy/imperium-doctrine")
            .join("scripts");
        for tool in &AGENT_TOOLS {
            assert!(scripts.join(tool.file).is_file(), "{}", tool.file);
        }
    }

    #[test]
    fn where_the_pack_does_not_exist_no_path_is_named() {
        let project = tempfile::tempdir().unwrap();
        let root = bundled_pack().unwrap();
        let pack = imperium_workflow::Pack::load(&root).unwrap();
        let index = ContextIndex::new(vec![pack], project.path());
        let BundledPackNote(note) = BundledPackNote::of(&index, false).unwrap();
        assert!(note.contains("`imperium-doctrine:<path>`"), "{note}");
        assert!(note.contains("cannot run where"), "{note}");
        for part in [
            root.display().to_string().as_str(),
            "scripts/",
            ".mjs",
            ".js",
        ] {
            assert!(!note.contains(part), "{part}: {note}");
        }
    }
}
