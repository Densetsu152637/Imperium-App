//! The notices about one agent, in `<data>/agents/<id>/notices.json`, kept until the user reads
//! them so that a client which connects later still gets them.

use super::{AgentStore, check_version, folder};
use imperium_protocol::initiative::{InitiativeNotice, NoticeAction, NoticeKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The most notices kept for one agent; the oldest go first.
const CAP: usize = 200;
const FILE: &str = "notices.json";
/// One writer at a time: a change reads the file and writes it again.
static LOCK: Mutex<()> = Mutex::new(());
/// The notices no store could take (one written by a newer version is not written over), by data
/// folder. Held until this daemon stops, so that a client which connects later still gets them.
static UNKEPT: Mutex<Vec<(PathBuf, InitiativeNotice)>> = Mutex::new(Vec::new());

fn unkept() -> std::sync::MutexGuard<'static, Vec<(PathBuf, InitiativeNotice)>> {
    UNKEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read(dir: &Path) -> Vec<InitiativeNotice> {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write(dir: &Path, notices: &[InitiativeNotice]) -> std::io::Result<()> {
    let next = dir.join("notices.json.tmp");
    std::fs::write(&next, serde_json::to_vec(notices)?)?;
    std::fs::rename(&next, dir.join(FILE))
}

fn actions(kind: NoticeKind) -> Vec<NoticeAction> {
    match kind {
        NoticeKind::Blocked | NoticeKind::CannotSummarise => {
            vec![NoticeAction::ChangeModel, NoticeAction::FreshConversation]
        }
        _ => Vec::new(),
    }
}

/// Adds `notice` to `kept` and returns it as it stands there. An unread notice that says the same
/// is the same episode: it is counted again under its id, not added twice.
fn append(
    kept: &mut Vec<InitiativeNotice>,
    mut notice: InitiativeNotice,
    now: u64,
) -> InitiativeNotice {
    let same = kept.iter_mut().find(|old| {
        !old.read
            && old.agent_id == notice.agent_id
            && old.kind == notice.kind
            && old.title == notice.title
            && old.body == notice.body
            && old.session_id == notice.session_id
    });
    if let Some(old) = same {
        old.count = old.count.saturating_add(1);
        return old.clone();
    }
    // The agent id is one plain name (it named a folder), so the first dot ends it.
    let mut n = 0;
    notice.id = loop {
        let id = format!("{}.{now}.{n}", notice.agent_id);
        if !kept.iter().any(|old| old.id == id) {
            break id;
        }
        n += 1;
    };
    kept.push(notice.clone());
    notice
}

/// Keeps `notice` and returns it as stored (see [`append`]). One the agent's store cannot take is
/// held in memory instead.
pub(crate) fn add(data_dir: &Path, mut notice: InitiativeNotice, now: u64) -> InitiativeNotice {
    notice.actions = actions(notice.kind);
    notice.created_at = now;
    notice.count = 1;
    notice.read = false;
    let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let store = match AgentStore::open(data_dir, &notice.agent_id) {
        Ok(store) => store,
        Err(reason) => {
            tracing::warn!(%reason, "could not keep an agent's notice");
            if folder(data_dir, &notice.agent_id).is_none() {
                return notice;
            }
            return hold(data_dir, notice, now);
        }
    };
    let mut kept = read(&store.dir);
    let added = append(&mut kept, notice, now);
    let over = kept.len().saturating_sub(CAP);
    kept.drain(..over);
    if let Err(error) = write(&store.dir, &kept) {
        tracing::warn!(%error, "could not keep an agent's notice");
        return hold(data_dir, added, now);
    }
    added
}

/// Holds a notice no store took.
fn hold(data_dir: &Path, notice: InitiativeNotice, now: u64) -> InitiativeNotice {
    let mut held = unkept();
    let mut here: Vec<InitiativeNotice> = Vec::new();
    held.retain(|(dir, old)| {
        let ours = dir == data_dir;
        if ours {
            here.push(old.clone());
        }
        !ours
    });
    let added = append(&mut here, notice, now);
    let over = here.len().saturating_sub(CAP);
    here.drain(..over);
    held.extend(here.into_iter().map(|one| (data_dir.to_path_buf(), one)));
    added
}

/// The notices of `agent_ids`, oldest first. The caller names the agents that still exist.
pub(crate) fn list(
    data_dir: &Path,
    agent_ids: &[String],
    unread_only: bool,
) -> Vec<InitiativeNotice> {
    let mut all: Vec<InitiativeNotice> = agent_ids
        .iter()
        .filter_map(|id| folder(data_dir, id))
        .filter(|dir| check_version(dir).is_ok())
        .flat_map(|dir| read(&dir))
        .collect();
    all.extend(
        unkept()
            .iter()
            .filter(|(dir, notice)| dir == data_dir && agent_ids.contains(&notice.agent_id))
            .map(|(_, notice)| notice.clone()),
    );
    all.retain(|notice| !unread_only || !notice.read);
    all.sort_by_key(|notice| notice.created_at);
    all
}

/// Marks the named notices read; an id that names nothing is skipped.
pub(crate) fn mark_read(data_dir: &Path, ids: &[String]) -> Result<(), String> {
    let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    for (dir, notice) in unkept().iter_mut() {
        if dir == data_dir && ids.contains(&notice.id) {
            notice.read = true;
        }
    }
    let mut agents: Vec<&str> = ids.iter().filter_map(|id| id.split('.').next()).collect();
    agents.sort_unstable();
    agents.dedup();
    for dir in agents.iter().filter_map(|agent| folder(data_dir, agent)) {
        if check_version(&dir).is_err() {
            continue;
        }
        let mut kept = read(&dir);
        let mut changed = false;
        for notice in &mut kept {
            if !notice.read && ids.contains(&notice.id) {
                notice.read = true;
                changed = true;
            }
        }
        if changed {
            write(&dir, &kept)
                .map_err(|error| format!("the notices cannot be marked read: {error}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(agent: &str, kind: NoticeKind, body: &str) -> InitiativeNotice {
        InitiativeNotice {
            environment_id: "e".into(),
            environment_name: "env".into(),
            agent_id: agent.into(),
            agent_name: "agent".into(),
            kind,
            title: "title".into(),
            body: body.into(),
            session_id: None,
            id: String::new(),
            count: 0,
            created_at: 0,
            read: false,
            actions: Vec::new(),
        }
    }

    #[test]
    fn repeats_are_counted_once_and_reading_survives_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let agents = vec!["a".to_string()];
        let first = add(dir.path(), notice("a", NoticeKind::Blocked, "x"), 1);
        assert_eq!(first.actions.len(), 2);
        assert_eq!(first.agent_id, "a");
        let again = add(dir.path(), notice("a", NoticeKind::Blocked, "x"), 2);
        assert_eq!((again.id.clone(), again.count), (first.id.clone(), 2));
        assert_eq!(list(dir.path(), &agents, true).len(), 1);
        mark_read(dir.path(), std::slice::from_ref(&first.id)).unwrap();
        assert!(list(dir.path(), &agents, true).is_empty());
        assert_eq!(list(dir.path(), &agents, false).len(), 1);
        // Read: the next one starts a new episode.
        let next = add(dir.path(), notice("a", NoticeKind::Blocked, "x"), 3);
        assert_ne!(next.id, first.id);
    }

    #[test]
    fn notices_are_capped_and_go_with_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let agents = vec!["a".to_string()];
        for n in 0..CAP + 5 {
            add(
                dir.path(),
                notice("a", NoticeKind::Digest, &n.to_string()),
                n as u64,
            );
        }
        let kept = list(dir.path(), &agents, false);
        assert_eq!(kept.len(), CAP);
        assert_eq!(kept[0].body, "5");
        super::super::remove(dir.path(), "a");
        assert!(list(dir.path(), &agents, false).is_empty());
    }

    #[test]
    fn a_newer_store_is_left_alone_and_its_notice_still_reaches_a_later_client() {
        let dir = tempfile::tempdir().unwrap();
        let agents = vec!["a".to_string()];
        let store = dir.path().join("agents").join("a");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("version"), "99").unwrap();
        let first = add(dir.path(), notice("a", NoticeKind::NotStarted, "x"), 1);
        let again = add(dir.path(), notice("a", NoticeKind::NotStarted, "x"), 2);
        assert_eq!((again.id.clone(), again.count), (first.id.clone(), 2));
        assert!(!store.join(FILE).exists());
        assert_eq!(list(dir.path(), &agents, true).len(), 1);
        mark_read(dir.path(), std::slice::from_ref(&first.id)).unwrap();
        assert!(list(dir.path(), &agents, true).is_empty());
        assert_eq!(list(dir.path(), &agents, false).len(), 1);
    }
}
