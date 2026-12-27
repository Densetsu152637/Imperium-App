//! Lictor spike: observe and act on one Windows window through UI Automation, only under a fresh
//! consent, with a stop that revokes it, and a confirmation for every consequential action.
//!
//! The rules live in [`engine`], which is portable and tested against a fake [`Surface`]; the
//! Windows backend is in `win` (other systems have none, so nothing can be observed or done).

pub mod engine;
#[cfg(windows)]
pub mod win;

pub use engine::{
    Action, Ask, Condition, Element, Engine, Fault, Gate, Outcome, Proposal, Refusal, Role,
    StopAck, Surface,
};
