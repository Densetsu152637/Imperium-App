//! `memory.history`, `memory.show`, `memory.restore` and `memory.history_purge` (MG/5). The
//! user's own calls: `access.rs` refuses them for phone and remote clients.

use imperium_memory::change::By;
use imperium_memory::environment::{EnvironmentMemory, FILE_NAME, sections};
use imperium_memory::overlay::{Overlay, Waiting};
use imperium_memory::{Scope, Store};
use imperium_protocol::methods::{
    Accepted, MemoryConsolidate, MemoryForget, MemoryForgetParams, MemoryForgetResult,
    MemoryHistory, MemoryHistoryPurge, MemoryHistoryResult, MemoryHistoryTarget,
    MemoryOverlayApply, MemoryOverlayApplyResult, MemoryOverlayChange, MemoryOverlayDrop,
    MemoryOverlayList, MemoryOverlayListParams, MemoryOverlayListResult, MemoryOverlayTarget,
    MemoryRestore, MemoryRestoreParams, MemoryShow, MemoryShowParams, MemoryShowResult,
};

use super::*;
use crate::memory_history::{self, History, Repo};

impl Connection {
    pub(super) fn dispatch_memory(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        let state = Arc::clone(&self.state);
        Some(match c.method {
            MemoryHistory::NAME => {
                call::<MemoryHistory>(c.params.take(), |p| history(&state, p).map_err(invalid))
            }
            MemoryShow::NAME => {
                call::<MemoryShow>(c.params.take(), |p| show(&state, p).map_err(invalid))
            }
            MemoryRestore::NAME => {
                call::<MemoryRestore>(c.params.take(), |p| restore(&state, p).map_err(invalid))
            }
            MemoryForget::NAME => {
                call::<MemoryForget>(c.params.take(), |p| forget(&state, p).map_err(invalid))
            }
            MemoryHistoryPurge::NAME => {
                call::<MemoryHistoryPurge>(c.params.take(), |p| purge(&state, p).map_err(invalid))
            }
            MemoryOverlayList::NAME => call::<MemoryOverlayList>(c.params.take(), |p| {
                overlay_list(&state, p).map_err(invalid)
            }),
            MemoryOverlayApply::NAME => call::<MemoryOverlayApply>(c.params.take(), |p| {
                overlay_apply(&state, p).map_err(invalid)
            }),
            MemoryOverlayDrop::NAME => call::<MemoryOverlayDrop>(c.params.take(), |p| {
                overlay_drop(&state, p).map_err(invalid)
            }),
            // Model calls: answered when they are done.
            MemoryConsolidate::NAME => {
                call_later::<MemoryConsolidate, _>(c.params.take(), c.later, |_| async move {
                    crate::memory_consolidation::run(state, false)
                        .await
                        .map_err(invalid)
                })
            }
            _ => return None,
        })
    }
}

fn invalid(message: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

/// The overlay of `session`, whose id names a folder: nothing that could leave it.
fn overlay(state: &DaemonState, session: &str) -> Result<Overlay, String> {
    if !crate::workspaces::safe_id(session) {
        return Err("not a session id".to_string());
    }
    Ok(Overlay::new(state.paths().data_dir(), session))
}

/// How a waiting change is named to the apply and drop calls.
fn change_id(change: &Waiting) -> String {
    let kind = if change.section { "section" } else { "entry" };
    format!("{kind}:{}", change.name)
}

/// The waiting changes `id` names: one, or all without an id.
fn named(overlay: &Overlay, id: Option<&str>) -> Result<Vec<Waiting>, String> {
    let mut waiting = overlay.list();
    if let Some(id) = id {
        waiting.retain(|change| change_id(change) == id);
        if waiting.is_empty() {
            return Err("no such waiting change".to_string());
        }
    }
    Ok(waiting)
}

fn overlay_list(
    state: &DaemonState,
    params: MemoryOverlayListParams,
) -> Result<MemoryOverlayListResult, String> {
    let changes = overlay(state, &params.session_id)?
        .list()
        .into_iter()
        .map(|change| MemoryOverlayChange {
            id: change_id(&change),
            section: change.section,
            name: change.name,
            base: change.base,
            text: change.text,
        })
        .collect();
    Ok(MemoryOverlayListResult { changes })
}

fn overlay_apply(
    state: &DaemonState,
    params: MemoryOverlayTarget,
) -> Result<MemoryOverlayApplyResult, String> {
    let overlay = overlay(state, &params.session_id)?;
    let wanted: Vec<String> = named(&overlay, params.id.as_deref())?
        .iter()
        .map(change_id)
        .collect();
    let (store, environment) = state.shared_memory(&params.session_id, "memory.overlay_apply");
    let done = overlay
        .apply(&store, environment.as_ref(), |change| {
            wanted.contains(&change_id(change))
        })
        .map_err(|error| error.to_string())?;
    Ok(MemoryOverlayApplyResult {
        applied: done.applied,
        conflicts: done.conflicts,
    })
}

fn overlay_drop(state: &DaemonState, params: MemoryOverlayTarget) -> Result<Accepted, String> {
    let overlay = overlay(state, &params.session_id)?;
    for change in named(&overlay, params.id.as_deref())? {
        overlay
            .remove(change.section, &change.name)
            .map_err(|error| error.to_string())?;
    }
    Ok(Accepted {})
}

/// The entry a target names: its repository, its file there, the file in use, and the section
/// of a `Memory.md` when one is named.
struct Place {
    repo: Repo,
    file: String,
    live: std::path::PathBuf,
    section: Option<String>,
}

fn place(state: &DaemonState, target: &MemoryHistoryTarget) -> Result<Place, String> {
    let data = state.paths().data_dir();
    let environment = target.environment_id.as_deref();
    let repo = History::new(data).repo(environment)?;
    let name = target.name.as_str();
    if let Some(environment) = environment {
        let live = crate::workspaces::memory_file(&state.workspaces_root(), environment)
            .ok_or("no such environment")?;
        return Ok(Place {
            repo,
            file: FILE_NAME.to_string(),
            live,
            section: (name != FILE_NAME).then(|| name.to_string()),
        });
    }
    entry_name(name)?;
    let live = data
        .join("memory")
        .join("global")
        .join(format!("{name}.md"));
    Ok(Place {
        repo,
        file: format!("{name}.md"),
        live,
        section: None,
    })
}

/// A global entry's name, which names a file: nothing that could leave its folder.
fn entry_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("not a memory name".to_string());
    }
    Ok(())
}

/// Commits what someone else wrote since the last change the daemon made.
fn catch_up(place: &Place) {
    let now = std::fs::read_to_string(&place.live).ok();
    if let Err(error) = place.repo.commit(
        &place.file,
        now.as_deref(),
        memory_history::EXTERNAL,
        "",
        None,
        None,
    ) {
        tracing::warn!("memory history: {error}");
    }
}

fn history(
    state: &DaemonState,
    target: MemoryHistoryTarget,
) -> Result<MemoryHistoryResult, String> {
    let place = place(state, &target)?;
    catch_up(&place);
    Ok(MemoryHistoryResult {
        changes: place.repo.log(&place.file, place.section.as_deref())?,
        warning: memory_history::warning(),
    })
}

/// The text at `rev`, which is a commit id and nothing else git would read.
fn text_at(place: &Place, rev: &str) -> Result<String, String> {
    if rev.len() < 4 || !rev.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("not a revision".to_string());
    }
    place
        .repo
        .at(rev, &place.file)
        .ok_or_else(|| "nothing was saved under that name at that revision".to_string())
}

fn show(state: &DaemonState, params: MemoryShowParams) -> Result<MemoryShowResult, String> {
    let place = place(state, &params.target)?;
    catch_up(&place);
    let text = match &params.rev {
        Some(rev) => text_at(&place, rev)?,
        None => std::fs::read_to_string(&place.live).map_err(|_| "no such memory")?,
    };
    let text = match &place.section {
        None => text,
        Some(name) => sections(&text)
            .into_iter()
            .find(|section| &section.name == name)
            .map(|section| format!("## {}\n{}", section.name, section.body))
            .ok_or("no such section at that revision")?,
    };
    Ok(MemoryShowResult { text })
}

fn restore(state: &DaemonState, params: MemoryRestoreParams) -> Result<Accepted, String> {
    let place = place(state, &params.target)?;
    if place.section.is_some() {
        return Err(format!(
            "an environment's memory is restored as a whole: name {FILE_NAME}"
        ));
    }
    catch_up(&place);
    let text = text_at(&place, &params.rev)?;
    let data = state.paths().data_dir();
    let by = By {
        tool: "memory_restore".to_string(),
        ..By::default()
    };
    match params.target.environment_id {
        None => Store::new(data)
            .with_sink(memory_history::sink(data))
            .by(by)
            .restore(&params.target.name, &text),
        Some(environment) => EnvironmentMemory::new(place.live.clone())
            .with_sink(environment, memory_history::sink(data))
            .by(by)
            .restore(&text),
    }
    .map_err(|error| error.to_string())?;
    Ok(Accepted {})
}

/// Deletes a global entry and records that in its history. It does not go through [`place`],
/// which opens the history first: the entry is deleted even where no history can be written.
fn forget(state: &DaemonState, params: MemoryForgetParams) -> Result<MemoryForgetResult, String> {
    entry_name(&params.name)?;
    let data = state.paths().data_dir();
    let by = By {
        tool: "memory_forget".to_string(),
        ..By::default()
    };
    let forgotten = Store::new(data)
        .with_sink(memory_history::sink(data))
        .by(by)
        .forget(&params.name, Scope::Global)
        .map_err(|error| error.to_string())?;
    Ok(MemoryForgetResult {
        forgotten,
        warning: memory_history::warning(),
    })
}

fn purge(state: &DaemonState, target: MemoryHistoryTarget) -> Result<Accepted, String> {
    let place = place(state, &target)?;
    if place.section.is_some() {
        return Err(format!(
            "an environment's history is purged as a whole: name {FILE_NAME}"
        ));
    }
    place.repo.purge(&place.file)?;
    Ok(Accepted {})
}

#[cfg(test)]
mod tests {
    use imperium_config::{Config, Layer, Paths};
    use imperium_memory::NewEntry;
    use imperium_protocol::jsonrpc::Outcome;
    use imperium_protocol::methods::Method;

    use super::*;

    struct User {
        connection: Connection,
        home: tempfile::TempDir,
    }

    /// The user's own connection to a daemon with a temporary home.
    fn user() -> User {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let mut user = User {
            connection: Connection::new(state).as_desktop_app_for_tests(),
            home,
        };
        user.call(
            Handshake::NAME,
            json!({
                "client": {"name": "test", "version": "0"},
                "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
            }),
        )
        .unwrap();
        user
    }

    impl User {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, ErrorObject> {
            let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            let handled = self.connection.handle_text(&request.to_string());
            match handled.response.expect("an immediate reply").outcome {
                Outcome::Result(result) => Ok(result),
                Outcome::Error(error) => Err(error),
            }
        }

        fn data(&self) -> std::path::PathBuf {
            Paths::under(self.home.path()).data_dir().to_path_buf()
        }

        fn save(&self, name: &str) {
            Store::new(&self.data())
                .save(NewEntry {
                    name: name.into(),
                    description: "the shell".into(),
                    kind: "user".into(),
                    scope: Scope::Global,
                    source: "test".into(),
                    body: "fish".into(),
                })
                .unwrap();
        }

        fn file(&self, name: &str) -> std::path::PathBuf {
            self.data()
                .join("memory")
                .join("global")
                .join(format!("{name}.md"))
        }
    }

    #[test]
    fn forget_is_recorded_with_its_tool_and_time_and_can_be_restored() {
        let mut user = user();
        user.save("shell");
        let done = user
            .call(MemoryForget::NAME, json!({"name": "shell"}))
            .unwrap();
        assert_eq!(done["forgotten"], true);
        assert!(!user.file("shell").exists());
        let history = user
            .call(MemoryHistory::NAME, json!({"name": "shell"}))
            .unwrap();
        let newest = &history["changes"][0];
        assert_eq!(newest["tool"], "memory_forget");
        assert!(newest["at_ms"].as_u64().unwrap() > 0);
        let before = history["changes"][1]["rev"].as_str().unwrap();
        user.call(
            MemoryRestore::NAME,
            json!({"target": {"name": "shell"}, "rev": before}),
        )
        .unwrap();
        assert!(user.file("shell").is_file());

        let unknown = user
            .call(MemoryForget::NAME, json!({"name": "nobody"}))
            .unwrap();
        assert_eq!(unknown["forgotten"], false);
    }

    #[test]
    fn a_name_that_is_not_an_entry_deletes_nothing() {
        let mut user = user();
        user.save("shell");
        // What the names below would reach.
        let outside = user.data().join("memory").join("outside.md");
        std::fs::write(&outside, "kept").unwrap();
        for name in ["", "../outside", "global/shell", "shell.md", ".."] {
            let error = user
                .call(MemoryForget::NAME, json!({"name": name}))
                .expect_err(name);
            assert_eq!(error.code, codes::INVALID_PARAMS, "{name}");
            assert_eq!(error.message, "not a memory name", "{name}");
        }
        assert!(user.file("shell").is_file() && outside.is_file());
    }

    #[test]
    fn an_entry_is_deleted_when_the_history_cannot_be_written_and_the_answer_warns() {
        let mut user = user();
        user.save("shell");
        // A file where the history folder would be.
        std::fs::write(user.data().join("memory").join("history"), "x").unwrap();
        let done = user
            .call(MemoryForget::NAME, json!({"name": "shell"}))
            .unwrap();
        assert_eq!(done["forgotten"], true);
        assert!(done["warning"].is_string(), "{done}");
        assert!(!user.file("shell").exists());
    }
}
