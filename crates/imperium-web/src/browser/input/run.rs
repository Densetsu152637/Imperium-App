//! Doing an input action in the browser: the pointer, the wheel and the keyboard as the
//! browser's own input events.

use crate::browser::pane::{MousePhase, PaneInput};
use std::time::Duration;

use serde_json::{Value, json};

use super::action::{Action, Button, Spot};
use super::keys::{Chord, Stroke, modifier_key, plain, strokes};
use super::{ALT, CTRL, DRAG_STEPS, MAX_TYPED, META, MIN_AREA, SHIFT};
use crate::browser::Browser;
use crate::browser::escaped;

/// The pointer's place, as one number pair to move to.
type Point = (f64, f64);

impl Browser {
    /// Does an input action on the active tab and says what happened.
    pub(crate) async fn input(&mut self, action: &Action) -> Result<String, String> {
        match action {
            Action::Click { at, button, clicks } => self.click_spot(at, *button, *clicks).await,
            Action::Hover { at } => self.hover(at).await,
            Action::Drag { from, to } => self.drag(from, to).await,
            Action::Scroll {
                at,
                dx,
                dy,
                ticks,
                direction,
            } => {
                self.wheel(at.as_ref(), (*dx, *dy)).await?;
                let place = self.scroll_place().await;
                Ok(format!("Scrolled {direction} {ticks} ticks.{place}"))
            }
            Action::ScrollTo { reference } => {
                let backend = self.node_of(reference).await?;
                self.reveal(reference, backend).await?;
                self.wait_for_scroll(None).await;
                let place = self.scroll_place().await;
                Ok(format!("Scrolled {} into view.{place}", escaped(reference)))
            }
            Action::Type { text, into, submit } => {
                self.type_and_submit(text, into.as_deref(), *submit).await
            }
            Action::Key { chords, repeat } => self.press_chords(chords, *repeat).await,
            Action::FormInput { reference, value } => {
                self.form_input(reference, value).await?;
                self.settle().await;
                Ok(format!("Set {}.", escaped(reference)))
            }
            Action::Wait { seconds } => {
                tokio::time::sleep(Duration::from_secs_f64(*seconds)).await;
                let _ = self.wait_until_loaded().await;
                Ok(format!("Waited {seconds} seconds."))
            }
        }
    }

    async fn click_spot(
        &mut self,
        at: &Spot,
        button: Button,
        clicks: u32,
    ) -> Result<String, String> {
        let point = self.locate(at).await?;
        let shown = self.in_screenshot(point).await?;
        self.click_at(point, button, clicks).await?;
        self.settle().await;
        Ok(format!(
            "Clicked {} at ({}, {}).",
            at.label(),
            shown.0.round(),
            shown.1.round()
        ))
    }

    async fn hover(&mut self, at: &Spot) -> Result<String, String> {
        let point = self.locate(at).await?;
        let shown = self.in_screenshot(point).await?;
        self.mouse("mouseMoved", point, None, 0, 0).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok(format!(
            "Hovered over {} at ({}, {}).",
            at.label(),
            shown.0.round(),
            shown.1.round()
        ))
    }

    async fn drag(&mut self, from: &Spot, to: &Spot) -> Result<String, String> {
        let start = self.locate(from).await?;
        // Scrolling to the end can move the start; the end is placed after the press.
        self.mouse("mouseMoved", start, None, 0, 0).await?;
        self.mouse("mousePressed", start, Some(Button::Left), 1, 1)
            .await?;
        let end = match self.locate(to).await {
            Ok(end) => end,
            Err(error) => {
                // Never leave the button held.
                let _ = self
                    .mouse("mouseReleased", start, Some(Button::Left), 0, 1)
                    .await;
                return Err(error);
            }
        };
        for step in 1..=DRAG_STEPS {
            let fraction = f64::from(step) / f64::from(DRAG_STEPS);
            let point = (
                start.0 + (end.0 - start.0) * fraction,
                start.1 + (end.1 - start.1) * fraction,
            );
            self.mouse("mouseMoved", point, Some(Button::Left), 1, 0)
                .await?;
        }
        self.mouse("mouseReleased", end, Some(Button::Left), 0, 1)
            .await?;
        self.settle().await;
        Ok(format!("Dragged from {} to {}.", from.label(), to.label()))
    }

    /// Turns the wheel by `delta` pixels over `at` (the middle of the viewport by default) and
    /// waits for the page to stop scrolling.
    async fn wheel(&mut self, at: Option<&Spot>, delta: (f64, f64)) -> Result<(), String> {
        let point = match at {
            Some(at) => self.locate(at).await?,
            None => {
                let (width, height) = self.viewport_size().await?;
                (width / 2.0, height / 2.0)
            }
        };
        self.mouse("mouseMoved", point, None, 0, 0).await?;
        let before = self.scroll_position().await;
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel", "x": point.0, "y": point.1,
                "deltaX": delta.0, "deltaY": delta.1,
            }),
        )
        .await?;
        self.wait_for_scroll(before).await;
        Ok(())
    }

    async fn type_and_submit(
        &mut self,
        text: &str,
        into: Option<&str>,
        submit: bool,
    ) -> Result<String, String> {
        if let Some(reference) = into {
            self.focus(reference).await?;
        }
        self.type_strokes(text, true).await?;
        if submit {
            self.press(&plain("enter")).await?;
        }
        self.settle().await;
        Ok(format!(
            "Typed {} characters{}.",
            text.chars().count(),
            if submit { " and pressed Enter" } else { "" }
        ))
    }

    async fn press_chords(&mut self, chords: &[Chord], repeat: u32) -> Result<String, String> {
        let mut moved = false;
        for _ in 0..repeat {
            for chord in chords {
                if moved && chord.writes() {
                    self.check_moved_focus().await?;
                    moved = false;
                }
                self.press(chord).await?;
                moved |= matches!(chord.name(), "Tab" | "Enter");
            }
        }
        self.settle().await;
        Ok(format!(
            "Pressed {} key{}{}.",
            chords.len(),
            if chords.len() == 1 { "" } else { "s" },
            if repeat > 1 {
                format!(" {repeat} times")
            } else {
                String::new()
            }
        ))
    }

    /// Lets what an input started (a navigation, a script) take a moment, then waits for the
    /// page to load.
    pub(super) async fn settle(&mut self) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = self.wait_until_loaded().await;
    }

    /// The visible part of the page in CSS pixels, as (width, height).
    pub(super) async fn viewport_size(&mut self) -> Result<(f64, f64), String> {
        let metrics = self.call("Page.getLayoutMetrics", json!({})).await?;
        let view = if metrics["cssVisualViewport"].is_object() {
            &metrics["cssVisualViewport"]
        } else {
            &metrics["visualViewport"]
        };
        let width = view["clientWidth"].as_f64().unwrap_or(0.0);
        let height = view["clientHeight"].as_f64().unwrap_or(0.0);
        if width <= 0.0 || height <= 0.0 {
            return Err("the browser reported no visible page".into());
        }
        Ok((width, height))
    }

    /// The DOM node a ref stands for, if the tab still shows the page it was made on.
    pub(in crate::browser) async fn node_of(&mut self, reference: &str) -> Result<i64, String> {
        let loader = self.loader().await?;
        self.refs_mut().resolve(reference, &loader)
    }

    /// Scrolls the element into view if it is not.
    pub(super) async fn reveal(&mut self, reference: &str, backend: i64) -> Result<(), String> {
        self.call(
            "DOM.scrollIntoViewIfNeeded",
            json!({"backendNodeId": backend}),
        )
        .await
        .map(|_| ())
        .map_err(|_| {
            format!(
                "{} is not on the page any more or has nothing to show; read the page again \
                     with browser_read_page",
                escaped(reference)
            )
        })
    }

    /// A point of the page as the agent names points: in the pixels of a screenshot.
    async fn in_screenshot(&mut self, point: Point) -> Result<Point, String> {
        let scale = self.window().await?.scale();
        Ok((point.0 * scale, point.1 * scale))
    }

    /// The point to click for a spot, in CSS pixels: for a ref, the centre of the part of the
    /// element that is in the viewport (scrolling it into view first); for a point, the place on
    /// the page that pixel of a screenshot shows, which must be in the viewport.
    pub(super) async fn locate(&mut self, spot: &Spot) -> Result<Point, String> {
        let (width, height) = self.viewport_size().await?;
        match spot {
            Spot::At(x, y) => {
                let scale = self.window().await?.scale();
                let point = (x / scale, y / scale);
                if point.0 >= width || point.1 >= height {
                    return Err(format!(
                        "({}, {}) is outside the viewport, which is {} by {} pixels; scroll first",
                        x.round(),
                        y.round(),
                        (width * scale).round(),
                        (height * scale).round()
                    ));
                }
                Ok(point)
            }
            Spot::Ref(reference) => {
                let backend = self.node_of(reference).await?;
                self.reveal(reference, backend).await?;
                let quads = self
                    .call("DOM.getContentQuads", json!({"backendNodeId": backend}))
                    .await
                    .map_err(|_| {
                        format!(
                            "{} has no box on the page; read the page again",
                            escaped(reference)
                        )
                    })?;
                // Scrolling may have changed what is visible.
                let (width, height) = self.viewport_size().await.unwrap_or((width, height));
                centre_in_view(&quads, width, height).ok_or_else(|| {
                    format!(
                        "{} is not visible: it has no part inside the viewport (it may be hidden, \
                         covered by size 0, or off the page); read the page again",
                        escaped(reference)
                    )
                })
            }
        }
    }

    /// One mouse event. `button` is the one the event is about; `held` the bit set of buttons
    /// down during it.
    async fn mouse(
        &mut self,
        kind: &str,
        point: Point,
        button: Option<Button>,
        held: u32,
        clicks: u32,
    ) -> Result<(), String> {
        let mut params = json!({
            "type": kind, "x": point.0, "y": point.1, "buttons": held,
            "button": button.map_or("none", Button::name),
        });
        if clicks > 0 {
            params["clickCount"] = json!(clicks);
        }
        self.call("Input.dispatchMouseEvent", params)
            .await
            .map(|_| ())
    }

    /// Moves the pointer to `point` and clicks `clicks` times in a row (a double click is two
    /// presses with click counts 1 and 2).
    pub(super) async fn click_at(
        &mut self,
        point: Point,
        button: Button,
        clicks: u32,
    ) -> Result<(), String> {
        self.mouse("mouseMoved", point, None, 0, 0).await?;
        for count in 1..=clicks {
            self.mouse("mousePressed", point, Some(button), button.bit(), count)
                .await?;
            self.mouse("mouseReleased", point, Some(button), 0, count)
                .await?;
        }
        Ok(())
    }

    /// A left click at a fraction of the visible page (the Browser panel's click).
    /// The pane's mouse and size: what `click_fraction` cannot say (a drag, the page's size).
    pub(crate) async fn pane_input(&mut self, input: PaneInput) -> Result<(), String> {
        match input {
            PaneInput::Mouse { phase, x, y } => {
                let (width, height) = self.viewport_size().await?;
                let (kind, buttons) = match phase {
                    MousePhase::Down => ("mousePressed", 1),
                    MousePhase::Move => ("mouseMoved", 1),
                    MousePhase::Up => ("mouseReleased", 0),
                };
                let params = json!({
                    "type": kind,
                    "x": x.clamp(0.0, 1.0) * width,
                    "y": y.clamp(0.0, 1.0) * height,
                    "button": "left",
                    "buttons": buttons,
                    "clickCount": 1,
                });
                self.call("Input.dispatchMouseEvent", params).await?;
            }
            PaneInput::Resize { width, height } => {
                let params = json!({
                    "width": width.clamp(320, 1920),
                    "height": height.clamp(240, 1200),
                    "deviceScaleFactor": 1,
                    "mobile": false,
                });
                self.call("Emulation.setDeviceMetricsOverride", params)
                    .await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn click_fraction(&mut self, x: f64, y: f64) -> Result<(), String> {
        let (width, height) = self.viewport_size().await?;
        let point = (x.clamp(0.0, 1.0) * width, y.clamp(0.0, 1.0) * height);
        self.click_at(point, Button::Left, 1).await
    }

    /// Focuses the element a ref names, scrolled into view.
    async fn focus(&mut self, reference: &str) -> Result<(), String> {
        let backend = self.node_of(reference).await?;
        self.reveal(reference, backend).await?;
        self.call("DOM.focus", json!({"backendNodeId": backend}))
            .await
            .map(|_| ())
            .map_err(|_| {
                format!(
                    "{} cannot take the keyboard focus; click it instead",
                    escaped(reference)
                )
            })
    }

    /// Presses one chord: its modifiers down, the key down and up, the modifiers up.
    async fn press(&mut self, chord: &Chord) -> Result<(), String> {
        let bits: Vec<u32> = [CTRL, ALT, SHIFT, META]
            .into_iter()
            .filter(|bit| chord.modifiers & bit != 0)
            .collect();
        let mut held = 0;
        for bit in &bits {
            held |= bit;
            let (key, code, virtual_key) = modifier_key(*bit);
            self.key_event("rawKeyDown", key, code, virtual_key, held, "", false)
                .await?;
        }
        let key = &chord.key;
        // Ctrl, alt and meta make a key a command, not text.
        let types = !key.text.is_empty() && chord.modifiers & (CTRL | ALT | META) == 0;
        let select_all = chord.modifiers & (CTRL | META) != 0 && key.key == "a";
        self.key_event(
            if types { "keyDown" } else { "rawKeyDown" },
            &key.key,
            &key.code,
            key.virtual_key,
            chord.modifiers,
            if types { &key.text } else { "" },
            select_all,
        )
        .await?;
        self.key_event(
            "keyUp",
            &key.key,
            &key.code,
            key.virtual_key,
            chord.modifiers,
            "",
            false,
        )
        .await?;
        for bit in bits.iter().rev() {
            held &= !bit;
            let (key, code, virtual_key) = modifier_key(*bit);
            self.key_event("keyUp", key, code, virtual_key, held, "", false)
                .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn key_event(
        &mut self,
        kind: &str,
        key: &str,
        code: &str,
        virtual_key: u32,
        modifiers: u32,
        text: &str,
        select_all: bool,
    ) -> Result<(), String> {
        let mut params = json!({
            "type": kind, "key": key, "code": code,
            "windowsVirtualKeyCode": virtual_key, "nativeVirtualKeyCode": virtual_key,
            "modifiers": modifiers,
        });
        if !text.is_empty() {
            params["text"] = json!(text);
            params["unmodifiedText"] = json!(text);
        }
        if select_all {
            params["commands"] = json!(["selectAll"]);
        }
        self.call("Input.dispatchKeyEvent", params)
            .await
            .map(|_| ())
    }

    /// Presses the chords `keys` names (space separated), `repeat` times.
    pub(crate) async fn press_keys(&mut self, keys: &str, repeat: u32) -> Result<(), String> {
        let chords = Chord::parse_all(keys).map_err(|_| {
            format!(
                "{} is not a key the browser can press",
                escaped(&keys.chars().take(40).collect::<String>())
            )
        })?;
        for _ in 0..repeat {
            for chord in &chords {
                self.press(chord).await?;
            }
        }
        Ok(())
    }

    /// Types text into the focused element, a key at a time: a line break presses Enter, a tab
    /// Tab, and a character the keyboard has no key for (anything outside US ASCII) is inserted
    /// as text (see [`strokes`], which the approval reads too).
    pub(crate) async fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.type_strokes(text, false).await
    }

    /// [`Self::type_text`]; with `agent`, each field a Tab or Enter moves on to is judged before
    /// it is written into. The user's own typing is not judged.
    async fn type_strokes(&mut self, text: &str, agent: bool) -> Result<(), String> {
        if text.chars().count() > MAX_TYPED {
            return Err(format!("type at most {MAX_TYPED} characters in one call"));
        }
        let mut moved = false;
        for stroke in strokes(text) {
            let writes = match &stroke {
                Stroke::Key(chord) => chord.writes(),
                Stroke::Insert(_) => true,
                Stroke::Enter | Stroke::Tab => false,
            };
            if agent && moved && writes {
                self.check_moved_focus().await?;
                moved = false;
            }
            moved |= matches!(stroke, Stroke::Enter | Stroke::Tab);
            match stroke {
                Stroke::Key(chord) => self.press(&chord).await?,
                Stroke::Enter => self.press(&plain("enter")).await?,
                Stroke::Tab => self.press(&plain("tab")).await?,
                Stroke::Insert(c) => {
                    self.call("Input.insertText", json!({"text": c.to_string()}))
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn scroll_position(&mut self) -> Option<String> {
        self.evaluate("JSON.stringify([scrollX, scrollY])")
            .await
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
    }

    /// A wheel event can be acknowledged before the compositor starts scrolling.
    /// Bound the wait even when the page is at its edge or a nested element scrolls.
    async fn wait_for_scroll(&mut self, before: Option<String>) {
        let mut previous = None;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let now = self.scroll_position().await;
            if scroll_settled(before.as_deref(), previous.as_deref(), now.as_deref()) {
                return;
            }
            previous = now;
        }
    }

    /// ` The page is at x, y of w by h.` for the end of a scroll's result.
    async fn scroll_place(&mut self) -> String {
        self.evaluate(
            "JSON.stringify([Math.round(scrollX), Math.round(scrollY), \
             document.documentElement.scrollWidth, document.documentElement.scrollHeight])",
        )
        .await
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .and_then(|text| serde_json::from_str::<[i64; 4]>(&text).ok())
        .map(|[x, y, width, height]| {
            format!(" The page is scrolled to x={x}, y={y} of {width} by {height} pixels.")
        })
        .unwrap_or_default()
    }

    /// Goes `step` entries through the tab's history and waits for the page.
    pub(crate) async fn navigate_history(&mut self, step: i64) -> Result<(), String> {
        if !self.go_in_history(step).await? {
            return Err(format!(
                "this tab has no {} page in its history",
                if step < 0 { "earlier" } else { "later" }
            ));
        }
        // The navigation may not have replaced the old document yet.
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.wait_until_loaded().await
    }
}

/// The centre of the largest part of any of the element's quads that is inside the viewport.
fn centre_in_view(quads: &Value, width: f64, height: f64) -> Option<Point> {
    quads["quads"]
        .as_array()?
        .iter()
        .filter_map(|quad| {
            let numbers: Vec<f64> = quad.as_array()?.iter().filter_map(Value::as_f64).collect();
            if numbers.len() != 8 {
                return None;
            }
            let xs = numbers.iter().step_by(2);
            let ys = numbers.iter().skip(1).step_by(2);
            let left = xs.clone().copied().fold(f64::INFINITY, f64::min).max(0.0);
            let right = xs.copied().fold(f64::NEG_INFINITY, f64::max).min(width);
            let top = ys.clone().copied().fold(f64::INFINITY, f64::min).max(0.0);
            let bottom = ys.copied().fold(f64::NEG_INFINITY, f64::max).min(height);
            let area = (right - left) * (bottom - top);
            (right > left && bottom > top && area >= MIN_AREA)
                .then_some((area, ((left + right) / 2.0, (top + bottom) / 2.0)))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, point)| point)
}

fn scroll_settled(before: Option<&str>, previous: Option<&str>, now: Option<&str>) -> bool {
    now.is_some() && now != before && now == previous
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_wheel_does_not_settle_at_its_starting_position() {
        let before = Some("[0,500]");
        let moving = Some("[0,250]");
        let end = Some("[0,0]");
        assert!(!scroll_settled(before, before, before));
        assert!(!scroll_settled(before, None, None));
        assert!(!scroll_settled(before, before, moving));
        assert!(!scroll_settled(before, moving, end));
        assert!(scroll_settled(before, end, end));
    }

    #[test]
    fn the_click_point_is_the_centre_of_what_is_in_the_viewport() {
        // A box of 100 by 40 at (200, 300).
        let quads = json!({"quads": [[200, 300, 300, 300, 300, 340, 200, 340]]});
        assert_eq!(centre_in_view(&quads, 1000.0, 800.0), Some((250.0, 320.0)));
        // Half of it below the fold: the visible half's centre.
        assert_eq!(centre_in_view(&quads, 1000.0, 320.0), Some((250.0, 310.0)));
        // None of it visible, or no area at all.
        assert_eq!(centre_in_view(&quads, 1000.0, 300.0), None);
        let flat = json!({"quads": [[10, 10, 50, 10, 50, 10, 10, 10]]});
        assert_eq!(centre_in_view(&flat, 100.0, 100.0), None);
        // The largest of an inline element's quads.
        let two = json!({"quads": [
            [0, 0, 10, 0, 10, 10, 0, 10], [0, 20, 100, 20, 100, 40, 0, 40]
        ]});
        assert_eq!(centre_in_view(&two, 200.0, 200.0), Some((50.0, 30.0)));
    }
}
