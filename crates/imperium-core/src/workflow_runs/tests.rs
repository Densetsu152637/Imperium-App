use super::*;

fn record() -> Record {
    Record::new("s1", "std:x", WorkflowLimits::default(), false)
}

#[test]
fn events_are_numbered_and_build_the_tree() {
    let mut run = record();
    let events = [
        WorkflowEvent::RunStarted {
            workflow: "std:x".into(),
        },
        WorkflowEvent::Phase {
            name: "Plan".into(),
        },
        WorkflowEvent::AgentQueued {
            agent_id: "a".into(),
            label: "plan".into(),
            profile: None,
        },
        WorkflowEvent::AgentStarted {
            agent_id: "a".into(),
            model: Some("m".into()),
        },
        WorkflowEvent::AgentFinished {
            agent_id: "a".into(),
            status: WorkflowStatus::Completed,
            tokens: 7,
            cost_usd: None,
        },
        WorkflowEvent::Log { text: "ok".into() },
        WorkflowEvent::RunFinished {
            status: WorkflowStatus::Completed,
        },
    ];
    let seqs: Vec<u64> = events
        .into_iter()
        .map(|e| run.apply(e).expect("reported").seq)
        .collect();
    assert_eq!(seqs, (1..=7).collect::<Vec<_>>());
    assert_eq!(run.run.phases[0].agents[0].tokens, 7);
    assert_eq!(run.run.status, WorkflowStatus::Completed);
    assert!(
        run.apply(WorkflowEvent::Log {
            text: "late".into()
        })
        .is_none()
    );
}

#[test]
fn a_run_the_daemon_does_not_hold_reads_as_stopped() {
    let runs = Runs::default();
    let recorded = Some(WorkflowSummary {
        workflow: "std:x".into(),
        status: WorkflowStatus::Running,
    });
    let run = runs.run("s1", recorded.clone()).expect("recorded");
    assert_eq!(run.status, WorkflowStatus::Stopped);
    assert!(run.phases.is_empty());
    runs.add(record());
    assert_eq!(
        runs.shown("s1", recorded).map(|s| s.status),
        Some(WorkflowStatus::Running)
    );
}
