use super::*;

#[derive(Default)]
struct Told(Mutex<Vec<(i64, usize, u32)>>);

impl Observer for Told {
    fn call_started(&self, _: &str, _: &str, _: &str) {}
    fn call_completed(&self, _: &CallDone) {}
    fn conversation_labelled(&self, conv: i64, message: usize, labels: u32) {
        lock(&self.0).push((conv, message, labels));
    }
}

/// A labelled message labels the conversation, which then never reaches a hosted model; the
/// reply a local model gives afterward is labelled too; the observer hears of it once.
#[test]
fn a_labelled_conversation_labels_its_replies_and_never_reaches_a_hosted_model() {
    let rt = runtime();
    let told = Arc::new(Told::default());
    let local = endpoint(SeamSupport::default());
    let hosted = endpoint(SeamSupport::default());
    let mut hosted_entry = entry(
        "openai:big",
        hosted.clone(),
        Location::Cloud,
        card(Structured::None, false, false),
    );
    hosted_entry.name = "big".to_owned();
    let host = host_config(
        &rt,
        vec![
            entry(
                "eval:m",
                local.clone(),
                Location::Local,
                card(Structured::None, false, true),
            ),
            hosted_entry,
        ],
        |c| c.observer = Some(told.clone() as Arc<dyn Observer>),
    );
    append_turn(&host, "Hi");
    // A secret enters a conversation as a tool result would (the sink rule refuses one passed to
    // an operation): the first labelled message labels the conversation.
    host.conversations()
        .append(
            "",
            1,
            ConvMessage::new("user", "the key", Labels::source(0)),
        )
        .unwrap();
    let f = frame("turn", None);
    assert!(!host.conversation_labels(&f, ConvId(1)).unwrap().is_empty());
    let mut to_hosted = chat_request();
    to_hosted.model = Some(ModelRef(Arc::from("big")));
    let err = chat(&host, "turn", 1, to_hosted).expect_err("refused");
    assert!(
        matches!(
            err,
            HostError::Denied {
                by: ratio::host::DeniedBy::Secrecy,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(hosted.calls().is_empty());
    let reply = chat(&host, "turn", 1, chat_request()).expect("a local model reads it");
    assert_eq!(reply.text.value, "hello");
    assert!(
        !reply.text.labels.is_empty(),
        "the reply after a secret is labelled"
    );
    assert_eq!(lock(&told.0).len(), 1, "told once: {:?}", lock(&told.0));
}
