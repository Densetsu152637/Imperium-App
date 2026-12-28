//! Grant, stop, observation and dispatch rules. Nothing here trusts window text: it is data that
//! is shown to the model and compared, never something that changes scope or confirms.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Most elements in one observation.
pub const MAX_ELEMENTS: usize = 200;
/// Longest name or value kept, in characters.
pub const MAX_TEXT: usize = 200;
/// Longest text an action may set.
pub const MAX_SET: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Button,
    CheckBox,
    ComboBox,
    Document,
    Edit,
    List,
    ListItem,
    MenuItem,
    RadioButton,
    TabItem,
    Text,
    Other,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Button => "button",
            Role::CheckBox => "checkbox",
            Role::ComboBox => "combobox",
            Role::Document => "document",
            Role::Edit => "edit",
            Role::List => "list",
            Role::ListItem => "listitem",
            Role::MenuItem => "menuitem",
            Role::RadioButton => "radiobutton",
            Role::TabItem => "tabitem",
            Role::Text => "text",
            Role::Other => "other",
        }
    }
}

/// One element of the selected window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub role: Role,
    pub name: String,
    pub value: Option<String>,
    /// Toggle or selection state.
    pub on: Option<bool>,
    pub enabled: bool,
    /// Password or otherwise protected. Such an element never leaves the engine.
    pub protected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Invoke,
    Toggle,
    Select,
    SetValue(String),
}

impl Action {
    pub fn class(&self) -> &'static str {
        match self {
            Action::Invoke => "invoke",
            Action::Toggle => "toggle",
            Action::Select => "select",
            Action::SetValue(_) => "set_value",
        }
    }

    /// Everything that can change data or settings asks. Only choosing a list item or a tab does
    /// not, and not when its name suggests an effect.
    pub fn consequential(&self, target: &Element) -> bool {
        const RISKY: [&str; 9] = [
            "delete", "remove", "send", "submit", "pay", "buy", "save", "format", "reset",
        ];
        let name = target.name.to_lowercase();
        !(matches!(self, Action::Select)
            && matches!(target.role, Role::ListItem | Role::TabItem)
            && !RISKY.iter().any(|w| name.contains(w)))
    }
}

/// One typed action against one observation generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub generation: u64,
    pub reference: String,
    pub action: Action,
}

impl Proposal {
    /// Parses `{"generation":1,"ref":"e2","action":"invoke"}` (`"text"` for `set_value`). Unknown
    /// actions and extra fields are refused.
    pub fn from_json(text: &str) -> Option<Proposal> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let o = v.as_object()?;
        if o.keys()
            .any(|k| !["generation", "ref", "action", "text"].contains(&k.as_str()))
        {
            return None;
        }
        let set = o.get("text").and_then(|t| t.as_str()).unwrap_or("");
        let action = match o.get("action")?.as_str()? {
            "invoke" if set.is_empty() => Action::Invoke,
            "toggle" if set.is_empty() => Action::Toggle,
            "select" if set.is_empty() => Action::Select,
            "set_value" => Action::SetValue(o.get("text")?.as_str()?.to_string()),
            _ => return None,
        };
        Some(Proposal {
            generation: o.get("generation")?.as_u64()?,
            reference: o.get("ref")?.as_str()?.to_string(),
            action,
        })
    }
}

/// What the surface can say about the world right now.
#[derive(Clone, Copy, Debug)]
pub struct Condition {
    /// The selected window still exists, is the same process and is not elevated.
    pub target_ok: bool,
    /// The selected window (or one of Lictor's own) has the focus.
    pub focused: bool,
    /// The Stop window is visible and the stop shortcut is registered.
    pub control_alive: bool,
    pub locked: bool,
}

/// A surface call failed. It carries no text: errors must not echo window content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault;

/// The one selected window.
pub trait Surface {
    type Node: Clone;
    fn condition(&mut self) -> Condition;
    /// The window's elements, password subtrees left out.
    fn snapshot(&mut self) -> Result<Vec<(Self::Node, Element)>, Fault>;
    fn read(&mut self, node: &Self::Node) -> Result<Element, Fault>;
    fn perform(&mut self, node: &Self::Node, action: &Action) -> Result<(), Fault>;
    /// Gives the window the focus back after Lictor's own confirmation window closes.
    fn refocus(&mut self);
}

/// The user. Only Lictor's own window implements this outside tests; model output never does.
pub trait Ask {
    fn consent(&mut self) -> bool;
    /// `text` is what would be written, made ready to show.
    fn confirm(&mut self, action_class: &str, role: &str, name: &str, text: Option<&str>) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NoGrant,
    Stopped,
    Expired,
    Denied,
    ControlLost,
    Locked,
    TargetChanged,
    FocusChanged,
    Stale,
    UnknownRef,
    Protected,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// Nothing was done.
    Refused(Refusal),
    /// The call was made and failed or was interrupted: it may or may not have happened. It is
    /// never retried.
    Uncertain,
}

impl Outcome {
    pub fn label(self) -> String {
        match self {
            Outcome::Done => "done".into(),
            Outcome::Uncertain => "uncertain".into(),
            Outcome::Refused(r) => format!("refused:{r:?}"),
        }
    }
}

/// What a stop saw: how many actions had been admitted, and whether one was still running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopAck {
    pub admitted: u64,
    pub in_flight: bool,
}

#[derive(Default)]
struct State {
    expires: Option<Instant>,
    stopped: bool,
    in_flight: bool,
    admitted: u64,
}

/// The grant, shared with the Stop window and shortcut. Its lock is never held across a surface or
/// model call, so a stop is acknowledged at once.
#[derive(Default)]
pub struct Gate {
    state: Mutex<State>,
    /// Counts stops, so a stop during the consent window cancels that consent.
    stops: AtomicU64,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Revokes the grant. After this returns no further action is admitted.
    pub fn stop(&self) -> StopAck {
        let mut s = self.lock();
        self.stops.fetch_add(1, Ordering::SeqCst);
        s.stopped = true;
        s.expires = None;
        StopAck {
            admitted: s.admitted,
            in_flight: s.in_flight,
        }
    }

    pub fn stops(&self) -> u64 {
        self.stops.load(Ordering::SeqCst)
    }

    fn arm(&self, stops_before: u64, ttl: Duration) -> Result<(), Refusal> {
        let mut s = self.lock();
        if self.stops() != stops_before {
            return Err(Refusal::Stopped);
        }
        s.stopped = false;
        s.expires = Some(Instant::now() + ttl);
        Ok(())
    }

    fn live_in(s: &State) -> Result<(), Refusal> {
        match s.expires {
            _ if s.stopped => Err(Refusal::Stopped),
            None => Err(Refusal::NoGrant),
            Some(t) if Instant::now() >= t => Err(Refusal::Expired),
            Some(_) => Ok(()),
        }
    }

    pub fn live(&self) -> Result<(), Refusal> {
        Self::live_in(&self.lock())
    }

    fn admit(&self) -> Result<(), Refusal> {
        let mut s = self.lock();
        Self::live_in(&s)?;
        s.in_flight = true;
        s.admitted += 1;
        Ok(())
    }

    /// Ends an admitted action; false when a stop arrived while it ran.
    fn finish(&self) -> bool {
        let mut s = self.lock();
        s.in_flight = false;
        !s.stopped
    }
}

/// An observation as the model sees it.
#[derive(Clone, Debug)]
pub struct Observation {
    pub generation: u64,
    pub elements: Vec<(String, Element)>,
}

impl Observation {
    pub fn to_json(&self) -> String {
        let elements: Vec<_> = self
            .elements
            .iter()
            .map(|(r, e)| {
                serde_json::json!({
                    "ref": r, "role": e.role.name(), "name": e.name, "value": e.value,
                    "on": e.on, "enabled": e.enabled,
                })
            })
            .collect();
        serde_json::json!({ "generation": self.generation, "elements": elements }).to_string()
    }
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_TEXT).collect()
}

/// A value as the user is asked about it: what cannot be seen is written out, and a long one
/// keeps its length, its start and its end.
fn shown(text: &str) -> String {
    const WHOLE: usize = 2_000;
    const END: usize = 500;
    let visible = |c: char| {
        let hidden = c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}' | '\u{feff}');
        if hidden {
            c.escape_default().to_string()
        } else {
            c.to_string()
        }
    };
    let chars: Vec<char> = text.chars().collect();
    let part = |part: &[char]| part.iter().copied().map(visible).collect::<String>();
    if chars.len() <= WHOLE {
        return part(&chars);
    }
    format!(
        "{}\n[... {} characters in all ...]\n{}",
        part(&chars[..WHOLE - END]),
        chars.len(),
        part(&chars[chars.len() - END..])
    )
}

pub struct Engine<S: Surface> {
    pub surface: S,
    gate: std::sync::Arc<Gate>,
    generation: u64,
    /// The current observation's nodes, with the elements as read (unclipped).
    nodes: Vec<(String, S::Node, Element)>,
    log: Vec<String>,
}

impl<S: Surface> Engine<S> {
    pub fn new(surface: S, gate: std::sync::Arc<Gate>) -> Self {
        Engine {
            surface,
            gate,
            generation: 0,
            nodes: Vec::new(),
            log: Vec::new(),
        }
    }

    /// Time, action class and outcome only.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    fn record(&mut self, class: &str, outcome: Outcome) {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        self.log.push(format!("{ms} {class} {}", outcome.label()));
    }

    fn world(&mut self, need_focus: bool) -> Result<(), Refusal> {
        let c = self.surface.condition();
        let bad = if !c.control_alive {
            Some(Refusal::ControlLost)
        } else if c.locked {
            Some(Refusal::Locked)
        } else if !c.target_ok {
            Some(Refusal::TargetChanged)
        } else if need_focus && !c.focused {
            Some(Refusal::FocusChanged)
        } else {
            None
        };
        // Losing the control surface or the desktop ends the grant, not just this action.
        if matches!(bad, Some(Refusal::ControlLost | Refusal::Locked)) {
            self.gate.stop();
        }
        bad.map_or(Ok(()), Err)
    }

    /// A fresh consent for `ttl`. A stop while the window is open cancels it.
    pub fn grant(&mut self, ask: &mut impl Ask, ttl: Duration) -> Result<(), Refusal> {
        self.nodes.clear();
        let before = self.gate.stops();
        let result = self.world(false).and_then(|()| {
            if !ask.consent() {
                return Err(Refusal::Denied);
            }
            self.surface.refocus();
            self.world(false)?;
            self.gate.arm(before, ttl)
        });
        let outcome = result.map_or_else(Outcome::Refused, |()| Outcome::Done);
        self.record("grant", outcome);
        result
    }

    pub fn observe(&mut self) -> Result<Observation, Refusal> {
        self.nodes.clear();
        let result = self.observe_inner();
        let outcome = result
            .as_ref()
            .map_or_else(|r| Outcome::Refused(*r), |_| Outcome::Done);
        self.record("observe", outcome);
        result
    }

    fn observe_inner(&mut self) -> Result<Observation, Refusal> {
        self.gate.live()?;
        self.world(false)?;
        let found = self
            .surface
            .snapshot()
            .map_err(|_| Refusal::TargetChanged)?;
        // A stop during the walk discards what it read.
        self.gate.live()?;
        self.generation += 1;
        let mut elements = Vec::new();
        for (i, (node, e)) in found
            .into_iter()
            .filter(|(_, e)| !e.protected)
            .take(MAX_ELEMENTS)
            .enumerate()
        {
            let reference = format!("e{i}");
            let shown = Element {
                name: clip(&e.name),
                value: e.value.as_deref().map(clip),
                ..e.clone()
            };
            elements.push((reference.clone(), shown));
            self.nodes.push((reference, node, e));
        }
        Ok(Observation {
            generation: self.generation,
            elements,
        })
    }

    /// Carries out one proposal. The observation is spent whatever happens.
    pub fn act(&mut self, proposal: &Proposal, ask: &mut impl Ask) -> Outcome {
        let nodes = std::mem::take(&mut self.nodes);
        let outcome = self.act_inner(&nodes, proposal, ask);
        self.record(proposal.action.class(), outcome);
        outcome
    }

    fn act_inner(
        &mut self,
        nodes: &[(String, S::Node, Element)],
        p: &Proposal,
        ask: &mut impl Ask,
    ) -> Outcome {
        let (node, seen) = match self.check(nodes, p, ask) {
            Ok(found) => found,
            Err(r) => return Outcome::Refused(r),
        };
        // The last reads before dispatch: the element must still be what the user confirmed.
        if let Err(r) = self.world(true) {
            return Outcome::Refused(r);
        }
        if self.surface.read(&node) != Ok(seen) {
            return Outcome::Refused(Refusal::TargetChanged);
        }
        if let Err(r) = self.gate.admit() {
            return Outcome::Refused(r);
        }
        let result = self.surface.perform(&node, &p.action);
        let unstopped = self.gate.finish();
        match result {
            Ok(()) if unstopped => Outcome::Done,
            _ => Outcome::Uncertain,
        }
    }

    fn check(
        &mut self,
        nodes: &[(String, S::Node, Element)],
        p: &Proposal,
        ask: &mut impl Ask,
    ) -> Result<(S::Node, Element), Refusal> {
        self.gate.live()?;
        if p.generation != self.generation {
            return Err(Refusal::Stale);
        }
        let (_, node, seen) = nodes
            .iter()
            .find(|(r, _, _)| *r == p.reference)
            .ok_or(Refusal::UnknownRef)?;
        if seen.protected {
            return Err(Refusal::Protected);
        }
        if !seen.enabled || matches!(&p.action, Action::SetValue(t) if t.chars().count() > MAX_SET)
        {
            return Err(Refusal::Unsupported);
        }
        self.world(true)?;
        if p.action.consequential(seen) {
            let text = match &p.action {
                Action::SetValue(text) => Some(shown(text)),
                _ => None,
            };
            let yes = ask.confirm(
                p.action.class(),
                seen.role.name(),
                &clip(&seen.name),
                text.as_deref(),
            );
            if !yes {
                return Err(Refusal::Denied);
            }
            self.surface.refocus();
        }
        Ok((node.clone(), seen.clone()))
    }
}

#[cfg(test)]
mod shown_tests {
    use super::shown;

    #[test]
    fn a_value_is_shown_with_its_hidden_characters_written_out() {
        assert_eq!(shown("a\nb\u{202e}c"), "a\\nb\\u{202e}c");
        let long = format!("{}END", "x".repeat(3_000));
        let seen = shown(&long);
        assert!(seen.contains("3003 characters in all") && seen.ends_with("END"));
    }
}
