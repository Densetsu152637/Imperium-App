//! The llama.cpp runtime: where it is installed, which `llama-server` models are loaded with,
//! and installing llama.cpp's own release build for this machine from GitHub, verified against
//! the digests GitHub publishes for each release asset.
//!
//! Which `llama-server` is used, in order: `runtime.llamacpp.custom_path`; an installed build
//! (the first of [`packs_for`] that is installed for the pinned release, else for the newest
//! earlier release still installed, until the pinned one is); a `llama-server` already on this
//! machine that starts, takes the flags Imperium passes, and preferably sees the GPU
//! ([`resolve`]). Installed builds are read from the machine-wide folder and the user's data
//! folder ([`Roots`], [`installed_server`]); installs go machine-wide when they can
//! ([`crate::runtime_shared`]).
//!
//! llama.cpp has no updater of its own. An install or an update (`imperium runtime update`)
//! fetches llama.cpp's latest release, installs it beside the others under
//! `runtimes/llama.cpp/<build>/`, smoke-tests it, and only then switches to it ([`activate`]);
//! the build used before stays for rollback (`imperium runtime use --build`), and no more than
//! two builds are kept. A `custom_path` outside the data folder is never modified: an update
//! installs the new build in a sibling folder instead ([`Place::Beside`]). Nothing is downloaded
//! without the user's approval: [`auto_install`] only says when to offer it.

use imperium_api::encoding::hex;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use futures_util::StreamExt;
use imperium_config::LlamaCppSettings;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hardware::{Hardware, platform};
use crate::runtime_check::{self, RuntimeCheck};

mod builds;
mod download;
mod extract;
pub(crate) mod github;
mod release;
mod resolve;
mod roots;
mod tag;
#[cfg(test)]
mod tests;
mod verdict;

pub use self::builds::*;
pub(crate) use self::download::download;
pub use self::download::*;
pub(crate) use self::extract::*;
pub use self::github::REFUSED as GITHUB_REFUSED;
pub use self::release::*;
pub use self::resolve::*;
pub use self::roots::*;
pub use self::tag::*;
pub use self::verdict::*;
pub(crate) use crate::archive::*;
