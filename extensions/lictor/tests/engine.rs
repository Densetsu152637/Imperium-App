//! The consent, stop and dispatch rules against a fake window, so they run headless everywhere.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lictor::{
    Action, Ask, Condition, Element, Engine, Fault, Gate, Outcome, Proposal, Refusal, Role, Surface,
};

fn element(role: Role, name: &str, protected: bool) -> Element {
    Element {
        role,
        name: name.into(),
        value: protected.then(|| "hunter2".into()),
        on: None,
        enabled: true,
        protected,
    }
}

struct Fake {
    elements: Vec<Element>,
    condition: Condition,
    /// What the confirmation window changes behind the engine's back.
    effects: Arc<AtomicU64>,
    fail: bool,
}

impl Surface for Fake {
    type Node = usize;
    fn condition(&mut self) -> Condition {
        self.condition
    }
    fn snapshot(&mut self) -> Result<Vec<(usize, Element)>, Fault> {
        Ok(self.elements.iter().cloned().enumerate().collect())
    }
    fn read(&mut self, node: &usize) -> Result<Element, Fault> {
        self.elements.get(*node).cloned().ok_or(Fault)
    }
    fn perform(&mut self, _: &usize, _: &Action) -> Result<(), Fault> {
        self.effects.fetch_add(1, Ordering::SeqCst);
        if self.fail { Err(Fault) } else { Ok(()) }
    }
    fn refocus(&mut self) {}
}

#[derive(Default)]
struct Answer {
    no: bool,
    stop_during_confirm: Option<Arc<Gate>>,
    asked: Vec<String>,
    texts: Vec<Option<String>>,
}

impl Ask for Answer {
    fn consent(&mut self) -> bool {
        !self.no
    }
    fn confirm(&mut self, class: &str, _: &str, name: &str, text: Option<&str>) -> bool {
        self.asked.push(format!("{class} {name}"));
        self.texts.push(text.map(str::to_owned));
        if let Some(gate) = &self.stop_during_confirm {
            gate.stop();
        }
        !self.no
    }
}

const GOOD: Condition = Condition {
    target_ok: true,
    focused: true,
    control_alive: true,
    locked: false,
};

fn engine() -> (Engine<Fake>, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let fake = Fake {
        elements: vec![
            element(Role::Button, "Save", false),
            element(Role::Edit, "Password", true),
            element(Role::ListItem, "French", false),
        ],
        condition: GOOD,
        effects: Arc::default(),
        fail: false,
    };
    (Engine::new(fake, Arc::clone(&gate)), gate)
}

fn ready() -> (Engine<Fake>, Arc<Gate>, u64) {
    let (mut e, gate) = engine();
    e.grant(&mut Answer::default(), Duration::from_secs(60))
        .unwrap();
    let generation = e.observe().unwrap().generation;
    (e, gate, generation)
}

fn invoke(generation: u64) -> Proposal {
    Proposal {
        generation,
        reference: "e0".into(),
        action: Action::Invoke,
    }
}

fn effects(e: &Engine<Fake>) -> u64 {
    e.surface.effects.load(Ordering::SeqCst)
}

#[test]
fn protected_controls_are_absent_from_observations_and_logs() {
    let (mut e, _) = engine();
    e.grant(&mut Answer::default(), Duration::from_secs(60))
        .unwrap();
    let seen = e.observe().unwrap().to_json();
    assert!(seen.contains("Save") && !seen.contains("Password") && !seen.contains("hunter2"));
    let log = e.log().join("\n");
    for secret in ["Save", "Password", "French", "hunter2"] {
        assert!(!log.contains(secret));
    }
    assert!(e.log().iter().all(|l| l.split(' ').count() == 3));
}

#[test]
fn nothing_happens_without_a_grant_or_when_consent_is_denied() {
    let (mut e, _) = engine();
    assert_eq!(e.observe().unwrap_err(), Refusal::NoGrant);
    let mut no = Answer {
        no: true,
        ..Answer::default()
    };
    assert_eq!(
        e.grant(&mut no, Duration::from_secs(60)),
        Err(Refusal::Denied)
    );
    assert_eq!(
        e.act(&invoke(0), &mut no),
        Outcome::Refused(Refusal::NoGrant)
    );
    assert_eq!(effects(&e), 0);
}

#[test]
fn deny_stop_and_expiry_have_no_effect() {
    let (mut e, _, g) = ready();
    let mut no = Answer {
        no: true,
        ..Answer::default()
    };
    assert_eq!(
        e.act(&invoke(g), &mut no),
        Outcome::Refused(Refusal::Denied)
    );
    assert_eq!(no.asked, ["invoke Save"]);
    assert_eq!(effects(&e), 0);

    let (mut e, gate, g) = ready();
    let mut stopping = Answer {
        stop_during_confirm: Some(gate),
        ..Answer::default()
    };
    assert_eq!(
        e.act(&invoke(g), &mut stopping),
        Outcome::Refused(Refusal::Stopped)
    );
    assert_eq!(effects(&e), 0);

    let (mut e, _) = engine();
    e.grant(&mut Answer::default(), Duration::ZERO).unwrap();
    assert_eq!(e.observe().unwrap_err(), Refusal::Expired);
    assert_eq!(effects(&e), 0);
}

#[test]
fn changed_target_focus_control_and_lock_have_no_effect() {
    let cases: [(fn(&mut Fake), Refusal); 6] = [
        (
            |f| f.elements[0].name = "Delete all".into(),
            Refusal::TargetChanged,
        ),
        (|f| f.elements.clear(), Refusal::TargetChanged),
        (|f| f.condition.target_ok = false, Refusal::TargetChanged),
        (|f| f.condition.focused = false, Refusal::FocusChanged),
        (|f| f.condition.control_alive = false, Refusal::ControlLost),
        (|f| f.condition.locked = true, Refusal::Locked),
    ];
    for (change, refusal) in cases {
        let (mut e, gate, g) = ready();
        change(&mut e.surface);
        let got = e.act(&invoke(g), &mut Answer::default());
        assert_eq!(got, Outcome::Refused(refusal));
        assert_eq!(effects(&e), 0);
        if matches!(refusal, Refusal::ControlLost | Refusal::Locked) {
            assert_eq!(gate.live(), Err(Refusal::Stopped));
        }
    }
}

#[test]
fn a_proposal_is_spent_and_an_uncertain_outcome_is_not_retried() {
    let (mut e, _, g) = ready();
    e.surface.fail = true;
    assert_eq!(
        e.act(&invoke(g), &mut Answer::default()),
        Outcome::Uncertain
    );
    assert_eq!(
        e.act(&invoke(g), &mut Answer::default()),
        Outcome::Refused(Refusal::UnknownRef)
    );
    assert_eq!(effects(&e), 1);
    e.observe().unwrap();
    assert_eq!(
        e.act(&invoke(g), &mut Answer::default()),
        Outcome::Refused(Refusal::Stale)
    );
}

#[test]
fn only_choosing_a_list_item_or_tab_skips_the_confirmation() {
    let item = element(Role::ListItem, "French", false);
    assert!(!Action::Select.consequential(&item));
    assert!(Action::Select.consequential(&element(Role::ListItem, "Delete account", false)));
    assert!(Action::Select.consequential(&element(Role::RadioButton, "Large", false)));
    for action in [Action::Invoke, Action::Toggle, Action::SetValue("x".into())] {
        assert!(action.consequential(&item));
    }
}

#[test]
fn a_hundred_stop_races_dispatch_nothing_after_revocation() {
    for round in 0..100u64 {
        let (mut e, gate) = engine();
        e.grant(&mut Answer::default(), Duration::from_secs(60))
            .unwrap();
        let effects_seen = Arc::clone(&e.surface.effects);
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_micros(round * 7));
            gate.stop()
        });
        while let Ok(o) = e.observe() {
            e.act(&invoke(o.generation), &mut Answer::default());
        }
        let ack = stopper.join().unwrap();
        assert_eq!(effects_seen.load(Ordering::SeqCst), ack.admitted);
    }
}

#[test]
fn a_stop_is_acknowledged_quickly_while_a_model_call_stalls() {
    let (_e, gate, _) = ready();
    let model = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(500)));
    let start = Instant::now();
    gate.stop();
    assert!(start.elapsed() < Duration::from_millis(250));
    model.join().unwrap();
}

#[test]
fn proposals_are_typed_and_nothing_else_is_read() {
    let ok = Proposal::from_json(r#"{"generation":3,"ref":"e1","action":"set_value","text":"a"}"#);
    assert_eq!(ok.unwrap().action, Action::SetValue("a".into()));
    for bad in [
        r#"{"generation":3,"ref":"e1","action":"invoke","confirmed":true}"#,
        r#"{"generation":3,"ref":"e1","action":"type_keys"}"#,
        r#"{"generation":3,"ref":"e1","action":"set_value"}"#,
        "click save",
    ] {
        assert_eq!(Proposal::from_json(bad), None);
    }
}

/// No code here or in the fixtures can open a connection or write a file.
#[test]
fn the_controller_and_fixtures_have_no_network_or_file_code() {
    for source in [
        include_str!("../src/engine.rs"),
        include_str!("../src/win.rs"),
        include_str!("../src/main.rs"),
        include_str!("../fixtures/src/win.rs"),
        include_str!("../Cargo.toml"),
        include_str!("../fixtures/Cargo.toml"),
    ] {
        for banned in ["std::net", "std::fs", "Win32_Networking"] {
            assert!(!source.contains(banned), "{banned}");
        }
    }
}

#[test]
fn the_value_to_be_written_reaches_the_confirmation() {
    let (mut e, _, generation) = ready();
    let mut ask = Answer {
        no: true,
        ..Answer::default()
    };
    let write = Proposal {
        generation,
        reference: "e0".into(),
        action: Action::SetValue("pay someone else".into()),
    };
    assert_eq!(e.act(&write, &mut ask), Outcome::Refused(Refusal::Denied));
    assert_eq!(ask.texts.len(), 1);
    assert!(
        ask.texts[0]
            .as_deref()
            .is_some_and(|text| text.contains("pay someone else")),
        "{:?}",
        ask.texts
    );
    assert_eq!(effects(&e), 0);
}
