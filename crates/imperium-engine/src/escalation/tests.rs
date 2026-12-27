use super::*;
use imperium_protocol::escalation::{EscalationCap, EscalationCapScope, EscalationTakeover};

/// A ledger with the agent store it reads, and every event the session has recorded so far.
struct Bench {
    ledger: Escalation,
    agents: Arc<AgentStore>,
    events: Vec<AgentEvent>,
}

impl std::ops::Deref for Bench {
    type Target = Escalation;

    fn deref(&self) -> &Escalation {
        &self.ledger
    }
}

/// Each lineage with its turn and counted kinds, and the lineages taken over.
type Held = (Vec<(String, u32, Vec<RejectionKind>)>, Vec<String>);

impl Bench {
    /// A session in its first root turn, which delegated t1 ("work one") and t2 ("work two").
    fn new(config: Option<EscalationConfig>) -> Bench {
        let agents = Arc::new(AgentStore::open(None, &[], false));
        let mut bench = Bench {
            ledger: Escalation::new(config, Arc::clone(&agents), &[]),
            agents,
            events: Vec::new(),
        };
        bench.turn();
        bench.spawn(ROOT_AGENT, "t1", "work one");
        bench.spawn(ROOT_AGENT, "t2", "work two");
        bench
    }

    /// The same session after a restart, or a branch of it: only its journal's text is left.
    fn replayed(&self, config: Option<EscalationConfig>) -> Bench {
        let events: Vec<AgentEvent> = self
            .events
            .iter()
            .map(|event| {
                let line = serde_json::to_string(event).unwrap();
                serde_json::from_str(&line).unwrap()
            })
            .collect();
        let agents = Arc::new(AgentStore::open(None, &events, true));
        Bench {
            ledger: Escalation::new(config, Arc::clone(&agents), &events),
            agents,
            events,
        }
    }

    fn emit(&mut self, agent: &str, event: SessionEvent) {
        let event = AgentEvent {
            agent_id: agent.into(),
            event,
        };
        self.agents.observe(&event);
        self.events.push(event);
    }

    fn turn(&mut self) {
        self.emit(
            ROOT_AGENT,
            SessionEvent::TurnStarted {
                text: "go".into(),
                attachments: Vec::new(),
            },
        );
    }

    fn spawn(&mut self, parent: &str, task: &str, brief: &str) {
        self.emit(
            parent,
            SessionEvent::TaskSpawned {
                task_id: task.into(),
                brief: brief.into(),
                model: "x:m".into(),
                title: String::new(),
                at_ms: None,
                profile: None,
                effort: None,
                parent_id: None,
            },
        );
    }

    /// Rejects `task` as the agent loop does, and takes it over at the threshold.
    fn reject(&mut self, task: &str, kind: RejectionKind) -> Option<u32> {
        let counted = self.record(task, kind)?;
        self.emit(
            task,
            SessionEvent::AgentRejected {
                task_id: task.into(),
                kind,
                count: counted.count,
                threshold: counted.threshold,
                lineage: counted.lineage.clone(),
                turn: counted.turn,
            },
        );
        if let Some(rejections) = counted.fire
            && let Offered::Takeover(profile) = self.offer(&state(task, &rejections))
        {
            self.emit(
                task,
                SessionEvent::EscalationTakeover(EscalationTakeover {
                    task_id: task.into(),
                    lineage: counted.lineage,
                    turn: counted.turn,
                    rejections,
                    profile,
                }),
            );
        }
        Some(counted.count)
    }

    /// Every lineage's turn and counted kinds, and the lineages taken over, in order.
    fn holds(&self) -> Held {
        let state = self.lock();
        let mut counts: Vec<_> = state
            .counts
            .iter()
            .map(|(lineage, entry)| (lineage.clone(), entry.turn, entry.kinds.clone()))
            .collect();
        counts.sort();
        let mut taken: Vec<String> = state.taken.iter().cloned().collect();
        taken.sort();
        (counts, taken)
    }
}

fn binding(kinds: &[RejectionKind], threshold: u32) -> EscalationConfig {
    EscalationConfig {
        binding: Binding {
            profile: "consul".into(),
            kinds: kinds.to_vec(),
            threshold,
        },
        profiles: imperium_extensions::builtin_profiles(&["consul", "emperor"]),
        hook: None,
    }
}

fn state(task: &str, rejections: &[RejectionKind]) -> TaskState {
    TaskState {
        task_id: task.into(),
        rejections: rejections.to_vec(),
        tools: vec!["read_file".into(), "grep".into()],
        mode: PermissionMode::Default,
        local: false,
    }
}

fn consul() -> EscalationProfile {
    profile_identity(&imperium_extensions::builtin_profiles(&["consul"])[0])
}

#[test]
fn nothing_is_bound_by_default_and_the_ledger_is_inert() {
    assert!(Binding::from_settings(&EscalationSettings::default()).is_none());
    let ledger = Bench::new(None);
    assert!(!ledger.bound());
    for kind in [
        RejectionKind::ApprovalDeclined,
        RejectionKind::ToolFailed,
        RejectionKind::CriticRejected,
    ] {
        assert_eq!(ledger.record("t1", kind), None);
    }
    ledger.register_critic("c1", "t1");
    assert_eq!(ledger.critic_target("c1"), None);
    assert_eq!(ledger.offer(&state("t1", &[])), Offered::Continue);
    assert!(!ledger.due("t1"));
}

#[test]
fn a_binding_defaults_to_critic_rejections_and_two() {
    let settings = EscalationSettings {
        profile: "consul".into(),
        ..EscalationSettings::default()
    };
    let binding = Binding::from_settings(&settings).unwrap();
    assert_eq!(binding.kinds, [RejectionKind::CriticRejected]);
    assert_eq!(binding.threshold, 2);
}

#[test]
fn two_counted_rejections_of_one_task_fire_once_and_one_each_of_two_tasks_fire_nothing() {
    let ledger = Bench::new(Some(binding(&[RejectionKind::CriticRejected], 2)));
    let first = ledger.record("t1", RejectionKind::CriticRejected).unwrap();
    assert_eq!((first.count, first.fire), (1, None));
    // Another task's rejection does not add to t1's count.
    let other = ledger.record("t2", RejectionKind::CriticRejected).unwrap();
    assert_eq!((other.count, other.fire), (1, None));
    let second = ledger.record("t1", RejectionKind::CriticRejected).unwrap();
    assert_eq!(second.count, 2);
    assert_eq!(
        second.fire,
        Some(vec![
            RejectionKind::CriticRejected,
            RejectionKind::CriticRejected
        ])
    );
    // A third rejection counts but does not fire again.
    let third = ledger.record("t1", RejectionKind::CriticRejected).unwrap();
    assert_eq!((third.count, third.fire), (3, None));
}

#[test]
fn only_the_listed_kinds_count() {
    let ledger = Bench::new(Some(binding(&[RejectionKind::CriticRejected], 2)));
    assert_eq!(ledger.record("t1", RejectionKind::ToolFailed), None);
    assert_eq!(ledger.record("t1", RejectionKind::ApprovalDeclined), None);
    assert!(ledger.record("t1", RejectionKind::CriticRejected).is_some());
    let all = Bench::new(Some(binding(
        &[
            RejectionKind::ApprovalDeclined,
            RejectionKind::ToolFailed,
            RejectionKind::CriticRejected,
        ],
        2,
    )));
    all.record("t1", RejectionKind::ApprovalDeclined).unwrap();
    let mixed = all.record("t1", RejectionKind::ToolFailed).unwrap();
    assert_eq!(mixed.fire.map(|kinds| kinds.len()), Some(2));
}

#[test]
fn a_count_belongs_to_its_turn() {
    let mut ledger = Bench::new(Some(binding(&[RejectionKind::ToolFailed], 2)));
    ledger.record("t1", RejectionKind::ToolFailed).unwrap();
    ledger.turn();
    let again = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
    assert_eq!((again.count, again.fire), (1, None));
}

#[test]
fn a_takeover_happens_once_and_the_takeovers_own_rejections_never_escalate() {
    let mut ledger = Bench::new(Some(binding(&[RejectionKind::ToolFailed], 2)));
    ledger.record("t1", RejectionKind::ToolFailed).unwrap();
    let fired = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
    let rejections = fired.fire.unwrap();
    assert_eq!(
        ledger.offer(&state("t1", &rejections)),
        Offered::Takeover(consul())
    );
    assert!(ledger.due("t1"));
    assert!(ledger.taken_over("t1"));
    // Offered again (a second hook call): nothing.
    assert_eq!(ledger.offer(&state("t1", &rejections)), Offered::Continue);
    // Its later rejections, in this turn or the next, count for nothing.
    assert_eq!(ledger.record("t1", RejectionKind::ToolFailed), None);
    ledger.turn();
    assert_eq!(ledger.record("t1", RejectionKind::ToolFailed), None);
    let (takeover, profile) = ledger.take_pending("t1").unwrap();
    assert_eq!(takeover.profile, "consul");
    assert_eq!(profile.name, "consul");
    assert!(!ledger.due("t1"));
    assert!(ledger.take_pending("t1").is_none());
    // Another task is unaffected.
    assert!(ledger.record("t2", RejectionKind::ToolFailed).is_some());
}

#[derive(Debug)]
struct Names(&'static str);
impl EscalationHook for Names {
    fn on_threshold(&self, task: &TaskState) -> Option<Takeover> {
        Some(Takeover {
            profile: self.0.into(),
            brief: takeover_brief(task, self.0),
        })
    }
}

#[test]
fn a_hook_can_only_name_a_profile_of_the_users_own_or_the_built_in_ones() {
    let mut config = binding(&[RejectionKind::ToolFailed], 1);
    config.hook = Some(Arc::new(Names("from-a-plugin")));
    let ledger = Bench::new(Some(config));
    let fired = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
    let outcome = ledger.offer(&state("t1", &fired.fire.unwrap()));
    assert!(matches!(outcome, Offered::Refused(_)), "{outcome:?}");
    assert!(!ledger.due("t1"));
    assert!(!ledger.taken_over("t1"));
}

#[test]
fn a_hook_that_declines_leaves_the_task_alone() {
    #[derive(Debug)]
    struct Never;
    impl EscalationHook for Never {
        fn on_threshold(&self, _: &TaskState) -> Option<Takeover> {
            None
        }
    }
    let mut config = binding(&[RejectionKind::ToolFailed], 1);
    config.hook = Some(Arc::new(Never));
    let ledger = Bench::new(Some(config));
    let fired = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
    assert_eq!(
        ledger.offer(&state("t1", &fired.fire.unwrap())),
        Offered::Continue
    );
    assert!(!ledger.due("t1"));
}

#[test]
fn only_the_engines_own_critics_are_known() {
    let ledger = Bench::new(Some(binding(&[RejectionKind::CriticRejected], 2)));
    ledger.register_critic("t5", "t1");
    assert_eq!(ledger.critic_target("t5").as_deref(), Some("t1"));
    assert_eq!(ledger.critic_target("t6"), None);
}

#[test]
fn a_takeover_never_widens_the_tools() {
    let current: Vec<String> = ["read_file", "grep"].map(String::from).to_vec();
    // The profile lists a tool the task lacks: it is not added.
    let listed: Vec<String> = ["read_file", "run_command"].map(String::from).to_vec();
    assert_eq!(
        narrowed_tools(&current, Some(&listed)),
        Some(vec!["read_file".to_string()])
    );
    // Claude Code's names map to ours, still only among the task's own.
    let claude: Vec<String> = ["Read", "Bash"].map(String::from).to_vec();
    assert_eq!(
        narrowed_tools(&current, Some(&claude)),
        Some(vec!["read_file".to_string()])
    );
    // A profile that lists none keeps the task's tools.
    assert_eq!(narrowed_tools(&current, None), None);
    // An empty list narrows to nothing.
    assert_eq!(narrowed_tools(&current, Some(&[])), Some(Vec::new()));
}

#[test]
fn the_brief_holds_structured_fields_only() {
    let task = state(
        "t1",
        &[RejectionKind::CriticRejected, RejectionKind::ToolFailed],
    );
    let brief = takeover_brief(&task, "consul");
    assert!(brief.contains("task: t1"));
    assert!(brief.contains("counted_rejections: 2"));
    assert!(brief.contains("critic_rejected 1"));
    assert!(brief.contains("tool_failed 1"));
    assert!(brief.contains("stays denied"));
}

const BOTH: [RejectionKind; 2] = [RejectionKind::ToolFailed, RejectionKind::CriticRejected];

#[test]
fn a_respawn_with_the_same_brief_shares_the_count_and_a_different_brief_does_not() {
    let mut bench = Bench::new(Some(binding(&BOTH, 3)));
    assert_eq!(bench.reject("t1", RejectionKind::ToolFailed), Some(1));
    bench.spawn(ROOT_AGENT, "t3", "  work\n one ");
    bench.spawn(ROOT_AGENT, "t4", "work one, please");
    assert_eq!(bench.lineage("t3"), bench.lineage("t1"));
    assert_eq!(bench.reject("t3", RejectionKind::CriticRejected), Some(2));
    assert_eq!(bench.reject("t4", RejectionKind::ToolFailed), Some(1));
    // The same words from another delegator are another task.
    bench.spawn("t2", "t5", "work one");
    assert_eq!(bench.reject("t5", RejectionKind::ToolFailed), Some(1));
    // And its own respawned delegator delegates the same one again.
    bench.spawn(ROOT_AGENT, "t6", "work two");
    bench.spawn("t6", "t7", "work one");
    assert_eq!(bench.reject("t7", RejectionKind::ToolFailed), Some(2));
}

#[test]
fn a_respawn_does_not_get_a_second_takeover() {
    let mut bench = Bench::new(Some(binding(&BOTH, 2)));
    bench.reject("t1", RejectionKind::ToolFailed);
    bench.reject("t1", RejectionKind::ToolFailed);
    assert!(bench.taken_over("t1"));
    bench.spawn(ROOT_AGENT, "t3", "work one");
    bench.turn();
    assert!(bench.taken_over("t3"));
    assert_eq!(bench.reject("t3", RejectionKind::ToolFailed), None);
    // Only the task that reached the threshold has a takeover waiting.
    assert!(bench.due("t1"));
    assert!(!bench.due("t3"));
}

/// At every point of a session its journal alone rebuilds what the ledger holds.
#[test]
fn the_journal_replays_the_ledger_exactly() {
    let config = || Some(binding(&BOTH, 2));
    let mut bench = Bench::new(config());
    let steps = [
        Some(("t1", RejectionKind::ToolFailed)),
        Some(("t2", RejectionKind::CriticRejected)),
        None,
        Some(("t1", RejectionKind::CriticRejected)),
        Some(("t1", RejectionKind::ToolFailed)),
        Some(("t2", RejectionKind::ToolFailed)),
        None,
        Some(("t2", RejectionKind::ToolFailed)),
    ];
    for step in steps {
        match step {
            Some((task, kind)) => {
                bench.reject(task, kind);
            }
            None => bench.turn(),
        }
        assert_eq!(bench.replayed(config()).holds(), bench.holds());
    }
    let (counts, taken) = bench.holds();
    assert_eq!(taken, [bench.lineage("t1")]);
    assert!(counts.contains(&(bench.lineage("t2"), 3, vec![RejectionKind::ToolFailed])));
}

/// A task cut off after one rejection and continued in the same turn reaches the threshold with
/// one more; in the next turn it starts again. A spent takeover stays spent, in each.
#[test]
fn a_resumed_or_branched_session_keeps_the_count_and_the_spent_flag() {
    let config = || Some(binding(&BOTH, 2));
    let mut bench = Bench::new(config());
    bench.reject("t1", RejectionKind::ToolFailed);

    let mut same_turn = bench.replayed(config());
    assert_eq!(same_turn.reject("t1", RejectionKind::ToolFailed), Some(2));
    assert!(same_turn.taken_over("t1"));

    let mut next_turn = bench.replayed(config());
    next_turn.turn();
    assert_eq!(next_turn.reject("t1", RejectionKind::ToolFailed), Some(1));
    assert!(!next_turn.taken_over("t1"));

    let mut spent = same_turn.replayed(config());
    spent.turn();
    spent.spawn(ROOT_AGENT, "t3", "work one");
    for task in ["t1", "t3"] {
        assert_eq!(spent.reject(task, RejectionKind::ToolFailed), None);
        assert!(spent.taken_over(task));
    }
    // The takeover itself is not started again.
    assert!(!spent.due("t1"));
}

#[test]
fn a_replayed_session_still_knows_its_critics() {
    let mut bench = Bench::new(Some(binding(&BOTH, 2)));
    assert!(bench.register_critic("t2", "t1"));
    bench.emit(
        ROOT_AGENT,
        SessionEvent::CriticStarted {
            task_id: "t2".into(),
            critiques: "t1".into(),
        },
    );
    let again = bench.replayed(Some(binding(&BOTH, 2)));
    assert_eq!(again.critic_target("t2").as_deref(), Some("t1"));
}

/// A journal of protocol 0.108 names neither lineage nor turn: both follow from its other events.
#[test]
fn an_older_journal_is_counted_by_its_turns_and_briefs() {
    let mut bench = Bench::new(Some(binding(&BOTH, 3)));
    let old = SessionEvent::AgentRejected {
        task_id: "t1".into(),
        kind: RejectionKind::ToolFailed,
        count: 1,
        threshold: 3,
        lineage: String::new(),
        turn: 0,
    };
    bench.emit("t1", old.clone());
    bench.turn();
    bench.emit("t1", old);
    let mut again = bench.replayed(Some(binding(&BOTH, 3)));
    assert_eq!(again.reject("t1", RejectionKind::ToolFailed), Some(2));
}

#[test]
fn a_kind_the_user_no_longer_lists_is_not_replayed() {
    let mut bench = Bench::new(Some(binding(&BOTH, 3)));
    bench.reject("t1", RejectionKind::CriticRejected);
    let mut again = bench.replayed(Some(binding(&[RejectionKind::ToolFailed], 3)));
    assert_eq!(again.reject("t1", RejectionKind::ToolFailed), Some(1));
}

#[test]
fn a_task_that_names_itself_as_its_parent_still_has_a_lineage() {
    let mut bench = Bench::new(Some(binding(&BOTH, 2)));
    bench.spawn("t9", "t9", "loop");
    assert_eq!(bench.lineage("t9").len(), 32);
}

#[test]
fn a_critics_outcome_is_its_structured_verdicts_only() {
    let result = |passes: &[Option<bool>]| SubagentResult {
        schema: "doctrine-result/1".into(),
        task_id: "t2".into(),
        status: imperium_protocol::subagent_result::ResultStatus::ReadyForReview,
        verdicts: passes
            .iter()
            .map(|pass| imperium_protocol::subagent_result::ResultVerdict {
                goal: "g".into(),
                pass: *pass,
                evidence: String::new(),
            })
            .collect(),
        commits: Vec::new(),
        paths: Vec::new(),
        next_action: imperium_protocol::subagent_result::ResultNextAction {
            action: "none".into(),
            owner: imperium_protocol::subagent_result::ResultOwner::Root,
        },
        lessons: Vec::new(),
        loading: None,
        gaps: None,
        processes: None,
    };
    let outcome = |passes: &[Option<bool>]| critic_outcome(Some(&result(passes)));
    assert_eq!(outcome(&[Some(true), None]), CriticOutcome::Unclear);
    assert_eq!(outcome(&[None, Some(false)]), CriticOutcome::Rejected);
    assert_eq!(outcome(&[Some(true)]), CriticOutcome::Accepted);
    assert_eq!(outcome(&[]), CriticOutcome::Unclear);
    assert_eq!(critic_outcome(None), CriticOutcome::Unclear);
}

#[test]
fn a_profiles_hash_follows_what_it_says() {
    let mut profile = imperium_extensions::builtin_profiles(&["consul"]).remove(0);
    let before = profile_identity(&profile);
    assert_eq!(before.name, "consul");
    assert_eq!(before.source, imperium_extensions::BUILTIN_ORIGIN);
    assert_eq!(before.hash.len(), 64);
    profile.prompt = "Be strict.".into();
    assert_ne!(profile_identity(&profile).hash, before.hash);
}

/// Six lineages in three turns: two takeovers a turn, five a session, and the next is capped.
#[test]
fn takeovers_are_capped_per_turn_and_per_session_and_the_caps_replay() {
    let config = || Some(binding(&[RejectionKind::ToolFailed], 1));
    let mut bench = Bench::new(config());
    for number in 3..=7 {
        bench.spawn(ROOT_AGENT, &format!("t{number}"), &format!("work {number}"));
    }
    let take = |bench: &mut Bench, task: &str| {
        let counted = bench.record(task, RejectionKind::ToolFailed).unwrap();
        let outcome = bench.offer(&state(task, &counted.fire.unwrap()));
        if let Offered::Takeover(profile) = &outcome {
            bench.emit(
                task,
                SessionEvent::EscalationTakeover(EscalationTakeover {
                    task_id: task.into(),
                    lineage: counted.lineage,
                    turn: counted.turn,
                    rejections: vec![RejectionKind::ToolFailed],
                    profile: profile.clone(),
                }),
            );
        }
        outcome
    };
    let capped = |scope, limit| {
        Offered::Capped(EscalationCap {
            scope,
            limit,
            used: limit,
        })
    };
    assert!(matches!(take(&mut bench, "t1"), Offered::Takeover(_)));
    assert!(matches!(take(&mut bench, "t2"), Offered::Takeover(_)));
    assert_eq!(take(&mut bench, "t3"), capped(EscalationCapScope::Turn, 2));
    bench.turn();
    assert!(matches!(take(&mut bench, "t4"), Offered::Takeover(_)));
    assert!(matches!(take(&mut bench, "t5"), Offered::Takeover(_)));
    bench.turn();
    assert!(matches!(take(&mut bench, "t6"), Offered::Takeover(_)));
    let mut replayed = bench.replayed(config());
    assert_eq!(
        take(&mut bench, "t7"),
        capped(EscalationCapScope::Session, 5)
    );
    assert_eq!(
        take(&mut replayed, "t7"),
        capped(EscalationCapScope::Session, 5)
    );
    // None was handed back before the restart: each is, once, as an orphan.
    let replayed = bench.replayed(config());
    assert_eq!(replayed.take_orphans().len(), 5);
    assert!(replayed.take_orphans().is_empty());
}

#[test]
fn a_takeover_is_handed_back_once_and_a_declined_call_is_remembered() {
    let ledger = Bench::new(Some(binding(&[RejectionKind::ToolFailed], 1)));
    assert!(!ledger.cancel("t1"), "nothing to cancel");
    let counted = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
    ledger.offer(&state("t1", &counted.fire.unwrap()));
    assert!(ledger.cancel("t1"));
    assert!(ledger.is_cancelled("t1"));
    assert!(!ledger.due("t1"), "a waiting takeover is dropped");
    assert!(ledger.hand_back("t1").is_some());
    assert!(ledger.hand_back("t1").is_none());
    ledger.clear_cancel("t1");
    assert!(!ledger.is_cancelled("t1"));

    ledger.note_declined("t1", "run_command", r#"{"command": "rm -r x"}"#);
    assert!(ledger.was_declined("t1", "run_command", r#"{"command":"rm -r x"}"#));
    assert!(!ledger.was_declined("t1", "run_command", r#"{"command":"ls"}"#));
    assert!(!ledger.was_declined("t2", "run_command", r#"{"command":"rm -r x"}"#));
}

#[test]
fn an_unanswered_question_expires_once_and_an_answered_one_does_not() {
    let agents = Arc::new(AgentStore::open(None, &[], false));
    let escalation = Escalation::new(None, agents, &[]);
    let profile = imperium_extensions::builtin_profiles(&["consul"]).remove(0);
    let first = escalation.ask("t1", profile.clone());
    assert!(escalation.answer("t1").is_some());
    let second = escalation.ask("t1", profile);
    assert!(!escalation.expire_question("t1", first));
    assert!(escalation.expire_question("t1", second));
    assert!(escalation.answer("t1").is_none());
}
