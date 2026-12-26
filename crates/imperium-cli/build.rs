//! Stamps the release tag and commit into `--version` (see `build-support/build_version.rs`).

include!("../../build-support/build_version.rs");

fn main() {
    emit_build_version();
    // With `pool`, a debug build's `Cli::parse` overflows the 1 MiB main stack Windows gives.
    let target = |name| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
