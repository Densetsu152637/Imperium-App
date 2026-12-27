//! `imperium schedule list`, `run` and `approve`.

use imperium_protocol::methods::ScheduleOutcome;
use imperium_protocol::methods::{
    ScheduleList, ScheduleListParams, ScheduleRun, ScheduleRunParams, SchedulesApprove,
    SchedulesApproveParams, SchedulesKillSwitch, SchedulesKillSwitchParams,
};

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

#[cfg(test)]
mod tests {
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
