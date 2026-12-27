//! `imperium schedule`: the same protocol methods the desktop app's Schedules panel uses. A
//! refusal of the daemon is the error, with its reason, and the exit status is not zero.

use anyhow::Context;
use imperium_cli::client::Client;
use imperium_protocol::methods::ScheduleOutcome;
use imperium_protocol::methods::{
    ScheduleCreate, ScheduleCreateParams, ScheduleDelete, ScheduleDeleteParams, ScheduleEnable,
    ScheduleEnableParams, ScheduleList, ScheduleListParams, ScheduleRow, ScheduleRun,
    ScheduleRunParams, ScheduleTaskFields, ScheduleTrigger, ScheduleUpdate, ScheduleUpdateParams,
    ScheduleWorkflow, SchedulesApprove, SchedulesApproveParams, SchedulesHistory,
    SchedulesHistoryParams, SchedulesKillSwitch, SchedulesKillSwitchParams, SchedulesStop,
    SchedulesStopParams,
};

use crate::commands::schedule::ScheduleFields;
use crate::rpc::{block_on, connect};

/// The line `list` prints for one row.
fn list_line(row: ScheduleRow) -> String {
    let state = match (&row.problem, row.running, row.enabled) {
        (Some(problem), ..) => format!("error: {problem}"),
        (None, true, _) => match &row.deferred {
            Some(reason) => format!(
                "deferred: {reason} (imperium schedule run {} runs it now)",
                row.id
            ),
            None => "running".into(),
        },
        (None, false, false) => "disabled".into(),
        (None, false, true) => row
            .next_run
            .map_or_else(|| "no further runs".into(), |next| format!("next {next}")),
    };
    let last = match (&row.last_run, row.last_ok) {
        (Some(at), _) if row.last_outcome == Some(ScheduleOutcome::Held) => {
            format!("last held {at}")
        }
        (Some(at), _) if row.last_outcome == Some(ScheduleOutcome::NotDelivered) => {
            format!(
                "last not delivered {at}: {}",
                row.last_outcome_reason.as_deref().unwrap_or("no reason")
            )
        }
        (Some(at), Some(true)) => format!("last ok {at}"),
        (Some(at), _) => format!("last failed {at}"),
        (None, _) => "never run".into(),
    };
    let place = row
        .environment
        .as_deref()
        .map(|environment| format!("  in environment {environment}"))
        .unwrap_or_default();
    format!(
        "{:<24} {:<26} {:<8} {}  ({last}){place}",
        row.id, row.trigger, row.action, state
    )
}

pub fn list(json: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client.call::<ScheduleList>(ScheduleListParams {}).await?;
        if json {
            println!("{}", serde_json::to_string(&listing)?);
            return Ok(());
        }
        if listing.schedules.is_empty() {
            println!("No schedules. Add [[schedules]] to your config and restart the daemon.");
        }
        for row in listing.schedules {
            println!("{}", list_line(row));
        }
        Ok(())
    })
}

pub fn run(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client
            .call::<ScheduleRun>(ScheduleRunParams { id: id.clone() })
            .await?;
        if result.started {
            println!("started {id}; its session and result appear in the desktop app");
        } else {
            println!("{id} is already running");
        }
        Ok(())
    })
}

/// Shows what a schedule would run and, on a yes, approves exactly that: the hash sent is the
/// one of the fields printed here.
pub fn approve(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let row = find(&mut client, &id).await?;
        let (Some(false), Some(hash)) = (row.approved, row.hash) else {
            println!("{id} is not waiting for approval");
            return Ok(());
        };
        // As JSON, so that no text of a task can write to the terminal.
        println!("{}", serde_json::to_string_pretty(&row.task)?);
        println!("Approve {id} to run this unattended? [y/N]");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("not approved");
            return Ok(());
        }
        client
            .call::<SchedulesApprove>(SchedulesApproveParams {
                id: id.clone(),
                hash: Some(hash),
            })
            .await?;
        println!("approved {id}");
        Ok(())
    })
}

async fn find(client: &mut Client, id: &str) -> anyhow::Result<ScheduleRow> {
    client
        .call::<ScheduleList>(ScheduleListParams {})
        .await?
        .schedules
        .into_iter()
        .find(|row| row.id == id)
        .ok_or_else(|| anyhow::anyhow!("no schedule named {id:?}"))
}

/// The task fields of `--file` and the flags, a flag winning.
fn task_fields(given: ScheduleFields) -> anyhow::Result<ScheduleTaskFields> {
    anyhow::ensure!(
        given.agent.is_none(),
        "a stored task cannot be given to another agent; leave --agent out"
    );
    let mut fields: ScheduleTaskFields = match &given.file {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("could not read {}", path.display()))?;
            toml::from_str(&text).with_context(|| format!("{} is not a task", path.display()))?
        }
        None => ScheduleTaskFields::default(),
    };
    let mut triggers: Vec<ScheduleTrigger> = Vec::new();
    for expression in given.cron {
        triggers.push(ScheduleTrigger::Cron {
            expression,
            tz: given.tz.clone(),
        });
    }
    triggers.extend(
        given
            .every
            .into_iter()
            .map(|interval| ScheduleTrigger::Every { interval }),
    );
    triggers.extend(
        given
            .at
            .into_iter()
            .map(|time| ScheduleTrigger::At { time }),
    );
    if given.on_daemon_start {
        triggers.push(ScheduleTrigger::OnDaemonStart);
    }
    if !triggers.is_empty() {
        fields.triggers = Some(triggers);
    }
    fields.name = given.name.or(fields.name);
    fields.prompt = given.prompt.or(fields.prompt);
    fields.environment = given.env.or(fields.environment);
    if !given.folders.is_empty() {
        let folders = given.folders.iter();
        fields.folders = Some(folders.map(|f| f.display().to_string()).collect());
    }
    fields.profile = given.profile.or(fields.profile);
    fields.model = given.model.or(fields.model);
    fields.mode = given.mode.or(fields.mode);
    if let Some(name) = given.workflow {
        fields.workflow = Some(ScheduleWorkflow {
            name,
            args: None,
            max_agents: None,
            hosted_strong: false,
            package_hash: None,
        });
    }
    Ok(fields)
}

/// The task `schedule add --to-agent` stores: the prompt, delivered to the agent with `id` in
/// `environment`. Flags the agent's own settings decide are sent on, and the daemon refuses them.
fn agent_task(fields: ScheduleFields, environment: String, id: String) -> ScheduleTaskFields {
    let tz = fields.tz;
    let mut triggers: Vec<ScheduleTrigger> = fields
        .cron
        .into_iter()
        .map(|expression| ScheduleTrigger::Cron {
            expression,
            tz: tz.clone(),
        })
        .collect();
    triggers.extend((fields.every.into_iter()).map(|interval| ScheduleTrigger::Every { interval }));
    triggers.extend(
        fields
            .at
            .into_iter()
            .map(|time| ScheduleTrigger::At { time }),
    );
    if fields.on_daemon_start {
        triggers.push(ScheduleTrigger::OnDaemonStart);
    }
    let folders: Vec<String> = fields
        .folders
        .iter()
        .map(|folder| folder.display().to_string())
        .collect();
    ScheduleTaskFields {
        name: fields.name,
        prompt: fields.prompt,
        environment: Some(environment),
        triggers: Some(triggers),
        folders: (!folders.is_empty()).then_some(folders),
        profile: fields.profile,
        model: fields.model,
        mode: fields.mode,
        to_agent: Some(id),
        ..ScheduleTaskFields::default()
    }
}

/// `schedule add --to-agent`: stores recurring work for a persistent agent.
pub fn add_for_agent(fields: ScheduleFields) -> anyhow::Result<()> {
    if fields.workflow.is_some() {
        anyhow::bail!("a task for an agent sends a prompt, not a workflow");
    }
    let (Some(env), Some(agent)) = (fields.env.clone(), fields.agent.clone()) else {
        anyhow::bail!("name the environment with --env and the agent with --to-agent");
    };
    block_on(async {
        let (mut client, _) = connect().await?;
        let environment_id = crate::env::resolve(&mut client, &env).await?.id;
        let agent = crate::env::resolve_agent(&mut client, &environment_id, &agent).await?;
        let task = agent_task(fields, environment_id, agent.id);
        let made = client
            .call::<ScheduleCreate>(ScheduleCreateParams { task })
            .await?;
        println!("added {}", made.task.id);
        Ok(())
    })
}

pub fn add(given: ScheduleFields) -> anyhow::Result<()> {
    if given.agent.is_some() {
        return add_for_agent(given);
    }
    let task = task_fields(given)?;
    block_on(async {
        let (mut client, _) = connect().await?;
        let made = client
            .call::<ScheduleCreate>(ScheduleCreateParams { task })
            .await?
            .task;
        println!("added {}", made.id);
        if made.approved_hash.is_none() {
            println!(
                "it waits for approval: imperium schedule approve {}",
                made.id
            );
        }
        Ok(())
    })
}

pub fn edit(id: String, given: ScheduleFields) -> anyhow::Result<()> {
    let task = task_fields(given)?;
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<ScheduleUpdate>(ScheduleUpdateParams {
                id: id.clone(),
                task,
            })
            .await?;
        println!("changed {id}");
        Ok(())
    })
}

/// A row as text. Every value is written as JSON, so that none can write to the terminal.
fn shown(row: &ScheduleRow) -> anyhow::Result<String> {
    let value = serde_json::to_value(row)?;
    let mut text = String::new();
    for (key, value) in value.as_object().into_iter().flatten() {
        text.push_str(&format!("{key}: {value}\n"));
    }
    Ok(text)
}

pub fn show(id: &str, json: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let row = find(&mut client, id).await?;
        if json {
            println!("{}", serde_json::to_string(&row)?);
        } else {
            print!("{}", shown(&row)?);
        }
        Ok(())
    })
}

pub fn enable(id: String, enabled: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<ScheduleEnable>(ScheduleEnableParams {
                id: id.clone(),
                enabled,
            })
            .await?;
        let done = if enabled { "enabled" } else { "disabled" };
        println!("{done} {id}");
        Ok(())
    })
}

pub fn delete(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        client
            .call::<ScheduleDelete>(ScheduleDeleteParams { id: id.clone() })
            .await?;
        println!("deleted {id}");
        Ok(())
    })
}

pub fn runs(id: String, json: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let history = client
            .call::<SchedulesHistory>(SchedulesHistoryParams {
                id: Some(id),
                limit: None,
            })
            .await?;
        if json {
            println!("{}", serde_json::to_string(&history)?);
            return Ok(());
        }
        if history.runs.is_empty() {
            println!("No runs.");
        }
        for run in history.runs {
            println!(
                "{:<28} {:<16} {} {}",
                run.run_id,
                run.status,
                run.started_at.unwrap_or_default(),
                run.reason
                    .map(|reason| format!("{reason:?}"))
                    .unwrap_or_default(),
            );
        }
        Ok(())
    })
}

/// Stops `id`: every run of the schedule of that name that has not ended, else the run `id`.
pub fn stop(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let history = client
            .call::<SchedulesHistory>(SchedulesHistoryParams {
                id: Some(id.clone()),
                limit: None,
            })
            .await?;
        let mut open: Vec<String> = history
            .runs
            .into_iter()
            .filter(|run| {
                run.ended_at.is_none()
                    && ["deferred", "started", "needs_you"].contains(&run.status.as_str())
            })
            .map(|run| run.run_id)
            .collect();
        if open.is_empty() {
            open.push(id.clone());
        }
        let mut stopped = 0;
        for run_id in open {
            let params = SchedulesStopParams { run_id };
            stopped += u32::from(client.call::<SchedulesStop>(params).await?.stopped);
        }
        anyhow::ensure!(stopped > 0, "{id:?} has no run going");
        println!("stopped {stopped} run(s)");
        Ok(())
    })
}

/// `schedule runs --calls`: the daemon's record of the calls of `id`'s `auto` runs, read from
/// this machine's data folder.
pub fn calls(id: &str, json: bool) -> anyhow::Result<()> {
    let paths = imperium_config::Paths::from_env()?;
    let path = paths.data_dir().join("schedules").join("auto-calls.jsonl");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    for line in text.lines() {
        let Ok(call) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if call["task_id"] != id {
            continue;
        }
        if json {
            println!("{line}");
        } else {
            // Quoted, so that nothing a model wrote moves the cursor or forges a line.
            println!(
                "{} {} {} {:?}",
                call["run_id"].as_str().unwrap_or_default(),
                call["stage"].as_str().unwrap_or_default(),
                call["tool"].as_str().unwrap_or_default(),
                call["arguments"].as_str().unwrap_or_default(),
            );
        }
    }
    Ok(())
}

/// `schedule pause-all` and `schedule resume`.
pub fn kill_switch(engaged: bool) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let answer = client
            .call::<SchedulesKillSwitch>(SchedulesKillSwitchParams {
                engaged: Some(engaged),
            })
            .await?;
        if answer.engaged {
            println!("Schedules paused; {} running stopped.", answer.stopped);
        } else {
            println!("Schedules resumed.");
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_row() -> ScheduleRow {
        serde_json::from_value(serde_json::json!({
            "id": "nightly", "enabled": true, "trigger": "cron 0 8 * * *", "action": "prompt",
            "project": "/repo", "next_run": "2027-01-01T08:00:00+00:00", "last_run": null,
            "last_ok": null, "running": false, "deferred": null, "problem": null,
        }))
        .unwrap()
    }

    /// The line of a configured schedule is what it was before stored tasks.
    #[test]
    fn a_task_for_an_agent_names_it_by_id_and_sets_nothing_of_its_own() {
        let fields = crate::commands::schedule::ScheduleFields {
            name: Some("digest".into()),
            prompt: Some("Summarise".into()),
            every: vec!["6h".into()],
            ..Default::default()
        };
        let task = super::agent_task(fields, "e1".into(), "a1".into());
        assert_eq!(task.to_agent.as_deref(), Some("a1"));
        assert!(task.folders.is_none() && task.profile.is_none() && task.permission.is_none());
        assert_eq!(task.triggers.map(|triggers| triggers.len()), Some(1));
    }

    #[test]
    fn a_configured_schedule_keeps_its_list_line() {
        assert_eq!(
            list_line(config_row()),
            format!(
                "{:<24} {:<26} {:<8} next 2027-01-01T08:00:00+00:00  (never run)",
                "nightly", "cron 0 8 * * *", "prompt"
            )
        );
    }

    #[test]
    fn a_task_file_holds_every_field_and_a_flag_wins() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("task.toml");
        std::fs::write(
            &path,
            r#"
name = "Audit"
enabled = false
prompt = "Look"
environment = "app"
folders = ["/repo"]
jitter = "5m"
profile = "p"
model = "e:m"
mode = "code"
permission = "dont_ask"
allow = ["read_file"]
missed = "run_all"
catchup_max = 2
overlap = "allow"
notify = ["os", "failure_only"]
prefer_quiet = true
max_defer = "2h"
worktree = { enabled = true, name = "audit-{run}" }
budget = { tokens = 10, seconds = 60, cost_usd = 1.5 }
triggers = [{ kind = "every", interval = "1h" }]
"#,
        )
        .unwrap();
        let fields = task_fields(ScheduleFields {
            file: Some(path),
            name: Some("Other".into()),
            ..ScheduleFields::default()
        })
        .unwrap();
        assert_eq!(fields.name.as_deref(), Some("Other"));
        let sent = serde_json::to_value(&fields).unwrap();
        // Every field but the workflow came through.
        assert_eq!(sent.as_object().unwrap().len(), 20, "{sent}");
        assert_eq!(sent["budget"]["cost_usd"], 1.5);
        assert_eq!(sent["triggers"][0]["interval"], "1h");
    }
}
