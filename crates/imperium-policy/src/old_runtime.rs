//! The names Cursus had before, written once. Settings files, environment variables, model specs
//! and commands that use them keep working: the config layers read them as the new names, the
//! one-time migration rewrites the user's file, and the permission rules and the floor refuse an
//! agent what they refuse under the new names.

/// The table under `[runtime]` and the endpoint id, as they were.
pub const NAME: &str = "ncm";

/// The settings table, as it was.
pub const TABLE: &str = "runtime.ncm";

/// What a model spec started with.
pub const PREFIX: &str = "ncm:";

/// The table under `[runtime]` and the endpoint id now.
pub const NEW_NAME: &str = "cursus";

/// What a model spec starts with now.
pub const NEW_PREFIX: &str = "cursus:";

/// `spec` under the new prefix, when it was written with the old one.
pub fn renamed_spec(spec: &str) -> Option<String> {
    spec.strip_prefix(PREFIX)
        .map(|model| format!("{NEW_PREFIX}{model}"))
}
