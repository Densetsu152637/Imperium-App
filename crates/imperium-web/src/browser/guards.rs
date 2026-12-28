//! What the agent's input may not do on its own: put anything into a credential field, touch a
//! challenge (CAPTCHA), or take a consequential step unasked. The element an action lands on is
//! read from the live page before the user is asked and again before the action runs.

use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::input::{Action, Spot};
use super::page_model::{credential_field, flatten};
use super::session::Browser;

/// Words that name a step with consequences. English only.
const WORDS: [&str; 15] = [
    "buy",
    "pay",
    "order",
    "checkout",
    "subscribe",
    "send",
    "post",
    "publish",
    "delete",
    "remove",
    "confirm",
    "transfer",
    "accept",
    "agree",
    "unsubscribe",
];
const PAIRS: [(&str, &str); 3] = [("sign", "up"), ("create", "account"), ("check", "out")];

const HANDOFF_HINT: &str = "Call browser_handoff so the user does this step themselves.";

/// The first consequential word or pair in `text`, compared as whole words.
pub(crate) fn lexicon(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    words
        .iter()
        .find(|word| WORDS.contains(&word.as_str()))
        .cloned()
        .or_else(|| {
            words.windows(2).find_map(|pair| {
                PAIRS
                    .iter()
                    .find(|(a, b)| pair[0] == *a && pair[1] == *b)
                    .map(|(a, b)| format!("{a} {b}"))
            })
        })
}

/// Whether `address` is served by a challenge provider (reCAPTCHA, hCaptcha, Turnstile, Arkose).
pub(crate) fn challenge_url(address: &str) -> bool {
    let Ok(url) = Url::parse(address) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    let under = |domain: &str| {
        host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.'))
    };
    under("hcaptcha.com")
        || under("challenges.cloudflare.com")
        || under("arkoselabs.com")
        || under("funcaptcha.com")
        || under("recaptcha.net")
        || ((under("google.com") || under("gstatic.com")) && url.path().starts_with("/recaptcha"))
        || url.path().starts_with("/cdn-cgi/challenge-platform")
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Field {
    tag: String,
    attrs: Vec<(String, String)>,
    role: String,
    label: String,
}

impl Field {
    fn credential(&self) -> bool {
        credential_field(&self.tag, &self.attrs, &self.role, &self.label)
    }
}

/// The element an action lands on, as the page script describes it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Seen {
    element: Field,
    /// What the control that would be activated is called.
    text: String,
    /// The other fields of its form, and what the form's submit buttons say.
    form: Vec<Field>,
    form_submit: String,
    submits: bool,
    checkable: bool,
    /// A frame whose inside cannot be read.
    opaque: bool,
    /// The addresses of the frames and documents it sits in.
    addresses: Vec<String>,
    challenge: bool,
    /// Where it is in the document, to tell two alike elements apart.
    path: String,
}

impl Seen {
    fn form_has_credential(&self) -> bool {
        self.element.credential() || self.form.iter().any(Field::credential)
    }

    /// Whether writing into it could fill a credential field or answer a bot check.
    fn credential_or_unknown(&self) -> bool {
        self.element.credential() || self.opaque || self.in_challenge()
    }

    fn in_challenge(&self) -> bool {
        self.challenge || self.addresses.iter().any(|address| challenge_url(address))
    }

    /// What an approval was given for: a change in any of it voids the approval.
    pub(crate) fn fingerprint(&self) -> String {
        format!(
            "{:?}",
            (
                &self.element.tag,
                &self.element.attrs,
                &self.element.label,
                &self.text,
                &self.form_submit,
                &self.addresses,
                &self.path,
            )
        )
    }
}

/// What is decided about an action on an element.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Verdict {
    pub refuse: Option<String>,
    /// Why it must be asked about every time.
    pub consequential: Option<String>,
}

fn refuse(why: &str) -> Verdict {
    Verdict {
        refuse: Some(format!("{why} {HANDOFF_HINT}")),
        consequential: None,
    }
}

/// Said when the focus moved on to a field an agent may not fill; what came before it was typed.
const MOVED_ONTO_CREDENTIAL: &str = "Stopped: the focus moved to a password, one-time code, card, \
    CVC, IBAN or SSN field, a bot check or a frame that cannot be read. An agent may not put \
    anything there. What came before was typed.";

/// What the keys an action presses can do.
#[derive(Default)]
struct Keys {
    /// Puts characters (or the clipboard) into the focused field.
    writes: bool,
    /// Enter or Space, which activate a control or submit a form.
    activates: bool,
    /// Tab followed by a write, or by an activation: they land on an element not judged.
    writes_elsewhere: bool,
    activates_elsewhere: bool,
}

impl Keys {
    fn press(&mut self, moved: &mut bool, tab: bool, writes: bool, activates: bool) {
        self.writes |= writes;
        self.activates |= activates;
        self.writes_elsewhere |= writes && *moved;
        self.activates_elsewhere |= activates && *moved;
        *moved |= tab;
    }

    fn of(action: &Action) -> Keys {
        let mut keys = Keys::default();
        let mut moved = false;
        match action {
            Action::Type { text, submit, .. } => {
                for c in text.chars() {
                    keys.press(
                        &mut moved,
                        c == '\t',
                        !matches!(c, '\t' | '\n' | '\r'),
                        matches!(c, '\n' | '\r' | ' '),
                    );
                }
                if *submit {
                    keys.press(&mut moved, false, false, true);
                }
            }
            Action::Key { chords, repeat } => {
                for _ in 0..(*repeat).min(2) {
                    for chord in chords {
                        let name = chord.name();
                        keys.press(
                            &mut moved,
                            name == "Tab",
                            chord.writes(),
                            name == "Enter" || name == " ",
                        );
                    }
                }
            }
            _ => {}
        }
        keys
    }
}

/// Judges `action` on the element it lands on.
pub(crate) fn judge(action: &Action, seen: &Seen) -> Verdict {
    if !matches!(
        action,
        Action::Click { .. }
            | Action::Drag { .. }
            | Action::Type { .. }
            | Action::Key { .. }
            | Action::FormInput { .. }
    ) {
        return Verdict::default();
    }
    if seen.in_challenge() {
        return refuse("This is a CAPTCHA or bot check, which an agent may not act on.");
    }
    let keys = Keys::of(action);
    let sets = matches!(action, Action::FormInput { .. });
    if ((keys.writes || sets) && seen.element.credential())
        || (keys.writes_elsewhere && seen.form_has_credential())
    {
        return refuse(
            "An agent may not put anything into a password, one-time code, card, CVC, IBAN or \
             SSN field.",
        );
    }
    let click = matches!(action, Action::Click { .. } | Action::Drag { .. });
    let named = |text: &str| {
        lexicon(text).map(|word| format!("it looks like a consequential action ({word:?})"))
    };
    let mut why = None;
    if click || (sets && seen.checkable) {
        why = named(&seen.text);
    }
    if keys.activates {
        why = why
            .or_else(|| named(&seen.text))
            .or_else(|| named(&seen.form_submit));
    }
    if ((click && seen.submits) || keys.activates) && seen.form_has_credential() {
        why =
            why.or_else(|| Some("it submits a form holding a credential or payment field".into()));
    }
    if keys.activates_elsewhere {
        why = why.or_else(|| Some("it moves the focus and then presses a key there".into()));
    }
    if seen.opaque {
        why = why.or_else(|| Some("it acts inside a frame that cannot be read".into()));
    }
    Verdict {
        refuse: None,
        consequential: why,
    }
}

/// Describes `this` (a ref's element), the element at `at.point`, or the focused one.
const DESCRIBE: &str = r##"function(at) {
  const inner = (e, x, y) => {
    while (e) {
      let next = null;
      if (e.shadowRoot) {
        next = x === null ? e.shadowRoot.activeElement : e.shadowRoot.elementFromPoint(x, y);
      } else if (/^I?FRAME$/.test(e.tagName) && e.contentDocument) {
        const box = e.getBoundingClientRect();
        if (x !== null) { x -= box.left; y -= box.top; }
        const doc = e.contentDocument;
        next = x === null ? doc.activeElement : doc.elementFromPoint(x, y);
      }
      if (!next || next === e) break;
      e = next;
    }
    return e;
  };
  let el = this;
  if (at && at.point) el = inner(document.elementFromPoint(at.point[0], at.point[1]), at.point[0], at.point[1]);
  else if (at && at.focused) el = inner(document.activeElement, null, null);
  if (!el) return null;
  if (el.nodeType !== 1) el = el.parentElement;
  if (!el) return null;
  const cut = (t) => String(t || "").slice(0, 200);
  const field = (e) => ({
    tag: e.tagName.toLowerCase(),
    attrs: ["type", "autocomplete", "name", "id", "aria-label", "placeholder"]
      .filter((n) => e.hasAttribute(n)).map((n) => [n, cut(e.getAttribute(n))]),
    role: e.getAttribute("role") || (e.isContentEditable ? "textbox" : ""),
    label: cut((e.labels && e.labels[0] && e.labels[0].innerText)
      || (e.getAttribute("aria-labelledby") || "").split(" ")
        .map((i) => (e.ownerDocument.getElementById(i) || {}).textContent || "").join(" ").trim()),
  });
  const buttons = "input[type=submit],input[type=button],input[type=image],input[type=reset]";
  const control = el.closest("button,a[href],[role=button],[role=link],[role=menuitem],summary,label,[onclick]," + buttons);
  const target = control || el;
  const said = (e, own) => [
    e.matches(buttons) ? e.value : "",
    e.getAttribute("aria-label"), e.getAttribute("title"), e.getAttribute("alt"),
    own ? e.innerText : "",
    Array.from(e.labels || []).map((l) => l.innerText).join(" "),
  ].map(cut).join(" ").trim();
  const form = el.form || el.closest("form");
  const fields = form ? Array.from(form.elements).slice(0, 100) : [];
  const submitters = fields.filter((e) => e.matches("button:not([type=button]):not([type=reset]),input[type=submit],input[type=image]"));
  const addresses = [];
  if (/^I?FRAME$/.test(el.tagName)) addresses.push(el.src);
  for (let w = el.ownerDocument.defaultView; w; w = w === w.parent ? null : w.parent) {
    try { addresses.push(w.location.href); } catch (_) { break; }
  }
  const path = [];
  for (let e = el; e && path.length < 40; e = e.parentElement || (e.getRootNode && e.getRootNode().host)) {
    path.push(e.tagName + ":" + Array.prototype.indexOf.call((e.parentNode || {}).children || [], e));
  }
  let readable = true;
  if (/^I?FRAME$/.test(el.tagName)) readable = !!el.contentDocument;
  return {
    element: field(el),
    text: said(target, !!control || (el.innerText || "").length <= 80),
    form: fields.map(field),
    form_submit: submitters.map((e) => said(e, true)).join(" "),
    submits: !!form && submitters.some((e) => e === target),
    checkable: el.type === "checkbox" || el.type === "radio",
    opaque: !readable,
    addresses,
    challenge: !!el.closest(".g-recaptcha,.h-captcha,.cf-turnstile")
      || !!el.ownerDocument.querySelector("#challenge-running,#challenge-stage,#challenge-form"),
    path: path.join(">"),
  };
}"##;

impl Browser {
    /// The element `action` lands on; `None` for an action that lands on nothing to judge.
    pub(crate) async fn seen_by(&mut self, action: &Action) -> Result<Option<Seen>, String> {
        let at = match action {
            Action::Click { at, .. } => Some(at),
            Action::Drag { to, .. } => Some(to),
            Action::Type { into, .. } => {
                return match into {
                    Some(reference) => self.seen_at_ref(reference).await,
                    None => self.seen_in_page(json!({"focused": true})).await,
                };
            }
            Action::Key { .. } => return self.seen_in_page(json!({"focused": true})).await,
            Action::FormInput { reference, .. } => return self.seen_at_ref(reference).await,
            _ => None,
        };
        match at {
            Some(Spot::Ref(reference)) => self.seen_at_ref(reference).await,
            Some(Spot::At(x, y)) => {
                let scale = self.window().await?.scale();
                self.seen_in_page(json!({"point": [x / scale, y / scale]}))
                    .await
            }
            None => Ok(None),
        }
    }

    /// Refuses an agent's write once a key it sent may have moved the focus: the element that
    /// takes it was not the one judged.
    pub(crate) async fn check_moved_focus(&mut self) -> Result<(), String> {
        match self.seen_in_page(json!({"focused": true})).await? {
            Some(seen) if seen.credential_or_unknown() => Err(MOVED_ONTO_CREDENTIAL.into()),
            _ => Ok(()),
        }
    }

    async fn seen_at_ref(&mut self, reference: &str) -> Result<Option<Seen>, String> {
        let backend = self.node_of(reference).await?;
        let value = self.on_element(backend, DESCRIBE, Value::Null).await?;
        Ok(parsed(value))
    }

    async fn seen_in_page(&mut self, at: Value) -> Result<Option<Seen>, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        let frame = tree["frameTree"]["frame"]["id"]
            .as_str()
            .ok_or("the browser did not say which frame the tab shows")?
            .to_string();
        let world = self
            .call(
                "Page.createIsolatedWorld",
                json!({"frameId": frame, "worldName": "imperium", "grantUniveralAccess": false}),
            )
            .await?;
        let reply = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": format!("({DESCRIBE}).call(null, {at})"),
                    "contextId": world["executionContextId"],
                    "returnByValue": true,
                }),
            )
            .await?;
        if reply.get("exceptionDetails").is_some() {
            return Err("the page could not be inspected".into());
        }
        Ok(parsed(reply["result"]["value"].clone()))
    }
}

fn parsed(value: Value) -> Option<Seen> {
    value
        .is_object()
        .then(|| serde_json::from_value(value).ok())
        .flatten()
}

/// The approval line's note about why this call is asked every time.
pub(crate) fn note(why: &str) -> String {
    format!(" [asked every time: {}]", flatten(why))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::input::InputArgs;

    fn action(name: &str, args: Value) -> Action {
        let args: InputArgs = serde_json::from_value(args).unwrap();
        Action::parse(name, &args).unwrap()
    }

    fn seen(value: Value) -> Seen {
        parsed(value).unwrap()
    }

    fn field(attrs: &[(&str, &str)]) -> Value {
        json!({"tag": "input", "attrs": attrs, "role": "", "label": ""})
    }

    #[test]
    fn credential_fields_refuse_typing_form_input_and_keys() {
        let kinds = [
            ("type", "password"),
            ("autocomplete", "one-time-code"),
            ("autocomplete", "cc-number"),
            ("name", "cvc"),
            ("name", "iban"),
            ("name", "ssn"),
        ];
        let calls = [
            action("browser_type", json!({"text": "x"})),
            action("browser_form_input", json!({"ref": "ref_1", "value": "x"})),
            action("browser_key", json!({"keys": "a"})),
        ];
        for kind in kinds {
            let secret = seen(json!({"element": field(&[kind])}));
            let plain = seen(json!({"element": field(&[("name", "city")])}));
            for call in &calls {
                let why = judge(call, &secret).refuse.unwrap();
                assert!(why.contains("browser_handoff"), "{why}");
                assert_eq!(judge(call, &plain), Verdict::default(), "{kind:?}");
            }
        }
        // Tabbing from a plain box into the password is refused too.
        let beside = seen(json!({
            "element": field(&[("name", "user")]),
            "form": [field(&[("type", "password")])],
        }));
        let tabbed = action("browser_type", json!({"text": "me\tsecret"}));
        assert!(judge(&tabbed, &beside).refuse.is_some());
    }

    #[test]
    fn challenges_refuse_clicks_typing_and_keys() {
        let framed = seen(json!({
            "addresses": ["https://www.google.com/recaptcha/api2/anchor"]
        }));
        let plain = seen(json!({"addresses": ["https://example.com/recaptcha"]}));
        for call in [
            action("browser_click", json!({"x": 1, "y": 1})),
            action("browser_type", json!({"text": "x"})),
            action("browser_key", json!({"keys": "Enter"})),
        ] {
            assert!(judge(&call, &framed).refuse.is_some());
            assert!(judge(&call, &plain).refuse.is_none());
        }
        for address in [
            "https://newassets.hcaptcha.com/x",
            "https://challenges.cloudflare.com/turnstile/v0",
            "https://client-api.arkoselabs.com/fc",
        ] {
            assert!(challenge_url(address), "{address}");
        }
        assert!(!challenge_url("https://nothcaptcha.com/"));
    }

    #[test]
    fn each_lexicon_action_asks_by_click_and_by_enter() {
        let click = action("browser_click", json!({"ref": "ref_1"}));
        let enter = action("browser_key", json!({"keys": "Enter"}));
        for word in WORDS
            .iter()
            .map(ToString::to_string)
            .chain(PAIRS.iter().map(|(a, b)| format!("{a} {b}")))
        {
            let button = seen(json!({"text": format!("{word} now")}));
            let search = seen(json!({"form_submit": word}));
            assert!(judge(&click, &button).consequential.is_some(), "{word}");
            assert!(judge(&enter, &search).consequential.is_some(), "{word}");
        }
        let plain = seen(json!({"text": "Next page of the sender list", "form_submit": "Go"}));
        assert_eq!(judge(&click, &plain), Verdict::default());
        assert_eq!(judge(&enter, &plain), Verdict::default());
        let login = seen(json!({
            "text": "Log in", "submits": true, "form": [field(&[("type", "password")])]
        }));
        assert!(judge(&click, &login).consequential.is_some());
    }
}
