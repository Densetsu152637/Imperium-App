//! Setting a form field's value: typed over for text, clicked for a checkbox, and set by a
//! script in the browser's own isolated world for a select, a slider or a date.

use serde_json::{Value, json};

use super::MAX_TYPED;
use super::action::{Button, Spot};
use crate::browser::Browser;
use crate::browser::escaped;

impl Browser {
    /// Sets a field to `value`: text typed into it (after selecting what it held), a checkbox
    /// clicked to the state asked for, a select's option chosen, and the fields typing does not
    /// fit (a slider, a date) set with their `input` and `change` events fired.
    pub(super) async fn form_input(
        &mut self,
        reference: &str,
        value: &Value,
    ) -> Result<(), String> {
        let backend = self.node_of(reference).await?;
        self.reveal(reference, backend).await?;
        let kind = self.on_element(backend, KIND, Value::Null).await?;
        let kind = kind.as_str().unwrap_or_default().to_string();
        let name = escaped(reference);
        match kind.as_str() {
            "text" => {
                let text = match value {
                    Value::String(text) => text.clone(),
                    Value::Number(number) => number.to_string(),
                    _ => {
                        return Err(format!("{name} takes text: give value as a string"));
                    }
                };
                if text.chars().count() > MAX_TYPED {
                    return Err(format!("set at most {MAX_TYPED} characters in one call"));
                }
                self.on_element(backend, SELECT_CONTENTS, Value::Null)
                    .await?;
                if text.is_empty() {
                    self.press_keys("Delete", 1).await
                } else {
                    self.call("Input.insertText", json!({"text": text}))
                        .await
                        .map(|_| ())
                }
            }
            "checkbox" | "radio" => {
                let want = match value {
                    Value::Bool(want) => *want,
                    Value::String(text) if text == "true" => true,
                    Value::String(text) if text == "false" => false,
                    _ => return Err(format!("{name} is a {kind}: give value true or false")),
                };
                let now = self.on_element(backend, CHECKED, Value::Null).await?;
                if now.as_bool() == Some(want) {
                    return Ok(());
                }
                if kind == "radio" && !want {
                    return Err(format!(
                        "{name} is a radio button, which cannot be unchecked: check another one \
                         of its group"
                    ));
                }
                let point = self.locate(&Spot::Ref(reference.to_string())).await?;
                self.click_at(point, Button::Left, 1).await?;
                let after = self.on_element(backend, CHECKED, Value::Null).await?;
                if after.as_bool() == Some(want) {
                    Ok(())
                } else {
                    Err(format!("{name} did not change when clicked"))
                }
            }
            "select" => {
                let text = value_text(value);
                let outcome = self.on_element(backend, CHOOSE, json!(text)).await?;
                match outcome.as_str() {
                    Some("ok") => Ok(()),
                    Some("disabled") => Err(format!("that option of {name} is disabled")),
                    _ => Err(format!(
                        "no option of {name} has that value or label; read it with \
                         browser_read_page (ref {name}) to see its options"
                    )),
                }
            }
            "value" => {
                let text = value_text(value);
                let outcome = self.on_element(backend, SET_VALUE, json!(text)).await?;
                if outcome.as_str() == Some("ok") {
                    Ok(())
                } else {
                    Err(format!("{name} did not accept that value"))
                }
            }
            "disabled" => Err(format!("{name} is disabled")),
            "readonly" => Err(format!("{name} is read-only")),
            _ => Err(format!(
                "{name} is not a field that takes a value: use browser_click for buttons and \
                 links"
            )),
        }
    }

    /// Calls `function` with the element as `this` in the browser's own isolated world (the
    /// page's scripts and prototypes are not there), and returns its value.
    pub(in crate::browser) async fn on_element(
        &mut self,
        backend: i64,
        function: &str,
        argument: Value,
    ) -> Result<Value, String> {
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
        let context = world["executionContextId"]
            .as_i64()
            .ok_or("the browser made no world to run the script in")?;
        let node = self
            .call(
                "DOM.resolveNode",
                json!({"backendNodeId": backend, "executionContextId": context}),
            )
            .await
            .map_err(|_| {
                "the element is not on the page any more; read the page again".to_string()
            })?;
        let object = node["object"]["objectId"]
            .as_str()
            .ok_or("the element is not on the page any more; read the page again")?
            .to_string();
        let reply = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object,
                    "functionDeclaration": function,
                    "arguments": [{"value": argument}],
                    "returnByValue": true,
                }),
            )
            .await?;
        let _ = self
            .call("Runtime.releaseObject", json!({"objectId": object}))
            .await;
        if reply.get("exceptionDetails").is_some() {
            return Err("the page script failed".into());
        }
        Ok(reply["result"]["value"].clone())
    }
}

/// The text of a value that is a string, number or boolean.
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// What kind of field the element is.
const KIND: &str = "function () {
  const tag = this.localName || '';
  if (this.disabled) return 'disabled';
  if (tag === 'select') return 'select';
  if (tag === 'textarea') return this.readOnly ? 'readonly' : 'text';
  if (tag === 'input') {
    const type = (this.type || 'text').toLowerCase();
    if (type === 'checkbox' || type === 'radio') return type;
    if (['text', 'search', 'email', 'url', 'tel', 'number', 'password'].includes(type)) {
      return this.readOnly ? 'readonly' : 'text';
    }
    if (['range', 'color', 'date', 'time', 'datetime-local', 'month', 'week'].includes(type)) {
      return 'value';
    }
    return 'other';
  }
  return this.isContentEditable ? 'text' : 'other';
}";

/// Focuses the element and selects what it holds, so typing replaces it.
const SELECT_CONTENTS: &str = "function () {
  this.focus();
  if (typeof this.select === 'function') { this.select(); return; }
  const range = document.createRange();
  range.selectNodeContents(this);
  const selection = getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
}";

const CHECKED: &str = "function () { return this.checked === true; }";

/// Chooses the option whose value, label or text is the argument.
const CHOOSE: &str = "function (wanted) {
  const options = Array.from(this.options);
  const fold = (text) => String(text).trim().toLowerCase();
  const option = options.find((o) => o.value === wanted)
    || options.find((o) => o.label.trim() === wanted)
    || options.find((o) => fold(o.text) === fold(wanted));
  if (!option) return 'none';
  if (option.disabled) return 'disabled';
  for (const other of options) other.selected = other === option;
  this.dispatchEvent(new Event('input', {bubbles: true}));
  this.dispatchEvent(new Event('change', {bubbles: true}));
  return 'ok';
}";

/// Sets a value the keyboard does not type (a slider, a date) and fires its events.
const SET_VALUE: &str = "function (wanted) {
  this.value = wanted;
  if (this.value !== String(wanted)) return 'rejected';
  this.dispatchEvent(new Event('input', {bubbles: true}));
  this.dispatchEvent(new Event('change', {bubbles: true}));
  return 'ok';
}";
