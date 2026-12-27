//! `imperium workflow resolve`: what an agent in a role would be asked to load for a task.
//!
//! Without `--pack` the packs are layered as the daemon layers them for a session
//! ([`imperium_policy::packs::resolve`]): `workflow.enabled` is honoured, an unreadable pack is
//! skipped with a notice, listed folders are trusted, the packs pinned with `imperium pack` follow
//! them, and the bundled default pack (with the Imperium adapter pack beside it, when there)
//! stands in when nothing is listed or pinned. The bundled packs are found by this process's own
//! lookup, which can differ from the daemon's, so the packs used are named. With `--pack` only
//! the given folders are used, as before.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use imperium_config::Paths;
use imperium_policy::packs::{self, PackInputs};
use imperium_protocol::methods::{WorkflowsList, WorkflowsListParams};
use imperium_workflow::{ContextIndex, Pack};

pub fn resolve(
    role: &str,
    task: &str,
    project: Option<PathBuf>,
    packs: Vec<PathBuf>,
) -> anyhow::Result<()> {
    let project = match project {
        Some(project) => project,
        None => std::env::current_dir().context("could not read the current directory")?,
    };
    let index = if packs.is_empty() {
        configured(&project)?
    } else {
        Some(Arc::new(explicit(&packs, &project)?))
    };
    let Some(index) = index else {
        eprintln!("the workflow is turned off (workflow.enabled = false): no packs are used");
        return Ok(());
    };
    println!("{}", index.resolve(role, task).render());
    Ok(())
}

/// The packs the daemon would use for a session in `project`; `None` when the workflow is off.
pub(crate) fn configured(project: &Path) -> anyhow::Result<Option<Arc<ContextIndex>>> {
    let paths = Paths::from_env()?;
    let settings = imperium_config::load(&paths, Some(project), std::env::vars())?.settings()?;
    let workflow = &settings.workflow;
    let bundled = bundled_pack()
        .map(imperium_workflow::pack::bundled_with_adapter)
        .unwrap_or_default();
    let resolved = packs::resolve(
        &PackInputs {
            enabled: workflow.enabled,
            listed: &workflow.packs,
            default_pack: workflow.default_pack,
            data_dir: paths.data_dir(),
            config_dir: paths.config_dir(),
            bundled: bundled.clone(),
        },
        project,
    );
    for notice in &resolved.notices {
        eprintln!("{notice}");
    }
    let Some(index) = resolved.index else {
        return Ok(None);
    };
    let used: Vec<&PathBuf> = bundled
        .iter()
        .filter(|bundled| index.packs().iter().any(|pack| &pack.root == *bundled))
        .collect();
    if !used.is_empty() {
        for bundled in used {
            eprintln!("using the bundled workflow pack {}", bundled.display());
        }
    } else if bundled.is_empty()
        && index.packs().is_empty()
        && workflow.packs.is_empty()
        && workflow.default_pack
    {
        eprintln!(
            "no bundled workflow pack was found (set IMPERIUM_RESOURCE_DIR to a resource folder)"
        );
    }
    Ok(Some(index))
}

/// The folders named with `--pack`, and nothing else: no pinned packs, no bundled pack, and the
/// workflow switch is not consulted. A folder that cannot be read fails the command.
fn explicit(folders: &[PathBuf], project: &Path) -> anyhow::Result<ContextIndex> {
    let packs = folders
        .iter()
        .map(|root| Pack::load(root).with_context(|| format!("workflow pack {}", root.display())))
        .collect::<anyhow::Result<Vec<_>>>()?;
    for warning in packs.iter().flat_map(|pack| &pack.warnings) {
        eprintln!("{warning}");
    }
    Ok(ContextIndex::new(packs, project))
}

/// The bundled default pack, the way the daemon looks for it: the folder `IMPERIUM_RESOURCE_DIR`
/// names, then beside this executable and one level up, then the source tree. The desktop app sets
/// the variable only for the daemon it starts, so a command line run from a shell may find a
/// different copy, or none.
fn bundled_pack() -> Option<PathBuf> {
    const RELATIVE: &str = "policy/imperium-doctrine";
    let mut candidates = Vec::new();
    if let Some(resources) = std::env::var_os("IMPERIUM_RESOURCE_DIR") {
        candidates.push(PathBuf::from(resources).join(RELATIVE));
    }
    if let Some(beside) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        candidates.push(beside.join(RELATIVE));
        candidates.push(beside.join("..").join(RELATIVE));
    }
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(RELATIVE),
    );
    candidates
        .into_iter()
        .find(|candidate| candidate.join("AGENTS.md").is_file())
}

/// Where the daemon reads pack approvals (`imperium_core::harnesses::pack::APPROVALS_FILE`).
const APPROVALS_FILE: &str = "workflow-runs/pack-approvals.json";

/// `text` without control characters: a pack's text may not drive the terminal.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// `imperium workflow approve <pack:name/package>`: the user reads the hash and trust sites
/// the daemon reports and types the start of the hash. There is no daemon method for it, so no
/// agent, MCP client or remote peer can ask for one; this command also refuses `--remote` and
/// anything but a terminal.
pub(crate) fn approve(workflow: &str, hash: Option<&str>) -> anyhow::Result<()> {
    if crate::rpc::REMOTE
        .get()
        .and_then(Option::as_deref)
        .is_some()
    {
        bail!("a package is approved on the computer that runs it, not over --remote");
    }
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        bail!("approving a workflow package needs your answer at a terminal");
    }
    let listed = crate::rpc::block_on(async {
        let (mut client, _) = crate::rpc::connect().await?;
        let listed = client
            .call::<WorkflowsList>(WorkflowsListParams::default())
            .await?;
        anyhow::Ok(listed.workflows)
    })?;
    let pack = listed
        .iter()
        .find(|info| info.name == workflow)
        .and_then(|info| info.meta.as_ref()?.get("pack").cloned())
        .with_context(|| {
            let names: Vec<String> = listed
                .iter()
                .filter(|info| info.name.starts_with("pack:"))
                .map(|info| clean(&info.name))
                .collect();
            format!(
                "no pack workflow `{}` is listed (is ratio.enabled on?); listed: {}",
                clean(workflow),
                names.join(", ")
            )
        })?;
    let shown = Shown::of(&pack, hash)?;
    println!("{}", shown.render(workflow));
    print!("Type the first 12 characters of the hash to approve, anything else to refuse: ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !shown.confirmed(&answer) {
        bail!("not approved");
    }
    let paths = Paths::from_env()?;
    record(paths.data_dir(), &shown)?;
    println!("approved {}", clean(workflow));
    Ok(())
}

/// What the user is asked to approve.
struct Shown {
    pack: String,
    package: String,
    root: String,
    hash: String,
    trust: Vec<String>,
    complete: bool,
}

impl Shown {
    fn of(pack: &serde_json::Value, expected: Option<&str>) -> anyhow::Result<Shown> {
        let field = |name: &str| {
            pack[name]
                .as_str()
                .map(str::to_owned)
                .with_context(|| format!("the daemon did not report the package's {name}"))
        };
        let shown = Shown {
            pack: field("pack")?,
            package: field("package")?,
            root: field("root")?,
            hash: field("closureHash")?,
            trust: pack["trustSites"]
                .as_array()
                .map(|sites| {
                    sites
                        .iter()
                        .filter_map(|site| site.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            complete: pack["trustSitesComplete"].as_bool().unwrap_or(false),
        };
        if expected.is_some_and(|expected| expected != shown.hash) {
            bail!(
                "the package's hash is now {}, not the one given",
                clean(&shown.hash)
            );
        }
        Ok(shown)
    }

    fn render(&self, workflow: &str) -> String {
        let mut text = format!(
            "{}\n  from {}\n  hash {}\n  trust sites:",
            clean(workflow),
            clean(&self.root),
            clean(&self.hash)
        );
        if self.trust.is_empty() {
            text.push_str(" none");
        }
        for site in &self.trust {
            text.push_str("\n    ");
            text.push_str(&clean(site));
        }
        if !self.complete {
            text.push_str("\n  (the list may be incomplete)");
        }
        text
    }

    fn confirmed(&self, answer: &str) -> bool {
        self.hash
            .get(..12)
            .is_some_and(|start| answer.trim() == start)
    }
}

/// Adds the approval to the daemon's record, replacing the file in one step.
fn record(data_dir: &Path, shown: &Shown) -> anyhow::Result<()> {
    let file = data_dir.join(APPROVALS_FILE);
    let mut entries = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
            .context("the approvals record is damaged; delete it and approve again")?["approvals"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error).context("could not read the approvals record"),
    };
    let entry = serde_json::json!({
        "pack": shown.pack, "package": shown.package, "closureHash": shown.hash,
    });
    if !entries.contains(&entry) {
        entries.push(entry);
    }
    let folder = file.parent().context("the record has no folder")?;
    std::fs::create_dir_all(folder)?;
    let temporary = file.with_extension("json.tmp");
    std::fs::write(
        &temporary,
        serde_json::to_vec_pretty(&serde_json::json!({ "approvals": entries }))?,
    )?;
    std::fs::rename(&temporary, &file)?;
    Ok(())
}

#[cfg(test)]
mod approve_tests {
    use super::*;

    fn pack() -> serde_json::Value {
        serde_json::json!({
            "pack": "demo", "package": "triage", "root": "packs/demo",
            "closureHash": "0123456789abcdef", "trustSites": ["x\u{1b}[2J"],
            "trustSitesComplete": true,
        })
    }

    #[test]
    fn only_the_typed_hash_approves_and_the_daemon_reads_the_record() {
        let shown = Shown::of(&pack(), None).unwrap();
        assert!(shown.confirmed("0123456789ab\n"));
        assert!(!shown.confirmed("y"));
        assert!(!shown.render("pack:demo/triage").contains('\u{1b}'));
        assert!(Shown::of(&pack(), Some("other")).is_err());

        let data = tempfile::tempdir().unwrap();
        record(data.path(), &shown).unwrap();
        record(data.path(), &shown).unwrap();
        let read = imperium_core::harnesses::pack::approvals(data.path());
        assert_eq!(read.len(), 1);
        assert!(read.contains(&(
            "demo".to_owned(),
            "triage".to_owned(),
            "0123456789abcdef".to_owned()
        )));
    }
}
