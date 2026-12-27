//! `tools.browser_screenshot` gives a program an `Image`, which a model that reads images is sent
//! as an image part and any other model is refused before anything is sent.

use super::*;
use imperium_api::ToolImage;

/// The signature and header of a 2 by 3 PNG, as base64.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAAD";

/// Answers a call with one picture, where its caller takes pictures.
#[derive(Debug)]
struct Camera;

impl Dispatcher for Camera {
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture {
        Box::pin(async move {
            assert!(call.gate.start(), "not withdrawn");
            let images = call
                .images
                .expect("a screenshot's caller takes the picture");
            let image = ToolImage::new("page", "image/png", PNG).expect("a picture");
            lock(&images).push(image);
            Dispatched {
                text: "a caption".to_owned(),
                outcome: CallOutcome::Ok,
            }
        })
    }
}

/// The scripted endpoint as a server that counts a request's images, or cannot (`counts` is
/// `None`): Ratio sends an image only on an exact count.
struct Eyes {
    scripted: Arc<Scripted>,
    counts: Option<Seen>,
}

impl std::fmt::Debug for Eyes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Eyes")
    }
}

impl ChatClient for Eyes {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        self.scripted.stream(request, on_text)
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        self.counts.is_some().then_some(self)
    }
}

impl Tokenizer for Eyes {
    fn server(&self) -> &str {
        "http://unreachable.invalid"
    }

    fn count_tokens<'a>(&'a self, _text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(async { Ok(10) })
    }

    fn template_tokens<'a>(
        &'a self,
        _messages: &'a serde_json::Value,
        _tools: &'a [serde_json::Value],
    ) -> TokenFuture<'a, u64> {
        Box::pin(async { Ok(10) })
    }

    fn input_tokens<'a>(&'a self, messages: &'a serde_json::Value) -> TokenFuture<'a, u64> {
        let counts = self.counts.as_ref().expect("a server that counts");
        lock(counts).push(messages.to_string());
        Box::pin(async { Ok(300) })
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        Box::pin(async { Ok(None) })
    }
}

/// What the turn replied, what the model was sent, and what its server was asked to count.
fn look(vision: bool, counts: bool) -> (String, Vec<String>, Vec<String>) {
    let program = probe(
        "looker",
        r#"meta { name: "looker", version: "0.1.0", description: "screenshot probe" }

harness describe(shot: Image) -> Untrusted<Str>
  with { model: "eyes" }
{
  model.generate(prompt { instruct "Look."; image shot })
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let shot = tools.browser_screenshot()
  let said = match result(|| describe(shot)) {
    Ok { value } => "ok",
    Err { error } => "err: {text.show(error)}",
  }
  { text: said, status: ReplyStatus.done }
}
"#,
    );
    let rt = runtime();
    let (client, seen) = scripted(|_| "a page".to_owned());
    let counted: Seen = Arc::default();
    let client = Arc::new(Eyes {
        scripted: client,
        counts: counts.then(|| Arc::clone(&counted)),
    });
    let eyes = entry("eyes", client, Location::Local, local_card()).with_vision(vision);
    let mut config = HostConfig::new(rt.handle().clone(), session_scope());
    config.models = vec![eyes];
    config.headless = true;
    config.dispatcher = Some(Arc::new(Camera));
    let outcome = run(&RatioHost::new(config), &program, "look");
    let reply = outcome.reply.expect("a reply").text;
    let sent = lock(&seen).clone();
    let counted = lock(&counted).clone();
    (reply, sent, counted)
}

#[test]
fn a_model_that_reads_images_is_sent_the_screenshot_as_an_image_part() {
    let (reply, sent, counted) = look(true, true);
    assert_eq!(reply, "ok");
    let url = format!("data:image/png;base64,{PNG}");
    assert!(
        counted.iter().any(|request| request.contains(&url)),
        "the server counts the picture itself: {counted:?}"
    );
    assert!(
        sent.iter()
            .any(|request| request.contains("image_url") && request.contains(&url)),
        "{sent:?}"
    );
}

#[test]
fn a_model_without_image_input_is_refused_before_anything_is_sent() {
    let (reply, sent, _) = look(false, true);
    assert!(reply.contains("image"), "{reply}");
    assert!(reply.starts_with("err: "), "{reply}");
    assert!(sent.is_empty(), "{sent:?}");
}

#[test]
fn an_image_no_server_can_count_exactly_is_refused_before_anything_is_sent() {
    let (reply, sent, _) = look(true, false);
    assert!(reply.contains("count image input exactly"), "{reply}");
    assert!(sent.is_empty(), "{sent:?}");
}
