//! Lists the app's own commands for the access control list, so each one needs a permission
//! (`allow-<command>`) in a capability (`capabilities/default.json`) before the web view may call
//! it. Keep this list equal to the `generate_handler!` list in `src/lib.rs` and to the
//! permissions in the capability; `test/shell-config.test.ts` fails when they differ.

const COMMANDS: &[&str] = &[
    "app_ready",
    "computers",
    "get_lock",
    "notify_settings",
    "open_link",
    "pair",
    "reconnect",
    "rpc_call",
    "sign_in",
    "sign_out",
    "signed_in",
    "rpc_subscribe",
    "set_lock",
    "set_notify_settings",
    "unpair",
];

fn main() {
    let mut commands = COMMANDS.to_vec();
    // The end-to-end job's command, known to the access control list only in a build with that
    // feature. No capability file grants it: `src/e2e.rs` does, so a release build cannot.
    if std::env::var_os("CARGO_FEATURE_E2E").is_some() {
        commands.push("e2e_pet_shown");
    }
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(commands.leak())),
    )
    .expect("the phone app's build configuration is invalid");
}
