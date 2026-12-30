//! `imperium memory`: browse and edit the user's global memories directly in their folder.
//!
//! An environment's memory is its `Memory.md` (open it from the environment's window, or find
//! the folders with `imperium workspaces`); it is a file to edit, not entries to list here.

use anyhow::{Context, bail};
use imperium_config::Paths;
use imperium_memory::{Scope, Store};
use imperium_protocol::methods::{
    MemoryConsolidate, MemoryConsolidateParams, MemoryForget, MemoryForgetParams,
    MemoryForgetResult, MemoryHistory, MemoryHistoryPurge, MemoryHistoryTarget, MemoryOverlayApply,
    MemoryOverlayDrop, MemoryOverlayList, MemoryOverlayListParams, MemoryOverlayTarget,
    MemoryRestore, MemoryRestoreParams, MemoryShow, MemoryShowParams,
};

fn store() -> anyhow::Result<Store> {
    let paths = Paths::from_env()?;
    Ok(Store::new(paths.data_dir()))
}

pub fn list() -> anyhow::Result<()> {
    let entries = store()?.list();
    if entries.is_empty() {
        println!("No global memories saved. An environment's notes are in its Memory.md.");
    }
    for entry in entries {
        println!(
            "{:<32} {:<16} {:<10} {}",
            entry.name,
            entry.scope.as_str(),
            entry.kind,
            entry.description
        );
    }
    Ok(())
}

pub fn search(query: &str) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let mut store = store()?;
    // A configuration that cannot be read leaves the search as it always was.
    let cached = imperium_config::load(&paths, None, std::env::vars())
        .and_then(|config| config.settings())
        .is_ok_and(|settings| settings.memory.search_cache);
    if cached {
        store = store.with_search_cache(paths.data_dir());
    }
    for entry in store.search(query, 10) {
        println!(
            "{:<32} {:<16} {}",
            entry.name,
            entry.scope.as_str(),
            entry.description
        );
    }
    Ok(())
}

pub fn show(name: &str) -> anyhow::Result<()> {
    let store = store()?;
    let all = store.list();
    let Some(at) = all.iter().position(|entry| entry.name == name) else {
        bail!("no global memory named {name}");
    };
    let entry = &all[at];
    let today = imperium_memory::today();
    if let Some(outdated) = &imperium_memory::graph::outdated(&all, &today)[at] {
        println!("outdated: {outdated}");
    }
    println!(
        "{} ({}, {}, saved {} from {})\n{}\nfile: {}\n\n{}",
        entry.name,
        entry.scope.as_str(),
        entry.kind,
        entry.created,
        entry.source,
        entry.description,
        entry.path.display(),
        entry.body
    );
    Ok(())
}

/// `memory forget`: the daemon deletes the entry and records it in the history, so this needs
/// the daemon and deletes nothing without it.
pub async fn forget(name: String, scope: Option<String>) -> anyhow::Result<()> {
    global_only(scope)?;
    let (mut client, _) = crate::rpc::connect()
        .await
        .context("nothing was deleted: forgetting a memory needs the daemon")?;
    let params = MemoryForgetParams { name: name.clone() };
    let result = client.call::<MemoryForget>(params).await?;
    for line in forgot_lines(&name, &result) {
        println!("{line}");
    }
    Ok(())
}

/// Refuses every scope but the global one, whose entries are the only ones listed here.
fn global_only(scope: Option<String>) -> anyhow::Result<()> {
    let scope = match scope {
        Some(scope) => Scope::parse(&scope).with_context(|| {
            format!("unknown scope {scope}; only global memories are listed here")
        })?,
        None => Scope::Global,
    };
    if scope != Scope::Global {
        bail!(
            "environment memory is the Memory.md file of the environment: edit it there \
             (`imperium workspaces` shows where)"
        );
    }
    Ok(())
}

/// What `memory forget` prints.
fn forgot_lines(name: &str, result: &MemoryForgetResult) -> Vec<String> {
    let scope = Scope::Global.as_str();
    let mut lines = vec![if result.forgotten {
        format!("forgot {name} ({scope})")
    } else {
        format!("{name} is not saved in {scope}")
    }];
    if let Some(warning) = &result.warning {
        lines.push(format!("warning: {warning}"));
    }
    lines
}

fn target(name: String, environment_id: Option<String>) -> MemoryHistoryTarget {
    MemoryHistoryTarget {
        environment_id,
        name,
    }
}

/// `memory history`, and with `--purge` the deletion of one entry's history. Needs the daemon.
pub async fn history(name: String, env: Option<String>, purge: bool) -> anyhow::Result<()> {
    let (mut client, _) = crate::rpc::connect().await?;
    if purge {
        client.call::<MemoryHistoryPurge>(target(name, env)).await?;
        println!("history purged");
        return Ok(());
    }
    let result = client.call::<MemoryHistory>(target(name, env)).await?;
    if let Some(warning) = result.warning {
        println!("warning: {warning}");
    }
    for change in result.changes {
        println!(
            "{} {:<16} {:<18} {} {}",
            change.rev,
            change.at_ms / 1000,
            change.tool,
            change.session_id.unwrap_or_default(),
            change.agent_id.unwrap_or_default()
        );
    }
    Ok(())
}

pub async fn show_at(name: String, rev: String) -> anyhow::Result<()> {
    let (mut client, _) = crate::rpc::connect().await?;
    let params = MemoryShowParams {
        target: target(name, None),
        rev: Some(rev),
    };
    println!("{}", client.call::<MemoryShow>(params).await?.text);
    Ok(())
}

pub async fn restore(name: String, rev: String, env: Option<String>) -> anyhow::Result<()> {
    let (mut client, _) = crate::rpc::connect().await?;
    let params = MemoryRestoreParams {
        target: target(name, env),
        rev,
    };
    client.call::<MemoryRestore>(params).await?;
    println!("restored");
    Ok(())
}

/// `memory consolidate`: what it proposes waits for `memory overlay apply`.
pub async fn consolidate() -> anyhow::Result<()> {
    let (mut client, _) = crate::rpc::connect().await?;
    let done = client
        .call::<MemoryConsolidate>(MemoryConsolidateParams {})
        .await?;
    println!("model calls: {}", done.calls);
    if done.applied.is_empty() {
        println!("no changes proposed");
    } else {
        println!("changes proposed to: {}", done.applied.join(", "));
        println!("review: imperium memory overlay list consolidation");
    }
    Ok(())
}

pub async fn overlay_list(session_id: String) -> anyhow::Result<()> {
    let (mut client, _) = crate::rpc::connect().await?;
    let result = client
        .call::<MemoryOverlayList>(MemoryOverlayListParams { session_id })
        .await?;
    if result.changes.is_empty() {
        println!("no changes are waiting");
    }
    for change in result.changes {
        println!("{}", change.id);
        for (mark, text) in [('-', change.base), ('+', change.text)] {
            for line in text.unwrap_or_default().lines() {
                println!("  {mark} {line}");
            }
        }
    }
    Ok(())
}

pub async fn overlay_apply(session_id: String, id: Option<String>) -> anyhow::Result<()> {
    let (mut client, _) = crate::rpc::connect().await?;
    let done = client
        .call::<MemoryOverlayApply>(MemoryOverlayTarget { session_id, id })
        .await?;
    for name in done.applied {
        println!("applied {name}");
    }
    for name in done.conflicts {
        println!("kept waiting, memory changed since: {name}");
    }
    Ok(())
}

pub async fn overlay_drop(session_id: String, id: Option<String>) -> anyhow::Result<()> {
    let (mut client, _) = crate::rpc::connect().await?;
    client
        .call::<MemoryOverlayDrop>(MemoryOverlayTarget { session_id, id })
        .await?;
    println!("dropped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forget_says_what_it_did_and_prints_the_warning() {
        let done = MemoryForgetResult {
            forgotten: true,
            warning: None,
        };
        assert_eq!(forgot_lines("shell", &done), ["forgot shell (global)"]);
        let unknown = MemoryForgetResult {
            forgotten: false,
            warning: Some("not recorded".into()),
        };
        assert_eq!(
            forgot_lines("shell", &unknown),
            ["shell is not saved in global", "warning: not recorded"]
        );
    }

    #[test]
    fn forget_refuses_another_scope_than_global() {
        assert!(global_only(None).is_ok());
        assert!(global_only(Some("global".into())).is_ok());
        let error = global_only(Some("environment".into())).unwrap_err();
        assert!(error.to_string().contains("Memory.md"), "{error}");
        assert!(global_only(Some("nowhere".into())).is_err());
    }
}
