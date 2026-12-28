//! When pending culls are applied, and what replaces what was culled. Pure: the agent supplies
//! the sizes and how long the cache has been idle, so time comes from the caller's clock.

use std::time::Duration;

use serde_json::Value;

use super::{BODIES, Class, Signal};

/// The settings' defaults.
pub(crate) const CACHE_TTL: Duration = Duration::from_secs(300);
pub(crate) const PRESSURE: f64 = 0.6;
pub(crate) const LOW_WATER: f64 = 0.4;
pub(crate) const RATIO: f64 = 0.5;
/// Prices as fractions of the input price, when the model's metadata gives none.
pub(crate) const CACHE_READ: f64 = 0.1;
pub(crate) const CACHE_WRITE: f64 = 1.25;

/// What the next call would pay.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Cache {
    /// A hosted prompt cache with its read and write prices.
    Hosted { read: f64, write: f64 },
    /// A local slot; `lost` when the model was unloaded or the slot reassigned.
    Local { lost: bool },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Sizes {
    /// The effective window.
    pub(crate) window: u64,
    /// The live context.
    pub(crate) live: u64,
    /// Tokens the pending batch removes.
    pub(crate) saved: u64,
    /// Tokens from its earliest changed message to the end.
    pub(crate) rewritten: u64,
    /// The smallest batch worth a rewrite.
    pub(crate) min_batch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Point {
    ScopeClose,
    ColdCache,
    /// Apply until the live context is at the low-water mark.
    Pressure,
    Payback,
}

/// The pressure mark fires once, and again only after the context has been below it.
#[derive(Debug, Default)]
pub(crate) struct Pressure {
    fired: bool,
}

impl Pressure {
    /// The cull point of this call, if any. `calls_left` is the median calls per closed scope.
    pub(crate) fn point(
        &mut self,
        sizes: Sizes,
        cache: Cache,
        idle: Duration,
        scope_closed: bool,
        calls_left: u64,
    ) -> Option<Point> {
        let above = sizes.live as f64 >= PRESSURE * sizes.window as f64;
        let pressed = above && !self.fired;
        // A mark crossed with nothing to cull is not used up.
        self.fired = above && (self.fired || sizes.saved > 0);
        if sizes.saved == 0 {
            return None;
        }
        if scope_closed {
            return Some(Point::ScopeClose);
        }
        let cold = match cache {
            Cache::Hosted { .. } => idle > CACHE_TTL,
            Cache::Local { lost } => lost,
        };
        if cold {
            return Some(Point::ColdCache);
        }
        if pressed {
            return Some(Point::Pressure);
        }
        let saved = sizes.saved as f64;
        let pays = match cache {
            Cache::Hosted { read, write } => {
                saved * read * calls_left.clamp(3, 20) as f64
                    >= sizes.rewritten as f64 * (write - read)
            }
            Cache::Local { .. } => {
                sizes.saved >= sizes.min_batch && saved >= RATIO * sizes.rewritten as f64
            }
        };
        pays.then_some(Point::Payback)
    }
}

/// A key as a stub shows it: one short line that can neither close the stub nor open a block.
pub(crate) fn sanitise(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '[' | '<' => '(',
            ']' | '>' => ')',
            c if c.is_control()
                || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}') =>
            {
                ' '
            }
            c => c,
        })
        .take(120)
        .collect()
}

/// A `done_with` note as a stub carries it: one short line, written by the model, that can
/// neither close the stub nor open a block.
pub(crate) fn note_line(note: &str) -> String {
    // Replaced first: `clean_line` would turn angle brackets into look-alikes of their own.
    let plain = note.replace(['[', '<'], "(").replace([']', '>'], ")");
    crate::scope_eject::clean_line(&plain, 200)
}

/// The one line that replaces a culled result, computed by code.
pub(crate) fn stub(id: u64, class: Class, signal: Signal, tool: &str, key: &str) -> String {
    let why = match signal {
        Signal::S1 => "superseded",
        Signal::S2 => "retried",
        Signal::S3 => "duplicate",
        Signal::S4 => "consumed search",
        Signal::S5 => "aged",
        Signal::S6 => "declared done",
        Signal::S7 => "consumed recall",
        Signal::S8 => "consumed write",
    };
    let (tool, key) = (sanitise(tool), sanitise(key));
    match class {
        Class::Drop => format!("[culled: m{id} {tool} {key}, {why}]"),
        Class::Index | Class::Elide => {
            format!("[culled: m{id} {tool} {key}, {why}; recall_scope(id=\"m{id}\")]")
        }
    }
}

/// A write call's arguments with each body replaced by a string stub, still a JSON object of the
/// same shape (also inside a `call_tool` wrapper). `None` when there is no body to elide.
pub(crate) fn elide(arguments: &str, id: u64) -> Option<String> {
    fn bodies(value: &mut Value, id: u64) -> bool {
        let Some(object) = value.as_object_mut() else {
            return false;
        };
        let mut changed = false;
        for (name, value) in object.iter_mut() {
            if name == "arguments" {
                changed |= bodies(value, id);
            } else if BODIES.contains(&name.as_str())
                && let Some(text) = value.as_str()
            {
                let lines = text.lines().count();
                *value = Value::String(format!("[culled: m{id}, {lines} lines]"));
                changed = true;
            }
        }
        changed
    }
    let mut value: Value = serde_json::from_str(arguments).ok()?;
    bodies(&mut value, id).then(|| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(live: u64, saved: u64, rewritten: u64) -> Sizes {
        Sizes {
            window: 10_000,
            live,
            saved,
            rewritten,
            min_batch: 300,
        }
    }

    #[test]
    fn cull_points_and_hysteresis() {
        let warm = Cache::Hosted {
            read: CACHE_READ,
            write: CACHE_WRITE,
        };
        let now = Duration::ZERO;
        let mut p = Pressure::default();
        assert_eq!(p.point(sizes(100, 500, 5_000), warm, now, false, 10), None);
        assert_eq!(
            p.point(sizes(100, 500, 5_000), warm, now, true, 10),
            Some(Point::ScopeClose)
        );
        assert_eq!(
            p.point(sizes(100, 500, 5_000), warm, CACHE_TTL * 2, false, 10),
            Some(Point::ColdCache)
        );
        assert_eq!(
            p.point(sizes(7_000, 500, 5_000), warm, now, false, 10),
            Some(Point::Pressure)
        );
        assert_eq!(
            p.point(sizes(7_000, 500, 5_000), warm, now, false, 10),
            None
        );
        let local = Cache::Local { lost: false };
        assert_eq!(
            p.point(sizes(100, 500, 800), local, now, false, 10),
            Some(Point::Payback)
        );
    }

    #[test]
    fn stubs_and_elision_stay_well_formed() {
        let text = stub(3, Class::Index, Signal::S4, "grep", "a]\n<x>");
        assert_eq!(text.lines().count(), 1);
        assert_eq!(text.matches(']').count(), 1);
        assert_eq!(note_line("a [b]\n<c>"), "a (b) (c)");
        let out = elide(r#"{"path":"a","content":"x\ny"}"#, 5).unwrap();
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["path"], "a");
        assert_eq!(value["content"], "[culled: m5, 2 lines]");
        assert_eq!(elide(r#"{"path":"a"}"#, 5), None);
    }
}
