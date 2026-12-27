//! The managed local SearXNG: a pinned SearXNG commit, installed into its own `uv` virtual
//! environment under `<data dir>/runtimes/searxng`, only when the user asks for it, never by
//! itself. This module owns the install, the update beside the old install, the rollback, the
//! removal and the generated settings file; the supervisor that starts the instance is separate.
//!
//! Layout, under `<data dir>/runtimes/searxng`:
//!
//! - `<commit12>/`: one install. `src/` (the unpacked source), `venv/`, `requirements.lock`,
//!   `imperium_searxng.py` (Imperium's own launcher, embedded in the binary) and `managed.json`,
//!   which is written last, so an interrupted install leaves no record of a half-made one.
//! - `active.json`: the install in use and the one kept before it for rollback. At most these
//!   two are kept.
//!
//! What is installed is exactly what `runtimes/searxng.env` pins: the commit, the SHA-256 of
//! GitHub's archive of it, and the hashed wheels-only lock. A mismatch installs nothing. Every
//! command runs without a shell through a [`Runner`] with an environment allowlist
//! ([`install_env`]), so tests use a fake one; downloads go through a [`Fetch`] that only
//! reaches the hosts the install uses. Starting the new install to see that it works is a
//! [`Smoke`], so the real one ([`ProcessSmoke`]) is exercised by the `searxng-live` workflow.

mod activate;
mod env;
mod fetch;
mod install;
mod layout;
mod pins;
mod plan;
mod runner;
mod smoke;
#[cfg(test)]
mod tests;
mod uv;

pub use activate::{Status, activate, remove, status, use_commit};
pub use env::{dropped_variables, install_env};
pub use fetch::{DOWNLOAD_HOSTS, Fetch, GITHUB_API, HttpFetch, download_host_ok};
pub use install::{Event, Tools, install, refresh_launcher};
pub use layout::{
    Active, Managed, Serve, installed, launcher_path, managed, read_active, read_managed, root,
    run_dir, src_dir, venv_dir, venv_python, version_dir,
};
pub use pins::{
    LAUNCHER, LICENCE, LOCK, SOURCE, commit12, default_engines, optional_engines,
    pinned_archive_sha256, pinned_commit, pinned_python, refused_engines, uv_sha256, uv_target,
    valid_commit,
};
pub use plan::{Download, LocalSettings, Offer, Plan, UvAsset, offer};
pub use runner::{Runner, SystemRunner};
pub use smoke::{ProcessSmoke, Smoke, SmokeCheck};
pub(crate) use uv::fetch_uv;
pub use uv::uv_dir;
