//! `packs.*`: reviewing the updates of outside instruction packs (`crate::pack_updates`). The
//! calls that fetch or change a pin are the user's own (`access.rs`).

use imperium_protocol::methods::{PacksAccept, PacksCheck, PacksDiff, PacksList, PacksReject};

use super::*;
use crate::pack_updates;

impl Connection {
    /// The `packs.*` methods: `None` for any other.
    pub(super) fn dispatch_packs(
        &self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        let state = Arc::clone(&self.state);
        Some(match c.method {
            PacksList::NAME => call_later::<PacksList, _>(c.params.take(), c.later, |params| {
                pack_updates::list(state, params)
            }),
            PacksCheck::NAME => call_later::<PacksCheck, _>(c.params.take(), c.later, |params| {
                pack_updates::check(state, params)
            }),
            PacksDiff::NAME => call_later::<PacksDiff, _>(c.params.take(), c.later, |params| {
                pack_updates::diff(state, params)
            }),
            PacksAccept::NAME => call_later::<PacksAccept, _>(c.params.take(), c.later, |params| {
                pack_updates::accept(state, params)
            }),
            PacksReject::NAME => call_later::<PacksReject, _>(c.params.take(), c.later, |params| {
                pack_updates::reject(state, params)
            }),
            _ => return None,
        })
    }
}
