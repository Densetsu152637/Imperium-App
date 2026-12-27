//! Input to the page: clicks, hovering, dragging, wheel scrolling, typing, key chords and form
//! values, all as the browser's own input events (`Input.dispatchMouseEvent` and
//! `Input.dispatchKeyEvent`), so a page sees what it would see from a person: pointer and mouse
//! events in order, focus, `isTrusted` events, hover styles.
//!
//! An element is named by the ref a read gave it (`ref_12`), which is resolved to the point the
//! element is drawn at, or by a point of the viewport (`x` and `y`, in pixels of the image
//! `browser_screenshot` makes of it, which are CSS pixels unless the window is larger than an
//! image may be; see [`super::shot`]). There are no CSS selectors: a selector is page-controlled script input, and
//! an agent that has read the page does not need one.
//!
//! - [`keys`]: the key table and chords. It serves the agent's `browser_key` and
//!   `browser_type` and the user's keys in the Browser panel (`session.browser_act`), so the two
//!   press the same keys, and it turns typed text into the keys it presses.
//! - [`action`]: a tool's arguments checked into an [`Action`].
//! - [`summary`]: what the approval of an action says (every key it presses) and whether it
//!   asks.
//! - [`run`] and [`form`]: doing it in the browser.

mod action;
mod form;
mod keys;
mod run;
mod summary;

pub(crate) use action::{Action, InputArgs, Spot};

/// The most characters one `browser_type` call types.
const MAX_TYPED: usize = 4_096;
/// The most chords one `browser_key` call presses, before `repeat`.
const MAX_CHORDS: usize = 50;
/// The most times `browser_key` repeats its chords.
const MAX_REPEAT: u32 = 100;
/// The longest `browser_wait`, in seconds.
const MAX_WAIT: f64 = 30.0;
/// How far one wheel tick scrolls, in CSS pixels.
const WHEEL_TICK: f64 = 100.0;
/// The most wheel ticks one `browser_scroll` call turns.
const MAX_TICKS: f64 = 50.0;
/// How many moves a drag takes between its press and its release.
const DRAG_STEPS: u32 = 8;
/// The smallest area, in square pixels, an element needs on screen to be clicked.
const MIN_AREA: f64 = 1.0;

const ALT: u32 = 1;
const CTRL: u32 = 2;
const META: u32 = 4;
const SHIFT: u32 = 8;

/// What `selector` was, and what to pass instead.
const NO_SELECTOR: &str = "browser tools no longer take a selector: name the element with ref \
(from browser_read_page or browser_find) or with x and y (a point of the viewport, in pixels of \
browser_screenshot's image)";
