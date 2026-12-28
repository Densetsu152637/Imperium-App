//! Whether a schedule may start. Every start (trigger, catch-up, `on_daemon_start`, run now)
//! asks here first: a stored task by [`may_start`], a `[[schedules]]` entry by
//! [`ConfigApprovals::may_start`]. An approval is bound to a hash of what the run would do, so a
//! change to any of that ends it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use imperium_config::ScheduleSettings;
use imperium_protocol::methods::{ScheduleOrigin, ScheduleTask, ScheduleTrigger, ScheduleWorkflow};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::lock;

/// Why a schedule is not started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkipReason {
    NotApproved,
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not approved")
    }
}

/// Drops nulls, `false`, and empty texts, lists and tables, so that a field a later version adds
/// with such a default does not end the approvals given before it.
fn canonical(value: Value) -> Value {
    let empty = |value: &Value| match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    };
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, canonical(value)))
                .filter(|(_, value)| !empty(value))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn digest(value: Value) -> String {
    sha256(&canonical(value).to_string())
}

/// A workflow's arguments are the program's own, where an absent one takes the program's default:
/// `false` or an empty text is not the same as nothing there. Arguments that hold such a value
/// are hashed exactly as they are. Others stay as they were, so their approvals hold.
fn keep_args(workflow: Option<&mut Value>) {
    let Some(args) = workflow.and_then(|workflow| workflow.get_mut("args")) else {
        return;
    };
    let none = args.is_null() || args.as_object().is_some_and(serde_json::Map::is_empty);
    let dropped = matches!(&*args, Value::Bool(false))
        || matches!(&*args, Value::String(text) if text.is_empty())
        || matches!(&*args, Value::Array(items) if items.is_empty())
        || canonical(args.clone()) != *args;
    if !none && dropped {
        *args = json!({ "exact": sha256(&args.to_string()) });
    }
}

/// The fields of a stored task that decide what a run does.
pub(super) fn run_fields(task: &ScheduleTask) -> Value {
    let mut fields = json!({
        "prompt": task.prompt,
        "workflow": task.workflow,
        "environment": task.environment,
        "folders": task.folders,
        "profile": task.profile,
        "model": task.model,
        "mode": task.mode,
        "permission": task.permission,
        "allow": task.allow,
        "worktree": task.worktree,
        "budget": task.budget,
        "triggers": task.triggers,
        "to_agent": task.to_agent,
    });
    keep_args(fields.get_mut("workflow"));
    fields
}

pub(super) fn task_hash(task: &ScheduleTask) -> String {
    digest(run_fields(task))
}

/// The one check before a stored task is started.
pub(crate) fn may_start(task: &ScheduleTask) -> Result<(), SkipReason> {
    match &task.approved_hash {
        Some(hash) if *hash == task_hash(task) => Ok(()),
        _ => Err(SkipReason::NotApproved),
    }
}

/// A `[[schedules]]` entry as it is approved: everything but the on/off switch. `None` when it
/// cannot be written out, and then it is never approved.
pub(super) fn entry_fields(settings: &ScheduleSettings) -> Option<Value> {
    let mut value = serde_json::to_value(settings).ok()?;
    value.as_object_mut()?.remove("enabled");
    keep_args(value.pointer_mut("/action/workflow"));
    Some(value)
}

pub(super) fn entry_hash(settings: &ScheduleSettings) -> Option<String> {
    entry_fields(settings).map(digest)
}

/// A `[[schedules]]` entry shown in the shape of a task, for the user to read before approving.
pub(super) fn entry_task(settings: &ScheduleSettings) -> ScheduleTask {
    let action = &settings.action;
    let trigger = &settings.trigger;
    let mut triggers = Vec::new();
    if let Some(expression) = trigger.cron.clone() {
        triggers.push(ScheduleTrigger::Cron {
            expression,
            tz: None,
        });
    }
    if let Some(interval) = trigger.every.clone() {
        triggers.push(ScheduleTrigger::Every { interval });
    }
    if let Some(time) = trigger.at.clone() {
        triggers.push(ScheduleTrigger::At { time });
    }
    let prompt = match (&action.prompt, &action.command, &action.agent) {
        (Some(prompt), ..) => prompt.clone(),
        (_, Some(command), _) => format!("command: {command}"),
        (.., Some(message)) => format!("message to an agent: {message}"),
        _ => String::new(),
    };
    let project = action.project.display().to_string();
    ScheduleTask {
        to_agent: action.to_agent.clone(),
        id: settings.id.clone(),
        name: settings.id.clone(),
        enabled: settings.enabled,
        triggers,
        jitter: None,
        prompt,
        environment: action.environment.clone().unwrap_or_default(),
        folders: Some(project)
            .filter(|path| !path.is_empty())
            .into_iter()
            .collect(),
        profile: None,
        model: action.model.clone(),
        mode: None,
        permission: Default::default(),
        allow: Vec::new(),
        worktree: Default::default(),
        budget: Default::default(),
        missed: Default::default(),
        catchup_max: 0,
        overlap: Default::default(),
        notify: Vec::new(),
        prefer_quiet: settings.prefer_quiet,
        max_defer: settings.max_defer.clone(),
        origin: ScheduleOrigin::User,
        approved_hash: None,
        workflow: action.workflow.as_ref().map(|workflow| ScheduleWorkflow {
            name: workflow.name.clone(),
            args: workflow.args.clone(),
            max_agents: workflow.max_agents,
            hosted_strong: workflow.hosted_strong,
            package_hash: None,
        }),
    }
}

/// The approvals of `[[schedules]]` entries, by id, in `<data>/schedules/approvals.json`.
pub(super) struct ConfigApprovals {
    path: PathBuf,
    records: Mutex<BTreeMap<String, String>>,
}

impl ConfigApprovals {
    /// Reads `path`. A missing file is the first start of a version that asks for approval: the
    /// entries already there are recorded as approved. A file that cannot be read or understood
    /// approves nothing and is left as it is until the user approves something.
    pub(super) fn load<'a>(
        path: PathBuf,
        entries: impl IntoIterator<Item = &'a ScheduleSettings>,
    ) -> Self {
        let mut first_start = false;
        let records = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(%error, "the schedule approvals cannot be read; nothing is approved");
                BTreeMap::new()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                first_start = true;
                entries
                    .into_iter()
                    .filter_map(|entry| Some((entry.id.clone(), entry_hash(entry)?)))
                    .collect()
            }
            Err(error) => {
                tracing::warn!(%error, "the schedule approvals cannot be read; nothing is approved");
                BTreeMap::new()
            }
        };
        if first_start && let Err(error) = write(&path, &records) {
            tracing::warn!(%error, "could not record the schedule approvals");
        }
        ConfigApprovals {
            path,
            records: Mutex::new(records),
        }
    }

    pub(super) fn may_start(&self, settings: &ScheduleSettings) -> Result<(), SkipReason> {
        let recorded = lock(&self.records).get(&settings.id).cloned();
        match (recorded, entry_hash(settings)) {
            (Some(recorded), Some(hash)) if recorded == hash => Ok(()),
            _ => Err(SkipReason::NotApproved),
        }
    }

    /// Records the approval of `id` at `hash`; nothing changes when it cannot be saved.
    pub(super) fn record(&self, id: &str, hash: &str) -> std::io::Result<()> {
        let mut records = lock(&self.records);
        let mut next = records.clone();
        next.insert(id.to_string(), hash.to_string());
        write(&self.path, &next)?;
        *records = next;
        Ok(())
    }
}

fn write(path: &std::path::Path, records: &BTreeMap<String, String>) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let partial = path.with_extension("json.partial");
    let text = serde_json::to_string_pretty(records).map_err(std::io::Error::other)?;
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str) -> ScheduleSettings {
        serde_json::from_value(json!({
            "id": "s",
            "trigger": {"every": "1h"},
            "action": {"prompt": text, "project": "p"},
        }))
        .unwrap()
    }

    #[test]
    fn a_task_starts_only_while_its_run_fields_are_the_approved_ones() {
        let mut task = entry_task(&entry("go"));
        assert_eq!(may_start(&task), Err(SkipReason::NotApproved));
        task.approved_hash = Some(task_hash(&task));
        assert_eq!(may_start(&task), Ok(()));
        task.name = "renamed".into();
        assert_eq!(may_start(&task), Ok(()));
        task.prompt = "other".into();
        assert_eq!(may_start(&task), Err(SkipReason::NotApproved));
    }

    #[test]
    fn entries_of_the_first_start_are_approved_and_later_or_changed_ones_are_not() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("approvals.json");
        let first = entry("go");
        let store = ConfigApprovals::load(path.clone(), [&first]);
        assert!(store.may_start(&first).is_ok());
        assert!(store.may_start(&entry("changed")).is_err());
        let mut added = entry("go");
        added.id = "later".into();
        let again = ConfigApprovals::load(path, [&first, &added]);
        assert!(again.may_start(&first).is_ok());
        assert!(again.may_start(&added).is_err());
        again.record("later", &entry_hash(&added).unwrap()).unwrap();
        assert!(again.may_start(&added).is_ok());
    }

    #[test]
    fn a_workflow_argument_that_is_false_or_empty_is_part_of_the_approval() {
        let entry = |args: Value| -> ScheduleSettings {
            serde_json::from_value(json!({
                "id": "s",
                "trigger": {"every": "1h"},
                "action": {
                    "project": "p",
                    "environment": "e",
                    "workflow": {"name": "std:x", "args": args},
                },
            }))
            .unwrap()
        };
        let none = entry(json!({}));
        for args in [
            json!({"dry_run": false}),
            json!({"dry_run": ""}),
            json!({"dry_run": []}),
            json!({"nested": {"dry_run": false}}),
        ] {
            let other = entry(args.clone());
            assert_ne!(entry_hash(&none), entry_hash(&other), "{args}");
            let mut task = entry_task(&none);
            task.workflow = serde_json::from_value(json!({"name": "std:x", "args": {}})).ok();
            task.approved_hash = Some(task_hash(&task));
            task.workflow = serde_json::from_value(json!({"name": "std:x", "args": args})).ok();
            assert_eq!(may_start(&task), Err(SkipReason::NotApproved));
        }
    }
}
