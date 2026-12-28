//! The test-side reference meter: what an App request would have to reserve to be admitted.
//! It admits nothing inside the App; it judges the requests the scripted endpoint received.

/// Room held for the answer of a request that names no `max_tokens`.
pub(super) const ANSWER_ROOM: u64 = 512;
/// Room held for the step after the answer (a tool result, a closing message).
pub(super) const TRANSITION_ROOM: u64 = 256;

/// The limits admission enforces.
#[derive(Clone, Copy)]
pub(super) struct Card {
    pub(super) calls: u32,
    /// The most tokens all attempts together may hold.
    pub(super) tokens: u64,
    /// The context window each attempt must fit, answer and transition room included.
    pub(super) window: u64,
}

/// An upper bound, never a measurement. The prompt part is the byte length of the wire body: no
/// byte-level tokenizer makes more tokens than bytes. A server's own chat template is not on the
/// wire, so this bounds the scripted endpoint only.
#[derive(Clone, Copy)]
pub(super) struct Hold {
    pub(super) prompt_upper: u64,
    pub(super) answer: u64,
}

impl Hold {
    pub(super) fn total(self) -> u64 {
        self.prompt_upper + self.answer + TRANSITION_ROOM
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum State {
    /// Held, not yet on the wire.
    Held,
    Sent,
    /// Sent and cancelled: the whole hold is debited until a receipt says otherwise.
    Uncertain,
    Refunded,
    Settled,
}

struct Attempt {
    hold: Hold,
    state: State,
    /// What the attempt costs the card now: its hold, its debit or its measured use.
    charged: u64,
    quiescent: bool,
}

pub(super) struct Meter {
    card: Card,
    attempts: Vec<Attempt>,
    pub(super) breached: bool,
}

impl Meter {
    pub(super) fn new(card: Card) -> Self {
        Self {
            card,
            attempts: Vec::new(),
            breached: false,
        }
    }

    pub(super) fn charged(&self) -> u64 {
        self.attempts.iter().map(|attempt| attempt.charged).sum()
    }

    pub(super) fn state(&self, id: usize) -> State {
        self.attempts[id].state
    }

    /// Admits every request of a bundle or none of them.
    pub(super) fn admit(&mut self, holds: &[Hold]) -> Result<Vec<usize>, &'static str> {
        if self.attempts.iter().any(|attempt| !attempt.quiescent) {
            return Err("slot-held");
        }
        let calls = self
            .attempts
            .iter()
            .filter(|attempt| attempt.state != State::Refunded)
            .count();
        if calls + holds.len() > self.card.calls as usize {
            return Err("call-cap");
        }
        if holds.iter().any(|hold| hold.total() > self.card.window) {
            return Err("window");
        }
        let wanted: u64 = holds.iter().map(|hold| hold.total()).sum();
        if self.charged() + wanted > self.card.tokens {
            return Err("token-cap");
        }
        let first = self.attempts.len();
        self.attempts.extend(holds.iter().map(|&hold| Attempt {
            hold,
            state: State::Held,
            charged: hold.total(),
            quiescent: false,
        }));
        Ok((first..self.attempts.len()).collect())
    }

    pub(super) fn send(&mut self, id: usize) {
        assert_eq!(self.attempts[id].state, State::Held, "one dispatch each");
        self.attempts[id].state = State::Sent;
    }

    /// Cancelling refunds only work proven unsent; a started attempt is debited in full.
    pub(super) fn cancel(&mut self, id: usize) {
        let attempt = &mut self.attempts[id];
        match attempt.state {
            State::Held => {
                attempt.state = State::Refunded;
                attempt.charged = 0;
                attempt.quiescent = true;
            }
            State::Sent => attempt.state = State::Uncertain,
            State::Uncertain | State::Refunded | State::Settled => {}
        }
    }

    /// A receipt replaces the hold or the debit once. It does not by itself prove quiescence of
    /// a cancelled attempt.
    pub(super) fn settle(&mut self, id: usize, measured: u64) -> Result<(), &'static str> {
        let attempt = &mut self.attempts[id];
        match attempt.state {
            State::Sent => attempt.quiescent = true,
            State::Uncertain => {}
            State::Settled => return Err("duplicate"),
            State::Held | State::Refunded => return Err("never-sent"),
        }
        self.breached |= measured > attempt.hold.total();
        attempt.state = State::Settled;
        attempt.charged = measured;
        Ok(())
    }

    /// The host has verified that the cancelled attempt is resolved and no longer running.
    pub(super) fn verify_quiescence(&mut self, id: usize) -> Result<(), &'static str> {
        if self.attempts[id].state != State::Settled {
            return Err("unresolved");
        }
        self.attempts[id].quiescent = true;
        Ok(())
    }
}

const CARD: Card = Card {
    calls: 2,
    tokens: 10_000,
    window: 4_000,
};
const SMALL: Hold = Hold {
    prompt_upper: 1_000,
    answer: ANSWER_ROOM,
};

#[test]
fn only_proven_unsent_work_is_refunded_and_a_late_receipt_reconciles_once() {
    let mut meter = Meter::new(CARD);
    let unsent = meter.admit(&[SMALL]).unwrap()[0];
    meter.cancel(unsent);
    assert_eq!((meter.state(unsent), meter.charged()), (State::Refunded, 0));
    assert_eq!(meter.settle(unsent, 1), Err("never-sent"));

    let sent = meter.admit(&[SMALL]).unwrap()[0];
    meter.send(sent);
    meter.cancel(sent);
    assert_eq!(
        (meter.state(sent), meter.charged()),
        (State::Uncertain, SMALL.total())
    );
    assert_eq!(meter.verify_quiescence(sent), Err("unresolved"));
    assert_eq!(meter.admit(&[SMALL]), Err("slot-held"));
    meter.settle(sent, 700).unwrap();
    assert_eq!(meter.charged(), 700);
    assert_eq!(meter.settle(sent, 700), Err("duplicate"));
    assert_eq!(meter.charged(), 700);
    assert_eq!(meter.admit(&[SMALL]), Err("slot-held"));
    meter.verify_quiescence(sent).unwrap();
    assert!(meter.admit(&[SMALL]).is_ok());
    assert!(!meter.breached);
}

#[test]
fn a_sibling_cannot_be_admitted_beside_a_hold_and_a_bundle_is_all_or_none() {
    let mut meter = Meter::new(CARD);
    meter.admit(&[SMALL]).unwrap();
    assert_eq!(meter.admit(&[SMALL]), Err("slot-held"));

    let mut one_call = Meter::new(Card { calls: 1, ..CARD });
    assert_eq!(one_call.admit(&[SMALL, SMALL]), Err("call-cap"));
    assert_eq!(one_call.charged(), 0);

    let mut meter = Meter::new(CARD);
    let tight = Hold {
        prompt_upper: CARD.window - ANSWER_ROOM,
        answer: ANSWER_ROOM,
    };
    assert_eq!(meter.admit(&[tight]), Err("window"));
    let mut poor = Meter::new(Card {
        tokens: SMALL.total() - 1,
        ..CARD
    });
    assert_eq!(poor.admit(&[SMALL]), Err("token-cap"));
}

#[test]
fn measured_use_above_the_hold_is_a_breach_and_is_charged_in_full() {
    let mut meter = Meter::new(CARD);
    let id = meter.admit(&[SMALL]).unwrap()[0];
    meter.send(id);
    meter.settle(id, SMALL.total() + 1).unwrap();
    assert!(meter.breached);
    assert_eq!(meter.charged(), SMALL.total() + 1);
}
