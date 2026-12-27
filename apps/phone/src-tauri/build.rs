//! Lists the app's own commands for the access control list, so each one needs a permission
//! (`allow-<command>`) in a capability (`capabilities/default.json`) before the web view may call
//! it. Keep this list equal to the `generate_handler!` list in `src/lib.rs` and to the
//! permissions in the capability; `test/shell-config.test.ts` fails when they differ.

fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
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
        ]),
    ))
    .expect("the phone app's build configuration is invalid");
}
