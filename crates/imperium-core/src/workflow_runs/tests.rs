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

#[test]
fn an_agent_waiting_for_a_lease_says_who_holds_it_until_it_starts() {
    let runs = Runs::default();
    let mut run = record();
    let queued = WorkflowEvent::AgentQueued {
        agent_id: "a".into(),
        label: "plan".into(),
        profile: None,
    };
    run.apply(queued.clone());
    run.waiting.insert("a".into(), "trainer".into());
    run.apply(queued);
    let agents = &run.run.phases[0].agents;
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].label, "plan (waiting for lease: trainer)");
    let started = WorkflowEvent::AgentStarted {
        agent_id: "a".into(),
        model: None,
    };
    assert!(run.apply(started.clone()).is_none());
    run.waiting.remove("a");
    assert!(run.apply(started).is_some());
    run.run.status = WorkflowStatus::Queued;
    runs.add(run);
    // A queued run takes no place among the running ones.
    assert!(runs.running().is_empty());
}

/// No watch task has run when the session is deleted, as when the delete wins the race.
#[tokio::test]
async fn deleting_a_running_runs_session_starts_the_next_queued_run() {
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let project = tempfile::tempdir().unwrap();
    let folder = project.path().display().to_string();
    let (first, _events) = state.create_session(&folder, None).unwrap();
    let (second, _events) = state.create_session(&folder, None).unwrap();
    let record = |id: &str| Record::new(id, "std:x", WorkflowLimits::default(), false);
    state.workflow_runs.add(record(first.id()));
    state.workflow_runs.add({
        let mut waiting = record(second.id());
        waiting.run.status = WorkflowStatus::Queued;
        waiting
    });
    lock(&state.workflow_runs.queue).push_back(Pending {
        session: Arc::clone(&second),
        guard: Arc::new(imperium_engine::WorkflowGuard::new(
            "std:x".into(),
            false,
            1,
            1,
            1,
            std::time::Duration::from_secs(60),
            Box::new(|_| {}),
        )),
        events: second.subscribe(),
        args: "{}".into(),
        runtime: tokio::runtime::Handle::current(),
        resume: false,
    });

    state.delete_session(first.id(), false).unwrap();

    let next = state
        .workflow_runs
        .get(second.id())
        .expect("the queued run");
    assert_eq!(lock(&next).run.status, WorkflowStatus::Running);
}
