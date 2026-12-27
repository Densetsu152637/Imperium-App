//! `cas.state`, `cas.setup` and `cas.remove`: the maths tool's environment, for Settings.
//!
//! The protocol crate declares no such methods yet, so they are declared here.

use imperium_protocol::methods::Method;
use serde::{Deserialize, Serialize};

use super::*;
use crate::cas_setup::CasView;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct NoParams {}

macro_rules! method {
    ($type:ident, $name:literal) => {
        pub(super) struct $type;
        impl Method for $type {
            const NAME: &'static str = $name;
            type Params = NoParams;
            type Result = CasView;
        }
    };
}

method!(CasState, "cas.state");
method!(CasSetup, "cas.setup");
method!(CasRemove, "cas.remove");

impl Connection {
    /// The `cas` methods: `None` for a method of another group. Setup downloads a program and
    /// remove deletes it, so both are the user's own call ([`Self::user_only`]).
    pub(super) fn dispatch_cas(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            CasState::NAME => {
                call::<CasState>(c.params.take(), |_: NoParams| Ok(self.state.cas_view()))
            }
            CasSetup::NAME => call::<CasSetup>(c.params.take(), |_: NoParams| {
                self.user_only("set up the maths tool")?;
                self.state.start_cas_setup().map_err(refused)?;
                Ok(self.state.cas_view())
            }),
            CasRemove::NAME => call::<CasRemove>(c.params.take(), |_: NoParams| {
                self.user_only("remove the maths tool")?;
                self.state.remove_cas().map_err(refused)?;
                Ok(self.state.cas_view())
            }),
            _ => return None,
        })
    }
}
