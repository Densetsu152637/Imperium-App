//! `imperium schedule list`, `run` and `approve`.

use imperium_protocol::methods::ScheduleOutcome;
use imperium_protocol::methods::{
    ScheduleCreate, ScheduleCreateParams, ScheduleDelete, ScheduleDeleteParams, ScheduleTaskFields,
    ScheduleTrigger,
};
use imperium_protocol::methods::{
    ScheduleList, ScheduleListParams, ScheduleRun, ScheduleRunParams, SchedulesApprove,
    SchedulesApproveParams, SchedulesKillSwitch, SchedulesKillSwitchParams,
};

use crate::commands::schedule::ScheduleFields;
use crate::rpc::{block_on, connect};

pub fn list() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client.call::<ScheduleList>(ScheduleListParams {}).await?;
        if listing.schedules.is_empty() {
            println!("No schedules. Add [[schedules]] to your config and restart the daemon.");
        }
        for row in listing.schedules {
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
            println!(
                "{:<24} {:<26} {:<8} {}  ({last}){place}",
                row.id, row.trigger, row.action, state
            );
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

/// The hash an unapproved schedule's row carries for what it would run.
fn shown_hash(problem: &str) -> Option<&str> {
    let (_, rest) = problem.split_once("(hash ")?;
    rest.split_once(')').map(|(hash, _)| hash)
}

/// Shows what a schedule would run and, on a yes, approves exactly that.
pub fn approve(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client.call::<ScheduleList>(ScheduleListParams {}).await?;
        let row = listing
            .schedules
            .into_iter()
            .find(|row| row.id == id)
            .ok_or_else(|| anyhow::anyhow!("no schedule named {id:?}"))?;
        let Some(hash) = row.problem.as_deref().and_then(shown_hash) else {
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
                hash: Some(hash.to_string()),
            })
            .await?;
        println!("approved {id}");
        Ok(())
    })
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

#[cfg(test)]
mod tests {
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
    fn the_hash_is_read_from_an_unapproved_row_only() {
        assert_eq!(
            super::shown_hash("not approved (hash ab12); kept"),
            Some("ab12")
        );
        assert_eq!(super::shown_hash("cron is wrong"), None);
    }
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
