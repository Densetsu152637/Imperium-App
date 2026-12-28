//! `imperium pack`: policy pack updates. A pack is fetched from a source the user added, shown
//! as a diff against the pinned version, and pinned only when the user accepts it. Nothing here
//! talks to the daemon: sources live in the user's config folder, pins in the data folder, and
//! sessions read the pins when they start. The daemon's `packs.*` works on the same files and
//! fetches with the same code.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::bail;
use imperium_config::Paths;
use imperium_workflow::update::{
    Diff, MIN_HASH_PREFIX, PackStore, Pending, PinnedSnapshot, Source, Sources, check_revision,
    check_url, fetch, valid_name,
};

/// Doctrine's plugin name, which is also its skills' namespace.
const DOCTRINE: &str = "doctrine";

fn store(paths: &Paths) -> PackStore {
    PackStore::new(paths.data_dir())
}

fn short(hash: &str) -> &str {
    &hash[..MIN_HASH_PREFIX.min(hash.len())]
}

/// The Doctrine version sessions here resolve, beside the newest one installed.
fn doctrine_lines(resolved: Option<&str>, newest: Option<&str>) -> Vec<String> {
    let mut lines = vec![format!(
        "Doctrine  resolved {}, newest installed {}",
        resolved.unwrap_or("none"),
        newest.unwrap_or("none found")
    )];
    if let (Some(resolved), Some(newest)) = (resolved, newest)
        && resolved != newest
    {
        lines.push(format!(
            "warning: sessions use Doctrine {resolved} but {newest} is installed; \
             update the pack, or re-pin the bundled copy with scripts/pin-doctrine.sh"
        ));
    }
    lines
}

/// The config folders of the agent hosts that install Doctrine as a plugin.
fn host_homes() -> Vec<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    [("CLAUDE_CONFIG_DIR", ".claude"), ("CODEX_HOME", ".codex")]
        .into_iter()
        .filter_map(|(variable, folder)| {
            std::env::var_os(variable)
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| Path::new(home).join(folder)))
        })
        .collect()
}

fn show_doctrine() -> anyhow::Result<()> {
    let index = crate::workflow::configured(&std::env::current_dir()?)?;
    let resolved = index.as_ref().and_then(|index| {
        index
            .packs()
            .iter()
            .find(|pack| pack.skills_prefix.as_deref() == Some(DOCTRINE))
            .and_then(|pack| pack.version.as_deref())
    });
    let newest = imperium_workflow::pack::newest_installed(DOCTRINE, &host_homes());
    for line in doctrine_lines(resolved, newest.as_deref()) {
        println!("{line}");
    }
    Ok(())
}

pub fn list() -> anyhow::Result<()> {
    if let Err(error) = show_doctrine() {
        println!("Doctrine  problem: {error:#}");
    }
    let paths = Paths::from_env()?;
    let sources = Sources::load(paths.config_dir())?;
    if sources.iter().next().is_none() {
        println!(
            "No pack sources. Add one with: imperium pack add-source <name> <git-url>\n\
             (sources are kept in {})",
            Sources::path(paths.config_dir()).display()
        );
        return Ok(());
    }
    let store = store(&paths);
    for (name, source) in sources.iter() {
        let revision = source
            .revision
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        println!("{name}  {}{revision}", source.url);
        match store.pinned_snapshot(name) {
            Ok(Some(found)) => println!(
                "  pinned   sha256:{} at commit {}",
                short(&found.pin.hash),
                short(&found.pin.commit)
            ),
            Ok(None) => println!("  pinned   nothing yet"),
            Err(error) => println!("  pinned   problem: {error}"),
        }
        match store.pending(name) {
            Ok(Some((pending, _))) => println!(
                "  pending  sha256:{} (review with: imperium pack diff {name})",
                short(&pending.hash)
            ),
            Ok(None) => {}
            Err(error) => println!("  pending  problem: {error}"),
        }
    }
    Ok(())
}

pub fn add_source(name: String, url: String, revision: Option<String>) -> anyhow::Result<()> {
    if !valid_name(&name) {
        bail!(
            "{name:?} cannot name a pack source: use 1-40 letters, digits, '-', '_' or '.', not starting with '.'"
        );
    }
    check_url(&url)?;
    if let Some(revision) = &revision {
        check_revision(revision)?;
    }
    let paths = Paths::from_env()?;
    // A pack's name prefixes its references (`<name>:<path>`), so a source may not share the
    // name of a pack already listed in workflow.packs.
    let settings = imperium_config::load(&paths, None, std::env::vars())?.settings()?;
    if let Some(root) = listed_pack_called(&settings.workflow.packs, &name) {
        bail!(
            "{} in workflow.packs is already called {name}; pick another source name",
            root.display()
        );
    }
    let mut sources = Sources::load(paths.config_dir())?;
    sources.add(&name, Source { url, revision })?;
    sources.save(paths.config_dir())?;
    println!("Added pack source {name}. Fetch it with: imperium pack check {name}");
    Ok(())
}

/// The entry of `workflow.packs` whose pack is already called `name`. A `builtin:` entry is the
/// bundled pack, which is called by its own name, and the Imperium adapter pack beside it.
fn listed_pack_called<'a>(packs: &'a [PathBuf], name: &str) -> Option<&'a PathBuf> {
    packs.iter().find(|root| {
        let listed = match imperium_policy::packs::builtin_pack_name(root) {
            Some(bundled) => {
                if name == imperium_workflow::pack::ADAPTER {
                    return true;
                }
                bundled.to_string()
            }
            None => imperium_workflow::Pack::load(root)
                .map(|pack| pack.name)
                .unwrap_or_else(|_| {
                    root.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                }),
        };
        listed == name
    })
}

pub fn remove_source(name: String) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let mut sources = Sources::load(paths.config_dir())?;
    if !sources.remove(&name) {
        bail!("no pack source named {name}");
    }
    sources.save(paths.config_dir())?;
    store(&paths).forget(&name)?;
    println!(
        "Removed {name}, its pin and any pending update. Sessions started from now on no longer use it."
    );
    Ok(())
}

pub fn check(name: Option<String>) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let sources = Sources::load(paths.config_dir())?;
    let names: Vec<String> = match name {
        Some(name) => {
            if sources.get(&name).is_none() {
                bail!("no pack source named {name}; see imperium pack list");
            }
            vec![name]
        }
        None => sources.iter().map(|(name, _)| name.clone()).collect(),
    };
    if names.is_empty() {
        println!("No pack sources. Add one with: imperium pack add-source <name> <git-url>");
        return Ok(());
    }
    let store = store(&paths);
    let mut failed = 0;
    for name in names {
        let source = sources.get(&name).expect("the name came from the sources");
        if let Err(error) = check_one(&store, &name, source) {
            eprintln!("{name}: {error:#}");
            failed += 1;
        }
    }
    if failed > 0 {
        bail!("{failed} pack source(s) could not be checked");
    }
    Ok(())
}

fn check_one(store: &PackStore, name: &str, source: &Source) -> anyhow::Result<()> {
    let (snapshot, commit) = fetch(store, source)?;
    if snapshot.is_empty() {
        bail!("the source has no files");
    }
    let (pinned, note) = baseline(store, name);
    let hash = snapshot.hash();
    if pinned.as_ref().is_some_and(|found| found.pin.hash == hash) {
        store.reject(name)?;
        println!("{name}: up to date (sha256:{})", short(&hash));
        return Ok(());
    }
    let diff = Diff::between(pinned.as_ref().map(|found| &found.snapshot), &snapshot);
    let pending = store.stage(name, &source.url, &commit, &snapshot)?;
    println!("{name}: an update is waiting for your decision");
    print_update(
        &source.url,
        &pending,
        pinned.as_ref().map(|p| p.pin.hash.as_str()),
    );
    if !snapshot.skipped.is_empty() {
        println!(
            "  left out {} entries that are not regular files",
            snapshot.skipped.len()
        );
    }
    if let Some(note) = note {
        println!("\n{note}");
    }
    println!("{}", diff.render(false));
    println!("Nothing has been applied; sessions keep using the pinned version.");
    println!(
        "To apply it: imperium pack accept {name} --hash {}{}\nTo discard it: imperium pack reject {name}",
        short(&pending.hash),
        if diff.has_loosening() {
            " --allow-loosening"
        } else {
            ""
        }
    );
    Ok(())
}

/// The pinned version to compare with and, when there is none, what that means for the review.
fn baseline(store: &PackStore, name: &str) -> (Option<PinnedSnapshot>, Option<String>) {
    let bundled = if store.pins().map(|pins| pins.is_empty()).unwrap_or(true) {
        " With no folders in workflow.packs, the bundled Imperium Doctrine snapshot also \
         stops loading once this is the first pack pinned."
    } else {
        ""
    };
    match store.pinned_snapshot(name) {
        Ok(Some(found)) => (Some(found), None),
        Ok(None) => (
            None,
            Some(format!(
                "NO COMPARISON: nothing is pinned for {name}, so this version is shown in full \
                 and nothing can be flagged as loosening.{bundled}"
            )),
        ),
        Err(error) => (
            None,
            Some(format!(
                "NO COMPARISON: the pinned version of {name} could not be verified ({error}), so \
                 this version is shown in full and nothing can be flagged as loosening.{bundled}"
            )),
        ),
    }
}

fn print_update(url: &str, pending: &Pending, pinned: Option<&str>) {
    println!("  source   {url}");
    println!("  commit   {}", pending.commit);
    match pinned {
        Some(hash) => println!("  pinned   sha256:{hash}"),
        None => println!("  pinned   nothing yet"),
    }
    println!("  new      sha256:{}", pending.hash);
}

pub fn diff(name: String, full: bool) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let store = store(&paths);
    let Some((pending, snapshot)) = store.pending(&name)? else {
        bail!("{name} has no pending update; run imperium pack check {name}");
    };
    let (pinned, note) = baseline(&store, &name);
    let diff = Diff::between(pinned.as_ref().map(|found| &found.snapshot), &snapshot);
    print_update(
        &pending.url,
        &pending,
        pinned.as_ref().map(|p| p.pin.hash.as_str()),
    );
    if let Some(note) = note {
        println!("\n{note}");
    }
    println!("{}", diff.render(full));
    Ok(())
}

pub fn accept(name: String, hash: Option<String>, allow_loosening: bool) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let store = store(&paths);
    let Some((pending, snapshot)) = store.pending(&name)? else {
        bail!("{name} has no pending update; run imperium pack check {name}");
    };
    let id = short(&pending.hash).to_string();
    let (pinned, note) = baseline(&store, &name);
    if let Some(note) = &note {
        println!("{note}");
    }
    let (hash, allow) = match hash {
        Some(hash) => (hash, allow_loosening),
        None => {
            if !std::io::stdin().is_terminal() {
                bail!(
                    "accepting needs your answer at a terminal, or pass --hash {id} after reading \
                     imperium pack diff {name}"
                );
            }
            let diff = Diff::between(pinned.as_ref().map(|found| &found.snapshot), &snapshot);
            println!("{}", diff.render(false));
            let loosening = diff.has_loosening();
            let answer = if loosening {
                format!("accept {id} loosening")
            } else {
                format!("accept {id}")
            };
            print!("Type `{answer}` to pin this version, anything else to leave it pending: ");
            std::io::stdout().flush()?;
            let mut typed = String::new();
            std::io::stdin().read_line(&mut typed)?;
            if typed.trim() != answer {
                println!("Not applied; the update stays pending.");
                return Ok(());
            }
            (pending.hash.clone(), loosening)
        }
    };
    let pin = store.accept(&name, &hash, allow)?;
    println!(
        "Pinned {name} at sha256:{} (commit {}). Sessions started from now on use it.",
        short(&pin.hash),
        short(&pin.commit)
    );
    Ok(())
}

pub fn reject(name: String) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    if store(&paths).reject(&name)? {
        println!("Discarded the pending update for {name}; the pinned version is unchanged.");
    } else {
        println!("{name} has no pending update.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_cannot_take_the_name_of_the_bundled_pack() {
        for entry in ["builtin:imperium-doctrine", "builtin:agent-custom-workflow"] {
            let packs = [PathBuf::from(entry)];
            assert_eq!(
                listed_pack_called(&packs, "imperium-doctrine"),
                Some(&packs[0]),
                "{entry}"
            );
            assert_eq!(
                listed_pack_called(&packs, "imperium-adapter"),
                Some(&packs[0]),
                "{entry}"
            );
            assert_eq!(listed_pack_called(&packs, "other"), None, "{entry}");
        }
    }

    #[test]
    fn a_stale_doctrine_pin_is_listed_with_a_warning() {
        let stale = doctrine_lines(Some("0.16.0"), Some("0.17.1"));
        assert_eq!(
            stale[0],
            "Doctrine  resolved 0.16.0, newest installed 0.17.1"
        );
        assert!(stale[1].starts_with("warning: sessions use Doctrine 0.16.0"));
        assert_eq!(doctrine_lines(Some("0.17.1"), Some("0.17.1")).len(), 1);
        assert_eq!(doctrine_lines(Some("0.17.1"), None).len(), 1);
    }
}
