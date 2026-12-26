//! Tests of the harness's scopes, carves and cancellation.

use super::cancel::CancelOnDrop;
use std::collections::BTreeSet;

use ::ratio::frame::{Dimension, Folder, FrameKind, Mode, Paths, Sees, SeesItem, check_within};

use super::*;

/// Ratio's own check of a frame against its parent's record. The subagent's conversation is
/// its own, never its parent's, so the one dimension not compared is the context.
fn within(parent: &Scope, child: &Scope) -> Result<(), Dimension> {
    let mut child = child.clone();
    child.context = Context::Fresh;
    check_within(parent, &child, FrameKind::Harness)
}

fn tools(names: &[&str]) -> ToolSet {
    ToolSet::of(names.iter().filter_map(|n| ToolPat::parse(n)))
}

fn rules(allow: &[&str], ask: &[&str], deny: &[&str]) -> ::ratio::frame::Rules {
    let set = |r: &[&str]| r.iter().map(|r| Arc::from(*r)).collect::<BTreeSet<_>>();
    ::ratio::frame::Rules {
        allow: set(allow),
        ask: set(ask),
        deny: set(deny),
    }
}

/// A parent narrowed in every dimension a frame can be.
fn narrow() -> Scope {
    let mut scope = Scope::session();
    scope.tools = tools(&["read_file", "grep"]);
    scope.mode = Mode::Plan;
    scope.rules = rules(&["read_file"], &["grep"], &["run_command"]);
    scope.paths = Paths::Within([Folder::parse("/work").unwrap()].into_iter().collect());
    scope.location = Location::Local;
    scope.budget.tokens = Some(1_000);
    scope.budget.cost = Some(50);
    scope.sees = Sees::NONE.with(SeesItem::Turn);
    scope.depth = 2;
    scope.max_depth = 4;
    scope.width = 3;
    scope.heap = Some(1 << 20);
    scope.attended = false;
    scope.memory_writes = false;
    scope.context = Context::Fresh;
    scope.commitments = Default::default();
    scope
}

fn parents() -> Vec<Scope> {
    let session = Scope::session();
    let native = authority(
        Some(["read_file", "write_file", "spawn_agent"].into_iter()),
        true,
        true,
        Some(10),
        None,
    );
    vec![session, native, narrow()]
}

/// What a subagent's own authority can be: the widest scope, an agent's, and one wider than
/// the narrow parent in every dimension.
fn owns() -> Vec<Scope> {
    let mut wide = Scope::session();
    wide.rules = rules(&["read_file", "run_command", "write_file"], &[], &[]);
    let agent = authority(
        Some(["read_file", "write_file", "run_command", "grep"].into_iter()),
        true,
        true,
        None,
        Some(1_000_000),
    );
    vec![Scope::session(), wide, agent, narrow()]
}

/// RatioHost stage 6: a subagent's session scope is never wider than the authority of
/// whoever started it, whatever its own is, and never writes memory.
#[test]
fn a_subagents_scope_is_never_wider_than_its_parents() {
    for parent in parents() {
        for own in owns() {
            let child = subagent_scope(&parent, &own).unwrap();
            assert_eq!(within(&parent, &child), Ok(()), "{parent:?}\n{own:?}");
            assert!(!child.memory_writes);
            assert_eq!(child.context, Context::Main);
        }
    }
    // The narrow parent's caps carry over to a subagent that has none of its own.
    let child = subagent_scope(&narrow(), &Scope::session()).unwrap();
    assert_eq!(child.budget.tokens, Some(1_000));
    assert_eq!(child.budget.cost, Some(50));
    assert_eq!(child.mode, Mode::Plan);
    assert!(!child.tools.allows("write_file"));
    assert!(!child.attended);
    assert_eq!(child.depth, 3);
}

/// The scope of an agent's turn sets no mode: the session's is read afresh for each call. So a mode
/// in a frame is one its program set, and a subagent keeps its parent's.
#[test]
fn an_agents_scope_holds_no_mode_of_the_session() {
    let own = authority(Some(["read_file"].into_iter()), true, true, None, None);
    assert_eq!(own.mode, Mode::Full);
    let mut frame = own.clone();
    frame.mode = Mode::Default;
    assert_eq!(subagent_scope(&frame, &own).unwrap().mode, Mode::Default);
}

/// The twin: the same check fails for a child widened in any one dimension, so the test
/// above would catch a scope that let one through.
#[test]
fn a_child_widened_in_any_dimension_fails_the_check() {
    use ::ratio::interp::commitments::KeySet;

    let parent = narrow();
    let child = subagent_scope(&parent, &Scope::session()).unwrap();
    type Widen = fn(&mut Scope);

    let widenings: [(Dimension, Widen); 13] = [
        (Dimension::Tools, |s| s.tools = ToolSet::all()),
        (Dimension::Mode, |s| s.mode = Mode::Full),
        (Dimension::Rules, |s| s.rules.deny.clear()),
        (Dimension::Paths, |s| s.paths = Paths::Any),
        (Dimension::Location, |s| s.location = Location::Any),
        (Dimension::Sees, |s| s.sees = Sees::ALL),
        (Dimension::Sees, |s| s.commitments.reads = KeySet::All),
        (Dimension::Commitments, |s| {
            s.commitments.writes = KeySet::All
        }),
        (Dimension::Depth, |s| s.depth -= 1),
        (Dimension::Width, |s| s.width += 1),
        (Dimension::Heap, |s| s.heap = None),
        (Dimension::Attended, |s| s.attended = true),
        (Dimension::Budget(::ratio::frame::BudgetKind::Tokens), |s| {
            s.budget.tokens = None
        }),
    ];
    for (dimension, widen) in widenings {
        let mut wider = child.clone();
        widen(&mut wider);
        assert_eq!(within(&parent, &wider), Err(dimension));
    }
}

/// A parent at its depth limit starts no subagent harness: a chain of delegations never
/// escapes the limit.
#[test]
fn a_parent_at_its_depth_limit_starts_no_subagent() {
    let mut parent = narrow();
    parent.depth = parent.max_depth;
    let refused = subagent_scope(&parent, &Scope::session()).unwrap_err();
    assert!(refused.contains("depth limit"), "{refused}");
}

/// A frame's ledger with `tokens` as its cap and this width, and a child frame under it
/// (where the `spawn_agent` call is made).
fn frame(tokens: Option<u64>, width: u32) -> (RunFrame, NodeId) {
    let caps = Caps {
        tokens,
        ..Caps::NONE
    };
    let (ledgers, root) = Ledgers::new(caps, 4);
    let node = ledgers.open(root, Caps::NONE, 4).unwrap();
    let ledger = FrameLedger {
        ledgers,
        node,
        width,
    };
    (RunFrame::new(ledger), root)
}

fn tokens(n: u64) -> Amounts {
    Amounts {
        tokens: n,
        ..Amounts::default()
    }
}

/// A model call the frame makes itself (a local model, so it is priced).
fn model_call() -> ::ratio::frame::ModelCall {
    ::ratio::frame::ModelCall {
        input: 10,
        max_tokens: Some(10),
        card: Card {
            max_output: Some(10),
            window: None,
            prices: None,
            local: true,
            structured: Structured::None,
            logprobs: false,
            thinking_cap: false,
            reasoning_stream: false,
        },
        min_reply: 1,
    }
}

/// Two children of a frame capped at C run at once, each holding its share of what is left
/// (C / width, then half the rest), and together spend at most C even when each spends all
/// it holds; the frame keeps budget for its own model call while they run.
#[test]
fn parallel_children_of_a_capped_frame_together_spend_at_most_its_cap() {
    let (frame, root) = frame(Some(400), 2);
    let (a, b) = (Arc::new(Carve::default()), Arc::new(Carve::default()));
    a.check(Some(&frame)).unwrap();
    b.check(Some(&frame)).unwrap();
    let first = a.begin(Some(&frame)).unwrap();
    let second = b.begin(Some(&frame)).unwrap();
    assert_eq!(first.caps.tokens, Some(200));
    assert_eq!(second.caps.tokens, Some(100));
    // The parent's own call is admitted while both hold their carves.
    match frame
        .ledger
        .ledgers
        .admit_model(frame.ledger.node, &model_call())
    {
        ::ratio::frame::Admission::Admitted(r) => {
            frame.ledger.ledgers.cancel(&r).unwrap();
        }
        other => panic!("the parent's call was not admitted: {other:?}"),
    }
    first.complete(tokens(200));
    second.complete(tokens(100));
    assert!(frame.ledger.ledgers.spent(root).tokens <= 400);
    assert_eq!(a.spent.lock().unwrap().tokens, 200);
}

/// A frame that has spent 49 of its 50 tokens gives a child at most 1, and one with
/// nothing left for a share refuses the spawn.
#[test]
fn a_frame_that_spent_49_of_50_gives_a_child_at_most_1() {
    let (frame, root) = frame(Some(50), 1);
    let used = frame
        .ledger
        .ledgers
        .hold(frame.ledger.node, tokens(49), None)
        .unwrap();
    frame.ledger.ledgers.complete(&used, tokens(49)).unwrap();
    let carve = Arc::new(Carve::default());
    let hold = carve.begin(Some(&frame)).unwrap();
    assert_eq!(hold.caps.tokens, Some(1));
    hold.complete(tokens(1));
    assert_eq!(frame.ledger.ledgers.spent(root).tokens, 50);
    let refused = Carve::default().check(Some(&frame)).unwrap_err();
    assert!(refused.contains("too little tokens left"), "{refused}");
}

/// `spawn_agent`'s `budget` caps the child for its whole life, within what the frame has
/// left: one asking for more than that is refused, and each turn runs on what is left of it.
#[test]
fn a_given_budget_caps_the_child_for_its_life() {
    let (frame, _) = frame(Some(1_000), 16);
    let asks = |n| {
        Arc::new(Carve::new(Caps {
            tokens: Some(n),
            ..Caps::NONE
        }))
    };
    let refused = asks(2_000).check(Some(&frame)).unwrap_err();
    assert!(refused.contains("asks for 2000 tokens"), "{refused}");
    let carve = asks(300);
    carve.check(Some(&frame)).unwrap();
    let hold = carve.begin(Some(&frame)).unwrap();
    assert_eq!(hold.caps.tokens, Some(300));
    hold.complete(tokens(250));
    // A later turn, resumed by the user (no frame): what is left of its own budget.
    let hold = carve.begin(None).unwrap();
    assert_eq!(hold.caps.tokens, Some(50));
    hold.complete(tokens(50));
    let spent = carve.begin(None).err().unwrap();
    assert!(spent.contains("spent its budget"), "{spent}");
}

/// Nothing is held for a frame whose path caps no carved kind, even once it has closed (a
/// harness root's turn that ended); a capped frame that closed refuses a further turn.
#[test]
fn an_uncapped_frame_holds_nothing_and_a_closed_capped_one_refuses() {
    let (open, _) = frame(None, 16);
    open.ledger.ledgers.close(open.ledger.node);
    let carve = Arc::new(Carve::default());
    let hold = carve.begin(Some(&open)).unwrap();
    assert!(hold.held.is_none());
    assert_eq!(hold.caps, Caps::NONE);
    hold.complete(tokens(5));
    let (capped, _) = frame(Some(100), 2);
    capped.ledger.ledgers.close(capped.ledger.node);
    let refused = carve.begin(Some(&capped)).err().unwrap();
    assert!(refused.contains("has closed"), "{refused}");
}

/// A turn dropped before it completed is charged all it held; nothing else is held.
#[test]
fn a_dropped_turn_is_charged_in_full() {
    let (frame, root) = frame(Some(400), 4);
    let carve = Arc::new(Carve::default());
    drop(carve.begin(Some(&frame)).unwrap());
    assert_eq!(frame.ledger.ledgers.spent(root).tokens, 100);
    assert_eq!(frame.ledger.ledgers.reserved(root).tokens, 0);
}

/// Carves made at once never see the same remainder: what all of them hold together stays
/// within what the frame had left.
#[test]
fn concurrent_carves_hold_no_more_than_the_frame_has_left() {
    let (frame, _) = frame(Some(1_000), 1);
    let frame = Arc::new(frame);
    let start = Arc::new(std::sync::Barrier::new(8));
    let holds: Vec<_> = (0..8)
        .map(|_| {
            let (frame, start) = (Arc::clone(&frame), Arc::clone(&start));
            std::thread::spawn(move || {
                start.wait();
                Arc::new(Carve::default()).begin(Some(&frame)).ok()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    let held: u64 = holds
        .iter()
        .flatten()
        .filter_map(|hold| hold.held.as_ref())
        .map(|(_, reservation)| reservation.held.tokens)
        .sum();
    assert!(held <= 1_000, "held {held} of 1000");
    // Width 1: the first takes all of it, and every other is refused.
    assert_eq!(holds.iter().flatten().count(), 1);
    for hold in holds.into_iter().flatten() {
        hold.complete(Amounts::default());
    }
}

/// A frame's share is over min(width, 4): one with 8 model calls under the default width
/// 16 still starts a subagent without a budget, which gets 2.
#[test]
fn a_share_is_over_at_most_4() {
    let caps = Caps {
        model_calls: Some(8),
        ..Caps::NONE
    };
    let (ledgers, root) = Ledgers::new(caps, 16);
    let node = ledgers.open(root, Caps::NONE, 16).unwrap();
    let frame = RunFrame::new(FrameLedger {
        ledgers,
        node,
        width: ::ratio::frame::DEFAULT_WIDTH,
    });
    let carve = Arc::new(Carve::default());
    carve.check(Some(&frame)).unwrap();
    let hold = carve.begin(Some(&frame)).unwrap();
    assert_eq!(hold.caps.model_calls, Some(2));
    hold.complete(Amounts::default());
}

/// A frame sends a running harness subagent nothing when the subagent's run is wider than
/// the frame (here: attended, or able to reach a hosted model, where the frame is not).
#[test]
fn a_narrower_frame_cannot_reach_a_wider_run() {
    let run = Scope::session();
    assert!(within_caller(&Scope::session(), &run).is_ok());
    let mut unattended = Scope::session();
    unattended.attended = false;
    let refused = within_caller(&unattended, &run).unwrap_err();
    assert!(refused.contains("Attended"), "{refused}");
    let mut local = Scope::session();
    local.location = Location::Local;
    let refused = within_caller(&local, &run).unwrap_err();
    assert!(refused.contains("Location"), "{refused}");
    // A run already within the frame is reached.
    assert!(within_caller(&local, &scope_meet(&run, &local)).is_ok());
}

/// A child's session scope is capped at its carve, below the frame's own cap.
#[test]
fn a_childs_budget_is_its_carve() {
    let (frame, _) = frame(Some(400), 2);
    let mut parent = Scope::session();
    parent.budget.tokens = Some(400);
    let carve = Arc::new(Carve::default());
    let hold = carve.begin(Some(&frame)).unwrap();
    let mut child = subagent_scope(&parent, &Scope::session()).unwrap();
    child.budget = child.budget.meet(&hold.caps);
    assert_eq!(child.budget.tokens, Some(200));
    hold.complete(Amounts::default());
}

/// A run's cancellation entry goes when the run does, and only its own: one registered
/// since under the same id stays.
#[test]
fn a_cancel_entry_removes_only_itself() {
    let map = Mutex::new(std::collections::HashMap::new());
    let parent = Arc::new(Scope::session());
    let old = CancelEntry::register(&map, "t1", CancelToken::new(), Arc::clone(&parent));
    let new = CancelEntry::register(&map, "t1", CancelToken::new(), parent);
    drop(old);
    assert!(lock_map(&map).contains_key("t1"));
    drop(new);
    assert!(lock_map(&map).is_empty());
}

fn lock_map<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A turn that completes leaves its token alone; one dropped first cancels it.
#[test]
fn only_a_dropped_turn_cancels_its_token() {
    let token = CancelToken::new();
    let mut guard = CancelOnDrop(Some(token.clone()));
    guard.disarm();
    drop(guard);
    assert!(!token.is_cancelled());
    drop(CancelOnDrop(Some(token.clone())));
    assert!(token.is_cancelled());
}

/// A contained run's authority is never wider than its caller's, whoever calls, and holds nothing
/// that could act: no tool, no secret, nobody to ask.
#[test]
fn a_contained_scope_is_within_its_callers_and_holds_nothing_that_acts() {
    let budget = imperium_config::RatioContainedBudget::default();
    for parent in parents() {
        let scope = contained_scope(&parent, &budget).unwrap();
        assert_eq!(within(&parent, &scope), Ok(()), "{parent:?}");
        for tool in [
            "read_file",
            "write_file",
            "run_command",
            "web_fetch",
            "mcp__srv__send",
            "spawn_agent",
        ] {
            assert!(!scope.tools.allows(tool), "{tool}");
        }
        assert_eq!(scope.mode, Mode::Plan);
        assert_eq!(scope.sees, Sees::NONE);
        assert!(!scope.attended && !scope.memory_writes);
        assert_eq!(scope.context, Context::Fresh);
        assert_eq!(scope.commitments, Default::default());
        assert!(scope.budget.tokens <= Some(budget.tokens));
        assert_eq!(scope.budget.model_calls, Some(budget.model_calls));
        assert_eq!(scope.budget.wall, Some(budget.wall_s * 1_000_000));
    }
    // What the caller has left is less than the tier allows: that is the cap.
    let scope = contained_scope(&narrow(), &budget).unwrap();
    assert_eq!(scope.budget.tokens, Some(1_000));
    assert_eq!(scope.location, Location::Local);
    let mut deepest = narrow();
    deepest.depth = deepest.max_depth;
    assert!(contained_scope(&deepest, &budget).is_err());
}

fn routed(kind: &str, model: &str, local: bool) -> crate::ResolvedModel {
    crate::ResolvedModel {
        spec: format!("e:{model}"),
        endpoint: imperium_models::Endpoint {
            base_url: String::new(),
            api_key: None,
        },
        model: model.into(),
        pricing: None,
        local,
        context_window: None,
        kind: kind.into(),
        reasoning: None,
    }
}

/// Nothing but the user's own word lets a hosted model through, whatever its name says, and not
/// even that one known to run tools or reached by an unknown client.
#[test]
fn a_route_whose_provider_may_run_tools_is_refused() {
    let silent = imperium_config::ProviderTools::default();
    let said = imperium_config::ProviderTools {
        endpoints: [("e".to_owned(), false)].into(),
        ..Default::default()
    };
    assert_eq!(
        provider_tools_off(&routed("anything", "sonar", true), &silent),
        Ok(())
    );
    for (kind, model) in [
        ("openai", "gpt-5"),
        ("openai", "team-default"),
        ("openai", "openrouter/auto"),
        ("llamacpp", "qwen"),
        ("imperium", "m"),
    ] {
        let route = routed(kind, model, false);
        let why = provider_tools_off(&route, &silent).unwrap_err();
        assert!(why.contains("provider_tools = false"), "{model}: {why}");
        assert_eq!(provider_tools_off(&route, &said), Ok(()), "{model}");
    }
    for (kind, model) in [
        ("openai", "vendor/model:online"),
        ("openai", "gpt-4o-search-preview"),
        ("openai", "Sonar-Pro"),
        ("openai", "o3-deep-research"),
        ("some_agent", "gpt-5"),
    ] {
        let why = provider_tools_off(&routed(kind, model, false), &said).unwrap_err();
        assert!(why.contains("refused"), "{kind} {model}: {why}");
    }
}

/// One's own harness, run with one's own authority, may do nothing its caller may not.
#[test]
fn a_caller_scope_is_within_its_callers_and_runs_no_harness() {
    for mut parent in parents() {
        let own = caller_scope(&parent).unwrap();
        assert_eq!(within(&parent, &own), Ok(()), "{parent:?}");
        assert_eq!(own.tools, parent.tools);
        assert_eq!(own.mode, parent.mode);
        assert_eq!(own.sees, Sees::NONE);
        assert_eq!(own.context, Context::Fresh);
        assert!(!own.memory_writes);
        parent.tools = tools(&["read_file", "write_harness", "run_harness"]);
        assert_eq!(caller_scope(&parent).unwrap().tools, tools(&["read_file"]));
    }
    let mut deepest = narrow();
    deepest.depth = deepest.max_depth;
    assert!(caller_scope(&deepest).is_err());
}
