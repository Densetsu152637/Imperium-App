//! A small Language Server Protocol client over any byte stream. It starts nothing: the caller
//! gives it the server's stdout and stdin. Everything a server sends is untrusted: files outside
//! the project are dropped, sizes are bounded, and no edit is ever applied.

#![warn(unreachable_pub)]

pub mod check;
mod client;
pub mod discover;
pub mod exec_files;
mod frame;
mod tokens;
mod uri;
pub mod watch;

pub use client::{Client, Diagnostic, Event, HeldEdit, LspError, MAX_DIAGNOSTICS, REQUEST_TIMEOUT};
pub use frame::{MAX_MESSAGE, read_message, write_message};
pub use tokens::{Token, apply_delta, decode};
pub use uri::{from_uri, inside, to_uri};
