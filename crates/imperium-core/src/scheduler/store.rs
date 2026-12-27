//! Stored tasks: the scheduled tasks clients make (`schedules.create`), kept in
//! `<data>/schedules/tasks.json` beside the user's `[[schedules]]`, which stay in the
//! configuration file and are never copied here.
//!
//! A task is checked whole each time it is made, changed or switched on. An approved one is
//! started by its triggers and by run now, unless the daemon cannot hold the run to what the
//! task says ([`refusal`]).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use imperium_automation::{Trigger, parse_duration};
use imperium_protocol::methods::{
    EnvironmentInfo, ScheduleBudget, ScheduleMissed, ScheduleOrigin, ScheduleOverlap,
    SchedulePermission, ScheduleRow, ScheduleTask, ScheduleTaskFields, ScheduleTrigger,
    ScheduleWorktree,
};
use serde::{Deserialize, Serialize};

use super::{gate, lock};
use crate::environments::{Environments, narrowed_folder};

/// The version of `tasks.json` this daemon reads and writes. A field that limits what a run may
/// do needs a new one: an older daemon then sets the file aside instead of dropping the limit.
const VERSION: u32 = 2;
/// The oldest version still read: version 1 tasks have no `workflow`.
const OLDEST_VERSION: u32 = 1;

const MAX_TASKS: usize = 500;
const MAX_NAME_CHARS: usize = 100;
const MAX_PROMPT_CHARS: usize = 100_000;
const MAX_WORD_CHARS: usize = 200;
const MAX_TRIGGERS: usize = 20;
const MAX_ALLOW_RULES: usize = 200;
const MAX_CATCHUP: u32 = 100;
const DEFAULT_CATCHUP: u32 = 3;
/// Where the run number goes in a worktree's name.
const RUN_NUMBER: &str = "{run}";

/// Why a change to a stored task was refused.
#[derive(Debug, thiserror::Error)]
pub(crate) enum TaskError {
    #[error("no schedule named {0:?}")]
    NotFound(String),
    #[error(
        "{id:?} is a [[schedules]] entry of your configuration, which clients cannot change; \
         edit {file} and restart the daemon"
    )]
    Config { id: String, file: String },
    #[error("{0}")]
    Invalid(String),
    /// A caller that is not the user may only propose.
    #[error("only you, from your own app or terminal, can {0}")]
    Proposal(&'static str),
    /// The saved tasks could not be read at start, so nothing is saved over them.
    #[error("{0}")]
    ReadOnly(String),
    #[error("could not save the scheduled tasks: {0}")]
    Save(std::io::Error),
}

fn invalid(message: impl Into<String>) -> TaskError {
    TaskError::Invalid(message.into())
}

#[derive(Debug, Deserialize)]
struct File {
    version: u32,
    tasks: Vec<ScheduleTask>,
}

#[derive(Serialize)]
struct FileRef<'a> {
    version: u32,
    tasks: &'a [ScheduleTask],
}

/// The task store. Every change is written to disk before it is visible.
#[derive(Debug)]
pub(super) struct TaskStore {
    path: PathBuf,
    tasks: Mutex<Vec<ScheduleTask>>,
    /// Why the saved file could not be read, when it could not: every change is then refused.
    read_only: Option<String>,
}

impl TaskStore {
    /// Reads `path`; a missing file is an empty store. One that cannot be read, whatever the
    /// reason, is set aside and the store refuses every change until the daemon restarts.
    pub(super) fn load(path: PathBuf) -> Self {
        let read = match std::fs::read_to_string(&path) {
            Ok(text) => parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error.to_string()),
        };
        let (tasks, read_only) = match read {
            Ok(tasks) => (tasks, None),
            Err(error) => (Vec::new(), Some(set_aside(&path, &error))),
        };
        TaskStore {
            path,
            tasks: Mutex::new(tasks),
            read_only,
        }
    }

    pub(super) fn list(&self) -> Vec<ScheduleTask> {
        lock(&self.tasks).clone()
    }

    pub(super) fn get(&self, id: &str) -> Option<ScheduleTask> {
        lock(&self.tasks).iter().find(|task| task.id == id).cloned()
    }

    pub(super) fn create(
        &self,
        environments: &Environments,
        fields: ScheduleTaskFields,
        origin: ScheduleOrigin,
        cost_cap: Option<f64>,
    ) -> Result<ScheduleTask, TaskError> {
        let id = new_id().map_err(|error| invalid(error.to_string()))?;
        let mut task = checked(merged(blank(id, origin), fields), environments)?;
        capped(&mut task.budget, cost_cap)?;
        task.approved_hash = (origin == ScheduleOrigin::User).then(|| gate::task_hash(&task));
        self.change(|tasks| {
            if tasks.len() >= MAX_TASKS {
                return Err(invalid(format!("at most {MAX_TASKS} tasks are stored")));
            }
            tasks.push(task.clone());
            if origin != ScheduleOrigin::User {
                proposals_fit(tasks)?;
            }
            Ok(task)
        })
    }

    /// Changes the fields given and checks the whole task again. A change by a caller that is
    /// not the user ends the approval, and the task counts as an agent's from then on. The
    /// user's own change approves again only a task that was approved before it. A `proposal`
    /// may not touch a task the user made.
    pub(super) fn update(
        &self,
        environments: &Environments,
        id: &str,
        fields: ScheduleTaskFields,
        by: ScheduleOrigin,
        proposal: bool,
        cost_cap: Option<f64>,
    ) -> Result<ScheduleTask, TaskError> {
        self.change(|tasks| {
            let stored = find(tasks, id)?;
            if proposal && stored.origin == ScheduleOrigin::User {
                return Err(TaskError::Proposal("change a task the user made"));
            }
            let approved = gate::may_start(stored).is_ok();
            let mut task = checked(merged(stored.clone(), fields), environments)?;
            capped(&mut task.budget, cost_cap)?;
            task.approved_hash =
                (by == ScheduleOrigin::User && approved).then(|| gate::task_hash(&task));
            if by != ScheduleOrigin::User {
                task.origin = by;
            }
            *stored = task.clone();
            if by != ScheduleOrigin::User {
                proposals_fit(tasks)?;
            }
            Ok(task)
        })
    }

    /// The user's approval of the task whose run fields `hash` stands for.
    pub(super) fn approve(&self, id: &str, hash: &str) -> Result<ScheduleTask, TaskError> {
        self.change(|tasks| {
            let stored = find(tasks, id)?;
            if gate::task_hash(stored) != hash {
                return Err(changed());
            }
            stored.approved_hash = Some(hash.to_string());
            Ok(stored.clone())
        })
    }

    /// Records the package a workflow task's package is now; a change ends the approval.
    pub(super) fn pin(&self, id: &str, hash: Option<String>) -> Result<(), TaskError> {
        self.change(|tasks| {
            let stored = find(tasks, id)?;
            if let Some(workflow) = stored.workflow.as_mut()
                && workflow.package_hash != hash
            {
                workflow.package_hash = hash;
                stored.approved_hash = None;
            }
            Ok(())
        })
    }

    pub(super) fn unapprove_agent(&self, agent_id: &str) -> Result<(), TaskError> {
        if !self
            .list()
            .iter()
            .any(|task| task.to_agent.as_deref() == Some(agent_id))
        {
            return Ok(());
        }
        self.change(|tasks| {
            tasks
                .iter_mut()
                .filter(|task| task.to_agent.as_deref() == Some(agent_id))
                .for_each(|task| task.approved_hash = None);
            Ok(())
        })
    }

    /// Switches a task on or off. One that is switched on is checked again, since its
    /// environment or folders may have changed; switching off always works.
    pub(super) fn enable(
        &self,
        environments: &Environments,
        id: &str,
        enabled: bool,
    ) -> Result<ScheduleTask, TaskError> {
        self.change(|tasks| {
            let stored = find(tasks, id)?;
            if enabled {
                checked(stored.clone(), environments)?;
            }
            stored.enabled = enabled;
            Ok(stored.clone())
        })
    }

    pub(super) fn delete(&self, id: &str, proposal: bool) -> Result<(), TaskError> {
        self.change(|tasks| {
            let stored = find(tasks, id)?;
            if proposal
                && (stored.origin == ScheduleOrigin::User || gate::may_start(stored).is_ok())
            {
                return Err(TaskError::Proposal(
                    "delete a task the user made or approved",
                ));
            }
            tasks.retain(|task| task.id != id);
            Ok(())
        })
    }

    /// Applies `edit` to a copy, saves it, then makes it visible.
    fn change<T>(
        &self,
        edit: impl FnOnce(&mut Vec<ScheduleTask>) -> Result<T, TaskError>,
    ) -> Result<T, TaskError> {
        if let Some(reason) = &self.read_only {
            return Err(TaskError::ReadOnly(reason.clone()));
        }
        let mut tasks = lock(&self.tasks);
        let mut next = tasks.clone();
        let result = edit(&mut next)?;
        save(&self.path, &next).map_err(TaskError::Save)?;
        *tasks = next;
        Ok(result)
    }
}

/// Why the daemon does not start `task`, when it cannot hold a run to what it says.
pub(super) fn refusal(task: &ScheduleTask) -> Option<&'static str> {
    match &task.workflow {
        Some(_) if task.profile.is_some() => Some("a workflow task takes no profile"),
        Some(_) if !task.prompt.is_empty() => Some("a task runs a prompt or a workflow, not both"),
        _ => None,
    }
}

/// A stored task's row in `schedules.list`, without what its runs add.
pub(super) fn row(task: ScheduleTask) -> ScheduleRow {
    let triggers: Vec<String> = task.triggers.iter().map(shown).collect();
    let problem = match gate::may_start(&task) {
        Ok(()) => refusal(&task).map(str::to_string),
        Err(reason) => Some(format!("{reason} (hash {})", gate::task_hash(&task))),
    };
    ScheduleRow {
        id: task.id.clone(),
        enabled: task.enabled,
        trigger: triggers.join("; "),
        action: "prompt".into(),
        project: task.folders.first().cloned().unwrap_or_default(),
        environment: Some(task.environment.clone()),
        next_run: None,
        last_run: None,
        last_ok: None,
        running: false,
        deferred: None,
        problem,
        hash: Some(gate::task_hash(&task)),
        approved: Some(gate::may_start(&task).is_ok()),
        name: Some(task.name.clone()),
        origin: Some(task.origin),
        task: Some(task),
        last_outcome: Default::default(),
        last_outcome_reason: Default::default(),
    }
}

fn shown(trigger: &ScheduleTrigger) -> String {
    match trigger {
        ScheduleTrigger::Cron {
            expression,
            tz: Some(tz),
        } => format!("cron {expression} ({tz})"),
        ScheduleTrigger::Cron { expression, .. } => format!("cron {expression}"),
        ScheduleTrigger::Every { interval } => format!("every {interval}"),
        ScheduleTrigger::At { time } => format!("at {time}"),
        ScheduleTrigger::OnDaemonStart => "on daemon start".into(),
    }
}

/// Most tasks of agents that may wait for the user's approval at once.
const MAX_PROPOSALS: usize = 20;

fn proposals_fit(tasks: &[ScheduleTask]) -> Result<(), TaskError> {
    let waiting = tasks
        .iter()
        .filter(|task| task.origin == ScheduleOrigin::Agent && gate::may_start(task).is_err())
        .count();
    if waiting > MAX_PROPOSALS {
        return Err(invalid(format!(
            "at most {MAX_PROPOSALS} tasks made by agents may wait for approval"
        )));
    }
    Ok(())
}

pub(super) fn changed() -> TaskError {
    invalid("the schedule is not the one that was shown: read it again and approve it")
}

// ---- the file ----

fn parse(text: &str) -> Result<Vec<ScheduleTask>, String> {
    #[derive(Deserialize)]
    struct Versioned {
        version: u32,
    }
    // The version first: another version's tasks need not have this one's shape.
    let Versioned { version } = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if !(OLDEST_VERSION..=VERSION).contains(&version) {
        return Err(format!(
            "it is version {version}, and this daemon reads version {VERSION}"
        ));
    }
    let file: File = serde_json::from_str(text).map_err(|error| error.to_string())?;
    debug_assert_eq!(file.version, version);
    let mut ids = std::collections::HashSet::new();
    match file.tasks.iter().find(|task| !ids.insert(&task.id)) {
        Some(twice) => Err(format!("the id {:?} is used twice", twice.id)),
        None => Ok(file.tasks),
    }
}

fn save(path: &Path, tasks: &[ScheduleTask]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = FileRef {
        version: VERSION,
        tasks,
    };
    let text = serde_json::to_string_pretty(&file).map_err(std::io::Error::other)?;
    imperium_api::fs::replace_file(path, path.with_extension("json.tmp"), text)
}

/// Moves an unreadable file out of the way and says what happened to it. An earlier one set
/// aside is kept: the next free name is used.
fn set_aside(path: &Path, error: &str) -> String {
    tracing::warn!(path = %path.display(), %error, "could not read the scheduled tasks; setting the file aside");
    let moved = free_name(path).and_then(|aside| {
        std::fs::rename(path, &aside)?;
        Ok(aside)
    });
    match moved {
        Ok(aside) => format!(
            "the scheduled tasks could not be read ({error}); the file was set aside as {}, and \
             changes are refused so it is not replaced. Restore the file as tasks.json and \
             restart the daemon",
            aside
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        ),
        Err(rename) => {
            tracing::warn!(error = %rename, "could not set the scheduled tasks aside; the file is left as it is");
            format!(
                "the scheduled tasks could not be read ({error}) and could not be set aside; the \
                 file is left as it is, and changes are refused so it is not replaced. Fix or \
                 restore it and restart the daemon"
            )
        }
    }
}

/// `tasks.json.unreadable`, or with `.2`, `.3` and so on when that is taken.
fn free_name(path: &Path) -> std::io::Result<PathBuf> {
    let first = path.with_extension("json.unreadable");
    if !first.try_exists()? {
        return Ok(first);
    }
    for number in 2..1000 {
        let next = path.with_extension(format!("json.unreadable.{number}"));
        if !next.try_exists()? {
            return Ok(next);
        }
    }
    Err(std::io::Error::other("too many files were set aside"))
}

fn new_id() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes)?;
    Ok(format!("task-{}", imperium_api::encoding::hex(&bytes)))
}

fn find<'a>(tasks: &'a mut [ScheduleTask], id: &str) -> Result<&'a mut ScheduleTask, TaskError> {
    tasks
        .iter_mut()
        .find(|task| task.id == id)
        .ok_or_else(|| TaskError::NotFound(id.to_string()))
}

// ---- a task's fields ----

/// A new task before its fields are set: every default, and no approval.
fn blank(id: String, origin: ScheduleOrigin) -> ScheduleTask {
    ScheduleTask {
        to_agent: None,
        id,
        name: String::new(),
        enabled: true,
        triggers: Vec::new(),
        jitter: None,
        prompt: String::new(),
        environment: String::new(),
        folders: Vec::new(),
        profile: None,
        model: None,
        mode: None,
        permission: SchedulePermission::default(),
        allow: Vec::new(),
        worktree: ScheduleWorktree::default(),
        budget: ScheduleBudget::default(),
        missed: ScheduleMissed::default(),
        catchup_max: DEFAULT_CATCHUP,
        overlap: ScheduleOverlap::default(),
        notify: Vec::new(),
        prefer_quiet: false,
        max_defer: None,
        origin,
        approved_hash: None,
        workflow: None,
    }
}

/// `task` with the given fields in place of its own.
fn merged(task: ScheduleTask, fields: ScheduleTaskFields) -> ScheduleTask {
    let to_agent = fields
        .to_agent
        .clone()
        .or_else(|| task.to_agent.clone())
        .filter(|id| !id.is_empty());
    // An empty text clears an optional field.
    let text = |given: Option<String>, stored: Option<String>| match given {
        Some(given) => Some(given.trim().to_string()).filter(|given| !given.is_empty()),
        None => stored,
    };
    // A prompt and a workflow replace each other; giving both is refused by `checked`.
    let (prompt, workflow) = match (fields.prompt, fields.workflow) {
        (prompt, Some(workflow)) => (prompt.unwrap_or_default(), Some(workflow)),
        (Some(prompt), None) if !prompt.trim().is_empty() => (prompt, None),
        (prompt, None) => (prompt.unwrap_or(task.prompt), task.workflow),
    };
    ScheduleTask {
        to_agent,
        id: task.id,
        name: fields.name.unwrap_or(task.name),
        enabled: fields.enabled.unwrap_or(task.enabled),
        triggers: fields.triggers.unwrap_or(task.triggers),
        jitter: text(fields.jitter, task.jitter),
        prompt,
        environment: fields.environment.unwrap_or(task.environment),
        folders: fields.folders.unwrap_or(task.folders),
        profile: text(fields.profile, task.profile),
        model: text(fields.model, task.model),
        mode: if fields.clear_mode {
            None
        } else {
            fields.mode.or(task.mode)
        },
        permission: fields.permission.unwrap_or(task.permission),
        allow: fields.allow.unwrap_or(task.allow),
        worktree: fields.worktree.unwrap_or(task.worktree),
        budget: fields.budget.unwrap_or(task.budget),
        missed: fields.missed.unwrap_or(task.missed),
        catchup_max: fields.catchup_max.unwrap_or(task.catchup_max),
        overlap: fields.overlap.unwrap_or(task.overlap),
        notify: fields.notify.unwrap_or(task.notify),
        prefer_quiet: fields.prefer_quiet.unwrap_or(task.prefer_quiet),
        max_defer: text(fields.max_defer, task.max_defer),
        origin: task.origin,
        approved_hash: task.approved_hash,
        workflow,
    }
}

/// The task normalised (names trimmed, the environment as its id, folders resolved), or why it
/// cannot be stored. `permission` needs no check here: `full` is not one of its values.
fn checked(mut task: ScheduleTask, environments: &Environments) -> Result<ScheduleTask, TaskError> {
    task.name = checked_name(&task.name)?;
    match &task.workflow {
        Some(workflow) => {
            if !task.prompt.trim().is_empty() {
                return Err(invalid("a task runs a prompt or a workflow, not both"));
            }
            if task.profile.is_some() {
                return Err(invalid("a workflow task takes no profile"));
            }
            checked_word("workflow", Some(&workflow.name))?;
            if workflow.name.trim().is_empty() {
                return Err(invalid("a scheduled workflow needs a name"));
            }
            if workflow
                .args
                .as_ref()
                .is_some_and(|args| args.to_string().len() > MAX_PROMPT_CHARS)
            {
                return Err(invalid("the workflow's arguments are too long"));
            }
        }
        None => checked_prompt(&task.prompt)?,
    }
    checked_triggers(&task.triggers)?;
    checked_length("jitter", task.jitter.as_deref())?;
    checked_length("max_defer", task.max_defer.as_deref())?;
    checked_word("profile", task.profile.as_deref())?;
    checked_word("model", task.model.as_deref())?;
    checked_allow(&task.allow)?;
    checked_budget(&task.budget)?;
    if !(1..=MAX_CATCHUP).contains(&task.catchup_max) {
        return Err(invalid(format!(
            "catchup_max must be 1 to {MAX_CATCHUP}, not {}",
            task.catchup_max
        )));
    }

    let reference = task.environment.trim();
    if reference.is_empty() {
        return Err(invalid(
            "a scheduled task needs an environment: its folders are what the task may touch",
        ));
    }
    let environment = environments
        .find(reference)
        .map_err(|error| invalid(error.to_string()))?;
    if let Some(agent_id) = &task.to_agent {
        checked_for_agent(&task, agent_id, &environment)?;
    } else {
        task.folders = checked_folders(&task.folders, &environment)?;
        checked_worktree(&task.worktree, &task.folders, &environment)?;
    }
    task.environment = environment.id;
    Ok(task)
}

/// A task for an agent works in the agent's own mode, permissions and model, so it may say
/// nothing about them.
fn checked_for_agent(
    task: &ScheduleTask,
    agent_id: &str,
    environment: &EnvironmentInfo,
) -> Result<(), TaskError> {
    if !environment.agents.iter().any(|agent| agent.id == agent_id) {
        return Err(invalid(format!(
            "no persistent agent with the id {agent_id} in this environment"
        )));
    }
    let plain = blank(String::new(), task.origin);
    let set = [
        ("folders", !task.folders.is_empty()),
        ("profile", task.profile.is_some()),
        ("model", task.model.is_some()),
        ("mode", task.mode.is_some()),
        ("permission", task.permission != plain.permission),
        ("allow", !task.allow.is_empty()),
        ("worktree", task.worktree != plain.worktree),
        ("budget", task.budget != plain.budget),
    ];
    match set.iter().find(|(_, set)| *set) {
        Some((field, _)) => Err(invalid(format!(
            "a task for an agent cannot set {field}: the agent's own settings apply"
        ))),
        None => Ok(()),
    }
}

fn checked_name(name: &str) -> Result<String, TaskError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(invalid(format!(
            "a scheduled task needs a name of 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(invalid(
            "a scheduled task's name cannot contain control characters",
        ));
    }
    Ok(name.to_string())
}

fn checked_prompt(prompt: &str) -> Result<(), TaskError> {
    if prompt.trim().is_empty() {
        return Err(invalid("a scheduled task needs a prompt"));
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(invalid(format!(
            "a scheduled task's prompt is at most {MAX_PROMPT_CHARS} characters"
        )));
    }
    Ok(())
}

fn checked_triggers(triggers: &[ScheduleTrigger]) -> Result<(), TaskError> {
    if triggers.is_empty() || triggers.len() > MAX_TRIGGERS {
        return Err(invalid(format!(
            "a scheduled task needs 1 to {MAX_TRIGGERS} triggers"
        )));
    }
    triggers
        .iter()
        .try_for_each(|trigger| {
            let parsed = match trigger {
                ScheduleTrigger::Cron { expression, tz } => {
                    if let Some(tz) = tz {
                        checked_zone(tz)?;
                        imperium_automation::zone(tz)?;
                    }
                    Trigger::parse(Some(expression), None, None)
                }
                ScheduleTrigger::Every { interval } => Trigger::parse(None, Some(interval), None),
                ScheduleTrigger::At { time } => Trigger::parse(None, None, Some(time)),
                ScheduleTrigger::OnDaemonStart => return Ok(()),
            };
            parsed.map(|_| ())
        })
        .map_err(|error| invalid(format!("triggers: {error}")))
}

/// Whether `tz` is written as a time zone name (`Europe/Paris`, `Etc/GMT+5`).
fn checked_zone(tz: &str) -> Result<(), String> {
    let written = tz.starts_with(|c: char| c.is_ascii_alphabetic())
        && tz.len() <= 64
        && tz
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'));
    if written {
        Ok(())
    } else {
        Err(format!(
            "{tz:?} is not a time zone name such as Europe/Paris"
        ))
    }
}

fn checked_length(field: &str, length: Option<&str>) -> Result<(), TaskError> {
    match length.map(parse_duration) {
        Some(Err(error)) => Err(invalid(format!("{field}: {error}"))),
        _ => Ok(()),
    }
}

fn checked_word(field: &str, word: Option<&str>) -> Result<(), TaskError> {
    match word {
        Some(word)
            if word.chars().count() > MAX_WORD_CHARS || word.chars().any(char::is_control) =>
        {
            Err(invalid(format!("{field}: {word:?} is not a valid name")))
        }
        _ => Ok(()),
    }
}

fn checked_allow(allow: &[String]) -> Result<(), TaskError> {
    if allow.len() > MAX_ALLOW_RULES {
        return Err(invalid(format!("allow: at most {MAX_ALLOW_RULES} rules")));
    }
    let (_, unusable) = imperium_policy::permissions::parse_lists(allow, &[], &[]);
    if unusable.is_empty() {
        Ok(())
    } else {
        Err(invalid(format!("allow: {}", unusable.join("; "))))
    }
}

fn checked_budget(budget: &ScheduleBudget) -> Result<(), TaskError> {
    if budget.seconds == 0 || budget.tokens == Some(0) {
        return Err(invalid("budget: tokens and seconds must be more than 0"));
    }
    if budget
        .cost_usd
        .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
    {
        return Err(invalid("budget: cost_usd must be 0 or more"));
    }
    Ok(())
}

/// A proposal's cost budget: filled in with `cap` when it names none, refused above it.
fn capped(budget: &mut ScheduleBudget, cap: Option<f64>) -> Result<(), TaskError> {
    let Some(cap) = cap else { return Ok(()) };
    let cost = *budget.cost_usd.get_or_insert(cap);
    if cost > cap {
        return Err(invalid(format!(
            "budget: a task that an agent makes or changes may cost at most {cap} US$ a run \
             (scheduler.agent_max_budget_usd)"
        )));
    }
    Ok(())
}

/// The folders a run may touch, resolved: each inside one of the environment's, or only the
/// environment's first folder when none is named.
fn checked_folders(
    given: &[String],
    environment: &EnvironmentInfo,
) -> Result<Vec<String>, TaskError> {
    let first = environment.folders.get(..1).unwrap_or_default();
    let mut folders: Vec<String> = Vec::new();
    for folder in if given.is_empty() { first } else { given } {
        let folder = narrowed_folder(&environment.runtime, &environment.folders, folder)
            .map_err(|error| invalid(format!("folders: {error}")))?;
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    Ok(folders)
}

fn checked_worktree(
    worktree: &ScheduleWorktree,
    folders: &[String],
    environment: &EnvironmentInfo,
) -> Result<(), TaskError> {
    if let Some(name) = &worktree.name {
        checked_worktree_name(name)?;
    }
    if !worktree.enabled {
        return Ok(());
    }
    if environment.runtime.is_remote() {
        return Err(invalid(format!(
            "worktree: {}'s folders are not on this machine, so no worktree can be made for a run",
            environment.name
        )));
    }
    let folder = folders.first().ok_or_else(|| {
        invalid(format!(
            "worktree: {} has no folder to make a worktree of",
            environment.name
        ))
    })?;
    if crate::worktrees::in_repository(Path::new(folder)) {
        Ok(())
    } else {
        Err(invalid(format!(
            "worktree: {folder} is not in a git repository"
        )))
    }
}

/// A worktree's name must differ from run to run and be a plain branch name, so that it can
/// neither leave the worktree folder nor be read as an option.
fn checked_worktree_name(name: &str) -> Result<(), TaskError> {
    let filled = name.replace(RUN_NUMBER, "1");
    let plain = filled.len() <= MAX_NAME_CHARS
        && filled
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
        && !filled.contains("..")
        && filled.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with(['.', '-'])
                && !part.ends_with('.')
                && !part.to_ascii_lowercase().ends_with(".lock")
        });
    if plain && name.contains(RUN_NUMBER) {
        Ok(())
    } else {
        Err(invalid(format!(
            "worktree: {name:?} is not a name such as nightly-{RUN_NUMBER} (letters, digits, \
             `-`, `_`, `.` and `/`, with {RUN_NUMBER} where the run number goes)"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task(id: &str) -> ScheduleTask {
        ScheduleTask {
            to_agent: None,
            name: "Nightly".into(),
            prompt: "Look at the build.".into(),
            environment: "home".into(),
            triggers: vec![ScheduleTrigger::OnDaemonStart],
            ..blank(id.into(), ScheduleOrigin::User)
        }
    }

    #[test]
    fn a_file_is_set_aside_beside_an_earlier_one_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        for (name, text) in [
            ("tasks.json.unreadable", "not json"),
            ("tasks.json.unreadable.2", "not json either"),
        ] {
            std::fs::write(&path, text).unwrap();
            let store = TaskStore::load(path.clone());
            assert!(store.list().is_empty());
            let refused = store.delete("x", false).unwrap_err();
            assert!(
                matches!(&refused, TaskError::ReadOnly(why) if why.contains(name)),
                "{refused}"
            );
            assert!(!path.exists(), "no new store is written");
            assert_eq!(read(name), text);
        }
        assert_eq!(read("tasks.json.unreadable"), "not json");
    }

    #[test]
    fn a_file_this_daemon_would_misread_counts_as_unreadable() {
        let good = serde_json::to_value(task("a")).unwrap();
        let mut full = good.clone();
        full["permission"] = json!("full");
        let mut unsaid = good.clone();
        unsaid.as_object_mut().unwrap().remove("permission");
        for (file, reason) in [
            (json!({"version": 3, "tasks": []}), "version 3"),
            (json!({"tasks": []}), "version"),
            (json!({"version": 1, "tasks": [good, good]}), "used twice"),
            (json!({"version": 1, "tasks": [full]}), "full"),
            (json!({"version": 1, "tasks": [unsaid]}), "permission"),
        ] {
            let error = parse(&file.to_string()).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
        assert_eq!(
            parse(&json!({"version": 1, "tasks": [good]}).to_string()),
            Ok(vec![task("a")])
        );
    }

    #[test]
    fn a_failed_save_changes_nothing_and_an_approval_is_kept_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules/tasks.json");
        let approved = ScheduleTask {
            approved_hash: Some("hash".into()),
            ..task("a")
        };
        save(&path, std::slice::from_ref(&approved)).unwrap();
        let store = TaskStore::load(path.clone());
        assert_eq!(store.list(), std::slice::from_ref(&approved));
        // A folder where the temporary file goes makes the save fail.
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        assert!(matches!(store.delete("a", false), Err(TaskError::Save(_))));
        assert_eq!(store.list(), std::slice::from_ref(&approved));
        assert_eq!(TaskStore::load(path).list(), [approved]);
    }

    #[test]
    fn a_worktree_name_is_a_plain_branch_name_that_differs_per_run() {
        for good in ["nightly-{run}", "tasks/{run}", "{run}"] {
            assert!(checked_worktree_name(good).is_ok(), "{good}");
        }
        for bad in [
            "nightly",
            "../{run}",
            "/tmp/{run}",
            "-{run}",
            "a b{run}",
            "x/{run}/",
            "{run}.lock",
            ".git/{run}",
            "a\\{run}",
            "",
        ] {
            assert!(checked_worktree_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn triggers_are_checked_as_the_configuration_checks_them() {
        let cron = |expression: &str, tz: Option<&str>| ScheduleTrigger::Cron {
            expression: expression.into(),
            tz: tz.map(str::to_string),
        };
        let every = |interval: &str| ScheduleTrigger::Every {
            interval: interval.into(),
        };
        let at = |time: &str| ScheduleTrigger::At { time: time.into() };
        let good = [
            cron("0 8 * * MON-FRI", Some("Europe/Paris")),
            cron("0 8 * * *", None),
            every("30m"),
            at("2099-01-01 08:00"),
            ScheduleTrigger::OnDaemonStart,
        ];
        assert!(checked_triggers(&good).is_ok());
        for bad in [
            cron("soon", None),
            cron("0 8 * * *", Some("../etc")),
            cron("0 8 * * *", Some("")),
            every("0s"),
            at("tomorrow"),
        ] {
            assert!(
                checked_triggers(std::slice::from_ref(&bad)).is_err(),
                "{bad:?}"
            );
        }
        assert!(checked_triggers(&[]).is_err());
    }

    #[test]
    fn version_1_loads_and_a_workflow_replaces_the_prompt_only() {
        assert!(parse(r#"{"version": 1, "tasks": []}"#).unwrap().is_empty());
        let mut task = blank("a".into(), ScheduleOrigin::User);
        task.prompt = "Look.".into();
        let workflow = imperium_protocol::methods::ScheduleWorkflow {
            name: "std:x".into(),
            args: None,
            max_agents: None,
            hosted_strong: false,
            package_hash: Some("aa".into()),
        };
        let changed = merged(
            task.clone(),
            ScheduleTaskFields {
                workflow: Some(workflow.clone()),
                ..ScheduleTaskFields::default()
            },
        );
        assert_eq!((changed.prompt.as_str(), refusal(&changed)), ("", None));
        // The package approved is part of what was approved.
        let mut other = changed.clone();
        other.workflow = Some(imperium_protocol::methods::ScheduleWorkflow {
            package_hash: Some("bb".into()),
            ..workflow.clone()
        });
        assert_ne!(gate::task_hash(&changed), gate::task_hash(&other));
        let both = ScheduleTask {
            workflow: Some(workflow),
            ..task
        };
        assert!(refusal(&both).is_some());
    }
}

#[cfg(test)]
mod agent_task_tests {
    use super::*;

    #[test]
    fn an_emptied_folder_list_and_a_cleared_mode_replace_the_stored_ones() {
        let mut task = blank("t".into(), ScheduleOrigin::User);
        task.folders = vec!["repo-a".into(), "repo-b".into()];
        task.mode = Some(imperium_protocol::methods::SessionMode::Code);
        let changed = merged(
            task.clone(),
            ScheduleTaskFields {
                folders: Some(Vec::new()),
                clear_mode: true,
                ..ScheduleTaskFields::default()
            },
        );
        // `checked` then resolves the empty list to the environment's first folder.
        assert!(changed.folders.is_empty());
        assert_eq!(changed.mode, None);
        let kept = merged(task.clone(), ScheduleTaskFields::default());
        assert_eq!((kept.folders, kept.mode), (task.folders, task.mode));
    }

    #[test]
    fn a_change_of_agent_ends_the_approval_and_an_old_task_keeps_its_hash() {
        let mut task = blank("t".into(), ScheduleOrigin::User);
        let before = gate::task_hash(&task);
        let written = serde_json::to_value(&task).unwrap();
        assert!(written.get("to_agent").is_none());
        task.to_agent = Some("a1".into());
        assert_ne!(gate::task_hash(&task), before);
        let fields = ScheduleTaskFields {
            to_agent: Some(String::new()),
            ..ScheduleTaskFields::default()
        };
        assert_eq!(merged(task, fields).to_agent, None);
    }
}
