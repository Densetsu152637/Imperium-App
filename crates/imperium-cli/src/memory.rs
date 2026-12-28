//! `imperium memory`: browse and edit the user's global memories directly in their folder.
//!
//! An environment's memory is its `Memory.md` (open it from the environment's window, or find
//! the folders with `imperium workspaces`); it is a file to edit, not entries to list here.

use anyhow::{Context, bail};
use imperium_config::Paths;
use imperium_memory::{Scope, Store};
use imperium_protocol::methods::{
    MemoryConsolidate, MemoryConsolidateParams, MemoryHistory, MemoryHistoryPurge,
    MemoryHistoryTarget, MemoryOverlayApply, MemoryOverlayDrop, MemoryOverlayList,
    MemoryOverlayListParams, MemoryOverlayTarget, MemoryRestore, MemoryRestoreParams, MemoryShow,
    MemoryShowParams,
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

pub fn forget(name: &str, scope: Option<String>) -> anyhow::Result<()> {
    let store = store()?;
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
    if store.forget(name, scope)? {
        println!("forgot {name} ({})", scope.as_str());
    } else {
        println!("{name} is not saved in {}", scope.as_str());
    }
    Ok(())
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
