//! Offline reference lookup: the pack format, a confined read-only reader and result shaping.
//!
//! A pack is one SQLite file (see [`schema`]) with a manifest, an `entry` table and an FTS5
//! index. It is untrusted data: it is hashed against the pin the daemon passes, opened
//! `mode=ro` and `immutable=1` with `query_only`, `trusted_schema=off`, memory mapping off, a
//! small page cache and an authorizer that allows only `SELECT` on the known tables, and its
//! schema must match the format exactly (any trigger, view or other virtual table refuses it).
//!
//! A query is plain text: tokens are quoted, so an operator is a literal word. The exact
//! headword is tried first, then the headword and alias index, then the body index only if
//! fewer than `limit` hits came back. Ranking is `bm25` with the tie-break `rowid`, so order is
//! the same on every OS. An SQLite progress handler aborts a statement at a fixed number of
//! virtual-machine steps (the row-scan cap) or the wall-clock budget, and the call returns what
//! it has with `truncated = true`. Budgets live in [`Limits`].
//!
//! Results are [`Passage`]-shaped (`id`, `text`, `source`), with a parallel `meta` array, and
//! carry the attribution in the output.

#![warn(unreachable_pub)]

pub mod builder;
mod error;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod hash;
mod limits;
mod lookup;
mod manifest;
mod pack;
pub mod query;
mod schema;
pub mod server;
pub mod text;

#[cfg(test)]
mod tests;

pub use builder::{NewEntry, PackBuilder};
pub use error::{Error, Result};
pub use limits::{Limits, latency};
pub use lookup::{Lookup, Meta, Passage, Request, SearchResult};
pub use manifest::{Manifest, PackKind, SCHEMA_VERSION};
pub use pack::{Entry, Hit, OpenOptions, Pack, PackHits, ScanGuard, Tier};
pub use query::KindFilter;
pub use server::{run_serve, tool_description};
pub use text::EntryId;

/// The trace contract of the reference server (docs/06-extensibility.md): raised when the call
/// arguments or the passages of a result change. A measurement made under another number is stale.
pub const LOOKUP_SCHEMA: u32 = 1;
