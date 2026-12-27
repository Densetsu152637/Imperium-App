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

fn look(vision: bool) -> (String, Vec<String>) {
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
    let eyes = entry("eyes", client, Location::Local, local_card()).with_vision(vision);
    let mut config = HostConfig::new(rt.handle().clone(), session_scope());
    config.models = vec![eyes];
    config.headless = true;
    config.dispatcher = Some(Arc::new(Camera));
    let outcome = run(&RatioHost::new(config), &program, "look");
    let reply = outcome.reply.expect("a reply").text;
    let sent = lock(&seen).clone();
    (reply, sent)
}

#[test]
fn a_model_that_reads_images_is_sent_the_screenshot_as_an_image_part() {
    let (reply, sent) = look(true);
    assert_eq!(reply, "ok");
    let url = format!("data:image/png;base64,{PNG}");
    assert!(
        sent.iter()
            .any(|request| request.contains("image_url") && request.contains(&url)),
        "{sent:?}"
    );
}

#[test]
fn a_model_without_image_input_is_refused_before_anything_is_sent() {
    let (reply, sent) = look(false);
    assert!(reply.contains("image"), "{reply}");
    assert!(reply.starts_with("err: "), "{reply}");
    assert!(sent.is_empty(), "{sent:?}");
}
