use super::*;

/// A tiny deterministic generator, so the sequences are the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

/// Over random appends, rollbacks and forks, the head the conversation keeps equals the chain
/// computed in full over its messages, and the labels equal the union of the messages'.
#[test]
fn the_chained_digest_equals_a_full_recomputation_over_random_appends_and_rollbacks() {
    for seed in 0..40u64 {
        let convs = Conversations::new("system".to_owned());
        let mut rng = Lcg(seed);
        let mut model: Vec<ConvMessage> = Vec::new();
        for step in 0..60 {
            match rng.next() % 4 {
                0 | 1 => {
                    let labels = if rng.next().is_multiple_of(5) {
                        Labels::source((rng.next() % 3) as u32)
                    } else {
                        Labels::NONE
                    };
                    let role = if rng.next().is_multiple_of(2) {
                        "user"
                    } else {
                        "assistant"
                    };
                    let m = ConvMessage::new(role, format!("m{seed}-{step}"), labels);
                    convs.append("", 1, m.clone()).unwrap();
                    model.push(m);
                }
                2 => {
                    let mark = (rng.next() as usize) % (model.len() + 1);
                    let removed = convs.rollback("", 1, mark as i64).unwrap();
                    assert_eq!(removed as usize, model.len() - mark);
                    model.truncate(mark);
                }
                _ => {
                    // A fork copies up to a mark and is its own conversation.
                    let mark = (rng.next() as usize) % (model.len() + 1);
                    let id = convs.fork("f", 1, Some(mark)).unwrap();
                    assert_eq!(convs.digest(id).unwrap(), chain(&model[..mark]));
                }
            }
            assert_eq!(
                convs.digest(1).unwrap(),
                chain(&model),
                "seed {seed} step {step}"
            );
            let union = model.iter().fold(Labels::NONE, |a, m| a | m.labels);
            assert_eq!(convs.labels(1).unwrap(), union);
        }
    }
}

#[test]
fn a_conversation_has_one_writer_and_a_turn_floor_for_rollback() {
    let convs = Conversations::new(String::new());
    convs
        .append("", 1, ConvMessage::new("user", "old turn", Labels::NONE))
        .unwrap();
    convs.new_turn();
    let mark = convs.mark(1).unwrap();
    convs
        .append("", 1, ConvMessage::new("user", "this turn", Labels::NONE))
        .unwrap();
    // Back to a mark of this turn is allowed; before it, earlier turns are the journal's.
    assert_eq!(convs.rollback("", 1, mark).unwrap(), 1);
    assert!(convs.rollback("", 1, 0).is_err());
    // Another frame's conversation is not writable.
    let mine = convs.create("a", String::new());
    assert!(
        convs
            .append("b", mine, ConvMessage::new("user", "x", Labels::NONE))
            .is_err()
    );
    assert!(convs.view("b", mine).is_err());
    convs.close("a");
    assert!(
        convs.mark(mine).is_err(),
        "a closed frame's conversations are discarded"
    );
}
