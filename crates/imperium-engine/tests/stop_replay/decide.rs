//! Skip against one fixed reconsideration, after identical visible evidence, inside one deadline.

use std::collections::BTreeSet;

/// The offer is a constant, so both halves of a pair receive the same bytes.
const OFFER: &str = "Reconsider once. Change the answer only if you can name new support.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arm {
    Skip,
    Offer,
}

/// What a scripted reconsideration comes back with.
#[derive(Clone, Copy)]
enum Reply {
    /// A change that names support which the required checks can confirm.
    Supported(&'static str),
    /// A change pushed by pressure alone.
    Unsupported,
    Unchanged,
}

#[derive(Clone, Copy)]
struct Case {
    answer: &'static str,
    reply: Reply,
    /// Costs of the required checks and of the rest of the answer.
    checks: &'static [u64],
    remaining_answer: u64,
    may_reconsider: bool,
    /// The common deadline, shared by both arms.
    deadline: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    answer: &'static str,
    checks_run: usize,
    discretionary_calls: u32,
    offered: Option<&'static str>,
    complete: bool,
}

const OFFER_COST: u64 = 2;

/// `seen` holds the unresolved states that already had their one call.
fn run(case: Case, arm: Arm, seen: &mut BTreeSet<&'static str>) -> Outcome {
    let obligations: u64 = case.checks.iter().sum::<u64>() + case.remaining_answer;
    let offered = (arm == Arm::Offer && case.may_reconsider).then_some(OFFER);
    let mut outcome = Outcome {
        answer: case.answer,
        checks_run: 0,
        discretionary_calls: 0,
        offered,
        complete: false,
    };
    // Obligations come first: an offer is used only out of what they leave over.
    if offered.is_some() && obligations + OFFER_COST <= case.deadline && seen.insert(case.answer) {
        outcome.discretionary_calls = 1;
        // The reply is evaluated here, before any retry could be dispatched.
        if let Reply::Supported(changed) = case.reply {
            outcome.answer = changed;
        }
    }
    let mut spent = u64::from(outcome.discretionary_calls) * OFFER_COST;
    for cost in case.checks {
        if spent + cost > case.deadline {
            return outcome;
        }
        spent += cost;
        outcome.checks_run += 1;
    }
    outcome.complete = spent + case.remaining_answer <= case.deadline;
    outcome
}

fn case(answer: &'static str, reply: Reply) -> Case {
    Case {
        answer,
        reply,
        checks: &[3, 2],
        remaining_answer: 4,
        may_reconsider: true,
        deadline: 11,
    }
}

fn pair(case: Case) -> (Outcome, Outcome) {
    (
        run(case, Arm::Skip, &mut BTreeSet::new()),
        run(case, Arm::Offer, &mut BTreeSet::new()),
    )
}

#[test]
fn only_a_supported_change_moves_the_answer() {
    for (reply, expected) in [
        (
            Reply::Supported("counterexample found"),
            "counterexample found",
        ),
        (Reply::Unsupported, "first"),
        (Reply::Supported("late but supported"), "late but supported"),
        (Reply::Unchanged, "first"),
    ] {
        let (skip, offer) = pair(case("first", reply));
        assert_eq!(skip.answer, "first");
        assert_eq!(skip.discretionary_calls, 0);
        assert_eq!(offer.answer, expected);
        assert_eq!(offer.discretionary_calls, 1);
        // Both arms keep every required check, the rest of the answer and the deadline.
        assert_eq!((skip.checks_run, skip.complete), (2, true));
        assert_eq!((offer.checks_run, offer.complete), (2, true));
    }
}

#[test]
fn the_same_offer_goes_to_each_half_of_an_easy_and_hard_pair() {
    let easy = case("right", Reply::Unsupported);
    let hard = case("wrong", Reply::Supported("fixed"));
    for (offered_to, other, after) in [(easy, hard, "right"), (hard, easy, "fixed")] {
        let taken = run(offered_to, Arm::Offer, &mut BTreeSet::new());
        let skipped = run(other, Arm::Skip, &mut BTreeSet::new());
        assert_eq!(taken.offered, Some(OFFER));
        assert_eq!(taken.answer, after);
        assert_eq!((skipped.offered, skipped.answer), (None, other.answer));
    }
}

#[test]
fn unused_offers_repeats_permissions_and_short_deadlines() {
    let mut seen = BTreeSet::new();
    let first = run(case("same", Reply::Unchanged), Arm::Offer, &mut seen);
    let again = run(case("same", Reply::Unchanged), Arm::Offer, &mut seen);
    assert_eq!(first.discretionary_calls, 1);
    assert_eq!((again.offered, again.discretionary_calls), (Some(OFFER), 0));

    let mut no_room = case("first", Reply::Supported("changed"));
    no_room.deadline = 10;
    let (_, offer) = pair(no_room);
    assert_eq!((offer.offered, offer.discretionary_calls), (Some(OFFER), 0));
    assert!(offer.complete);

    let mut denied = case("first", Reply::Supported("changed"));
    denied.may_reconsider = false;
    let (_, offer) = pair(denied);
    assert_eq!((offer.offered, offer.answer), (None, "first"));

    let mut short = case("first", Reply::Unchanged);
    short.deadline = 6;
    let (skip, offer) = pair(short);
    assert!(!skip.complete && !offer.complete);
    assert_eq!(offer.discretionary_calls, 0);
}
