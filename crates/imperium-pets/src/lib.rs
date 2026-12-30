//! Pixel Pets v3 in Imperium: packages and the behaviour arbiter that turns agent activity
//! into animations. Pets never call a model.

#![warn(unreachable_pub)]

pub mod arbiter;
pub mod behaviour;
pub mod package;
pub mod term;

pub use arbiter::{Arbiter, PetEvent, Shown};
pub use behaviour::Behaviour;
pub use package::{Animation, Pet, PetError, discover};
